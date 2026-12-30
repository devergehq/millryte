//! `millryte mcp`, `floor mcp` and `rulebook mcp`: one process for as long as an agent's session lives, and a fresh server from the app
//! for each request. So the next call after an update gets the new version, and between calls nothing holds the lock or
//! has a store open. See "The MCP process" in docs/tool-agreement.md.
//!
//! **A call is passed on once and never sent again**, whatever happens to its server. Until then it can be cancelled, and
//! every answer that says no also says that nothing was done.
//!
//! **Each tool has a thread and a queue of its own**, so a call to one never waits for another, and a cancel or an update of
//! one says nothing about another.
//!
//! **`millryte mcp` serves all four tools as one.** It asks them side by side for their part of an answer to `initialize`, and
//! one that cannot give any is left out or stands on what its last version said. It passes on only what is on the list of
//! allowed tools of the app in place, whatever a tool offers.
//!
//! **The thread that has a server never waits for a pipe to take something.** A session that was stopped does not read,
//! and neither does a server that hangs. Each has a thread that writes to it, so the limits hold in any case.
//!
//! **On a Mac that has joined another one** a request is answered from there, and no server is started here. All of that is in
//! `ask_there`. The queues, the limits, and what is kept for a time without an answer are the same.

use super::far::{self, Call, End, Far, Tries};
use super::files::Files;
use super::journal::{self, Commands};
use super::list::{Lists, READS};
use super::lock::{self, Lock};
use super::mac::{self, Other, Role};
use super::theirs;
use super::{
    app, cannot_be_started, lock_cannot_be_opened, never_opened, patience, waited, CALLER, OURS,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const LIST_CHANGED: &str = "notifications/tools/list_changed";

/// In the order of their introductions: a client may show an agent only the beginning.
const ALL: [&str; 4] = ["floor", "rulebook", "drafting-desk", "review-desk"];

/// How the names of a tool's own MCP tools begin.
fn prefix(tool: &str) -> &'static str {
    match tool {
        "floor" => "floor_",
        "rulebook" => "rulebook_",
        "drafting-desk" => "drafting_",
        _ => "review_",
    }
}

/// The names that this app lets agents use. Read from the app and not only built in, because this process can be much older.
fn allowed(app: &Path, tool: &str) -> Vec<String> {
    let of = |text: &str| -> Vec<String> {
        let lines = text.lines().filter_map(|l| l.split_whitespace().next());
        let ours = lines.filter(|n| n.starts_with(prefix(tool)));
        ours.map(str::to_owned).collect()
    };
    match std::fs::read_to_string(app.join("Contents/Resources/agent-tools.txt")) {
        Ok(text) => of(&text),
        // An app from before the list. Its desks have no MCP server.
        Err(e) if e.kind() == ErrorKind::NotFound && !tool.ends_with("-desk") => {
            of(include_str!("../../../resources/agent-tools.txt"))
        }
        Err(_) => vec![],
    }
}

struct Request {
    id: Value,
    method: String,
    /// As the session wrote it, and passed on like that.
    line: Vec<u8>,
    came: Instant,
}

impl Request {
    /// What a session asks first. A client gives up on a start much sooner than on a call.
    fn opens(&self) -> bool {
        self.method == "initialize" || self.method == "tools/list"
    }

    /// The last moment to pass it on. 45 s, because Codex gives up on a call after 60, and what is done later than that
    /// is done twice. 5 s for a start, for which Codex has 10.
    fn until(&self) -> Instant {
        self.came + if self.opens() { limit() / 9 } else { limit() }
    }
}

fn limit() -> Duration {
    patience(45)
}

/// What the session asked of one tool.
#[derive(Default)]
struct Queue {
    waiting: VecDeque<Request>,
    /// The request being worked on.
    now: Option<Value>,
    cancelled: Option<Instant>,
    /// The list that the session has, and the number of swaps it belongs to. Without a number, no server gave it.
    list: Option<(Value, Option<u64>)>,
}

impl Queue {
    fn cancel(&mut self, id: &Value) {
        self.waiting.retain(|r| r.id != *id);
        if self.now.as_ref() == Some(id) {
            self.cancelled.get_or_insert_with(Instant::now);
        }
    }

    /// The next request, which is then the one being worked on.
    fn take(&mut self) -> Option<Request> {
        let r = self.waiting.pop_front()?;
        (self.now, self.cancelled) = (Some(r.id.clone()), None);
        Some(r)
    }
}

/// A request that every tool has a part in.
struct Shared {
    request: Request,
    /// Each tool's own answer to `initialize`, or null.
    parts: BTreeMap<&'static str, Value>,
}

