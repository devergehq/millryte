//! One stream to the other Mac. What makes the connection is not known here, and tests use a socket on one Mac in its place.

use super::check::Refused;
use std::io::{Read, Result, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// One exchange. Each side writes, says that it has finished, and reads until the other has.
pub trait Stream: Read + Write + Send {
    /// Nothing more comes from this side.
    fn finish(&mut self) -> Result<()>;
    /// How long one read or write may take. `None` is without end.
    fn limit(&mut self, limit: Option<Duration>) -> Result<()>;
}

/// The way from a joined Mac to the one with the records.
pub trait Road: Send + Sync {
    /// Or why not, with the name of the other Mac. Then nothing was sent.
    fn open(&self) -> std::result::Result<Box<dyn Stream>, Refused>;
}

impl Stream for UnixStream {
    fn finish(&mut self) -> Result<()> {
        self.shutdown(std::net::Shutdown::Write)
    }
    fn limit(&mut self, limit: Option<Duration>) -> Result<()> {
        self.set_read_timeout(limit)?;
        self.set_write_timeout(limit)
    }
}
