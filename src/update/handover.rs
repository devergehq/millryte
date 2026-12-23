//! How the app hands an update to its helper: over a socket in the update's folder, with the open lock file if a store changes.
//!
//! 1. The helper says which update it is for. The app asks macOS whether this process is the job that it registered.
//! 2. The app stops the tools, and then sends one byte, with the lock or without.
//! 3. The helper looks at what it got, and says that it is ready.
//! 4. Only then the app signs the journal over. If anything fails before, the app calls the update off.

use super::jobs::{Found, Jobs};
use super::lock::{Alone, Lock};
use super::{helper, store};
use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Result, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const WITH_LOCK: u8 = b'L';
const WITHOUT: u8 = b'N';
const READY: u8 = b'R';
/// An id, and a little more.
const LINE: u64 = 64;

pub(super) fn socket(home: &Path) -> PathBuf {
    helper::folder(home).join("hand")
}

fn bad(s: &str) -> Error {
    Error::new(ErrorKind::InvalidData, s)
}

/// The app's side. Open it before the helper is registered.
pub struct Door {
    l: UnixListener,
    at: PathBuf,
}

impl Door {
    pub fn open(home: &Path) -> Result<Door> {
        store::folder(&helper::folder(home))?;
        let at = socket(home);
        match std::fs::remove_file(&at) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let l = UnixListener::bind(&at)?;
        l.set_nonblocking(true)?;
        Ok(Door { l, at })
    }

    /// Wait for the helper of this update: the process that macOS names for the job `me`. Anybody else is sent away.
    pub fn wait(&self, jobs: &dyn Jobs, me: &str, id: &str, limit: Duration) -> Result<Met> {
        let end = Instant::now() + limit;
        loop {
            match self.l.accept() {
                Ok((c, _)) => {
                    let left = end.saturating_duration_since(Instant::now());
                    if let Some(met) = met(c, jobs, me, id, left.min(Duration::from_secs(5))) {
                        return Ok(met);
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(e) => return Err(e),
            }
            if Instant::now() > end {
                return Err(Error::new(
                    ErrorKind::TimedOut,
                    "the helper did not start in time",
                ));
            }
        }
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.at);
    }
}

fn met(c: UnixStream, jobs: &dyn Jobs, me: &str, id: &str, limit: Duration) -> Option<Met> {
    c.set_nonblocking(false).ok()?;
    let pid = peer(&c).ok()?;
    if jobs.find(me) != Found::There(Some(pid)) {
        return None;
    }
    c.set_read_timeout(Some(limit.max(Duration::from_millis(1))))
        .ok()?;
    (line(&c).ok()? == id).then_some(Met(c))
}

/// The helper sends nothing after it until it has been answered, so no byte is lost in the buffer.
fn line(c: &UnixStream) -> Result<String> {
    let mut text = String::new();
    BufReader::new(c.take(LINE)).read_line(&mut text)?;
    text.strip_suffix('\n')
        .map(str::to_owned)
        .ok_or_else(|| bad("no whole line"))
}

/// The process at the other end.
fn peer(c: &UnixStream) -> Result<i32> {
    let mut pid = 0i32;
    let mut size = size_of::<i32>() as libc::socklen_t;
    let r = unsafe {
        libc::getsockopt(
            c.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &mut size,
        )
    };
    if r == 0 {
        Ok(pid)
    } else {
        Err(Error::last_os_error())
    }
}

/// The helper, waiting to be given the update.
pub struct Met(UnixStream);

impl Met {
    /// Returns once it is ready. The app keeps its own lock, and ends holding it: it is the same one.
    pub fn hand(mut self, lock: Option<&Lock>, limit: Duration) -> Result<()> {
        self.0.set_read_timeout(Some(limit))?;
        self.0.set_write_timeout(Some(limit))?;
        match lock {
            Some(l) => send(&self.0, l)?,
            None => self.0.write_all(&[WITHOUT])?,
        }
        let mut answer = [0];
        self.0.read_exact(&mut answer)?;
        if answer == [READY] {
            Ok(())
        } else {
            Err(bad("the helper did not say that it is ready"))
        }
    }
}

/// The helper's side. `fine` looks at everything that this update needs. Returns once the app knows that the helper is ready;
/// the journal is still the app's then.
pub fn receive(
    home: &Path,
    id: &str,
    limit: Duration,
    fine: impl FnOnce(Option<&Alone>) -> Result<()>,
) -> Result<Option<Alone>> {
    let mut c = UnixStream::connect(socket(home))?;
    c.set_read_timeout(Some(limit))?;
    c.write_all(format!("{id}\n").as_bytes())?;
    let lock = match get(&c)? {
        (WITH_LOCK, Some(fd)) => Some(Alone::received(home, fd)?),
        (WITHOUT, None) => None,
        _ => return Err(bad("the app sent something else than an update")),
    };
    fine(lock.as_ref())?;
    c.write_all(&[READY])?;
    Ok(lock)
}

/// Room for one open file beside a message, aligned as it must be.
#[repr(C, align(8))]
struct Beside([u8; 64]);

fn message(
    byte: &mut u8,
    beside: &mut Beside,
    f: impl FnOnce(&mut libc::msghdr) -> isize,
) -> isize {
    let mut part = libc::iovec {
        iov_base: std::ptr::from_mut(byte).cast(),
        iov_len: 1,
    };
    let mut m: libc::msghdr = unsafe { std::mem::zeroed() };
    m.msg_iov = &mut part;
    m.msg_iovlen = 1;
    m.msg_control = beside.0.as_mut_ptr().cast();
    m.msg_controllen = unsafe { libc::CMSG_SPACE(size_of::<i32>() as u32) };
    f(&mut m)
}

fn send(c: &UnixStream, lock: &Lock) -> Result<()> {
    let fd = lock.as_fd().as_raw_fd();
    let sent = message(&mut { WITH_LOCK }, &mut Beside([0; 64]), |m| unsafe {
        let h = libc::CMSG_FIRSTHDR(m);
        (*h).cmsg_level = libc::SOL_SOCKET;
        (*h).cmsg_type = libc::SCM_RIGHTS;
        (*h).cmsg_len = libc::CMSG_LEN(size_of::<i32>() as u32);
        std::ptr::copy_nonoverlapping((&raw const fd).cast(), libc::CMSG_DATA(h), size_of::<i32>());
        libc::sendmsg(c.as_raw_fd(), m, 0)
    });
    if sent == 1 {
        Ok(())
    } else {
        Err(Error::last_os_error())
    }
}

fn get(c: &UnixStream) -> Result<(u8, Option<OwnedFd>)> {
    let mut byte = 0;
    let mut got = None;
    let n = message(&mut byte, &mut Beside([0; 64]), |m| unsafe {
        let n = libc::recvmsg(c.as_raw_fd(), m, 0);
        let h = libc::CMSG_FIRSTHDR(m);
        if n > 0
            && !h.is_null()
            && (*h).cmsg_level == libc::SOL_SOCKET
            && (*h).cmsg_type == libc::SCM_RIGHTS
            && (*h).cmsg_len == libc::CMSG_LEN(size_of::<i32>() as u32)
        {
            let mut fd = -1i32;
            std::ptr::copy_nonoverlapping(
                libc::CMSG_DATA(h),
                (&raw mut fd).cast(),
                size_of::<i32>(),
            );
            // Not for the programs that the helper starts: they would hold the lock.
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            got = Some(OwnedFd::from_raw_fd(fd));
        }
        n
    });
    match n {
        0 => Err(ErrorKind::UnexpectedEof.into()),
        1.. => Ok((byte, got)),
        _ => Err(Error::last_os_error()),
    }
}
