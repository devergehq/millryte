//! Starts the tool for a call of another Mac, notes what came of it, and ends one that waits when nobody listens any more.
//!
//! It takes only an [`Allowed`], which only the check can make, and the tool gets exactly those words. As for the launcher, a tool is
//! started only with the shared lock and while no update goes on. The tool alone holds the lock from then on.

use super::calls::{steady, Calls, Ended, No};
use super::check::{Allowed, Code, Refused, What};
use super::list::Lists;
use crate::spawn::{self, Exit, Program};
use crate::update::journal::{self, Commands};
use crate::update::lock::{self, Lock};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, PipeReader, Read, Write};
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The largest answer, both outputs together, part 1.
const ANSWER: i64 = 64 << 20;
/// Until one that was asked to end is killed. It has to be gone within five seconds.
const TO_END: Duration = Duration::from_secs(3);
/// For what a program that has ended left in its pipe. One that it left behind can hold the pipe open for good.
const LAST_WORDS: Duration = Duration::from_secs(2);
/// What a server gets to end by itself once its input is closed, and then to end when it is asked to.
const SERVER: (Duration, Duration) = (Duration::from_secs(5), Duration::from_secs(2));
/// How long an agent waits for one of its tools. Also how long one goes on for nobody.
const AGENT_WAITS: Duration = Duration::from_secs(45);

/// The lock's number in the tool.
const LOCK: i32 = 3;

/// How one of the four tools is started.
pub struct Tool {
    pub program: PathBuf,
    /// Added to its environment, after the app has cleaned it.
    pub env: BTreeMap<String, String>,
}

pub struct Runner {
    pub home: PathBuf,
    pub tools: BTreeMap<String, Tool>,
    pub calls: Arc<Calls>,
    now: Mutex<Now>,
    /// What each tool offers to agents, and after how many swaps it said so.
    offers: Mutex<BTreeMap<String, (u64, Value)>>,
    /// A call is over.
    news: Condvar,
}

/// Its Mac and its number.
type Key = (String, String);

#[derive(Default)]
struct Now {
    /// Every call from when it is noted until its tool has ended.
    all: BTreeMap<Key, Run>,
    /// Why no call is run at present.
    closed: Option<Refused>,
}

#[derive(Default)]
struct Run {
    waits: bool,
    /// While it can be signalled: it has not been collected.
    pid: Option<i32>,
    /// It is being ended: why, and since when.
    stop: Option<(String, Instant)>,
    /// Since when nobody wants the answer.
    unwanted: Option<Instant>,
}

fn updating() -> Refused {
    let why = "Millryte is being updated there, or cannot tell whether it is";
    Refused::new(Code::Updating, why)
}

fn unavailable(why: impl std::fmt::Display) -> Refused {
    Refused::new(Code::Unavailable, why)
}

impl Runner {
    pub fn new(home: PathBuf, tools: BTreeMap<String, Tool>, calls: Arc<Calls>) -> Runner {
        Runner {
            home,
            tools,
            calls,
            now: Mutex::default(),
            offers: Mutex::default(),
            news: Condvar::new(),
        }
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap()
    }

    /// For the check, in its last step. From here on the call can be stopped, so that a `stop` right behind it is not lost.
    pub fn note(&self, call: &Allowed) -> Result<Vec<String>, No> {
        let mut now = self.now();
        if let Some(why) = &now.closed {
            return Err(No::Refused(why.clone()));
        }
        let lost = self.calls.note(call)?;
        let run = Run {
            waits: call.waits(),
            ..Run::default()
        };
        now.all.insert(key(call), run);
        Ok(lost)
    }

    /// Runs a call that was noted, and returns when its tool has ended. **What came of it is in the store**, for an agent tool already
    /// before that, and also after a refusal: such a number is `never`. `came` is when its line arrived, by [`steady`].
    pub fn run(&self, call: &Allowed, came: i64) -> Result<(), Refused> {
        let key = key(call);
        let done = self.start(call, &key, came);
        if done.is_err() {
            self.calls.given_up(call);
        }
        self.now().all.remove(&key);
        self.news.notify_all();
        done
    }

    /// An error means that no tool has got the call.
    fn start(&self, call: &Allowed, key: &Key, came: i64) -> Result<(), Refused> {
        let name = call.tool();
        let no_tool = || unavailable(format!("{name} is not in Millryte there"));
        let tool = self.tools.get(name).ok_or_else(no_tool)?;
        let (lock, swaps) = self.wait(call, key, came)?;
        self.calls.started(call)?;
        let env = self.env(tool, Some(call), swaps);
        match call.what() {
            What::Command(words) => self.command(call, key, tool, words, &env, lock),
            What::AgentTool { name, arguments } => {
                let until = until(call, came);
                self.agent_tool(call, key, tool, (name, arguments), &env, (lock, until))
            }
        }
    }

