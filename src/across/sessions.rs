//! The sessions of all Macs, part 9. On the Mac with the records at `sessions.sock`, for the tools, and on a joined one as the answer to
//! that Mac.
//!
//! It speaks as Allele does, so that a tool asks both in the same words. **It passes on four requests and no other**: nothing here starts,
//! interrupts or discards a session. It keeps no queue. What could not be given is still with the tool, which asks again.

use super::allele::{error, Allele};
use super::check::{Line, LINE};
use super::link::{Socket, Stream};
use super::pass::is_gone;
use crate::link::places::Places;
use serde_json::{json, Map, Value};
use std::io::{BufRead, BufReader, ErrorKind, Read, Result, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What another Mac is asked for. The first word of a line is one of these, or nothing is done.
const PASSED_ON: [&str; 4] = [
    "sessions_list",
    "sessions_status",
    "sessions_prompt",
    "prompts_verify",
];

/// For what a tool says, and for whoever reads an answer.
const SAYS: Duration = Duration::from_secs(30);
/// Until a tool that says nothing is let go of.
const QUIET: Duration = Duration::from_secs(120);
/// Connections of the tools at once. Each notice has one.
const AT_ONCE: usize = 256;

/// How long another Mac has for its answer.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// A list or a state. Review Desk waits 3 seconds, for all Macs together.
    pub look: Duration,
    pub notice: Duration,
}

pub const PACE: Pace = Pace {
    look: Duration::from_secs(2),
    notice: Duration::from_secs(60),
};

/// A Mac, as it is in `mac.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct Named {
    pub id: String,
    pub name: String,
}

/// Why nothing was sent to another Mac.
#[derive(Debug, Clone, PartialEq)]
pub enum NoWay {
    NotApproved,
    /// It is not connected, or cannot be asked. The user reads the text.
    Away(String),
}

/// The Macs that have joined this one. The link has them.
pub trait Others: Send + Sync {
    /// Every approved one, connected or not.
    fn all(&self) -> Vec<Named>;
    /// At once, or why not.
    fn open(&self, mac: &str) -> std::result::Result<Box<dyn Stream>, NoWay>;
    /// Whether it may sign off now. `None`: it is not approved any more.
    fn may_sign_off(&self, mac: &str) -> Option<bool>;
}

/// This Mac as `mac.json` has it now. An error says why it cannot speak for the others: it has not the records, for example.
pub type Me = Box<dyn Fn() -> std::result::Result<Named, String> + Send + Sync>;

pub struct Sessions {
    me: Me,
    here: Arc<Allele>,
    others: Arc<dyn Others>,
    pace: Pace,
}

fn text<'a>(ask: &'a Map<String, Value>, what: &str) -> &'a str {
    ask.get(what).and_then(Value::as_str).unwrap_or_default()
}

/// Asks the Allele of this Mac.
fn ask_here(allele: &Allele, ask: &Map<String, Value>, gone: &mut dyn FnMut() -> bool) -> Value {
    match text(ask, "op") {
        "sessions_list" => match allele.list() {
            Ok(all) => json!({ "result": "sessions", "sessions": all }),
            Err(no) => no,
        },
        "sessions_status" => allele.status(text(ask, "session_id")),
        "sessions_prompt" => allele.prompt(
            text(ask, "notice"),
            text(ask, "session_id"),
            text(ask, "prompt"),
            gone,
        ),
        "prompts_verify" => allele.verify(ask),
        op => nothing_else(op),
    }
}

fn nothing_else(op: &str) -> Value {
    let op: String = op.chars().take(40).collect();
    error(
        "capability_not_granted",
        format!("Millryte does not pass on {op:?}"),
    )
}

/// On a joined Mac: answers one stream of the Mac with the records. On a thread of its own, because Allele takes its time.
pub fn answer(allele: &Allele, mut stream: Box<dyn Stream>) {
    let mut line = vec![];
    if stream.limit(Some(SAYS)).is_err() {
        return;
    }
    let mut from = BufReader::new(stream);
    let read = from
        .by_ref()
        .take(LINE as u64 + 1)
        .read_until(b'\n', &mut line);
    if read.is_err() || line.pop_if(|b| *b == b'\n').is_none() {
        // Cut off on its way, or too long. Nothing was done.
        return;
    }
    let mut stream = from.into_inner();
    let said = match serde_json::from_slice::<Line<Map<String, Value>>>(&line) {
        Ok(Line(kind, ask)) if kind == "sessions" => ask_here(allele, &ask, &mut || stream.gone()),
        _ => error(
            "cannot_reach",
            "Millryte there does not understand this. Update it on that Mac",
        ),
    };
    // Whoever does not get it asks again with the same id.
    let _ = writeln!(stream, "{said}").and_then(|()| stream.finish());
}

