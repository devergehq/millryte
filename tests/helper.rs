//! The helper, stopped after every step and started again. The app is a small script, macOS's service manager is played, and
//! the stores are throwaway ones.

mod service;

use millryte::update::healthy::Seen;
use millryte::update::helper::{self, From, Helper, Limits, Outcome, Plan, Report};
use millryte::update::jobs::{Found, Job, Jobs};
use millryte::update::journal::{self, Change, Commands, Owner, Pen, State};
use millryte::update::lock::{Alone, Lock};
use millryte::update::look::Looker;
use millryte::update::swap::{self, App};
use rusqlite::Connection;
use service::Pretend;
use std::cell::{Cell, RefCell};
use std::io::{Error, Result};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

const APP: &str = "test.millryte.app";
const ME: &str = "test.millryte.app.helper";
const MS: fn(u64) -> Duration = Duration::from_millis;

struct Stopped;

/// Plays the signature: whole if the last file is there.
fn sealed(app: &Path) -> Option<String> {
    let whole = app.join("Contents/MacOS/Millryte").exists();
    whole.then(|| format!("code of {}", App::at(app).unwrap().version))
}

#[derive(PartialEq)]
enum Stop {
    /// 0 is never.
    At(usize),
    After(String),
}

impl std::convert::From<usize> for Stop {
    fn from(n: usize) -> Stop {
        Stop::At(n)
    }
}

impl std::convert::From<&str> for Stop {
    fn from(s: &str) -> Stop {
        Stop::After(s.into())
    }
}

struct World {
    dir: tempfile::TempDir,
    jobs: Pretend,
    plan: Plan,
    lock: RefCell<Option<Alone>>,
    /// Whether the new version works.
    works: Cell<bool>,
    said: RefCell<Vec<String>>,
}

fn bundle(at: &Path, version: &str) {
    std::fs::create_dir_all(at.join("Contents/MacOS")).unwrap();
    let list = format!(
        "<plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"
    );
    std::fs::write(at.join("Contents/Info.plist"), list).unwrap();
    let run = format!("echo {version} > \"$1/runs\"\nexec sleep 600\n");
    std::fs::write(at.join("Contents/MacOS/Millryte"), run).unwrap();
}

