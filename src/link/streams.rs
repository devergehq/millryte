//! Calls over the link, one stream for each. The Mac with the records takes them, and a joined one opens them.
//!
//! What is in them is not known here: see `src/across`. Its functions can take seconds, so none is called on a thread of the link or with
//! its lock held.

use super::joined::after;
use super::wire::{self, why};
use super::{net, words, Before, Inner, Joined, Link, LinkState, State};
use crate::across::check::{self, Code, Refused};
use crate::across::link::{Answers, Road, Stream};
use quinn::{Connection, RecvStream, SendStream};
use std::future::Future;
use std::io::{ErrorKind, Read, Write};
use std::pin::pin;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{mpsc, Arc, Weak};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// Streams of one Mac at once, and of all together. A call takes its place until it has ended, also if nobody waits for it any more, and a
/// new connection does not begin at zero. So it is more than one Mac may have running: `stop` needs room, too, and after a break each call
/// can be there twice.
pub(super) const OF_ONE: usize = 512;
pub(super) const SERVED: usize = 1536;
/// For one read or write, until somebody says otherwise.
const LIMIT: Duration = Duration::from_secs(30);
/// How long the app waits at its end for calls that still run. The agreement gives those that do not wait five seconds.
const ENDING: Duration = Duration::from_secs(6);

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

/// A stream of the link. **Only what was finished looks finished at the other end**: `quinn` would also finish one that is dropped, and
/// half an answer would pass for a whole one.
struct Quic {
    to: SendStream,
    from: RecvStream,
    limit: Option<Duration>,
    finished: bool,
    /// A write has failed, so something is missing. No later one may hide that.
    lacks: bool,
}

impl Quic {
    fn new((to, from): (SendStream, RecvStream)) -> Quic {
        Quic {
            to,
            from,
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
        match wait(self.limit, self.from.read(to)) {
            None => Err(ErrorKind::WouldBlock.into()),
            Some(n) => Ok(n?.unwrap_or(0)),
        }
    }
}

impl Write for Quic {
    fn write(&mut self, all: &[u8]) -> std::io::Result<usize> {
        if self.lacks {
            return Err(ErrorKind::BrokenPipe.into());
        }
        let done = match wait(self.limit, self.to.write(all)) {
            None => Err(ErrorKind::WouldBlock.into()),
            Some(n) => n.map_err(Into::into),
        };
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
        self.to.finish()?;
        self.finished = true;
        Ok(())
    }

    fn limit(&mut self, limit: Option<Duration>) -> std::io::Result<()> {
        self.limit = limit;
        Ok(())
    }
}

impl Drop for Quic {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.to.reset(wire::code(why::DONE));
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
    /// The records are on another Mac, also if this one has to join it again.
    pub fn joined(&self) -> bool {
        let i = self.0.upgrade();
        i.is_some_and(|i| i.look(State::is_joined, |b| b.road.joined))
    }
}

/// How a call would get to the Mac with the records.
#[derive(Clone)]
pub(super) struct Way {
    joined: bool,
    to: Result<(Connection, String), Refused>,
}

impl State {
    pub(super) fn way(&self) -> Way {
        let not = |code, why: String| Err(Refused::new(code, why));
        let to = match (self.joined(), &self.up) {
            (Some(j), Some(c)) if j.state == LinkState::Connected => Ok((c.clone(), j.name)),
            (Some(j), _) => not(code(j.state), words::no_call(&j)),
            (None, _) => not(
                Code::Unavailable,
                "This Mac has not joined another one".into(),
            ),
        };
        Way {
            joined: self.is_joined(),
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
    fn open(&self) -> Result<Box<dyn Stream>, Refused> {
        let not = |why: String| Refused::new(Code::Unavailable, why);
        let ending = || not("Millryte is ending".into());
        let i = self.0.upgrade().ok_or_else(ending)?;
        if i.ended.load(SeqCst) {
            return Err(ending());
        }
        let (conn, name) = i.look(State::way, |b: &Before| b.road.clone()).to?;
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
    Role,
    Removed(String),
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
            (News::Role, Some(calls)) if !self.ended.load(SeqCst) => {
                self.answers
                    .lock()
                    .unwrap()
                    .take_if(|(role, _)| *role != self.roles.load(SeqCst));
                calls.role_changed(&Handle(Arc::downgrade(self)));
            }
            (News::Removed(mac), _) => {
                if let Ok(a) = self.answers() {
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
        if self.ended.load(SeqCst) {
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

    /// Nothing may be started any more for another Mac. Says whether anybody was told so, who has to hear it if this Mac does not join.
    pub(super) async fn before_joining(self: &Arc<Self>) -> Result<bool, String> {
        let (tx, done) = oneshot::channel();
        let i = self.clone();
        let asks = move || {
            let _ = tx.send(i.ask_before_joining());
        };
        let none = |e: std::io::Error| format!("Millryte has no thread for it: {e}");
        thread::Builder::new().spawn(asks).map_err(none)?;
        done.await.map_err(|e| e.to_string())?
    }

    fn ask_before_joining(&self) -> Result<bool, String> {
        let has = self.answers.lock().unwrap();
        let role = self.roles.load(SeqCst);
        match (&*has, &self.with.calls) {
            (Some((of, _)), Some(calls)) if *of == role => calls.before_joining().map(|()| true),
            _ => Ok(false),
        }
    }

    /// At the end of the app, once.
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
    }
}

/// Takes the calls of an approved Mac whose version fits, until the connection ends.
pub(super) fn take(i: &Arc<Inner>, mac: &str, conn: &Connection) {
    let (link, mac, c) = (Arc::downgrade(i), mac.to_owned(), conn.clone());
    let takes = move || {
        let Some(i) = link.upgrade() else { return };
        let answers = i.answers();
        let n = i.connections.fetch_add(1, SeqCst);
        let (served, roles) = (i.served.clone(), i.roles.clone());
        let role = roles.load(SeqCst);
        drop(i);
        let answers = answers.inspect(|a| a.connected(n));
        while let Some(Ok(both)) = wait(None, c.accept_bi()) {
            // Those that came before the end are still given out after it, also for a Mac that was removed.
            // And whoever answers them was made for the role that this Mac had.
            if c.close_reason().is_some() || roles.load(SeqCst) != role {
                break;
            }
            let stream = Quic::new(both);
            let refused = |why: &str| Refused::new(Code::Unavailable, why);
            match (&answers, served.place(mac.clone())) {
                (Err(why), _) => stream.refuse(&refused(why)),
                (_, None) => stream.refuse(&refused(
                    "Too many calls of this Mac still run there. Try again later",
                )),
                (Ok(a), Some(place)) => {
                    let (a, mac) = (a.clone(), mac.clone());
                    // Without a thread it is dropped, and the other Mac hears that.
                    let _ = thread::Builder::new().spawn(move || {
                        let _place = place;
                        a.serve(&mac, n, Box::new(stream));
                    });
                }
            }
        }
        c.close(wire::code(why::DONE), b"");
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
