//! Starts the tool for a call of another Mac, notes what came of it, and ends one that waits when nobody listens any more.
//!
//! It takes only an [`Allowed`], which only the check can make, and the tool gets exactly those words. As for the launcher, a tool is
//! started only with the shared lock and while no update goes on. The tool alone holds the lock from then on.

use super::calls::{steady, Calls, No, PIECE};
use super::check::{Allowed, Code, Refused, What};
use super::folder::Folders;
use super::left::{self, Process};
use super::list::Lists;
use super::reply::{Reader, Reply};
use crate::spawn::{self, Exit, Program};
use crate::update::journal::{self, Commands};
use crate::update::lock::{self, Lock};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{BufRead, BufReader, PipeReader, Read, Write};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// What a server may say to `tools/list`, which is held here as a whole.
const LIST: usize = 1 << 20;
/// Until one that was asked to end is killed. It has to be gone within five seconds.
const TO_END: Duration = Duration::from_secs(3);
/// For what a program that has ended left in its pipe. One that it left behind can hold the pipe open for good.
const LAST_WORDS: Duration = Duration::from_secs(2);
/// What a server gets to end by itself once its input is closed, and then to end when it is asked to.
const SERVER: (Duration, Duration) = (Duration::from_secs(5), Duration::from_secs(2));
/// How long an agent waits for one of its tools. Also how long one goes on for nobody.
const AGENT_WAITS: Duration = Duration::from_secs(45);

