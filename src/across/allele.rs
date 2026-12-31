//! Asks the Allele of this Mac about its sessions, and gives it notices for them, part 9. It speaks `allele.ext/1` at Allele's own socket.
//!
//! **A notice is typed at most once.** [`Notices`] has its id before Allele gets the text. After that, only an answer in [`NOT_TYPED`] says
//! that nothing was typed. With any other one, and with none, it may have been, and it is never sent again.
//!
//! **A session whose workspace is closed has not ended**, although Allele does not list it then, and does not know its id. So this Mac
//! remembers what was listed, and gives such a session as suspended.
//!
//! **Allele also names the sessions of the Macs that are paired with it**, since 0.31.0. Those are not of this Mac: their own Millryte gives
//! them. Given twice, a session would get every notice twice.

use super::check::LINE;
use super::notices::{Before, Notices};
use super::socket::Socket;
use crate::config::Config;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Allele gives these before it types anything. Read in its code, version 0.29.0: the check of the request, the one of what the connection
/// may do, the look for the session, and the look at its state. **Not `internal`**: Allele also says that when the session went away after
/// the text was in it.
pub const NOT_TYPED: [&str; 6] = [
    "bad_request",
    "capability_not_granted",
    "session_not_found",
    "session_busy",
    "session_awaiting_person",
    "session_not_live",
];

/// Allele gives these for a session that it only knows from a paired Mac. Read in its code, version 0.31.0.
const NOT_OPEN_HERE: [&str; 2] = ["machine_unreachable", "session_not_listed"];

/// Of an entry in the list, what stays the same. The rest says how the session is just now.
const ABOUT: [&str; 9] = [
    "session_id",
    "name",
    "project",
    "group",
    "dispatched",
    "depth",
    "parent",
    "dispatched_by",
    "started_at",
];

/// How many of the missing sessions one list asks about. For each answer Allele builds a list of all its sessions, also the archived ones,
/// where it draws its windows.
const AT_ONCE: usize = 5;

/// How long an id may be.
const ID: usize = 200;

/// How long Allele has.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// For a list or a state. Review Desk waits 3 seconds for it, and the way over the link comes on top.
    pub look: Duration,
    /// To say hello and whether it knows the session, before a notice.
    pub hello: Duration,
    /// To say what became of a notice. It looks for 30 seconds itself. **Together with `hello` it is less than the 60 seconds that the other
    /// Mac waits**, so that this one says what is so and not the link.
    pub notice: Duration,
}

pub const PACE: Pace = Pace {
    look: Duration::from_millis(1500),
    hello: Duration::from_secs(5),
    notice: Duration::from_secs(45),
};

/// What a test copy asks in the place of Allele. It lies in the copy's own folder.
pub const STAND_IN: &str = "test-allele.sock";

/// The socket this app asks. **Only the user's own app gets the one of the user's Allele.** A test copy may have a copy of real records, and
/// a notice from it would be typed into the user's sessions. What the app was built with decides that, and nothing that can be set.
pub fn socket(config: &Config) -> PathBuf {
    match config.real {
        true => crate::env::home().join(".allele/control.sock"),
        false => config.home.join(STAND_IN),
    }
}

/// Whether a socket of this user is there, and not a link: that could lead from a test copy to the user's Allele.
fn is_own(at: &Path) -> bool {
    std::fs::symlink_metadata(at)
        .is_ok_and(|m| m.file_type().is_socket() && m.uid() == unsafe { libc::geteuid() })
}

pub struct Allele {
    /// Allele's socket. `None` where this app may not ask one.
    at: Option<PathBuf>,
    pub(super) known: Notices,
    pace: Pace,
    /// The notices that are with Allele now.
    now: Mutex<BTreeMap<String, Arc<One>>>,
}

/// A notice that is with Allele, for whoever asks about the same one meanwhile.
#[derive(Default)]
struct One {
    answer: Mutex<Option<Value>>,
    bell: Condvar,
}

/// Lets those go on that wait for this notice, however it ends.
struct Mine<'a>(&'a Allele, String, Arc<One>);

