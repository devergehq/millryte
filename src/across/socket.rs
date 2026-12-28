//! Reads a socket of this Mac. The launcher takes this file in, so it needs nothing else of the library.

use std::borrow::Borrow;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;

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