    /// Steps 1 to 4 of the launcher. The shared lock, and how often the app had been swapped when it was taken.
    fn wait(&self, call: &Allowed, key: &Key, came: i64) -> Result<(Lock, u64), Refused> {
        let cannot = |e| unavailable(format!("The lock of Millryte cannot be opened there: {e}"));
        let lock = Lock::open(&self.home).map_err(cannot)?;
        let until = until(call, came);
        loop {
            {
                let now = self.now();
                if let Some(why) = &now.closed {
                    return Err(why.clone());
                }
                if now.all.get(key).is_some_and(|r| r.unwanted.is_some()) {
                    return Err(unavailable("Nobody waits for this call any more"));
                }
            }
            if steady() >= until {
                return Err(updating());
            }
            // Not even a try while the journal says no.
            if matches!(journal::commands(&self.home), Commands::Run(_)) && lock.try_shared() {
                // Read under the lock. Before it, the answer could be out of date by now.
                if let Commands::Run(swaps) = journal::commands(&self.home) {
                    return Ok((lock, swaps));
                }
                lock.unlock();
            }
            std::thread::sleep(lock::TRY);
        }
    }

    fn env(&self, tool: &Tool, call: Option<&Allowed>, swaps: u64) -> Vec<(OsString, OsString)> {
        let path = crate::env::known_path()
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default();
        let mut extra = tool.env.clone();
        extra.insert(lock::FD.into(), LOCK.to_string());
        extra.insert("MILLRYTE_SWAPS".into(), swaps.to_string());
        if let Some(call) = call {
            extra.insert("MILLRYTE_CALLER".into(), call.caller().into());
        }
        crate::env::for_tool(std::env::vars_os(), &path, &extra)
    }

    /// From here on it can be ended. If it was to be ended already, it is now.
    fn started(&self, key: &Key, pid: i32) {
        if let Some(run) = self.now().all.get_mut(key) {
            run.pid = Some(pid);
            if run.stop.is_some() {
                spawn::signal(pid, libc::SIGTERM);
            }
        }
    }

    /// Waits until a tool has ended. A server gets `SERVER` for that. The second is why it was stopped, if it was.
    fn ended(&self, key: &Key, pid: i32, server: bool) -> (Exit, Option<String>) {
        let (tell, over) = channel();
        std::thread::spawn(move || {
            spawn::wait_until_ended(pid);
            let _ = tell.send(());
        });
        let since = Instant::now();
        let mut asked = false;
        while over.recv_timeout(Duration::from_millis(200)) == Err(RecvTimeoutError::Timeout) {
            let stop = self
                .now()
                .all
                .get(key)
                .and_then(|r| Some(r.stop.as_ref()?.1));
            if server && !asked && since.elapsed() >= SERVER.0 {
                spawn::signal(pid, libc::SIGTERM);
                asked = true;
            }
            if stop.is_some_and(|s| s.elapsed() >= TO_END)
                || server && since.elapsed() >= SERVER.0 + SERVER.1
            {
                spawn::signal(pid, libc::SIGKILL);
            }
        }
        // First, so that nobody signals a number that may soon be another program's.
        let stop = self.now().all.get_mut(key).and_then(|run| {
            run.pid = None;
            run.stop.take()
        });
        (spawn::reap(pid), stop.map(|(why, _)| why))
    }

    fn command(
        &self,
        call: &Allowed,
        key: &Key,
        tool: &Tool,
        words: &[String],
        env: &[(OsString, OsString)],
        lock: Lock,
    ) -> Result<(), Refused> {
        let cannot = |e| cannot_start(call, e);
        let (out, to_out) = std::io::pipe().map_err(cannot)?;
        let (err, to_err) = std::io::pipe().map_err(cannot)?;
        let args: Vec<&str> = words.iter().map(String::as_str).collect();
        let pid = spawn::start(&Program {
            path: &tool.program,
            args: &args,
            env,
            dir: Some(&crate::env::home()),
            fds: &[
                (to_out.as_fd(), 1),
                (to_err.as_fd(), 2),
                (lock.as_fd(), LOCK),
            ],
        })
        .map_err(cannot)?;
        // The tool alone has them now.
        drop((lock, to_out, to_err));
        self.started(key, pid);
        let (out, err) = (Output::read(out), Output::read(err));
        let (exit, stop) = self.ended(key, pid, false);
        if let Some(why) = stop {
            self.calls.stopped(call, &why);
            return Ok(());
        }
        let until = Instant::now() + LAST_WORDS;
        let ((out, a), (err, b)) = (out.all(until), err.all(until));
        let too_large = a + b > ANSWER;
        let ended = Ended {
            // As a shell says it.
            exit: match exit {
                Exit::Code(c) => c,
                Exit::Signal(s) => 128 + s,
            },
            sizes: (a, b),
            said: (!too_large).then_some((out, err)),
            too_large,
        };
        self.calls.ended(call, &ended);
        Ok(())
    }

