//! The way from a joined Mac to the one with the records, through the Millryte that runs on this Mac: parts 1, 4 and 5 of
//! docs/mac-agreement.md.
//!
//! **A call is sent once.** Whatever happens after that, only its number is asked for, so it never runs twice. If nobody can tell what
//! became of it, that is what the agent hears.
//!
//! **All of it goes to the Mac that the call was for**, and to no other that this one has joined meanwhile. The app looks at that when it
//! passes something on.

use super::asks::{hidden, LINE};
use super::mac::Other;
use super::patience;
use super::socket::Socket;
use super::speaks::{fits, Between, Fit, Hello, HELLO, SPEAKS};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

/// As in part 1. The three that a tool can end with, too, are `NO_APP`, `TRY_AGAIN` and `WRONG_USE`.
const RAN_BUT: i32 = 74;
const UNKNOWN: i32 = 76;
const NOT_ALLOWED: i32 = 77;
const DOES_NOT_FIT: i32 = 78;

/// This Mac has joined another one than the one that something is for. The app here says so, and has passed nothing on.
const OTHER_MAC: &str = "other_mac";

/// What follows a line at most, and a line itself. That of the lists has the descriptions of all agent tools in it.
const BYTES: u64 = 64 << 20;
/// Of an export.
const FILES: usize = 1000;
/// Of a file, in one write. Each has its own time.
const PART: usize = 64 << 10;
/// An answer of so many bytes is confirmed, whatever it was for: part 8. Few are so long, and they are what takes the room there.
const LARGE: u128 = 64 << 10;
/// Between two tries.
const AGAIN: Duration = Duration::from_millis(200);
/// An `ask` that held for so long waited there for the end. The time to connect again then begins anew.
const HELD: Duration = Duration::from_secs(1);

/// A call is on its way, or was. Nobody can take it back.
pub static SENT: AtomicBool = AtomicBool::new(false);

type Files = BufReader<Socket<UnixStream>>;

/// Its line, what follows it, and how long it took to come after all was sent.
type Came = (Value, Files, Duration);

#[derive(Debug)]
pub enum End {
    /// It is as if it had run on this Mac.
    Ran {
        exit: i32,
        out: Vec<u8>,
        err: Vec<u8>,
        /// The other Mac has to hear that this has arrived, also if it marked nothing as read. Then it can make room.
        confirm: bool,
        /// The folder of the call on the other Mac, whose path can be in the outputs.
        folder: Option<String>,
        /// Means something only for a command that writes a folder, and only if it ended with 0.
        export: Export,
    },
    Said(Said),
}

/// What an export has written on the other Mac.
#[derive(Debug, PartialEq)]
pub enum Export {
    /// Each file by its name, with all that is in it. Nobody has looked at the names yet.
    Files(Vec<(String, Vec<u8>)>),
    /// It wrote some, and they are not kept there.
    Gone,
    /// So many bytes.
    TooLarge(u64),
    /// Nothing that is an export.
    Nothing,
}

/// What this Mac says in place of the tool.
#[derive(Debug)]
pub struct Said {
    pub code: i32,
    pub text: String,
    /// The other Mac refused it with this word, and did nothing.
    pub refused: Option<String>,
}

fn said(code: i32, text: impl Into<String>) -> Said {
    Said {
        code,
        text: text.into(),
        refused: None,
    }
}

/// How long to try to connect again after a break.
#[derive(Clone, Copy)]
pub enum Tries {
    /// For so long after each.
    Each(Duration),
    /// An agent has given up by then.
    Until(Instant),
}

impl Tries {
    fn end(self) -> Instant {
        match self {
            Tries::Each(d) => Instant::now() + d,
            Tries::Until(t) => t,
        }
    }
}

