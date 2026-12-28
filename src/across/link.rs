//! One stream to the other Mac. What makes the connection is not known here, and tests use a socket on one Mac in its place.
//!
//! What the link has to do for `serve.rs`: give each connection a number that is never used again, say `connected` before its first stream
//! and `broke` when it has ended, also for one that was replaced, and limit how many streams one connection has open.

use super::check::Refused;
use std::borrow::Borrow;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// One exchange. Each side writes, says that it has finished, and reads until the other has.
pub trait Stream: Read + Write + Send {
    /// Nothing more comes from this side.
    fn finish(&mut self) -> Result<()>;
    /// How long one read or write may take. `None` is without end. It may fail once the other side has ended, and what that side said can
    /// still be read then, also after a write or `finish` that failed.
    fn limit(&mut self, limit: Option<Duration>) -> Result<()>;
}

/// The way from a joined Mac to the one with the records.
pub trait Road: Send + Sync {
    /// Or why not, with the name of the other Mac. Then nothing was sent. **It says so at once and does not wait for a connection:** an
    /// `ask` goes on with the age that its program wrote, and one that is too young could count as never run.
    fn open(&self) -> std::result::Result<Box<dyn Stream>, Refused>;
}

/// A socket on this Mac. **Read one only through this.** When the other side closes only its own direction, macOS sometimes does not wake one
/// that waits in `read`, and it waits for good: about 40 times in 100,000. One that waits in `poll` is always woken.
pub struct Socket<T>(pub T);

impl<T: Borrow<UnixStream>> Read for Socket<T> {
    fn read(&mut self, to: &mut [u8]) -> Result<usize> {
        let mut c: &UnixStream = self.0.borrow();
        let wait = match c.read_timeout()? {
            Some(t) => i32::try_from(t.as_millis()).unwrap_or(i32::MAX).max(1),
            None => -1,
        };
        let mut p = libc::pollfd {
            fd: c.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        match unsafe { libc::poll(&mut p, 1, wait) } {
            0 => Err(ErrorKind::WouldBlock.into()),
            // Interrupted, too. Whoever reads tries again.
            n if n < 0 => Err(Error::last_os_error()),
            _ => c.read(to),
        }
    }
}

impl<T: Borrow<UnixStream>> Write for Socket<T> {
    fn write(&mut self, all: &[u8]) -> Result<usize> {
        self.0.borrow().write(all)
    }
    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

impl Stream for Socket<UnixStream> {
    fn finish(&mut self) -> Result<()> {
        self.0.shutdown(std::net::Shutdown::Write)
    }
    fn limit(&mut self, limit: Option<Duration>) -> Result<()> {
        self.0.set_read_timeout(limit)?;
        self.0.set_write_timeout(limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Shutdown;

    /// With a plain `read` this fails after a few thousand.
    #[test]
    fn whoever_reads_hears_of_every_end() {
        let one = |n: u32| {
            let (ours, theirs) = UnixStream::pair().unwrap();
            theirs
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            std::thread::scope(|s| {
                let hears = s.spawn(|| Socket(&theirs).read(&mut [0; 8]));
                // At another moment each time.
                for i in 0..n % 60 * 100 {
                    std::hint::black_box(i);
                }
                ours.shutdown(Shutdown::Write).unwrap();
                assert_eq!(hears.join().unwrap().unwrap(), 0);
            });
        };
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| (0..5000).for_each(one));
            }
        });
    }

    #[test]
    fn a_read_ends_with_its_time() {
        let (_ours, theirs) = UnixStream::pair().unwrap();
        let mut theirs = Socket(theirs);
        theirs.limit(Some(Duration::from_millis(50))).unwrap();
        let e = theirs.read(&mut [0; 8]).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::WouldBlock);
    }
}