    /// As the MCP process does it, with one server for one call. What it says to the call is the output, as it says it.
    fn agent_tool(
        &self,
        call: &Allowed,
        key: &Key,
        tool: &Tool,
        with: (&str, &Value),
        env: &[(OsString, OsString)],
        (lock, until): (Lock, i64),
    ) -> Result<(), Refused> {
        let server = Server::start(tool, env, lock).map_err(|e| cannot_start(call, e))?;
        self.started(key, server.pid);
        let result = if server.hello(|| steady() < until).is_some() {
            let params = json!({ "name": with.0, "arguments": with.1 });
            // From here on it counts as done.
            match server.ask(call.number(), "tools/call", params, || self.wanted(key)) {
                Some((size, line)) => {
                    let ended = Ended {
                        exit: line.as_ref().is_some_and(|l| has_failed(l)).into(),
                        sizes: (size, 0),
                        too_large: line.is_none(),
                        said: line.map(|l| (l, vec![])),
                    };
                    self.calls.ended(call, &ended);
                }
                None => self.calls.lost_sight(call),
            }
            Ok(())
        } else {
            let why = format!("{} did not get to this call", call.tool());
            Err(unavailable(why))
        };
        self.end_server(key, server);
        result
    }

    fn end_server(&self, key: &Key, server: Server) {
        // With its input closed it ends by itself.
        drop(server.to);
        self.ended(key, server.pid, true);
    }

    /// What each tool says to `initialize` and `tools/list`, as far as agents may see it. One that gives no answer is left out.
    ///
    /// Asked once for each version of the app, because it takes a server.
    pub fn offers(&self, lists: &Lists) -> Value {
        let ask = |name: &str| {
            let allowed = lists.agent_tools_of(name);
            let tool = self.tools.get(name).filter(|_| !allowed.is_empty())?;
            let Commands::Run(swaps) = journal::commands(&self.home) else {
                return None;
            };
            let known = self.offers.lock().unwrap().get(name).cloned();
            if let Some((_, offer)) = known.filter(|(of, _)| *of == swaps) {
                return Some(offer);
            }
            let lock = Lock::open(&self.home).ok().filter(Lock::try_shared)?;
            // Read under the lock. Before it, the answer could be out of date by now.
            let Commands::Run(swaps) = journal::commands(&self.home) else {
                return None;
            };
            let env = self.env(tool, None, swaps);
            let server = Server::start(tool, &env, lock).ok()?;
            let until = Instant::now() + AGENT_WAITS;
            let go_on = || Instant::now() < until;
            let result = |line: Line| -> Option<Value> {
                let mut line: Value = serde_json::from_slice(&line.1?).ok()?;
                Some(line["result"].take()).filter(Value::is_object)
            };
            let offer = (|| {
                let hello = result(server.hello(go_on)?)?;
                let mut list = result(server.ask("list", "tools/list", json!({}), go_on)?)?;
                let Value::Array(mut tools) = list["tools"].take() else {
                    return None;
                };
                tools.retain(|t| allowed.iter().any(|a| t["name"] == *a));
                Some(json!({ "initialize": hello, "tools": tools }))
            })();
            self.end_server(&Key::default(), server);
            let offer = offer?;
            let new = (swaps, offer.clone());
            self.offers.lock().unwrap().insert(name.into(), new);
            Some(offer)
        };
        let all = std::thread::scope(|s| {
            let ask = &ask;
            let each = self.tools.keys().map(|n| (n, s.spawn(move || ask(n))));
            let each: Vec<_> = each.collect();
            let done = each
                .into_iter()
                .filter_map(|(n, a)| Some((n.clone(), a.join().ok()??)));
            done.collect::<serde_json::Map<_, _>>()
        });
        Value::Object(all)
    }

    /// Somebody waits for the answer, or did until a moment ago.
    fn wanted(&self, key: &Key) -> bool {
        let now = self.now();
        let since = now.all.get(key).and_then(|r| r.unwanted);
        since.is_none_or(|s| s.elapsed() < AGENT_WAITS)
    }