/// What became of a question to another Mac that has no answer.
enum Lost {
    /// Nothing was sent.
    NoWay(NoWay),
    /// Its Millryte has refused it, and nothing was done.
    Refused(String),
    /// Something may have arrived.
    Broke,
}

impl Sessions {
    pub fn new(me: Me, here: Arc<Allele>, others: Arc<dyn Others>, pace: Pace) -> Sessions {
        Sessions {
            me,
            here,
            others,
            pace,
        }
    }

    /// Answers one line of a tool. `gone`: whether the tool has left.
    pub fn answer(&self, line: &[u8], gone: &mut dyn FnMut() -> bool) -> Value {
        let Ok(Value::Object(ask)) = serde_json::from_slice(line) else {
            return error("bad_request", "the request cannot be read");
        };
        let op = text(&ask, "op");
        if op == "hello" {
            return hello(&ask);
        }
        if !PASSED_ON.contains(&op) {
            return nothing_else(op);
        }
        // Each time: this Mac can have given the records to another one since.
        let me = match (self.me)() {
            Ok(me) => me,
            Err(why) => return error("cannot_reach", why),
        };
        if op == "sessions_list" {
            return self.list(&me);
        }
        let mac = text(&ask, "mac");
        if mac.is_empty() {
            return error("bad_request", format!("{op} has to name a Mac"));
        }
        if mac == me.id {
            return ask_here(&self.here, &ask, gone);
        }
        let notice = op == "sessions_prompt";
        let within = if notice {
            self.pace.notice
        } else {
            self.pace.look
        };
        let said = match self.ask(mac, &ask, Instant::now() + within) {
            Ok(v) => v,
            Err(Lost::NoWay(NoWay::NotApproved)) => return not_approved(),
            Err(Lost::NoWay(NoWay::Away(why)) | Lost::Refused(why)) => {
                return error("cannot_reach", why)
            }
            Err(Lost::Broke) if notice => {
                return error(
                    "not_known",
                    "The connection to that Mac broke after the notice was sent. Ask again with the same id",
                )
            }
            Err(Lost::Broke) => return error("cannot_reach", "That Mac gave no answer in time"),
        };
        if op == "prompts_verify" && said["result"] != "error" {
            // Now, and not before the answer: the user can have taken it away meanwhile.
            return match self.others.may_sign_off(mac) {
                Some(true) => said,
                Some(false) => error(
                    "permission_denied",
                    "This Mac may not sign off, so what is typed there is no go-ahead",
                ),
                None => not_approved(),
            };
        }
        said
    }

    /// Asks all Macs at once, so that a slow one costs no other its time.
    fn list(&self, me: &Named) -> Value {
        let until = Instant::now() + self.pace.look;
        let mut macs = self.others.all();
        macs.retain(|m| m.id != me.id);
        let ask = Map::from_iter([("op".to_owned(), json!("sessions_list"))]);
        let lists: Vec<Option<Vec<Value>>> = std::thread::scope(|s| {
            let far: Vec<_> = macs
                .iter()
                .map(|m| {
                    let ask = &ask;
                    let asks = move || match self.ask(&m.id, ask, until).ok()?["sessions"].take() {
                        Value::Array(all) => Some(all),
                        _ => None,
                    };
                    // Without a thread it was not reached.
                    std::thread::Builder::new().spawn_scoped(s, asks).ok()
                })
                .collect();
            let here = self.here.list().ok();
            let far = far.into_iter().map(|t| t?.join().ok()?);
            std::iter::once(here).chain(far).collect()
        });
        let (mut sessions, mut all) = (vec![], vec![]);
        for (m, list) in std::iter::once(me).chain(&macs).zip(lists) {
            all.push(json!({ "id": m.id, "name": m.name, "reached": list.is_some() }));
            for mut e in list.unwrap_or_default() {
                // Whatever the other Mac says about it: this is the Mac whose key was checked.
                if let Some(e) = e.as_object_mut() {
                    e.insert("mac".into(), json!(m.id));
                    e.insert("mac_name".into(), json!(m.name));
                    sessions.push(Value::Object(std::mem::take(e)));
                }
            }
        }
        json!({ "result": "sessions", "sessions": sessions, "macs": all })
    }

