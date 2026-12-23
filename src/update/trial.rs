//! Trying a new version on copies of the stores (D-32, part 3). The tools it runs never go through the supervisor, so
//! nothing that shows tools can show one of these. The real stores are only read.

use super::journal::{self, Change, Owner, Pen};
use super::look::{self, Looker};
use super::store::{self, Problem};
use super::{CalledOff, Patience, Step};
use crate::config::{Config, ToolConfig};
use crate::health::{self, Miss, Store};
use crate::ports::{self, Listeners};
use crate::spawn::{self, Program};
use crate::{env, AGREEMENT};
use std::fs::File;
use std::io::Write;
use std::net::{Ipv4Addr, TcpListener};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(super) fn folder(home: &Path) -> PathBuf {
    home.join("trial")
}

/// The tools that trials run now, for an app that quits: it stops them as it stops its own.
struct Trials {
    running: Vec<(PathBuf, i32)>,
    quitting: Vec<PathBuf>,
}

static TRIALS: Mutex<Trials> = Mutex::new(Trials {
    running: vec![],
    quitting: vec![],
});

impl Trials {
    /// One that is in the list has not been reaped, so its number cannot belong to another program yet.
    fn signal(&self, home: &Path, signal: i32) -> bool {
        let mine = self.running.iter().filter(|(h, _)| h == home);
        mine.map(|(_, pid)| spawn::signal(*pid, signal)).count() > 0
    }
}

fn started(home: &Path, pid: i32) {
    super::started::add(home, pid);
    let mut t = TRIALS.lock().unwrap();
    t.running.push((home.into(), pid));
    if t.quitting.iter().any(|h| h == home) {
        spawn::signal(pid, libc::SIGKILL);
    }
}

fn reap(pid: i32) -> spawn::Exit {
    spawn::wait_until_ended(pid);
    TRIALS.lock().unwrap().running.retain(|(_, p)| *p != pid);
    spawn::reap(pid)
}

/// The app is quitting: ask the tools of a trial to stop.
pub(super) fn ask_to_stop(home: &Path) {
    let mut t = TRIALS.lock().unwrap();
    t.quitting.push(home.into());
    t.signal(home, libc::SIGTERM);
}

/// End those that have not stopped after this long.
pub(super) fn stop(home: &Path, patience: Duration) {
    for (wait, signal) in [(patience, libc::SIGKILL), (Duration::from_secs(1), 0)] {
        let until = Instant::now() + wait;
        while Instant::now() < until {
            if !TRIALS.lock().unwrap().signal(home, 0) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        TRIALS.lock().unwrap().signal(home, signal);
    }
}

/// End what a trial left running when its app died. Known by what it has open, a trial's own copy, and by the name of its
/// program, both times it is looked at: a number alone could belong to another program by now.
pub(super) fn end_leftovers(home: &Path, looker: &Looker, names: &[String]) {
    let Ok(all) = std::fs::read_dir(folder(home)) else {
        return;
    };
    let copies: Vec<PathBuf> = all
        .flatten()
        .map(|e| e.path().join("copy.db"))
        .filter(|p| p.is_file())
        .collect();
    if copies.is_empty() {
        return;
    }
    let look = || -> Vec<look::Program> {
        let who = looker.who(&copies, look::LIMIT).unwrap_or_else(|_| {
            eprintln!("millryte: macOS did not say whether a trial's tool is left");
            vec![]
        });
        let mut who: Vec<_> = who.into_iter().map(|(p, _)| p).collect();
        who.retain(|p| names.contains(&p.name));
        who
    };
    let first = look();
    if first.is_empty() {
        return;
    }
    // Its input is closed since its app died, so one that behaves is about to end.
    std::thread::sleep(Duration::from_secs(1));
    for p in look().iter().filter(|p| first.contains(p)) {
        eprintln!("millryte: {p} was left by a trial, and is ended");
        spawn::signal(p.pid, libc::SIGKILL);
    }
}

/// What to try.
pub struct Attempt<'a> {
    pub now: &'a Config,
    pub new: &'a Config,
    /// The app's versions, for the journal.
    pub from: &'a str,
    pub to: &'a str,
    /// The tools that are healthy now. The store of each must be where the table says.
    pub healthy: &'a [String],
    pub patience: Patience,
    pub step: Step<'a>,
}

/// Every tool ran on a copy. The journal still says `trying`: go on with `hold`, or `end`.
#[must_use]
#[derive(Debug)]
pub struct Tried {
    pub(super) pen: Pen,
    /// Of this update, also in the journal.
    pub id: String,
    /// The stores that the new version takes to another version.
    pub changes: Vec<Change>,
    /// Those stores, by the tool's name.
    pub stores: Vec<(String, PathBuf)>,
}

impl Tried {
    pub fn end(self) {
        super::clear(&self.pen);
    }
}

