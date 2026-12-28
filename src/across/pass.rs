//! A joined Mac passes on what its agents say: "From the agent to the Millryte on its own Mac" in part 1.
//!
//! The launcher and the MCP process know the number of their call and ask again after a break. Here every connection is one stream, and
//! nothing in it is changed. One thing is added: when the program is gone, the other Mac is told that nobody waits any more.
//!
//! **Each program says for which Mac it is, and nothing of it goes to any other**: this Mac can join another one while a command runs, and that
//! one would say of its number that it never arrived.
//!
//! **Only what is for agents is passed on**, by a fixed list: [`for_agents`]. Pages and sign-ins are for the browser and the menu.

use super::calls::steady;
use super::check::{object, Code, Line, Refused, LINE};
use super::link::{Road, Socket, Stream};
use crate::link::speaks::{self, fits, Between, Fit, SPEAKS};
use serde::de::IgnoredAny;
use serde::Deserialize;
use serde_json::json;
use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Result, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Of a `hello`, part 4.
const HELLO: u64 = 16 * 1024;
/// What follows a line.
const BYTES: u64 = 64 * 1024 * 1024;
/// For one read or write, while the program still has something to say.
const SAYS: Duration = Duration::from_secs(30);
/// A call does not say how old its number is, in seconds. Its program waits for an update for a minute, and for the app for ten seconds.
const CALL: u64 = 120;
/// Two minutes after a break, the other Mac ends by itself what nobody asked for.
const TELL: Duration = Duration::from_secs(150);

/// What a program's first line says about it.
#[derive(Debug, PartialEq)]
pub enum Theirs {
    Misfit,
    /// It does not say for which Mac it is, so it is from before that. It would ask any Mac for its number, and believe the answer.
    Older,
    Fits(Between),
}

/// The line to say, and what the other one is. Given what that one said.
pub type Hello = dyn Fn(&str) -> (String, Theirs) + Send + Sync;

/// For a [`Theirs::Older`]. An agent's connection can have been started long before an update of this app. "Nothing was done" comes last:
/// a program that asks what became of its call takes that off.
pub fn older() -> Refused {
    let why = "This program and the Millryte that runs are from versions that do not fit together. Open a new session";
    Refused::new(Code::Versions, why)
}

/// The way to one Mac, and never to another that this one has joined meanwhile.
struct Only<'a>(&'a dyn Road, Between);

impl Road for Only<'_> {
    fn open_to(&self, only: Option<&Between>) -> std::result::Result<Box<dyn Stream>, Refused> {
        self.0.open_to(Some(only.unwrap_or(&self.1)))
    }
}

/// The [`Hello`] of this app: a launcher or an agent's connection can be a release older or newer.
pub fn hello(theirs: &str) -> (String, Theirs) {
    #[derive(Deserialize)]
    struct Line {
        hello: speaks::Hello,
        between: Option<Between>,
    }
    let ours = speaks::Hello {
        speaks: SPEAKS,
        millryte: crate::version(),
        tools: Default::default(),
        host: None,
    };
    let theirs = serde_json::from_str::<Line>(theirs).ok();
    let theirs = theirs.filter(|t| matches!(fits(SPEAKS, t.hello.speaks), Fit::Fits(_)));
    let theirs = match theirs {
        None => Theirs::Misfit,
        Some(t) => t.between.map_or(Theirs::Older, Theirs::Fits),
    };
    // A launcher sends nothing to an app that does not say this.
    (
        json!({ "hello": ours, "between": true }).to_string(),
        theirs,
    )
}

/// Answers at `calls.sock` from now on. The caller must be the only app in this folder.
pub fn serve(home: &Path, hello: Arc<Hello>, road: Arc<dyn Road>) -> Result<()> {
    super::run::room_for_files();
    let at = home.join("calls.sock");
    match std::fs::remove_file(&at) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let l = UnixListener::bind(&at)?;
    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o600))?;
    let new = std::thread::Builder::new;
    new().spawn(move || {
        for c in l.incoming() {
            let Ok(c) = c else {
                // Out of files, for example. Do not spin.
                std::thread::sleep(Duration::from_millis(200));
                continue;
            };
            let (hello, road) = (hello.clone(), road.clone());
            // Without a thread the connection is closed, and the program tries again.
            let _ = new().spawn(move || one(c, &*hello, &*road));
        }
    })?;
    Ok(())
}

