//! One stream to the other Mac. What makes the connection is not known here, and tests use a socket on one Mac in its place.
//!
//! What the link has to do for `serve.rs`: give each connection a number that is never used again, say `connected` before its first stream
//! and `broke` when it has ended, also for one that was replaced, and limit how many streams one connection has open.

use super::check::Refused;
pub use super::socket::Socket;
use crate::link::speaks::Between;
use crate::link::Handle;
use std::io::{Read, Result, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// One exchange. Each side writes, says that it has finished, and reads until the other has.
pub trait Stream: Read + Write + Send {
    /// Nothing more comes from this side.
    fn finish(&mut self) -> Result<()>;
    /// How long one read or write may take. `None` is without end. It may fail once the other side has ended, and what that side said can
    /// still be read then, also after a write or `finish` that failed.
    fn limit(&mut self, limit: Option<Duration>) -> Result<()>;
    /// The other side does not read any more, so nothing that is still written would arrive. Asked before `finish`. That it has said
    /// everything itself is no such end. If it still reads, the link unparks this thread once it stops. **A socket does not**, so whoever
    /// waits for it looks again now and then. If the other Mac sleeps or the link breaks without a word, it is gone once the connection has
    /// ended: after `Pace::silence`.
    fn gone(&mut self) -> bool;
}

/// The way from a joined Mac to the one with the records.
pub trait Road: Send + Sync {
    /// Or why not, with the name of the other Mac. Then nothing was sent. **It says so at once and does not wait for a connection:** an
    /// `ask` goes on with the age that its program wrote, and one that is too young could count as never run.
    ///
    /// With `only`, never to any other Mac, and as one step with choosing the connection. A look at `mac.json` before or after it would
    /// leave a gap: the file changes first. **Whoever cannot tell must not leave it out.**
    fn open_to(&self, only: Option<&Between>) -> std::result::Result<Box<dyn Stream>, Refused>;
    /// To whichever Mac this one has joined now.
    fn open(&self) -> std::result::Result<Box<dyn Stream>, Refused> {
        self.open_to(None)
    }
}

/// The Mac with the records, as the link sees it. **Each may be called on any thread, and none with a lock of the link held.**
pub trait Answers: Send + Sync {
    /// There is a new connection, with a number that is never used again. Before its first stream.
    fn connected(&self, connection: u64);
    /// Answers one stream, of which nothing was read yet, on a thread of its own. `mac` is the key that the connection has proved.
    fn serve(&self, mac: &str, connection: u64, stream: Box<dyn Stream>);
    /// It has ended, also if a new one has taken its place. Some of its streams may still be served.
    fn broke(&self, connection: u64);
    /// This Mac is not approved any more.
    fn removed(&self, mac: &str);
}

/// Answers one stream of the Mac with the records, of which nothing was read yet, on a thread of its own.
pub type Tells = Arc<dyn Fn(Box<dyn Stream>) + Send + Sync>;

/// What the link tells whoever sends calls and answers them. **None of it is called with a lock of the link held or on one of its threads,
/// and none on a Mac that never joined another one or let one in, but for `before_joining`.** Each can wait, but nothing else is said meanwhile.
pub trait Calls: Send + Sync {
    /// Whoever answers calls here. Asked for at the start if a Mac is approved, otherwise when the first one connects, and again after
    /// `role_changed`. After an error every call is refused with this text, and the next connection asks again.
    fn answers(&self, link: &Handle) -> std::result::Result<Arc<dyn Answers>, String>;
    /// Look again at `link.joined()`. At the start of a joined Mac, after it has joined or left, and when `before_joining` came to nothing
    /// although it had said yes, or had said nothing in time.
    fn role_changed(&self, link: &Handle);
    /// `mac.json` says that this Mac has the records: at its start, also when no Mac is approved any more, and each time one was approved.
    fn records(&self, _link: &Handle) {}
    /// This Mac is about to join another one, and after that nothing may run on its own records. With an error it does not join, and the
    /// user sees the text. **Whoever gives the error goes on answering calls by itself:** no `role_changed` follows. Said also
    /// if nobody has asked for `answers` since the app began. The other Mac waits for this one, so it has seven seconds. After them this Mac does not join, whatever is said then,
    /// and `role_changed` follows once this has returned.
    fn before_joining(&self) -> std::result::Result<(), String>;
    /// The records are moving to this Mac: the numbers and answers of the Mac that had them go into the ones here, from the copy `from` of its
    /// `calls.db`. All or nothing, and it can be done again. **Only once this is no error may a folder with records come into its place**, so
    /// whoever cannot do it has to say so. Never with a lock of the link held, nor the one of `mac.json`: this reads the role.
    fn take_in(&self, _from: &Path) -> std::result::Result<(), String> {
        Err("The answers to calls cannot be taken in".into())
    }
    /// The app ends. **The connections are still there, and new streams are still served**: from here on every call has to be refused, and an
    /// `ask` still has its answer. It waits for this, for six seconds at most, and then for another one until the answers have arrived.
    /// Nothing else is asked for any more, but it can still run, and `removed` can still come. **Whoever hears this stays closed, whatever
    /// comes after it:** something else can have been on its way at that moment.
    fn ending(&self);
    /// On a joined Mac: whoever answers for its sessions. Asked for with each question, on a thread of its own. With an error that one is
    /// refused with this text, and nothing was done.
    fn sessions(&self) -> std::result::Result<Tells, String> {
        Err("Millryte does not answer for the sessions there".into())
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
    fn gone(&mut self) -> bool {
        super::pass::is_gone(&self.0, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;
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