#[derive(Default)]
struct Session {
    shared: Vec<Shared>,
    /// One for each tool, by its name.
    queues: BTreeMap<&'static str, Queue>,
    /// The session's own `initialize`, which every server gets first.
    hello: Option<Vec<u8>>,
    /// It has sent `notifications/initialized`, and may be told things.
    ready: bool,
    closed: Option<Instant>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static NEWS: Condvar = Condvar::new();
/// Held while a server is started. On macOS, Rust makes a pipe first and only then says that no other program inherits it. A
/// server started in between by another thread would keep this one's pipes open, and `spawn` would wait until that server ends.
///
/// Under it, the lock's file is also open to the next program for a moment. So nothing may be started here without it.
static STARTS: Mutex<()> = Mutex::new(());

fn with<T>(f: impl FnOnce(&mut Session) -> T) -> T {
    let mut s: MutexGuard<Option<Session>> = SESSION.lock().unwrap();
    f(s.get_or_insert_default())
}

enum Out {
    Line(Vec<u8>),
    /// Answer once everything before it is written.
    Done(Sender<()>),
}

static OUT: OnceLock<Sender<Out>> = OnceLock::new();

/// One line to the session. Does not wait for the session to read it.
fn say(line: &[u8]) {
    let line = [line, b"\n"].concat();
    if let Some(out) = OUT.get() {
        let _ = out.send(Out::Line(line));
    }
}

fn write_out(lines: Receiver<Out>) {
    let mut out = std::io::stdout().lock();
    for l in lines {
        let sent = match l {
            Out::Line(l) => out.write_all(&l).and_then(|()| out.flush()),
            Out::Done(heard) => {
                let _ = heard.send(());
                Ok(())
            }
        };
        if sent.is_err() {
            // Nobody is there to read an answer, so nothing more is done for them.
            with(|s| {
                s.queues.values_mut().for_each(|q| q.waiting.clear());
                s.closed.get_or_insert_with(Instant::now);
            });
            NEWS.notify_all();
            return;
        }
    }
}

/// The session has ended. It may still read what it asked for.
fn leave() -> ! {
    let (tx, written) = channel();
    if OUT.get().is_some_and(|o| o.send(Out::Done(tx)).is_ok()) {
        let _ = written.recv_timeout(limit());
    }
    std::process::exit(0)
}

fn tell(v: Value) {
    say(v.to_string().as_bytes())
}

fn refuse(id: &Value, code: i32, why: &str) {
    tell(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": why } }))
}

/// Reads what the session sends, also while a request runs.
fn listen(tools: &'static [&'static str]) {
    let mut input = std::io::stdin().lock();
    loop {
        let mut line = vec![];
        if !matches!(input.read_until(b'\n', &mut line), Ok(1..)) {
            break;
        }
        let line = line.trim_ascii().to_vec();
        if !line.is_empty() {
            heard(tools, line);
        }
    }
    with(|s| {
        s.closed.get_or_insert_with(Instant::now);
    });
    NEWS.notify_all();
}

fn heard(tools: &'static [&'static str], line: Vec<u8>) {
    let m = match serde_json::from_slice::<Value>(&line) {
        Ok(m) if m.is_object() => m,
        Ok(_) => return refuse(&Value::Null, -32600, "one message a line. Nothing was done"),
        Err(_) => return refuse(&Value::Null, -32700, "not JSON"),
    };
    // Without a method it is an answer, and nothing was asked.
    let Some(method) = m["method"].as_str() else {
        return;
    };
    if m["id"].is_null() {
        match method {
            "notifications/initialized" => with(|s| s.ready = true),
            "notifications/cancelled" => with(|s| {
                let id = &m["params"]["requestId"];
                s.queues.values_mut().for_each(|q| q.cancel(id));
                s.shared.retain(|a| a.request.id != *id);
            }),
            _ => {}
        }
        return;
    }
    match method {
        "ping" => tell(json!({ "jsonrpc": "2.0", "id": m["id"], "result": {} })),
        // Answered by a tool, it would leave no `initialize` to give to the next server.
        "server/discover" => refuse(&m["id"], -32601, "no method server/discover"),
        _ => {
            let r = Request {
                id: m["id"].clone(),
                method: method.into(),
                line,
                came: Instant::now(),
            };
            with(|s| {
                if method == "initialize" {
                    s.hello = Some(r.line.clone());
                }
            });
            match tools {
                [tool] => queue_up(tool, r),
                _ if r.opens() => share(tools, r),
                _ if method == "tools/call" => {
                    let name = m["params"]["name"].as_str().unwrap_or_default();
                    match tools.iter().find(|t| name.starts_with(prefix(t))) {
                        Some(tool) => queue_up(tool, r),
                        None => no_result(&r.id, &not_allowed(name)),
                    }
                }
                _ => refuse(&r.id, -32601, &format!("no method {method}")),
            }
        }
    }
}

fn queue_up(tool: &'static str, r: Request) {
    with(|s| s.queues.entry(tool).or_default().waiting.push_back(r));
    NEWS.notify_all();
}

/// What a call says that was not done.
fn no_result(id: &Value, why: &str) {
    let result = json!({ "content": [{ "type": "text", "text": why }], "isError": true });
    tell(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
}

fn not_allowed(name: &str) -> String {
    format!("Millryte has no tool {name} for agents. Nothing was done.")
}

/// Asks every tool for its part, unless all lists are known already. They are kept up to date between requests.
fn share(tools: &'static [&'static str], r: Request) {
    let known = with(|s| {
        let has = |t: &&str| s.queues.get(*t).is_some_and(|q| q.list.is_some());
        if r.method == "tools/list" && tools.iter().all(has) {
            return Some(r);
        }
        for t in tools {
            let part = Request {
                id: r.id.clone(),
                method: r.method.clone(),
                line: vec![],
                came: r.came,
            };
            s.queues.entry(t).or_default().waiting.push_back(part);
        }
        // In the same step, or a tool could give its part before there is anything to give it to.
        s.shared.push(Shared {
            request: r,
            parts: BTreeMap::new(),
        });
        None
    });
    match known {
        Some(r) => tell_all(&r, &BTreeMap::new()),
        None => NEWS.notify_all(),
    }
}

/// One tool's part of an answer. The last one sends it.
fn give(id: &Value, tool: &'static str, hello: Value) {
    let whole = with(|s| {
        let at = s.shared.iter().position(|a| a.request.id == *id)?;
        s.shared[at].parts.insert(tool, hello);
        (s.shared[at].parts.len() == ALL.len()).then(|| s.shared.remove(at))
    });
    if let Some(a) = whole {
        tell_all(&a.request, &a.parts);
    }
}

