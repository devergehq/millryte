//! The lines of a move on the link: part 11 of docs/mac-agreement.md. Whoever reads one, and what the link itself does about it: listen, take a
//! list, give a file, fetch a copy, compare.
//!
//! What a line leads to is decided in `Steps`, and never here. **Nothing here is called with the lock on the state held**, and nothing here holds
//! it while it reads, writes, hashes or asks the steps.
//!
//! Without `With::moving` nothing of this happens, and no stream is even looked at.

use super::*;
use crate::fetching::{self, Fetching, Stop, PIECE, STILL};
use crate::link::moves::Says;
use crate::link::{find, joined, Mode};
use crate::move_lines::{Answer, Came, Checked, Line, May, Next, Other, Steps, Todo, What};
use crate::moving::{self, Ready, Sent};
use std::io::{BufRead, BufReader};
use std::path::Path;

/// Checks a copy that has arrived in this folder, see `moving::check_arrived`.
pub type Check = Box<dyn Fn(&Path, &Sent) -> Result<Ready, Vec<String>> + Send + Sync>;

/// Makes the steps of a move for this link. The handle does not keep the link alive.
pub type Begins = Box<dyn Fn(&Handle) -> Arc<dyn Steps> + Send + Sync>;

/// What the link needs so that records can move over it.
pub struct Moving {
    /// Asked for once, at the start, before the link opens anything.
    pub steps: Begins,
    /// The tools of this Mac, by name. A list has to have the same.
    pub tools: Vec<String>,
    pub check: Check,
}

/// How long this Mac listens for Old after `open`.
const AWAITS: Duration = Duration::from_secs(120);
/// Lines about a move that one Mac may have here at once, and all together. New asks for one file at a time, and Old for one thing.
pub(in crate::link) const OF_ONE_MOVE: usize = 16;
pub(in crate::link) const OF_ALL_MOVES: usize = 64;
/// So many bytes of a stream are looked at to see what it is about.
const LOOK: usize = 64;
/// And for so long. **It holds up nobody but its own stream.**
const LOOKS: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 30 });
/// How often somebody who waits looks whether the app ends.
const TICK: Duration = Duration::from_millis(100);
/// Until Old has compared what New found.
const COMPARES: Duration = Duration::from_secs(120);

type Reader = BufReader<Box<dyn Stream>>;

// ---------------------------------------------------------------- the first line of a stream

/// Whether a line that begins like this is about a move. `None`: that is not enough to tell.
fn about_a_move(begins: &[u8]) -> Option<bool> {
    let mut left = begins;
    for part in [&b"{"[..], b"\"move\""] {
        left = left.trim_ascii_start();
        if left.len() < part.len() {
            return if part.starts_with(left) {
                None
            } else {
                Some(false)
            };
        }
        left = match left.strip_prefix(part) {
            Some(rest) => rest,
            None => return Some(false),
        };
    }
    Some(true)
}

/// A stream of which the first bytes were read already. Whoever reads it gets them all the same.
struct Looked {
    first: Cursor<Vec<u8>>,
    rest: Quic,
}

impl Read for Looked {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        match self.first.read(to)? {
            0 => self.rest.read(to),
            n => Ok(n),
        }
    }
}

impl Write for Looked {
    fn write(&mut self, all: &[u8]) -> std::io::Result<usize> {
        self.rest.write(all)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.rest.flush()
    }
}

impl Stream for Looked {
    fn finish(&mut self) -> std::io::Result<()> {
        self.rest.finish()
    }
    fn limit(&mut self, limit: Option<Duration>) -> std::io::Result<()> {
        self.rest.limit(limit)
    }
    fn gone(&mut self) -> bool {
        self.rest.gone()
    }
}

/// Looks at the first bytes of a stream, `LOOK` at most and no longer than `LOOKS`, and says whether it is about a move. An error: it has ended
/// or said nothing in time, and nobody waits for an answer.
pub(super) fn look(mut stream: Quic) -> std::io::Result<(bool, Box<dyn Stream>)> {
    let (end, mut has) = (Instant::now() + LOOKS, vec![]);
    let is_move = loop {
        match about_a_move(&has) {
            Some(is) => break is,
            None if has.len() >= LOOK => break false,
            None => {}
        }
        stream.limit = Some(left(end)?);
        let mut some = [0; LOOK];
        match stream.read(&mut some[..LOOK - has.len()])? {
            0 => break false,
            n => has.extend_from_slice(&some[..n]),
        }
    };
    stream.limit = Some(LIMIT);
    let first = Cursor::new(has);
    let whole = Looked {
        first,
        rest: stream,
    };
    Ok((is_move, Box::new(whole)))
}

fn left(end: Instant) -> std::io::Result<Duration> {
    let left = end.saturating_duration_since(Instant::now());
    match left.is_zero() {
        true => Err(ErrorKind::TimedOut.into()),
        false => Ok(left),
    }
}

