//! The health of a disk. Only root may ask a disk for it, but UDisks, a service that most desktops
//! run, does so every few minutes and tells everyone.

use std::{collections::HashMap, time::Duration};

use monitor_core::{
    DiskConnection, DiskInfo, FailureCause, FailureLog, SsdHealth, SsdWarning, Timestamp,
};
use zbus::{Connection, Message, OwnedObjectPath, OwnedVariant, Variant, connection, fdo};

const SERVICE: &str = "org.freedesktop.UDisks2";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const NVME: &str = "org.freedesktop.UDisks2.NVMe.Controller";
const ATA: &str = "org.freedesktop.UDisks2.Drive.Ata";

/// It answers from memory, so if it takes longer, it hangs. The collector must not.
const TIMEOUT: Duration = Duration::from_secs(2);

type Values = HashMap<String, OwnedVariant>;

/// Waits for the answer, so do not call it on the UI thread.
pub(super) fn load_health(disk: &DiskInfo, failures: &mut FailureLog) -> Option<SsdHealth> {
    let name = &disk.name;
    let what = format!("Health of {name}");
    match disk.connection {
        Some(DiskConnection::Nvme) => {
            let answers = zbus::block_on(ask_nvme(name)).map_err(cause);
            let (properties, attributes) = failures.load(what, NVME, answers)?;
            read_nvme(name, &properties, &attributes, failures)
        }
        Some(DiskConnection::Sata) => {
            let properties = zbus::block_on(ask_ata(name)).map_err(cause);
            let properties = failures.load(what, ATA, properties)?;
            read_ata(name, &properties, failures)
        }
        connection => {
            let connection = connection.map_or("unknown", DiskConnection::label);
            let source = format!("connection {connection}");
            failures.add(what, source, FailureCause::Unsupported);
            None
        }
    }
}

async fn ask_nvme(name: &str) -> zbus::Result<(Values, Values)> {
    let bus = connect().await?;
    let drive = find_drive(&bus, name).await?;
    let properties = read_properties(&bus, &drive, NVME).await?;
    let no_options: HashMap<&str, Variant> = HashMap::new();
    let attributes = bus
        .call_method(
            Some(SERVICE),
            &drive,
            Some(NVME),
            "SmartGetAttributes",
            &no_options,
        )
        .await?;
    Ok((properties, deserialize(&attributes)?))
}

async fn ask_ata(name: &str) -> zbus::Result<Values> {
    let bus = connect().await?;
    let drive = find_drive(&bus, name).await?;
    read_properties(&bus, &drive, ATA).await
}

/// For one question only, so that nothing stays around until the next one.
async fn connect() -> zbus::Result<Connection> {
    connection::Builder::system()
        .method_timeout(TIMEOUT)
        .build()
        .await
}

/// `name` is that of a disk, which only has letters and digits. Anything else would need escaping.
async fn find_drive(bus: &Connection, name: &str) -> zbus::Result<OwnedObjectPath> {
    let device = format!("/org/freedesktop/UDisks2/block_devices/{name}");
    let answer = bus
        .call_method(
            Some(SERVICE),
            device.as_str(),
            Some(PROPERTIES),
            "Get",
            &(BLOCK, "Drive"),
        )
        .await?;
    let drive: OwnedVariant = answer.body().deserialize()?;
    drive.try_into()
}

async fn read_properties(
    bus: &Connection,
    path: &OwnedObjectPath,
    interface: &str,
) -> zbus::Result<Values> {
    let answer = bus
        .call_method(Some(SERVICE), path, Some(PROPERTIES), "GetAll", &interface)
        .await?;
    deserialize(&answer)
}

fn deserialize(answer: &Message) -> zbus::Result<Values> {
    answer.body().deserialize()
}

fn cause(error: zbus::Error) -> FailureCause {
    match error {
        zbus::Error::InputOutput(error) => FailureCause::Other(error.to_string()),
        zbus::Error::FDO(error) => match *error {
            fdo::Error::AccessDenied(_) => FailureCause::Denied,
            // There is no such service, or it does not know the disk, or has nothing to say about it.
            fdo::Error::ServiceUnknown(_)
            | fdo::Error::UnknownObject(_)
            | fdo::Error::UnknownMethod(_)
            | fdo::Error::UnknownInterface(_)
            | fdo::Error::InvalidArgs(_) => FailureCause::Missing,
            error => FailureCause::Other(error.to_string()),
        },
        error => FailureCause::Other(error.to_string()),
    }
}