/// Run every tool of the new version on a copy of its store, after the current version has run on the same copy.
pub fn run(a: &Attempt) -> Result<Tried, CalledOff> {
    let home = &a.now.home;
    let later = |e: std::io::Error| CalledOff::Later(format!("The update could not start: {e}"));
    let pen = Pen::take(home, Owner::App).map_err(later)?;
    let id = pen.begin(a.from, a.to).map_err(later)?;
    (a.step)("trying");
    let tried = all(a);
    // Before the journal is cleared, or a crash in between would leave them.
    if let Err(e) = store::remove(&folder(home), store::PATIENCE) {
        eprintln!("millryte: the copies of a trial could not be deleted: {e}");
    }
    (a.step)("copies deleted");
    match tried {
        Ok((changes, stores)) => Ok(Tried {
            pen,
            id,
            changes,
            stores,
        }),
        Err(e) => {
            super::clear(&pen);
            Err(e)
        }
    }
}

type Stores = (Vec<Change>, Vec<(String, PathBuf)>);

fn all(a: &Attempt) -> Result<Stores, CalledOff> {
    let at = folder(&a.now.home);
    let later = |e: std::io::Error| CalledOff::Later(format!("No copies could be made: {e}"));
    store::remove(&at, store::PATIENCE).map_err(later)?;
    journal::before_the_end(&a.now.home, || store::folder(&at)).map_err(later)?;

    // Everything that can be known without running anything comes first.
    let mut found = vec![];
    let mut bytes = 0;
    for new in &a.new.tools {
        let now = a.now.tools.iter().find(|t| t.name == new.name);
        let place = now.unwrap_or(new).store_path();
        let place = place.map_err(|e| CalledOff::Later(format!("{}: {e}", new.title)))?;
        let there = place.exists();
        if there {
            let about = store::about(&place).map_err(|e| not_now(new, e))?;
            bytes += about.1;
        } else if a.healthy.contains(&new.name) {
            // Otherwise the trial would pass without having tried anything.
            return Err(CalledOff::Later(format!(
                "{} is running, but there is no store at {}",
                new.title,
                place.display()
            )));
        }
        found.push((now, new, place, there));
    }
    store::room(&at, bytes).map_err(|e| CalledOff::Later(sentence(&e.to_string())))?;

    let (tell, told) = channel();
    env::user_path(move |p| {
        let _ = tell.send(p);
    });
    let path = told.recv().unwrap_or_default();
    let each: Vec<_> = std::thread::scope(|s| {
        let all: Vec<_> = found
            .iter()
            .map(|(now, new, place, there)| {
                let (at, path) = (at.join(&new.name), &path);
                let real = there.then_some(place.as_path());
                s.spawn(move || one(a, *now, new, real, &at, path))
            })
            .collect();
        all.into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(CalledOff::Later("The trial itself failed".into())))
            })
            .collect()
    });
    let (mut changes, mut stores) = (vec![], vec![]);
    for (r, (_, new, place, there)) in each.into_iter().zip(&found) {
        let (from, to) = r?;
        // A store that does not exist yet has nothing that could be put back.
        if from != to && *there {
            let tool = new.name.clone();
            stores.push((tool.clone(), place.clone()));
            changes.push(Change { tool, from, to });
        }
    }
    Ok((changes, stores))
}

fn not_now(t: &ToolConfig, e: Problem) -> CalledOff {
    CalledOff::Later(format!("{}: {e}", t.title))
}

fn sentence(s: &str) -> String {
    let mut c = s.chars();
    let first = c.next().map(|f| f.to_uppercase().to_string());
    first.unwrap_or_default() + c.as_str()
}

/// The versions of one tool's store, before and after.
fn one(
    a: &Attempt,
    now: Option<&ToolConfig>,
    new: &ToolConfig,
    real: Option<&Path>,
    at: &Path,
    path: &str,
) -> Result<(i64, i64), CalledOff> {
    let step = |s: &str| (a.step)(&format!("{} {s}", new.name));
    // An app that is quitting deletes them, so none is made after that.
    let made = journal::before_the_end(&a.now.home, || store::folder(at));
    made.map_err(|e| not_now(new, e.into()))?;
    let copy = at.join("copy.db");
    if let Some(real) = real {
        store::copy(real, &copy).map_err(|e| not_now(new, e))?;
    }
    step("copied");
    let before = match now {
        // It runs on the real store already, so if this fails, the new version is not to blame.
        Some(now) => {
            let up = || step("current version up");
            let r = start(now, &copy, at, &a.now.home, path, &a.patience, up);
            let r = r.map_err(|why| {
                let what = "the version you have now did not run on a copy of its data";
                CalledOff::Later(format!("{}: {what}: {why}", new.title))
            })?;
            step("current version down");
            Some(r)
        }
        None => None,
    };
    let bad = |why: String| CalledOff::Bad {
        tool: new.name.clone(),
        why: format!("{}: {why}", new.title),
    };
    let up = || step("new version up");
    let after = start(new, &copy, at, &a.now.home, path, &a.patience, up).map_err(bad)?;
    step("new version down");
    let Some(before) = before else {
        return Ok((after.version, after.version));
    };
    for (what, n) in &before.counts {
        match after.counts.get(what) {
            Some(m) if m != n => {
                return Err(bad(format!("it counts {m} {what}, and there are {n}")));
            }
            Some(_) => {}
            // A name keeps its meaning for good (part 3), and rows that nobody counts could be gone.
            None => return Err(bad(format!("it no longer says how many {what} there are"))),
        }
    }
    Ok((before.version, after.version))
}