    fn ask(
        &self,
        mac: &str,
        ask: &Map<String, Value>,
        until: Instant,
    ) -> std::result::Result<Value, Lost> {
        let mut stream = self.others.open(mac).map_err(Lost::NoWay)?;
        let line = format!("{}\n", json!({ "sessions": ask }));
        let said = exchange(&mut *stream, line.as_bytes(), until).ok_or(Lost::Broke)?;
        // Looked up and not indexed: that would put the word into every answer, and this one goes on to the tool as it is.
        match said.get("refused") {
            None => Ok(said),
            Some(why) => Err(Lost::Refused(
                why["text"].as_str().unwrap_or("That Mac refused it").into(),
            )),
        }
    }
}

/// `None`: the time is over. The limit itself may fail once the other side has ended. What that has said is still there, and nothing waits then.
fn left(s: &mut dyn Stream, until: Instant) -> Option<()> {
    let left = until.saturating_duration_since(Instant::now());
    (!left.is_zero()).then_some(())?;
    let _ = s.limit(Some(left));
    Some(())
}

/// Its whole answer, or nothing.
fn exchange(s: &mut dyn Stream, line: &[u8], until: Instant) -> Option<Value> {
    left(s, until)?;
    // It fails if the other side has refused it before all of it was there. What that side has said can still be read.
    let _ = s.write_all(line).and_then(|()| s.finish());
    let (mut all, mut some) = (vec![], vec![0; 16 << 10]);
    loop {
        left(s, until)?;
        match s.read(&mut some) {
            Ok(0) => break,
            Ok(n) => all.extend_from_slice(&some[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
        if all.len() > LINE + 1 {
            return None;
        }
    }
    match serde_json::from_slice(&all) {
        Ok(v @ Value::Object(_)) => Some(v),
        _ => None,
    }
}

fn not_approved() -> Value {
    error("not_approved", "That Mac is not joined any more")
}

fn hello(ask: &Map<String, Value>) -> Value {
    let contract = text(ask, "contract");
    if contract != "allele.ext/1" {
        return error(
            "unsupported_contract",
            "Millryte speaks allele.ext/1 at this socket",
        );
    }
    json!({ "result": "hello", "contract_versions": [contract], "granted": ["observe", "prompt"],
        // Each Mac makes sure of it before it gives a notice to its Allele.
        "prompt_guards": ["unsent_text"] })
}

pub(super) fn file(home: &Path) -> PathBuf {
    home.join("sessions.sock")
}

/// Answers at `sessions.sock` for as long as it is there. **Only while this Mac has the records**: a tool uses the socket whenever it exists.
pub struct Serving {
    at: PathBuf,
    over: Arc<AtomicBool>,
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.over.store(true, SeqCst);
        // Wakes the thread that waits for the next one.
        let _ = UnixStream::connect(&self.at);
        let _ = std::fs::remove_file(&self.at);
    }
}

/// The caller must be the only app in this folder, and have no other one of these.
pub fn serve(home: &Path, sessions: Arc<Sessions>) -> Result<Serving> {
    let at = file(home);
    match std::fs::remove_file(&at) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let l = UnixListener::bind(&at)?;
    let serving = Serving {
        at: at.clone(),
        over: Arc::default(),
    };
    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o600))?;
    let (over, places) = (serving.over.clone(), Places::new(AT_ONCE, AT_ONCE));
    let new = std::thread::Builder::new;
    new().spawn(move || {
        for c in l.incoming() {
            if over.load(SeqCst) {
                return;
            }
            let Ok(c) = c else {
                // Out of files, for example. Do not spin.
                std::thread::sleep(Duration::from_millis(200));
                continue;
            };
            // Without a place or a thread the connection is closed, and the tool tries again.
            let Some(place) = places.place(()) else {
                continue;
            };
            let sessions = sessions.clone();
            let _ = new().spawn(move || {
                let _place = place;
                one(&c, &sessions)
            });
        }
    })?;
    Ok(serving)
}

fn one(c: &UnixStream, sessions: &Sessions) -> Option<()> {
    c.set_read_timeout(Some(QUIET)).ok()?;
    c.set_write_timeout(Some(SAYS)).ok()?;
    let mut from = BufReader::new(Socket(c));
    loop {
        let mut line = vec![];
        from.by_ref()
            .take(LINE as u64 + 1)
            .read_until(b'\n', &mut line)
            .ok()?;
        line.pop_if(|b| *b == b'\n')?;
        let said = sessions.answer(&line, &mut || is_gone(c, 0));
        let mut to = c;
        to.write_all(format!("{said}\n").as_bytes()).ok()?;
    }
}

#[cfg(test)]
#[path = "sessions_tests.rs"]
mod tests;