/// Every end without an answer looks the same to the program: it asks again by its number.
fn one(c: UnixStream, hello: &Hello, road: &dyn Road) -> Option<()> {
    c.set_read_timeout(Some(SAYS)).ok()?;
    c.set_write_timeout(Some(SAYS)).ok()?;
    let mut from = BufReader::new(Socket(&c));
    let theirs = line(&mut from, HELLO)?;
    let (ours, theirs) = hello(std::str::from_utf8(&theirs).ok()?);
    (&c).write_all(format!("{}\n", ours.trim_end()).as_bytes())
        .ok()?;
    if theirs == Theirs::Misfit {
        return None;
    }
    let first = line(&mut from, LINE as u64 + 1)?;
    if let Err(why) = for_agents(&first) {
        return refuse(&c, &why);
    }
    let Theirs::Fits(between) = theirs else {
        return refuse(&c, &older());
    };
    let road = &Only(road, between);
    // The age in it counts from here. All that follows can take long.
    let came = steady();
    let mut far = match road.open() {
        Ok(far) => far,
        Err(why) => return refuse(&c, &why),
    };
    // From here on, some of it can have arrived.
    // The other side answers as soon as it has read the line, and can have closed before the rest of this. Then each of these steps fails,
    // and its answer can still be read.
    let mut takes = far.write_all(&first).is_ok();
    if takes {
        let more = pass(&mut from.by_ref().take(BYTES + 1), |b| {
            far.write_all(b).inspect_err(|_| takes = false)
        });
        if takes && !more.is_ok_and(|n| n <= BYTES) {
            return None;
        }
    }
    takes = takes && far.finish().is_ok();
    // Some commands wait for hours. The link says when it is broken. One that took nothing more has its answer ready, or none.
    let _ = far.limit(if takes { None } else { Some(SAYS) });
    let Some((number, age)) = waits_for(&first) else {
        return pass(&mut far, |b| (&c).write_all(b)).ok().map(|_| ());
    };
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        let look = || {
            until_gone(&c);
            if !done.load(SeqCst) {
                // By the clock that counts sleep, too.
                let now = || Some(age? + (steady() - came) as u64 / 1000 + 1);
                tell(road, &number, now);
            }
        };
        // Without a thread nobody would see that the program is gone. Its connection is closed, and it asks again.
        if std::thread::Builder::new().spawn_scoped(s, look).is_err() {
            return;
        }
        let mut there = true;
        let _ = pass(&mut far, |b| {
            (&c).write_all(b).inspect_err(|_| there = false)
        });
        // What it holds unread counts for all streams of this Mac, and telling the other one below can take minutes.
        drop(far);
        done.store(there && !is_gone(&c, 0), SeqCst);
        // This wakes the thread above, too. Not `Both`, which macOS refuses once the program has closed its direction.
        let _ = c.shutdown(Shutdown::Write);
        if !takes {
            // It was refused while the program still sends its files. Closed with something unread, it could lose the answer.
            let _ = pass(&mut from.by_ref().take(BYTES), |_| Ok(()));
        }
    });
    Some(())
}

