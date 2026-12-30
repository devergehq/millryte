//! Trying a new version on copies of the stores (D-32, part 3). The tools it runs never go through the supervisor, so
//! nothing that shows tools can show one of these. The real stores are only read.

use super::journal::{self, Change, Owner, Pen};
use super::look::{self, Looker};
use super::store::{self, Problem};
use super::{CalledOff, Patience, Step};
use crate::config::{Config, ToolConfig};
use crate::health::{self, Health, Miss, Store};
use crate::old_records;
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
            crate::tell!("millryte: macOS did not say whether a trial's tool is left");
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
        crate::tell!("millryte: {p} was left by a trial, and is ended");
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
    /// Tools that are broken already, and whose stores may change version all the same: the user said so.
    pub agreed: &'a [String],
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
    /// The stores that the new version takes to another version, or may.
    pub changes: Vec<Change>,
    /// Those stores, by the tool's name.
    pub stores: Vec<(String, PathBuf)>,
    /// The tools that are broken already. Nothing says whether the new version works for them.
    pub unchecked: Vec<String>,
}

impl Tried {
    pub fn end(self) {
        super::clear(&self.pen);
    }
}

/// Run every tool of the new version on a copy of its store, after the current version has run on the same copy. A tool whose
/// current version does not run there is broken already: it must not stop an update that could repair it.
pub fn run(a: &Attempt) -> Result<Tried, CalledOff> {
    let home = &a.now.home;
    let later = |e: std::io::Error| CalledOff::Later(format!("The update could not start: {e}"));
    let pen = Pen::take(home, Owner::App).map_err(later)?;
    let id = pen.begin(a.from, a.to).map_err(later)?;
    (a.step)("trying");
    let tried = all(a);
    // Before the journal is cleared, or a crash in between would leave them.
    if let Err(e) = store::remove(&folder(home), store::PATIENCE) {
        crate::tell!("millryte: the copies of a trial could not be deleted: {e}");
    }
    (a.step)("copies deleted");
    match tried {
        Ok(all) => Ok(Tried {
            pen,
            id,
            changes: all.changes,
            stores: all.stores,
            unchecked: all.unchecked,
        }),
        Err(e) => {
            super::clear(&pen);
            Err(e)
        }
    }
}

#[derive(Default)]
struct All {
    changes: Vec<Change>,
    stores: Vec<(String, PathBuf)>,
    unchecked: Vec<String>,
}