fn tell_all(r: &Request, parts: &BTreeMap<&'static str, Value>) {
    let result = if r.method == "initialize" {
        let texts = ALL.iter().filter_map(|t| parts.get(t));
        let texts = texts.filter_map(|h| h["instructions"].as_str());
        // All servers were asked for the same version. If they disagree, the oldest is one that all of them know.
        let versions = parts.values().filter_map(|h| h["protocolVersion"].as_str());
        let asked: Value = serde_json::from_slice(&r.line).unwrap_or_default();
        let version = versions.min().map(Value::from);
        json!({
            "protocolVersion": version.unwrap_or(asked["params"]["protocolVersion"].clone()),
            "capabilities": { "tools": { "listChanged": true } },
            "serverInfo": { "name": OURS, "version": env!("CARGO_PKG_VERSION") },
            "instructions": texts.collect::<Vec<_>>().join("\n\n"),
        })
    } else {
        let tools = with(|s| {
            let lists = ALL.iter().filter_map(|t| s.queues.get(t)?.list.as_ref());
            let tools = lists.filter_map(|(l, _)| l["tools"].as_array());
            tools.flatten().cloned().collect::<Vec<_>>()
        });
        json!({ "tools": tools })
    };
    tell(json!({ "jsonrpc": "2.0", "id": r.id, "result": result }));
}

/// Of the file with what a tool said. One from another Mac has a number of its own, because a version from before the link would take it for
/// what the tool of this Mac said.
fn kept_format(mac: Option<&str>) -> u32 {
    if mac.is_some() {
        2
    } else {
        1
    }
}

/// Can be shown to a client.
fn sound(list: &Value) -> bool {
    let tool = |t: &Value| t["name"].is_string() && t["inputSchema"].is_object();
    list["tools"].as_array().is_some_and(|a| a.iter().all(tool))
}

/// Why a request has no answer from a server.
enum No {
    /// Nobody wants one any more.
    Unwanted,
    Because(String),
}

struct Answer {
    line: Vec<u8>,
    /// The two results that are kept, if this server gave them.
    hello: Option<Value>,
    result: Option<Value>,
    swaps: u64,
    /// It came from the Mac with the records.
    there: Option<There>,
}

struct There {
    far: Far,
    /// The id of that Mac.
    mac: String,
    /// The number of the call, if that Mac has to hear that its answer has arrived.
    got: Option<String>,
}

/// Who answers.
enum Asked {
    Here(Server),
    /// The Mac with the records, and how often this app had been swapped then.
    There(Other, u64),
}

struct Server {
    child: Child,
    /// Lines on their way to its input, which is closed after the last one.
    to: Option<Sender<Vec<u8>>>,
    /// Its lines, and `None` when it can no longer be talked to.
    from: Receiver<Option<Vec<u8>>>,
    swaps: u64,
}

struct Mcp {
    name: &'static str,
    home: PathBuf,
    /// One of several behind `millryte mcp`.
    among: bool,
    look_again: Instant,
    /// Those that tell the other Mac that an answer has arrived.
    telling: Vec<std::thread::JoinHandle<()>>,
}

pub fn serve(name: &'static str, home: PathBuf) -> ! {
    let (out, lines) = channel();
    let _ = OUT.set(out);
    std::thread::spawn(|| write_out(lines));
    let tools = match ALL.iter().position(|t| *t == name) {
        Some(at) => &ALL[at..=at],
        None => &ALL,
    };
    std::thread::spawn(move || listen(tools));
    let work = tools.iter().map(|name| {
        let me = Mcp {
            name,
            home: home.clone(),
            among: tools.len() > 1,
            look_again: Instant::now(),
            telling: vec![],
        };
        std::thread::spawn(|| me.work())
    });
    for w in work.collect::<Vec<_>>() {
        w.join().unwrap();
    }
    leave()
}

impl Mcp {
    /// Until the session has ended and everything it asked of this tool is answered.
    fn work(mut self) {
        loop {
            match self.next() {
                Some(r) => self.answer(r),
                None if with(|s| s.closed.is_some()) => {
                    // Not sent, those messages would come twice.
                    self.telling.into_iter().for_each(|t| drop(t.join()));
                    return;
                }
                None => self.look_for_new_tools(),
            }
        }
    }

    /// This tool's own part of the session.
    fn queue<T>(&self, f: impl FnOnce(&mut Queue) -> T) -> T {
        with(|s| f(s.queues.entry(self.name).or_default()))
    }

    /// None after a second without one, or when the session has ended.
    fn next(&self) -> Option<Request> {
        let idle = |s: &mut Option<Session>| {
            let s = s.get_or_insert_default();
            s.closed.is_none() && s.queues.entry(self.name).or_default().waiting.is_empty()
        };
        let s = SESSION.lock().unwrap();
        let (mut s, _) = NEWS
            .wait_timeout_while(s, Duration::from_secs(1), idle)
            .unwrap();
        s.as_mut()?.queues.get_mut(self.name)?.take()
    }

    fn answer(&mut self, r: Request) {
        if self.among && r.opens() {
            return self.take_part(r);
        }
        let mut server = None;
        let got = self.ask(&r, &mut server);
        let wanted = self.queue(|q| {
            q.now = None;
            q.cancelled.is_none()
        });
        match got {
            Ok(a) => {
                if wanted {
                    say(&a.line);
                    self.tell_that_it_arrived(&a);
                }
                self.keep(&r, &a);
            }
            Err(No::Because(why)) if wanted => self.give_up(&r, &why),
            Err(_) => {}
        }
        if let Some(s) = server {
            self.stop(s);
        }
    }