/// Whether a program at `calls.sock` may say this. The other Mac looks at everything again, but it cannot see who has asked here.
fn for_agents(line: &[u8]) -> std::result::Result<(), Refused> {
    #[derive(Deserialize)]
    struct Of {
        kind: Option<String>,
    }
    #[derive(Deserialize)]
    struct Named(#[serde(deserialize_with = "object")] Of);
    let read = serde_json::from_slice::<Line<Named>>(line);
    let Line(kind, Named(of)) = read.map_err(|_| {
        let why = "This cannot be read, so it was not passed on";
        Refused::new(Code::Malformed, why)
    })?;
    match (&*kind, of.kind.as_deref()) {
        ("ask" | "stop" | "got" | "list", _) | ("call", Some("command" | "tool")) => Ok(()),
        ("page" | "sign_in", _) | ("call", Some("page")) => {
            let why = "Pages and sign-ins cannot be asked for by a command";
            Err(Refused::new(Code::NotAllowed, why))
        }
        _ => {
            let why = "This kind of exchange is not passed on from here";
            Err(Refused::new(Code::UnknownKind, why))
        }
    }
}

/// With its end. `None` if it is longer, or cut off.
fn line(from: &mut impl BufRead, most: u64) -> Option<Vec<u8>> {
    let mut line = vec![];
    from.take(most).read_until(b'\n', &mut line).ok()?;
    line.ends_with(b"\n").then_some(line)
}

fn refuse(mut c: &UnixStream, why: &Refused) -> Option<()> {
    let line = json!({ "refused": why });
    c.write_all(format!("{line}\n").as_bytes()).ok()?;
    // Closed with something unread, it could lose the answer.
    c.shutdown(Shutdown::Write).ok()?;
    pass(&mut Socket(c).take(BYTES), |_| Ok(()))
        .ok()
        .map(|_| ())
}

/// Each piece at once, up to the end.
fn pass(from: &mut impl Read, mut to: impl FnMut(&[u8]) -> Result<()>) -> Result<u64> {
    let mut all = 0;
    let mut piece = vec![0; 64 * 1024];
    loop {
        match from.read(&mut piece) {
            Ok(0) => return Ok(all),
            Ok(n) => {
                to(&piece[..n])?;
                all += n as u64;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// The number of the call, if the program waits for its end, and how old it is at most, if that is known. Too young, it could count as never
/// run although nobody knows.
fn waits_for(line: &[u8]) -> Option<(String, Option<u64>)> {
    #[derive(Deserialize)]
    struct Of {
        number: String,
        age: Option<u64>,
        #[serde(default)]
        wait: bool,
    }
    #[derive(Deserialize)]
    struct Line {
        call: Option<Of>,
        ask: Option<Of>,
        #[serde(flatten)]
        _other: std::collections::BTreeMap<String, IgnoredAny>,
    }
    let line: Line = serde_json::from_slice(line).ok()?;
    let ask = line.ask.filter(|a| a.wait);
    let call = line.call.map(|c| (c.number, Some(CALL)));
    call.or(ask.map(|a| (a.number, a.age)))
}

/// The program has closed all of its end. Before that it closes one direction, once it has said everything, and that is no reason to leave.
pub(super) fn is_gone(c: &UnixStream, wait: i32) -> bool {
    let mut p = libc::pollfd {
        fd: c.as_raw_fd(),
        events: 0,
        revents: 0,
    };
    // macOS says so only to one who asks whether it can write. Then it answers at once, so there is nothing to wait in.
    p.events = libc::POLLOUT;
    let n = unsafe { libc::poll(&mut p, 1, wait) };
    n > 0 && p.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
}

fn until_gone(c: &UnixStream) {
    // Woken by the system when it is, and not by looking again and again.
    let queue = unsafe { libc::kqueue() };
    if queue < 0 {
        while !is_gone(c, 0) {
            std::thread::sleep(Duration::from_millis(500));
        }
        return;
    }
    let mut look: libc::kevent = unsafe { std::mem::zeroed() };
    look.ident = c.as_raw_fd() as usize;
    look.filter = libc::EVFILT_WRITE;
    // Said once at each change, or a socket that can be written to would wake it all the time.
    look.flags = libc::EV_ADD | libc::EV_CLEAR;
    let mut said: libc::kevent = unsafe { std::mem::zeroed() };
    let mut first: *const libc::kevent = &look;
    loop {
        let n = unsafe {
            libc::kevent(
                queue,
                first,
                (!first.is_null()).into(),
                &mut said,
                1,
                std::ptr::null(),
            )
        };
        first = std::ptr::null();
        let error = n < 0 && Error::last_os_error().kind() != ErrorKind::Interrupted;
        if error || (n > 0 && said.flags & (libc::EV_EOF | libc::EV_ERROR) != 0) {
            break;
        }
    }
    unsafe { libc::close(queue) };
}

/// Until the other Mac has heard it. If it cannot be reached for so long, it has ended the command by itself.
pub(super) fn tell(road: &dyn Road, number: &str, age: impl Fn() -> Option<u64>) {
    let once = || -> Result<bool> {
        let Ok(mut far) = road.open() else {
            return Ok(false);
        };
        let line = json!({ "stop": { "number": number, "age": age() } });
        far.write_all(format!("{line}\n").as_bytes())?;
        far.finish()?;
        let mut said = vec![];
        far.take(HELLO).read_to_end(&mut said)?;
        Ok(said.ends_with(b"\n"))
    };
    let start = Instant::now();
    while !once().unwrap_or(false) && start.elapsed() < TELL {
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::super::check::{Approved, Code};
    use super::super::serve::tests::{command, number_of, say, Place, LAPTOP};
    use super::super::serve::Records;
    use super::*;
    use serde_json::Value;
    use std::sync::Mutex;

    /// The link: two ends on this Mac, and the real answers behind it.
    struct Link<A> {
        records: Arc<Records<A>>,
        down: AtomicBool,
        /// This Mac has joined another one, which has these records, too.
        other: AtomicBool,
        /// The far ends of all streams so far.
        streams: Mutex<Vec<UnixStream>>,
    }

    impl<A: Approved + Sync + Send + 'static> Road for Link<A> {
        fn open_to(&self, only: Option<&Between>) -> std::result::Result<Box<dyn Stream>, Refused> {
            assert_eq!(only, Some(&between()), "it is for one Mac only");
            if self.other.load(SeqCst) {
                let text = "another one".into();
                return Err(Refused {
                    code: Code::OtherMac,
                    text,
                });
            }
            if self.down.load(SeqCst) {
                let why = "Tower cannot be reached";
                return Err(Refused::new(Code::Unavailable, why));
            }
            let (ours, theirs) = UnixStream::pair().unwrap();
            self.streams
                .lock()
                .unwrap()
                .push(theirs.try_clone().unwrap());
            let records = self.records.clone();
            std::thread::spawn(move || records.serve(LAPTOP, 1, Box::new(Socket(theirs))));
            Ok(Box::new(Socket(ours)))
        }
    }

    impl<A> Link<A> {
        fn opened(&self) -> usize {
            self.streams.lock().unwrap().len()
        }
        fn cut(&self) {
            self.down.store(true, SeqCst);
            for s in &*self.streams.lock().unwrap() {
                let _ = s.shutdown(Shutdown::Write);
            }
        }
    }

    /// This Mac, with its own folder.
    macro_rules! joined {
        ($place:ident, $link:ident, $home:ident) => {
            let $place = Place::new();
            let $link = Arc::new(Link {
                records: $place.records.clone(),
                down: AtomicBool::new(false),
                other: AtomicBool::new(false),
                streams: Mutex::default(),
            });
            let $home = tempfile::tempdir().unwrap();
            serve($home.path(), Arc::new(hello), $link.clone()).unwrap();
        };
    }

    fn between() -> Between {
        Between {
            this: LAPTOP.into(),
            records: "the first".into(),
        }
    }

    fn hello(theirs: &str) -> (String, Theirs) {
        let theirs = match theirs {
            "fits\n" => Theirs::Fits(between()),
            "names no mac\n" => Theirs::Older,
            _ => Theirs::Misfit,
        };
        ("ours".into(), theirs)
    }

    /// Everything said, and one direction closed.
    fn send(home: &tempfile::TempDir, text: &str) -> UnixStream {
        let mut c = UnixStream::connect(home.path().join("calls.sock")).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        c.write_all(text.as_bytes()).unwrap();
        let _ = c.shutdown(Shutdown::Write);
        c
    }

    fn rest(c: UnixStream) -> String {
        let mut all = String::new();
        Socket(c).read_to_string(&mut all).unwrap();
        all
    }

    fn state(p: &Place, n: u32, wait: bool) -> Value {
        let ask = json!({ "ask": { "number": number_of(n), "age": 1, "wait": wait } });
        p.ask(ask).0["answer"]["state"].take()
    }

    #[test]
    fn a_call_and_its_answer_arrive_unchanged() {
        joined!(p, link, home);
        let call = say(1, "echo out; echo e >&2; exit 3");
        let said = rest(send(&home, &format!("fits\n{call}\n")));
        let (line, out) = p.ask(call);
        let (hello, said) = said.split_once('\n').unwrap();
        let (said, after) = said.split_once('\n').unwrap();
        assert_eq!(hello, "ours");
        assert_eq!(serde_json::from_str::<Value>(said).unwrap(), line);
        assert_eq!((after, &*out), ("out\ne\n", "out\ne\n"));
        // It was given its answer, so nobody is told that it is gone.
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!((link.opened(), p.starts()), (1, 1));
    }

    #[test]
    fn only_this_user_can_open_it_and_a_new_app_takes_it_over() {
        joined!(_p, link, home);
        let at = home.path().join("calls.sock");
        let mode = std::fs::metadata(at).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let other = |_: &str| ("new".into(), Theirs::Misfit);
        serve(home.path(), Arc::new(other), link).unwrap();
        assert_eq!(rest(send(&home, "fits\n")), "new\n");
    }

    #[test]
    fn nothing_is_sent_before_there_is_a_whole_line_of_one_that_fits() {
        joined!(_p, link, home);
        let call = say(1, "echo a").to_string();
        assert_eq!(rest(send(&home, &format!("older\n{call}\n"))), "ours\n");
        assert_eq!(rest(send(&home, &format!("fits\n{call}"))), "ours\n");
        assert_eq!(rest(send(&home, "fits\n")), "ours\n");
        assert_eq!(rest(send(&home, "fits")), "");
        assert_eq!(link.opened(), 0);
    }

    #[test]
    fn without_a_link_it_says_why() {
        joined!(p, link, home);
        link.cut();
        let said = rest(send(&home, &format!("fits\n{}\n", say(1, "echo a"))));
        let said: Value = serde_json::from_str(said.lines().nth(1).unwrap()).unwrap();
        let why = "Tower cannot be reached. Nothing was done.";
        assert_eq!(
            said,
            json!({ "refused": { "code": "unavailable", "text": why } })
        );
        assert_eq!(p.starts(), 0);
    }

    #[test]
    fn a_command_ends_with_the_program_that_waits_for_it() {
        joined!(p, link, home);
        p.write("inbox", "echo x > waits; exec sleep 60");
        let call = command(1, "inbox", json!([["--wait"]]));
        let c = send(&home, &format!("fits\n{call}\n"));
        p.until("waits");
        // It has closed one direction, and is still there.
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!((state(&p, 1, false), link.opened()), (json!("running"), 1));
        let start = Instant::now();
        drop(c);
        assert_eq!(state(&p, 1, true), "stopped");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    /// What the app says by itself goes to no other Mac either.
    #[test]
    fn a_program_that_goes_after_another_mac_was_joined_is_told_to_nobody_else() {
        joined!(p, link, home);
        p.write("inbox", "echo x > waits; exec sleep 60");
        let call = command(1, "inbox", json!([["--wait"]]));
        let c = send(&home, &format!("fits\n{call}\n"));
        p.until("waits");
        link.other.store(true, SeqCst);
        drop(c);
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!((state(&p, 1, false), link.opened()), (json!("running"), 1));
        // The first one is joined again.
        link.other.store(false, SeqCst);
        assert_eq!(state(&p, 1, true), "stopped");
    }

    #[test]
    fn a_program_that_names_no_mac_is_refused_before_there_is_a_stream() {
        joined!(p, link, home);
        let of = json!({ "number": number_of(1), "age": 1 });
        for line in [
            say(1, "echo a"),
            json!({ "ask": of }),
            json!({ "stop": of }),
            json!({ "got": of }),
            json!({ "list": {} }),
        ] {
            let said = rest(send(&home, &format!("names no mac\n{line}\n")));
            let said: Value = serde_json::from_str(said.lines().nth(1).unwrap()).unwrap();
            let why = "This program and the Millryte that runs are from versions that do not fit together. Open a new session. Nothing was done.";
            assert_eq!(
                said,
                json!({ "refused": { "code": "versions", "text": why } }),
                "{line}"
            );
        }
        assert_eq!((link.opened(), p.starts()), (0, 0));
    }

    #[test]
    fn a_hello_says_for_which_mac_it_is_and_the_answer_that_this_is_looked_at() {
        let of = |more: &str| {
            let speaks = "{\"hello\":{\"link\":1,\"oldest\":1,\"millryte\":\"0\"}";
            let (ours, theirs) = super::hello(&format!("{speaks}{more}}}\n"));
            let ours: Value = serde_json::from_str(&ours).unwrap();
            assert_eq!(ours["between"], true);
            theirs
        };
        let ids = json!({ "this": LAPTOP, "records": "the first" });
        assert_eq!(of(&format!(",\"between\":{ids}")), Theirs::Fits(between()));
        assert_eq!(of(""), Theirs::Older);
        assert_eq!(super::hello("{}").1, Theirs::Misfit);
    }

    #[test]
    fn a_program_that_goes_while_the_link_is_down_is_told_once_it_is_back() {
        joined!(p, link, home);
        p.write("inbox", "echo x > waits; exec sleep 60");
        let call = command(1, "inbox", json!([["--wait"]]));
        let _first = send(&home, &format!("fits\n{call}\n"));
        p.until("waits");
        link.cut();
        // The program saw the end, and asks. While it does, the link is there again.
        link.down.store(false, SeqCst);
        let ask = json!({ "ask": { "number": number_of(1), "age": 1, "wait": true } });
        let c = send(&home, &format!("fits\n{ask}\n"));
        while link.opened() < 2 {
            std::thread::sleep(Duration::from_millis(5));
        }
        link.down.store(true, SeqCst);
        drop(c);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(state(&p, 1, false), "running");
        link.down.store(false, SeqCst);
        assert_eq!(state(&p, 1, true), "stopped");
    }

    #[test]
    fn a_link_that_breaks_ends_the_connection_and_not_the_call() {
        joined!(p, link, home);
        let call = say(
            1,
            "echo x > runs; while [ ! -e go ] && kill -0 $PPID; do sleep 0.02; done; echo done",
        );
        let c = send(&home, &format!("fits\n{call}\n"));
        p.until("runs");
        link.cut();
        assert_eq!(rest(c), "ours\n");
        assert_eq!(state(&p, 1, false), "running");
        p.write("go", "");
        assert_eq!(state(&p, 1, true), "ended");
        assert_eq!(p.starts(), 1);
    }

    /// The other Mac, as far as it matters here: what arrived in each stream until its end, or that it broke off.
    struct Ear(Mutex<std::sync::mpsc::Sender<(Vec<u8>, usize)>>);

    impl Road for Ear {
        fn open_to(&self, _: Option<&Between>) -> std::result::Result<Box<dyn Stream>, Refused> {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let tell = self.0.lock().unwrap().clone();
            std::thread::spawn(move || {
                let mut from = BufReader::new(Socket(&theirs));
                let mut line = vec![];
                from.read_until(b'\n', &mut line).unwrap();
                let rest = std::io::copy(&mut from, &mut std::io::sink()).unwrap();
                tell.send((line.clone(), rest as usize)).unwrap();
                // Only a stop is answered. A call runs on.
                if line.starts_with(b"{\"stop\"") {
                    (&theirs).write_all(b"{\"stopped\":true}\n").unwrap();
                } else if rest > 0 {
                    (&theirs).write_all(b"all of it\n").unwrap();
                } else {
                    let _ = theirs.set_read_timeout(None);
                    std::thread::sleep(Duration::from_secs(60));
                }
            });
            Ok(Box::new(Socket(ours)))
        }
    }

    fn ear() -> (
        tempfile::TempDir,
        std::sync::mpsc::Receiver<(Vec<u8>, usize)>,
    ) {
        let (tell, heard) = std::sync::mpsc::channel();
        let home = tempfile::tempdir().unwrap();
        serve(
            home.path(),
            Arc::new(hello),
            Arc::new(Ear(Mutex::new(tell))),
        )
        .unwrap();
        (home, heard)
    }

    /// The other Mac takes a stop and never answers it. Only then the call says more than fits in between.
    struct Deaf {
        says: Mutex<std::sync::mpsc::Sender<String>>,
        stops: Arc<Mutex<Vec<UnixStream>>>,
    }

    impl Road for Deaf {
        fn open_to(&self, _: Option<&Between>) -> std::result::Result<Box<dyn Stream>, Refused> {
            use ErrorKind::{BrokenPipe, NotConnected, WouldBlock};
            let (ours, theirs) = UnixStream::pair().unwrap();
            let (says, stops) = (self.says.lock().unwrap().clone(), self.stops.clone());
            std::thread::spawn(move || {
                let mut line = vec![];
                let _ = BufReader::new(&theirs).read_until(b'\n', &mut line);
                if line.starts_with(b"{\"stop\"") {
                    stops.lock().unwrap().push(theirs);
                    return;
                }
                says.send("came".to_owned()).unwrap();
                let start = Instant::now();
                while stops.lock().unwrap().is_empty() && start.elapsed() < SAYS {
                    std::thread::sleep(Duration::from_millis(5));
                }
                let limit = Some(Duration::from_secs(5));
                theirs.set_write_timeout(limit).unwrap();
                let all = &mut std::io::repeat(b'a').take(8 << 20);
                let _ = says.send(match std::io::copy(all, &mut &theirs) {
                    // The second one if it is closed in the middle of a write.
                    Err(e) if matches!(e.kind(), BrokenPipe | NotConnected) => "given back".into(),
                    Err(e) if e.kind() == WouldBlock => "kept, and nobody reads".into(),
                    Ok(n) => format!("kept, and {n} bytes went through"),
                    Err(e) => format!("not known: {:?}, {e}", e.kind()),
                });
            });
            Ok(Box::new(Socket(ours)))
        }
    }

    #[test]
    fn a_stream_that_nobody_reads_is_given_back_before_the_stop_has_arrived() {
        let (says, heard) = std::sync::mpsc::channel();
        let stops = Arc::new(Mutex::new(vec![]));
        let home = tempfile::tempdir().unwrap();
        let road = Deaf {
            says: Mutex::new(says),
            stops: stops.clone(),
        };
        serve(home.path(), Arc::new(hello), Arc::new(road)).unwrap();
        let next = || heard.recv_timeout(2 * SAYS).unwrap();
        let c = send(&home, &format!("fits\n{}\n", say(1, "a")));
        assert_eq!(next(), "came");
        drop(c);
        let became = next();
        assert_eq!(stops.lock().unwrap().drain(..).count(), 1);
        assert_eq!(became, "given back");
    }

    /// Only the first time, or the way of the stop would count as well.
    struct Slow(Ear, AtomicBool);

    impl Road for Slow {
        fn open_to(&self, _: Option<&Between>) -> std::result::Result<Box<dyn Stream>, Refused> {
            if !self.1.swap(true, SeqCst) {
                std::thread::sleep(Duration::from_secs(2));
            }
            self.0.open()
        }
    }

    #[test]
    fn a_stop_counts_the_time_that_the_way_to_the_other_mac_took() {
        let (tell, heard) = std::sync::mpsc::channel();
        let home = tempfile::tempdir().unwrap();
        let road = Arc::new(Slow(Ear(Mutex::new(tell)), AtomicBool::new(false)));
        serve(home.path(), Arc::new(hello), road).unwrap();
        let ask = json!({ "ask": { "number": number_of(1), "age": 7, "wait": true } });
        let c = send(&home, &format!("fits\n{ask}\n"));
        let next = || heard.recv_timeout(Duration::from_secs(20)).unwrap().0;
        next();
        drop(c);
        let stop: Value = serde_json::from_slice(&next()).unwrap();
        // One more for the part of a second that is not seen.
        let least = 7 + 2 + 1;
        assert!(stop["stop"]["age"].as_u64().unwrap() >= least, "{stop}");
    }

    #[test]
    fn a_stop_says_how_old_its_number_is_at_most() {
        let (home, heard) = ear();
        let next = || heard.recv_timeout(Duration::from_secs(20)).unwrap().0;
        for (line, least) in [
            (say(1, "a"), Some(CALL)),
            (
                json!({ "ask": { "number": number_of(1), "age": 7, "wait": true } }),
                Some(7),
            ),
            (
                json!({ "ask": { "number": number_of(1), "age": null, "wait": true } }),
                None,
            ),
        ] {
            let c = send(&home, &format!("fits\n{line}\n"));
            next();
            // One second is in it already, because it is counted in whole ones.
            std::thread::sleep(Duration::from_millis(1100));
            drop(c);
            let stop: Value = serde_json::from_slice(&next()).unwrap();
            assert_eq!(stop["stop"]["number"], number_of(1));
            let age = stop["stop"]["age"].as_u64();
            assert_eq!(age.is_some(), least.is_some());
            assert!(
                age.is_none_or(|a| (2..30).contains(&(a - least.unwrap()))),
                "{age:?}"
            );
        }
    }

    /// The other side answers and closes just before this step, or takes nothing more and stays silent.
    struct Early {
        ours: Socket<UnixStream>,
        theirs: Option<UnixStream>,
        before: &'static str,
        limits: Arc<Mutex<Vec<Option<Duration>>>>,
    }

    impl Early {
        fn at(&mut self, step: &str) -> Result<()> {
            if step == self.before {
                if let Some(mut theirs) = self.theirs.take() {
                    theirs.write_all(b"early\n")?;
                }
            }
            if self.before == "silent" && step != "limit" {
                return Err(ErrorKind::WouldBlock.into());
            }
            Ok(())
        }
    }

    impl Read for Early {
        fn read(&mut self, to: &mut [u8]) -> Result<usize> {
            if self.before == "silent" {
                return Err(ErrorKind::WouldBlock.into());
            }
            self.ours.read(to)
        }
    }

    impl Write for Early {
        fn write(&mut self, all: &[u8]) -> Result<usize> {
            self.at(if all.starts_with(b"{") {
                "line"
            } else {
                "more"
            })?;
            self.ours.write(all)
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    impl Stream for Early {
        fn finish(&mut self) -> Result<()> {
            self.at("finish")?;
            self.ours.finish()
        }
        fn limit(&mut self, limit: Option<Duration>) -> Result<()> {
            self.limits.lock().unwrap().push(limit);
            self.at("limit")?;
            self.ours.limit(limit)
        }
        fn gone(&mut self) -> bool {
            self.ours.gone()
        }
    }

    struct Quick(&'static str, Arc<Mutex<Vec<Option<Duration>>>>);

    impl Road for Quick {
        fn open_to(&self, _: Option<&Between>) -> std::result::Result<Box<dyn Stream>, Refused> {
            let (ours, theirs) = UnixStream::pair().unwrap();
            Ok(Box::new(Early {
                ours: Socket(ours),
                theirs: Some(theirs),
                before: self.0,
                limits: self.1.clone(),
            }))
        }
    }

    #[test]
    fn an_answer_that_comes_before_everything_is_said_arrives() {
        for (before, said, limit) in [
            ("line", "ours\nearly\n", Some(SAYS)),
            ("more", "ours\nearly\n", Some(SAYS)),
            ("finish", "ours\nearly\n", Some(SAYS)),
            ("limit", "ours\nearly\n", None),
            // Without a limit this would wait for good.
            ("silent", "ours\n", Some(SAYS)),
        ] {
            let limits = Arc::new(Mutex::new(vec![]));
            let home = tempfile::tempdir().unwrap();
            let road = Arc::new(Quick(before, limits.clone()));
            serve(home.path(), Arc::new(hello), road).unwrap();
            let call = json!({ "list": {} });
            assert_eq!(
                rest(send(&home, &format!("fits\n{call}\nmore"))),
                said,
                "{before}"
            );
            assert_eq!(*limits.lock().unwrap(), [limit], "{before}");
        }
    }

    /// It could take an error while it writes for a break, and not look at the answer.
    #[test]
    fn a_program_can_say_everything_although_it_was_refused_already() {
        let home = tempfile::tempdir().unwrap();
        let road = Arc::new(Quick("more", Arc::default()));
        serve(home.path(), Arc::new(hello), road).unwrap();
        let mut c = UnixStream::connect(home.path().join("calls.sock")).unwrap();
        c.write_all(
            format!(
                "fits\n{}\n",
                json!({ "call": { "kind": "command", "number": number_of(1) } })
            )
            .as_bytes(),
        )
        .unwrap();
        let piece = [b'a'; 64 * 1024];
        for n in 0..64 {
            let said = c.write_all(&piece);
            assert!(said.is_ok(), "piece {n}: {said:?}");
        }
        c.shutdown(Shutdown::Write).unwrap();
        assert_eq!(rest(c), "ours\nearly\n");
    }

    #[test]
    fn no_more_is_passed_on_than_a_call_may_have() {
        let (home, heard) = ear();
        let send = |more: u64| {
            let mut c = UnixStream::connect(home.path().join("calls.sock")).unwrap();
            c.write_all(format!("fits\n{}\n", json!({ "list": {} })).as_bytes())
                .unwrap();
            let _ = std::io::copy(&mut std::io::repeat(b'a').take(BYTES + more), &mut c);
            let _ = c.shutdown(Shutdown::Write);
            heard.recv_timeout(Duration::from_secs(20)).unwrap();
            rest(c)
        };
        assert_eq!(send(0), "ours\nall of it\n");
        assert_eq!(send(1), "ours\n");
    }

    /// Alone, because it counts what the whole process has open: `cargo test --lib -- --ignored --exact` and its name.
    #[test]
    #[ignore = "counts the files of the whole process"]
    fn how_many_files_a_command_that_waits_takes_on_a_joined_mac() {
        let (home, heard) = ear();
        let open = || std::fs::read_dir("/dev/fd").unwrap().count();
        let before = open();
        let all: Vec<_> = (1..=20)
            .map(|n| {
                let c = send(&home, &format!("fits\n{}\n", say(n, "a")));
                heard.recv_timeout(Duration::from_secs(20)).unwrap();
                c
            })
            .collect();
        std::thread::sleep(Duration::from_millis(500));
        // Less the program's own end, and the two of the stand-in for the link.
        let each = (open() - before).div_ceil(20) - 3;
        println!("{each} files for each command that waits");
        assert!(each <= 4);
        drop(all);
    }

    #[test]
    fn only_what_is_for_agents_is_passed_on() {
        joined!(p, link, home);
        let send = |line: &str| {
            let said = rest(send(&home, &format!("fits\n{line}\n")));
            let said = said.lines().nth(1).expect("an answer").to_owned();
            serde_json::from_str::<Value>(&said).unwrap()["refused"]["code"].take()
        };
        let kind = |kind: Value| {
            let mut call = say(1, "echo a");
            call["call"]["kind"] = kind;
            call.to_string()
        };
        let page =
            json!({ "page": { "tool": "floor", "method": "GET", "path": "/", "headers": [] } });
        for (line, code) in [
            (r#"{"sign_in":{"tool":"floor"}}"#.into(), "not_allowed"),
            (r#"{"sign\u005fin":{"tool":"floor"}}"#.into(), "not_allowed"),
            (page.to_string(), "not_allowed"),
            (kind(json!("page")), "not_allowed"),
            (kind(json!("other")), "unknown_kind"),
            (kind(json!(null)), "unknown_kind"),
            (json!({ "sessions": {} }).to_string(), "unknown_kind"),
            (json!({ "hello": {} }).to_string(), "unknown_kind"),
            // What the next reader could take for something else.
            (
                r#"{"list":{},"sign_in":{"tool":"floor"}}"#.into(),
                "malformed",
            ),
            (
                r#"{"call":{"kind":"command","kind":"page"}}"#.into(),
                "malformed",
            ),
            (r#"{"call":["page"]}"#.into(), "malformed"),
            (kind(json!(1)), "malformed"),
            ("[]".into(), "malformed"),
            ("no json".into(), "malformed"),
        ] {
            assert_eq!(send(&line), code, "{line}");
        }
        assert_eq!((link.opened(), p.starts()), (0, 0));
        // The five that are.
        let of = |n| json!({ "number": number_of(n), "age": 1 });
        assert_eq!(send(&say(1, "echo a").to_string()), Value::Null);
        for kind in ["ask", "stop", "got"] {
            assert_eq!(send(&json!({ kind: of(1) }).to_string()), Value::Null);
        }
        assert_eq!((link.opened(), p.starts()), (4, 1));
        // Not sent: its answer would start the servers of the tools.
        assert_eq!(for_agents(br#"{"list":{}}"#), Ok(()));
    }

    #[test]
    fn it_knows_whose_end_the_program_waits_for() {
        let of = |line: Value| waits_for(line.to_string().as_bytes());
        assert_eq!(
            of(json!({ "call": { "number": "1", "x": [1] } })),
            Some(("1".into(), Some(CALL)))
        );
        assert_eq!(
            of(json!({ "ask": { "number": "1", "age": 7, "wait": true } })),
            Some(("1".into(), Some(7)))
        );
        let old = json!({ "ask": { "number": "1", "age": null, "wait": true } });
        assert_eq!(of(old), Some(("1".into(), None)));
        for line in [
            json!({ "ask": { "number": "1", "age": 1 } }),
            json!({ "got": { "number": "1" } }),
            json!({ "stop": { "number": "1" } }),
            json!({ "list": {} }),
            json!([]),
        ] {
            assert_eq!(of(line), None);
        }
    }
}