/// Something to run.
pub struct Call {
    pub number: String,
    /// When the number was made, by [`steady`].
    pub made: i64,
    /// All other fields, but for `start_within`.
    pub what: Value,
    /// The contents of its files, which follow the line.
    pub files: Vec<Vec<u8>>,
    /// It has to have started by then.
    pub start_by: Instant,
    pub tries: Tries,
    /// It waits for hours, and ends when nobody listens.
    pub waits: bool,
    /// It has said that files may come back, and there is a place for them here. To any other call none come, whatever the answer says.
    pub takes_files: bool,
    /// How to look whether it was done.
    pub look: String,
}

/// Why there is no answer.
enum Broke {
    /// Nothing of it has reached the app.
    NotSent(Error),
    /// Perhaps it has. It held for so long after all was sent.
    Cut(Duration),
    Misfit,
}

#[derive(Deserialize)]
struct Refusal {
    code: String,
    text: String,
}

#[derive(Deserialize)]
struct OneFile {
    name: String,
    size: u64,
}

#[derive(Deserialize)]
struct Answer {
    state: String,
    exit: Option<i32>,
    #[serde(default)]
    stdout: u64,
    #[serde(default)]
    stderr: u64,
    #[serde(default)]
    too_large: bool,
    #[serde(default)]
    gone: bool,
    #[serde(default)]
    no_room: bool,
    #[serde(default)]
    confirm: bool,
    #[serde(default)]
    files: Vec<OneFile>,
    #[serde(default)]
    files_gone: bool,
    files_bytes: Option<u64>,
    #[serde(default)]
    no_export: bool,
    folder: Option<String>,
    text: Option<String>,
}

/// Milliseconds that go on while the Mac sleeps. An age that is too small would turn "nobody knows" into "it never ran".
pub fn steady() -> i64 {
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC_RAW, &mut t) };
    t.tv_sec * 1000 + t.tv_nsec / 1_000_000
}

pub fn new_number() -> String {
    let mut b = [0u8; 16];
    unsafe { libc::arc4random_buf(b.as_mut_ptr().cast(), b.len()) };
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn is_number(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Clone)]
pub struct Far {
    pub home: PathBuf,
    /// What the Mac with the records is called.
    pub there: String,
    /// Nothing goes to any other.
    between: Between,
}

impl Far {
    pub fn new(home: &Path, there: &Other) -> Far {
        Far {
            home: home.into(),
            there: there.name.clone(),
            between: Between {
                this: there.this.clone(),
                records: there.id.clone(),
            },
        }
    }

    pub fn call(&self, c: &Call) -> End {
        // The app may just be starting again.
        let mut until = Instant::now() + patience(10);
        if let Tries::Until(t) = c.tries {
            until = until.min(t);
        }
        loop {
            let left = c.start_by.saturating_duration_since(Instant::now());
            let mut call = c.what.clone();
            call["number"] = json!(c.number);
            // It counts from when the line arrives there. Rounded down, or it could start after the agent has given up.
            call["start_within"] = json!(left.as_secs());
            let long = json!({ "call": call }).to_string().len();
            if long > LINE {
                let there = &self.there;
                let why = format!("This is too large to send to {there}: {long} bytes, and at most {LINE} can go. Nothing was done.");
                return End::Said(wrong_words(why));
            }
            match self.sends("call", call, &c.files, None) {
                Ok(end) => return self.first(c, end),
                Err(Broke::NotSent(e)) => {
                    // A sandbox does not change its mind.
                    if e.kind() == ErrorKind::PermissionDenied || Instant::now() >= until {
                        return End::Said(self.no_app(&e));
                    }
                }
                Err(Broke::Misfit) => return End::Said(misfit()),
                Err(Broke::Cut(_)) => return self.what_became(c),
            }
            std::thread::sleep(AGAIN);
        }
    }

    /// What the answer to the call itself says.
    fn first(&self, c: &Call, (line, files, _): Came) -> End {
        if let Some(r) = refusal(&line) {
            // It is sent again only if the app never had its whole line, and the app passes on no other. So no byte of it has left.
            let other = r.code == OTHER_MAC;
            return End::Said(if other {
                self.never_arrived()
            } else {
                refused(r)
            });
        }
        match self.end(&line, files, c) {
            Some(end) => end,
            // Cut off, not understood, or not the end.
            None => self.what_became(c),
        }
    }