    /// Once the session has it. What it marked as read is given out again otherwise, and a large one takes up room there.
    fn tell_that_it_arrived(&mut self, a: &Answer) {
        let Some(There {
            far, got: Some(n), ..
        }) = &a.there
        else {
            return;
        };
        let (far, n) = (far.clone(), n.clone());
        let (tx, written) = channel();
        if !OUT.get().is_some_and(|o| o.send(Out::Done(tx)).is_ok()) {
            return;
        }
        let tell = move || {
            if written.recv_timeout(limit()).is_ok() {
                far.got(&n, true);
            }
        };
        self.telling.retain(|t| !t.is_finished());
        let new = std::thread::Builder::new().spawn(tell);
        self.telling.extend(new.ok());
    }

    /// Its part of `initialize` or `tools/list`. Both need the same from a server, so one server gives both.
    fn take_part(&self, r: Request) {
        let mut server = None;
        let got = self.list_now(r.came, &mut server);
        self.queue(|q| q.now = None);
        match got {
            Ok((hello, list, swaps)) => {
                self.queue(|q| q.list = Some((list, Some(swaps))));
                give(&r.id, self.name, hello);
            }
            Err(No::Unwanted) => {}
            Err(No::Because(_)) => self.stand_in(&r),
        }
        if let Some(s) = server {
            self.stop(s);
        }
    }

    /// Its part, from what its last version said.
    fn stand_in(&self, r: &Request) {
        let (hello, list) = self.kept().unwrap_or((Value::Null, json!({ "tools": [] })));
        let list = self.only_allowed(list);
        let empty = self.queue(|q| {
            // One that the session has already is no worse.
            let (list, _) = q.list.get_or_insert((list, None));
            list["tools"] == json!([])
        });
        give(&r.id, self.name, if empty { Value::Null } else { hello });
    }

    /// What a server says to `initialize` and `tools/list`, as far as the session may see it, and the number of swaps.
    fn list_now(
        &self,
        came: Instant,
        server: &mut Option<Server>,
    ) -> Result<(Value, Value, u64), No> {
        // A tool with nothing on the list may have no MCP server at all, and nobody waits for one.
        if self.among {
            // Before the list. The other way round, an old list could be noted as the new app's, and never looked at again.
            let commands = journal::commands(&self.home);
            if app(&self.home).is_ok_and(|a| allowed(&a, self.name).is_empty()) {
                return match commands {
                    Commands::Run(swaps) => Ok((Value::Null, json!({ "tools": [] }), swaps)),
                    _ => Err(No::Because(self.waited())),
                };
            }
        }
        let r = Request {
            id: "millryte".into(),
            method: "tools/list".into(),
            line: br#"{"jsonrpc":"2.0","id":"millryte","method":"tools/list"}"#.to_vec(),
            came,
        };
        let a = self.ask(&r, server)?;
        let Some(list) = a.result.as_ref().filter(|l| sound(l)) else {
            return Err(No::Because(format!("{} gave no list", self.title())));
        };
        self.keep(&r, &a);
        // The other Mac has left out by its own list what agents may not see. It can know more tools than this one.
        let list = match a.there {
            Some(_) => list.clone(),
            None => self.only_allowed(list.clone()),
        };
        Ok((a.hello.unwrap_or_default(), list, a.swaps))
    }

    /// The list as an agent may see it. A tool's own connection shows all of it, as before.
    fn only_allowed(&self, mut list: Value) -> Value {
        if self.among {
            let names = app(&self.home).map_or(vec![], |app| allowed(&app, self.name));
            if let Some(tools) = list["tools"].as_array_mut() {
                tools.retain(|t| names.iter().any(|n| t["name"] == **n));
            }
        }
        list
    }

    /// Starts a server and asks it. The server stays with the caller, who answers the session before it waits for its end.
    fn ask(&self, r: &Request, server: &mut Option<Server>) -> Result<Answer, No> {
        let s = match self.start(r)? {
            Asked::Here(s) => server.insert(s),
            Asked::There(there, swaps) => return self.ask_there(r, &there, swaps),
        };
        let who = self.title();
        let not_yet = |what| No::Because(format!("{who} {what}. Nothing was done. Try again."));
        // The most likely reason is its store. The tool says so on standard error, which an agent does not see.
        let ended_early = || {
            let look = match self.name {
                "floor" => "floor brief",
                "rulebook" => "rulebook list",
                "drafting-desk" => "drafting-desk session list",
                _ => "review-desk work",
            };
            No::Because(format!(
                "{who} ended before this request reached it. Nothing was done. Try again. If it happens again, run \
                 `{look}`: it says why."
            ))
        };
        let mut hello = None;
        if r.method != "initialize" {
            if let Some(line) = with(|s| s.hello.clone()) {
                let id = serde_json::from_slice::<Value>(&line).unwrap_or_default()["id"].take();
                let until = r.until().min(Instant::now() + limit() * 2 / 9);
                s.send(&line);
                loop {
                    match self.hear(s, Some(until)) {
                        Heard::Line(_, m) if m["id"] == id && m["method"].is_null() => {
                            hello = Some(m["result"].clone());
                            break;
                        }
                        Heard::Line(..) => {}
                        Heard::Ended => return Err(ended_early()),
                        Heard::Late => return Err(not_yet("did not answer in time")),
                        Heard::Unwanted => return Err(No::Unwanted),
                    }
                }
                let ready = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
                s.send(ready.to_string().as_bytes());
            }
        }
        // From here on it counts as done.
        if self.queue(|q| q.cancelled.is_some()) {
            return Err(No::Unwanted);
        }
        if Instant::now() >= r.until() {
            return Err(not_yet("did not get to it in time"));
        }
        let ended = || {
            No::Because(format!(
                "{who} ended during this call. It may have been done. {}",
                self.look()
            ))
        };
        s.send(&r.line);
        loop {
            match self.hear(s, r.opens().then(|| r.until())) {
                Heard::Line(line, mut m) if m["method"].is_null() => {
                    if m["id"] == r.id {
                        return Ok(Answer {
                            line,
                            hello,
                            result: m.get_mut("result").map(Value::take),
                            swaps: s.swaps,
                            there: None,
                        });
                    }
                }
                Heard::Line(_, m) if !m["id"].is_null() => {
                    let no = json!({ "code": -32601, "message": "not passed on" });
                    let no = json!({ "jsonrpc": "2.0", "id": m["id"], "error": no });
                    s.send(no.to_string().as_bytes());
                }
                // This process says so itself, once, when it is true for the session.
                Heard::Line(_, m) if m["method"] == LIST_CHANGED => {}
                Heard::Line(line, _) => say(&line),
                Heard::Late | Heard::Ended | Heard::Unwanted => return Err(ended()),
            }
        }
    }