/// A process that starts at the same moment has a copy of every open file until it becomes its own program. So a lock that
/// was closed can be held a moment longer.
fn alone(home: &Path) -> Alone {
    let end = std::time::Instant::now() + Duration::from_secs(5);
    let mut lock = Lock::open(home).unwrap();
    loop {
        match lock.try_alone() {
            Ok(a) => return a,
            Err(l) => lock = l,
        }
        assert!(std::time::Instant::now() < end, "the lock is held");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn store_is(at: &Path) -> (i64, String) {
    let c = Connection::open(at).unwrap();
    (
        c.query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap(),
        c.query_row("SELECT text FROM notes", [], |r| r.get(0))
            .unwrap(),
    )
}

impl World {
    /// The app has just signed the journal over, and is still running.
    fn new(changes: bool, works: bool) -> World {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(helper::folder(&home)).unwrap();
        let at = dir.path().join("Applications/Millryte.app");
        let other = helper::folder(&home).join("Millryte.app");
        bundle(&at, "1.2.0");
        bundle(&other, "1.3.0");
        let store = dir.path().join("floor.db");
        let c = Connection::open(&store).unwrap();
        c.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA user_version=4; CREATE TABLE notes(text); INSERT INTO notes VALUES('mine');",
        )
        .unwrap();
        drop(c);
        let jobs = Pretend::new();
        let program = at.join("Contents/MacOS/Millryte");
        let args = [&program, &home].map(|p| p.to_str().unwrap().to_owned());
        let app = Job {
            label: APP.into(),
            program: "/bin/sh".into(),
            args: args.to_vec(),
        };
        jobs.add(&app).unwrap();
        let pen = Pen::take(&home, Owner::App).unwrap();
        let id = pen.begin("1.2.0", "1.3.0").unwrap();
        let change = Change {
            tool: "floor".into(),
            from: 4,
            to: 5,
        };
        pen.hold(if changes {
            std::slice::from_ref(&change)
        } else {
            &[]
        })
        .unwrap();
        let lock = changes.then(|| alone(&home));
        let plan = Plan {
            id,
            old: App::at(&at).unwrap(),
            code: "code of 1.2.0".into(),
            new: App::at(&other).unwrap(),
            at,
            other,
            stores: if changes {
                vec![("floor".into(), store)]
            } else {
                vec![]
            },
        };
        plan.write(&home).unwrap();
        pen.sign_over().unwrap();
        World {
            dir,
            jobs,
            plan,
            lock: RefCell::new(lock),
            works: Cell::new(works),
            said: RefCell::default(),
        }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn store(&self) -> PathBuf {
        self.dir.path().join("floor.db")
    }

    fn state(&self) -> State {
        journal::read(&self.home()).unwrap().state
    }

    /// As macOS runs it. `Err` when it was stopped after the step of this number, counted from 1.
    fn run(
        &self,
        from: From,
        stop: impl Into<Stop>,
        exchange: &(dyn Fn(&Path, &Path) -> Result<()> + Sync),
    ) -> std::result::Result<Vec<String>, String> {
        let (home, stop) = (self.home(), stop.into());
        let steps = std::sync::Mutex::new(vec![]);
        let n = AtomicUsize::new(0);
        let step = |s: &str| {
            steps.lock().unwrap().push(s.to_owned());
            let n = n.fetch_add(1, SeqCst) + 1;
            if stop == Stop::At(n) || stop == Stop::After(s.to_owned()) {
                std::panic::resume_unwind(Box::new(Stopped));
            }
        };
        // The new version's tool upgrades its store when it runs.
        let seen = |p: &Plan, pid: i32| {
            for (_, s) in &p.stores {
                let c = Connection::open(s).unwrap();
                c.execute_batch("PRAGMA user_version=5; UPDATE notes SET text='upgraded'")
                    .unwrap();
            }
            if self.works.get() {
                Seen::Good(pid)
            } else {
                Seen::Bad("Floor does not answer".into())
            }
        };
        let h = Helper {
            home: &home,
            app: APP,
            me: ME,
            jobs: &self.jobs,
            exchange,
            sealed: &|p| sealed(p),
            seen: &seen,
            end_tools: &|| {},
            looker: &Looker::new(Path::new(env!("CARGO_BIN_EXE_millryte"))),
            limits: Limits {
                quit: MS(100),
                term: MS(500),
                quiet: Duration::from_secs(20),
                whole: MS(200),
                healthy: MS(600),
                between: MS(20),
                again: MS(50),
                by_hand: MS(600),
            },
            waits: &|w| self.said.borrow_mut().extend(w.map(str::to_owned)),
            step: &step,
        };
        match catch_unwind(AssertUnwindSafe(|| h.run(from))) {
            Ok(r) => {
                r.unwrap();
                Ok(steps.into_inner().unwrap())
            }
            Err(e) => match e.downcast::<Stopped>() {
                Ok(_) => Err(steps
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .last()
                    .unwrap()
                    .clone()),
                Err(e) => std::panic::resume_unwind(e),
            },
        }
    }

    fn first(&self) -> From {
        From::App(self.lock.take())
    }

    /// One whole app in place and running, its data as it should be, and nothing left. Returns its version.
    fn is_whole(&self, what: &str) -> String {
        let home = self.home();
        let v = App::at(&self.plan.at).unwrap().version;
        let end = std::time::Instant::now() + Duration::from_secs(10);
        let runs = || std::fs::read_to_string(home.join("runs")).unwrap_or_default();
        while runs().trim() != v || !matches!(self.jobs.find(APP), Found::There(Some(_))) {
            assert!(
                std::time::Instant::now() < end,
                "{what}: {v} does not run, but {}",
                runs()
            );
            std::thread::sleep(MS(20));
        }
        let j = journal::read(&home).unwrap();
        assert_eq!((j.state, j.owner), (State::None, Owner::App), "{what}");
        assert!(matches!(journal::commands(&home), Commands::Run(_)));
        drop(alone(&home));
        assert!(!self.plan.other.exists(), "{what}: the other app is left");
        let upgraded = v == "1.3.0" && !self.plan.stores.is_empty();
        let want = if upgraded {
            (5, "upgraded")
        } else {
            (4, "mine")
        };
        assert_eq!(store_is(&self.store()), (want.0, want.1.into()), "{what}");
        v
    }

    fn report(&self) -> Report {
        serde_json::from_slice(&std::fs::read(helper::report_file(&self.home())).unwrap()).unwrap()
    }
}

#[test]
fn stopped_after_every_step_it_ends_whole() {
    for (changes, works) in [(true, true), (true, false), (false, true), (false, false)] {
        for stop in 1.. {
            let w = World::new(changes, works);
            let what = match w.run(w.first(), stop, &swap::exchange) {
                Ok(steps) => {
                    println!("{changes} {works}: {steps:?}");
                    let v = w.is_whole("not stopped");
                    assert_eq!(v, if works { "1.3.0" } else { "1.2.0" });
                    let want = if works { Outcome::Worked } else { Outcome::Bad };
                    assert_eq!(w.report().outcome, want);
                    assert!(steps.len() >= 10);
                    break;
                }
                Err(step) => {
                    format!("store changes {changes}, works {works}, stopped after {step}")
                }
            };
            let was = w.state();
            if changes && !matches!(was, State::None | State::Done) {
                assert_eq!(journal::commands(&w.home()), Commands::Wait, "{what}");
            }
            // And stopped once more, one step further on.
            let _ = w.run(From::CutOff, 2, &swap::exchange);
            w.run(From::CutOff, 0, &swap::exchange).unwrap();
            let v = w.is_whole(&what);
            if !works {
                assert_eq!(v, "1.2.0", "{what}");
            }
            if works && was == State::Swapped {
                assert_eq!(v, "1.3.0", "{what}");
            }
        }
    }
}

fn no(_: &Path, _: &Path) -> Result<()> {
    Err(Error::from_raw_os_error(libc::EPERM))
}

#[test]
fn an_exchange_that_macos_refuses_ends_on_the_old_app() {
    for changes in [true, false] {
        let w = World::new(changes, true);
        w.run(w.first(), 0, &no).unwrap();
        assert_eq!(w.is_whole("refused"), "1.2.0");
        let r = w.report();
        assert_eq!(r.outcome, Outcome::Refused);
        let why = r.why.unwrap();
        assert!(why.contains("version 1.2.0 is still in place") && why.contains("App Management"));
    }
}

#[test]
fn refused_on_the_way_back_it_waits_touches_no_store_and_goes_on_once_allowed() {
    for changes in [true, false] {
        let w = World::new(changes, false);
        let calls = AtomicUsize::new(0);
        // Allowed the first time, then refused, and allowed again after a while. The helper is stopped in between, too.
        let once = |a: &Path, b: &Path| match calls.fetch_add(1, SeqCst) {
            0 => swap::exchange(a, b),
            1..=5 => no(a, b),
            _ => swap::exchange(a, b),
        };
        let mut from = w.first();
        for _ in 0..3 {
            assert!(w.run(from, "could not go back", &once).is_err());
            from = From::CutOff;
            assert_eq!(w.state(), State::GoingBack);
            assert_eq!(App::at(&w.plan.at).unwrap(), w.plan.new);
            let kept = store_is(&w.store()).0;
            assert_eq!(
                kept,
                if changes { 5 } else { 4 },
                "not before the old app is there"
            );
        }
        w.run(From::CutOff, 0, &once).unwrap();
        assert_eq!(w.is_whole("allowed in the end"), "1.2.0");
        assert!(w.said.borrow().iter().any(|s| s.contains("App Management")));
        assert_eq!(
            w.report().outcome,
            Outcome::Bad,
            "why it went back is not forgotten"
        );
    }
}

#[test]
fn refused_while_it_recovers_from_a_stop_it_waits() {
    let w = World::new(true, true);
    assert!(w.run(w.first(), "exchanged", &swap::exchange).is_err());
    assert_eq!(w.state(), State::Ready);
    let calls = AtomicUsize::new(0);
    let later = |a: &Path, b: &Path| match calls.fetch_add(1, SeqCst) {
        0..=2 => no(a, b),
        _ => swap::exchange(a, b),
    };
    w.run(From::CutOff, 0, &later).unwrap();
    assert_eq!(w.is_whole("allowed later"), "1.2.0");
    assert!(journal::read(&w.home()).unwrap().swaps > 0);
}

#[test]
fn an_exchange_that_was_made_although_it_failed_is_noticed() {
    let made = |a: &Path, b: &Path| {
        swap::exchange(a, b).and_then(|()| Err(Error::from_raw_os_error(libc::EIO)))
    };
    for works in [true, false] {
        let w = World::new(true, works);
        w.run(w.first(), 0, &made).unwrap();
        assert_eq!(w.is_whole("made"), if works { "1.3.0" } else { "1.2.0" });
    }
}

#[test]
fn an_app_that_the_user_put_there_is_not_touched() {
    let w = World::new(true, false);
    let calls = AtomicUsize::new(0);
    let dragged = |a: &Path, b: &Path| match calls.fetch_add(1, SeqCst) {
        0 => swap::exchange(a, b),
        _ => {
            std::fs::remove_dir_all(a).unwrap();
            bundle(a, "1.4.0");
            no(a, b)
        }
    };
    w.run(w.first(), 0, &dragged).unwrap();
    assert_eq!(App::at(&w.plan.at).unwrap().version, "1.4.0");
    assert_eq!(store_is(&w.store()).0, 5, "nor the store");
    assert_eq!(w.state(), State::None);
    assert!(w.report().why.unwrap().contains("Another copy"));
    assert_eq!(
        std::fs::read_dir(w.home().join("backups")).unwrap().count(),
        1
    );
}

/// Going back, with every exchange after the first one refused. `then` is called at each wait, with its number.
fn refused_then(w: &World, changes: bool, then: &(dyn Fn(usize) + Sync)) {
    assert_eq!(changes, !w.plan.stores.is_empty());
    let calls = AtomicUsize::new(0);
    let once = |a: &Path, b: &Path| match calls.fetch_add(1, SeqCst) {
        0 => swap::exchange(a, b),
        _ => no(a, b),
    };
    let _ = w.run(w.first(), "could not go back", &once);
    std::thread::scope(|s| {
        let (over, n) = (
            std::sync::atomic::AtomicBool::new(false),
            AtomicUsize::new(0),
        );
        let over = std::sync::Arc::new(over);
        let mine = over.clone();
        s.spawn(move || {
            while !mine.load(SeqCst) {
                then(n.fetch_add(1, SeqCst));
                std::thread::sleep(MS(20));
            }
        });
        let done = w.run(From::CutOff, 0, &no);
        over.store(true, SeqCst);
        done.unwrap();
    });
}

#[test]
fn the_user_can_put_the_old_app_back_by_hand() {
    for moved in [true, false] {
        let w = World::new(true, false);
        let (at, other, home) = (w.plan.at.clone(), w.plan.other.clone(), w.home());
        refused_then(&w, true, &|n| match n {
            // First the message is there: the new app runs, though it is not healthy.
            0..=20 => {}
            // The menu writes this and the app quits.
            21 => std::fs::write(helper::by_hand_file(&home), "").unwrap(),
            22 => std::fs::remove_dir_all(&at).unwrap(),
            30 if moved => std::fs::rename(&other, &at).unwrap(),
            // Copied, slowly, and not whole for a while.
            30 => {
                bundle(&at, "1.2.0");
                std::fs::remove_file(at.join("Contents/MacOS/Millryte")).unwrap();
            }
            40 if !moved => bundle(&at, "1.2.0"),
            _ => {}
        });
        assert_eq!(w.is_whole("by hand"), "1.2.0", "moved {moved}");
        assert_eq!(w.report().outcome, Outcome::Bad);
        let said = w.said.borrow().join("\n");
        assert_eq!(said.contains("not whole"), !moved, "{said}");
    }
}

#[test]
fn while_macos_refuses_the_new_app_runs_and_tells_the_user() {
    let w = World::new(true, false);
    let runs = AtomicUsize::new(0);
    let (jobs, at) = (&w.jobs, w.plan.at.clone());
    let home = w.home();
    refused_then(&w, true, &|n| {
        if matches!(jobs.find(APP), Found::There(Some(_)))
            && App::at(&at).is_ok_and(|a| a.version == "1.3.0")
        {
            runs.fetch_add(1, SeqCst);
        }
        if n == 60 {
            std::fs::write(helper::by_hand_file(&home), "").unwrap();
            std::fs::remove_dir_all(&at).unwrap();
            bundle(&at, "1.2.0");
        }
    });
    assert!(runs.load(SeqCst) > 10, "{runs:?}");
    assert_eq!(w.is_whole("told"), "1.2.0");
}

#[test]
fn a_store_that_was_emptied_is_filled_again_before_another_app_may_run() {
    let w = World::new(true, false);
    // The old app is in place, and the store has just been emptied.
    assert!(w.run(w.first(), "kept", &swap::exchange).is_err());
    let kept = std::fs::read(w.store()).unwrap();
    std::fs::write(w.store(), "").unwrap();
    // Now the user drags in a third one.
    std::fs::remove_dir_all(&w.plan.at).unwrap();
    bundle(&w.plan.at, "1.4.0");
    w.run(From::CutOff, 0, &swap::exchange).unwrap();
    assert_eq!(w.state(), State::None);
    assert!(!kept.is_empty());
    assert_eq!(
        store_is(&w.store()),
        (5, "upgraded".into()),
        "and no new, empty one"
    );
    assert_eq!(App::at(&w.plan.at).unwrap().version, "1.4.0");
}
