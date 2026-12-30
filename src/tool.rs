//! One tool, looked after by one thread: its port, its process, its health, and when to try again.
//!
//! Everything that happens arrives as a message, and every wait is a time in `Phase`, so there is one place where
//! the tool's state changes.

use crate::across::front::{Front, Names};
use crate::config::{Timing, ToolConfig};
use crate::health::{self, Health};
use crate::link::keep;
use crate::old_records;
use crate::ports::{self, Listeners, Placeholder};
use crate::spawn::{self, Exit, Program};
use crate::status::{State, ToolStatus};
use crate::supervisor::Act;
use crate::update;
use crate::{env, AGREEMENT};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{PipeWriter, Read, Result, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// A log is put aside at the next start of the tool once it is larger than this.
const LOG_LIMIT: u64 = 5 * 1024 * 1024;

pub enum Msg {
    /// The sender hears back once the tool's state shows it.
    Act(Act, Sender<()>),
    /// Stop the tool and start it no more until `Release`: an update needs its store closed, or this Mac's role changes. With what to
    /// show meanwhile. The sender hears back once there is no process.
    Hold(&'static str, Sender<()>),
    Release,
    /// `mac.json` has just changed. After a join without leaving first, no `Hold` came before this.
    Role,
    /// Whether the tool accepts changes, from now on and after every start.
    Changes(bool),
    /// The custom host name to run with, or none.
    Name(Option<String>),
    Quit,
    /// Send a sign-in link for this ticket. The sender hears whether the tool was told.
    Open(String, Sender<bool>),
    /// The user's own `PATH`, which a tool waits for before it starts.
    Path(String),
    /// Who has the port, if that could be found out.
    Holder(Option<String>),
    Ended(u64),
    Health(u64, std::result::Result<Health, String>),
}

/// What the menu and the command read.
pub struct Shared {
    status: ToolStatus,
    /// When the next try is, while there is one. The countdown is made when somebody looks.
    retry_at: Option<Instant>,
    /// By which joining the page here is another Mac's: `Away::joining`. `None` while it is this Mac's own.
    joining: Option<String>,
}

impl Shared {
    pub fn new(t: &ToolConfig, logs: &Path) -> Self {
        Shared {
            status: ToolStatus {
                name: t.name.clone(),
                title: t.title.clone(),
                address: t.address(),
                hostname: None,
                state: State::Starting,
                summary: "Starting".into(),
                reason: None,
                note: None,
                needs_attention: false,
                pid: None,
                version: None,
                last_use: None,
                unsent: false,
                stand_in: false,
                log: log_file(logs, t).display().to_string(),
            },
            retry_at: None,
            joining: None,
        }
    }

    /// For an app that starts no tool.
    pub fn waiting(t: &ToolConfig, logs: &Path) -> Self {
        let mut s = Shared::new(t, logs);
        s.status.state = State::Stopped;
        s.status.summary = "Not started".into();
        s
    }

    /// What a click came to, which began while the page was this joining's, or this Mac's own. **If it is not any more, nothing is noted**,
    /// and this says false.
    pub fn note(&mut self, joining: Option<&str>, note: Option<&str>) -> bool {
        let same = self.joining.as_deref() == joining;
        if same {
            self.status.note = note.map(Into::into);
        }
        same
    }

    pub fn joining(&self) -> Option<&str> {
        self.joining.as_deref()
    }

    /// The page is another one from now on, so what was noted about the one before is over.
    fn belongs_to(&mut self, joining: Option<String>) {
        self.joining = joining;
        self.status.note = None;
    }

    pub fn now(&self) -> ToolStatus {
        let mut s = self.status.clone();
        if let Some(at) = self.retry_at {
            let left = at
                .saturating_duration_since(Instant::now())
                .as_secs_f32()
                .ceil();
            s.summary = format!("Crashed, starting again in {left} s");
        }
        s
    }
}

/// Standard error, which is what a person wants to see. Standard output goes beside it.
fn log_file(logs: &Path, t: &ToolConfig) -> PathBuf {
    logs.join(format!("{}.log", t.name))
}

struct Child {
    pid: i32,
    /// The only write end of the pipe to the tool's standard input. Closing it asks the tool to stop.
    input: Option<PipeWriter>,
    /// Dropped to end the health checks.
    _checks: Sender<()>,
    misses: u32,
    log_from: u64,
}

enum Phase {
    /// No process, and none is planned.
    Down,
    /// The port is not ours yet.
    Port {
        since: Instant,
        next: Instant,
    },
    /// The port is ours, and answers. The user's shell has not yet said what `PATH` to give the tool.
    Shell,
    /// Crashed. The next start is at this time.
    Wait(Instant),
    Up(Child),
    /// The pipe is closed. `next` is when it gets the signal, if it has not ended.
    Stopping {
        child: Child,
        then: Then,
        signal: i32,
        next: Option<Instant>,
    },
}

enum Then {
    Stay,
    Start,
    Crashed(String),
    Quit,
}

pub struct Runner {
    pub tool: ToolConfig,
    pub timing: Timing,
    pub home: PathBuf,
    pub helper: PathBuf,
    pub shared: Arc<Mutex<Shared>>,
    pub tx: Sender<Msg>,
    pub rx: Receiver<Msg>,
    /// False while a new version is being checked.
    pub changes: bool,
    /// The custom host name to begin with.
    pub hostname: Option<String>,
    /// Shows the pages of the other Mac while this one has joined it.
    pub front: Arc<Front>,
}

struct Machine {
    r: Runner,
    phase: Phase,
    /// Whether the tool should run once its port is ours.
    wanted: bool,
    ports: Option<Listeners>,
    placeholder: Option<Placeholder>,
    failures: VecDeque<Instant>,
    /// Set while a helper is looking up who has the port.
    asking: Arc<AtomicBool>,
    /// Whether that helper's answer, or its silence, is still to be heard of.
    answer_due: bool,
    /// Counts processes, so that news of an earlier one is not taken for news of this one.
    run: u64,
    /// The last of them that was healthy with a version that stays.
    well: u64,
    /// Why no tool may start now, if so.
    held: Option<&'static str>,
    /// The custom host name for the next start.
    hostname: Option<String>,
    /// Who waits for the process to be gone, during a hold.
    still: Option<Sender<()>>,
    /// Whether a start was put off by a hold.
    put_off: bool,
    /// The app's last line in the tool's log, so that a port that stays taken is not written every 10 seconds.
    logged: RefCell<String>,
    /// The Mac with the records, while this one has joined it. The tool does not run then.
    elsewhere: Option<keep::Away>,
}

impl Runner {
    /// Returns when the app is quitting and the tool has ended. The port is let go of then, and not before.
    pub fn run(self) {
        let mut m = Machine::new(self);
        loop {
            let msg = match m.due() {
                None => m.r.rx.recv().ok(),
                Some(at) => {
                    match m
                        .r
                        .rx
                        .recv_timeout(at.saturating_duration_since(Instant::now()))
                    {
                        Ok(x) => Some(x),
                        Err(RecvTimeoutError::Timeout) => {
                            m.time();
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => None,
                    }
                }
            };
            let done = match msg {
                None | Some(Msg::Quit) => m.quit(),
                Some(Msg::Act(a, heard)) => {
                    m.act(a);
                    let _ = heard.send(());
                    false
                }
                Some(Msg::Hold(why, still)) => {
                    m.hold(why, still);
                    false
                }
                Some(Msg::Release) => {
                    m.release();
                    false
                }
                Some(Msg::Role) => {
                    m.role_changed();
                    false
                }
                Some(Msg::Changes(yes)) => {
                    m.r.changes = yes;
                    m.tell(&serde_json::json!({ "changes": yes }));
                    false
                }
                Some(Msg::Name(n)) => {
                    m.rename(n);
                    false
                }
                Some(Msg::Open(ticket, told)) => {
                    let _ = told.send(m.tell(&serde_json::json!({ "open": ticket })));
                    false
                }
                Some(Msg::Path(p)) => {
                    if matches!(m.phase, Phase::Shell) {
                        m.launch_with(&p);
                    }
                    false
                }
                Some(Msg::Holder(who)) => {
                    m.answer_due = false;
                    m.port_taken(who);
                    false
                }
                Some(Msg::Ended(run)) if run == m.run => m.ended(),
                Some(Msg::Health(run, h)) if run == m.run => {
                    m.health(h);
                    false
                }
                Some(_) => false,
            };
            if done {
                return;
            }
            m.say_still();
        }
    }
}

impl Machine {
    fn new(r: Runner) -> Machine {
        let now = Instant::now();
        let hostname = r.hostname.clone();
        Machine {
            r,
            phase: Phase::Port {
                since: now,
                next: now,
            },
            wanted: true,
            ports: None,
            placeholder: None,
            failures: VecDeque::new(),
            asking: Arc::default(),
            answer_due: false,
            run: 0,
            well: 0,
            held: None,
            hostname,
            still: None,
            put_off: false,
            logged: RefCell::default(),
            elsewhere: None,
        }
    }

    fn due(&self) -> Option<Instant> {
        match &self.phase {
            Phase::Down | Phase::Shell | Phase::Up(_) => None,
            Phase::Port { next, .. } => Some(*next),
            Phase::Wait(at) => Some(*at),
            Phase::Stopping { next, .. } => *next,
        }
    }

    fn time(&mut self) {
        let t = self.r.timing;
        match &mut self.phase {
            Phase::Port { since, .. } => {
                let since = *since;
                self.take_port(since);
            }
            Phase::Wait(_) => self.launch(),
            Phase::Stopping {
                child,
                signal,
                next,
                ..
            } => {
                spawn::signal(child.pid, *signal);
                *next = (*signal == libc::SIGTERM).then(|| Instant::now() + t.stop_kill);
                *signal = libc::SIGKILL;
            }
            Phase::Down | Phase::Shell | Phase::Up(_) => {}
        }
    }

    fn act(&mut self, a: Act) {
        if self.is_elsewhere() {
            return;
        }
        self.wanted = a != Act::Stop;
        if a != Act::Stop {
            // The user asks for it, so it gets its five tries again.
            self.failures.clear();
        }
        match (&mut self.phase, a) {
            (Phase::Up(_), Act::Start) => {}
            (Phase::Up(_), Act::Restart) => self.stop(Then::Start),
            (Phase::Up(_), Act::Stop) => self.stop(Then::Stay),
            (Phase::Stopping { then, .. }, _) => {
                if !matches!(then, Then::Quit) {
                    *then = if a == Act::Stop {
                        Then::Stay
                    } else {
                        Then::Start
                    };
                }
            }
            // The app keeps trying for the port also while the tool is stopped: it is held either way.
            (Phase::Port { .. }, Act::Stop) => self.set(State::Stopped, "Stopped", None),
            (Phase::Port { since, next }, _) => {
                *since = Instant::now();
                *next = *since;
                self.set(State::Starting, "Starting", None);
            }
            (Phase::Down | Phase::Shell | Phase::Wait(_), Act::Stop) => {
                self.phase = Phase::Down;
                self.set(State::Stopped, "Stopped", None);
            }
            // It is starting already.
            (Phase::Shell, _) => {}
            (Phase::Down | Phase::Wait(_), _) => self.launch(),
        }
    }

    // ------------------------------------------------------------ holding still for an update

    fn hold(&mut self, why: &'static str, still: Sender<()>) {
        self.held = Some(why);
        self.still = Some(still);
        match self.phase {
            Phase::Up(_) => self.stop(Then::Start),
            // Puts the start off, and says so.
            Phase::Shell | Phase::Wait(_) => self.launch(),
            Phase::Down if self.is_elsewhere() => self.launch(),
            // One that is stopping gets there when it has ended. The app keeps its port, or keeps trying for it.
            Phase::Stopping { .. } | Phase::Port { .. } | Phase::Down => {}
        }
    }

    fn say_still(&mut self) {
        if !matches!(self.phase, Phase::Up(_) | Phase::Stopping { .. }) {
            if let Some(s) = self.still.take() {
                let _ = s.send(());
            }
        }
    }

    /// Only a tool whose start was put off starts now: not one that the user stopped, or that would not run.
    fn release(&mut self) {
        self.held = None;
        self.still = None;
        if std::mem::take(&mut self.put_off) && self.wanted && matches!(self.phase, Phase::Down) {
            self.launch();
        }
    }

    /// Its port shows the pages of the Mac that this one has joined now. One that is held still looks when it is released, and every other
    /// one at its next start.
    fn role_changed(&mut self) {
        if matches!(self.phase, Phase::Down) && self.is_elsewhere() {
            self.launch();
        }
    }

    fn rename(&mut self, hostname: Option<String>) {
        if self.hostname != hostname {
            self.hostname = hostname;
            if matches!(self.phase, Phase::Up(_)) {
                self.stop(Then::Start);
            } else if self.elsewhere.is_some() {
                self.placeholder = None;
                self.not_running();
                if self.is_elsewhere() {
                    self.shared(|s| s.status.hostname = self.hostname.clone());
                }
            }
        }
    }

    /// One more line for a running tool. Never waits: a tool that does not read must still be stopped.
    fn tell(&mut self, line: &serde_json::Value) -> bool {
        let Phase::Up(Child { input: Some(w), .. }) = &mut self.phase else {
            return false;
        };
        // This short, it is written whole or not at all.
        w.write_all(format!("{line}\n").as_bytes()).is_ok()
    }

    fn quit(&mut self) -> bool {
        match &mut self.phase {
            Phase::Up(_) => self.stop(Then::Quit),
            Phase::Stopping { then, .. } => *then = Then::Quit,
            _ => return true,
        }
        false
    }

    // ------------------------------------------------------------ the port

    fn take_port(&mut self, since: Instant) {
        let t = self.r.timing;
        match ports::hold(self.r.tool.port) {
            Ok(l) => {
                self.ports = Some(l);
                self.not_running();
                if self.wanted {
                    self.launch();
                } else {
                    self.phase = Phase::Down;
                }
            }
            // An app that was just killed left tools that are still finishing. That is not worth a word yet.
            Err(_) if since.elapsed() < t.port_patience => {
                self.phase = Phase::Port {
                    since,
                    next: Instant::now() + t.port_try,
                };
            }
            Err(e) => {
                let port = self.r.tool.port;
                if e.kind() != std::io::ErrorKind::AddrInUse {
                    if self.wanted {
                        let what = format!("Port {port} cannot be used, trying again: {e}");
                        self.set(State::PortTaken, &what, None);
                    }
                } else if self.wanted {
                    // The answer comes as a message.
                    let tx = self.r.tx.clone();
                    let (helper, wait) = (&self.r.helper, t.holder_wait);
                    if ports::ask_holder(helper, port, wait, &self.asking, move |who| {
                        let _ = tx.send(Msg::Holder(who));
                    }) {
                        self.answer_due = true;
                    } else if !self.answer_due && !self.says_port_taken() {
                        // An earlier helper is stuck, so there will be no name.
                        self.port_taken(None);
                    }
                }
                self.phase = Phase::Port {
                    since,
                    next: Instant::now() + t.port_retry,
                };
            }
        }
    }

    fn says_port_taken(&self) -> bool {
        self.r.shared.lock().unwrap().status.state == State::PortTaken
    }

    fn port_taken(&mut self, who: Option<String>) {
        // It may be ours by now, or stopped by the user.
        if self.wanted && matches!(self.phase, Phase::Port { .. }) {
            let port = self.r.tool.port;
            let who = who.unwrap_or_else(|| "another program".into());
            let what = format!("Port {port} is used by {who}, trying again");
            self.set(State::PortTaken, &what, None);
        }
    }

    fn not_running(&mut self) {
        if let (Some(l), None) = (&self.ports, &self.placeholder) {
            let t = &self.r.tool;
            let answers = match &self.elsewhere {
                Some(away) => {
                    let (home, joining) = (self.r.home.clone(), away.joining.clone());
                    let still = move || keep::still(&home, &joining);
                    Placeholder::with(
                        l,
                        self.r.front.serves(Names {
                            tool: t.name.clone(),
                            title: t.title.clone(),
                            port: t.port,
                            hostname: self.hostname.clone(),
                            mac: away.to.clone(),
                            between: away.between.clone(),
                            cookies: format!("millryte-{}-", away.joining),
                            still: Box::new(still),
                        }),
                    )
                }
                None => {
                    let says = "is not running. Start it from the Millryte menu.";
                    Placeholder::start(l, format!("{} {says}\n", t.title))
                }
            };
            match answers {
                Ok(p) => self.placeholder = Some(p),
                Err(e) => crate::tell!(
                    "millryte: {}: cannot answer on its port: {e}",
                    self.r.tool.name
                ),
            }
        }
    }

    fn is_elsewhere(&self) -> bool {
        self.r.shared.lock().unwrap().status.state == State::Elsewhere
    }

    /// `to`: the Mac that this one has joined, as `mac.json` says. Then no tool starts (A12 of the agreement between two Macs), and its
    /// port shows the pages of that Mac.
    fn stays_down(&mut self, to: Option<keep::Away>) -> bool {
        if self.elsewhere != to {
            let joining = to.as_ref().map(|a| a.joining.clone());
            self.shared(|s| s.belongs_to(joining));
            self.elsewhere = to;
            self.placeholder = None;
            self.not_running();
        }
        let Some(away) = &self.elsewhere else {
            return false;
        };
        let what = format!("Uses the records on {}", away.to);
        self.phase = Phase::Down;
        // The menu opens the page by its custom name.
        self.set_and(State::Elsewhere, &what, None, |s| {
            s.status.hostname = self.hostname.clone();
        });
        true
    }

    // ------------------------------------------------------------ the process

    fn launch(&mut self) {
        if let Some(why) = self.held {
            self.put_off = true;
            self.phase = Phase::Down;
            return self.set(State::Stopped, why, None);
        }
        if self.ports.is_none() {
            let now = Instant::now();
            self.phase = Phase::Port {
                since: now,
                next: now,
            };
            return self.set(State::Starting, "Starting", None);
        }
        // Only so that nothing is asked of the login shell for it. A file that cannot be read now says nothing, and `launch_with` decides.
        if let Ok(away) = keep::away(&self.r.home) {
            if self.stays_down(away) {
                return;
            }
        }
        if !self.r.tool.program.is_file() {
            self.phase = Phase::Down;
            let what = format!("{} does not exist", self.r.tool.program.display());
            return self.set(State::Missing, "Not in this copy of Millryte", Some(what));
        }
        self.phase = Phase::Shell;
        self.set(State::Starting, "Starting", None);
        let tx = self.r.tx.clone();
        env::user_path(move |p| {
            let _ = tx.send(Msg::Path(p));
        });
    }

    fn launch_with(&mut self, path: &str) {
        // Read just before each start, and never kept: a tool that gets an old id ends with 78, and is not tried again.
        let mac = match keep::this_mac(&self.r.home) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                self.phase = Phase::Down;
                return self.set(State::Refused, "Will not start", Some(e.to_string()));
            }
            // Too many open files, for example. That passes, and it is tried again as after any other start that failed.
            Err(e) => return self.crashed(format!("it could not be started: {e}")),
        };
        // From the same read as the id. Nothing starts on an answer from before.
        if self.stays_down(mac.as_ref().and_then(|m| m.joined.clone())) {
            return;
        }
        if let Some(why) = old_records::left_behind(&self.r.home, &self.r.tool) {
            self.phase = Phase::Down;
            return self.set(State::Refused, "Will not start", Some(why));
        }
        self.placeholder = None;
        self.run += 1;
        match self.start(path, mac) {
            Ok(child) => {
                self.set_and(State::Starting, "Starting", None, |s| {
                    s.status.pid = Some(child.pid);
                    s.status.hostname = self.hostname.clone();
                });
                self.phase = Phase::Up(child);
            }
            Err(e) => {
                self.not_running();
                self.crashed(format!("it could not be started: {e}"));
            }
        }
    }

    fn start(&self, path: &str, mac: Option<keep::ThisMac>) -> Result<Child> {
        let (t, Some(ports)) = (&self.r.tool, &self.ports) else {
            return Err(std::io::ErrorKind::NotConnected.into());
        };
        let log = log_file(&self.r.home.join("logs"), t);
        // Files and not pipes: a tool that is finishing after the app has died can still write.
        let (err, log_from) = open_log(&log)?;
        let (out, _) = open_log(&log.with_extension("out.log"))?;
        let env = env::for_tool(std::env::vars_os(), path, &t.env);
        let (read, mut write) = std::io::pipe()?;
        let pid = spawn::start(&Program {
            path: &t.program,
            args: &["serve", "--from-app"],
            env: &env,
            dir: Some(&env::home()),
            fds: &[
                (read.as_fd(), 0),
                (out.as_fd(), 1),
                (err.as_fd(), 2),
                (ports[0].as_fd(), 3),
                (ports[1].as_fd(), 4),
            ],
        })?;
        update::started::add(&self.r.home, pid);
        drop(read);
        // Updates change `end_sign_ins` later (DEV-1647).
        let mut line = serde_json::json!({
            "agreement": AGREEMENT, "ports": [3, 4], "address": t.address(),
            "hostname": self.hostname, "changes": self.r.changes, "end_sign_ins": false,
        });
        // Not there at all in normal mode.
        if let Some(m) = mac {
            line["mac"] = serde_json::json!({ "id": m.id, "name": m.name });
        }
        // If it has ended already this fails, and the news of its end says why.
        let _ = write.write_all(format!("{line}\n").as_bytes());
        // For `tell`. The tool's end keeps its own mode.
        unsafe { libc::fcntl(write.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };

        let (run, tx) = (self.run, self.r.tx.clone());
        std::thread::spawn(move || {
            spawn::wait_until_ended(pid);
            let _ = tx.send(Msg::Ended(run));
        });
        let (checks, stop) = std::sync::mpsc::channel::<()>();
        let (tool, timing, tx) = (t.clone(), self.r.timing, self.r.tx.clone());
        std::thread::spawn(move || loop {
            let next = Instant::now() + timing.health_every;
            // The first question goes out at once. It waits in the socket until the tool accepts it.
            let answer = health::check(&tool, timing.health_wait);
            if tx.send(Msg::Health(run, answer)).is_err() {
                return;
            }
            let left = next.saturating_duration_since(Instant::now());
            if stop.recv_timeout(left) != Err(RecvTimeoutError::Timeout) {
                return;
            }
        });
        Ok(Child {
            pid,
            input: Some(write),
            _checks: checks,
            misses: 0,
            log_from,
        })
    }

    fn stop(&mut self, then: Then) {
        match std::mem::replace(&mut self.phase, Phase::Down) {
            Phase::Up(mut child) => {
                child.input = None;
                let next = Some(Instant::now() + self.r.timing.stop_term);
                self.phase = Phase::Stopping {
                    child,
                    then,
                    signal: libc::SIGTERM,
                    next,
                };
                self.set(State::Stopping, "Stopping", None);
            }
            other => self.phase = other,
        }
    }

    /// The process has ended. True when that was the last thing to wait for.
    fn ended(&mut self) -> bool {
        let (child, then) = match std::mem::replace(&mut self.phase, Phase::Down) {
            Phase::Up(c) => (c, None),
            Phase::Stopping { child, then, .. } => (child, Some(then)),
            other => {
                self.phase = other;
                return false;
            }
        };
        let exit = spawn::reap(child.pid);
        if matches!(then, Some(Then::Quit)) {
            self.shared(|s| s.status.pid = None);
            return true;
        }
        self.not_running();
        match then {
            Some(Then::Start) => self.launch(),
            Some(Then::Crashed(why)) => self.crashed(why),
            Some(_) => self.set(State::Stopped, "Stopped", None),
            None => {
                let log = log_file(&self.r.home.join("logs"), &self.r.tool);
                let said = last_line(&log, child.log_from);
                match exit {
                    // 64: it does not know this app. 78: it refuses its store. Trying again changes neither.
                    Exit::Code(64 | 78) => {
                        let why = said.unwrap_or_else(|| format!("{exit}, and it did not say why"));
                        let why = self.or_the_backup(why);
                        self.set(State::Refused, "Would not start", Some(why));
                    }
                    _ => self.crashed(match said {
                        Some(s) => format!("{exit}: {s}"),
                        None => exit.to_string(),
                    }),
                }
            }
        }
        false
    }

    /// Its first start after this Mac has left another one can be the one that brings its store up to date.
    fn or_the_backup(&self, why: String) -> String {
        match update::store::before_leaving(&self.r.home, &self.r.tool.name) {
            None => why,
            Some(at) => format!(
                "{}. When this Mac left the other one, Millryte made a backup of these records: {}. How to put it back is in Millryte's \
                 guide, docs/app.md",
                why.trim_end_matches('.'),
                at.display()
            ),
        }
    }

    fn crashed(&mut self, why: String) {
        let t = self.r.timing;
        let now = Instant::now();
        self.failures.push_back(now);
        while self
            .failures
            .front()
            .is_some_and(|f| now - *f > t.failure_window)
        {
            self.failures.pop_front();
        }
        let n = self.failures.len();
        if n >= t.failures {
            self.phase = Phase::Down;
            let what = format!("Stopped trying after {n} crashes");
            let why = self.or_the_backup(why);
            return self.set(State::GaveUp, &what, Some(why));
        }
        let at = now + t.restart_after * (1 << (n - 1));
        self.phase = Phase::Wait(at);
        self.set_and(State::Restarting, "Crashed", Some(why), |s| {
            s.retry_at = Some(at)
        });
    }

    fn health(&mut self, h: std::result::Result<Health, String>) {
        let limit = self.r.timing.health_misses;
        let Phase::Up(child) = &mut self.phase else {
            return;
        };
        match h {
            Ok(h) => {
                child.misses = 0;
                // Not while a new version is being checked: it can be taken back, and then the tool fails as before.
                if self.r.changes && self.well != self.run {
                    self.well = self.run;
                    update::store::has_started(&self.r.home, &self.r.tool.name);
                }
                self.shared(|s| {
                    s.status.version = Some(h.version);
                    s.status.stand_in = h.stand_in;
                    // Null after a restart does not mean that nobody used it before.
                    s.status.last_use = h.last_use.or(s.status.last_use.take());
                    s.status.unsent = h.unsent;
                });
                // Last, so that nobody sees it running without the rest.
                self.set(State::Running, "Running", None);
            }
            Err(why) => {
                child.misses += 1;
                if child.misses >= limit {
                    self.stop(Then::Crashed(format!(
                        "{limit} health checks failed: {why}"
                    )));
                } else {
                    self.shared(|s| {
                        s.status.reason = Some(format!("a health check failed: {why}"))
                    });
                }
            }
        }
    }

    // ------------------------------------------------------------ what others see

    fn set(&self, state: State, summary: &str, reason: Option<String>) {
        self.set_and(state, summary, reason, |_| {});
    }

    /// The state and all that belongs to it, in one step: whoever looks in between would take a tool that stops for one that runs
    /// without a name. The process and the name last as long as the state that they belong to.
    fn set_and(
        &self,
        state: State,
        summary: &str,
        reason: Option<String>,
        and: impl FnOnce(&mut Shared),
    ) {
        if state.needs_attention() || state == State::Restarting {
            // The menu shows this log when the user asks what is wrong, also when the tool never wrote a line.
            let why = reason
                .as_ref()
                .map(|r| format!(": {r}"))
                .unwrap_or_default();
            let what = format!("{summary}{why}");
            if self.logged.borrow().as_str() != what {
                let log = log_file(&self.r.home.join("logs"), &self.r.tool);
                if let Ok((mut f, _)) = open_log(&log) {
                    let _ = writeln!(f, "[{} millryte] {what}", clock());
                }
                self.logged.replace(what);
            }
        } else {
            self.logged.take();
        }
        self.shared(|s| {
            s.status.state = state;
            s.status.summary = summary.into();
            s.status.reason = reason;
            s.status.needs_attention = state.needs_attention();
            s.retry_at = None;
            if state != State::Running {
                s.status.hostname = None;
            }
            if !matches!(state, State::Running | State::Stopping) {
                s.status.pid = None;
            }
            and(s);
        });
    }

    fn shared(&self, f: impl FnOnce(&mut Shared)) {
        let mut s = self.r.shared.lock().unwrap();
        f(&mut s);
        #[cfg(test)]
        tests::SEEN.with_borrow_mut(|all| all.push(s.now()));
    }
}

/// The local time, such as `2026-12-22 22:14:05`.
pub(crate) fn clock() -> String {
    let mut text = [0u8; 32];
    let n = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut t: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut t);
        libc::strftime(
            text.as_mut_ptr().cast(),
            text.len(),
            c"%Y-%m-%d %H:%M:%S".as_ptr(),
            &t,
        )
    };
    String::from_utf8_lossy(&text[..n]).into_owned()
}