    /// Asks for the number until there is an answer.
    fn what_became(&self, c: &Call) -> End {
        let mut until = c.tries.end();
        loop {
            // Rounded up.
            let age = (steady() - c.made) / 1000 + 1;
            let ask = json!({ "number": c.number, "age": age, "wait": true });
            // An app that hangs, and a refusal that takes its time, hold nothing.
            let held = match self.exchange("ask", ask, None) {
                Ok((line, files, held)) => match refusal(&line) {
                    Some(r) if r.code == "unavailable" => Duration::ZERO,
                    // The one that knows cannot be asked any more.
                    Some(r) if r.code == OTHER_MAC => {
                        return End::Said(self.nobody_knows(c, &self.broke()))
                    }
                    // This says nothing about the call, also if this Mac was removed meanwhile.
                    Some(r) => {
                        let why = r.text.trim_end_matches("Nothing was done.").trim_end();
                        return End::Said(self.nobody_knows(c, why));
                    }
                    None => {
                        if let Some(end) = self.end(&line, files, c) {
                            return end;
                        }
                        held
                    }
                },
                Err(Broke::Misfit) => {
                    let why = "Millryte on this Mac was updated meanwhile.";
                    return End::Said(self.nobody_knows(c, why));
                }
                Err(Broke::NotSent(_)) => Duration::ZERO,
                Err(Broke::Cut(held)) => held,
            };
            if held >= HELD {
                until = c.tries.end();
            }
            if Instant::now() >= until {
                let there = &self.there;
                return End::Said(if c.waits {
                    let why = format!("{there} could not be reached for two minutes. Start this again when it is back.");
                    said(super::TRY_AGAIN, why)
                } else {
                    self.nobody_knows(c, &self.broke())
                });
            }
            std::thread::sleep(AGAIN);
        }
    }

    fn broke(&self) -> String {
        format!("The link to {} broke.", self.there)
    }

    fn never_arrived(&self) -> Said {
        let there = &self.there;
        said(super::TRY_AGAIN, format!("The link to {there} broke before the call arrived. Nothing was done. You can run it again."))
    }

    fn nobody_knows(&self, c: &Call, why: &str) -> Said {
        let text = format!(
            "{why} The call may have been done. {} When the link is back, `millryte call {}` says what became of it.",
            c.look, c.number
        );
        said(UNKNOWN, text)
    }

    /// The same for one that waits for the end. That it still runs is then no answer: the other Mac says so when it takes the connection
    /// for one that is gone.
    fn end(&self, line: &Value, files: Files, c: &Call) -> Option<End> {
        let runs = line["answer"]["state"] == "running";
        (!runs).then(|| self.answer(line, files, c))?
    }