/// One line without its end, all of it before `end`. One that is too long comes back cut, and is longer than `check::LINE` then. `goes_on` is
/// asked now and then.
fn line(from: &mut Reader, end: Instant, goes_on: &dyn Fn() -> bool) -> std::io::Result<Vec<u8>> {
    let mut line = vec![];
    loop {
        if !goes_on() {
            return Err(ErrorKind::Interrupted.into());
        }
        from.get_mut().limit(Some(left(end)?.min(TICK)))?;
        let some = match from.fill_buf() {
            // Only this look was over.
            Err(e) if e.kind() == ErrorKind::WouldBlock => continue,
            some => some?,
        };
        if some.is_empty() {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        let stop = some.iter().position(|b| *b == b'\n');
        line.extend_from_slice(&some[..stop.unwrap_or(some.len())]);
        let used = stop.map_or(some.len(), |n| n + 1);
        from.consume(used);
        if stop.is_some() || line.len() > check::LINE {
            return Ok(line);
        }
    }
}

/// If it does not arrive, the other Mac asks again.
fn say(to: &mut Reader, text: &str) {
    let to = to.get_mut();
    let _ = to
        .limit(Some(STILL))
        .and_then(|()| to.write_all(format!("{text}\n").as_bytes()))
        .and_then(|()| to.finish());
}

// ---------------------------------------------------------------- a line has come in

fn not_now() -> Refused {
    // The same words as in `move_lines`: whoever has no part in a move does not hear that there is one.
    let why = "This cannot be said about this move now";
    Refused::new(Code::NotAllowed, why)
}

fn later(why: &str) -> Refused {
    Refused::new(Code::Unavailable, why)
}

fn versions() -> Refused {
    let text = "The records can only move between two Macs with the same version of Millryte. Nothing was done. Update Millryte on both Macs, then try again.";
    Refused {
        code: Code::Versions,
        text: text.into(),
    }
}

impl State {
    /// What that Mac may say about a move, and hear.
    fn says(&self, mac: &str) -> Option<Says> {
        let Mode::Known(b, _) = &self.mode else {
            return None;
        };
        if self.approved(mac) || self.joined_to() == Some(mac) {
            return Some(Says::Lines);
        }
        let tells = || self.tells.contains_key(mac).then_some(Says::OnlyHow);
        self.moves.may_say(b, mac).or_else(tells)
    }

    /// Whether that Mac is let in here because of a move and for nothing else. It gets no call answered and hears nothing about this Mac.
    pub(in crate::link) fn only_moves(&self, mac: &str) -> bool {
        self.let_in().iter().all(|m| m.id != mac)
    }

    /// The connection to that Mac, whichever of the two has made it, and the version of Millryte there.
    fn connected_to(&self, mac: &str) -> Option<(Connection, String)> {
        let open = self.open.get(mac);
        let open = open.filter(|o| o.said_hello && o.fits.is_none());
        let up = || {
            let to = self.book()?.records.as_ref()?;
            let up = self.up.as_ref().filter(|_| to.id == mac)?;
            Some((up.clone(), self.up_millryte.clone()))
        };
        let tells = || self.tells.get(mac)?.conn.clone();
        open.map(|o| (o.conn.clone(), o.millryte.clone()))
            .or_else(up)
            .or_else(tells)
    }
}

impl Inner {
    /// `None`: nothing moves over this link.
    fn moves(&self) -> Option<(&Moving, &Arc<dyn Steps>)> {
        Some((self.with.moving.as_ref()?, self.steps.get()?))
    }

    pub(in crate::link) fn can_move(&self) -> bool {
        self.moves().is_some()
    }

    /// The answer to `open` between two test copies, which are on one Mac. `Answer::read` takes only a name on the network.
    fn test_host(&self, to: &What, text: &[u8]) -> Option<Answer> {
        if self.with.real || *to != What::Open {
            return None;
        }
        let v: serde_json::Value = serde_json::from_slice(text).ok()?;
        let host = v["open"]["host"].as_str()?.to_owned();
        host.starts_with("localhost:")
            .then_some(Answer::Open { host })
    }

    /// That Mac says that this one is not on its list. It can wait for the disk.
    pub(in crate::link) fn not_approved(&self, mac: &str) {
        if let Some((_, steps)) = self.moves() {
            steps.not_approved(mac);
        }
    }
}

/// Answers a line about a move, on a thread of its own. `mac` is the key that the connection has proved, and `millryte` its version.
pub(super) fn hears(i: &Arc<Inner>, mac: &str, millryte: &str, stream: Box<dyn Stream>) {
    let mut stream = BufReader::new(stream);
    let Some((_, steps)) = i.moves() else { return };
    let Some(_place) = i.move_lines.place(mac.to_owned()) else {
        let no = later("Too much is being said about a move at once");
        return say(&mut stream, &no.line());
    };
    let Ok(text) = line(&mut stream, Instant::now() + LIMIT, &|| true) else {
        return;
    };
    let said = Line::read(&text).and_then(|l| {
        if i.quits.load(SeqCst) {
            return Err(later("Millryte is ending there"));
        }
        match i.lock().says(mac) {
            Some(Says::Lines) => {}
            Some(Says::OnlyHow) if l.what == What::How => {}
            _ => return Err(not_now()),
        }
        // Only here. Later on nobody would get the records any more.
        if l.what == What::Open && millryte != crate::version() {
            return Err(versions());
        }
        Ok(l)
    });
    let l = match said {
        Ok(l) => l,
        Err(no) => return say(&mut stream, &no.line()),
    };
    match steps.heard(mac, &l) {
        May::No(no) => say(&mut stream, &no.line()),
        May::Say(answer) => say(&mut stream, &answer.text()),
        May::Do(todo) => {
            if let Some(came) = does(i, mac, &l, todo, &mut stream) {
                steps.came(mac, &l.id, came);
            }
        }
    }
}

fn does(i: &Arc<Inner>, mac: &str, l: &Line, todo: Todo, stream: &mut Reader) -> Option<Came> {
    let (moving, steps) = i.moves()?;
    match (todo, &l.what) {
        (Todo::Listen, What::Open) => {
            let text = match i.awaits(mac) {
                Ok(host) => Answer::Open { host }.text(),
                Err(no) => no.line(),
            };
            say(stream, &text);
            None
        }
        (Todo::TakeOffer, What::Offer(offer)) => {
            let copy = offer.copy.clone();
            let tools: Vec<_> = moving.tools.iter().map(String::as_str).collect();
            // It has answered. After a no, Old knows as much as this Mac.
            let list = fetching::take_offer(&l.id, offer, &tools, stream).ok()?;
            let trial = offer.trial;
            Some(match fetching::note(&i.with.home, &list, trial) {
                Ok(()) => Came::Offered { copy, trial },
                Err(why) => Came::Failed { copy, why },
            })
        }
        (Todo::Give { again }, What::Fetch(ask)) => {
            let copy = ask.copy.clone();
            let Some(list) = steps.list(&l.id, &copy) else {
                let code = if again {
                    Code::Unavailable
                } else {
                    Code::NoCopy
                };
                let no = Refused::new(code, "This Mac does not have this copy whole");
                say(stream, &no.line());
                return Some(Came::NotWhole { copy });
            };
            let at = i.with.home.join("outgoing").join(&copy);
            // An error: New asks again for what it did not get.
            match fetching::give(&list, &at, ask, again, stream.get_mut().as_mut()) {
                Ok(false) => Some(Came::NotWhole { copy }),
                Ok(true) | Err(_) => None,
            }
        }
        (Todo::Compare { .. }, What::Checked(checked)) => {
            let compared = compare(steps, &l.id, checked, stream);
            match compared {
                Ok(Some(wrong)) => {
                    let answer = Answer::Checked {
                        wrong: wrong.clone(),
                    };
                    say(stream, &answer.text());
                    // What New has found counts here as well, and it knows that already.
                    let all = checked.wrong.iter().cloned().chain(wrong).collect();
                    let copy = checked.copy.clone();
                    Some(Came::Compared { copy, wrong: all })
                }
                // It broke off, and New says it again.
                Ok(None) => None,
                Err(no) => {
                    say(stream, &no.line());
                    None
                }
            }
        }
        // The steps do the others themselves. **Whatever does not fit is no yes.**
        _ => {
            say(stream, &later("This Mac cannot do that now").line());
            None
        }
    }
}

/// What Old finds when it compares. `None`: what New found did not arrive.
fn compare(
    steps: &Arc<dyn Steps>,
    id: &str,
    checked: &Checked,
    from: &mut Reader,
) -> Result<Option<Vec<String>>, Refused> {
    let bad = |why: &str| Refused::new(Code::Malformed, why);
    if checked.bytes > PIECE {
        let why = "What the other Mac found in the copy is too large";
        return Err(Refused::new(Code::TooLarge, why));
    }
    if checked.bytes == 0 {
        // Nothing is wrong, and nothing was found: that is no check.
        return match checked.wrong.is_empty() {
            true => Err(bad("It does not say what was found in the copy")),
            false => Ok(Some(vec![])),
        };
    }
    let list = steps.list(id, &checked.copy);
    let list = list.ok_or_else(|| later("This Mac cannot compare the copy now"))?;
    let mut text = vec![];
    let limited = from.get_mut().limit(Some(STILL));
    let read = limited.and_then(|()| from.take(checked.bytes).read_to_end(&mut text));
    if read.is_err() || text.len() as u64 != checked.bytes {
        return Ok(None);
    }
    let found: Ready = serde_json::from_slice(&text)
        .map_err(|_| bad("What was found in the copy cannot be read"))?;
    let sum = list.sha256().map_err(|e| later(&e.to_string()))?;
    if found.id != id || found.copy != checked.copy || found.sent != sum {
        return Err(bad("It was found in another copy"));
    }
    Ok(Some(moving::differs_from(list.sent(), &found)))
}

impl Inner {
    /// Listens for Old, and for nobody else that could not connect anyway. Gives the name that this Mac has on the network.
    fn awaits(self: &Arc<Self>, mac: &str) -> Result<String, Refused> {
        let cannot = || later("This Mac cannot be reached now");
        let host = match self.with.real {
            true => find::my_host().ok_or_else(cannot)?,
            // As with `Inner::there`: a test copy is on this Mac.
            false => format!("localhost:{}", self.with.port),
        };
        let mut hears = {
            let mut s = self.lock();
            s.awaited = Some((mac.to_owned(), crate::link::now() + AWAITS));
            self.settle(&mut s);
            s.hears.subscribe()
        };
        // Another program can have the port. Then Old would try for two minutes, and nobody would say why.
        let listens = wait(Some(self.with.pace.line), hears.wait_for(|h| *h));
        let listens = matches!(listens, Some(Ok(_)));
        listens.then_some(host).ok_or_else(cannot)
    }
}

// ---------------------------------------------------------------- this Mac says something

/// A new stream to this Mac, for a line about a move, and the version of Millryte there. **Not for anything else**: see `Road` and `Others`.
fn opens(i: &Arc<Inner>, mac: &str, how: bool) -> Result<(Quic, String), Refused> {
    let away = || later("The other Mac cannot be reached now");
    if i.quits.load(SeqCst) {
        return Err(later("Millryte is ending"));
    }
    let (conn, millryte) = {
        // As one step with the look at who it is.
        let s = i.lock();
        match s.says(mac) {
            Some(Says::Lines) => {}
            Some(Says::OnlyHow) if how => {}
            _ => return Err(not_now()),
        }
        s.connected_to(mac).ok_or_else(away)?
    };
    let opens = pin!(conn.open_bi()).poll(&mut Context::from_waker(Waker::noop()));
    match opens {
        Poll::Ready(Ok(both)) => Ok((Quic::new(both), millryte)),
        Poll::Ready(Err(_)) | Poll::Pending => Err(away()),
    }
}

/// The other Mac of a move, over the link.
struct To {
    link: Weak<Inner>,
    mac: String,
}

impl Other for To {
    fn ask(&self, l: &Line, limit: Duration) -> Option<Answer> {
        let end = Instant::now().checked_add(limit)?;
        // Something follows these lines. The link says them itself, see `Next`.
        if matches!(l.what, What::Offer(_) | What::Fetch(_) | What::Checked(_)) {
            return None;
        }
        let i = self.link.upgrade()?;
        let (mut stream, millryte) = opens(&i, &self.mac, l.what == What::How).ok()?;
        if l.what == What::Open && millryte != crate::version() {
            return Some(refused(versions()));
        }
        stream.limit = Some(limit);
        writeln!(stream, "{}", l.text()).ok()?;
        stream.finish().ok()?;
        // It is not kept alive by who waits, and the end of the app ends the waiting.
        let link = self.link.clone();
        drop(i);
        let goes_on = || link.upgrade().is_some_and(|i| !i.quits.load(SeqCst));
        let mut stream: Reader = BufReader::new(Box::new(stream));
        let text = line(&mut stream, end, &goes_on).ok()?;
        let of_a_test = || self.link.upgrade()?.test_host(&l.what, &text);
        let answer = of_a_test().or_else(|| Answer::read(&l.what, &text))?;
        if let Answer::Open { host } = &answer {
            let i = self.link.upgrade()?;
            if !joined::reaches(&i, &self.mac, host, end) {
                if !goes_on() {
                    return None;
                }
                let text = "The other Mac could not be reached from this one. Nothing was done. If macOS asks on either Mac whether Millryte may use the network, allow it, then try again.";
                return Some(refused(Refused {
                    code: Code::Unavailable,
                    text: text.into(),
                }));
            }
        }
        Some(answer)
    }
}

/// As if the other Mac had said it.
fn refused(no: Refused) -> Answer {
    let code = serde_json::json!(no.code);
    Answer::Refused {
        code: code.as_str().unwrap_or_default().into(),
        text: no.text,
    }
}

impl Link {
    /// The other Mac of a move, for `Steps::connected`.
    pub fn other(&self, mac: &str) -> Box<dyn Other + Send + Sync> {
        Box::new(To {
            link: Arc::downgrade(&self.0),
            mac: mac.into(),
        })
    }

    /// Does what the steps have asked for, and tells them what came of it. **It can take hours**, so on a thread of its own. An error: it did not
    /// end well, and `why` says whether the same can be tried again.
    pub fn carry_out(&self, mac: &str, next: &Next) -> Result<(), Stop> {
        let i = &self.0;
        let Some((_, steps)) = i.moves() else {
            return Ok(());
        };
        let (id, copy, done) = match next {
            Next::Nothing => return Ok(()),
            Next::Offer { id, copy, trial } => (id, copy, offers(i, mac, (id, copy), *trial)),
            Next::Fetch { id, copy, tools } => {
                let done = match tools {
                    None => fetches(i, mac, (id, copy)).map(Some),
                    Some(tools) => fetches_only(i, mac, (id, copy), tools).map(|()| None),
                };
                (id, copy, done)
            }
        };
        match done {
            Ok(came) => {
                if let Some(came) = came {
                    steps.came(mac, id, came);
                }
                Ok(())
            }
            Err(why) => {
                let (copy, says) = (copy.clone(), why.clone());
                steps.came(mac, id, Came::Failed { copy, why: says });
                Err(why)
            }
        }
    }
}

fn stream_for_move(i: &Arc<Inner>, mac: &str) -> Result<Box<dyn Stream>, Refused> {
    let (stream, _) = opens(i, mac, false)?;
    Ok(Box::new(stream))
}

fn offers(
    i: &Arc<Inner>,
    mac: &str,
    (id, copy): (&str, &str),
    trial: bool,
) -> Result<Option<Came>, Stop> {
    let copy = copy.to_owned();
    let list = i.moves().and_then(|(_, steps)| steps.list(id, &copy));
    let Some(list) = list else {
        return Ok(Some(Came::NotWhole { copy }));
    };
    let mut stream = stream_for_move(i, mac).map_err(fetching::no_stream)?;
    fetching::offer(&list, trial, stream.as_mut())?;
    Ok(Some(Came::Accepted { copy }))
}

fn on_disk(why: impl std::fmt::Display) -> Stop {
    Stop::Disk(why.to_string())
}

/// New fetches a copy, checks it and tells Old what it found. If that was done before and only the telling is missing, it only tells.
fn fetches(i: &Arc<Inner>, mac: &str, (id, copy): (&str, &str)) -> Result<Came, Stop> {
    let _one = i.fetching.try_lock().map_err(|_| Stop::Busy)?;
    let (moving, _) = i.moves().ok_or(Stop::Busy)?;
    let home = &i.with.home;
    let at = home.join("incoming").join(copy);
    let offered = fetching::offered(&at).map_err(on_disk)?;
    let offered = offered.filter(|o| o.id == id);
    let offered = offered.ok_or_else(|| on_disk("what was offered is not written down here"))?;
    let tools: Vec<_> = moving.tools.iter().map(String::as_str).collect();
    // A damaged one comes again with the next offer.
    let list = offered.list(&at, &tools).map_err(|e| match e {
        Stop::Refused { text, .. } => on_disk(text),
        e => e,
    })?;
    let tells = |found| tells(i, mac, (id, copy), found);
    // **Before anything is fetched**: `Fetching::begin` takes it away.
    if let Some(ready) = moving::ready(&at, list.sent()).map_err(on_disk)? {
        return tells(Ok(ready));
    }
    let earlier = fetching::earlier(home, &offered);
    let mut fetching = match Fetching::begin(home, &list, &earlier) {
        // This Mac has said yes to the offer, and only now asked its disk.
        Err(Stop::Refused { text, .. }) => return tells(Err(vec![text])),
        begun => begun?,
    };
    match fetching.run(&mut || stream_for_move(i, mac)) {
        Err(Stop::Wrong(file)) => {
            let why = format!("{file} did not arrive as it was sent");
            return tells(Err(vec![why]));
        }
        done => done?,
    }
    let found = (moving.check)(&at, list.sent());
    // It holds the lock on the copy until here, because the check takes none.
    drop(fetching);
    tells(found)
}

/// New fetches the folders of some tools again, after it has taken the records.
fn fetches_only(
    i: &Arc<Inner>,
    mac: &str,
    (id, copy): (&str, &str),
    tools: &[String],
) -> Result<(), Stop> {
    let _one = i.fetching.try_lock().map_err(|_| Stop::Busy)?;
    let list = i.moves().and_then(|(_, steps)| steps.list(id, copy));
    let list = list.ok_or_else(|| on_disk("the list of the copy is not there"))?;
    let mut fetching = Fetching::only(&i.with.home, &list, tools)?;
    fetching.run(&mut || stream_for_move(i, mac))
}

fn not_agreed() -> Stop {
    Stop::Refused {
        code: "malformed".into(),
        text: "The other Mac said something that was not agreed".into(),
    }
}

/// New says what it has found, and hears what Old finds.
fn tells(
    i: &Arc<Inner>,
    mac: &str,
    (id, copy): (&str, &str),
    found: Result<Ready, Vec<String>>,
) -> Result<Came, Stop> {
    let (mut wrong, text) = match found {
        Ok(ready) => (vec![], serde_json::to_vec(&ready).map_err(on_disk)?),
        // An empty list would say that nothing is wrong.
        Err(none) if none.is_empty() => (vec!["The copy could not be checked".into()], vec![]),
        Err(wrong) => (wrong, vec![]),
    };
    let checked = Checked {
        copy: copy.into(),
        wrong: wrong.clone(),
        bytes: text.len() as u64,
    };
    let l = Line {
        id: id.into(),
        what: What::Checked(checked),
    };
    let cut = |e: std::io::Error| Stop::Cut(e.to_string());
    let mut stream = stream_for_move(i, mac).map_err(fetching::no_stream)?;
    stream.limit(Some(STILL)).map_err(cut)?;
    // Old may say no before it has read all of it, and then this fails. What it said counts.
    let _ = stream
        .write_all(format!("{}\n", l.text()).as_bytes())
        .and_then(|()| stream.write_all(&text))
        .and_then(|()| stream.finish());
    let goes_on = || !i.quits.load(SeqCst);
    let mut stream = BufReader::new(stream);
    let said = line(&mut stream, Instant::now() + COMPARES, &goes_on).map_err(cut)?;
    match Answer::read(&l.what, &said).ok_or_else(not_agreed)? {
        Answer::Checked { wrong: theirs } => {
            wrong.extend(theirs);
            let copy = copy.into();
            Ok(Came::Checked { copy, wrong })
        }
        Answer::Refused { code, text } if code == "unavailable" => Err(Stop::Cut(text)),
        Answer::Refused { code, text } => Err(Stop::Refused { code, text }),
        _ => Err(not_agreed()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::across::link::Calls;
    use crate::fetching::List;
    use crate::link::keep::{self, Book, Mac, Role};
    use crate::link::{moves, Pace, With};
    use crate::move_lines::{Again, Done, Whole, Word};
    use crate::moving::{Records, Seen};
    use crate::update::trial::Says as Said;
    use serde_json::{json, Value};
    use std::collections::BTreeMap;
    use std::net::UdpSocket;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::OnceLock;

    const TOOLS: [&str; 2] = ["floor", "rulebook"];
    const ID: &str = "0123456789abcdef0123456789abcdef";
    const COPY: &str = "00000000000000000000000000000002";
    const SOON: Duration = Duration::from_secs(20);

    type Does = Arc<dyn Fn(&Line) -> Option<May> + Send + Sync>;

    /// A stand-in for the steps. It notes everything, and says yes to everything unless `does` says something else.
    #[derive(Default)]
    struct Stand {
        link: OnceLock<Handle>,
        does: Mutex<Option<Does>>,
        heard: Mutex<Vec<(String, Line)>>,
        came: Mutex<Vec<(String, Came)>>,
        said_no: Mutex<Vec<String>>,
        list: Mutex<Option<Arc<List>>>,
        checks: AtomicUsize,
    }

    impl Stand {
        /// Would never end with the lock on the state held.
        fn may_wait(&self) {
            let link = self.link.get().unwrap();
            assert!(check::Approved::while_approved(link, "nobody", |_| ()).is_none());
        }
        fn does(&self, f: impl Fn(&Line) -> Option<May> + Send + Sync + 'static) {
            *self.does.lock().unwrap() = Some(Arc::new(f));
        }
        fn heard_of(&self, what: fn(&What) -> bool) -> usize {
            let all = self.heard.lock().unwrap();
            all.iter().filter(|(_, l)| what(&l.what)).count()
        }
        fn came(&self) -> Vec<Came> {
            let all = self.came.lock().unwrap();
            all.iter().map(|(_, c)| c.clone()).collect()
        }
    }

    impl Steps for Stand {
        fn begin(&self, _: Again) {}
        fn connected(&self, _: &str, _: &dyn Other) -> Next {
            Next::Nothing
        }
        fn heard(&self, from: &str, line: &Line) -> May {
            assert_ne!(thread::current().name(), Some("link"));
            self.may_wait();
            self.heard.lock().unwrap().push((from.into(), line.clone()));
            let does = self.does.lock().unwrap().clone();
            if let Some(may) = does.and_then(|d| d(line)) {
                return may;
            }
            match line.what {
                What::Open => May::Do(Todo::Listen),
                What::Offer(_) => May::Do(Todo::TakeOffer),
                What::Fetch(_) => May::Do(Todo::Give { again: false }),
                What::Checked(_) => May::Do(Todo::Compare { decides: true }),
                What::Still(_) => May::Say(Answer::Still(true)),
                What::Given(_) => May::Say(Answer::Given(true)),
                What::How => May::Say(Answer::How(Word::Done(Done::default()))),
            }
        }
        fn came(&self, _: &str, id: &str, what: Came) {
            self.may_wait();
            self.came.lock().unwrap().push((id.into(), what));
        }
        fn not_approved(&self, mac: &str) {
            self.may_wait();
            self.said_no.lock().unwrap().push(mac.into());
        }
        fn list(&self, _: &str, copy: &str) -> Option<Arc<List>> {
            self.may_wait();
            let list = self.list.lock().unwrap().clone();
            list.filter(|l| l.sent().copy == copy)
        }
    }

    /// Answers each call, and each question about the sessions, with its own words.
    struct Echo;

    fn echo(mut s: Box<dyn Stream>) {
        let mut all = vec![];
        if s.read_to_end(&mut all).is_ok() {
            let _ = s.write_all(&all).and_then(|()| s.finish());
        }
    }

    impl Calls for Echo {
        fn answers(&self, _: &Handle) -> Result<Arc<dyn Answers>, String> {
            Ok(Arc::new(Echo))
        }
        fn role_changed(&self, _: &Handle) {}
        fn before_joining(&self) -> Result<(), String> {
            Ok(())
        }
        fn ending(&self) {}
        fn sessions(&self) -> Result<crate::across::link::Tells, String> {
            Ok(Arc::new(echo))
        }
    }

    impl Answers for Echo {
        fn connected(&self, _: u64) {}
        fn serve(&self, _: &str, _: u64, s: Box<dyn Stream>) {
            echo(s);
        }
        fn broke(&self, _: u64) {}
        fn removed(&self, _: &str) {}
    }

    /// As `moving::check_arrived` leaves it, without the tools.
    fn found(at: &Path, sent: &Sent) -> Ready {
        let ready = Ready {
            format: moving::FORMAT,
            id: sent.id.clone(),
            copy: sent.copy.clone(),
            sent: sent.sum().unwrap(),
            records: sent.records.clone(),
            calls: sent.calls.clone(),
            says: sent.says[..1].into(),
        };
        std::fs::write(at.join("ready.json"), serde_json::to_vec(&ready).unwrap()).unwrap();
        ready
    }

    struct One {
        link: Link,
        steps: Arc<Stand>,
        id: String,
        home: PathBuf,
        port: u16,
        /// How often another Mac was to hear which tools it has.
        tools: Arc<AtomicUsize>,
        _dir: tempfile::TempDir,
    }

    impl Drop for One {
        fn drop(&mut self) {
            self.link.shut_down();
        }
    }

    fn free() -> u16 {
        let any = UdpSocket::bind("0.0.0.0:0").unwrap();
        any.local_addr().unwrap().port()
    }

    fn taken(port: u16) -> bool {
        UdpSocket::bind(("0.0.0.0", port)).is_err()
    }

    #[track_caller]
    fn becomes(what: &str, f: impl Fn() -> bool) {
        let end = Instant::now() + SOON;
        while !f() {
            assert!(Instant::now() < end, "{what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// A Mac before its app starts.
    struct New {
        dir: tempfile::TempDir,
        book: Book,
        port: u16,
        lines: Vec<Value>,
    }

    impl New {
        fn mac(name: &str) -> New {
            let dir = tempfile::tempdir().unwrap();
            let book = keep::begin(dir.path(), name).unwrap().0;
            let (port, lines) = (free(), vec![]);
            New {
                dir,
                book,
                port,
                lines,
            }
        }
        fn host(&self) -> String {
            format!("localhost:{}", self.port)
        }
        fn approves(&mut self, other: &New) {
            self.book.macs.push(Mac {
                id: other.book.id.clone(),
                name: other.book.name.clone(),
                sign_off: false,
                more: Default::default(),
            });
        }
        fn has_joined(&mut self, other: &New) {
            self.book.role = Role::Joined;
            self.book.records = Some(keep::Records {
                id: other.book.id.clone(),
                name: other.book.name.clone(),
                host: other.host(),
                last: None,
                removed: false,
                more: Default::default(),
            });
        }
        /// `macs`: whom it lets in, as the line says it.
        fn line(&mut self, kind: &str, other: &New, macs: &[&New]) {
            let macs: Vec<_> = macs
                .iter()
                .map(|m| json!({ "id": m.book.id, "name": m.book.name }))
                .collect();
            self.lines.push(json!({ "mac": self.book.id, "kind": kind, "move": ID,
                "other": { "id": other.book.id, "name": other.book.name, "host": other.host() },
                "copy": COPY, "sha256": "5".repeat(64), "macs": macs, "archive": "20261229T000000.000Z" }));
            let named = json!({ "kind": kind, "move": ID });
            self.book.more.insert("line".into(), named);
        }
        fn starts(self, moves: bool) -> One {
            let home = self.dir.path().to_owned();
            keep::save(&home, &self.book).unwrap();
            if !self.lines.is_empty() {
                let at = moves::file(&home);
                let text = json!({ "format": 1, "lines": self.lines }).to_string();
                std::fs::write(&at, text).unwrap();
                std::fs::set_permissions(at, PermissionsExt::from_mode(0o600)).unwrap();
            }
            let (steps, tools) = (Arc::new(Stand::default()), Arc::new(AtomicUsize::new(0)));
            let (mine, checks, asked) = (steps.clone(), steps.clone(), tools.clone());
            let s = Duration::from_secs;
            let link = Link::start(With {
                own: None,
                home: home.clone(),
                real: false,
                port: self.port,
                pace: Pace {
                    line: s(5),
                    again: Duration::from_millis(100),
                    again_at_most: Duration::from_millis(400),
                    ..Pace::default()
                },
                near: find::at_home,
                name: Box::new(|| "Mac".into()),
                tools: Box::new(move || {
                    asked.fetch_add(1, SeqCst);
                    [("floor".to_owned(), "1".to_owned())].into()
                }),
                calls: Some(Box::new(Echo)),
                still: Box::new(|write| {
                    write();
                    Ok(())
                }),
                moving: moves.then(|| Moving {
                    steps: Box::new(move |link| {
                        let _ = mine.link.set(link.clone());
                        mine.clone()
                    }),
                    tools: TOOLS.map(str::to_owned).into(),
                    check: Box::new(move |at, sent| {
                        checks.checks.fetch_add(1, SeqCst);
                        Ok(found(at, sent))
                    }),
                }),
            });
            One {
                link,
                steps,
                id: self.book.id,
                home,
                port: self.port,
                tools,
                _dir: self.dir,
            }
        }
    }

    impl One {
        fn ask(&self, other: &One, what: What, limit: Duration) -> Option<Answer> {
            let id = ID.into();
            self.link.other(&other.id).ask(&Line { id, what }, limit)
        }
        /// The code of its no.
        fn no(&self, other: &One, what: What) -> String {
            match self.ask(other, what, SOON) {
                Some(Answer::Refused { code, .. }) => code,
                a => panic!("{a:?}"),
            }
        }
        /// A stream that is about anything, over whichever connection there is.
        fn opens(&self, other: &One) -> Quic {
            let to = self.link.0.lock().connected_to(&other.id);
            let (conn, _) = to.expect("not connected");
            Quic::new(wait(Some(SOON), conn.open_bi()).unwrap().unwrap())
        }
        fn says(&self, other: &One, parts: &[&[u8]]) -> Vec<u8> {
            let mut s = self.opens(other);
            for p in parts {
                // The other end can have refused it already.
                let _ = s.write_all(p);
                thread::sleep(Duration::from_millis(5));
            }
            let _ = s.finish();
            let mut all = vec![];
            s.read_to_end(&mut all).unwrap();
            all
        }
        fn carries(&self, other: &One, next: &Next) -> Result<(), Stop> {
            self.link.carry_out(&other.id, next)
        }
    }

    fn code_of(says: &[u8]) -> String {
        let v: Value = serde_json::from_slice(says).unwrap();
        v["refused"]["code"].as_str().unwrap().into()
    }

    /// Old has the records and New has joined it. With `gives`, Old has begun to give them away.
    fn two(gives: bool, moves: bool) -> (One, One) {
        let (mut old, mut new) = (New::mac("Studio"), New::mac("Laptop"));
        new.has_joined(&old);
        if gives {
            old.has_joined(&new);
            old.line("gives", &new, &[&new]);
        } else {
            old.approves(&new);
        }
        let (old, new) = (old.starts(moves), new.starts(moves));
        both_connected(&old, &new);
        (old, new)
    }

    #[track_caller]
    fn both_connected(a: &One, b: &One) {
        let is = |a: &One, b: &One| a.link.0.lock().connected_to(&b.id).is_some();
        becomes("they do not connect", || is(a, b) && is(b, a));
        // Until each has said how many streams it takes.
        let takes = |a: &One, b: &One| {
            let (conn, _) = a.link.0.lock().connected_to(&b.id).unwrap();
            let opens = pin!(conn.open_bi()).poll(&mut Context::from_waker(Waker::noop()));
            matches!(opens, Poll::Ready(Ok(_)))
        };
        becomes("no streams are taken", || takes(a, b) && takes(b, a));
    }

    fn still() -> What {
        What::Still(Whole {
            copy: COPY.into(),
            sha256: "5".repeat(64),
        })
    }

    fn is_how(w: &What) -> bool {
        *w == What::How
    }

    #[test]
    fn a_line_about_a_move_is_told_by_how_it_begins() {
        for (text, is) in [
            ("", None),
            ("{", None),
            (" {\n \"mo", None),
            ("{\"move\"", Some(true)),
            (" { \"move\" : {", Some(true)),
            ("{\"moved\"", Some(false)),
            ("{\"call\"", Some(false)),
            ("GET / HTTP/1.1", Some(false)),
            ("[", Some(false)),
        ] {
            assert_eq!(about_a_move(text.as_bytes()), is, "{text:?}");
        }
        let whole = Line {
            id: ID.into(),
            what: What::How,
        };
        assert_eq!(about_a_move(whole.text().as_bytes()), Some(true));
    }

    #[test]
    fn both_macs_hear_lines_about_a_move_also_while_calls_are_refused_for_it() {
        for gives in [false, true] {
            let (old, new) = two(gives, true);
            assert_eq!(
                new.ask(&old, What::How, SOON),
                Some(Answer::How(Word::Done(Done::default())))
            );
            assert_eq!(old.ask(&new, still(), SOON), Some(Answer::Still(true)));
            assert_eq!(old.steps.heard.lock().unwrap()[0].0, new.id);
            assert_eq!(new.steps.heard.lock().unwrap()[0].0, old.id);
            let says = new.says(&old, &[b"{\"call\":{}}\n"]);
            if gives {
                assert_eq!(code_of(&says), "moving");
            } else {
                assert_eq!(says, b"{\"call\":{}}\n");
            }
        }
    }

    #[test]
    fn whatever_is_not_about_a_move_arrives_byte_for_byte() {
        let (old, new) = two(false, true);
        let large: Vec<u8> = (0..300_000).map(|n| (n * 7 + n / 251) as u8).collect();
        let mut late = b"{".to_vec();
        late.resize(5000, b' ');
        for parts in [
            &[&b"{\"call\":{\"a\":1}}\n"[..], b"and more"][..],
            &[b"{", b"\"", b"mo", b"ve", b"x\":1}\n"],
            &[b"{\"mov"],
            &[&late, b"\"move\":1}\n"],
            &[&large],
            &[b""],
        ] {
            let all = parts.concat();
            assert!(new.says(&old, parts) == all, "to Old: {} bytes", all.len());
            assert!(old.says(&new, parts) == all, "to New: {} bytes", all.len());
        }
        assert!(old.steps.heard.lock().unwrap().is_empty());
    }

    #[test]
    fn without_steps_no_stream_is_looked_at() {
        let (old, new) = two(false, false);
        let text = b"{\"move\":{\"id\":\"1\",\"how\":{}}}\n";
        assert_eq!(new.says(&old, &[text]), text);
        assert_eq!(old.says(&new, &[text]), text);
        assert_eq!(new.ask(&old, What::How, SOON), None);
        // It goes to whoever answers at once, and not only when it has begun to speak.
        let _silent = new.opens(&old);
        thread::sleep(LOOKS + Duration::from_secs(1));
        assert!(old.link.0.lock().tells.is_empty() && old.link.0.steps.get().is_none());
    }

    #[test]
    fn a_stream_that_says_nothing_ends_and_holds_up_nobody() {
        let (old, new) = two(false, true);
        for (from, to) in [(&new, &old), (&old, &new)] {
            let began = Instant::now();
            let mut silent: Vec<_> = (0..OF_ONE_MOVE * 2).map(|_| from.opens(to)).collect();
            for (n, s) in silent.iter_mut().enumerate() {
                // The other side hears of a stream only with its first byte.
                s.write_all(if n % 2 == 0 { b"{" } else { b" " }).unwrap();
            }
            assert!(from.ask(to, What::How, SOON).is_some());
            assert_eq!(from.says(to, &[b"hello"]), b"hello");
            assert!(began.elapsed() < LOOKS, "it was held up");
            for mut s in silent {
                s.limit(Some(SOON)).unwrap();
                let mut all = vec![];
                let end = s.read_to_end(&mut all).unwrap_err();
                // Ended by the other side, and not only by the limit here.
                assert_ne!(end.kind(), ErrorKind::WouldBlock);
                assert!(all.is_empty());
            }
        }
    }

    #[test]
    fn different_versions_only_stand_in_the_way_of_open() {
        let (old, new) = two(false, true);
        let other = |a: &One, b: &One| {
            let mut s = a.link.0.lock();
            match s.open.get_mut(&b.id) {
                Some(o) => o.millryte = "0.0.1".into(),
                None => s.up_millryte = "0.0.1".into(),
            }
        };
        // Old does not even ask.
        other(&old, &new);
        assert_eq!(old.no(&new, What::Open), "versions");
        assert!(new.steps.heard.lock().unwrap().is_empty());
        for what in [still(), What::How] {
            assert!(!matches!(
                old.ask(&new, what, SOON),
                None | Some(Answer::Refused { .. })
            ));
        }
        // And New says no to an Old that does.
        let (conn, _) = new.link.0.lock().connected_to(&old.id).unwrap();
        back::answer(&new.link.0, (&old.id, "0.0.1"), false, &conn);
        old.link.0.lock().open.get_mut(&new.id).unwrap().millryte = crate::version();
        // Two threads take the streams of this connection now, so it is asked until the new one has had each of them.
        let mut seen = false;
        for _ in 0..40 {
            seen |= matches!(old.ask(&new, What::Open, SOON),
                Some(Answer::Refused { code, .. }) if code == "versions");
            assert!(!matches!(
                old.ask(&new, still(), SOON),
                None | Some(Answer::Refused { .. })
            ));
        }
        assert!(seen);
    }

    #[test]
    fn for_open_new_listens_for_old_and_old_connects_to_it_once() {
        let (old, new) = two(false, true);
        assert!(!taken(new.port));
        let host = format!("localhost:{}", new.port);
        assert_eq!(
            old.ask(&new, What::Open, AWAITS),
            Some(Answer::Open { host: host.clone() })
        );
        assert!(taken(new.port));
        // Whoever else comes is refused, with a key that nobody knows and with one of another Mac.
        // Nothing is asserted with the lock held: the end of the test needs it.
        let (its, others, until) = {
            let s = new.link.0.lock();
            let until = s.awaited.as_ref().unwrap().1;
            (s.lets(&old.id), s.lets(&"cd".repeat(32)), until)
        };
        assert_eq!(its, crate::link::Lets::In);
        assert_ne!(others, crate::link::Lets::In);
        let left = until.saturating_sub(crate::link::now());
        assert!(left <= AWAITS && left > AWAITS - SOON, "{left:?}");
        // Until the time is over.
        new.link.0.lock().awaited.as_mut().unwrap().1 = Duration::ZERO;
        becomes("it still listens", || !taken(new.port));
        assert!(new.link.0.lock().awaited.is_none());
        let soon = || Instant::now() + Duration::from_secs(2);
        assert!(!joined::reaches(&old.link.0, &new.id, &host, soon()));
    }

    #[test]
    fn a_new_that_cannot_be_reached_is_said_to_the_steps() {
        let (old, new) = two(false, true);
        let nobody = format!("localhost:{}", free());
        new.steps.does(move |_| {
            let host = nobody.clone();
            Some(May::Say(Answer::Open { host }))
        });
        let Some(Answer::Refused { code, text }) =
            old.ask(&new, What::Open, Duration::from_secs(3))
        else {
            panic!("it goes on");
        };
        assert_eq!(code, "unavailable");
        assert!(text.contains("could not be reached"), "{text}");
    }

    /// The list of a copy, and its files in `outgoing`.
    fn makes_a_copy(old: &One, more: &[&str]) -> Arc<List> {
        let at = old.home.join("outgoing").join(COPY);
        let of = |tool: &str, version, files: &[&str]| Records {
            tool: tool.into(),
            title: tool.into(),
            version,
            rows: [("rows".to_owned(), 3)].into(),
            files: files
                .iter()
                .map(|f| {
                    let text = format!("this is {f}").repeat(2000);
                    let to = at.join(tool).join(f);
                    // One name is too long for this disk on purpose.
                    if f.len() < 500 {
                        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                        std::fs::write(&to, &text).unwrap();
                    }
                    let sha256 = crate::update::release::sha256_of(text.as_bytes()).unwrap();
                    let bytes = text.len() as u64;
                    ((*f).to_owned(), Seen { bytes, sha256 })
                })
                .collect(),
        };
        let says = |version| Said {
            version,
            counts: BTreeMap::new(),
            old_rows_mac: Some("studio".into()),
        };
        let files = [&["store.db", "files/a.txt"][..], more].concat();
        let sent = Sent {
            id: ID.into(),
            copy: COPY.into(),
            records: vec![of("floor", Some(1), &files), of("rulebook", None, &[])],
            calls: of("calls", Some(1), &["calls.db"]),
            says: vec![("floor".into(), says(1)), ("rulebook".into(), says(0))],
        };
        let list = Arc::new(List::new(sent, &TOOLS).unwrap());
        *old.steps.list.lock().unwrap() = Some(list.clone());
        list
    }

    fn offer(trial: bool) -> Next {
        Next::Offer {
            id: ID.into(),
            copy: COPY.into(),
            trial,
        }
    }

    fn fetch(tools: Option<Vec<String>>) -> Next {
        Next::Fetch {
            id: ID.into(),
            copy: COPY.into(),
            tools,
        }
    }

    fn fetched(old: &One) -> usize {
        old.steps.heard_of(|w| matches!(w, What::Fetch(_)))
    }

    #[test]
    fn a_copy_goes_over_is_checked_and_compared_and_a_second_time_only_that_is_said() {
        let (old, new) = two(true, true);
        let list = makes_a_copy(&old, &[]);
        let copy = || COPY.to_owned();
        old.carries(&new, &offer(false)).unwrap();
        assert_eq!(old.steps.came(), [Came::Accepted { copy: copy() }]);
        let trial = false;
        let offered = Came::Offered {
            copy: copy(),
            trial,
        };
        becomes("not offered", || new.steps.came() == [offered.clone()]);
        let at = new.home.join("incoming").join(COPY);
        let said = fetching::offered(&at).unwrap().unwrap();
        assert_eq!((said.id.as_str(), said.trial), (ID, false));
        assert_eq!(&said.list(&at, &TOOLS).unwrap(), &*list);

        new.carries(&old, &fetch(None)).unwrap();
        let wrong = vec![];
        let checked = Came::Checked {
            copy: copy(),
            wrong,
        };
        assert_eq!(new.steps.came()[1..], *std::slice::from_ref(&checked));
        let wrong = vec![];
        let compared = Came::Compared {
            copy: copy(),
            wrong,
        };
        becomes("not compared", || {
            old.steps.came().last() == Some(&compared)
        });
        for f in ["floor/store.db", "floor/files/a.txt", "calls/calls.db"] {
            let from = old.home.join("outgoing").join(COPY).join(f);
            assert_eq!(
                std::fs::read(at.join(f)).unwrap(),
                std::fs::read(from).unwrap()
            );
        }

        // As after a restart: what is missing is only that Old hears it.
        let before = fetched(&old);
        assert!(before >= 3);
        new.carries(&old, &fetch(None)).unwrap();
        assert_eq!(new.steps.came().last(), Some(&checked));
        assert_eq!((fetched(&old), new.steps.checks.load(SeqCst)), (before, 1));
        assert!(at.join("ready.json").exists());
    }

    #[test]
    fn old_finds_what_new_has_not_seen() {
        let (old, new) = two(true, true);
        makes_a_copy(&old, &[]);
        old.carries(&new, &offer(false)).unwrap();
        becomes("not offered", || !new.steps.came().is_empty());
        new.carries(&old, &fetch(None)).unwrap();
        let at = new.home.join("incoming").join(COPY).join("ready.json");
        let mut ready: Value = serde_json::from_slice(&std::fs::read(&at).unwrap()).unwrap();
        ready["records"][0]["rows"]["rows"] = 2.into();
        std::fs::write(&at, ready.to_string()).unwrap();
        new.carries(&old, &fetch(None)).unwrap();
        let (n, o) = (new.steps.came(), old.steps.came());
        let (Some(Came::Checked { wrong, .. }), Some(Came::Compared { wrong: theirs, .. })) =
            (n.last(), o.last())
        else {
            panic!("{n:?} {o:?}");
        };
        assert_eq!(wrong.len(), 1);
        assert!(wrong[0].contains("there were 3, and there are 2"));
        assert_eq!(wrong, theirs);
    }

    /// New has said yes to the offer before it asks its disk.
    #[test]
    fn a_list_that_the_disk_of_new_cannot_have_is_said_with_checked() {
        let (old, new) = two(true, true);
        // The list alone does not show it: how long a path is depends on the folder that it is in.
        makes_a_copy(&old, &[&vec!["n".repeat(250); 4].join("/")]);
        old.carries(&new, &offer(true)).unwrap();
        becomes("not offered", || !new.steps.came().is_empty());
        new.carries(&old, &fetch(None)).unwrap();
        assert_eq!(fetched(&old), 0);
        let heard = old.steps.heard.lock().unwrap().clone();
        let Some((_, l)) = heard.last() else {
            panic!("it has said nothing");
        };
        let What::Checked(c) = &l.what else {
            panic!("{l:?}");
        };
        assert!(c.bytes == 0 && c.wrong.len() == 1, "{c:?}");
        let wrong = c.wrong.clone();
        let compared = Came::Compared {
            copy: COPY.into(),
            wrong,
        };
        becomes("not compared", || {
            old.steps.came().last() == Some(&compared)
        });
    }

    #[test]
    fn what_new_found_is_not_taken_without_a_limit_or_without_a_word() {
        let (old, new) = two(true, true);
        makes_a_copy(&old, &[]);
        for (bytes, wrong, code) in [
            (PIECE + 1, vec![], "too_large"),
            (u64::MAX, vec![], "too_large"),
            (0, vec![], "malformed"),
            (4, vec![], "malformed"),
        ] {
            let what = What::Checked(Checked {
                copy: COPY.into(),
                wrong,
                bytes,
            });
            let id = ID.into();
            let text = format!("{}\n", Line { id, what }.text());
            let says = new.says(&old, &[text.as_bytes(), b"null"]);
            assert_eq!(code_of(&says), code, "{bytes}");
        }
        // Whole, and of another copy or another list.
        let list = makes_a_copy(&old, &[]);
        let good = found(&old.home, list.sent());
        type Changes = fn(&mut Ready);
        let of: [Changes; 3] = [
            |r| r.id = "f".repeat(32),
            |r| r.copy = "f".repeat(32),
            |r| r.sent = "f".repeat(64),
        ];
        for other in of {
            let mut ready = good.clone();
            other(&mut ready);
            let ready = serde_json::to_vec(&ready).unwrap();
            let what = What::Checked(Checked {
                copy: COPY.into(),
                wrong: vec![],
                bytes: ready.len() as u64,
            });
            let id = ID.into();
            let text = format!("{}\n", Line { id, what }.text());
            let says = new.says(&old, &[text.as_bytes(), &ready]);
            assert_eq!(code_of(&says), "malformed");
        }
        assert!(old.steps.came().is_empty(), "nothing was compared");
    }

    #[test]
    fn too_many_lines_at_once_are_refused_and_calls_go_on() {
        let (old, new) = two(false, true);
        let (go_on, waits) = mpsc::channel::<()>();
        let waits = Mutex::new(waits);
        old.steps.does(move |_| {
            let _ = waits.lock().unwrap().recv_timeout(2 * SOON);
            None
        });
        thread::scope(|s| {
            let asks = || new.ask(&old, What::How, 2 * SOON);
            let all: Vec<_> = (0..OF_ONE_MOVE).map(|_| s.spawn(asks)).collect();
            becomes("they do not arrive", || {
                old.steps.heard_of(is_how) == OF_ONE_MOVE
            });
            assert_eq!(new.no(&old, What::How), "unavailable");
            assert_eq!(new.says(&old, &[b"a call"]), b"a call");
            drop(go_on);
            for a in all {
                assert!(matches!(a.join().unwrap(), Some(Answer::How(_))));
            }
        });
        assert!(new.ask(&old, What::How, SOON).is_some());
    }

    #[test]
    fn only_one_fetch_runs_at_once() {
        let (old, new) = two(true, true);
        let runs = new.link.0.fetching.lock().unwrap();
        for tools in [None, Some(vec!["floor".into()])] {
            assert_eq!(new.carries(&old, &fetch(tools)), Err(Stop::Busy));
        }
        drop(runs);
        let (copy, why) = (COPY.to_owned(), Stop::Busy);
        assert_eq!(new.steps.came()[0], Came::Failed { copy, why });
    }

    /// A second connection to the Mac that this one has joined would end the first, again and again.
    #[test]
    fn only_a_mac_that_nothing_else_connects_is_told_by_a_connection_of_its_own() {
        for (kind, on_list, joined, tells) in [
            ("takes", false, false, true),
            ("takes", true, false, false),
            ("gave_up", false, false, true),
            ("gave_up", false, true, false),
            ("records", false, false, false),
        ] {
            let (old, mut new) = (New::mac("Studio"), New::mac("Laptop"));
            if on_list {
                new.approves(&old);
            }
            if joined {
                new.has_joined(&old);
            }
            new.line(kind, &old, &[]);
            let new = new.starts(true);
            let to: Vec<_> = new.link.0.lock().tells.keys().cloned().collect();
            let want = Vec::from_iter(tells.then(|| old.book.id.clone()));
            assert_eq!(to, want, "{kind}, on the list: {on_list}, joined: {joined}");
        }
    }

    #[test]
    fn only_the_tools_that_are_asked_for_are_fetched_again() {
        let (old, new) = two(true, true);
        let list = makes_a_copy(&old, &[]);
        old.carries(&new, &offer(false)).unwrap();
        becomes("not offered", || !new.steps.came().is_empty());
        new.carries(&old, &fetch(None)).unwrap();
        *new.steps.list.lock().unwrap() = Some(list);
        let at = new.home.join("incoming").join(COPY);
        let ready = std::fs::read(at.join("ready.json")).unwrap();
        // The one is damaged. The other has moved to its place already.
        std::fs::write(at.join("floor/store.db"), "damaged").unwrap();
        std::fs::remove_dir_all(at.join("calls")).unwrap();
        let (came, said) = (new.steps.came().len(), old.steps.came().len());
        new.carries(&old, &fetch(Some(vec!["floor".into()])))
            .unwrap();
        let from = old.home.join("outgoing").join(COPY);
        assert_eq!(
            std::fs::read(at.join("floor/store.db")).unwrap(),
            std::fs::read(from.join("floor/store.db")).unwrap()
        );
        assert!(!at.join("calls").exists());
        assert_eq!(std::fs::read(at.join("ready.json")).unwrap(), ready);
        assert_eq!(
            (new.steps.came().len(), old.steps.came().len()),
            (came, said)
        );
    }

    /// Both have moved on: New has the records and has taken Old off its list, and nothing listens there. Old still waits for a word.
    fn off_the_list(third: bool) -> (One, One) {
        let (mut old, mut new) = (New::mac("Studio"), New::mac("Laptop"));
        let air = New::mac("Air");
        old.has_joined(&new);
        old.line("gives", &new, &[&new]);
        old.line("given", &new, &[&new]);
        new.line("takes", &old, &[]);
        if third {
            new.approves(&air);
        }
        (old.starts(true), new.starts(true))
    }

    #[test]
    fn new_connects_to_old_only_to_say_how_the_move_stands() {
        let (old, new) = off_the_list(false);
        both_connected(&old, &new);
        assert!(!taken(new.port), "nothing listens for it");
        assert!(new.link.0.lock().tells[&old.id].conn.is_some());
        assert!(matches!(
            old.ask(&new, What::How, SOON),
            Some(Answer::How(_))
        ));
        assert_eq!(new.steps.heard_of(is_how), 1);
        assert_eq!(old.no(&new, still()), "not_allowed");
        assert_eq!(new.steps.heard.lock().unwrap().len(), 1);
        // New says nothing else there either.
        assert_eq!(new.ask(&old, still(), SOON), None);
        assert!(new.ask(&old, What::How, SOON).is_some());
        let says = old.says(&new, &[b"{\"sessions\":{}}\n"]);
        assert_eq!(code_of(&says), "not_approved");
        assert_eq!(new.tools.load(SeqCst), 0, "it has said which tools it has");
        let conn = old.link.0.lock().connected_to(&new.id).unwrap().0;
        has_few_streams(&conn);
    }

    /// The other Mac there may only ask how a move stands, and gets no more streams than that needs. It can be two fewer for a while: QUIC tells
    /// of those that are free again only once they are more than an eighth of all.
    fn has_few_streams(conn: &Connection) {
        let opens = |_| wait(Some(Duration::from_millis(500)), conn.open_bi());
        let all: Vec<_> = (0..=OF_ONE_MOVE).map_while(opens).collect();
        let most = OF_ONE_MOVE - OF_ONE_MOVE / 8..=OF_ONE_MOVE;
        assert!(most.contains(&all.len()), "{} have opened", all.len());
    }

    /// New listens for another Mac, so Old gets through by itself.
    #[test]
    fn a_mac_that_was_taken_off_the_list_may_only_ask_how_the_move_stands() {
        let (old, new) = off_the_list(true);
        becomes("Old does not get in", || {
            let s = new.link.0.lock();
            s.open.get(&old.id).is_some_and(|o| o.said_hello)
        });
        both_connected(&old, &new);
        assert!(matches!(
            old.ask(&new, What::How, SOON),
            Some(Answer::How(_))
        ));
        assert_eq!(old.no(&new, still()), "not_allowed");
        let conn = old.link.0.lock().up.clone();
        let conn = conn.expect("Old has not connected");
        let mut s = Quic::new(wait(Some(SOON), conn.open_bi()).unwrap().unwrap());
        s.write_all(b"{\"call\":{}}\n").unwrap();
        s.finish().unwrap();
        let mut says = vec![];
        s.read_to_end(&mut says).unwrap();
        assert_eq!(code_of(&says), "not_approved");
        assert_eq!(new.tools.load(SeqCst), 0, "it has said which tools it has");
        // No question and no notice goes there.
        let to = crate::across::sessions::Others::open(&new.link.handle(), &old.id);
        assert!(matches!(
            to,
            Err(crate::across::sessions::NoWay::NotApproved)
        ));
        // The one that Old has made. New has made one, too.
        has_few_streams(&conn);
    }

    /// It came while New took the records, or after it was taken off the list. Now it is a Mac as any other one, with all its calls.
    #[test]
    fn a_mac_that_is_approved_after_it_has_come_for_a_move_comes_again() {
        for moves in [true, false] {
            let (old, new) = if moves {
                let (mut old, mut new) = (New::mac("Old"), New::mac("New"));
                old.has_joined(&new);
                old.line("gives", &new, &[&new]);
                old.line("given", &new, &[&new]);
                new.has_joined(&old);
                new.line("takes", &old, &[]);
                let (old, new) = (old.starts(true), new.starts(true));
                // It still listens for Old, as after `open`.
                assert!(new.link.0.awaits(&old.id).is_ok());
                (old, new)
            } else {
                off_the_list(true)
            };
            let old = Arc::new(old);
            let came = || {
                let s = new.link.0.lock();
                let o = s.open.get(&old.id).filter(|o| o.said_hello);
                o.map(|o| (o.conn.clone(), o.only_moves))
            };
            becomes("Old does not get in", || came().is_some());
            let (first, only_moves) = came().unwrap();
            assert!(only_moves);
            let conn = || old.link.0.lock().up.clone();
            becomes("Old has not connected", || conn().is_some());
            has_few_streams(&conn().unwrap());
            let named = new.tools.load(SeqCst);

            // A line is on its way meanwhile.
            let (tx, begun) = mpsc::channel();
            let (go_on, waits) = mpsc::channel::<()>();
            let waits = Mutex::new(waits);
            new.steps.does(move |_| {
                let _ = tx.send(());
                let _ = waits.lock().unwrap().recv_timeout(SOON);
                None
            });
            let asks = {
                let (old, to) = (old.clone(), new.id.clone());
                thread::spawn(move || {
                    let line = Line {
                        id: ID.into(),
                        what: What::How,
                    };
                    old.link.other(&to).ask(&line, 4 * SOON)
                })
            };
            begun.recv_timeout(SOON).unwrap();
            let i = &new.link.0;
            let mut s = i.lock();
            let mut b = s.book().unwrap().clone();
            let mac = Mac {
                id: old.id.clone(),
                name: "Old".into(),
                sign_off: false,
                more: Default::default(),
            };
            match moves {
                true => {
                    b.has_records(vec![mac]);
                    let line = s.moves.last().unwrap().named();
                    b.set_line(&line);
                }
                false => b.macs.push(mac),
            }
            i.becomes(&mut s, b).unwrap();
            i.settle(&mut s);
            drop(s);
            becomes("the old one stays", || first.close_reason().is_some());
            // It does not count as answered, and can be said again.
            assert_eq!(asks.join().unwrap(), None);
            drop(go_on);
            becomes("Old does not come again", || {
                came().is_some_and(|(_, only_moves)| !only_moves)
                    && conn().is_some_and(|c| c.close_reason().is_none())
            });
            assert!(
                new.tools.load(SeqCst) > named,
                "it hears which tools there are"
            );
            let conn = conn().unwrap();
            let opens = |_| wait(Some(SOON), conn.open_bi());
            let all: Vec<_> = (0..OF_ONE_MOVE * 2).map_while(opens).collect();
            assert_eq!(all.len(), OF_ONE_MOVE * 2);
            let says = old.says(&new, &[b"{\"call\":{}}\n"]);
            assert!(!String::from_utf8_lossy(&says).contains("not_approved"));
            new.steps.does(|_| None);
            becomes("the line does not come again", || {
                matches!(old.ask(&new, What::How, SOON), Some(Answer::How(_)))
            });
        }
    }

    #[test]
    fn a_mac_that_says_not_approved_is_reported() {
        let (old, new) = two(false, true);
        old.link.remove(&new.id);
        becomes("nobody has heard it", || {
            new.steps.said_no.lock().unwrap().contains(&old.id)
        });
    }

    #[test]
    fn a_question_ends_at_once_with_the_app_or_with_the_connection() {
        for quits in [true, false] {
            let (old, new) = two(false, true);
            let (tx, begun) = mpsc::channel();
            let (go_on, waits) = mpsc::channel::<()>();
            let waits = Mutex::new(waits);
            new.steps.does(move |_| {
                let _ = tx.send(());
                let _ = waits.lock().unwrap().recv_timeout(SOON);
                None
            });
            thread::scope(|s| {
                let asks = s.spawn(|| (old.ask(&new, still(), 4 * SOON), Instant::now()));
                begun.recv_timeout(SOON).unwrap();
                let began = Instant::now();
                if quits {
                    old.link.0.quits.store(true, SeqCst);
                } else {
                    old.link.remove(&new.id);
                }
                becomes("it still waits", || asks.is_finished());
                let (answer, end) = asks.join().unwrap();
                assert_eq!(answer, None);
                assert!(end - began < Duration::from_secs(5));
                drop(go_on);
            });
        }
    }
}
