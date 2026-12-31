use std::{
    ffi::CString,
    fs::File,
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::Path,
    time::Duration,
};

/// Tells when anything directly in some folders was written or replaced.
pub struct FolderWatch(File);

impl FolderWatch {
    /// A theme can be many files, written one after the other. It is complete after a pause this long.
    const PAUSE: Duration = Duration::from_millis(100);

    pub fn new() -> io::Result<Self> {
        // SAFETY: it takes no pointers.
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the descriptor was just opened, and nothing else owns it.
        let inotify = unsafe { OwnedFd::from_raw_fd(fd) };
        Ok(Self(inotify.into()))
    }

    /// Does nothing if the folder is already watched.
    pub fn add(&self, folder: &Path) -> io::Result<()> {
        let path = CString::new(folder.as_os_str().as_bytes())?;
        let events = libc::IN_CREATE | libc::IN_MOVED_TO | libc::IN_CLOSE_WRITE;
        // SAFETY: `path` ends with a zero and outlives the call.
        if unsafe { libc::inotify_add_watch(self.0.as_raw_fd(), path.as_ptr(), events) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Sleeps until something has changed since the last call, and then nothing for a moment.
    pub fn wait(&mut self) -> io::Result<()> {
        self.take_events()?;
        while self.changes_within(Self::PAUSE)? {
            self.take_events()?;
        }
        Ok(())
    }

    fn take_events(&mut self) -> io::Result<()> {
        // The names of what changed do not matter, only that something did.
        let mut events = [0; 4096];
        match self.0.read(&mut events) {
            Err(error) if error.kind() != io::ErrorKind::Interrupted => Err(error),
            _ => Ok(()),
        }
    }

    fn changes_within(&self, time: Duration) -> io::Result<bool> {
        let mut inotify = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let millis = time.as_millis() as libc::c_int;
        // SAFETY: it points to one `pollfd`, which outlives the call.
        match unsafe { libc::poll(&mut inotify, 1, millis) } {
            0 => Ok(false),
            1.. => Ok(true),
            _ => match io::Error::last_os_error() {
                error if error.kind() == io::ErrorKind::Interrupted => Ok(false),
                error => Err(error),
            },
        }
    }
}