    /// `None` if it is not whole, or makes no sense.
    fn answer(&self, line: &Value, mut files: Files, c: &Call) -> Option<End> {
        let a: Answer = object(line, "answer")?;
        let there = &self.there;
        let text = shown(&a.text.unwrap_or_default());
        let say = |code, text: String| Some(End::Said(said(code, text)));
        match a.state.as_str() {
            "ended" => {
                let exit = a.exit?;
                let large = u128::from(a.stdout) + u128::from(a.stderr);
                let then = if a.files_gone {
                    "The files of this export are not kept there either: export again."
                } else {
                    "Do not run it again for that."
                };
                if a.too_large || large > BYTES.into() {
                    return say(RAN_BUT, format!("This ran on {there} and ended with {exit}, but its output is too large to send: {large} bytes. {then}"));
                }
                if a.no_room {
                    return say(RAN_BUT, format!("This ran on {there} and ended with {exit}, but {there} had no room to keep its output: {large} bytes. {then}"));
                }
                if a.gone {
                    let then = if a.files_gone {
                        format!(" {then}")
                    } else {
                        String::new()
                    };
                    return say(RAN_BUT, format!("This ran on {there} and ended with {exit}, but its output is not kept there any more.{then}"));
                }
                let mut piece = |size: u64| {
                    let mut all = vec![];
                    files.by_ref().take(size).read_to_end(&mut all).ok()?;
                    (all.len() as u64 == size).then_some(all)
                };
                let (out, err) = (piece(a.stdout)?, piece(a.stderr)?);
                let confirm = a.confirm || large >= LARGE;
                let bytes: u128 = a.files.iter().map(|f| u128::from(f.size)).sum();
                let fit = a.files.len() <= FILES && bytes <= BYTES.into();
                let export = if let Some(bytes) = a.files_bytes {
                    Export::TooLarge(bytes)
                } else if a.no_export {
                    Export::Nothing
                } else if a.files_gone {
                    Export::Gone
                } else if c.takes_files && !a.files.is_empty() && fit {
                    // If one is cut off, it is asked for again, and then they are gone.
                    let files = a.files.into_iter();
                    let files = files.map(|f| Some((f.name, piece(f.size)?)));
                    Export::Files(files.collect::<Option<_>>()?)
                } else {
                    Export::Nothing
                };
                Some(End::Ran {
                    exit,
                    out,
                    err,
                    confirm,
                    folder: a.folder,
                    export,
                })
            }
            "never" => Some(End::Said(self.never_arrived())),
            "stopped" => say(super::TRY_AGAIN, text),
            "running" => say(
                UNKNOWN,
                format!("This is still running on {there}. Ask again later."),
            ),
            "too_old" => say(
                UNKNOWN,
                format!(
                    "{there} does not know this call any more. Nobody can say whether it was done."
                ),
            ),
            // Also a word that only a newer Millryte knows.
            _ => say(
                UNKNOWN,
                format!(
                    "{there} cannot tell how this ended. It may have been done. {}",
                    c.look
                ),
            ),
        }
    }

    /// For `millryte call`: what is known of it now. Why it cannot be asked for says nothing about the call.
    pub fn look_up(&self, number: &str) -> End {
        let about_this = |mut s: Said| {
            s.text = s.text.replace(" Nothing was done.", "");
            End::Said(s)
        };
        let nothing = Call {
            number: number.into(),
            made: 0,
            what: Value::Null,
            files: vec![],
            start_by: Instant::now(),
            tries: Tries::Until(Instant::now()),
            waits: false,
            takes_files: false,
            look: "Look before you repeat it.".into(),
        };
        let until = Instant::now() + patience(10);
        loop {
            let ask = json!({ "number": number, "age": null, "wait": false });
            let end = match self.exchange("ask", ask, Some(patience(60))) {
                Ok((line, files, _)) => match refusal(&line) {
                    Some(r) if r.code == OTHER_MAC => None,
                    Some(r) => return about_this(refused(r)),
                    None => self.answer(&line, files, &nothing),
                },
                Err(Broke::Misfit) => return about_this(misfit()),
                Err(Broke::NotSent(e)) if e.kind() == ErrorKind::PermissionDenied => {
                    return about_this(self.no_app(&e))
                }
                Err(_) => None,
            };
            if let Some(end) = end {
                return end;
            }
            if Instant::now() >= until {
                let why = format!("{} did not answer. Try again.", self.there);
                return End::Said(said(super::NO_APP, why));
            }
            std::thread::sleep(AGAIN);
        }
    }

    /// The agent was given the whole answer. If this does not arrive, it gets the same messages once more, and an answer without any
    /// takes up room there for a day.
    ///
    /// Not `all` if whoever read it stopped before its end. The other Mac knows whether that matters.
    pub fn got(&self, number: &str, all: bool) {
        let mut got = json!({ "number": number });
        if !all {
            got["all"] = json!(false);
        }
        let limit = Duration::from_secs(5);
        let (far, (tx, done)) = (self.clone(), channel());
        let tell = move || {
            let _ = far.exchange("got", got, Some(limit));
            let _ = tx.send(());
        };
        // The agent waits for this. An app that hangs before its first word has a longer limit of its own.
        if std::thread::Builder::new().spawn(tell).is_ok() {
            let _ = done.recv_timeout(limit);
        }
    }

