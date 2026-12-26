//! Turns what the kernel says about an adapter into what the snapshot says about it. See
//! [`TrafficRateAdapter`](monitor_core::TrafficRateAdapter) for why each is a struct.

use monitor_core::FailureCause;

/// Whether something is at the other end of an adapter.
pub(super) struct ConnectionAdapter<'a> {
    /// From the file "operstate".
    pub state: &'a str,
    /// From the file "carrier", which cannot be read while the adapter is off.
    pub carrier: Option<&'a str>,
}

impl ConnectionAdapter<'_> {
    pub fn is_connected(&self) -> bool {
        match self.state {
            "up" => true,
            // What tunnels say, since they do not know.
            "unknown" => self.carrier == Some("1"),
            _ => false,
        }
    }
}

/// The speed agreed on with the other end.
pub(super) struct LinkSpeedAdapter<'a> {
    /// From the file "speed", in Mbit/s.
    pub speed: &'a str,
}

impl LinkSpeedAdapter<'_> {
    pub fn mbps(&self) -> Result<u32, FailureCause> {
        // It is -1 where it means nothing, such as in a virtual machine.
        self.speed.parse().map_err(|_| FailureCause::Missing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tunnel_is_connected_if_it_has_a_carrier() {
        let connected = |state, carrier| ConnectionAdapter { state, carrier }.is_connected();
        assert!(connected("up", None));
        assert!(connected("unknown", Some("1")));
        assert!(!connected("unknown", Some("0")));
        assert!(!connected("unknown", None));
        assert!(!connected("down", Some("1")));
    }

    #[test]
    fn a_speed_may_mean_nothing() {
        assert_eq!(LinkSpeedAdapter { speed: "2500" }.mbps(), Ok(2500));
        let nothing = LinkSpeedAdapter { speed: "-1" }.mbps();
        assert_eq!(nothing, Err(FailureCause::Missing));
    }
}