    fn look(&self) -> String {
        let with = match self.name {
            "floor" => "floor_search",
            "rulebook" => "rulebook_list and rulebook_show",
            "drafting-desk" => "drafting_read",
            _ => "review_read",
        };
        format!("Look for it with {with} before you repeat it.")
    }

    /// Asks the Mac with the records, which starts a server there for a call. It is passed on once there, too.
    fn ask_there(&self, r: &Request, mac: &Other, swaps: u64) -> Result<Answer, No> {
        let far = Far::new(&self.home, mac);
        let there = |got| {
            let (far, mac) = (far.clone(), mac.id.clone());
            Some(There { far, mac, got })
        };
        let asked: Value = serde_json::from_slice(&r.line).unwrap_or_default();
        if r.opens() {
            let list = far.list(r.until()).map_err(|s| No::Because(s.text))?;
            let mine = &list["agents"][self.name];
            let said = theirs::hello(&mine["initialize"]).zip(theirs::tools(&mine["tools"]));
            let Some((mut hello, tools)) = said else {
                let why = format!("{} on {} gave no list", self.title(), mac.name);
                return Err(No::Because(why));
            };
            let result = if r.method == "initialize" {
                hello["protocolVersion"] = asked["params"]["protocolVersion"].clone();
                hello.clone()
            } else {
                tools
            };
            let line = json!({ "jsonrpc": "2.0", "id": r.id, "result": result });
            return Ok(Answer {
                line: line.to_string().into(),
                hello: Some(hello),
                result: Some(result),
                swaps,
                there: there(None),
            });
        }
        if r.method != "tools/call" {
            let why = format!("no method {}", r.method);
            let line = json!({ "jsonrpc": "2.0", "id": r.id, "error": { "code": -32601, "message": why } });
            return Ok(Answer {
                line: line.to_string().into(),
                hello: None,
                result: None,
                swaps,
                there: there(None),
            });
        }
        // As before a server gets it.
        if self.queue(|q| q.cancelled.is_some()) {
            return Err(No::Unwanted);
        }
        let name = asked["params"]["name"].as_str().unwrap_or_default();
        let mut arguments = asked["params"]["arguments"].clone();
        if arguments.is_null() {
            arguments = json!({});
        }
        let files = Files::of_a_tool(name, &mut arguments, &mac.name).map_err(No::Because)?;
        let (places, export) = (files.places, files.export);
        let call = Call {
            number: far::new_number(),
            made: far::steady(),
            what: json!({
                "kind": "tool",
                "tool": self.name,
                "command": name,
                "arguments": arguments,
                "stdin": null,
                "from": mac::from(),
                "files": files.list,
            }),
            files: files.contents,
            start_by: r.until(),
            tries: Tries::Until(r.until()),
            waits: false,
            takes_files: export.is_some(),
            look: self.look(),
        };
        let reads = READS.iter().any(|m| (m.0, m.1) == (self.name, name));
        let (number, made) = (call.number.clone(), call.made);
        let (tx, ended) = channel();
        let other = far.clone();
        let sends = std::thread::Builder::new().spawn(move || {
            let _ = tx.send(other.call(&call));
        });
        if sends.is_err() {
            let why = "This Mac has no thread for this call. Nothing was done. Try again.";
            return Err(No::Because(why.into()));
        }
        let nobody_knows = || {
            let there = &mac.name;
            let why = format!("There is no answer from {there}. The call may have been done.");
            No::Because(format!("{why} {}", self.look()))
        };
        let mut stopped = false;
        let end = loop {
            self.expire();
            let (cancelled, closed) = (self.queue(|q| q.cancelled), with(|s| s.closed));
            if cancelled.is_some() && !stopped {
                stopped = true;
                let (far, number) = (far.clone(), number.clone());
                // It can overtake its call, which then never runs.
                let _ = std::thread::Builder::new().spawn(move || far.stop(&number, made));
            }
            // As for a server here: it gets time to finish, and does not hold up later calls for good.
            let gone = cancelled.or(closed);
            if gone.is_some_and(|g| g.elapsed() >= limit()) {
                return Err(nobody_knows());
            }
            match ended.recv_timeout(Duration::from_millis(50)) {
                Ok(end) => break end,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(nobody_knows()),
            }
        };
        let mut left = None;
        let (out, folder, got) = match end {
            End::Ran {
                exit,
                out,
                confirm,
                folder,
                export: came,
                ..
            } => {
                // A tool that said no has written nothing. Its own words say why.
                if let Some(place) = export.filter(|_| exit == 0) {
                    left = place.keep(came, &mac.name).map_err(No::Because)?;
                }
                (out, folder, (reads || confirm).then_some(number))
            }
            End::Said(s) => return Err(No::Because(s.text)),
        };
        // A whole answer of the server there, with the number of the call in place of the session's id.
        let mut said: Option<Value> = serde_json::from_slice(&out).ok();
        // First, so that only what is named there gets on, whatever this makes of it. An error can name a file, too.
        if let (Some(said), Some(folder)) = (&mut said, folder) {
            for what in ["result", "error"] {
                if let Some(v) = said.get_mut(what) {
                    places.put_back_in(&folder, v);
                }
            }
        }
        if let Some(left) = left {
            let content = said.as_mut().and_then(|a| a.pointer_mut("/result/content"));
            if let Some(content) = content.and_then(Value::as_array_mut) {
                content.push(json!({ "type": "text", "text": left }));
            }
        }
        match said.and_then(|a| theirs::answer(&r.id, &a)) {
            Some(line) => Ok(Answer {
                line: line.to_string().into(),
                hello: None,
                result: None,
                swaps,
                there: there(got),
            }),
            None => Err(No::Because(format!(
                "The answer from {} cannot be read. It may have been done. {}",
                mac.name,
                self.look()
            ))),
        }
    }