    /// Nobody waits for this call any more.
    pub fn stop(&self, number: &str, made: i64) {
        let age = (steady() - made) / 1000 + 1;
        let stop = json!({ "number": number, "age": age });
        let _ = self.exchange("stop", stop, Some(Duration::from_secs(5)));
    }

    /// The fixed lists of the Mac with the records, and what its tools offer to agents.
    pub fn list(&self, until: Instant) -> Result<Value, Said> {
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let e = match self.exchange("list", json!({}), Some(left.max(AGAIN))) {
                Ok((mut line, _, _)) => match refusal(&line) {
                    Some(r) if r.code == OTHER_MAC => return Err(self.never_arrived()),
                    Some(r) => return Err(refused(r)),
                    None => return Ok(line["list"].take()),
                },
                Err(Broke::Misfit) => return Err(misfit()),
                Err(Broke::NotSent(e)) if e.kind() == ErrorKind::PermissionDenied => {
                    return Err(self.no_app(&e))
                }
                Err(Broke::NotSent(e)) => Some(e),
                Err(Broke::Cut(_)) => None,
            };
            if Instant::now() >= until {
                return Err(match e {
                    Some(e) => self.no_app(&e),
                    None => {
                        let why = format!("{} did not answer. Nothing was done.", self.there);
                        said(super::NO_APP, why)
                    }
                });
            }
            std::thread::sleep(AGAIN);
        }
    }

    fn no_app(&self, e: &Error) -> Said {
        let there = &self.there;
        let text = if e.kind() == ErrorKind::PermissionDenied {
            format!("The records are on {there}, and this program may not talk to Millryte on this Mac: {e}. Nothing was done.")
        } else {
            format!("The records are on {there}, and Millryte does not run on this Mac, which has to pass this on. Nothing was done. Open Millryte.")
        };
        said(super::NO_APP, text)
    }

    /// One exchange, on a connection of its own. `limit` is for the answer: some commands wait for hours, and a connection that breaks
    /// says so.
    fn exchange(&self, kind: &str, with: Value, limit: Option<Duration>) -> Result<Came, Broke> {
        self.sends(kind, with, &[], limit)
    }

    /// The same, with files behind the line.
    fn sends(
        &self,
        kind: &str,
        with: Value,
        files: &[Vec<u8>],
        limit: Option<Duration>,
    ) -> Result<Came, Broke> {
        let not_sent = Broke::NotSent;
        let c = UnixStream::connect(self.home.join("calls.sock")).map_err(not_sent)?;
        // An app that hangs is as good as none.
        c.set_read_timeout(Some(patience(10))).map_err(not_sent)?;
        c.set_write_timeout(Some(patience(10))).map_err(not_sent)?;
        let hello = Hello {
            speaks: SPEAKS,
            millryte: env!("CARGO_PKG_VERSION").into(),
            tools: Default::default(),
            host: None,
        };
        let mut from = BufReader::new(Socket(c));
        let to = |from: &mut Files, line: Value| {
            let line = format!("{line}\n");
            from.get_mut().write_all(line.as_bytes())
        };
        let first = json!({ "hello": hello, "between": self.between });
        to(&mut from, first).map_err(not_sent)?;
        let mut theirs = line(&mut from, HELLO as u64).map_err(not_sent)?;
        // An older app passes everything on to whichever Mac is joined.
        let looks = theirs["between"] == true;
        let theirs: Option<Hello> = serde_json::from_value(theirs["hello"].take()).ok();
        let theirs = theirs.ok_or(Broke::Misfit)?;
        if !looks || !matches!(fits(SPEAKS, theirs.speaks), Fit::Fits(_)) {
            return Err(Broke::Misfit);
        }
        if kind == "call" {
            SENT.store(true, SeqCst);
        }
        // The app passes on whole lines only, and the last byte of this one is its end.
        let sent = to(&mut from, json!({ kind: with }));
        let c = &from.get_ref().0;
        if sent.is_ok() && !files.is_empty() {
            // The app passes them on as fast as the link takes them, and gives up on it after 30 seconds.
            let _ = c.set_write_timeout(Some(patience(40)));
            // It can have been refused before it was all there. If it broke, its number says what became of it.
            let mut parts = files.iter().flat_map(|f| f.chunks(PART));
            let _ = parts.try_for_each(|p| {
                let mut c = c;
                c.write_all(p)
            });
        }
        let _ = c.shutdown(Shutdown::Write);
        let _ = c.set_read_timeout(limit);
        let all_sent = Instant::now();
        // Also after an error: the app can have refused it before it was all there.
        match (line(&mut from, BYTES), sent) {
            (Ok(line), _) => Ok((line, from, all_sent.elapsed())),
            (Err(_), Err(e)) => {
                if kind == "call" {
                    SENT.store(false, SeqCst);
                }
                Err(not_sent(e))
            }
            (Err(_), Ok(())) => Err(Broke::Cut(all_sent.elapsed())),
        }
    }
}