/// How many calls run at once, for one Mac and for all: those that wait for messages, which can take hours, and the others.
const WAITING: (usize, usize) = (200, 600);
const OTHERS: (usize, usize) = (50, 150);
/// How many files this app may have open. macOS gives it 256. A command that waits takes three on the Mac with the records.
const FILES: libc::rlim_t = 8192;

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
    /// Every call has one.
    pub folders: Folders,
    now: Mutex<Now>,
    /// What each tool offers to agents, and after how many swaps it said so.
    offers: Mutex<BTreeMap<String, (u64, Value)>>,
    /// A call is over.
    news: Condvar,
    /// This Mac has joined another one. An answer from before can still be in the store.
    silent: AtomicBool,
    /// What an app before this one left waiting, and what could not be ended.
    /// `None` if that is not known.
    left: Mutex<Option<Vec<Process>>>,
    waiting: (usize, usize),
    others: (usize, usize),
    /// How long an agent tool goes on for nobody.
    agent_waits: Duration,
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
    /// **Ends what an app before this one left waiting, and returns once it is gone.** Nobody may be answered before that: what one of those
    /// took until then is given out again, and what it took after an answer would be lost. That can take five seconds.
    pub fn new(home: PathBuf, tools: BTreeMap<String, Tool>, calls: Arc<Calls>) -> Runner {
        room_for_files();
        let left = end_what_is_left(&tools, &calls);
        let r = Runner {
            folders: Folders::new(&home),
            home,
            tools,
            calls,
            now: Mutex::default(),
            offers: Mutex::default(),
            news: Condvar::new(),
            silent: AtomicBool::new(false),
            left: Mutex::new(left),
            waiting: WAITING,
            others: OTHERS,
            agent_waits: AGENT_WAITS,
        };
        r.tidy();
        r
    }

    /// Deletes the folders that an app before this one has left. One whose tool still runs stays until that has ended, so this is to be
    /// called again and again. If nobody knows which those are, all stay.
    pub fn tidy(&self) {
        let Ok(left) = self.calls.folders_left() else {
            return;
        };
        let run = left.into_iter().filter(|(tool, _)| tool.runs());
        self.folders.tidy(&run.map(|(_, folder)| folder).collect());
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap()
    }

    /// For the check, in its last step. From here on the call can be stopped, so that a `stop` right behind it is not lost.
    pub fn note(&self, call: &Allowed) -> Result<Vec<String>, No> {
        let mut now = self.now();
        if let Some(why) = now.closed.clone().or_else(|| self.no_room(&now, call)) {
            // A call that has run is never told that nothing was done.
            return Err(self.calls.known(call)?.unwrap_or(No::Refused(why)));
        }
        let lost = self.calls.note(call)?;
        let run = Run {
            waits: call.waits(),
            ..Run::default()
        };
        now.all.insert(key(call), run);
        Ok(lost)
    }

    /// Why this call cannot be taken now.
    fn no_room(&self, now: &Now, call: &Allowed) -> Option<Refused> {
        let waits = call.waits();
        if waits {
            let mut left = self.left.lock().unwrap();
            if let Some(left) = left.as_mut() {
                left.retain(Process::runs);
            }
            if left.as_ref().is_none_or(|l| !l.is_empty()) {
                let why = "A command from before Millryte was started again may still be there and could take the messages";
                return Some(unavailable(why));
            }
        }
        if self.calls.full(call.mac()).unwrap_or(true) {
            let why = "Too many answers for this Mac are kept there that nobody has fetched. The oldest goes 24 hours after it came";
            return Some(unavailable(why));
        }
        let (of_one, of_all) = if waits { self.waiting } else { self.others };
        let all = || now.all.iter().filter(|(_, r)| r.waits == waits);
        let its = all().filter(|((mac, _), _)| mac == call.mac()).count();
        let what = if waits { "commands that wait" } else { "calls" };
        if its >= of_one {
            let why = format!(
                "{its} {what} from this Mac are running there already, and that is the most"
            );
            return Some(unavailable(why));
        }
        let n = all().count();
        (n >= of_all).then(|| {
            unavailable(format!(
                "{n} {what} are running there already, and that is the most"
            ))
        })
    }

    /// For a call that was noted and that nobody can run.
    pub fn give_up(&self, call: &Allowed) {
        self.calls.given_up(call);
        self.now().all.remove(&key(call));
        self.news.notify_all();
    }

    /// Runs a call that was noted, and returns when its tool has ended. **What came of it is in the store**, for an agent tool already
    /// before that, and also after a refusal: such a number is `never`. `came` is when its line arrived, by [`steady`]. `caller` says who calls,
    /// for the tool. It is asked when nothing is waited for any more.
    pub fn run(
        &self,
        call: &Allowed,
        came: i64,
        caller: impl FnOnce() -> Result<String, Refused>,
    ) -> Result<(), Refused> {
        let key = key(call);
        let done = self.start(call, &key, came, caller);
        if done.is_err() {
            self.give_up(call);
        }
        self.now().all.remove(&key);
        self.news.notify_all();
        done
    }

    /// A change on a page that was noted. It is for a server that runs already, so `says` does the rest, with the shared lock held. That has to
    /// call what it is given **directly before the first byte goes to the tool**, may say nothing after an error of it, and gives an error itself
    /// only if the tool has got nothing. What came of it is for `says` to write down.
    pub(super) fn change<T>(
        &self,
        call: &Allowed,
        came: i64,
        says: impl FnOnce(&dyn Fn() -> Result<(), Refused>) -> Result<T, Refused>,
    ) -> Result<T, Refused> {
        let key = key(call);
        // In one step with the look whether anybody still waits: after a `stop` it begins no more.
        let begins = || {
            let now = self.now();
            may_start(&now, &key)?;
            self.calls.begins(call)
        };
        let done = self.wait(call, &key, came).and_then(|(lock, _)| {
            let done = says(&begins);
            drop(lock);
            done
        });
        if done.is_err() {
            self.calls.given_up(call);
        }
        self.now().all.remove(&key);
        self.news.notify_all();
        done
    }

    /// An error means that no tool has got the call.
    fn start(
        &self,
        call: &Allowed,
        key: &Key,
        came: i64,
        caller: impl FnOnce() -> Result<String, Refused>,
    ) -> Result<(), Refused> {
        let name = call.tool();
        let no_tool = || unavailable(format!("{name} is not in Millryte there"));
        let tool = self.tools.get(name).ok_or_else(no_tool)?;
        let (lock, swaps) = self.wait(call, key, came)?;
        let env = self.env(tool, Some((call, &caller()?)), swaps);
        match call.what() {
            What::Command(words) => self.command(call, key, tool, words, &env, lock),
            What::AgentTool { name, arguments } => {
                let until = until(call, came);
                self.agent_tool(call, key, tool, (name, arguments), &env, (lock, until))
            }
            What::Page(..) => Err(unavailable("A change on a page starts no program")),
        }
    }

    /// Steps 1 to 4 of the launcher. The shared lock, and how often the app had been swapped when it was taken.
    fn wait(&self, call: &Allowed, key: &Key, came: i64) -> Result<(Lock, u64), Refused> {
        let cannot = |e| unavailable(format!("The lock of Millryte cannot be opened there: {e}"));
        let lock = Lock::open(&self.home).map_err(cannot)?;
        let until = until(call, came);
        loop {
            may_start(&self.now(), key)?;
            if steady() >= until {
                return Err(updating());
            }
            // Not even a try while the journal says no.
            if matches!(journal::commands(&self.home), Commands::Run(_)) {
                if let Some(swaps) = self.try_lock(&lock) {
                    return Ok((lock, swaps));
                }
            }
            std::thread::sleep(lock::TRY);
        }
    }

    /// The journal is read under the lock. What it said before that could be out of date by now.
    fn try_lock(&self, lock: &Lock) -> Option<u64> {
        if !lock.try_shared() {
            return None;
        }
        match journal::commands(&self.home) {
            Commands::Run(swaps) => Some(swaps),
            Commands::Wait => {
                lock.unlock();
                None
            }
        }
    }

    /// `call`: with who calls, as JSON.
    fn env(
        &self,
        tool: &Tool,
        call: Option<(&Allowed, &str)>,
        swaps: u64,
    ) -> Vec<(OsString, OsString)> {
        let path = crate::env::known_path()
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default();
        let mut extra = tool.env.clone();
        extra.insert(lock::FD.into(), LOCK.to_string());
        extra.insert("MILLRYTE_SWAPS".into(), swaps.to_string());
        if let Some((_, caller)) = call {
            extra.insert("MILLRYTE_CALLER".into(), caller.into());
        }
        let mut all = crate::env::for_tool(std::env::vars_os(), &path, &extra);
        if let Some(folder) = call.and_then(|(call, _)| call.folder()) {
            // It works in a folder that has nothing of the user's. By this one it finds its store, and `gh` and `git` their settings and
            // sign-ins. launchd does not promise it.
            all.retain(|(k, _)| k != "HOME" && k != "PWD");
            all.push(("HOME".into(), crate::env::home().into()));
            all.push(("PWD".into(), folder.into()));
        }
        all
    }

    /// Notes a tool that was started paused, and lets it begin. So there is none that began and is not known: one that an app leaves
    /// behind is found by the next one.
    fn begin(&self, call: &Allowed, key: &Key, pid: i32) -> Result<(), Refused> {
        let none = || unavailable(format!("{} ended before it began", call.tool()));
        let noted = Process::of(pid)
            .ok_or_else(none)
            .and_then(|p| self.calls.started(call, &p));
        if noted.is_err() {
            spawn::signal(pid, libc::SIGKILL);
            spawn::reap(pid);
            return noted;
        }
        self.started(key, pid);
        spawn::signal(pid, libc::SIGCONT);
        Ok(())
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
        let look = move || {
            spawn::wait_until_ended(pid);
            let _ = tell.send(());
        };
        let looks = thread(look).is_ok();
        let since = Instant::now();
        let mut asked = false;
        let runs = || {
            if looks {
                return over.recv_timeout(Duration::from_millis(200))
                    == Err(RecvTimeoutError::Timeout);
            }
            std::thread::sleep(Duration::from_millis(50));
            !spawn::has_ended(pid)
        };
        while runs() {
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
        let dir = folder_of(call)?;
        let (out, to_out) = std::io::pipe().map_err(cannot)?;
        let (err, to_err) = std::io::pipe().map_err(cannot)?;
        // Before the tool is there: without a thread for them, nothing was done.
        let says = |out| Says::of(&self.calls, key, out);
        let out = Output::read(out, says(0)).map_err(cannot)?;
        let err = Output::read(err, says(1)).map_err(cannot)?;
        let args: Vec<&str> = words.iter().map(String::as_str).collect();
        let input = call.stdin().map(File::open).transpose().map_err(cannot)?;
        let mut fds = vec![
            (to_out.as_fd(), 1),
            (to_err.as_fd(), 2),
            (lock.as_fd(), LOCK),
        ];
        fds.extend(input.as_ref().map(|f| (f.as_fd(), 0)));
        let pid = spawn::start_paused(&Program {
            path: &tool.program,
            args: &args,
            env,
            dir: Some(dir),
            fds: &fds,
        })
        .map_err(cannot)?;
        // The tool alone has them now.
        drop((lock, to_out, to_err));
        self.begin(call, key, pid)?;
        let (exit, stop) = self.ended(key, pid, false);
        if let Some(why) = stop {
            self.calls.stopped(call, &why);
            return Ok(());
        }
        let until = Instant::now() + LAST_WORDS;
        let ((out, a), (err, b)) = (out.all(until), err.all(until));
        let exit = match exit {
            Exit::Code(c) => c,
            // As a shell says it.
            Exit::Signal(s) => 128 + s,
        };
        self.calls.ended(call, exit, (a, b), [&out, &err]);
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
        let says = Says::of(&self.calls, key, 0);
        let dir = folder_of(call)?;
        let server = Server::start(tool, (env, dir), lock, spawn::start_paused, says)
            .map_err(|e| cannot_start(call, e))?;
        self.begin(call, key, server.pid)?;
        let result = if server.hello(|| steady() < until).is_some() {
            let params = json!({ "name": with.0, "arguments": with.1 });
            // From here on it counts as done.
            match server.ask(call.number(), "tools/call", params, || self.wanted(key)) {
                Some(line) => {
                    let exit = line.reply.failed().into();
                    let sizes = (line.size, 0);
                    self.calls.ended(call, exit, sizes, [&line.last, &[]]);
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
            let home = crate::env::home();
            let server =
                Server::start(tool, (&env, &home), lock, spawn::start, Says::here()).ok()?;
            let until = Instant::now() + AGENT_WAITS;
            let go_on = || Instant::now() < until;
            let result = |line: Line| -> Option<Value> {
                let mut line: Value = serde_json::from_slice(&line.last).ok()?;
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
            // One without a thread is left out.
            let new = || std::thread::Builder::new();
            let each = self
                .tools
                .keys()
                .filter_map(|n| Some((n, new().spawn_scoped(s, move || ask(n)).ok()?)));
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
        since.is_none_or(|s| s.elapsed() < self.agent_waits)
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

    pub fn give_answers(&self, yes: bool) {
        self.silent.store(!yes, SeqCst);
    }
    pub fn gives_answers(&self) -> bool {
        !self.silent.load(SeqCst)
    }

    /// Calls are run again: the move was given up.
    pub fn open(&self) {
        self.now().closed = None;
    }
}

/// `std::thread::spawn` would end the whole app if macOS gives no thread.
fn thread(f: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new().spawn(f).map(|_| ())
}

/// Also on a joined Mac, which has a connection for each command that waits.
pub(super) fn room_for_files() {
    let mut l: libc::rlimit = unsafe { std::mem::zeroed() };
    let known = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) } == 0;
    if known && l.rlim_cur < FILES {
        l.rlim_cur = FILES.min(l.rlim_max);
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &l) } != 0 {
            let e = std::io::Error::last_os_error();
            crate::tell!(
                "millryte: This app may not open more files: {e}. Few calls can run at once."
            );
        }
    }
}

/// Gives what still runs after that and could take messages. `None` if nobody knows.
fn end_what_is_left(tools: &BTreeMap<String, Tool>, calls: &Calls) -> Option<Vec<Process>> {
    let known = calls.left().inspect_err(|e| {
        crate::tell!(
            "millryte: What was left running is not known: {e}. No command from another Mac can wait."
        );
    });
    let all = known.ok()?;
    let noted: Vec<Process> = all.iter().map(|(p, _)| p.clone()).collect();
    let ours: Vec<&Path> = tools.values().map(|t| &*t.program).collect();
    // Paused, they would not see SIGTERM.
    for p in left::never_began(&ours, &noted) {
        spawn::signal(p.pid, libc::SIGKILL);
    }
    // The others run to their end, as when a Mac is gone. The app can have ended just before it let one begin.
    for (p, _) in all.iter().filter(|(p, waits)| !waits && p.runs()) {
        spawn::signal(p.pid, libc::SIGCONT);
    }
    let wait = all.into_iter().filter(|(_, waits)| *waits);
    let left = left::end(wait.map(|(p, _)| p).collect(), TO_END);
    for p in noted.iter().filter(|p| !p.runs()) {
        if let Err(e) = calls.gone(p) {
            crate::tell!(
                "millryte: The end of {} cannot be written down: {e}",
                p.program
            );
        }
    }
    for p in &left {
        crate::tell!(
            "millryte: {} (pid {}) is from before this start, and cannot be ended. No command from another Mac can wait until it is gone.",
            p.program, p.pid
        );
    }
    Some(left)
}

/// Or why this call is not started any more.
fn may_start(now: &Now, key: &Key) -> Result<(), Refused> {
    if let Some(why) = &now.closed {
        return Err(why.clone());
    }
    if now.all.get(key).is_some_and(|r| r.unwanted.is_some()) {
        return Err(unavailable("Nobody waits for this call any more"));
    }
    Ok(())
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

/// Where its tool works. Never the folder of this app: a change on a page has none, and is not run as a command.
fn folder_of(call: &Allowed) -> Result<&Path, Refused> {
    call.folder()
        .ok_or_else(|| unavailable(format!("{} has no folder to work in there", call.tool())))
}

fn cannot_start(call: &Allowed, e: std::io::Error) -> Refused {
    unavailable(format!("{} cannot be started there: {e}", call.tool()))
}

/// What one output says, on its way to the store. A piece goes there when it is full, and only the last one is here.
struct Says {
    /// `None` for what belongs to no call. Then up to [`LIST`] is here.
    to: Option<(Arc<Calls>, Key, i64)>,
    /// Pieces that are full.
    n: i64,
    last: Vec<u8>,
    size: i64,
}

impl Says {
    fn here() -> Says {
        Says {
            to: None,
            n: 0,
            last: vec![],
            size: 0,
        }
    }

    /// `out` as in [`Calls::says`].
    fn of(calls: &Arc<Calls>, key: &Key, out: i64) -> Says {
        Says {
            to: Some((calls.clone(), key.clone(), out)),
            ..Says::here()
        }
    }

    fn take(&mut self, mut some: &[u8]) {
        self.size += some.len() as i64;
        let Some((calls, (mac, number), out)) = &self.to else {
            // More is no list, and is not whole then.
            let room = LIST - self.last.len();
            self.last.extend_from_slice(&some[..some.len().min(room)]);
            return;
        };
        while !some.is_empty() {
            let (now, later) = some.split_at(some.len().min(PIECE - self.last.len()));
            self.last.extend_from_slice(now);
            some = later;
            if self.last.len() == PIECE {
                calls.says((mac, number), *out, self.n, &self.last);
                self.n += 1;
                self.last.clear();
            }
        }
    }

    /// The next line. Of this one nothing stays in the store.
    fn next(&mut self) {
        if let Some((calls, (mac, number), _)) = self.to.as_ref().filter(|_| self.n > 0) {
            calls.unsay((mac, number));
        }
        self.last.clear();
        (self.n, self.size) = (0, 0);
    }
}

/// One output of a command, read while it runs: a full pipe would hold it up.
struct Output {
    /// Taken once the command has ended. Whatever still comes then, from a program that it left behind, is read and dropped.
    says: Arc<Mutex<Option<Says>>>,
    end: Receiver<()>,
}

impl Output {
    fn read(mut from: PipeReader, says: Says) -> std::io::Result<Output> {
        let says = Arc::new(Mutex::new(Some(says)));
        let (tell, end) = channel();
        let to = says.clone();
        thread(move || {
            let mut part = vec![0; 1 << 14];
            loop {
                match from.read(&mut part) {
                    Ok(0) => break,
                    Ok(n) => {
                        if let Some(says) = to.lock().unwrap().as_mut() {
                            says.take(&part[..n]);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            let _ = tell.send(());
        })?;
        Ok(Output { says, end })
    }

    /// What is behind its full pieces, and how long it was in all. To be asked once the command has ended.
    fn all(self, until: Instant) -> (Vec<u8>, i64) {
        let _ = self
            .end
            .recv_timeout(until.saturating_duration_since(Instant::now()));
        let says = self.says.lock().unwrap().take();
        says.map_or((vec![], 0), |s| (s.last, s.size))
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
    fn start(
        tool: &Tool,
        (env, dir): (&[(OsString, OsString)], &Path),
        lock: Lock,
        how: fn(&Program) -> std::io::Result<i32>,
        says: Says,
    ) -> std::io::Result<Server> {
        let (input, mut to_it) = std::io::pipe()?;
        let (from, output) = std::io::pipe()?;
        let (to, all) = channel::<Vec<u8>>();
        // Apart, or a server that does not read would hold up its caller for good. It ends when the server has.
        thread(move || {
            all.iter().all(|l| to_it.write_all(&l).is_ok());
        })?;
        let from = lines(from, says)?;
        let pid = how(&Program {
            path: &tool.program,
            args: &["mcp"],
            env,
            dir: Some(dir),
            fds: &[
                (input.as_fd(), 0),
                (output.as_fd(), 1),
                (lock.as_fd(), LOCK),
            ],
        })?;
        Ok(Server { pid, to, from })
    }

    fn say(&self, v: Value) {
        let _ = self.to.send(format!("{v}\n").into_bytes());
    }

    /// What it says to a request. `None` if it ends first, or once `go_on` says no.
    fn ask(&self, id: &str, method: &str, params: Value, go_on: impl Fn() -> bool) -> Option<Line> {
        self.say(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        while go_on() {
            let line = match self.from.recv_timeout(Duration::from_millis(50)) {
                Ok(line) => line,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return None,
            };
            if line.reply.answers(id) {
                return Some(line);
            }
            if line.reply.asks && !line.reply.id.is_null() {
                let no = json!({ "code": -32601, "message": "not passed on" });
                self.say(json!({ "jsonrpc": "2.0", "id": line.reply.id, "error": no }));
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

struct Line {
    reply: Reply,
    size: i64,
    /// What of it is not in the store: see [`Says`].
    last: Vec<u8>,
}

/// The lines of a server. Half a line at its end is none. **The answer to the call is the last one**, and what it said is in the store then.
/// Of any other line nothing is.
fn lines(from: PipeReader, mut says: Says) -> std::io::Result<Receiver<Line>> {
    let (send, all) = channel();
    thread(move || {
        let mut from = BufReader::with_capacity(1 << 14, from);
        let mut reads = Reader::default();
        loop {
            let part = match from.fill_buf() {
                Ok([]) => return,
                Ok(part) => part,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return,
            };
            let end = part.iter().position(|b| *b == b'\n');
            let part = &part[..end.unwrap_or(part.len())];
            reads.take(part);
            says.take(part);
            let read = part.len() + usize::from(end.is_some());
            from.consume(read);
            if end.is_none() {
                continue;
            }
            let line = Line {
                reply: std::mem::take(&mut reads).end(),
                size: says.size,
                last: std::mem::take(&mut says.last),
            };
            let number = says.to.as_ref().map(|(_, (_, number), _)| number);
            let last = number.is_some_and(|n| line.reply.answers(n));
            if !last {
                says.next();
            }
            if send.send(line).is_err() {
                return;
            }
            if last {
                // Read on, so that the server can end.
                let _ = std::io::copy(&mut from, &mut std::io::sink());
                return;
            }
        }
    })?;
    Ok(all)
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::calls::{Became, Ended, Output as Is};
    use super::super::check::{Approved, Check, Mac};
    use super::super::list::Lists;
    use super::*;

    const LAPTOP: &str = "3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a";
    const TOWER: &str = "c01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01d";
    const DESK: &str = "d35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35c";
    const LONG: Duration = Duration::from_secs(20);

    /// Plays the Floor. The text of `floor say` and of `floor_say` is what it does, as a line of shell. `floor inbox` runs the file
    /// `inbox`. Each start leaves a line in `starts`.
    ///
    /// It is `bash`, because macOS turns `sh` into another program once it runs, which none of the four tools does.
    /// Its loops end with `kill -0 $PPID` once the test is gone. Otherwise they would go on after a run that was cut off.
    const TOOL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/across/stand-in.sh");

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
        let r = runner_in(dir.path());
        (dir, r)
    }

    /// With its Floor as the two desks, too, which take files.
    pub(in crate::across) fn runner_with_a_desk() -> (tempfile::TempDir, Runner) {
        let (dir, mut r) = runner();
        for name in ["review-desk", "drafting-desk"] {
            let desk = tools_in(dir.path()).remove("floor").unwrap();
            r.tools.insert(name.into(), desk);
        }
        (dir, r)
    }

    /// As at a start of the app, also for a folder that had one before.
    pub(in crate::across) fn runner_in(dir: &Path) -> Runner {
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let calls = Arc::new(Calls::open(&home).unwrap());
        Runner::new(home, tools_in(dir), calls)
    }

    pub(in crate::across) fn tools_in(dir: &Path) -> BTreeMap<String, Tool> {
        let program = dir.join("floor");
        // Always the same file: macOS checks a new one before it runs, and that takes seconds on a busy Mac.
        if !program.is_symlink() {
            std::os::unix::fs::symlink(TOOL, &program).unwrap();
        }
        let place = dir.to_str().unwrap().to_string();
        // macOS shows the environment of our tools and of this program, and not that of its own programs.
        // By a name of its own in each folder, or tests that run at the same time would end each other's.
        let shows = dir.join("shows");
        let program = if shows.exists() { shows } else { program };
        let tool = Tool {
            program,
            env: [("PLACE".into(), place)].into(),
        };
        [("floor".into(), tool)].into()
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

    /// Nothing has changed since it was noted.
    fn run(r: &Runner, call: &Allowed, came: i64) -> Result<(), Refused> {
        r.run(call, came, || Ok(call.caller().into()))
    }

    fn number(n: u32) -> String {
        format!("{n:032x}")
    }

    impl Place {
        fn new() -> Place {
            Place::at(tempfile::tempdir().unwrap())
        }
        fn at(dir: tempfile::TempDir) -> Place {
            Place {
                r: runner_in(dir.path()),
                dir,
                _in_time: in_time(),
            }
        }

        fn write(&self, name: &str, text: &str) {
            write_whole(self.dir.path(), name, text);
        }
        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
        }
        fn starts(&self) -> usize {
            self.read("starts").lines().count()
        }

        fn note(&self, n: u32, call: Value) -> Result<Allowed, No> {
            note(&self.r, n, call)
        }
        fn say(&self, n: u32, does: &str) -> Allowed {
            self.note(n, say(does)).unwrap()
        }
        fn inbox(&self, n: u32) -> Allowed {
            self.note(n, inbox(true)).unwrap()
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
                    output: Is::Kept,
                    sizes,
                }) => {
                    let mut all = self.r.calls.said(LAPTOP, &number(n));
                    assert_eq!(all.len() as i64, sizes.0 + sizes.1);
                    all.truncate(sizes.0 as usize);
                    String::from_utf8(all).unwrap()
                }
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
        /// Ask with `until`: a program that another test starts at this moment has a copy of the lock's file for an instant.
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

    /// A tool that waits for a file reads it as soon as it is there. So it is never there without its text.
    fn write_whole(dir: &Path, name: &str, text: &str) {
        let part = dir.join(format!("{name}.part"));
        std::fs::write(&part, text).unwrap();
        std::fs::rename(part, dir.join(name)).unwrap();
    }

    fn say(does: &str) -> Value {
        json!({ "kind": "command", "command": "say", "args": [["", does]] })
    }

    fn inbox(waits: bool) -> Value {
        let args = if waits {
            json!([["--wait"]])
        } else {
            json!([])
        };
        json!({ "kind": "command", "command": "inbox", "args": args })
    }

    fn note(r: &Runner, n: u32, call: Value) -> Result<Allowed, No> {
        note_from(r, LAPTOP, n, call)
    }

    fn note_from(r: &Runner, mac: &str, n: u32, mut call: Value) -> Result<Allowed, No> {
        for (k, v) in [
            ("number", json!(number(n))),
            ("tool", json!("floor")),
            ("from", json!({ "project": "bakery", "session": "a" })),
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
        let bring = |all: &_| {
            r.folders
                .bring(mac, all, &mut std::io::empty(), steady() + 20_000)
        };
        check.call(mac, line.as_bytes(), bring, |a| r.note(a))
    }

    fn app(dir: &Path, what: &str) -> std::process::Child {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "across::run::tests::the_app"])
            .env("MILLRYTE_TEST_APP", what)
            .env("MILLRYTE_TEST_PLACE", dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    /// Not a test by itself: the others start it, and kill it.
    #[test]
    #[ignore = "started by other tests"]
    fn the_app() {
        let (Some(what), Some(dir)) = (
            std::env::var_os("MILLRYTE_TEST_APP"),
            std::env::var_os("MILLRYTE_TEST_PLACE"),
        ) else {
            return;
        };
        let _in_time = in_time();
        let dir = PathBuf::from(dir);
        if what == "not noted" {
            std::os::unix::fs::symlink(std::env::current_exe().unwrap(), dir.join("shows"))
                .unwrap();
        }
        if what == "no longer paused" || what == "for no call" {
            let shows = dir.join("shows");
            std::os::unix::fs::symlink(std::env::current_exe().unwrap(), &shows).unwrap();
            let caller: [(OsString, OsString); 1] = [("MILLRYTE_CALLER".into(), "{}".into())];
            let for_a_call = what != "for no call";
            let program = Program {
                path: &shows,
                args: &[
                    "--ignored",
                    "--exact",
                    "across::left::tests::a_program_that_waits",
                ],
                env: if for_a_call { &caller } else { &[] },
                dir: None,
                fds: &[],
            };
            let pid = if for_a_call {
                spawn::start(&program).unwrap()
            } else {
                spawn::start_paused(&program).unwrap()
            };
            std::fs::write(dir.join("left"), pid.to_string()).unwrap();
            unsafe { libc::_exit(0) }
        }
        let r = runner_in(&dir);
        if what == "runs" {
            let waits = note(&r, 1, inbox(true)).unwrap();
            let writes = note(&r, 2, say("echo $$ > writes; i=0; while [ ! -e go ] && [ $i -lt 2000 ]; do i=$((i+1)); sleep 0.02; done; echo x > wrote")).unwrap();
            std::thread::scope(|s| {
                s.spawn(|| run(&r, &waits, steady()));
                s.spawn(|| run(&r, &writes, steady()));
            });
        }
        // It ends between two steps of a start.
        let call = note(&r, 3, say("echo x > began")).unwrap();
        let (lock, swaps) = r.wait(&call, &key(&call), steady()).unwrap();
        let tool = &r.tools["floor"];
        let pid = spawn::start_paused(&Program {
            path: &tool.program,
            args: &["say", "--", "echo x > began"],
            env: &r.env(tool, Some((&call, call.caller())), swaps),
            dir: None,
            fds: &[(lock.as_fd(), LOCK)],
        })
        .unwrap();
        if what == "noted" {
            r.calls.started(&call, &Process::of(pid).unwrap()).unwrap();
        }
        std::fs::write(dir.join("paused"), pid.to_string()).unwrap();
        unsafe { libc::_exit(0) }
    }

    fn there(pid: &str) -> bool {
        left::Process::of(pid.trim().parse().unwrap()).is_some()
    }

    /// The message of part 8 that an app leaves behind: taken by a command that nobody hears any more.
    #[test]
    fn what_a_killed_app_left_waiting_is_gone_before_anybody_is_answered() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| write_whole(dir.path(), name, text);
        let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap_or_default();
        // It takes a message, whether anybody hears it or not. Without `--wait` it gives out again what a lost call took.
        write(
            "inbox",
            &format!(
                r#"case "$*" in
                *--wait*) echo $$ > waits; i=0
                  while [ $i -lt 2000 ]; do i=$((i+1)); [ -e message ] && mv message taken && cat taken; sleep 0.02; done ;;
                *) case $MILLRYTE_CALLER in *'"lost":["{}"]'*) cat taken ;; *) echo nothing ;; esac ;;
                esac"#,
                number(1)
            ),
        );
        let _in_time = in_time();
        let mut app = app(dir.path(), "runs");
        let until = |what: &dyn Fn() -> bool| {
            let start = Instant::now();
            while !what() {
                assert!(start.elapsed() < LONG);
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        until(&|| !read("waits").is_empty() && !read("writes").is_empty());
        app.kill().unwrap();
        app.wait().unwrap();
        // Nobody is there, and it takes the next one all the same.
        write("message", "the oven is on\n");
        until(&|| !read("taken").is_empty());
        let (waits, writes) = (read("waits"), read("writes"));
        assert!(there(&waits));

        let p = Place::at(dir);
        assert!(!there(&waits));
        // The one that ended is noted as gone. The other may still be there.
        let left = p.r.calls.left().unwrap();
        assert_eq!(left.iter().map(|(_, w)| *w).collect::<Vec<_>>(), [false]);
        p.write("message", "a later one\n");
        assert!(there(&writes), "one that writes runs to its end");
        assert_eq!(
            (p.became(1), p.became(2)),
            (Became::Unknown, Became::Unknown)
        );
        p.r.calls.unwanted(LAPTOP, &number(1)).unwrap();
        let next = p.note(4, inbox(false)).unwrap();
        run(&p.r, &next, steady()).unwrap();
        assert_eq!(p.out(4), "the oven is on\n");
        assert_eq!(p.read("message"), "a later one\n");
        drop(next);
        // The folder of the one that still runs is not deleted under it.
        let folders = || std::fs::read_dir(p.r.home.join("calls")).unwrap().count();
        p.r.tidy();
        assert_eq!(folders(), 1);
        p.write("go", "");
        p.until(|_| {
            p.r.tidy();
            folders() == 0
        });
        p.until(|p| p.read("wrote") == "x\n");
        assert_eq!(p.became(2), Became::Unknown);
    }

    #[test]
    fn an_app_that_ends_between_two_steps_of_a_start_leaves_nothing_paused() {
        let _in_time = in_time();
        for (what, state) in [("not noted", Became::Never), ("noted", Became::Unknown)] {
            let dir = tempfile::tempdir().unwrap();
            let mut app = app(dir.path(), what);
            app.wait().unwrap();
            let pid = std::fs::read_to_string(dir.path().join("paused")).unwrap();
            assert!(there(&pid));
            if what == "not noted" {
                let shows = dir.path().join("shows");
                let p = Process::of(pid.parse().unwrap()).unwrap();
                assert_eq!(left::never_began(&[&shows], std::slice::from_ref(&p)), []);
                assert_eq!(left::never_began(&[&dir.path().join("floor")], &[]), []);
                assert_eq!(left::never_began(&[&shows], &[]), [p]);
            }
            let q = Place::at(dir);
            q.until(|_| !there(&pid));
            q.until(Place::lock_is_free);
            assert_eq!(q.became(3), state);
            // If it was noted, it is not said that nothing was done. So it may go on.
            let began = !q.read("began").is_empty();
            assert_eq!(began, what == "noted");
        }
    }

    /// Its store is named by a variable, and `gh` and `git` look for their settings in the home folder.
    #[test]
    fn a_tool_works_in_the_folder_of_its_call_and_knows_the_home_of_the_user() {
        let p = Place::new();
        // The stand-in goes to $PLACE, as it always has.
        let a = p.say(
            1,
            r#"cd "$OLDPWD"; pwd -P; echo "$HOME"; echo "$PLACE"; ls -A; echo x > left"#,
        );
        let at = a.folder().unwrap().to_owned();
        assert_eq!(std::fs::read_dir(&at).unwrap().count(), 0);
        run(&p.r, &a, steady()).unwrap();
        let home = crate::env::home();
        let want = [&at, &home, p.dir.path()].map(|p| p.to_str().unwrap().to_string());
        assert_eq!(p.out(1).lines().collect::<Vec<_>>(), want);
        assert!(at.join("left").exists());
        drop(a);
        assert!(!at.exists());

        p.write(
            "call",
            r#"echo '{"jsonrpc":"2.0","id":"'"$(printf %032x 2)"'","result":"'"$OLDPWD $HOME"'"}'"#,
        );
        let a = p.tool(2);
        let at = a.folder().unwrap();
        run(&p.r, &a, steady()).unwrap();
        let want = format!("{} {}", at.display(), home.display());
        assert!(p.out(2).contains(&want), "{}", p.out(2));

        // Whatever the app itself was started with. A shell would put a wrong PWD right by itself.
        let mut tool = tools_in(p.dir.path()).remove("floor").unwrap();
        for name in ["HOME", "PWD"] {
            tool.env.insert(name.into(), "/nowhere".into());
        }
        let env = p.r.env(&tool, Some((&a, a.caller())), 0);
        for (name, want) in [("HOME", &*home), ("PWD", at)] {
            let all: Vec<_> = env.iter().filter(|(k, _)| k == name).collect();
            assert_eq!(all, [&(name.into(), want.into())]);
        }
    }

    /// launchd starts the app without some of what a shell has. The same test in a process of its own.
    #[test]
    fn a_tool_knows_the_home_of_the_user_also_if_the_app_was_not_told() {
        let test = "across::run::tests::a_tool_works_in_the_folder_of_its_call_and_knows_the_home_of_the_user";
        let o = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env_remove("HOME")
            .env("PWD", "/nowhere")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&o.stdout);
        assert!(o.status.success() && said.contains("1 passed"), "{said}");
    }

    #[test]
    fn if_nobody_knows_which_tools_run_no_folder_is_deleted() {
        let p = Place::new();
        let left = p.r.home.join("calls").join("a".repeat(32));
        std::fs::create_dir_all(&left).unwrap();
        let db = rusqlite::Connection::open(p.r.home.join("calls.db")).unwrap();
        db.busy_timeout(LONG).unwrap();
        db.execute("ALTER TABLE calls RENAME TO away", []).unwrap();
        p.r.tidy();
        assert!(left.exists());
        db.execute("ALTER TABLE away RENAME TO calls", []).unwrap();
        p.r.tidy();
        assert!(!left.exists());
    }

    /// The next app ends only what is paused and was started for a call.
    #[test]
    fn a_program_without_a_parent_that_is_something_else_is_left_alone() {
        let _in_time = in_time();
        for what in ["no longer paused", "for no call"] {
            let dir = tempfile::tempdir().unwrap();
            app(dir.path(), what).wait().unwrap();
            let pid = std::fs::read_to_string(dir.path().join("left")).unwrap();
            let runs = there(&pid);
            let found = left::never_began(&[&dir.path().join("shows")], &[]);
            spawn::signal(pid.parse().unwrap(), libc::SIGKILL);
            assert!(runs, "{what}");
            assert_eq!(found, [], "{what}");
        }
    }

    #[test]
    fn an_agent_tool_does_nothing_before_it_is_noted() {
        let p = Place::new();
        p.write("call", "exit 0");
        let call = p.tool(1);
        std::thread::scope(|s| {
            let held = p.r.calls.hold();
            s.spawn(|| run(&p.r, &call, steady()));
            // It is started next, and cannot be noted.
            p.until(|p| !p.lock_is_free());
            std::thread::sleep(Duration::from_secs(1));
            let starts = p.starts();
            drop(held);
            p.until(|p| p.starts() == 1);
            assert_eq!(starts, 0);
        });
    }

    /// The journal can change between the first look at it and the lock.
    #[test]
    fn the_journal_counts_as_it_is_under_the_lock() {
        let p = Place::new();
        let lock = Lock::open(&p.r.home).unwrap();
        p.updating(true);
        assert_eq!(p.r.try_lock(&lock), None);
        p.until(Place::lock_is_free);
        p.updating(false);
        assert_eq!(p.r.try_lock(&lock), Some(0));
        assert!(!p.lock_is_free());
    }

    /// Another app's, or one that this app is about to let begin.
    #[test]
    fn a_paused_program_whose_parent_runs_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let shows = dir.path().join("shows");
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), &shows).unwrap();
        let pid = spawn::start_paused(&Program {
            path: &shows,
            args: &["--list"],
            env: &[("MILLRYTE_CALLER".into(), "{}".into())],
            dir: None,
            fds: &[],
        })
        .unwrap();
        let found = left::never_began(&[&shows], &[]);
        spawn::signal(pid, libc::SIGKILL);
        spawn::reap(pid);
        assert_eq!(found, []);
    }

    #[test]
    fn a_program_from_before_that_does_not_listen_is_killed() {
        let mut child = std::process::Command::new("/bin/bash")
            .args([
                "-c",
                "trap '' TERM; echo; while kill -0 $PPID; do sleep 0.1; done",
            ])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = [0];
        child
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut ready)
            .unwrap();
        let p = Process::of(child.id() as i32).unwrap();
        let left = left::end(vec![p], Duration::from_millis(300));
        let ended = child.try_wait().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(left, []);
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(ended.and_then(|e| e.signal()), Some(libc::SIGKILL));
    }

    #[test]
    fn no_other_program_is_ended() {
        let p = Place::new();
        let mut other = std::process::Command::new("/bin/sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let real = Process::of(other.id() as i32).unwrap();
        assert!(real.runs());
        let (mut later, mut renamed) = (real.clone(), real.clone());
        later.began += 1;
        renamed.program = "floor".into();
        assert_eq!(left::end(vec![later, renamed], LONG), []);
        assert!(other.try_wait().unwrap().is_none());

        // While one is there that cannot be ended, only commands that wait are refused.
        *p.r.left.lock().unwrap() = Some(vec![real]);
        let no = p.note(1, inbox(true)).unwrap_err();
        assert!(matches!(no, No::Refused(r) if r.code == Code::Unavailable));
        assert!(p.note(2, inbox(false)).is_ok());
        other.kill().unwrap();
        other.wait().unwrap();
        assert!(p.note(1, inbox(true)).is_ok());
        // Nor while nobody knows.
        *p.r.left.lock().unwrap() = None;
        assert!(p.note(3, inbox(true)).is_err());
    }

    #[test]
    fn one_mac_cannot_take_the_place_of_another() {
        let mut p = Place::new();
        (p.r.waiting, p.r.others) = ((2, 3), (1, 2));
        let note = |mac: &str, n, call| match note_from(&p.r, mac, n, call) {
            Ok(_) => "ok".to_string(),
            Err(No::Refused(r)) => serde_json::to_value(r).unwrap()["code"]
                .as_str()
                .unwrap()
                .into(),
            Err(No::Known(_, b)) => format!("{b:?}"),
        };
        for n in [1, 2] {
            assert_eq!(note(LAPTOP, n, inbox(true)), "ok");
        }
        assert_eq!(note(LAPTOP, 3, inbox(true)), "unavailable");
        // Those that wait take no place of the others, and none of another Mac.
        assert_eq!(note(LAPTOP, 4, say("a")), "ok");
        assert_eq!(note(LAPTOP, 5, say("a")), "unavailable");
        assert_eq!(note(DESK, 1, inbox(true)), "ok");
        assert_eq!(note(DESK, 2, inbox(true)), "unavailable");
        // A number that is known gets its answer, and one that was refused was not noted.
        assert_eq!(note(LAPTOP, 2, inbox(true)), "Running");
        let first = p.r.now().all.keys().next().unwrap().clone();
        p.r.now().all.remove(&first);
        assert_eq!(note(DESK, 2, inbox(true)), "ok");
    }

    #[test]
    fn a_full_store_takes_only_what_it_knows() {
        let p = Place::new();
        run(&p.r, &p.say(1, "echo a"), steady()).unwrap();
        p.r.calls.keep_at_most(1);
        for call in [say("echo b"), inbox(true)] {
            let no = p.note(2, call).unwrap_err();
            assert!(matches!(no, No::Refused(r) if r.code == Code::Unavailable));
        }
        let again = p.note(1, say("echo a")).unwrap_err();
        assert!(matches!(again, No::Known(_, Became::Ended(_))));
        p.r.calls.got(LAPTOP, &number(1), true).unwrap();
        assert!(p.note(2, say("echo b")).is_ok());
    }

    #[test]
    fn a_stop_just_before_the_tool_is_noted_ends_it() {
        let p = Place::new();
        p.write("inbox", "echo x > began; exec sleep 60");
        let c = p.inbox(1);
        let tool = &p.r.tools["floor"];
        let pid = spawn::start_paused(&Program {
            path: &tool.program,
            args: &["inbox"],
            env: &p.r.env(tool, Some((&c, c.caller())), 0),
            dir: None,
            fds: &[],
        })
        .unwrap();
        assert!(p.r.stop(LAPTOP, &number(1), "gone"));
        p.r.begin(&c, &key(&c), pid).unwrap();
        let (exit, why) = p.r.ended(&key(&c), pid, false);
        assert_eq!(
            (exit, why),
            (Exit::Signal(libc::SIGTERM), Some("gone".into()))
        );
    }

    #[test]
    fn a_tool_that_cannot_be_noted_never_begins() {
        let p = Place::new();
        let c = p.say(1, "echo x > began");
        // It is over in the store.
        p.r.calls.given_up(&c);
        let no = run(&p.r, &c, steady()).unwrap_err();
        assert_eq!((no.code, p.starts()), (Code::Unavailable, 0));
        p.until(Place::lock_is_free);
    }

    #[test]
    fn a_call_that_waits_for_an_update_is_refused_when_the_app_closes() {
        let p = Place::new();
        p.updating(true);
        let c = p.say(1, "echo a");
        let why = Refused::new(Code::Moving, "The records are being moved");
        std::thread::scope(|s| {
            let runs = s.spawn(|| run(&p.r, &c, steady()));
            std::thread::sleep(Duration::from_millis(100));
            let start = Instant::now();
            assert!(p.r.close(why.clone(), "moved", LONG));
            assert!(start.elapsed() < Duration::from_secs(5));
            assert_eq!(runs.join().unwrap().unwrap_err(), why);
        });
    }

    #[test]
    fn a_number_that_has_run_gets_its_answer_while_the_app_closes() {
        let p = Place::new();
        run(&p.r, &p.say(1, "echo a"), steady()).unwrap();
        p.r.close(updating(), "", Duration::ZERO);
        let again = p.note(1, say("echo a")).unwrap_err();
        assert!(matches!(again, No::Known(_, Became::Ended(e)) if e.exit == 0));
        assert_eq!(
            p.note(2, say("echo a")).unwrap_err(),
            No::Refused(updating())
        );
    }

    #[test]
    fn a_server_that_does_not_end_is_killed() {
        let p = Place::new();
        p.write("call", &format!(r#"echo '{{"id":"{}","result":{{}}}}'; trap '' TERM; while kill -0 $PPID; do sleep 0.1; done"#, number(1)));
        let start = Instant::now();
        run(&p.r, &p.tool(1), steady()).unwrap();
        assert!(start.elapsed() < Duration::from_secs(30));
        assert!(matches!(p.became(1), Became::Ended(_)));
        // What it had started itself ends a moment later.
        p.until(Place::lock_is_free);
    }

    /// Alone, because it counts what the whole process has open: `cargo test --lib -- --ignored --exact` and its name.
    #[test]
    #[ignore = "counts the files of the whole process"]
    fn all_calls_that_may_run_have_room_for_their_files() {
        let p = Place::new();
        p.write(
            "inbox",
            "echo $$ >> waits; while kill -0 $PPID; do sleep 0.2; done",
        );
        let open = || std::fs::read_dir("/dev/fd").unwrap().count();
        let before = open();
        let calls: Vec<_> = (1..=20).map(|n| p.inbox(n)).collect();
        std::thread::scope(|s| {
            for c in &calls {
                s.spawn(|| run(&p.r, c, steady()));
            }
            p.until(|p| p.read("waits").lines().count() == 20);
            let each = (open() - before).div_ceil(20);
            println!("{each} files for each command that waits");
            p.r.close(updating(), "", LONG);
            let mut l: libc::rlimit = unsafe { std::mem::zeroed() };
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) };
            assert!(((WAITING.1 + OTHERS.1) * (each + 2)) as u64 * 2 < l.rlim_cur);
        });
    }

    #[test]
    fn a_command_gives_what_it_says_and_how_it_ends() {
        let p = Place::new();
        let c = p.say(1, r"printf 'a\0b\377'; echo why >&2; exit 7");
        run(&p.r, &c, steady()).unwrap();
        let ended = Ended {
            exit: 7,
            sizes: (4, 4),
            output: Is::Kept,
        };
        assert_eq!(p.became(1), Became::Ended(ended));
        assert_eq!(p.r.calls.said(LAPTOP, &number(1)), b"a\0b\xffwhy\n");
        run(&p.r, &p.say(2, "kill -9 $$"), steady()).unwrap();
        assert!(matches!(p.became(2), Became::Ended(e) if e.exit == 137));
        assert_eq!(p.starts(), 2);
        p.until(Place::lock_is_free);
    }

    #[test]
    fn a_tool_is_told_who_calls_and_holds_the_lock() {
        let p = Place::new();
        let show =
            "echo $MILLRYTE_CALLER; echo $MILLRYTE_LOCK_FD $MILLRYTE_SWAPS; echo hold > held; \
                    while [ -e held ] && kill -0 $PPID; do sleep 0.02; done; read x || echo no input";
        let c = p.say(1, show);
        std::thread::scope(|s| {
            s.spawn(|| run(&p.r, &c, steady()).unwrap());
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
            let runs = s.spawn(|| run(&p.r, &c, steady()));
            // Its line came 20 seconds ago.
            let no = run(&p.r, &late, steady() - 20_000).unwrap_err();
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
        // Not at the first look: a program that another test starts at this moment has a copy of the open file for an instant.
        let end = Instant::now() + Duration::from_secs(5);
        let alone = loop {
            match Lock::open(&p.r.home).unwrap().try_alone() {
                Ok(l) => break l,
                Err(_) => assert!(Instant::now() < end, "the lock is held"),
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let c = p.say(3, "echo a");
        assert_eq!(
            run(&p.r, &c, steady() - 20_000).unwrap_err().code,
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
        assert_eq!(run(&p.r, &c, steady()).unwrap_err().code, Code::Unavailable);
        assert_eq!((p.became(1), p.starts()), (Became::Never, 0));
    }

    #[test]
    fn a_tool_that_is_not_there_has_done_nothing() {
        let p = Place::new();
        let c = p.say(1, "echo a");
        std::fs::remove_file(p.dir.path().join("floor")).unwrap();
        assert_eq!(run(&p.r, &c, steady()).unwrap_err().code, Code::Unavailable);
        assert_eq!(p.became(1), Became::Never);
        p.until(Place::lock_is_free);
    }

    #[test]
    fn only_a_command_that_waits_is_ended() {
        let p = Place::new();
        // It does not listen to SIGTERM, and would never end by itself.
        p.write(
            "inbox",
            "trap '' TERM; echo $$ > pid; while kill -0 $PPID; do sleep 0.1; done",
        );
        let (waits, other) = (p.inbox(1), p.say(2, "echo $$ > other; sleep 1; echo done"));
        std::thread::scope(|s| {
            s.spawn(|| run(&p.r, &waits, steady()).unwrap());
            s.spawn(|| run(&p.r, &other, steady()).unwrap());
            p.until(|p| !p.read("pid").is_empty() && !p.read("other").is_empty());
            assert!(!p.r.stop(LAPTOP, &number(2), "gone"));
            assert!(!p.r.stop(TOWER, &number(1), "gone"), "another Mac's");
            assert!(p.r.stop(LAPTOP, &number(1), "gone"));
            p.until(|p| p.became(1) != Became::Running);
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
        run(&p.r, &c, steady()).unwrap_err();
        assert_eq!((p.became(1), p.starts()), (Became::Never, 0));
    }

    #[test]
    fn on_closing_those_that_wait_are_ended_and_nothing_new_is_run() {
        let p = Place::new();
        p.write("inbox", "echo $$ > pid; exec sleep 60");
        let (waits, other) = (p.inbox(1), p.say(2, "echo a > other; sleep 1; echo done"));
        let moving = || Refused::new(Code::Moving, "The records are being moved");
        std::thread::scope(|s| {
            s.spawn(|| run(&p.r, &waits, steady()).unwrap());
            s.spawn(|| run(&p.r, &other, steady()).unwrap());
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
        run(&p.r, &p.tool(1), steady()).unwrap();
        assert_eq!(p.out(1), reply);
        let asked: Value = serde_json::from_str(&p.read("asked")).unwrap();
        let params = json!({ "name": "floor_say", "arguments": { "body": "ein \"Brot\"" } });
        assert_eq!(asked["params"], params);
        assert!(p.read("no").contains("-32601"));
        p.until(Place::lock_is_free);
    }

    #[test]
    fn an_agent_tool_goes_on_for_45_seconds_after_a_stop_and_no_longer() {
        let mut p = Place::new();
        assert_eq!(p.r.agent_waits, Duration::from_secs(45));
        let reply = format!(r#"{{"id":"{}","result":{{}}}}"#, number(1));
        let wait = "until [ -e answer ]; do kill -0 $PPID || exit; sleep 0.05; done";
        p.write("call", &format!("{wait}; echo '{reply}'"));
        let stop = |p: &Place, n| assert!(!p.r.stop(LAPTOP, &number(n), "gone"));
        let c = p.tool(1);
        std::thread::scope(|s| {
            let runs = s.spawn(|| run(&p.r, &c, steady()));
            p.until(|p| !p.read("asked").is_empty());
            stop(&p, 1);
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(p.became(1), Became::Running);
            p.write("answer", "");
            runs.join().unwrap().unwrap();
        });
        assert_eq!(p.out(1), reply);

        for f in ["answer", "asked"] {
            std::fs::remove_file(p.dir.path().join(f)).unwrap();
        }
        p.r.agent_waits = Duration::from_secs(1);
        let c = p.tool(2);
        std::thread::scope(|s| {
            let runs = s.spawn(|| run(&p.r, &c, steady()));
            p.until(|p| !p.read("asked").is_empty());
            // It counts from the stop, and not from the start. The end of `run` does not show it: that waits for the server, too.
            std::thread::sleep(Duration::from_millis(1500));
            assert_eq!(p.became(2), Became::Running);
            let stopped = Instant::now();
            stop(&p, 2);
            p.until(|p| p.became(2) == Became::Unknown);
            assert!(stopped.elapsed() >= p.r.agent_waits);
            runs.join().unwrap().unwrap();
        });
        // An update can go on.
        p.until(Place::lock_is_free);
    }

    #[test]
    fn a_server_that_ends_early_has_done_nothing_and_one_that_ends_late_perhaps() {
        let p = Place::new();
        p.write("call", "exit 0");
        run(&p.r, &p.tool(1), steady()).unwrap();
        assert_eq!(p.became(1), Became::Unknown);
        p.write("mute", "");
        let no = run(&p.r, &p.tool(2), steady()).unwrap_err();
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
            run(&p.r, &p.tool(n), steady()).unwrap();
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
        p.until(Place::lock_is_free);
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
        run(&p.r, &c, steady()).unwrap();
        let ended = Ended {
            exit: 0,
            sizes: (40_000_000, 40_000_000),
            output: Is::TooLarge,
        };
        assert_eq!(p.became(1), Became::Ended(ended));
    }

    #[test]
    fn a_large_output_arrives_whole_beside_others() {
        let p = Place::new();
        let mut calls: Vec<_> = (1..=4)
            .map(|n| p.say(n, "seq 1 200000; seq 200000 300000 >&2"))
            .collect();
        // Nearly as much as can be sent.
        calls.push(p.say(5, "head -c 67000000 /dev/zero | tr '\\0' x; echo end"));
        std::thread::scope(|s| {
            for c in &calls {
                s.spawn(|| run(&p.r, c, steady()).unwrap());
            }
        });
        let seq =
            |of: std::ops::RangeInclusive<u32>| of.map(|n| format!("{n}\n")).collect::<String>();
        let want = seq(1..=200_000) + &seq(200_000..=300_000);
        for n in 1..=4 {
            let said = p.r.calls.said(LAPTOP, &number(n));
            assert!(said == want.as_bytes(), "{n}: {}", said.len());
        }
        let said = p.r.calls.said(LAPTOP, &number(5));
        let (most, end) = said.split_at(67_000_000);
        assert!(most.iter().all(|b| *b == b'x') && end == b"end\n");
    }

    /// The messages in it are marked as read by then.
    #[test]
    fn an_inbox_gets_its_messages_while_another_command_takes_all_the_room() {
        let p = Place::new();
        p.r.calls.keep_at_most(4 * PIECE as i64);
        p.write("inbox", "echo x > waits; until [ -e message ]; do kill -0 $PPID || exit; sleep 0.02; done; cat message");
        let (waits, large) = (
            p.inbox(1),
            p.say(2, "head -c 200000 /dev/zero; echo x > spoke; until [ -e go ]; do kill -0 $PPID || exit; sleep 0.02; done; head -c 200000 /dev/zero; exit 3"),
        );
        std::thread::scope(|s| {
            s.spawn(|| run(&p.r, &waits, steady()).unwrap());
            s.spawn(|| run(&p.r, &large, steady()).unwrap());
            p.until(|p| !p.read("waits").is_empty() && !p.read("spoke").is_empty());
            p.write("go", "");
            p.until(|p| p.became(2) != Became::Running);
            p.write("message", "the oven is on\n");
        });
        assert_eq!(p.out(1), "the oven is on\n");
        let lost = Ended {
            exit: 3,
            sizes: (400_000, 0),
            output: Is::NoRoom,
        };
        assert_eq!(p.became(2), Became::Ended(lost));
        assert_eq!(p.starts(), 2);
    }

    #[test]
    fn a_large_answer_of_an_agent_tool_arrives_whole_and_no_other_line_does() {
        let p = Place::new();
        // A notice, an answer to something else, and then the one for the call, each of more than a piece. The last line is too late.
        let long = |begin: &str, of: &str| {
            format!(
                "printf '%s' '{begin}'; head -c 200000 /dev/zero | tr '\\0' {of}; echo '\"}}}}'; "
            )
        };
        let call = [
            long(
                r#"{"method":"notifications/message","params":{"text":""#,
                "a",
            ),
            long(r#"{"id":"old","result":{"text":""#, "b"),
            long(
                &format!(
                    r#"{{"id":"{}","result":{{"isError":true,"text":""#,
                    number(1)
                ),
                "c",
            ),
            long(r#"{"id":"late","result":{"text":""#, "d"),
        ];
        p.write("call", &call.concat());
        run(&p.r, &p.tool(1), steady()).unwrap();
        let said = String::from_utf8(p.r.calls.said(LAPTOP, &number(1))).unwrap();
        let want = format!(
            r#"{{"id":"{}","result":{{"isError":true,"text":"{}"}}}}"#,
            number(1),
            "c".repeat(200_000)
        );
        assert!(said == want, "{} {}", said.len(), want.len());
        let Became::Ended(e) = p.became(1) else {
            panic!()
        };
        assert_eq!((e.exit, e.output), (1, Is::Kept));
    }

    #[test]
    fn a_program_that_is_left_behind_adds_nothing_to_the_answer() {
        let p = Place::new();
        let c = p.say(1, "echo a; (until [ -e go ]; do kill -0 $PPID || exit; sleep 0.05; done; for i in 1 2 3 4 5 6; do head -c 100000 /dev/zero; echo x >> later; done) 3>&- & exit 0");
        run(&p.r, &c, steady()).unwrap();
        p.write("go", "");
        // It is read on, or it would stand still.
        p.until(|p| p.read("later").lines().count() > 5);
        assert_eq!(p.out(1), "a\n");
    }

    /// The command has ended, and that is not written down yet. A piece that came now would be in the place of the last one.
    #[test]
    fn nothing_is_added_between_the_last_look_and_the_end() {
        let p = Place::new();
        let c = p.say(1, "echo a");
        let tool = Process {
            pid: 99_999_999,
            began: 1,
            program: "floor".into(),
        };
        p.r.calls.started(&c, &tool).unwrap();
        let (from, mut to) = std::io::pipe().unwrap();
        let out = Output::read(from, Says::of(&p.r.calls, &key(&c), 0)).unwrap();
        to.write_all(b"a\n").unwrap();
        p.until(|_| {
            out.says
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|s| s.size == 2)
        });
        let (last, size) = out.all(Instant::now());
        // A pipe holds 64 KB, so more than a piece has been read when this returns.
        to.write_all(&[b'x'; 200_000]).unwrap();
        p.r.calls.ended(&c, 0, (size, 0), [&last, b""]);
        assert_eq!(p.out(1), "a\n");
    }

    #[test]
    fn a_program_that_is_left_behind_does_not_hold_up_the_answer() {
        let p = Place::new();
        // It has the pipe, and not the lock, as a tool must see to.
        let c = p.say(1, "echo a; sleep 25 3>&- & exit 0");
        let start = Instant::now();
        run(&p.r, &c, steady()).unwrap();
        assert!(start.elapsed() < Duration::from_secs(20));
        assert_eq!(p.out(1), "a\n");
        p.until(Place::lock_is_free);
    }
}