impl Drop for Mine<'_> {
    fn drop(&mut self) {
        // First, so that whoever comes from now on looks into the store.
        self.0.now.lock().unwrap().remove(&self.1);
        let mut answer = self.2.answer.lock().unwrap();
        answer.get_or_insert_with(not_known);
        self.2.bell.notify_all();
    }
}

/// An error in Allele's form.
pub fn error(code: &str, message: impl std::fmt::Display) -> Value {
    json!({ "result": "error", "code": code, "message": message.to_string() })
}

/// The user reads this in the log of the Floor.
fn cannot_reach(why: impl std::fmt::Display) -> Value {
    error("cannot_reach", why)
}

fn not_known() -> Value {
    error(
        "not_known",
        "It is not known yet what became of this notice. Ask again with the same id",
    )
}

/// Allele's own code for it, which the tools know.
fn not_here() -> Value {
    error("session_not_found", "This session is not on this Mac")
}

fn code(v: &Value) -> &str {
    v["code"].as_str().unwrap_or_default()
}

fn has_ended(session: &Value) -> bool {
    matches!(session["state"].as_str(), Some("archived" | "done"))
}

/// Whether an entry is of a session on another Mac, one that is paired with this Allele. It names the Mac then, and never with its own.
fn is_elsewhere(session: &Value) -> bool {
    !session["machine"].is_null()
}

fn suspended(id: &str, about: Value) -> Value {
    let mut e = match about {
        Value::Object(e) => e,
        _ => Map::new(),
    };
    e.insert("session_id".into(), id.into());
    // The Floor passes over a session without one, and then takes it for ended.
    e.entry("project").or_insert_with(|| "".into());
    e.insert("state".into(), "suspended".into());
    e.insert("input".into(), "no_process".into());
    e.insert("state_age_secs".into(), 0.into());
    e.insert("turn".into(), 0.into());
    e.insert("reply_to".into(), Value::Null);
    Value::Object(e)
}

impl Allele {
    pub fn new(at: Option<PathBuf>, known: Notices, pace: Pace) -> Allele {
        Allele {
            at,
            known,
            pace,
            now: Mutex::default(),
        }
    }

    /// The sessions of this Mac: those that Allele lists, and those that it has listed and that have not ended. An error means that Allele
    /// gave no list, and says nothing about any session.
    pub fn list(&self) -> Result<Vec<Value>, Value> {
        let until = Instant::now() + self.pace.look;
        let mut line = self.open(&["observe"], until)?;
        let said = line.ask(&json!({ "op": "sessions_list" }), until);
        let mut said = said.map_err(|e| cannot_reach(format!("Allele there gave no list: {e}")))?;
        let Value::Array(all) = said["sessions"].take() else {
            return Err(cannot_reach("Allele there gave no list of its sessions"));
        };
        let (mut list, mut there, mut ended) = (vec![], vec![], vec![]);
        for x in all {
            let Value::Object(mut e) = x else { continue };
            // Without an id it can be neither named nor asked about. If it was listed before, it comes below.
            let id = e.get("session_id").and_then(Value::as_str);
            let Some(id) = id.filter(|id| !id.is_empty()).map(str::to_owned) else {
                continue;
            };
            if !e.get("project").is_some_and(Value::is_string) {
                // Left out, it would count as ended. So it stays, and gets nothing until its entry is whole again.
                let old = self.known.session(&id).map(|a| a["project"].clone());
                let old = old.filter(Value::is_string);
                e.insert("project".into(), old.unwrap_or_else(|| "".into()));
                e.insert("input".into(), "unknown".into());
            }
            let e = Value::Object(e);
            // Also when it was here before and has moved.
            if is_elsewhere(&e) {
                ended.push(id);
                continue;
            }
            if has_ended(&e) {
                ended.push(id);
            } else {
                there.push((id, about(&e)));
            }
            list.push(e);
        }
        let ids: BTreeSet<String> = there
            .iter()
            .map(|(id, _)| id)
            .chain(&ended)
            .cloned()
            .collect();
        self.known.listed(there, &ended);
        let mut gone = vec![];
        let mut asks = AT_ONCE;
        for (id, about) in self.known.missing(&ids) {
            if asks > 0 {
                asks -= 1;
                self.known.asked(&id);
                let ask = json!({ "op": "sessions_status", "session_id": id });
                match line.ask(&ask, until) {
                    Ok(mut v) if v["session"]["session_id"] == *id => {
                        let e = v["session"].take();
                        if has_ended(&e) || is_elsewhere(&e) {
                            gone.push(id);
                            continue;
                        }
                        // It has just come back.
                        if e["project"].is_string() {
                            list.push(e);
                            continue;
                        }
                    }
                    Ok(_) => {}
                    // The list was given all the same. The others get their turn with the next one.
                    Err(_) => asks = 0,
                }
            }
            list.push(suspended(&id, about));
        }
        if !gone.is_empty() {
            self.known.listed(vec![], &gone);
        }
        Ok(list)
    }