/// A whole one. Half a line can look like an answer.
fn line(from: &mut Files, most: u64) -> Result<Value, Error> {
    let mut line = vec![];
    loop {
        let left = most.saturating_sub(line.len() as u64);
        match from.by_ref().take(left).read_until(b'\n', &mut line) {
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
            Ok(_) => break,
        }
    }
    if !line.ends_with(b"\n") {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    serde_json::from_slice(&line).map_err(Into::into)
}

/// By itself serde takes a list, too, with the values in the order of the fields. Nobody agreed on that.
fn object<T: serde::de::DeserializeOwned>(line: &Value, name: &str) -> Option<T> {
    let v = line.get(name).filter(|v| v.is_object())?;
    serde_json::from_value(v.clone()).ok()
}

fn refusal(line: &Value) -> Option<Refusal> {
    let r: Refusal = object(line, "refused")?;
    let text = shown(&r.text);
    Some(Refusal { text, ..r })
}

/// What the other Mac wrote for a person, on one line and without anything that a terminal obeys. The outputs of a tool are not touched.
pub fn shown(text: &str) -> String {
    let one_line = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c });
    one_line.filter(|c| !hidden(*c)).collect()
}

/// The table in "The answer" of part 1.
fn refused(r: Refusal) -> Said {
    let code = match r.code.as_str() {
        "updating" | "moving" => super::TRY_AGAIN,
        "file" | "too_large" | "unknown_kind" | "malformed" => super::WRONG_USE,
        "unavailable" => super::NO_APP,
        "versions" => DOES_NOT_FIT,
        _ => NOT_ALLOWED,
    };
    Said {
        code,
        text: r.text,
        refused: Some(r.code),
    }
}

/// Two programs of this Mac: this one was started before an update, or after it.
fn misfit() -> Said {
    let text = "This program and the Millryte that runs are from versions that do not fit together. Nothing was done. Open a new session. If it happens again, open Millryte once more.";
    said(DOES_NOT_FIT, text)
}

/// Nobody knows whose records would be opened.
pub fn no_role(text: String) -> Said {
    said(DOES_NOT_FIT, text)
}

/// What cannot be run from here, by the list of the other Mac.
pub fn not_listed(text: String) -> Said {
    said(NOT_ALLOWED, text)
}

/// Words that nobody can read.
pub fn wrong_words(text: String) -> Said {
    said(super::WRONG_USE, text)
}

/// It ran, and what it said cannot be given on.
pub fn not_given(text: String) -> Said {
    said(RAN_BUT, text)
}