/// A port that is free on both addresses, held.
fn spare() -> std::io::Result<(Listeners, u16)> {
    let mut last = std::io::ErrorKind::AddrInUse.into();
    for _ in 0..50 {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port();
        match ports::hold(port) {
            Ok(l) => return Ok((l, port)),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Run a tool on a copy until it has answered, stop it, and give what it said about the store.
fn start(
    t: &ToolConfig,
    copy: &Path,
    at: &Path,
    home: &Path,
    path: &str,
    p: &Patience,
    up: impl Fn(),
) -> Result<Store, String> {
    let (on, port) = spare().map_err(|e| format!("no free port: {e}"))?;
    let r = with_port(t, copy, at, home, path, p, up, &on, port);
    // What a tool says about itself can hold its address, or a link.
    r.map_err(|why| {
        if why.contains("://") || why.contains(&port.to_string()) {
            "it did not run, and what it said holds an address that is no use to anyone".into()
        } else {
            why
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn with_port(
    t: &ToolConfig,
    copy: &Path,
    at: &Path,
    home: &Path,
    path: &str,
    p: &Patience,
    up: impl Fn(),
    on: &Listeners,
    port: u16,
) -> Result<Store, String> {
    if !t.program.is_file() {
        return Err("its program is missing".into());
    }
    let Some(place) = &t.store else {
        return Err("the table does not say where its store is".into());
    };
    let mut t = t.clone();
    t.port = port;
    // Last, so that nothing in the table can point it at another store.
    let text = |p: &Path| p.to_str().map(str::to_owned).ok_or("not a usable path");
    t.env.insert(place.variable.clone(), text(copy)?);
    t.env.insert("MILLRYTE_SAFE_MODE".into(), "1".into());
    t.env.insert("MILLRYTE_HOME".into(), text(at)?);
    let env = env::for_tool(std::env::vars_os(), path, &t.env);

    let failed = |e: std::io::Error| format!("it could not be started: {e}");
    let said = at.join("said.log");
    let log = File::create(&said).map_err(failed)?;
    let (read, mut write) = std::io::pipe().map_err(failed)?;
    let pid = spawn::start(&Program {
        path: &t.program,
        args: &["serve", "--from-app"],
        env: &env,
        dir: Some(&env::home()),
        fds: &[
            (read.as_fd(), 0),
            (log.as_fd(), 2),
            (on[0].as_fd(), 3),
            (on[1].as_fd(), 4),
        ],
    })
    .map_err(failed)?;
    started(home, pid);
    drop(read);
    let line = serde_json::json!({
        "agreement": AGREEMENT, "ports": [3, 4], "address": t.address(),
        "hostname": null, "changes": false, "end_sign_ins": false,
    });
    let _ = write.write_all(format!("{line}\n").as_bytes());
    let (tell, ended) = channel();
    std::thread::spawn(move || {
        spawn::wait_until_ended(pid);
        let _ = tell.send(());
    });

    let until = Instant::now() + p.first_answer;
    let mut wrong: Option<Instant> = None;
    let answer = loop {
        let why = match health::check_trial(&t, p.health_wait) {
            Ok(h) => break Ok(h),
            Err(Miss::Wrong(why)) => {
                wrong.get_or_insert_with(Instant::now);
                why
            }
            // macOS can take half a minute to check a new program before it lets it start.
            Err(Miss::Silent(why)) => why,
        };
        if ended.recv_timeout(p.between).is_ok() {
            let how = reap(pid);
            return Err(match crate::tool::last_line(&said, 0) {
                Some(s) => format!("{how}: {s}"),
                None => how.to_string(),
            });
        }
        if wrong.is_some_and(|w| w.elapsed() >= p.wrong) || Instant::now() > until {
            break Err(why);
        }
    };
    if answer.is_ok() {
        up();
    }
    // Closing its input asks it to stop (part 2).
    drop(write);
    for (wait, signal) in [(p.stop_term, libc::SIGTERM), (p.stop_kill, libc::SIGKILL)] {
        if ended.recv_timeout(wait).is_ok() {
            break;
        }
        spawn::signal(pid, signal);
    }
    // Not waited for without a limit: one that is stuck in the kernel does not end.
    let (tell, gone) = channel();
    std::thread::spawn(move || {
        reap(pid);
        let _ = tell.send(());
    });
    if gone.recv_timeout(Duration::from_secs(10)).is_err() {
        return Err("it could not be stopped".into());
    }

    let mut store = answer?.store.ok_or("it says nothing about its store")?;
    let real = store::version_of_copy(copy).map_err(|e| e.to_string())?;
    if store.version != real {
        return Err(format!(
            "it says that its store is version {}, and it is {real}",
            store.version
        ));
    }
    store.version = real;
    Ok(store)
}