    pub fn status(&self, id: &str) -> Value {
        let until = Instant::now() + self.pace.look;
        let said = match self.open(&["observe"], until) {
            Ok(mut line) => self.state(&mut line, id, until),
            Err(no) => return no,
        };
        let said = match said {
            Ok(v) => v,
            Err(no) => return no,
        };
        match self.known.session(id) {
            Some(about) if code(&said) == "session_not_found" => {
                json!({ "result": "status", "session": suspended(id, about) })
            }
            _ => said,
        }
    }

    /// What Allele itself says of a session. It is remembered as in a list, because a tool can ask for states and never for a list.
    fn state(&self, line: &mut Line, id: &str, until: Instant) -> Result<Value, Value> {
        let ask = json!({ "op": "sessions_status", "session_id": id });
        let said = line
            .ask(&ask, until)
            .map_err(|e| cannot_reach(format!("Allele there gave no answer: {e}")))?;
        let e = &said["session"];
        // Of one that a paired Mac has listed and does not list now, it may still be remembered here: it can have moved to this Mac.
        if NOT_OPEN_HERE.contains(&code(&said)) {
            return Ok(not_here());
        }
        if is_elsewhere(e) {
            self.known.listed(vec![], &[id.to_owned()]);
            return Ok(not_here());
        }
        if has_ended(e) {
            self.known.listed(vec![], &[id.to_owned()]);
        } else if e["session_id"] == id {
            let mut about = about(e);
            if !about["project"].is_string() {
                let old = self.known.session(id).map(|a| a["project"].clone());
                about["project"] = old.filter(Value::is_string).unwrap_or_else(|| "".into());
            }
            self.known.listed(vec![(id.to_owned(), about)], &[]);
        }
        Ok(said)
    }

    /// Whether the user typed a text. `ask` is the request as it came.
    pub fn verify(&self, ask: &Map<String, Value>) -> Value {
        let until = Instant::now() + self.pace.look;
        let mut ask = ask.clone();
        ask.insert("op".into(), "prompts_verify".into());
        // Which Mac is Millryte's own word, and Allele does not know it.
        ask.remove("mac");
        let said = self
            .open(&["observe"], until)
            .map(|mut line| line.ask(&Value::Object(ask), until));
        match said {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => cannot_reach(format!("Allele there gave no answer: {e}")),
            Err(no) => no,
        }
    }

    /// Gives Allele a notice, unless it was given before under this id. **The id alone counts**, whatever the session is called now.
    /// `gone`: whether nobody waits for the answer any more.
    pub fn prompt(
        &self,
        notice: &str,
        session: &str,
        text: &str,
        gone: &mut dyn FnMut() -> bool,
    ) -> Value {
        if notice.is_empty() || notice.len() > ID || !notice.bytes().all(|b| b.is_ascii_graphic()) {
            return error(
                "bad_request",
                format!("a notice needs an id of up to {ID} plain characters"),
            );
        }
        let until = Instant::now() + self.pace.hello + self.pace.notice;
        let mine = {
            let mut now = self.now.lock().unwrap();
            if let Some(one) = now.get(notice).cloned() {
                drop(now);
                return one.wait(until);
            }
            let one = Arc::new(One::default());
            now.insert(notice.into(), one.clone());
            Mine(self, notice.into(), one)
        };
        let answer = self.once(notice, session, text, gone);
        *mine.2.answer.lock().unwrap() = Some(answer.clone());
        answer
    }