    /// Nobody waits for this call any more. Whether it is ended: only one of the commands that wait.
    pub fn stop(&self, mac: &str, number: &str, why: &str) -> bool {
        let mut now = self.now();
        let key = (mac.to_string(), number.to_string());
        let Some(run) = now.all.get_mut(&key) else {
            return false;
        };
        run.unwanted.get_or_insert_with(Instant::now);
        stop_one(run, why)
    }

    /// Every one of a Mac that waits: it was removed, or has been away for too long.
    pub fn stop_all_of(&self, mac: &str, why: &str) {
        let mut now = self.now();
        for (_, run) in now.all.iter_mut().filter(|((m, _), _)| m == mac) {
            run.unwanted.get_or_insert_with(Instant::now);
            stop_one(run, why);
        }
    }

    /// No call is started from now on, and those that wait are ended, with `stopped` as the reason. Gives the others until `limit`, and says whether all are over.
    pub fn close(&self, why: Refused, stopped: &str, limit: Duration) -> bool {
        let mut now = self.now();
        for run in now.all.values_mut() {
            stop_one(run, stopped);
        }
        now.closed = Some(why);
        let busy = |n: &mut Now| !n.all.is_empty();
        let (now, _) = self.news.wait_timeout_while(now, limit, busy).unwrap();
        now.all.is_empty()
    }

    /// Calls are run again: the move was given up.
    pub fn open(&self) {
        self.now().closed = None;
    }
}

fn stop_one(run: &mut Run, why: &str) -> bool {
    if run.waits {
        run.stop.get_or_insert_with(|| (why.into(), Instant::now()));
        if let Some(pid) = run.pid {
            spawn::signal(pid, libc::SIGTERM);
        }
    }
    run.waits
}

/// When its tool has to have it, by [`steady`]: also while the Mac sleeps. The agent has given up by then.
fn until(call: &Allowed, came: i64) -> i64 {
    came + call.start_within() as i64 * 1000
}

fn key(call: &Allowed) -> Key {
    (call.mac().into(), call.number().into())
}

fn cannot_start(call: &Allowed, e: std::io::Error) -> Refused {
    unavailable(format!("{} cannot be started there: {e}", call.tool()))
}

/// One output of a command, read while it runs: a full pipe would hold it up.
struct Output {
    all: Arc<Mutex<(Vec<u8>, i64)>>,
    end: Receiver<()>,
}