/// Reads values, and keeps the error of each one that is not there.
struct Reader<'a> {
    disk: &'a str,
    interface: &'static str,
    failures: &'a mut FailureLog,
}

impl Reader<'_> {
    fn load<'v, T: TryFrom<&'v Variant<'static>>>(
        &mut self,
        what: &str,
        values: &'v Values,
        key: &str,
    ) -> Option<T> {
        let value = values.get(key).ok_or(FailureCause::Missing);
        let value = value.and_then(|value| T::try_from(value).map_err(|_| FailureCause::Malformed));
        let source = format!("{}: {key}", self.interface);
        self.failures
            .load(format!("{what} of {}", self.disk), source, value)
    }

    /// `None` if the service has not managed to ask the disk yet.
    fn load_updated(&mut self, properties: &Values) -> Option<Timestamp> {
        let seconds: u64 = self.load("Health", properties, "SmartUpdated")?;
        if seconds == 0 {
            let source = format!("{}: SmartUpdated", self.interface);
            let what = format!("Health of {}", self.disk);
            self.failures.add(what, source, FailureCause::Missing);
            return None;
        }
        Some(Timestamp(seconds * 1000))
    }
}

fn read_nvme(
    disk: &str,
    properties: &Values,
    attributes: &Values,
    failures: &mut FailureLog,
) -> Option<SsdHealth> {
    let mut reader = Reader {
        disk,
        interface: NVME,
        failures,
    };
    let updated = reader.load_updated(properties)?;
    let percent = |value: u8| f32::from(value);
    let warnings = properties
        .get("SmartCriticalWarning")
        .ok_or(FailureCause::Missing)
        .and_then(|warnings| {
            let warnings = warnings.try_clone().map_err(|_| FailureCause::Malformed)?;
            Vec::<String>::try_from(warnings).map_err(|_| FailureCause::Malformed)
        });
    let source = format!("{NVME}: SmartCriticalWarning");
    // Without them, the rest would look like good health.
    let warnings = reader
        .failures
        .load(format!("Warnings of {disk}"), source, warnings)?;
    let mut count = |what, key| reader.load(what, attributes, key);
    Some(SsdHealth {
        updated: Some(updated),
        warnings: warnings.iter().map(|name| parse_warning(name)).collect(),
        read: count("Data read", "total_data_read"),
        written: count("Data written", "total_data_written"),
        power_cycles: count("Power cycles", "power_cycles"),
        unsafe_shutdowns: count("Unsafe shutdowns", "unsafe_shutdowns"),
        media_errors: count("Media errors", "media_errors"),
        hours_on: reader.load("Hours on", properties, "SmartPowerOnHours"),
        wear: reader.load("Wear", attributes, "percent_used").map(percent),
        spare: reader
            .load("Spare space", attributes, "avail_spare")
            .map(percent),
    })
}

fn parse_warning(name: &str) -> SsdWarning {
    match name {
        "spare" => SsdWarning::LowSpare,
        "temperature" => SsdWarning::Temperature,
        "degraded" => SsdWarning::Degraded,
        "readonly" => SsdWarning::ReadOnly,
        "volatile_mem" => SsdWarning::CacheBackup,
        _ => SsdWarning::Other,
    }
}