    fn once(
        &self,
        notice: &str,
        session: &str,
        text: &str,
        gone: &mut dyn FnMut() -> bool,
    ) -> Value {
        // Before anything else, also before the state of the session. After "busy" the Floor forgets the id and sends a new one, and that
        // would type a notice twice that was typed long ago.
        match self.known.before(notice) {
            Ok(Before::New) => {}
            Ok(Before::Answered(a)) => return a,
            Ok(Before::Unanswered) => {
                return unconfirmed("Millryte ended there while Allele was asked")
            }
            Err(e) => return no_store(&e),
        }
        let until = Instant::now() + self.pace.hello;
        let mut line = match self.open(&["observe", "prompt"], until) {
            Ok(line) => line,
            Err(no) => return no,
        };
        // Allele with no workspace open answers a notice with `internal`, and that would count as one that may have been typed. Asked for the
        // state, it says that it does not know the session.
        match self.state(&mut line, session, until) {
            Ok(v) if v["session"]["session_id"] == session => {}
            Ok(v) if code(&v) == "session_not_found" => return self.not_typed(session, v),
            Ok(_) => return cannot_reach("Allele there did not say how the session is"),
            Err(no) => return no,
        }
        // Whoever asked may have given up meanwhile, and asks again with the same id.
        if gone() {
            return not_known();
        }
        if let Err(e) = self.known.note(notice) {
            return no_store(&e);
        }
        let until = Instant::now() + self.pace.notice;
        let ask = json!({ "op": "sessions_prompt", "session_id": session, "prompt": text });
        let said = match line.say(&ask, until) {
            Ok(()) => line.hear(until),
            Err((e, false)) => {
                self.known.became(notice, None);
                return cannot_reach(format!("Allele there has just ended: {e}"));
            }
            Err((e, true)) => Err(e),
        };
        let answer = match said {
            Ok(v) if v["result"] == "error" && NOT_TYPED.contains(&code(&v)) => {
                self.known.became(notice, None);
                return self.not_typed(session, v);
            }
            Ok(v) if v["result"] == "prompted" || code(&v) == "prompt_delivery_unconfirmed" => v,
            Ok(v) => unconfirmed(
                v["message"]
                    .as_str()
                    .unwrap_or("Allele gave another answer"),
            ),
            Err(e) => unconfirmed(&e),
        };
        self.known.became(notice, Some(&answer));
        answer
    }

    /// Allele does not know a session whose workspace is closed. To the tools that would be one that has ended.
    fn not_typed(&self, session: &str, said: Value) -> Value {
        if code(&said) == "session_not_found" && self.known.session(session).is_some() {
            return error(
                "session_not_live",
                "The workspace of this session is not open in Allele",
            );
        }
        said
    }