impl Output {
    fn read(mut from: PipeReader) -> Output {
        let all = Arc::new(Mutex::new((vec![], 0)));
        let (tell, end) = channel();
        let to = all.clone();
        std::thread::spawn(move || {
            let mut part = vec![0; 1 << 16];
            loop {
                match from.read(&mut part) {
                    Ok(0) => break,
                    Ok(n) => {
                        let (kept, size) = &mut *to.lock().unwrap();
                        *size += n as i64;
                        // Read on, so that the command can end, and keep no more than can be sent.
                        if *size <= ANSWER {
                            kept.extend_from_slice(&part[..n]);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            let _ = tell.send(());
        });
        Output { all, end }
    }

    /// What it was, and how long. To be asked once the command has ended.
    fn all(self, until: Instant) -> (Vec<u8>, i64) {
        let _ = self
            .end
            .recv_timeout(until.saturating_duration_since(Instant::now()));
        std::mem::take(&mut *self.all.lock().unwrap())
    }
}

/// A tool's MCP server, for one call.
struct Server {
    pid: i32,
    /// Lines on their way to its input, which is closed after the last one.
    to: Sender<Vec<u8>>,
    from: Receiver<Line>,
}

impl Server {
    fn start(tool: &Tool, env: &[(OsString, OsString)], lock: Lock) -> std::io::Result<Server> {
        let (input, mut to_it) = std::io::pipe()?;
        let (from, output) = std::io::pipe()?;
        let pid = spawn::start(&Program {
            path: &tool.program,
            args: &["mcp"],
            env,
            dir: Some(&crate::env::home()),
            fds: &[
                (input.as_fd(), 0),
                (output.as_fd(), 1),
                (lock.as_fd(), LOCK),
            ],
        })?;
        let (to, all) = channel::<Vec<u8>>();
        // Apart, or a server that does not read would hold up its caller for good. It ends when the server has.
        std::thread::spawn(move || all.iter().all(|l| to_it.write_all(&l).is_ok()));
        let from = lines(from);
        Ok(Server { pid, to, from })
    }

    fn say(&self, v: Value) {
        let _ = self.to.send(format!("{v}\n").into_bytes());
    }

    /// What it says to a request. `None` if it ends first, or once `go_on` says no.
    fn ask(&self, id: &str, method: &str, params: Value, go_on: impl Fn() -> bool) -> Option<Line> {
        self.say(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        while go_on() {
            let (size, line) = match self.from.recv_timeout(Duration::from_millis(50)) {
                Ok(line) => line,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return None,
            };
            // Too large to be read. Nothing else that a server says is that large.
            let Some(line) = line else {
                return Some((size, None));
            };
            let m: Value = serde_json::from_slice(&line).unwrap_or_default();
            if m["method"].is_null() {
                if m["id"] == id {
                    return Some((size, Some(line)));
                }
            } else if !m["id"].is_null() {
                let no = json!({ "code": -32601, "message": "not passed on" });
                self.say(json!({ "jsonrpc": "2.0", "id": m["id"], "error": no }));
            }
        }
        None
    }

    /// Before anything else.
    fn hello(&self, go_on: impl Fn() -> bool) -> Option<Line> {
        let me = json!({ "name": "millryte", "version": crate::version() });
        let with = json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": me });
        let said = self.ask("hello", "initialize", with, go_on)?;
        self.say(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        Some(said)
    }
}

/// The tool ran, and says that it did not work.
fn has_failed(reply: &[u8]) -> bool {
    let reply: Value = serde_json::from_slice(reply).unwrap_or_default();
    !reply["error"].is_null() || reply["result"]["isError"] == true
}

/// Its size, and the line itself unless it is too large to be sent.
type Line = (i64, Option<Vec<u8>>);

/// The lines of a server. Half a line at its end is none.
fn lines(from: PipeReader) -> Receiver<Line> {
    let (send, all) = channel();
    std::thread::spawn(move || {
        let mut from = BufReader::new(from);
        let (mut line, mut size) = (vec![], 0);
        loop {
            let part = match from.fill_buf() {
                Ok([]) => return,
                Ok(part) => part,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return,
            };
            let end = part.iter().position(|b| *b == b'\n');
            let part = &part[..end.unwrap_or(part.len())];
            size += part.len() as i64;
            if size <= ANSWER {
                line.extend_from_slice(part);
            }
            let read = part.len() + usize::from(end.is_some());
            from.consume(read);
            if end.is_some() {
                let whole = std::mem::take(&mut line);
                if send
                    .send((size, (size <= ANSWER).then_some(whole)))
                    .is_err()
                {
                    return;
                }
                size = 0;
            }
        }
    });
    all
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::calls::Became;
    use super::super::check::{Approved, Check, Mac};
    use super::super::list::Lists;
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const LAPTOP: &str = "3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a";
    const TOWER: &str = "c01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01d";
    const LONG: Duration = Duration::from_secs(20);

    /// Plays the Floor. The text of `floor say` and of `floor_say` is what it does, as a line of shell. `floor inbox` runs the file
    /// `inbox`. Each start leaves a line in `starts`.
    ///
    /// Its loops end with `kill -0 $PPID` once the test is gone. Otherwise they would go on after a run that was cut off.
    const TOOL: &str = r#"#!/bin/sh
cd "$PLACE"; echo x >> starts
case $1 in
  inbox) . ./inbox ;;
  mcp)
    while read -r line; do
      case $line in
        *'"initialize"'*) echo x >> hellos; [ -e mute ] && exit 1
          echo '{"jsonrpc":"2.0","method":"notifications/message"}'
          echo '{"jsonrpc":"2.0","id":"hello","result":{}}' ;;
        *tools/list*) cat list ;;
        *tools/call*) echo "$line" > asked; . ./call ;;
      esac
    done ;;
  *) for last; do :; done; eval "$last" ;;
esac
"#;

    struct All;
    impl Approved for All {
        fn while_approved<T>(&self, _: &str, f: impl FnOnce(&Mac) -> T) -> Option<T> {
            Some(f(&Mac {
                name: "Laptop".into(),
                sign_off: false,
            }))
        }
    }

    /// Its tool is the one above, in the folder.
    pub(in crate::across) fn runner() -> (tempfile::TempDir, Runner) {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("floor");
        std::fs::write(&program, TOOL).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let place = dir.path().to_str().unwrap().to_string();
        let tool = Tool {
            program,
            env: [("PLACE".into(), place)].into(),
        };
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let calls = Arc::new(Calls::open(&home).unwrap());
        let r = Runner::new(home, [("floor".into(), tool)].into(), calls);
        (dir, r)
    }

    struct Place {
        dir: tempfile::TempDir,
        r: Runner,
        _in_time: Arc<()>,
    }

