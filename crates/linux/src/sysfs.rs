//! Files under `/proc` and `/sys`, and why they could not be read.

use std::{
    borrow::Cow,
    fs::{self, File},
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
};

use monitor_core::{FailureCause, FailureLog};

/// A whole file, for those that are read once or have many values.
pub(crate) fn read(path: impl AsRef<Path>) -> Result<String, FailureCause> {
    Ok(fs::read_to_string(path)?)
}

/// A file with a single value, kept open to be read on every sample.
pub(crate) struct Attribute {
    path: PathBuf,
    /// Why it could not be opened is the answer to every later read.
    file: Result<File, FailureCause>,
}

impl Attribute {
    pub(crate) fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        Self {
            file: File::open(&path).map_err(FailureCause::from),
            path,
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Reads from the start again, which gives a fresh value.
    pub(crate) fn text(&self) -> Result<String, FailureCause> {
        let file = self.file.as_ref().map_err(Clone::clone)?;
        // The kernel never writes more than a page.
        let mut buffer = [0; 4096];
        let length = file.read_at(&mut buffer, 0)?;
        let text = str::from_utf8(&buffer[..length]).map_err(|_| FailureCause::Malformed)?;
        Ok(text.trim().to_owned())
    }

    pub(crate) fn number(&self) -> Result<u64, FailureCause> {
        self.text()?.parse().map_err(|_| FailureCause::Malformed)
    }

    /// For sensors, which come in thousandths of the unit wanted (kHz for MHz, millidegrees for
    /// degrees).
    pub(crate) fn thousandths(&self) -> Result<f32, FailureCause> {
        let value: i64 = self.text()?.parse().map_err(|_| FailureCause::Malformed)?;
        Ok(value as f32 / 1000.)
    }

    /// Keeps the error of reading this file, if any, in `log`.
    pub(crate) fn load<T>(
        &self,
        what: impl Into<Cow<'static, str>>,
        result: Result<T, FailureCause>,
        log: &mut FailureLog,
    ) -> Option<T> {
        result
            .map_err(|cause| log.add(what, self.path.display().to_string(), cause))
            .ok()
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::{fs, os::unix::fs::symlink, path::Path};

    /// Writes files with the given contents, creating the folders they need.
    pub(crate) fn write(folder: &Path, files: &[(&str, &str)]) {
        for (name, contents) in files {
            let path = folder.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("{contents}\n")).unwrap();
        }
    }

    pub(crate) fn set_driver(device: &Path, name: &str) {
        symlink(format!("/drivers/{name}"), device.join("driver")).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_why_a_value_is_missing() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("value");
        let absent = Attribute::open(&path);
        assert_eq!(absent.number(), Err(FailureCause::Missing));

        fs::write(&path, "42\n").unwrap();
        let value = Attribute::open(&path);
        assert_eq!(value.number(), Ok(42));
        fs::write(&path, "N/A\n").unwrap();
        let mut log = FailureLog::default();
        assert_eq!(value.load("Value", value.number(), &mut log), None);
        assert_eq!(log.failures()[0].source, path.display().to_string());
        assert_eq!(log.failures()[0].cause, FailureCause::Malformed);
    }
}