    fn open(&self, may: &[&str], until: Instant) -> Result<Line, Value> {
        let Some(at) = &self.at else {
            return Err(cannot_reach("This Millryte does not ask Allele"));
        };
        let s = Some(at)
            .filter(|at| is_own(at))
            .and_then(|at| UnixStream::connect(at).ok())
            .ok_or_else(|| cannot_reach("Allele does not run there, or is just starting"))?;
        let mut line = Line {
            s: Socket(s),
            rest: vec![],
        };
        let hello = json!({
            "op": "hello", "contract": "allele.ext/1", "capabilities": may,
            "client": { "id": "millryte", "version": crate::version() },
        });
        let said = line
            .ask(&hello, until)
            .map_err(|e| cannot_reach(format!("Allele there gave no answer: {e}")))?;
        let has = |list: &str, what: &str| {
            let list = said[list].as_array();
            list.is_some_and(|l| l.iter().any(|x| x == what))
        };
        if code(&said) == "internal" {
            return Err(cannot_reach("Allele there is not ready yet"));
        }
        if code(&said) == "unsupported_contract" {
            return Err(cannot_reach(
                "Allele there is too new for this Millryte. Update Millryte on that Mac",
            ));
        }
        if said["result"] != "hello" || !may.iter().all(|m| has("granted", m)) {
            return Err(cannot_reach(
                "Allele there is too old for Millryte. Update it on that Mac",
            ));
        }
        if may.contains(&"prompt") && !has("prompt_guards", "unsent_text") {
            return Err(cannot_reach(
                "Allele there is too old: it would send a notice together with what is typed and not sent. Update it on that Mac",
            ));
        }
        Ok(line)
    }
}

fn about(e: &Value) -> Value {
    let has = |k: &&str| e.get(k).map(|v| (k.to_string(), v.clone()));
    Value::Object(ABOUT.iter().filter_map(has).collect())
}

fn unconfirmed(why: &str) -> Value {
    error(
        "prompt_delivery_unconfirmed",
        format!("It may have been typed, so it is not sent again: {why}"),
    )
}

fn no_store(e: &str) -> Value {
    cannot_reach(format!(
        "Millryte there cannot use its notices.db, so nothing was typed now: {e}"
    ))
}

impl One {
    fn wait(&self, until: Instant) -> Value {
        let left = until.saturating_duration_since(Instant::now());
        let answer = self.answer.lock().unwrap();
        let (answer, _) = self
            .bell
            .wait_timeout_while(answer, left, |a| a.is_none())
            .unwrap();
        answer.clone().unwrap_or_else(not_known)
    }
}

/// A connection to Allele.
struct Line {
    s: Socket<UnixStream>,
    /// What has come after the last whole line.
    rest: Vec<u8>,
}

fn left(until: Instant) -> Result<Duration, String> {
    let left = until.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err("it took too long".into());
    }
    Ok(left)
}

impl Line {
    fn ask(&mut self, what: &Value, until: Instant) -> Result<Value, String> {
        self.say(what, until).map_err(|(e, _)| e)?;
        self.hear(until)
    }

    /// With an error it says whether something of it may have arrived.
    fn say(&mut self, what: &Value, until: Instant) -> Result<(), (String, bool)> {
        let line = format!("{what}\n");
        let mut rest = line.as_bytes();
        while !rest.is_empty() {
            let some = rest.len() < line.len();
            let left = left(until).map_err(|e| (e, some))?;
            // macOS refuses to set it once the other side has closed. Then nothing below waits.
            let _ = self.s.0.set_write_timeout(Some(left));
            match self.s.write(rest) {
                Ok(0) => return Err(("the connection has ended".into(), some)),
                Ok(n) => rest = &rest[n..],
                Err(e) if again(&e) => {}
                Err(e) => return Err((e.to_string(), some)),
            }
        }
        Ok(())
    }

    fn hear(&mut self, until: Instant) -> Result<Value, String> {
        let mut some = [0; 16 << 10];
        loop {
            if let Some(end) = self.rest.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.rest.drain(..=end).collect();
                return match serde_json::from_slice(&line) {
                    Ok(v @ Value::Object(_)) => Ok(v),
                    _ => Err("its answer cannot be read".into()),
                };
            }
            if self.rest.len() > LINE {
                return Err("its answer is too long".into());
            }
            let _ = self.s.0.set_read_timeout(Some(left(until)?));
            match self.s.read(&mut some) {
                // Also in the middle of a line: half an answer is none.
                Ok(0) => return Err("the connection has ended".into()),
                Ok(n) => self.rest.extend_from_slice(&some[..n]),
                Err(e) if again(&e) => {}
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

/// The time is looked at before each try.
fn again(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut
    )
}

#[cfg(test)]
#[path = "allele_tests.rs"]
pub(super) mod tests;
