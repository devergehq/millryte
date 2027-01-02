//! Calls over the link, one stream for each. The Mac with the records takes them, and a joined one opens them.
//!
//! What is in them is not known here: see `src/across`. Its functions can take seconds, so none is called on a thread of the link or with
//! its lock held.

use super::joined::after;
use super::speaks::Between;
use super::wire::{self, why};
use super::{net, words, Before, Inner, Joined, Link, LinkState, State};
use crate::across::check::{self, Code, Refused};
use crate::across::link::{Answers, Road, Stream};
use quinn::{Connection, RecvStream, SendStream};
use std::future::{poll_fn, Future};
use std::io::{Cursor, ErrorKind, Read, Write};
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::task::{ready, Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

#[path = "back.rs"]
pub(super) mod back;
#[path = "carry.rs"]
pub mod carry;

/// Streams of one Mac at once, and of all together. A call takes its place until it has ended, also if nobody waits for it any more, and a
/// new connection does not begin at zero. So it is more than one Mac may have running: `stop` needs room, too, and after a break each call
/// can be there twice.
pub(super) const OF_ONE: usize = 512;
pub(super) const SERVED: usize = 1536;
/// For one read or write, until somebody says otherwise.
const LIMIT: Duration = Duration::from_secs(30);
/// How long the app waits at its end for calls that still run. The agreement gives those that do not wait five seconds.
const ENDING: Duration = Duration::from_secs(6);
/// After an answer was given out, for all of it to arrive. A connection that is closed before that loses the rest.
const ARRIVES: Duration = Duration::from_secs(1);

/// Counts a stream until its answer has arrived, also one whose call never ends. Not the place of its stream: a Mac that has gone to sleep would keep all of them.
struct Sending(Arc<AtomicUsize>);

impl Sending {
    fn new(all: &Arc<AtomicUsize>) -> Sending {
        all.fetch_add(1, SeqCst);
        Sending(all.clone())
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}

struct Wakes(Thread);

impl Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Waits on this thread, with no need of the link's runtime: that one can end first. `None`: the time was up.
fn wait<F: Future>(limit: Option<Duration>, f: F) -> Option<F::Output> {
    let mut f = pin!(f);
    let wakes = Waker::from(Arc::new(Wakes(thread::current())));
    let end = limit.and_then(|l| Instant::now().checked_add(l));
    loop {
        if let Poll::Ready(t) = f.as_mut().poll(&mut Context::from_waker(&wakes)) {
            return Some(t);
        }
        match end.map(|e| e.saturating_duration_since(Instant::now())) {
            None => thread::park(),
            Some(Duration::ZERO) => return None,
            Some(left) => thread::park_timeout(left),
        }
    }
}

/// Both ends of a stream. **Each keeps the whole connection, and with it the UDP port, for as long as it is there**, also after the end of
/// that connection. A call can run for hours after it, so the ends are let go of then, and not when the call ends.
struct Ends {
    /// `None` once they were let go of.
    both: Option<(SendStream, RecvStream)>,
    /// Ends when the other side stops reading, when all of a finished answer has arrived, or with the connection. `None` after that.
    stops: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    /// What had arrived when they were let go of and was not read yet, and how it ended.
    left: Cursor<Vec<u8>>,
    end: Option<ErrorKind>,
}

impl Ends {
    /// Only for a connection that has ended. Nothing more can arrive or be sent then.
    fn let_go(&mut self) {
        self.stops = None;
        let Some((_, mut from)) = self.both.take() else {
            return;
        };
        let mut left = vec![];
        self.end = loop {
            let next = pin!(from.read_chunk(usize::MAX, true));
            match next.poll(&mut Context::from_waker(Waker::noop())) {
                Poll::Ready(Ok(Some(piece))) => left.extend_from_slice(&piece.bytes),
                Poll::Ready(Ok(None)) => break None,
                Poll::Ready(Err(e)) => break Some(std::io::Error::from(e).kind()),
                Poll::Pending => break Some(ErrorKind::NotConnected),
            }
        };
        self.left = Cursor::new(left);
    }

    fn stopped(&mut self, cx: &mut Context) -> Poll<()> {
        // One that has ended may not be asked again.
        if let Some(stops) = &mut self.stops {
            ready!(stops.as_mut().poll(cx));
            self.stops = None;
        }
        Poll::Ready(())
    }

    fn read(&mut self, cx: &mut Context, to: &mut [u8]) -> Poll<std::io::Result<usize>> {
        if let Some((_, from)) = &mut self.both {
            let n = ready!(pin!(from.read(to)).poll(cx));
            return Poll::Ready(n.map(|n| n.unwrap_or(0)).map_err(Into::into));
        }
        let n = self.left.read(to);
        Poll::Ready(match (n, self.end) {
            (Ok(0), Some(e)) if !to.is_empty() => Err(e.into()),
            (n, _) => n,
        })
    }

    fn write(&mut self, cx: &mut Context, all: &[u8]) -> Poll<std::io::Result<usize>> {
        let Some((to, _)) = &mut self.both else {
            return Poll::Ready(Err(ErrorKind::NotConnected.into()));
        };
        Pin::new(to).poll_write(cx, all).map_err(Into::into)
    }
}

/// A stream of the link. **Only what was finished looks finished at the other end**: `quinn` would also finish one that is dropped, and
/// half an answer would pass for a whole one.
struct Quic {
    ends: Arc<Mutex<Ends>>,
    limit: Option<Duration>,
    finished: bool,
    /// A write has failed, so something is missing. No later one may hide that.
    lacks: bool,
}

impl Quic {
    fn new((to, from): (SendStream, RecvStream)) -> Quic {
        let stopped = to.stopped();
        let ends = Ends {
            both: Some((to, from)),
            stops: Some(Box::pin(async move { drop(stopped.await) })),
            left: Cursor::default(),
            end: None,
        };
        Quic {
            ends: Arc::new(Mutex::new(ends)),
            limit: Some(LIMIT),
            finished: false,
            lacks: false,
        }
    }

    fn refuse(mut self, why: &Refused) {
        // It fits into what is sent without waiting. Whoever takes the streams must not stand still here.
        self.limit = Some(Duration::from_secs(1));
        let _ = writeln!(self, "{}", why.line()).and_then(|()| self.finish());
    }
}

impl Read for Quic {
    /// What has arrived comes first, also after the connection has ended. Then an end that nobody has said is an error.
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        // The lock is only held for each look, and not while this waits.
        let reads = poll_fn(|cx| self.ends.lock().unwrap().read(cx, to));
        wait(self.limit, reads).unwrap_or(Err(ErrorKind::WouldBlock.into()))
    }
}

impl Write for Quic {
    fn write(&mut self, all: &[u8]) -> std::io::Result<usize> {
        if self.lacks {
            return Err(ErrorKind::BrokenPipe.into());
        }
        let writes = poll_fn(|cx| self.ends.lock().unwrap().write(cx, all));
        let done = wait(self.limit, writes).unwrap_or(Err(ErrorKind::WouldBlock.into()));
        self.lacks = done.is_err();
        done
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Stream for Quic {
    fn finish(&mut self) -> std::io::Result<()> {
        if self.lacks {
            return Err(ErrorKind::BrokenPipe.into());
        }
        match &mut self.ends.lock().unwrap().both {
            Some((to, _)) => to.finish()?,
            None => return Err(ErrorKind::NotConnected.into()),
        }
        self.finished = true;
        Ok(())
    }

    fn limit(&mut self, limit: Option<Duration>) -> std::io::Result<()> {
        self.limit = limit;
        Ok(())
    }

    fn gone(&mut self) -> bool {
        let wakes = Waker::from(Arc::new(Wakes(thread::current())));
        let mut ends = self.ends.lock().unwrap();
        ends.stopped(&mut Context::from_waker(&wakes)).is_ready()
    }
}

impl Drop for Quic {
    fn drop(&mut self) {
        // What is left of them says when the answer has arrived.
        let both = self.ends.lock().unwrap().both.take();
        if let Some((mut to, _from)) = both.filter(|_| !self.finished) {
            let _ = to.reset(wire::code(why::DONE));
        }
    }
}

/// The link for whoever sends calls or answers them. It does not keep the link alive.
#[derive(Clone)]
pub struct Handle(Weak<Inner>);

impl Link {
    pub fn handle(&self) -> Handle {
        Handle(Arc::downgrade(&self.0))
    }
}

impl Handle {
    pub(super) fn inner(&self) -> Option<Arc<Inner>> {
        self.0.upgrade()
    }

    /// The records are on another Mac, also if this one has to join it again.
    pub fn joined(&self) -> bool {
        let i = self.0.upgrade();
        i.is_some_and(|i| i.look(State::is_joined, |b| b.road.joined))
    }
    /// Something that does not work for now, in a sentence, or that it works again.
    pub fn shows(&self, what: Option<String>) {
        if let Some(i) = self.0.upgrade() {
            i.lock().not_told = what;
        }
    }
}

/// How a call would get to the Mac with the records.
#[derive(Clone)]
pub(super) struct Way {
    joined: bool,
    /// Between which Macs it leads. `None` if this one has joined none.
    between: Option<Between>,
    pub(super) to: Result<(Connection, String), Refused>,
}

impl State {
    pub(super) fn way(&self) -> Way {
        let not = |code, why: String| Err(Refused::new(code, why));
        let to = match (self.joined(), &self.up) {
            // Not under an old key: that does not pass by waiting.
            _ if self.is_moving() && !self.moves.is_unfinished() => {
                not(Code::Moving, words::MOVES_HERE.into())
            }
            (Some(j), Some(c)) if j.state == LinkState::Connected => Ok((c.clone(), j.name)),
            (Some(j), _) => not(code(j.state), words::no_call(&j)),
            (None, _) => not(
                Code::Unavailable,
                "This Mac has not joined another one".into(),
            ),
        };
        let between = self.book().and_then(|b| {
            let records = b.records.as_ref()?.id.clone();
            let this = b.id.clone();
            Some(Between { this, records })
        });
        Way {
            joined: self.is_joined(),
            between,
            to,
        }
    }
}

fn code(s: LinkState) -> Code {
    match s {
        LinkState::Removed | LinkState::JoinAgain => Code::NotApproved,
        LinkState::Versions(_) => Code::Versions,
        _ => Code::Unavailable,
    }
}

impl Road for Handle {
    fn open_to(&self, only: Option<&Between>) -> Result<Box<dyn Stream>, Refused> {
        let not = |why: String| Refused::new(Code::Unavailable, why);
        let ending = || not("Millryte is ending".into());
        let i = self.0.upgrade().ok_or_else(ending)?;
        if i.quits.load(SeqCst) {
            return Err(ending());
        }
        let way = i.look(State::way, |b: &Before| b.road.clone());
        // Without any it is as while the link is down: this Mac can join the same one again.
        if let (Some(only), Some(now)) = (only, &way.between) {
            if only != now {
                return Err(Refused {
                    code: Code::OtherMac,
                    // An `ask` hears it, too, so it does not say that nothing was done.
                    text: "This Mac has joined another one meanwhile.".into(),
                });
            }
        }
        let (conn, name) = way.to?;
        // Looked at once, so that nobody waits.
        let opens = pin!(conn.open_bi()).poll(&mut Context::from_waker(Waker::noop()));
        match opens {
            Poll::Ready(Ok(both)) => Ok(Box::new(Quic::new(both))),
            // The connection has just ended, and the link has not heard of it yet.
            Poll::Ready(Err(_)) if after(net::closed(&conn)) == LinkState::Removed => {
                let state = LinkState::Removed;
                let host = String::new();
                let why = words::no_call(&Joined { name, host, state });
                Err(Refused::new(code(state), why))
            }
            Poll::Ready(Err(_)) => Err(not(words::just_lost(&name))),
            Poll::Pending => Err(not(words::too_many_calls(&name))),
        }
    }
}

impl check::Approved for Handle {
    fn while_approved<T>(&self, id: &str, f: impl FnOnce(&check::Mac) -> T) -> Option<T> {
        Link(self.0.upgrade()?).while_approved(id, |m| {
            f(&check::Mac {
                name: m.name.clone(),
                sign_off: m.sign_off,
            })
        })
    }
}

/// What `Calls` hears, one after the other and in this order.
pub(super) enum News {
    /// A Mac is on the list, so one could call soon.
    Wanted,
    /// `mac.json` says that this Mac has the records: at the start, and since a Mac was approved.
    Records,
    Role,
    Removed(String),
}

/// Nothing runs any more for another Mac. Without a word that this one has joined, that is taken back.
pub(super) struct Ready(mpsc::Sender<()>);

impl Ready {
    pub(super) fn joined(self) {
        let _ = self.0.send(());
    }
}

impl Inner {
    /// Never waits, so it may be said with the lock held. The thread for it begins with the first news.
    pub(super) fn news(self: &Arc<Self>, mut what: News) {
        if self.with.calls.is_none() {
            return;
        }
        let mut to = self.news.lock().unwrap();
        if let Some(to) = &*to {
            match to.send(what) {
                Ok(()) => return,
                Err(e) => what = e.0,
            }
        }
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(what);
        *to = Some(tx);
        let link = Arc::downgrade(self);
        let hears = move || {
            for what in rx {
                let Some(i) = link.upgrade() else { return };
                i.hears_of(what);
            }
        };
        if let Err(e) = thread::Builder::new().name("calls".into()).spawn(hears) {
            crate::tell!("millryte: no thread for calls of other Macs: {e}");
        }
    }

    fn hears_of(self: &Arc<Self>, what: News) {
        match (what, &self.with.calls) {
            (News::Wanted, _) => {
                if let Err(e) = self.answers() {
                    crate::tell!("millryte: calls of other Macs are refused: {e}");
                }
            }
            (News::Records, Some(calls)) if !self.quits.load(SeqCst) => {
                calls.records(&Handle(Arc::downgrade(self)));
            }
            (News::Role, Some(calls)) if !self.quits.load(SeqCst) => {
                // Held to the end, as in `ask_before_joining`: this must not open again what the next join has just had closed.
                let mut has = self.answers.lock().unwrap();
                // The app can have begun to end while this waited for a join.
                if self.quits.load(SeqCst) {
                    return;
                }
                has.take_if(|(role, _)| *role != self.roles.load(SeqCst));
                calls.role_changed(&Handle(Arc::downgrade(self)));
            }
            (News::Removed(mac), _) => {
                // At the end of the app nobody is asked for any more. Its calls may still run.
                let has = || self.answers.lock().unwrap().as_ref().map(|h| h.1.clone());
                if let Some(a) = self.answers().ok().or_else(has) {
                    a.removed(&mac);
                }
            }
            _ => {}
        }
    }

    /// The one that answers calls. Another one after each change of the role, and after an error it is asked for again.
    fn answers(self: &Arc<Self>) -> Result<Arc<dyn Answers>, String> {
        let mut has = self.answers.lock().unwrap();
        let calls = self.with.calls.as_ref().ok_or("Nobody answers calls")?;
        if self.quits.load(SeqCst) {
            return Err("Millryte is ending there".into());
        }
        let role = self.roles.load(SeqCst);
        if let Some((_, a)) = has.as_ref().filter(|(of, _)| *of == role) {
            return Ok(a.clone());
        }
        let a = calls.answers(&Handle(Arc::downgrade(self)))?;
        *has = Some((role, a.clone()));
        Ok(a)
    }

    /// Nothing may be started any more for another Mac. `None`: nobody has to do with calls here.
    ///
    /// One thread has the whole step, with `answers` held until the join has come to something or to nothing. If it is nothing, also because
    /// nobody waits for it any more, that thread takes it back itself. So it is always taken back, and never after the next try has asked.
    pub(super) async fn before_joining(self: &Arc<Self>) -> Result<Option<Ready>, String> {
        let (tx, says) = oneshot::channel();
        let i = self.clone();
        let asks = move || i.ask_before_joining(tx);
        let none = |e: std::io::Error| format!("Millryte has no thread for it: {e}");
        thread::Builder::new().spawn(asks).map_err(none)?;
        says.await.map_err(|e| e.to_string())?
    }

    fn ask_before_joining(self: &Arc<Self>, says: oneshot::Sender<Result<Option<Ready>, String>>) {
        let _has = self.answers.lock().unwrap();
        // It can have taken a while to get here.
        if says.is_closed() {
            return;
        }
        // Also if nobody has given any answers since the app began: what the app before it has left running is known only there.
        let Some(calls) = &self.with.calls else {
            let _ = says.send(Ok(None));
            return;
        };
        if self.quits.load(SeqCst) {
            let _ = says.send(Err("Millryte is ending".into()));
            return;
        }
        let stays = match calls.before_joining() {
            Ok(()) => {
                let (ready, joined) = mpsc::channel();
                let _ = says.send(Ok(Some(Ready(ready))));
                joined.recv().is_err()
            }
            Err(why) => says.send(Err(why)).is_err(),
        };
        if stays && !self.quits.load(SeqCst) {
            calls.role_changed(&Handle(Arc::downgrade(self)));
        }
    }

    /// At the end of the app, once, and with the connections still there: the last answers go out over them.
    pub(super) fn end_calls(self: &Arc<Self>) {
        let i = self.clone();
        let (tx, done) = mpsc::channel();
        let ends = move || {
            if let Some(calls) = &i.with.calls {
                calls.ending();
            }
            let _ = tx.send(());
        };
        if thread::Builder::new().spawn(ends).is_ok() {
            let _ = done.recv_timeout(ENDING);
        }
        let until = Instant::now() + ARRIVES;
        while self.sending.load(SeqCst) > 0 && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn no(to: &mut dyn Stream, why: &Refused) {
    let _ = to
        .write_all(format!("{}\n", why.line()).as_bytes())
        .and_then(|()| to.finish());
}

/// Takes the calls of an approved Mac whose version fits, until the connection ends. `millryte` is its version.
pub(super) fn take(i: &Arc<Inner>, mac: &str, millryte: &str, conn: &Connection) {
    let (link, mac, c) = (Arc::downgrade(i), mac.to_owned(), conn.clone());
    let (moves, millryte) = (i.can_move(), millryte.to_owned());
    let takes = move || {
        let Some(i) = link.upgrade() else { return };
        let (served, roles, sending) = (i.served.clone(), i.roles.clone(), i.sending.clone());
        // Before the answers are asked for. If the role changes in between, this number is the old one and nothing is served. The other way
        // round, answers for the old role would pass for those of the new one.
        let mut role = roles.load(SeqCst);
        let mut answers = i.answers();
        let mut n = i.connections.fetch_add(1, SeqCst);
        drop(i);
        answers = answers.inspect(|a| a.connected(n));
        let mut open: Vec<Weak<Mutex<Ends>>> = vec![];
        while let Some(Ok(both)) = wait(None, c.accept_bi()) {
            // Those that came before the end are still given out after it, also for a Mac that was removed.
            // And whoever answers them was made for the role that this Mac had, and does not begin anything once the app ends.
            let ended = link.upgrade().is_none_or(|i| i.ended.load(SeqCst));
            if ended || c.close_reason().is_some() {
                break;
            }
            // A Mac that gives its records away, or takes them back, still lets the same Macs in: this connection has to outlive that.
            if roles.load(SeqCst) != role {
                let Some(i) = link
                    .upgrade()
                    .filter(|i| i.lock().lets(&mac) == super::Lets::In)
                else {
                    break;
                };
                if let Ok(a) = &answers {
                    a.broke(n);
                }
                role = roles.load(SeqCst);
                answers = i.answers();
                n = i.connections.fetch_add(1, SeqCst);
                drop(i);
                answers = answers.inspect(|a| a.connected(n));
            }
            let stream = Quic::new(both);
            if moves {
                // Its first line has to be read before anybody can say no: while the records move, a line about that is the one that counts.
                let Some(place) = served.place(mac.clone()) else {
                    let why = "Too many calls of this Mac still run there. Try again later";
                    stream.refuse(&Refused::new(Code::Unavailable, why));
                    continue;
                };
                let (a, mac, link) = (answers.clone(), mac.clone(), link.clone());
                let (sending, ends) = (Sending::new(&sending), stream.ends.clone());
                let millryte = millryte.clone();
                open.retain(|e| e.strong_count() > 0);
                open.push(Arc::downgrade(&ends));
                let _ = thread::Builder::new().spawn(move || {
                    let _sending = sending;
                    let Ok((is_move, mut stream)) = carry::look(stream) else {
                        return;
                    };
                    let i = link.upgrade();
                    let (moving, only_moves) = i.as_ref().map_or((false, false), |i| {
                        let s = i.lock();
                        (s.is_moving(), s.only_moves(&mac))
                    });
                    match (i, a) {
                        (Some(i), _) if is_move => carry::hears(&i, &mac, &millryte, stream),
                        _ if only_moves => {
                            let why = "This Mac is not approved there";
                            no(stream.as_mut(), &Refused::new(Code::NotApproved, why));
                        }
                        (_, Err(why)) if !moving => {
                            no(stream.as_mut(), &Refused::new(Code::Unavailable, why));
                        }
                        (Some(i), Ok(a)) if !moving => {
                            // A call can run for hours after the link has ended.
                            drop(i);
                            a.serve(&mac, n, stream);
                        }
                        _ => no(stream.as_mut(), &Refused::new(Code::Moving, words::MOVING)),
                    }
                    drop(place);
                    let arrived = poll_fn(|cx| ends.lock().unwrap().stopped(cx));
                    let _ = wait(Some(ARRIVES), arrived);
                });
                continue;
            }
            if link.upgrade().is_some_and(|i| i.lock().is_moving()) {
                stream.refuse(&Refused::new(Code::Moving, words::MOVING));
                continue;
            }
            let refused = |why: &str| Refused::new(Code::Unavailable, why);
            match (&answers, served.place(mac.clone())) {
                (Err(why), _) => stream.refuse(&refused(why)),
                (_, None) => stream.refuse(&refused(
                    "Too many calls of this Mac still run there. Try again later",
                )),
                (Ok(a), Some(place)) => {
                    let (a, mac) = (a.clone(), mac.clone());
                    let (sending, ends) = (Sending::new(&sending), stream.ends.clone());
                    open.retain(|e| e.strong_count() > 0);
                    open.push(Arc::downgrade(&ends));
                    // Without a thread it is dropped, and the other Mac hears that.
                    let _ = thread::Builder::new().spawn(move || {
                        let _sending = sending;
                        a.serve(&mac, n, Box::new(stream));
                        drop(place);
                        let arrived = poll_fn(|cx| ends.lock().unwrap().stopped(cx));
                        let _ = wait(Some(ARRIVES), arrived);
                    });
                }
            }
        }
        // Not a second time: that would take the place of why it has ended, and nobody would hear any more that the other Mac has left.
        if c.close_reason().is_none() {
            c.close(wire::code(why::DONE), b"");
        }
        // Before anything that can wait. Their calls run on, and the port may be needed again at once.
        drop(c);
        for ends in open.iter().filter_map(Weak::upgrade) {
            ends.lock().unwrap().let_go();
        }
        if let Ok(a) = answers {
            a.broke(n);
        }
    };
    if thread::Builder::new()
        .name("calls".into())
        .spawn(takes)
        .is_err()
    {
        // It tries again.
        conn.close(wire::code(why::DONE), b"");
    }
}

#[cfg(test)]
mod tests {
    use super::super::joined::joined;
    use super::super::keep::{self, Role};
    use super::super::net::{Endpoint, Key, Lets};
    use super::super::{Joining, Mode, NotJoined, Pace, With};
    use super::*;
    use crate::across::link::Calls;
    use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
    use std::sync::atomic::AtomicBool;

    type Then = (&'static str, Arc<dyn Fn() + Send + Sync>);

    #[derive(Default)]
    struct Notes {
        heard: Mutex<Vec<&'static str>>,
        /// Happens in the moment when this is heard.
        then: Mutex<Option<Then>>,
    }

    struct Desk(Arc<Notes>);

    impl Desk {
        fn hears(&self, what: &'static str) {
            // Not with the lock held: whoever hears something else meanwhile would wait for it here, and not where the link lets it wait.
            let then = self.0.then.lock().unwrap().clone();
            if let Some((_, then)) = then.filter(|(when, _)| *when == what) {
                then();
            }
            self.0.heard.lock().unwrap().push(what);
        }
    }

    impl Calls for Desk {
        fn answers(&self, _: &Handle) -> Result<Arc<dyn Answers>, String> {
            self.hears("answers");
            Ok(Arc::new(Desk(self.0.clone())))
        }
        fn role_changed(&self, _: &Handle) {
            self.hears("role");
        }
        fn records(&self, _: &Handle) {
            self.hears("records");
        }
        fn before_joining(&self) -> Result<(), String> {
            self.hears("before_joining");
            Ok(())
        }
        fn ending(&self) {}
    }

    impl Answers for Desk {
        fn connected(&self, _: u64) {
            self.hears("connected");
        }
        fn serve(&self, _: &str, _: u64, _: Box<dyn Stream>) {
            self.hears("serve");
        }
        fn broke(&self, _: u64) {
            self.hears("broke");
        }
        fn removed(&self, _: &str) {}
    }

    pub(super) struct Both {
        pub(super) rt: tokio::runtime::Runtime,
        /// On the Mac with the records, and on the joined one.
        pub(super) there: Connection,
        pub(super) here: Connection,
        /// The one of the Mac with the records.
        pub(super) port: u16,
        pub(super) _ends: [Endpoint; 2],
    }

    impl Both {
        /// A wait that goes on for ever would take the whole run with it, and nobody would hear which test it was.
        #[track_caller]
        pub(super) fn within<T>(&self, f: impl Future<Output = T>) -> T {
            let limit = Duration::from_secs(30);
            match self
                .rt
                .block_on(async { tokio::time::timeout(limit, f).await })
            {
                Ok(t) => t,
                Err(_) => panic!("this does not end"),
            }
        }
    }

    /// A connection between two Macs, and nothing that looks after it.
    pub(super) fn connected() -> Both {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (there, here, port, ends) = rt.block_on(async {
            let (key, s) = (Key::generate(), Duration::from_secs(15));
            let id = key.public();
            let lets = Some((&[wire::LINK][..], Arc::new(|_: &_| Lets::In) as Arc<_>));
            // It chooses a free port itself. One that is looked for first can be taken before the end has it.
            let a = Endpoint::new(key, 0, s, lets).unwrap();
            let port = a.port();
            let b = Endpoint::new(Key::generate(), 0, s, None).unwrap();
            let at = [SocketAddr::from((Ipv4Addr::LOCALHOST, port))];
            let takes = async { a.accept().await.unwrap().accept().unwrap().await };
            let both = async { tokio::join!(takes, b.connect(id, &at, wire::LINK, s)) };
            let both = tokio::time::timeout(2 * s, both).await;
            let (there, here) = both.expect("the two do not connect");
            (there.unwrap(), here.unwrap(), port, [a, b])
        });
        Both {
            rt,
            there,
            here,
            port,
            _ends: ends,
        }
    }

    fn link(home: &std::path::Path) -> (Link, Arc<Notes>) {
        let notes = Arc::new(Notes::default());
        let link = Link::start(With {
            moving: None,
            own: None,
            home: home.into(),
            real: false,
            port: 0,
            pace: Pace::default(),
            near: |_| false,
            name: Box::new(|| "Mac".into()),
            tools: Box::new(Default::default),
            calls: Some(Box::new(Desk(notes.clone()))),
            still: Box::new(|write| {
                write();
                Ok(())
            }),
        });
        (link, notes)
    }

    fn broke(n: &Notes) -> Vec<&'static str> {
        let end = Instant::now() + Duration::from_secs(10);
        while !n.heard.lock().unwrap().contains(&"broke") {
            assert!(Instant::now() < end, "it does not end");
            thread::sleep(Duration::from_millis(5));
        }
        // For a `serve` on a thread of its own.
        thread::sleep(Duration::from_millis(200));
        n.heard.lock().unwrap().clone()
    }

    /// Also after the last Mac was removed. The tools ask for the sessions of this one there too.
    #[test]
    fn a_mac_that_has_the_records_says_so_at_its_start_also_with_no_other_mac() {
        for has in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            if has {
                let (b, _) = keep::begin(dir.path(), "Mac").unwrap();
                keep::save(dir.path(), &b).unwrap();
            }
            let (link, notes) = link(dir.path());
            let end = Instant::now() + Duration::from_secs(if has { 10 } else { 1 });
            while notes.heard.lock().unwrap().is_empty() && Instant::now() < end {
                thread::sleep(Duration::from_millis(5));
            }
            let want: &[&str] = if has { &["records"] } else { &[] };
            assert_eq!(*notes.heard.lock().unwrap(), want);
            // And what it says does not work is shown, for as long as it is so.
            if has {
                link.handle().shows(Some("Not now.".into()));
                let s = link.status().unwrap();
                assert_eq!((s.wrong.as_deref(), s.stays), (Some("Not now."), true));
                link.seen();
                assert!(link.status().unwrap().needs_attention());
                link.handle().shows(None);
                assert!(link.status().is_none_or(|s| s.wrong.is_none()));
            }
            link.shut_down();
        }
    }

    /// `quinn` still gives out what came before the end.
    #[test]
    fn a_stream_from_before_the_end_is_not_served_after_it() {
        for ended in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (link, notes) = link(dir.path());
            let c = connected();
            let (mut to, _from) = c.within(c.here.open_bi()).unwrap();
            c.within(to.write_all(b"{}\n")).unwrap();
            thread::sleep(Duration::from_millis(300));
            if ended {
                c.there.close(wire::code(why::REMOVED), b"");
            }
            take(&link.0, "laptop", "1", &c.there);
            if !ended {
                thread::sleep(Duration::from_millis(300));
                c.there.close(wire::code(why::REMOVED), b"");
            }
            let served = broke(&notes).contains(&"serve");
            assert_eq!(served, !ended);
        }
    }

    /// Whoever leaves can come again at once, also if one of its calls goes on for hours.
    #[test]
    fn the_port_is_free_after_the_end_although_calls_still_run() {
        let dir = tempfile::tempdir().unwrap();
        let (link, notes) = link(dir.path());
        let (ends, runs) = mpsc::channel::<()>();
        let runs = Mutex::new(runs);
        let call = move || {
            let _ = runs.lock().unwrap().recv_timeout(Duration::from_secs(60));
        };
        *notes.then.lock().unwrap() = Some(("serve", Arc::new(call)));
        let c = connected();
        take(&link.0, "laptop", "1", &c.there);
        // More than one, for the link has to let go of each of them, and not only of the newest.
        c.there.set_max_concurrent_bi_streams(3u32.into());
        let calls = [(); 3].map(|()| {
            let opens = async {
                let (mut to, from) = c.here.open_bi().await.unwrap();
                to.write_all(b"{}\n").await.unwrap();
                (to, from)
            };
            c.within(opens)
        });
        let until = |what: &str, f: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(5);
            while !f() {
                assert!(Instant::now() < end, "{what}");
                thread::sleep(Duration::from_millis(10));
            }
        };
        until("they are not served", &|| link.0.sending.load(SeqCst) == 3);
        c.here.close(wire::code(why::LEFT), b"");
        broke(&notes);
        // Nothing but the calls can have the port now.
        let port = c.port;
        c.within(c._ends[0].close());
        drop((calls, c));
        until("the port is still taken", &|| {
            UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok()
        });
        assert_eq!(link.0.sending.load(SeqCst), 3, "a call has ended");
        drop(ends);
        until("their places are still taken", &|| {
            link.0.sending.load(SeqCst) == 0
        });
    }

    /// A call that had arrived is run, and one that was cut off never looks whole.
    #[test]
    fn what_came_before_the_end_is_read_after_the_stream_was_let_go_of() {
        for whole in [true, false] {
            let c = connected();
            let (mut to, _from) = c.within(c.here.open_bi()).unwrap();
            c.within(to.write_all(b"a line\nand more")).unwrap();
            if whole {
                to.finish().unwrap();
            }
            let mut stream = Quic::new(c.within(c.there.accept_bi()).unwrap());
            let mut first = [0; 7];
            stream.read_exact(&mut first).unwrap();
            assert!(!stream.gone());
            thread::sleep(Duration::from_millis(300));
            c.there.close(wire::code(why::REMOVED), b"");
            stream.ends.lock().unwrap().let_go();
            let mut rest = vec![];
            assert_eq!(stream.read_to_end(&mut rest).is_ok(), whole);
            assert_eq!((&first, &*rest), (b"a line\n", &b"and more"[..]));
            assert!(stream.gone() && stream.gone());
            assert!(stream.write(b"x").is_err() && stream.finish().is_err());
        }
    }

    /// It is how this Mac hears that the other one has left.
    #[test]
    fn why_the_other_mac_has_ended_it_stays_known() {
        let dir = tempfile::tempdir().unwrap();
        let (link, notes) = link(dir.path());
        let c = connected();
        take(&link.0, "laptop", "1", &c.there);
        c.here.close(wire::code(why::LEFT), b"");
        broke(&notes);
        assert_eq!(net::closed(&c.there), Some(why::LEFT));
    }

    #[test]
    fn nothing_made_for_one_role_answers_in_another() {
        // It can change at any moment, also while somebody is only being asked for.
        for when in ["answers", "connected"] {
            let dir = tempfile::tempdir().unwrap();
            let (link, notes) = link(dir.path());
            let (roles, once) = (link.0.roles.clone(), AtomicBool::new(true));
            let changes = move || {
                roles.fetch_add(once.swap(false, SeqCst).into(), SeqCst);
            };
            *notes.then.lock().unwrap() = Some((when, Arc::new(changes)));
            let c = connected();
            let (mut to, _from) = c.within(c.here.open_bi()).unwrap();
            c.within(to.write_all(b"{}\n")).unwrap();
            take(&link.0, "laptop", "1", &c.there);
            assert_eq!(broke(&notes), ["answers", "connected", "broke"], "{when}");
            assert!(c.there.close_reason().is_some());
            // Before anybody has heard of the new role.
            assert!(link.0.answers().is_ok() && link.0.answers().is_ok());
            let asked = notes.heard.lock().unwrap().clone();
            assert_eq!(asked.iter().filter(|h| **h == "answers").count(), 2);
        }
    }

    /// The other end sends as much as it may, and nobody reads it. Those that are given up make room again.
    #[test]
    fn what_nobody_reads_takes_only_so_much_memory() {
        let c = connected();
        c.there.set_max_concurrent_bi_streams(512u32.into());
        c.here.set_send_window(256 << 20);
        let some = vec![0; 2 << 20];
        let fills = |streams: usize| {
            let before = c.there.stats().udp_rx.bytes;
            let mut all = vec![];
            for _ in 0..streams {
                let (mut to, from) = c.within(c.here.open_bi()).unwrap();
                // It waits as soon as no more is taken.
                let _ = wait(Some(Duration::from_millis(2)), to.write_all(&some));
                all.push((to, from));
            }
            let (mut came, mut last) = (0, 1);
            while came != last {
                last = came;
                thread::sleep(Duration::from_millis(700));
                came = c.there.stats().udp_rx.bytes - before;
            }
            (all, came)
        };
        let about = |came: u64, most: u64| assert!(came >= most && came < most * 5 / 4, "{came}");
        let (few, came) = fills(8);
        about(came, 8 * u64::from(net::UNREAD));
        let (many, came) = fills(200);
        about(came, u64::from(net::UNREAD_IN_ALL - 8 * net::UNREAD));
        // Whoever serves them gives them up. Those that could not send anything are not there.
        let mut given_up = 0;
        while let Some(Ok(both)) = wait(Some(Duration::from_millis(300)), c.there.accept_bi()) {
            drop(both);
            given_up += 1;
        }
        assert!(given_up >= few.len() && many.len() == 200, "{given_up}");
        let (_again, came) = fills(8);
        assert!(came >= 8 * u64::from(net::UNREAD), "no room again: {came}");
    }

    fn joins_studio(link: &Link) -> keep::Records {
        let host = "Studio.local".to_owned();
        link.0.lock().joining = Some(Joining::Looking {
            host: host.clone(),
            so_far: None,
        });
        keep::Records {
            // A whole one, or `mac.json` could not be read again.
            id: "aa".repeat(32),
            name: "Studio".into(),
            host,
            last: None,
            removed: false,
            more: Default::default(),
        }
    }

    /// The disk fails just after `mac.json` was replaced. Taken for a no, the other Mac would take this one off its list, and the next start
    /// would find a joined Mac.
    #[test]
    fn a_first_join_counts_once_the_file_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let (link, _notes) = link(dir.path());
        let records = joins_studio(&link);
        // Or writing the key would be what fails.
        let (_, key) = keep::begin(dir.path(), "Mac").unwrap();
        let c = connected();
        let by = Instant::now() + Duration::from_secs(60);
        keep::fails::NEXT.set(true);
        let done = joined(&link.0, (0, by), &c.here, records, key);
        assert!(!keep::fails::NEXT.get(), "nothing failed");
        assert_eq!(done, Ok(()));
        assert!(link.handle().joined());
        let (role, _) = keep::role(dir.path()).unwrap().unwrap();
        assert_eq!(role, Role::Joined);
        c.within(c.there.closed());
        assert_eq!(net::closed(&c.there), Some(why::DONE));
        link.shut_down();
    }

    #[test]
    fn a_mac_that_comes_too_late_to_saving_does_not_join() {
        let dir = tempfile::tempdir().unwrap();
        let (link, _notes) = link(dir.path());
        let records = joins_studio(&link);
        let (c, again) = (connected(), records.clone());
        let by = Instant::now() - Duration::from_millis(1);
        let done = joined(&link.0, (0, by), &c.here, records, Key::generate());
        let late = NotJoined::NotSaved(words::NOT_READY.into());
        assert_eq!(done, Err(late));
        c.within(c.there.closed());
        assert_eq!(net::closed(&c.there), Some(why::LEFT));
        // With records of its own it is told what has taken the time.
        let key = Key::generate();
        let late = super::super::joined::write_joined(&link.0, (0, by), again, &key, Some("x"));
        assert_eq!(late, Err(NotJoined::OwnRecords(words::TOO_LONG.into())));
        assert!(!link.handle().joined() && !dir.path().join("mac.json").exists());
    }

    /// `answers` takes long, and the join is over before anybody could be asked.
    #[test]
    fn nobody_is_asked_for_a_join_that_is_over() {
        let dir = tempfile::tempdir().unwrap();
        let (link, notes) = link(dir.path());
        let slow = || thread::sleep(Duration::from_millis(600));
        *notes.then.lock().unwrap() = Some(("answers", Arc::new(slow)));
        let i = link.0.clone();
        let asks = thread::spawn(move || i.answers().is_ok());
        thread::sleep(Duration::from_millis(200));
        assert!(wait(Some(Duration::from_millis(100)), link.0.before_joining()).is_none());
        let end = Instant::now() + Duration::from_secs(30);
        while !asks.is_finished() {
            assert!(Instant::now() < end, "it still asks");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(asks.join().unwrap());
        thread::sleep(Duration::from_millis(300));
        assert_eq!(*notes.heard.lock().unwrap(), ["answers"]);
    }

    /// The first try is given up while it is being asked for, and the user tries again at once.
    #[test]
    fn a_late_yes_is_taken_back_before_the_next_try() {
        let dir = tempfile::tempdir().unwrap();
        let (link, notes) = link(dir.path());
        assert!(link.0.answers().is_ok());
        let slow = || thread::sleep(Duration::from_millis(500));
        *notes.then.lock().unwrap() = Some(("before_joining", Arc::new(slow)));
        assert!(wait(Some(Duration::from_millis(100)), link.0.before_joining()).is_none());
        let ready = wait(Some(Duration::from_secs(30)), link.0.before_joining()).unwrap();
        ready.unwrap().expect("nobody was asked").joined();
        thread::sleep(Duration::from_millis(300));
        let all = ["answers", "before_joining", "role", "before_joining"];
        assert_eq!(*notes.heard.lock().unwrap(), all);
    }

    /// The user leaves the other Mac and joins again at once, while what comes of leaving still goes on.
    #[test]
    fn a_join_waits_for_the_end_of_the_change_before_it() {
        let dir = tempfile::tempdir().unwrap();
        let (link, notes) = link(dir.path());
        let slow = || thread::sleep(Duration::from_millis(600));
        *notes.then.lock().unwrap() = Some(("role", Arc::new(slow)));
        link.0.news(News::Role);
        thread::sleep(Duration::from_millis(200));
        let ready = wait(Some(Duration::from_secs(30)), link.0.before_joining()).unwrap();
        ready.unwrap().expect("nobody was asked").joined();
        assert_eq!(*notes.heard.lock().unwrap(), ["role", "before_joining"]);
    }

    #[test]
    fn a_change_of_the_role_that_waited_for_a_join_is_not_said_after_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let (link, notes) = link(dir.path());
        // As while a join is asked for.
        let has = link.0.answers.lock().unwrap();
        link.0.news(News::Role);
        thread::sleep(Duration::from_millis(200));
        link.0.quits.store(true, SeqCst);
        drop(has);
        thread::sleep(Duration::from_millis(200));
        assert!(notes.heard.lock().unwrap().is_empty());
    }

    #[test]
    fn nothing_is_served_once_the_app_ends() {
        let dir = tempfile::tempdir().unwrap();
        let (link, notes) = link(dir.path());
        let i = link.0.clone();
        let ends = move || i.ended.store(true, SeqCst);
        *notes.then.lock().unwrap() = Some(("connected", Arc::new(ends)));
        let c = connected();
        let (mut to, _from) = c.within(c.here.open_bi()).unwrap();
        c.within(to.write_all(b"{}\n")).unwrap();
        take(&link.0, "laptop", "1", &c.there);
        assert_eq!(broke(&notes), ["answers", "connected", "broke"]);
        // It holds the link, which holds it.
        *notes.then.lock().unwrap() = None;
    }

    /// Its id is all zeros. Gives the ids of both.
    fn joined_to_studio(link: &Link, home: &std::path::Path, c: &Both) -> Between {
        let (mut b, k) = keep::begin(home, "Mac").unwrap();
        b.role = Role::Joined;
        b.records = Some(keep::Records {
            id: "00".repeat(32),
            name: "Studio".into(),
            host: "studio.local".into(),
            last: None,
            removed: false,
            more: Default::default(),
        });
        let between = Between {
            this: b.id.clone(),
            records: "00".repeat(32),
        };
        let mut s = link.0.lock();
        s.mode = Mode::Known(Box::new(b), k);
        (s.up, s.link) = (Some(c.here.clone()), LinkState::Connected);
        between
    }

    /// Also while `mac.json` has the new one already, and the connection is still that to the old one.
    #[test]
    fn a_stream_leads_to_no_other_mac_than_the_one_it_is_for() {
        let dir = tempfile::tempdir().unwrap();
        let (link, _) = link(dir.path());
        let c = connected();
        let studio = joined_to_studio(&link, dir.path(), &c);
        let other = Between {
            records: "11".repeat(32),
            ..studio.clone()
        };
        // This Mac has joined the same one with a new key.
        let new_key = Between {
            this: "22".repeat(32),
            ..studio.clone()
        };
        let handle = link.handle();
        // The other end takes no stream here, so there is room for one only.
        assert!(handle.open_to(Some(&studio)).is_ok());
        let looks = || {
            for right in [Some(&studio), None] {
                let r = handle.open_to(right).err().expect("there is room");
                assert_eq!(r.code, Code::Unavailable);
            }
            for wrong in [&other, &new_key] {
                let r = handle.open_to(Some(wrong)).err().expect("it is open");
                assert_eq!(r.code, Code::OtherMac);
                assert!(!r.text.contains("Nothing was done"), "{}", r.text);
            }
        };
        looks();
        let s = link.0.lock();
        link.0.on_disk(&s, looks);
        drop(s);
        // Joined to none, it can join the same one again. So that is no other Mac.
        link.0.lock().mode = Mode::Normal;
        let r = handle.open_to(Some(&studio)).err().unwrap();
        assert_eq!(r.code, Code::Unavailable);
    }

    /// The link itself notices the end a moment later.
    #[test]
    fn a_call_in_the_moment_of_the_end_says_whether_this_mac_was_removed() {
        for (said, code) in [
            (why::REMOVED, Code::NotApproved),
            (why::NOT_APPROVED, Code::NotApproved),
            (why::DONE, Code::Unavailable),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (link, _) = link(dir.path());
            let c = connected();
            joined_to_studio(&link, dir.path(), &c);
            assert!(link.handle().open().is_ok());
            c.there.close(wire::code(said), b"");
            c.within(c.here.closed());
            let r = link.handle().open().err().unwrap();
            assert_eq!(r.code, code, "{}", r.text);
            assert!(r.text.contains("Studio"), "{}", r.text);
        }
    }
}