    /// Ends the tests when one takes too long. A call that is never given up would otherwise hold them up for good.
    pub(in crate::across) fn in_time() -> Arc<()> {
        let test = Arc::new(());
        let (still, start) = (Arc::downgrade(&test), Instant::now());
        let name = std::thread::current().name().unwrap_or_default().to_owned();
        std::thread::spawn(move || {
            while still.upgrade().is_some() {
                if start.elapsed() > LONG * 3 {
                    crate::tell!("test {name} ... FAILED\nit took too long");
                    std::process::abort();
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        test
    }

    fn number(n: u32) -> String {
        format!("{n:032x}")
    }

    impl Place {
        fn new() -> Place {
            let (dir, r) = runner();
            Place {
                dir,
                r,
                _in_time: in_time(),
            }
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.dir.path().join(name), text).unwrap();
        }
        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
        }
        fn starts(&self) -> usize {
            self.read("starts").lines().count()
        }

        fn note(&self, n: u32, mut call: Value) -> Result<Allowed, No> {
            for (k, v) in [
                ("number", json!(number(n))),
                ("tool", json!("floor")),
                ("from", json!({ "project": "bakery" })),
            ] {
                call[k] = v;
            }
            if call["start_within"].is_null() {
                call["start_within"] = json!(20);
            }
            let check = Check {
                lists: Lists::built_in(),
                me: TOWER,
                macs: &All,
            };
            let line = json!({ "call": call }).to_string();
            check.call(LAPTOP, line.as_bytes(), |a| self.r.note(a))
        }
        fn say(&self, n: u32, does: &str) -> Allowed {
            let call = json!({ "kind": "command", "command": "say", "args": [["", does]] });
            self.note(n, call).unwrap()
        }
        fn inbox(&self, n: u32) -> Allowed {
            let call = json!({ "kind": "command", "command": "inbox", "args": [["--wait"]] });
            self.note(n, call).unwrap()
        }
        fn tool(&self, n: u32) -> Allowed {
            let arguments = json!({ "body": "ein \"Brot\"" });
            let call = json!({ "kind": "tool", "command": "floor_say", "arguments": arguments });
            self.note(n, call).unwrap()
        }
        fn became(&self, n: u32) -> Became {
            self.r
                .calls
                .became(LAPTOP, &number(n), None, Duration::ZERO)
        }
        /// Standard output, once it has ended with 0.
        fn out(&self, n: u32) -> String {
            match self.became(n) {
                Became::Ended(Ended {
                    exit: 0,
                    said: Some((out, _)),
                    ..
                }) => String::from_utf8(out).unwrap(),
                other => panic!("{other:?}"),
            }
        }
        fn until(&self, what: impl Fn(&Place) -> bool) {
            let start = Instant::now();
            while !what(self) {
                assert!(start.elapsed() < LONG);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        fn lock_is_free(&self) -> bool {
            Lock::open(&self.r.home).unwrap().try_alone().is_ok()
        }
        /// As while an update goes on.
        fn updating(&self, yes: bool) {
            let at = self.r.home.join("journal.json");
            if yes {
                std::fs::write(at, "not to be read").unwrap();
            } else {
                std::fs::remove_file(at).unwrap();
            }
        }
    }

    #[test]
    fn a_command_gives_what_it_says_and_how_it_ends() {
        let p = Place::new();
        let c = p.say(1, r"printf 'a\0b\377'; echo why >&2; exit 7");
        p.r.run(&c, steady()).unwrap();
        let ended = Ended {
            exit: 7,
            sizes: (4, 4),
            said: Some((b"a\0b\xff".to_vec(), b"why\n".to_vec())),
            too_large: false,
        };
        assert_eq!(p.became(1), Became::Ended(ended));
        p.r.run(&p.say(2, "kill -9 $$"), steady()).unwrap();
        assert!(matches!(p.became(2), Became::Ended(e) if e.exit == 137));
        assert_eq!(p.starts(), 2);
        assert!(p.lock_is_free());
    }

    #[test]
    fn a_tool_is_told_who_calls_and_holds_the_lock() {
        let p = Place::new();
        let show =
            "echo $MILLRYTE_CALLER; echo $MILLRYTE_LOCK_FD $MILLRYTE_SWAPS; echo hold > held; \
                    while [ -e held ] && kill -0 $PPID; do sleep 0.02; done; read x || echo no input";
        let c = p.say(1, show);
        std::thread::scope(|s| {
            s.spawn(|| p.r.run(&c, steady()).unwrap());
            p.until(|p| !p.read("held").is_empty());
            assert!(!p.lock_is_free());
            std::fs::remove_file(p.dir.path().join("held")).unwrap();
        });
        let out = p.out(1);
        let all: Vec<_> = out.lines().collect();
        let caller: Value = serde_json::from_str(all[0]).unwrap();
        assert_eq!(caller["mac"], LAPTOP);
        assert_eq!(caller["project"], "bakery");
        assert_eq!(caller["call"], number(1));
        assert_eq!(all[1..], ["3 0", "no input"]);
    }

    #[test]
    fn during_an_update_it_waits_and_then_nothing_was_done() {
        let p = Place::new();
        p.updating(true);
        let c = p.say(1, "echo a");
        let late = p.say(2, "echo a");
        std::thread::scope(|s| {
            let runs = s.spawn(|| p.r.run(&c, steady()));
            // Its line came 20 seconds ago.
            let no = p.r.run(&late, steady() - 20_000).unwrap_err();
            assert_eq!(no.code, Code::Updating);
            std::thread::sleep(Duration::from_millis(300));
            assert!(!runs.is_finished());
            assert_eq!(p.starts(), 0);
            p.updating(false);
            runs.join().unwrap().unwrap();
        });
        assert_eq!(p.out(1), "a\n");
        assert_eq!((p.became(2), p.starts()), (Became::Never, 1));
        // The updater has the lock.
        let alone = Lock::open(&p.r.home).unwrap().try_alone().unwrap();
        let c = p.say(3, "echo a");
        assert_eq!(
            p.r.run(&c, steady() - 20_000).unwrap_err().code,
            Code::Updating
        );
        drop(alone);
    }

    /// macOS starts no program with that much.
    #[test]
    fn a_call_with_too_many_words_has_done_nothing() {
        let p = Place::new();
        let mut all = vec![json!(["--json"]); 90_000];
        all.push(json!(["", "echo a"]));
        let call = json!({ "kind": "command", "command": "say", "args": all });
        let c = p.note(1, call).unwrap();
        assert_eq!(p.r.run(&c, steady()).unwrap_err().code, Code::Unavailable);
        assert_eq!((p.became(1), p.starts()), (Became::Never, 0));
    }

    #[test]
    fn a_tool_that_is_not_there_has_done_nothing() {
        let p = Place::new();
        let c = p.say(1, "echo a");
        std::fs::remove_file(p.dir.path().join("floor")).unwrap();
        assert_eq!(p.r.run(&c, steady()).unwrap_err().code, Code::Unavailable);
        assert_eq!(p.became(1), Became::Never);
        assert!(p.lock_is_free());
    }

    #[test]
    fn only_a_command_that_waits_is_ended() {
        let p = Place::new();
        // It does not listen to SIGTERM, and is gone within five seconds.
        p.write(
            "inbox",
            "trap '' TERM; echo $$ > pid; while kill -0 $PPID; do sleep 0.1; done",
        );
        let (waits, other) = (p.inbox(1), p.say(2, "echo $$ > other; sleep 1; echo done"));
        std::thread::scope(|s| {
            s.spawn(|| p.r.run(&waits, steady()).unwrap());
            s.spawn(|| p.r.run(&other, steady()).unwrap());
            p.until(|p| !p.read("pid").is_empty() && !p.read("other").is_empty());
            let start = Instant::now();
            assert!(!p.r.stop(LAPTOP, &number(2), "gone"));
            assert!(!p.r.stop(TOWER, &number(1), "gone"), "another Mac's");
            assert!(p.r.stop(LAPTOP, &number(1), "gone"));
            p.until(|p| p.became(1) != Became::Running);
            assert!(start.elapsed() < Duration::from_secs(5));
        });
        assert_eq!(p.became(1), Became::Stopped("gone".into()));
        assert_eq!(p.out(2), "done\n");
        assert!(!p.r.stop(LAPTOP, &number(1), "gone"), "it is over");
    }

    #[test]
    fn a_stop_right_behind_the_call_is_not_lost() {
        let p = Place::new();
        p.write("inbox", "sleep 60");
        let c = p.inbox(1);
        assert!(p.r.stop(LAPTOP, &number(1), "gone"));
        p.r.run(&c, steady()).unwrap_err();
        assert_eq!((p.became(1), p.starts()), (Became::Never, 0));
    }

    #[test]
    fn on_closing_those_that_wait_are_ended_and_nothing_new_is_run() {
        let p = Place::new();
        p.write("inbox", "echo $$ > pid; exec sleep 60");
        let (waits, other) = (p.inbox(1), p.say(2, "echo a > other; sleep 1; echo done"));
        let moving = || Refused::new(Code::Moving, "The records are being moved");
        std::thread::scope(|s| {
            s.spawn(|| p.r.run(&waits, steady()).unwrap());
            s.spawn(|| p.r.run(&other, steady()).unwrap());
            p.until(|p| !p.read("pid").is_empty() && !p.read("other").is_empty());
            assert!(!p.r.close(moving(), "moved", Duration::from_millis(10)));
            assert!(p.r.close(moving(), "moved", LONG));
        });
        assert_eq!(p.became(1), Became::Stopped("moved".into()));
        assert_eq!(p.out(2), "done\n");
        let call = json!({ "kind": "command", "command": "say", "args": [["", "echo b"]] });
        assert_eq!(p.note(3, call.clone()).unwrap_err(), No::Refused(moving()));
        // It was not even noted.
        p.r.open();
        assert!(p.note(3, call).is_ok());
    }

    #[test]
    fn an_agent_tool_answers_as_its_server_does() {
        let p = Place::new();
        let reply = format!(
            r#"{{"jsonrpc":"2.0","id":"{}","result":{{"a":1}}}}"#,
            number(1)
        );
        let ask = r#"{"jsonrpc":"2.0","id":7,"method":"sampling/createMessage"}"#;
        p.write(
            "call",
            &format!(
                r#"echo '{ask}'; read -r no; echo "$no" > no; echo '{{"id":"old","result":{{}}}}'; echo '{reply}'"#
            ),
        );
        p.r.run(&p.tool(1), steady()).unwrap();
        assert_eq!(p.out(1), reply);
        let asked: Value = serde_json::from_str(&p.read("asked")).unwrap();
        let params = json!({ "name": "floor_say", "arguments": { "body": "ein \"Brot\"" } });
        assert_eq!(asked["params"], params);
        assert!(p.read("no").contains("-32601"));
        assert!(p.lock_is_free());
    }

    #[test]
    fn a_server_that_ends_early_has_done_nothing_and_one_that_ends_late_perhaps() {
        let p = Place::new();
        p.write("call", "exit 0");
        p.r.run(&p.tool(1), steady()).unwrap();
        assert_eq!(p.became(1), Became::Unknown);
        p.write("mute", "");
        let no = p.r.run(&p.tool(2), steady()).unwrap_err();
        assert_eq!((no.code, p.became(2)), (Code::Unavailable, Became::Never));
        assert_eq!(p.read("asked").lines().count(), 1);
    }

    #[test]
    fn a_tool_that_says_no_has_ended_with_1() {
        let p = Place::new();
        for (n, reply) in [
            (1, r#""result":{"isError":true}"#),
            (2, r#""error":{"code":1}"#),
        ] {
            p.write(
                "call",
                &format!(r#"echo '{{"id":"{}",{reply}}}'"#, number(n)),
            );
            p.r.run(&p.tool(n), steady()).unwrap();
            assert!(
                matches!(p.became(n), Became::Ended(e) if e.exit == 1),
                "{n}"
            );
        }
    }

    #[test]
    fn agents_are_offered_what_is_on_the_list_and_it_is_asked_once() {
        let p = Place::new();
        let tools = json!([{ "name": "floor_say", "x": 1 }, { "name": "floor_close" }]);
        let list = json!({ "id": "list", "result": { "tools": tools } });
        p.write("list", &format!("{list}\n"));
        let want =
            json!({ "floor": { "initialize": {}, "tools": [{ "name": "floor_say", "x": 1 }] } });
        assert_eq!(p.r.offers(Lists::built_in()), want);
        assert_eq!(p.r.offers(Lists::built_in()), want);
        assert_eq!(p.starts(), 1);
        assert!(p.lock_is_free());
        // Not while an update goes on, and never something from before it.
        p.updating(true);
        assert_eq!(p.r.offers(Lists::built_in()), json!({}));
        let p = Place::new();
        p.write("mute", "");
        assert_eq!(p.r.offers(Lists::built_in()), json!({}));
    }

    #[test]
    fn an_output_that_is_too_large_is_not_kept_and_the_command_still_ends() {
        let p = Place::new();
        let c = p.say(
            1,
            "head -c 40000000 /dev/zero; head -c 40000000 /dev/zero >&2",
        );
        p.r.run(&c, steady()).unwrap();
        let ended = Ended {
            exit: 0,
            sizes: (40_000_000, 40_000_000),
            said: None,
            too_large: true,
        };
        assert_eq!(p.became(1), Became::Ended(ended));
    }

    #[test]
    fn a_program_that_is_left_behind_does_not_hold_up_the_answer() {
        let p = Place::new();
        // It has the pipe, and not the lock, as a tool must see to.
        let c = p.say(1, "echo a; sleep 25 3>&- & exit 0");
        let start = Instant::now();
        p.r.run(&c, steady()).unwrap();
        assert!(start.elapsed() < Duration::from_secs(20));
        assert_eq!(p.out(1), "a\n");
        assert!(p.lock_is_free());
    }
}