/// Open a log to add to, and give its length. A long one is put aside first.
fn open_log(path: &Path) -> Result<(File, u64)> {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > LOG_LIMIT) {
        let mut old = path.as_os_str().to_owned();
        old.push(".old");
        std::fs::rename(path, old)?;
    }
    let f = File::options().append(true).create(true).open(path)?;
    let from = f.metadata()?.len();
    Ok((f, from))
}

/// The last line written since `from`, cut to a length that fits a menu.
pub(crate) fn last_line(path: &Path, from: u64) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(from.max(len.saturating_sub(4096))))
        .ok()?;
    let mut all = Vec::new();
    f.take(4096).read_to_end(&mut all).ok()?;
    let all = String::from_utf8_lossy(&all);
    let line = all.lines().map(str::trim).rfind(|l| !l.is_empty())?;
    let short: String = line.chars().take(300).collect();
    Some(short)
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Every status that somebody could have seen of the machines of this test.
        pub(super) static SEEN: RefCell<Vec<ToolStatus>> = const { RefCell::new(vec![]) };
    }

    #[test]
    fn nobody_sees_a_state_without_what_belongs_to_it() {
        const NAME: &str = "floor.example.test";
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("logs")).unwrap();
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        // It ends at once, because there is no file `serve`.
        let tool: ToolConfig = serde_json::from_value(serde_json::json!({
            "name": "floor", "title": "Floor", "port": port, "program": "/bin/cat"
        }))
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut m = Machine::new(Runner {
            changes: true,
            hostname: Some(NAME.into()),
            front: Arc::default(),
            shared: Arc::new(Mutex::new(Shared::new(&tool, d.path()))),
            tool,
            timing: Timing::default(),
            home: d.path().into(),
            helper: "/no/such/helper".into(),
            tx,
            rx,
        });
        m.ports = Some(ports::tests::hold_again(port));
        // What the threads of the machine report is not read here: the test says itself what happens, and when.
        let healthy = |m: &mut Machine| {
            m.launch_with("/usr/bin:/bin");
            let h = serde_json::json!({
                "agreement": AGREEMENT, "tool": "floor", "version": "1", "status": "ok", "safe_mode": false
            });
            m.health(Ok(serde_json::from_value(h).unwrap()));
        };
        // It crashes, is stopped because it gets another name, and is stopped by the user.
        healthy(&mut m);
        m.ended();
        healthy(&mut m);
        m.rename(None);
        m.ended();
        m.rename(Some(NAME.into()));
        healthy(&mut m);
        m.act(Act::Stop);
        m.ended();

        let seen = SEEN.take();
        let of = |state| seen.iter().filter(move |s| s.state == state);
        for state in [State::Running, State::Stopping, State::Restarting] {
            assert!(of(state).count() > 0, "{state:?} was never there: {seen:?}");
        }
        for s in of(State::Running) {
            assert!(s.pid.is_some() && s.hostname.is_some(), "{s:?}");
        }
        for s in of(State::Stopping) {
            assert!(s.pid.is_some() && s.hostname.is_none(), "{s:?}");
        }
        for s in of(State::Starting) {
            assert_eq!(s.pid.is_some(), s.hostname.is_some(), "{s:?}");
        }
        for s in of(State::Restarting) {
            assert!(s.pid.is_none() && s.hostname.is_none(), "{s:?}");
            assert!(s.summary.contains("starting again in"), "{s:?}");
        }
        for s in of(State::Stopped) {
            assert!(s.pid.is_none() && s.hostname.is_none(), "{s:?}");
        }
    }

    #[test]
    fn a_tool_that_waits_for_its_path_or_its_next_try_does_not_start_during_a_hold() {
        for phase in [Phase::Shell, Phase::Wait(Instant::now())] {
            let d = tempfile::tempdir().unwrap();
            let tool: ToolConfig = serde_json::from_value(serde_json::json!({
                "name": "floor", "title": "Floor", "port": 1, "program": "/no/such/tool"
            }))
            .unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            let mut m = Machine::new(Runner {
                changes: true,
                hostname: None,
                front: Arc::default(),
                shared: Arc::new(Mutex::new(Shared::new(&tool, d.path()))),
                tool,
                timing: Timing::default(),
                home: d.path().into(),
                helper: "/no/such/helper".into(),
                tx,
                rx,
            });
            m.phase = phase;
            let (tell, still) = std::sync::mpsc::channel();
            m.hold("Stopped for an update", tell);
            m.say_still();
            still.try_recv().unwrap();
            // Its PATH, when it comes, finds nobody waiting for it, and there is no next try.
            assert!(matches!(m.phase, Phase::Down) && m.due().is_none());
            let now = m.r.shared.lock().unwrap().now();
            assert_eq!(now.summary, "Stopped for an update");
            let link = serde_json::json!({ "open": "a ticket" });
            assert!(!m.tell(&link), "nobody is there to send a sign-in link");
            m.release();
            assert!(!matches!(m.phase, Phase::Down), "it starts now");
        }
    }

    #[test]
    fn a_taken_port_is_said_also_while_an_earlier_helper_is_stuck() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("logs")).unwrap();
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let tool: ToolConfig = serde_json::from_value(serde_json::json!({
            "name": "floor", "title": "Floor", "port": port, "program": "/no/such/tool"
        }))
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut m = Machine::new(Runner {
            changes: true,
            hostname: None,
            front: Arc::default(),
            shared: Arc::new(Mutex::new(Shared::new(&tool, d.path()))),
            tool,
            timing: Timing {
                port_patience: std::time::Duration::ZERO,
                ..Timing::default()
            },
            home: d.path().into(),
            helper: "/no/such/helper".into(),
            tx,
            rx,
        });
        m.asking.store(true, std::sync::atomic::Ordering::SeqCst);
        m.answer_due = true;
        m.take_port(Instant::now());
        assert!(!m.says_port_taken(), "the answer is still to come");
        m.answer_due = false;
        m.take_port(Instant::now());
        let says = m.r.shared.lock().unwrap().now().summary;
        assert_eq!(
            says,
            format!("Port {port} is used by another program, trying again")
        );
    }

    #[test]
    fn a_tool_that_does_not_read_never_blocks_its_thread() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("logs")).unwrap();
        let program = d.path().join("deaf");
        std::fs::write(&program, "#!/bin/sh\nexec sleep 60\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let tool: ToolConfig = serde_json::from_value(serde_json::json!({
            "name": "floor", "title": "Floor", "port": port, "program": program
        }))
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut m = Machine::new(Runner {
            changes: true,
            hostname: None,
            front: Arc::default(),
            shared: Arc::new(Mutex::new(Shared::new(&tool, d.path()))),
            tool,
            timing: Timing::default(),
            home: d.path().into(),
            helper: "/no/such/helper".into(),
            tx,
            rx,
        });
        let line = serde_json::json!({ "open": "0".repeat(32) });
        assert!(!m.tell(&line), "it does not run");
        m.ports = Some(ports::tests::hold_again(port));
        let child = m.start("/usr/bin:/bin", None).unwrap();
        let pid = child.pid;
        m.phase = Phase::Up(child);
        let (done, all) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let told = (0..10_000).filter(|_| m.tell(&line)).count();
            let _ = done.send(told);
        });
        let told = all.recv_timeout(std::time::Duration::from_secs(20));
        spawn::signal(pid, libc::SIGKILL);
        let told = told.expect("a write to a full pipe waits");
        assert!(told > 0 && told < 10_000, "{told}");
    }

    #[test]
    fn on_a_joined_mac_the_port_answers_for_the_other_one_by_the_names_of_now() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("logs")).unwrap();
        keep::has_joined(d.path(), "one");
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let tool: ToolConfig = serde_json::from_value(serde_json::json!({
            "name": "floor", "title": "Floor", "port": port, "program": "/bin/cat"
        }))
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared::new(&tool, d.path())));
        let mut m = Machine::new(Runner {
            changes: true,
            hostname: Some("old.example.test".into()),
            front: Arc::default(),
            shared: shared.clone(),
            tool,
            timing: Timing::default(),
            home: d.path().into(),
            helper: "/no/such/helper".into(),
            tx,
            rx,
        });
        m.ports = Some(ports::tests::hold_again(port));
        // No link leads anywhere here, so whoever may ask is told to wait.
        let says = |host: &str| {
            use std::io::Read;
            let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(c, "GET / HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
            let mut all = String::new();
            c.read_to_string(&mut all).unwrap();
            all
        };
        let waits = |host: &str| says(host).contains("Millryte is still starting");
        let name = || {
            let s = shared.lock().unwrap();
            (s.status.state, s.status.hostname.clone())
        };
        let own = format!("floor.localhost:{port}");
        m.not_running();
        assert!(says(&own).contains("Floor is not running. Start it from the Millryte menu."));
        m.launch();
        assert!(waits(&own) && waits("old.example.test"));
        assert_eq!(name(), (State::Elsewhere, Some("old.example.test".into())));
        m.rename(Some("new.example.test".into()));
        assert!(waits(&own) && waits("new.example.test"));
        assert!(says("old.example.test").starts_with("HTTP/1.1 403 "));
        assert_eq!(name(), (State::Elsewhere, Some("new.example.test".into())));
        // What a click came to is noted only while the page is still the one of that click.
        let note = |of: Option<&str>| {
            let mut s = shared.lock().unwrap();
            (s.note(of, Some("a note")), s.status.note.clone())
        };
        let noted = || shared.lock().unwrap().status.note.clone();
        let joining = shared.lock().unwrap().joining().map(String::from);
        assert!(joining.is_some());
        assert_eq!(note(None), (false, None), "from before it joined");
        assert_eq!(note(joining.as_deref()), (true, Some("a note".into())));
        m.launch();
        assert_eq!(noted().as_deref(), Some("a note"), "the same joining");
        keep::has_joined(d.path(), "two");
        m.launch();
        assert_eq!(noted(), None, "joined again");
        assert_eq!(note(joining.as_deref()), (false, None));
        let joining = shared.lock().unwrap().joining().map(String::from);
        assert!(note(joining.as_deref()).0);
        // It has left. Until the tool runs, its port says what it says on any Mac.
        assert!(!m.stays_down(None));
        assert_eq!(noted(), None);
        assert_eq!(note(joining.as_deref()), (false, None));
        assert!(note(None).0);
        assert!(says(&own).contains("Floor is not running. Start it from the Millryte menu."));
    }

    #[test]
    fn only_lines_of_this_start_count() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.log");
        std::fs::write(&p, "from an earlier start\n").unwrap();
        let (mut f, from) = open_log(&p).unwrap();
        assert_eq!(last_line(&p, from), None);
        writeln!(f, "first\nthis store is version 10\n").unwrap();
        assert_eq!(
            last_line(&p, from).as_deref(),
            Some("this store is version 10")
        );
    }

    #[test]
    fn a_long_log_is_put_aside() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.log");
        File::create(&p).unwrap().set_len(LOG_LIMIT + 1).unwrap();
        assert_eq!(open_log(&p).unwrap().1, 0);
        assert!(d.path().join("a.log.old").exists());
    }
}