fn read_ata(disk: &str, properties: &Values, failures: &mut FailureLog) -> Option<SsdHealth> {
    let mut reader = Reader {
        disk,
        interface: ATA,
        failures,
    };
    let updated = reader.load_updated(properties)?;
    // Without it, the rest would look like good health.
    let failing: bool = reader.load("Warnings", properties, "SmartFailing")?;
    let seconds_on: Option<u64> = reader.load("Hours on", properties, "SmartPowerOnSeconds");
    // Every maker numbers and counts these in its own way.
    failures.add(
        format!("Wear and data written of {disk}"),
        format!("{ATA}: SmartGetAttributes"),
        FailureCause::Unsupported,
    );
    Some(SsdHealth {
        updated: Some(updated),
        warnings: failing.then_some(SsdWarning::Failing).into_iter().collect(),
        // It says zero if it does not know.
        hours_on: seconds_on
            .filter(|seconds| *seconds > 0)
            .map(|seconds| seconds / 3600),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values<const N: usize>(values: [(&str, Variant<'static>); N]) -> Values {
        let own = |(key, value): (&str, Variant<'static>)| {
            (key.to_owned(), OwnedVariant::try_from(value).unwrap())
        };
        values.into_iter().map(own).collect()
    }

    fn missing(failures: &FailureLog) -> Vec<&str> {
        let failures = failures.failures().iter();
        failures.map(|failure| &*failure.what).collect()
    }

    /// What a WD_BLACK SN770 reports, but with warnings.
    #[test]
    fn reads_the_health_of_an_nvme_disk() {
        let mut properties = values([
            ("SmartUpdated", 1_798_267_673_u64.into()),
            ("SmartPowerOnHours", 10_295_u64.into()),
            ("SmartCriticalWarning", vec!["spare", "new"].into()),
        ]);
        let mut attributes = values([
            ("avail_spare", 100_u8.into()),
            ("percent_used", 5_u8.into()),
            ("total_data_read", 159_472_301_568_000_u64.into()),
            ("total_data_written", 102_399_689_216_000_u64.into()),
            ("power_cycles", 2387_u64.into()),
            ("unsafe_shutdowns", 183_u64.into()),
            ("media_errors", 0_u64.into()),
        ]);
        let mut failures = FailureLog::default();
        let mut expected = SsdHealth {
            updated: Some(Timestamp(1_798_267_673_000)),
            warnings: vec![SsdWarning::LowSpare, SsdWarning::Other],
            wear: Some(5.),
            spare: Some(100.),
            read: Some(159_472_301_568_000),
            written: Some(102_399_689_216_000),
            hours_on: Some(10_295),
            power_cycles: Some(2387),
            unsafe_shutdowns: Some(183),
            media_errors: Some(0),
        };
        let health = read_nvme("disk", &properties, &attributes, &mut failures);
        assert_eq!(health.as_ref(), Some(&expected));
        assert_eq!(failures.failures(), []);

        attributes.remove("percent_used");
        attributes.insert("media_errors".into(), true.into());
        (expected.wear, expected.media_errors) = (None, None);
        let health = read_nvme("disk", &properties, &attributes, &mut failures);
        assert_eq!(health, Some(expected));
        assert_eq!(missing(&failures), ["Media errors of disk", "Wear of disk"]);

        failures.clear();
        properties.insert("SmartUpdated".into(), 0_u64.into());
        assert_eq!(
            read_nvme("disk", &properties, &attributes, &mut failures),
            None
        );
        assert_eq!(missing(&failures), ["Health of disk"]);
    }

    #[test]
    fn unknown_warnings_are_not_good_health() {
        let properties = values([("SmartUpdated", 1_u64.into())]);
        let mut failures = FailureLog::default();
        let health = read_nvme("disk", &properties, &Values::new(), &mut failures);
        assert_eq!(health, None);
        assert_eq!(missing(&failures), ["Warnings of disk"]);
        failures.clear();
        assert_eq!(read_ata("disk", &properties, &mut failures), None);
        assert_eq!(missing(&failures), ["Warnings of disk"]);
    }

    #[test]
    fn reads_the_health_of_a_sata_disk() {
        let properties = values([
            ("SmartUpdated", 2_u64.into()),
            ("SmartFailing", true.into()),
            ("SmartPowerOnSeconds", 7200_u64.into()),
        ]);
        let mut failures = FailureLog::default();
        let expected = SsdHealth {
            updated: Some(Timestamp(2000)),
            warnings: vec![SsdWarning::Failing],
            hours_on: Some(2),
            ..Default::default()
        };
        assert_eq!(read_ata("disk", &properties, &mut failures), Some(expected));
        assert_eq!(missing(&failures), ["Wear and data written of disk"]);
    }
}
