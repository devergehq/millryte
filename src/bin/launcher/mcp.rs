//! `floor mcp` and `rulebook mcp`: one process for as long as an agent's session lives, and a fresh server from the app
//! for each request. So the next call after an update gets the new version, and between calls nothing holds the lock or
//! has a store open. See "The MCP process" in docs/tool-agreement.md.
//!
//! **A call is passed on once and never sent again**, whatever happens to its server. Until then it can be cancelled, and
//! every answer that says no also says that nothing was done.
//!
//! **Each tool has a thread and a queue of its own**, so a call to one never waits for another, and a cancel or an update of
//! one says nothing about another.
//!
//! **The thread that has a server never waits for a pipe to take something.** A session that was stopped does not read,
//! and neither does a server that hangs. Each has a thread that writes to it, so the limits hold in any case.

use super::journal::{self, Commands};
use super::lock::{self, Lock};
use super::{app, cannot_be_started, lock_cannot_be_opened, never_opened, patience, waited};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const LIST_CHANGED: &str = "notifications/tools/list_changed";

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

#[derive(Default)]
struct Session {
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
fn listen(tool: &'static str) {
    let mut input = std::io::stdin().lock();
    loop {
        let mut line = vec![];
        if !matches!(input.read_until(b'\n', &mut line), Ok(1..)) {
            break;
        }
        let line = line.trim_ascii().to_vec();
        if !line.is_empty() {
            heard(tool, line);
        }
    }
    with(|s| {
        s.closed.get_or_insert_with(Instant::now);
    });
    NEWS.notify_all();
}

fn heard(tool: &'static str, line: Vec<u8>) {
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
                s.queues.entry(tool).or_default().waiting.push_back(r);
            });
            NEWS.notify_all();
        }
    }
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
    /// The list that the session has, and the number of swaps it belongs to. Without a number, no server gave it.
    list: RefCell<Option<(Value, Option<u64>)>>,
    look_again: Instant,
}

pub fn serve(name: &'static str, home: PathBuf) -> ! {
    let (out, lines) = channel();
    let _ = OUT.set(out);
    std::thread::spawn(|| write_out(lines));
    std::thread::spawn(move || listen(name));
    let me = Mcp {
        name,
        home,
        list: RefCell::default(),
        look_again: Instant::now(),
    };
    std::thread::spawn(|| me.work()).join().unwrap();
    leave()
}

impl Mcp {
    /// Until the session has ended and everything it asked of this tool is answered.
    fn work(mut self) {
        loop {
            match self.next() {
                Some(r) => self.answer(r),
                None if with(|s| s.closed.is_some()) => return,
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

    fn answer(&self, r: Request) {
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

    /// Starts a server and asks it. The server stays with the caller, who answers the session before it waits for its end.
    fn ask(&self, r: &Request, server: &mut Option<Server>) -> Result<Answer, No> {
        let s = server.insert(self.start(r)?);
        let who = self.title();
        let not_yet = |what| No::Because(format!("{who} {what}. Nothing was done. Try again."));
        // The most likely reason is its store. The tool says so on standard error, which an agent does not see.
        let ended_early = || {
            let look = match self.name {
                "floor" => "floor brief",
                _ => "rulebook list",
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
                "{who} ended during this call. It may have been done. {} before you repeat it.",
                match self.name {
                    "floor" => "Look for it with floor_search",
                    _ => "Look for it with rulebook_list and rulebook_show",
                }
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
    fn start(&self, r: &Request) -> Result<Server, No> {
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
                        return self.spawn(lock, swaps).map_err(No::Because);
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
    fn spawn(&self, lock: Lock, swaps: u64) -> Result<Server, String> {
        let fd = lock.as_fd().as_raw_fd();
        let start = Instant::now();
        loop {
            let app = app(&self.home).map_err(|_| never_opened(&self.home))?;
            let program = app.join("Contents/Helpers").join(self.name);
            let mut c = Command::new(&program);
            c.args(std::env::args_os().skip(1))
                .env(lock::FD, fd.to_string())
                .env("MILLRYTE_SWAPS", swaps.to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
            unsafe {
                c.pre_exec(move || {
                    libc::fcntl(fd, libc::F_SETFD, 0);
                    Ok(())
                });
            }
            match c.spawn() {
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
            _ => "The rulebook",
        }
    }

    /// A session that gets an error to `initialize` has lost the tool for good. So the process answers a session's first
    /// two requests itself, as the last version did, and says that the list changed when it knows better.
    fn give_up(&self, r: &Request, why: &str) {
        let result = match r.method.as_str() {
            "initialize" => {
                let mut hello = self.kept_or_none().0;
                let asked: Value = serde_json::from_slice(&r.line).unwrap_or_default();
                hello["protocolVersion"] = asked["params"]["protocolVersion"].clone();
                hello
            }
            "tools/list" => {
                let list = self.kept_or_none().1;
                *self.list.borrow_mut() = Some((list.clone(), None));
                list
            }
            "tools/call" => {
                json!({ "content": [{ "type": "text", "text": why }], "isError": true })
            }
            _ => return refuse(&r.id, -32603, why),
        };
        tell(json!({ "jsonrpc": "2.0", "id": r.id, "result": result }));
    }

    fn file(&self) -> PathBuf {
        self.home.join("mcp").join(format!("{}.json", self.name))
    }

    /// What the last version answered to `initialize` and to `tools/list`. A damaged file counts as none.
    fn kept(&self) -> Option<(Value, Value)> {
        let mut v: Value = serde_json::from_slice(&std::fs::read(self.file()).ok()?).ok()?;
        let (hello, list) = (v["initialize"].take(), v["tools/list"].take());
        let tool = |t: &Value| t["name"].is_string() && t["inputSchema"].is_object();
        let good = v["format"] == 1
            && hello["serverInfo"]["name"].is_string()
            && hello["capabilities"]["tools"].is_object()
            && list["tools"].as_array().is_some_and(|a| a.iter().all(tool));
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
        *self.list.borrow_mut() = Some((list.clone(), Some(a.swaps)));
        let Some(mut hello) = a.hello.clone().filter(Value::is_object) else {
            return;
        };
        if !list["nextCursor"].is_null() {
            return;
        }
        // The next session may speak another one.
        hello.as_object_mut().map(|h| h.remove("protocolVersion"));
        if self.kept().as_ref() != Some(&(hello.clone(), list.clone())) {
            let all = json!({ "format": 1, "initialize": hello, "tools/list": list });
            // In a sandbox it cannot be written, and nothing is lost but this.
            let _ = write_whole(&self.file(), all.to_string().as_bytes());
        }
    }

    /// Between requests: once another version is in place, or the session has only a kept list, compare its list with the
    /// real one.
    fn look_for_new_tools(&mut self) {
        let Some((had, swaps)) = self.list.borrow().clone() else {
            return;
        };
        let Commands::Run(now) = journal::commands(&self.home) else {
            return;
        };
        if swaps == Some(now) || !with(|s| s.ready) || Instant::now() < self.look_again {
            return;
        }
        let r = Request {
            id: "millryte".into(),
            method: "tools/list".into(),
            line: br#"{"jsonrpc":"2.0","id":"millryte","method":"tools/list"}"#.to_vec(),
            came: Instant::now(),
        };
        self.queue(|q| q.cancelled = None);
        let mut server = None;
        match self.ask(&r, &mut server) {
            Ok(a) if a.result.is_some() => {
                self.keep(&r, &a);
                if a.result != Some(had) {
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
fn write_whole(at: &Path, text: &[u8]) -> std::io::Result<()> {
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
}