fn all(a: &Attempt) -> Result<All, CalledOff> {
    let at = folder(&a.now.home);
    let later = |e: std::io::Error| CalledOff::Later(format!("No copies could be made: {e}"));
    store::remove(&at, store::PATIENCE).map_err(later)?;
    journal::before_the_end(&a.now.home, || store::folder(&at)).map_err(later)?;

    // Everything that can be known without running anything comes first.
    let mut found = vec![];
    let mut bytes = 0;
    // On a Mac that has joined another one, no tool runs and no store is changed. Its own records are set aside, or are about to be, and no
    // backup may ever be put into their old place. The same where nobody can tell whether the records are still this Mac's.
    let away = crate::link::keep::leaves_stores_alone(&a.now.home)
        .map_err(|e| CalledOff::Later(sentence(&e.to_string())))?;
    for new in &a.new.tools {
        let now = a.now.tools.iter().find(|t| t.name == new.name);
        let place = now.unwrap_or(new).store_path();
        let place = place.map_err(|e| CalledOff::Later(format!("{}: {e}", new.title)))?;
        let there = !away && place.exists();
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
    let mut all = All::default();
    let (mut ask, mut may) = (vec![], false);
    for (r, (_, new, place, there)) in each.into_iter().zip(&found) {
        let one = r?;
        let tool = new.name.clone();
        // A store that does not exist yet has nothing that could be put back.
        let changes = (one.from != one.to || one.may) && *there;
        // One that is healthy in the app is checked after the exchange, like the others.
        if one.broken && !a.healthy.contains(&tool) {
            all.unchecked.push(tool.clone());
            if changes && !a.agreed.contains(&tool) {
                ask.push(tool.clone());
                may |= one.may;
            }
        }
        if changes {
            all.stores.push((tool.clone(), place.clone()));
            let (from, to) = (one.from, one.to);
            all.changes.push(Change { tool, from, to });
        }
    }
    // Last, so that nobody is asked about an update that cannot be done.
    if !ask.is_empty() {
        return Err(CalledOff::Ask { tools: ask, may });
    }
    Ok(all)
}

fn not_now(t: &ToolConfig, e: Problem) -> CalledOff {
    CalledOff::Later(format!("The data of {} could not be copied: {e}", t.title))
}

fn sentence(s: &str) -> String {
    let mut c = s.chars();
    let first = c.next().map(|f| f.to_uppercase().to_string());
    first.unwrap_or_default() + c.as_str()
}

/// What the trial of one tool found.
struct One {
    /// The versions of its store, before and after.
    from: i64,
    to: i64,
    /// Its current version does not run on the copy.
    broken: bool,
    /// The new one does not either, and left the copy at its version. Once installed it may start and change the store.
    may: bool,
}

/// Why a tool did not run on a copy.
enum Not {
    /// It did not do what it should.
    Works(String),
    /// Something else was in the way, which says nothing about the tool.
    Tried(String),
}

fn one(
    a: &Attempt,
    now: Option<&ToolConfig>,
    new: &ToolConfig,
    real: Option<&Path>,
    at: &Path,
    path: &str,
) -> Result<One, CalledOff> {
    let step = |s: &str| (a.step)(&format!("{} {s}", new.name));
    let copy = at.join("copy.db");
    let fresh = || {
        // An app that is quitting deletes them, so none is made after that.
        let made = journal::before_the_end(&a.now.home, || store::folder(at));
        made.map_err(|e| not_now(new, e.into()))?;
        real.map_or(Ok(()), |real| {
            store::copy(real, &copy).map_err(|e| not_now(new, e))
        })
    };
    let run = |t: &ToolConfig, up: &str| {
        let h = start(t, &copy, at, &a.now.home, path, &a.patience, None, || {
            step(up)
        })?;
        Ok(h.store.unwrap_or_default())
    };
    let later = |why: String| CalledOff::Later(format!("{}: {why}", new.title));
    let bad = |why: String| CalledOff::Bad {
        tool: new.name.clone(),
        why: format!("{}: {why}", new.title),
    };
    fresh()?;
    step("copied");
    let before = match now.map(|now| run(now, "current version up")) {
        None => None,
        Some(Ok(before)) => {
            step("current version down");
            Some(before)
        }
        Some(Err(Not::Tried(why))) => return Err(later(why)),
        Some(Err(Not::Works(why))) => {
            // What it did to the copy before it failed is not the new version's.
            store::remove(at, store::PATIENCE).map_err(|e| not_now(new, e.into()))?;
            fresh()?;
            step("copied again");
            return broken(
                a,
                new,
                real.is_some(),
                &copy,
                &why,
                run(new, "new version up"),
            );
        }
    };
    let after = run(new, "new version up").map_err(|e| match e {
        Not::Works(why) => bad(why),
        Not::Tried(why) => later(why),
    })?;
    step("new version down");
    let Some(before) = before else {
        return Ok(One {
            from: after.version,
            to: after.version,
            broken: false,
            may: false,
        });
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
    Ok(One {
        from: before.version,
        to: after.version,
        broken: false,
        may: false,
    })
}

/// The current version does not run on a copy, because of `why`. `ran` is how the new one did on a fresh one.
fn broken(
    a: &Attempt,
    new: &ToolConfig,
    there: bool,
    copy: &Path,
    why: &str,
    ran: Result<Store, Not>,
) -> Result<One, CalledOff> {
    let later = |why: &str| CalledOff::Later(format!("{}: {why}", new.title));
    let own = format!("the version you have now did not run on a copy of its data: {why}");
    let works = match ran {
        Ok(_) => true,
        Err(Not::Works(_)) => false,
        Err(Not::Tried(why)) => return Err(later(&why)),
    };
    let same = One {
        from: 0,
        to: 0,
        broken: true,
        may: false,
    };
    if !there {
        return Ok(same);
    }
    let real = a.now.tools.iter().find(|t| t.name == new.name);
    let real = real.unwrap_or(new).store_path().map_err(later)?;
    // Nothing in it can be lost.
    let healthy = a.healthy.contains(&new.name);
    if !healthy && store::holds_nothing(&real).map_err(|e| not_now(new, e))? {
        return Ok(same);
    }
    let from = store::about(&real).map_err(|e| not_now(new, e))?.0;
    // Also of one that failed: it can have upgraded the store first.
    let to = store::version_of_copy(copy).map_err(|e| CalledOff::Bad {
        tool: new.name.clone(),
        why: format!("{}: it damaged a copy of its data: {e}", new.title),
    })?;
    // It runs in the app, so the copy may be to blame. Without a trial its data must not change, and it has to be healthy again
    // afterwards, which a new version that fails here would not be.
    if healthy && (!works || from != to) {
        return Err(later(&own));
    }
    crate::tell!("millryte: {}: {own}", new.title);
    let may = !works && from == to;
    Ok(One {
        from,
        to,
        may,
        ..same
    })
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

/// Whether macOS has no process, memory or open file left for a program. That says nothing about the program.
fn no_room(e: &std::io::Error) -> bool {
    let short = [libc::EAGAIN, libc::ENOMEM, libc::EMFILE, libc::ENFILE];
    e.raw_os_error().is_some_and(|n| short.contains(&n))
}

/// What a tool says of the records it has. Two Macs compare it when the records move from one to the other.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Says {
    pub version: i64,
    pub counts: std::collections::BTreeMap<String, i64>,
    pub old_rows_mac: Option<String>,
}

impl Says {
    pub fn of(h: &Health) -> Says {
        let s = h.store.clone().unwrap_or_default();
        Says {
            version: s.version,
            counts: s.counts,
            old_rows_mac: h.old_rows_mac.clone(),
        }
    }
}

/// What each tool says when it runs on a copy of a store that has come from another Mac. Each of `tools` is one with its store, which is
/// itself never opened. `mac` is this Mac's id and name.
///
/// This Mac may still be joined, and then a tool only runs in safe mode and on a path that is given to it.
pub fn on_copies(
    home: &Path,
    tools: &[(ToolConfig, PathBuf)],
    mac: (&str, &str),
    patience: &Patience,
) -> Result<Vec<(String, Says)>, String> {
    // No update tries anything meanwhile: it uses the same folder.
    let _pen = Pen::take(home, Owner::App).map_err(|e| e.to_string())?;
    let all = folder(home);
    let clean = || store::remove(&all, store::PATIENCE).map_err(|e| e.to_string());
    clean()?;
    let (tell, told) = channel();
    env::user_path(move |p| {
        let _ = tell.send(p);
    });
    let path = told.recv().unwrap_or_default();
    let one = |t: &ToolConfig, store: &Path| -> Result<Says, String> {
        let at = all.join(&t.name);
        let copy = at.join("copy.db");
        let make = || {
            store::folder(&at)?;
            old_records::clone(store, &copy)
        };
        journal::before_the_end(home, make).map_err(|e| format!("no copy was made: {e}"))?;
        let sum = || super::release::sha256(&copy).map_err(|e| e.to_string());
        let before = sum()?;
        let h = start(t, &copy, &at, home, &path, patience, Some(mac), || {});
        let h = h.map_err(|e| match e {
            Not::Works(why) | Not::Tried(why) => why,
        })?;
        // Empty is what a tool that had to be killed leaves.
        let log = std::fs::metadata(old_records::beside(&copy, "-wal")).map_or(0, |m| m.len());
        if sum()? != before || log > 0 {
            return Err("it changes a store that it should only read".into());
        }
        Ok(Says::of(&h))
    };
    let each: Vec<_> = std::thread::scope(|s| {
        let one = &one;
        let run = |(t, store): &'_ (ToolConfig, PathBuf)| {
            let (t, store) = (t.clone(), store.clone());
            s.spawn(move || match one(&t, &store) {
                Ok(says) => Ok((t.name, says)),
                Err(why) => Err(format!("{}: {why}", t.title)),
            })
        };
        let all: Vec<_> = tools.iter().map(run).collect();
        let end = |h: std::thread::ScopedJoinHandle<_>| {
            h.join()
                .unwrap_or_else(|_| Err("The check itself failed".into()))
        };
        all.into_iter().map(end).collect()
    });
    if let Err(e) = clean() {
        crate::tell!("millryte: the copies of a check could not be deleted: {e}");
    }
    each.into_iter().collect()
}

/// Run a tool on a copy until it has answered, stop it, and give what it said.
#[allow(clippy::too_many_arguments)]
fn start(
    t: &ToolConfig,
    copy: &Path,
    at: &Path,
    home: &Path,
    path: &str,
    p: &Patience,
    mac: Option<(&str, &str)>,
    up: impl Fn(),
) -> Result<Health, Not> {
    let (on, port) = spare().map_err(|e| Not::Tried(format!("no free port: {e}")))?;
    let r = with_port(t, copy, at, home, path, p, mac, up, &on, port);
    // What a tool says about itself can hold its address, or a link.
    r.map_err(|not| match not {
        Not::Works(why) if why.contains("://") || why.contains(&port.to_string()) => Not::Works(
            "it did not run, and what it said holds an address that is no use to anyone".into(),
        ),
        other => other,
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
    mac: Option<(&str, &str)>,
    up: impl Fn(),
    on: &Listeners,
    port: u16,
) -> Result<Health, Not> {
    let works = |why: &str| Not::Works(why.into());
    if !t.program.is_file() {
        return Err(works("its program is missing"));
    }
    let Some(place) = &t.store else {
        return Err(works("the table does not say where its store is"));
    };
    let mut t = t.clone();
    t.port = port;
    // Last, so that nothing in the table can point it at another store.
    let text = |p: &Path| {
        p.to_str()
            .map(str::to_owned)
            .ok_or_else(|| works("not a usable path"))
    };
    t.env.insert(place.variable.clone(), text(copy)?);
    t.env.insert("MILLRYTE_SAFE_MODE".into(), "1".into());
    t.env.insert("MILLRYTE_HOME".into(), text(at)?);
    let env = env::for_tool(std::env::vars_os(), path, &t.env);

    let failed = |e: std::io::Error| format!("it could not be started: {e}");
    let mine = |e: std::io::Error| Not::Tried(failed(e));
    let said = at.join("said.log");
    let log = File::create(&said).map_err(mine)?;
    let (read, mut write) = std::io::pipe().map_err(mine)?;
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
    .map_err(|e| match no_room(&e) {
        true => mine(e),
        false => Not::Works(failed(e)),
    })?;
    started(home, pid);
    drop(read);
    let mut line = serde_json::json!({
        "agreement": AGREEMENT, "ports": [3, 4], "address": t.address(),
        "hostname": null, "changes": false, "end_sign_ins": false,
    });
    if let Some((id, name)) = mac {
        line["mac"] = serde_json::json!({ "id": id, "name": name });
    }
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
            return Err(Not::Works(match crate::tool::last_line(&said, 0) {
                Some(s) => format!("{how}: {s}"),
                None => how.to_string(),
            }));
        }
        if wrong.is_some_and(|w| w.elapsed() >= p.wrong) || Instant::now() > until {
            break Err(Not::Works(why));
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
        return Err(Not::Tried("it could not be stopped".into()));
    }

    let health = answer?;
    let store = (health.store.as_ref()).ok_or_else(|| works("it says nothing about its store"))?;
    let real = store::version_of_copy(copy).map_err(|e| works(&e.to_string()))?;
    if store.version != real {
        return Err(Not::Works(format!(
            "it says that its store is version {}, and it is {real}",
            store.version
        )));
    }
    Ok(health)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mac_that_is_full_is_not_the_programs_fault() {
        let e = std::io::Error::from_raw_os_error;
        for n in [libc::EAGAIN, libc::ENOMEM, libc::EMFILE, libc::ENFILE] {
            assert!(no_room(&e(n)), "{n}");
        }
        for n in [libc::ENOENT, libc::EACCES, libc::ENOEXEC, libc::EBADARCH] {
            assert!(!no_room(&e(n)), "{n}");
        }
    }
}