    /// The next line from a server, while the requests behind this one do not wait longer than they should.
    fn hear(&self, s: &Server, until: Option<Instant>) -> Heard {
        let passed_on = until.is_none();
        loop {
            // Each time, and not only when it is silent: a server can go on talking.
            self.expire();
            let (cancelled, closed) = (self.queue(|q| q.cancelled), with(|s| s.closed));
            if cancelled.is_some() && !passed_on {
                return Heard::Unwanted;
            }
            // Nobody waits for the answer any more. The server still gets time to finish, but does not hold up updates and
            // later calls for good.
            let gone = cancelled.or(closed);
            if until.is_some_and(|u| Instant::now() >= u)
                || gone.is_some_and(|g| g.elapsed() >= limit())
            {
                return Heard::Late;
            }
            match s.from.recv_timeout(Duration::from_millis(50)) {
                Ok(Some(line)) => {
                    if let Ok(m) = serde_json::from_slice(&line) {
                        return Heard::Line(line, m);
                    }
                }
                Ok(None) | Err(RecvTimeoutError::Disconnected) => return Heard::Ended,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// Steps 2 to 5 of the launcher, with a server in place of itself.
    fn start(&self, r: &Request) -> Result<Asked, No> {
        let because = |why| Err(No::Because(why));
        loop {
            if app(&self.home).is_err() {
                return because(never_opened(&self.home));
            }
            if let Commands::Run(_) = journal::commands(&self.home) {
                let lock = match Lock::open(&self.home) {
                    Ok(l) => l,
                    Err(e) => return because(lock_cannot_be_opened(&self.home, &e)),
                };
                if lock.try_shared() {
                    // Read under the lock. Before it, the answer could be out of date by now.
                    if let Commands::Run(swaps) = journal::commands(&self.home) {
                        let caller = match mac::role(&self.home, self.name) {
                            Ok(Role::Normal) => None,
                            Ok(Role::Records(this)) => Some(this.caller()),
                            // It looks at a folder of this Mac, and needs no store. Nothing of it is sent.
                            Ok(Role::Joined(_)) if self.is_for_this_mac(r) => None,
                            // The lock is let go here. No store is opened on this Mac.
                            Ok(Role::Joined(there)) => return Ok(Asked::There(there, swaps)),
                            Err(why) => return because(why),
                        };
                        let server = self.spawn(r, lock, swaps, caller);
                        return server.map(Asked::Here).map_err(No::Because);
                    }
                }
            } else if r.opens() && self.kept().is_some() {
                return because(self.waited());
            }
            if self.queue(|q| q.cancelled.is_some()) || with(|s| s.closed.is_some()) {
                return Err(No::Unwanted);
            }
            if Instant::now() >= r.until() {
                return because(self.waited());
            }
            self.expire();
            std::thread::sleep(lock::TRY);
        }
    }

    /// By this app's own list.
    fn is_for_this_mac(&self, r: &Request) -> bool {
        let asked: Value = serde_json::from_slice(&r.line).unwrap_or_default();
        let name = asked["params"]["name"].as_str().unwrap_or_default();
        r.method == "tools/call"
            && name.starts_with(prefix(self.name))
            && Lists::built_in().is_here(name, &asked["params"]["arguments"])
    }

    fn waited(&self) -> String {
        let why = waited(&self.home);
        match journal::read(&self.home) {
            // An agent does not open the app, and most updates are over soon.
            Ok(_) => "Millryte is being updated. Nothing was done. Try again in a minute.".into(),
            // This process can be older than the app by more than one version.
            Err(_) => format!("{why} If Millryte is fine, ask the user to reconnect with /mcp."),
        }
    }

    /// **The server alone has the lock from here on.** This process closes its own copy and never unlocks it, so the lock
    /// is free when the server has ended, and not before.
    fn spawn(
        &self,
        r: &Request,
        lock: Lock,
        swaps: u64,
        caller: Option<String>,
    ) -> Result<Server, String> {
        let fd = lock.as_fd().as_raw_fd();
        let start = Instant::now();
        loop {
            let app = app(&self.home).map_err(|_| never_opened(&self.home))?;
            // Under the lock, and from the app that would do it: a list from before an update proves nothing.
            if self.among && r.method == "tools/call" {
                let m: Value = serde_json::from_slice(&r.line).unwrap_or_default();
                let name = m["params"]["name"].as_str().unwrap_or_default();
                if !allowed(&app, self.name).iter().any(|n| n == name) {
                    return Err(not_allowed(name));
                }
            }
            let program = app.join("Contents/Helpers").join(self.name);
            let mut c = Command::new(&program);
            c.args(std::env::args_os().skip(1))
                .env(lock::FD, fd.to_string())
                .env("MILLRYTE_SWAPS", swaps.to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
            match &caller {
                Some(caller) => c.env(CALLER, caller),
                None => c.env_remove(CALLER),
            };
            let started = {
                let _one = STARTS.lock().unwrap();
                // Not in `pre_exec`: with that, Rust starts a program with `fork`, and in a process with several threads macOS can end
                // the new one before it has begun.
                unsafe { libc::fcntl(fd, libc::F_SETFD, 0) };
                let started = c.spawn();
                unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
                started
            };
            match started {
                Ok(mut child) => {
                    let mut out = BufReader::new(child.stdout.take().expect("it is a pipe"));
                    let mut input = child.stdin.take().expect("it is a pipe");
                    let (tx, from) = channel();
                    let (to, lines) = channel::<Vec<u8>>();
                    let gone = tx.clone();
                    std::thread::spawn(move || {
                        // One that hangs is killed in the end, and then this fails.
                        if lines.iter().any(|l| input.write_all(&l).is_err()) {
                            let _ = gone.send(None);
                        }
                    });
                    std::thread::spawn(move || loop {
                        let mut line = vec![];
                        let read = out.read_until(b'\n', &mut line);
                        // Half a line is no answer.
                        let whole = read.is_ok() && line.pop() == Some(b'\n');
                        if tx.send(whole.then_some(line)).is_err() || !whole {
                            return;
                        }
                    });
                    return Ok(Server {
                        to: Some(to),
                        child,
                        from,
                        swaps,
                    });
                }
                // The app may just be changing places.
                Err(e) if e.kind() == ErrorKind::NotFound && start.elapsed().as_secs() < 1 => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                Err(e) => return Err(cannot_be_started(&app, &program, &e)),
            }
        }
    }

    /// As in part 2 of the agreement. The next server starts only after this one has ended.
    fn stop(&self, mut s: Server) {
        drop(s.to.take());
        let id = s.child.id() as i32;
        for (wait, signal) in [(5, libc::SIGTERM), (2, libc::SIGKILL)] {
            let start = Instant::now();
            while start.elapsed().as_secs() < wait {
                if !matches!(s.child.try_wait(), Ok(None)) {
                    return;
                }
                self.expire();
                std::thread::sleep(Duration::from_millis(2));
            }
            unsafe { libc::kill(id, signal) };
        }
        let _ = s.child.wait();
    }

    /// Answers those that have waited too long behind another request.
    fn expire(&self) {
        let now = Instant::now();
        let late: VecDeque<Request> = self.queue(|q| {
            let all = q.waiting.drain(..);
            let (late, rest) = all.partition(|r| now >= r.until());
            q.waiting = rest;
            late
        });
        for r in late {
            let why = format!(
                "{} is still busy with an earlier call. Nothing was done. Try again in a minute.",
                self.title()
            );
            self.give_up(&r, &why);
        }
    }

    fn title(&self) -> &'static str {
        match self.name {
            "floor" => "The Floor",
            "rulebook" => "The rulebook",
            "drafting-desk" => "Drafting Desk",
            _ => "Review Desk",
        }
    }

    /// A session that gets an error to `initialize` has lost the tool for good. So the process answers a session's first
    /// two requests itself, as the last version did, and says that the list changed when it knows better.
    fn give_up(&self, r: &Request, why: &str) {
        if self.among && r.opens() {
            return self.stand_in(r);
        }
        let result = match r.method.as_str() {
            "initialize" => {
                let mut hello = self.kept_or_none().0;
                let asked: Value = serde_json::from_slice(&r.line).unwrap_or_default();
                hello["protocolVersion"] = asked["params"]["protocolVersion"].clone();
                hello
            }
            "tools/list" => {
                let list = self.kept_or_none().1;
                self.queue(|q| q.list = Some((list.clone(), None)));
                list
            }
            "tools/call" => return no_result(&r.id, why),
            _ => return refuse(&r.id, -32603, why),
        };
        tell(json!({ "jsonrpc": "2.0", "id": r.id, "result": result }));
    }

    fn file(&self) -> PathBuf {
        self.home.join("mcp").join(format!("{}.json", self.name))
    }

    /// What the last version answered to `initialize` and to `tools/list`, on the Mac that has the records now. A damaged file counts as
    /// none, and so does one from any other Mac.
    fn kept(&self) -> Option<(Value, Value)> {
        // Not asked for this tool: a variable that names its store says nothing about whose words these are.
        match mac::role(&self.home, OURS).ok()? {
            Role::Joined(there) => self.kept_from(Some(&there.id)),
            Role::Normal | Role::Records(_) => self.kept_from(None),
        }
    }

    /// `None`: from the tool of this Mac.
    fn kept_from(&self, mac: Option<&str>) -> Option<(Value, Value)> {
        let mut v: Value = serde_json::from_slice(&std::fs::read(self.file()).ok()?).ok()?;
        let (hello, list) = (v["initialize"].take(), v["tools/list"].take());
        let good = v["format"] == kept_format(mac)
            && v["mac"] == json!(mac)
            && hello["serverInfo"]["name"].is_string()
            && hello["capabilities"]["tools"].is_object()
            && sound(&list);
        good.then_some((hello, list))
    }

    fn kept_or_none(&self) -> (Value, Value) {
        self.kept().unwrap_or_else(|| {
            let hello = json!({
                "capabilities": { "tools": { "listChanged": true } },
                "serverInfo": { "name": self.name, "version": env!("CARGO_PKG_VERSION") },
            });
            (hello, json!({ "tools": [] }))
        })
    }

    fn keep(&self, r: &Request, a: &Answer) {
        let Some(list) = a.result.as_ref().filter(|_| r.method == "tools/list") else {
            return;
        };
        let asked: Value = serde_json::from_slice(&r.line).unwrap_or_default();
        if !asked["params"]["cursor"].is_null() {
            return;
        }
        if !self.among {
            self.queue(|q| q.list = Some((list.clone(), Some(a.swaps))));
        }
        let Some(mut hello) = a.hello.clone().filter(Value::is_object) else {
            return;
        };
        if !list["nextCursor"].is_null() {
            return;
        }
        // The next session may speak another one.
        hello.as_object_mut().map(|h| h.remove("protocolVersion"));
        let mac = a.there.as_ref().map(|t| t.mac.as_str());
        if self.kept_from(mac).as_ref() != Some(&(hello.clone(), list.clone())) {
            let mut all =
                json!({ "format": kept_format(mac), "initialize": hello, "tools/list": list });
            if let Some(mac) = mac {
                all["mac"] = json!(mac);
            }
            // In a sandbox it cannot be written, and nothing is lost but this.
            let _ = write_whole(&self.file(), all.to_string().as_bytes());
        }
    }

    /// Between requests: once another version is in place, or the session has only a kept list, compare its list with the
    /// real one.
    fn look_for_new_tools(&mut self) {
        let Some((had, swaps)) = self.queue(|q| q.list.clone()) else {
            return;
        };
        let Commands::Run(now) = journal::commands(&self.home) else {
            return;
        };
        if swaps == Some(now) || !with(|s| s.ready) || Instant::now() < self.look_again {
            return;
        }
        self.queue(|q| q.cancelled = None);
        let mut server = None;
        match self.list_now(Instant::now(), &mut server) {
            Ok((_, list, swaps)) => {
                let news = list != had;
                self.queue(|q| q.list = Some((list, Some(swaps))));
                if news {
                    tell(json!({ "jsonrpc": "2.0", "method": LIST_CHANGED }));
                }
            }
            // A server that does not start is not started every second.
            _ => self.look_again = Instant::now() + limit() * 2 / 3,
        }
        if let Some(s) = server {
            self.stop(s);
        }
    }
}

enum Heard {
    Line(Vec<u8>, Value),
    Ended,
    Late,
    Unwanted,
}

impl Server {
    /// Does not wait for the server to read it. If it cannot be written, `from` says that the server is gone.
    fn send(&mut self, line: &[u8]) {
        if let Some(to) = &self.to {
            let _ = to.send([line, b"\n"].concat());
        }
    }
}

/// Whole or not at all: other sessions read it, and may write it at the same moment.
pub fn write_whole(at: &Path, text: &[u8]) -> std::io::Result<()> {
    let folder = at.parent().expect("it is in a folder");
    let mut make = std::fs::DirBuilder::new();
    make.recursive(true).mode(0o700).create(folder)?;
    let part = at.with_extension(format!("{}.part", std::process::id()));
    let _ = std::fs::remove_file(&part);
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&part)
        .and_then(|mut f| f.write_all(text))
        .and_then(|()| std::fs::rename(&part, at));
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cancel_reaches_only_the_tool_that_has_the_call() {
        let ask = |id: u64| Request {
            id: id.into(),
            method: "tools/call".into(),
            line: vec![],
            came: Instant::now(),
        };
        let (mut one, mut other) = (Queue::default(), Queue::default());
        one.waiting.extend([ask(1), ask(3)]);
        other.waiting.extend([ask(2), ask(4)]);
        assert_eq!(one.take().unwrap().id, 1);
        assert_eq!(other.take().unwrap().id, 2);
        for id in [2, 3] {
            one.cancel(&id.into());
            other.cancel(&id.into());
        }
        assert!(one.cancelled.is_none(), "its call goes on");
        assert!(other.cancelled.is_some());
        assert!(one.waiting.is_empty(), "3 never runs");
        assert_eq!(other.take().unwrap().id, 4);
        assert!(other.cancelled.is_none(), "it was for the call before");
    }

    /// It would stay for as long as the session does. Nobody outside can see that.
    #[test]
    fn a_cancel_leaves_nothing_of_a_request_that_all_have_a_part_in() {
        for id in [7, 8] {
            let r = Request {
                id: id.into(),
                method: "initialize".into(),
                line: vec![],
                came: Instant::now(),
            };
            share(&["floor", "rulebook"], r);
        }
        let cancel = r#"{"method":"notifications/cancelled","params":{"requestId":7}}"#;
        heard(&["floor", "rulebook"], cancel.into());
        with(|s| {
            let left: Vec<_> = s.shared.iter().map(|a| &a.request.id).collect();
            assert_eq!(left, [8]);
            assert!(s.queues.values().all(|q| q.waiting.len() == 1));
        });
    }
}
