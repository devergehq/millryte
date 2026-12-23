//! The one lock: `~/.millryte/lock`. A command shares it while it runs, and an update takes it alone.
//!
//! macOS frees it when the last process that has the open file ends, however it ends. So it can be handed on, by
//! handing on the open file.

use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Result};
use std::ops::Deref;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where a command finds the open lock file it was handed.
pub const FD: &str = "MILLRYTE_LOCK_FD";
/// Between two tries. The lock is never waited for in the kernel.
pub const TRY: Duration = Duration::from_millis(100);

fn path(home: &Path) -> PathBuf {
    home.join("lock")
}

/// The lock file, open. **Dropping it closes the file and does not unlock.** The lock belongs to the open file, so
/// unlocking would also take it from everyone the file was handed to. Closing leaves it with them.
#[derive(Debug)]
pub struct Lock(File);

impl Lock {
    /// Made if it is missing, and never replaced: a new file in its place would be a second lock.
    ///
    /// Open for reading only when writing is refused, as in an agent's sandbox. It locks just as well.
    pub fn open(home: &Path) -> Result<Lock> {
        let made = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path(home));
        match made {
            Err(e) if e.kind() == ErrorKind::PermissionDenied => File::open(path(home)).or(Err(e)),
            other => other,
        }
        .map(Lock)
    }

    fn flock(&self, how: i32) -> bool {
        unsafe { libc::flock(self.0.as_raw_fd(), how | libc::LOCK_NB) == 0 }
    }

    /// Share it with other commands. False when an update has it.
    pub fn try_shared(&self) -> bool {
        self.flock(libc::LOCK_SH)
    }

    /// Have it alone. Gives the lock back when somebody else has it.
    pub fn try_alone(self) -> std::result::Result<Alone, Lock> {
        if self.flock(libc::LOCK_EX) {
            Ok(Alone(self))
        } else {
            Err(self)
        }
    }

    /// For this process and for everyone who was handed the open file.
    pub fn unlock(&self) {
        self.flock(libc::LOCK_UN);
    }

    pub fn into_fd(self) -> OwnedFd {
        self.0.into()
    }
}

impl AsFd for Lock {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// The lock, held alone. What may only be done then asks for one of these.
#[derive(Debug)]
pub struct Alone(Lock);

impl Alone {
    /// The open lock file that the app sent to its helper.
    pub fn received(home: &Path, fd: OwnedFd) -> Result<Alone> {
        let bad = |s| Error::new(ErrorKind::InvalidInput, s);
        let f = File::from(fd);
        let (mine, real) = (f.metadata()?, std::fs::metadata(path(home))?);
        if (mine.dev(), mine.ino()) != (real.dev(), real.ino()) {
            return Err(bad("this is not the lock file"));
        }
        // Changes nothing when the open file has the lock already.
        Lock(f)
            .try_alone()
            .map_err(|_| bad("the lock came without being held"))
    }

    pub fn unlock(self) -> Lock {
        self.0.unlock();
        self.0
    }
}

impl Deref for Alone {
    type Target = Lock;
    fn deref(&self) -> &Lock {
        &self.0
    }
}

/// Whether this command was started by one that holds the lock and handed it on. The variable only says where to look:
/// a later program that still carries it no longer has the file open there.
///
/// **Call this before opening any file.** One could land on a stale number, and match.
pub fn handed_on(home: &Path) -> bool {
    let fd = std::env::var(FD).ok().and_then(|v| v.parse().ok());
    fd.is_some_and(|fd| is_lock(home, fd))
}

fn is_lock(home: &Path, fd: i32) -> bool {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let open = fd > 2 && unsafe { libc::fstat(fd, &mut st) } == 0;
    open && std::fs::metadata(path(home))
        .is_ok_and(|m| (st.st_dev as u64, st.st_ino) == (m.dev(), m.ino()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A process that another test is just starting has our open files for a moment, so a lock that was closed can be
    /// held a little longer.
    fn soon(mut free: impl FnMut() -> bool) {
        for _ in 0..400 {
            if free() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the lock is still held");
    }

    #[test]
    fn an_update_and_commands_keep_each_other_out() {
        let d = tempfile::tempdir().unwrap();
        let open = || Lock::open(d.path()).unwrap();
        let (a, b) = (open(), open());
        assert!(a.try_shared() && b.try_shared());
        let mut c = Some(open().try_alone().unwrap_err());
        a.unlock();
        drop(b);
        let mut alone = None;
        soon(|| match c.take().unwrap().try_alone() {
            Ok(l) => {
                alone = Some(l);
                true
            }
            Err(l) => {
                c = Some(l);
                false
            }
        });
        let c = alone.unwrap();
        assert!(!a.try_shared());
        c.unlock();
        assert!(a.try_shared());
        let m = std::fs::metadata(d.path().join("lock")).unwrap();
        assert_eq!((m.permissions().mode() & 0o777, m.len()), (0o600, 0));
    }

    #[test]
    fn opening_it_again_never_makes_a_second_lock() {
        let d = tempfile::tempdir().unwrap();
        let _a = Lock::open(d.path()).unwrap();
        let ino = || std::fs::metadata(d.path().join("lock")).unwrap().ino();
        let before = ino();
        let _b = Lock::open(d.path()).unwrap();
        assert_eq!(ino(), before);
    }

    #[test]
    fn dropping_it_after_a_hand_over_leaves_it_held() {
        let d = tempfile::tempdir().unwrap();
        let app = Lock::open(d.path()).unwrap().try_alone().unwrap();
        let sent = app.as_fd().try_clone_to_owned().unwrap();
        let helper = Alone::received(d.path(), sent).unwrap();
        drop(app);
        let command = Lock::open(d.path()).unwrap();
        assert!(!command.try_shared());
        drop(helper);
        soon(|| command.try_shared());
    }

    #[test]
    fn a_helper_takes_nothing_but_the_lock_held_alone() {
        let d = tempfile::tempdir().unwrap();
        let _l = Lock::open(d.path()).unwrap();
        let other = File::create(d.path().join("other")).unwrap();
        assert!(Alone::received(d.path(), other.into()).is_err());
        let command = Lock::open(d.path()).unwrap();
        assert!(command.try_shared());
        let not_held = Lock::open(d.path()).unwrap().into_fd();
        assert!(Alone::received(d.path(), not_held).is_err());
    }

    #[test]
    fn only_the_open_lock_file_counts_as_handed_on() {
        let d = tempfile::tempdir().unwrap();
        let l = Lock::open(d.path()).unwrap();
        let other = File::create(d.path().join("other")).unwrap();
        assert!(is_lock(d.path(), l.as_fd().as_raw_fd()));
        assert!(!is_lock(d.path(), other.as_raw_fd()));
        assert!(!is_lock(d.path(), 0) && !is_lock(d.path(), -1) && !is_lock(d.path(), 9999));
    }
}
