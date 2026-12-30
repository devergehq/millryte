//! The helper, stopped after every step and started again. The app is a small script, macOS's service manager is played, and
//! the stores are throwaway ones.

#![allow(clippy::print_stdout)]

mod budget;
mod service;

use budget::Budget;
use millryte::update::healthy::{Running, Seen};
use millryte::update::helper::{self, Answer, From, Helper, Limits, Outcome, Plan, Report, Told};
use millryte::update::jobs::{Found, Job, Jobs};
use millryte::update::journal::{self, Change, Commands, Owner, Pen, State};
use millryte::update::lock::{Alone, Lock};
use millryte::update::look::Looker;
use millryte::update::swap::{self, App};
use rusqlite::Connection;
use service::{each, Pretend};
use std::cell::{Cell, RefCell};
use std::io::{Error, Result};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

const APP: &str = "test.millryte.app";
const ME: &str = "test.millryte.app.helper";
const MS: fn(u64) -> Duration = Duration::from_millis;

struct Stopped;

/// How many cases of one test may run at once, if there is room for them.
const MANY: usize = 32;

/// Plays the signature: whole if the last file is there.
fn sealed(app: &Path) -> Option<String> {
    // While it is being copied, its version may not be readable either.
    let version = App::at(app).ok()?.version;
    let whole = app.join("Contents/MacOS/Millryte").exists();
    whole.then(|| format!("code of {version}"))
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

type Act = Box<dyn Fn(&World, &Told) -> bool>;

struct World {
    dir: tempfile::TempDir,
    jobs: Pretend,
    plan: Plan,
    lock: RefCell<Option<Alone>>,
    /// Whether the new version works.
    works: Cell<bool>,
    said: RefCell<Vec<Told>>,
    /// Stopped after so many waits.
    waits: Cell<usize>,
    /// macOS removes no job.
    stuck: Cell<bool>,
    /// The app in place does not say where the stores are.
    no_table: Cell<bool>,
    /// What the user does, one after the other: each is asked at every wait until it says that it is done.
    acts: RefCell<Vec<Act>>,
    between: Between,
    /// At the next wait the user opens the app.
    opens: Cell<bool>,
    /// So long the app stays down for the user.
    /// Both long, because a busy Mac is slow. A test of one of them makes it short.
    by_hand: Cell<Duration>,
    copying: Cell<Duration>,
    /// At the next wait the user puts this version into Applications.
    put: Cell<Option<&'static str>>,
    /// How long it tries to write how it ended, how many times that still fails, and each try: what, when, and whether the app ran.
    late: Cell<Duration>,
    fails: Cell<usize>,
    /// Nobody may have a store open for so long before the backup.
    quiet: Cell<Duration>,
    puts: RefCell<Vec<(Outcome, State, bool)>>,
    /// Free again after everything above has ended.
    _budget: Budget,
}

struct Stuck<'a>(&'a Pretend);

impl Jobs for Stuck<'_> {
    fn find(&self, l: &str) -> Found {
        self.0.find(l)
    }
    fn add(&self, j: &Job) -> Result<()> {
        self.0.add(j)
    }
    fn restart(&self, l: &str) -> Result<()> {
        self.0.restart(l)
    }
    fn remove(&self, _: &str) -> Result<()> {
        Err(Error::other("not now"))
    }
}

/// Lets the user quit the app to replace it between any two steps of the helper: at the call number `at` of anything that the helper
/// is given, counted from when the menu offers it. An app that is down cannot be clicked.
struct Between {
    jobs: Pretend,
    home: PathBuf,
    id: String,
    offered: AtomicBool,
    at: AtomicUsize,
    quit: AtomicBool,
    /// The helper has started it after that.
    again: AtomicBool,
}

impl Between {
    fn step(&self) {
        let runs = || matches!(self.jobs.find(APP), Found::There(Some(_)));
        if !self.offered.load(SeqCst) || self.quit.load(SeqCst) || !runs() {
            return;
        }
        if self.at.load(SeqCst) == 0 {
            self.quit_to_replace();
        } else {
            self.at.fetch_sub(1, SeqCst);
        }
    }

    /// A script that has only just started would die of the signal, and macOS would start it again.
    /// `None` if it ends meanwhile.
    fn ready(&self) -> Option<i32> {
        loop {
            let Found::There(Some(pid)) = self.jobs.find(APP) else {
                return None;
            };
            let is = std::fs::read_to_string(self.home.join("runs.pid"));
            if is.is_ok_and(|p| p == pid.to_string()) {
                return Some(pid);
            }
            std::thread::sleep(MS(5));
        }
    }

    /// As in the menu. False if the app was ending already, so that nobody could click.
    fn quit_to_replace(&self) -> bool {
        let Some(pid) = self.ready() else {
            return false;
        };
        Answer::ByHand.write(&self.home, &self.id, &[]).unwrap();
        unsafe { libc::kill(pid, libc::SIGTERM) };
        // One that quits much later would be started again, and rightly: the click does not count for ever.
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while self.jobs.find(APP) != Found::There(None) {
            assert!(
                std::time::Instant::now() < end,
                "the stand-in did not quit when it was asked to"
            );
            std::thread::sleep(MS(5));
        }
        self.quit.store(true, SeqCst);
        true
    }
}

impl Jobs for Between {
    fn find(&self, l: &str) -> Found {
        self.step();
        let found = self.jobs.find(l);
        self.step();
        found
    }
    fn add(&self, j: &Job) -> Result<()> {
        self.jobs.add(j)
    }
    fn restart(&self, l: &str) -> Result<()> {
        self.step();
        if l == APP && self.quit.load(SeqCst) {
            self.again.store(true, SeqCst);
        }
        self.jobs.restart(l)
    }
    fn remove(&self, l: &str) -> Result<()> {
        self.jobs.remove(l)
    }
}

fn bundle(at: &Path, version: &str) {
    std::fs::create_dir_all(at.join("Contents/MacOS")).unwrap();
    let list = format!(
        "<plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"
    );
    std::fs::write(at.join("Contents/Info.plist"), list).unwrap();
    // Ends with 0 when it is asked to, as the real one does: then macOS does not start it again.
    // Perl can miss a signal that comes just before a sleep, until that sleep is over. So each one is short, also compared with `term`.
    let run = format!(
        "exec /usr/bin/perl -e '$SIG{{TERM}} = sub {{ exit 0 }}; open F, \">$ARGV[0]\"; print F \"{version}\"; close F; \
         open F, \">$ARGV[0].pid\"; print F $$; close F; \
         select undef, undef, undef, 0.1 while 1' \"$1/runs\"\n"
    );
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
        let budget = Budget::take(1);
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
            tools: vec![],
            unchecked: vec![],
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
        let between = Between {
            jobs: jobs.same(),
            home: home.clone(),
            id: plan.id.clone(),
            offered: AtomicBool::new(false),
            at: AtomicUsize::new(usize::MAX),
            quit: AtomicBool::new(false),
            again: AtomicBool::new(false),
        };
        World {
            dir,
            jobs,
            plan,
            lock: RefCell::new(lock),
            works: Cell::new(works),
            said: RefCell::default(),
            waits: Cell::new(usize::MAX),
            stuck: Cell::new(false),
            no_table: Cell::new(false),
            acts: RefCell::new(vec![]),
            between,
            opens: Cell::new(false),
            by_hand: Cell::new(MS(60_000)),
            copying: Cell::new(MS(60_000)),
            put: Cell::new(None),
            late: Cell::new(MS(20_000)),
            fails: Cell::new(0),
            quiet: Cell::new(Duration::from_secs(20)),
            puts: RefCell::default(),
            _budget: budget,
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
        let between = &self.between;
        let step = |s: &str| {
            between.step();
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
                Seen::Good(Running {
                    app: pid,
                    tools: vec![],
                    read: Duration::ZERO,
                })
            } else {
                Seen::Bad("Floor does not answer".into())
            }
        };
        let stuck = Stuck(&self.jobs);
        let h = Helper {
            home: &home,
            app: APP,
            me: ME,
            jobs: if self.stuck.get() { &stuck } else { between },
            exchange: &|a, b| {
                between.step();
                exchange(a, b)
            },
            sealed: &|p| {
                self.between.step();
                sealed(p)
            },
            seen: &seen,
            end_tools: &|| {},
            looker: &Looker::with_records(
                Path::new(env!("CARGO_BIN_EXE_millryte")),
                &self.home().join("records"),
            ),
            limits: Limits {
                quit: MS(100),
                term: MS(500),
                quiet: self.quiet.get(),
                whole: MS(200),
                healthy: MS(600),
                between: MS(20),
                again: MS(50),
                by_hand: self.by_hand.get(),
                copying: self.copying.get(),
                settled: MS(60),
                late: self.late.get(),
            },
            put: &|r| {
                let runs = matches!(self.jobs.find(APP), Found::There(Some(_)));
                let state = journal::read(&home).unwrap().state;
                self.puts.borrow_mut().push((r.outcome, state, runs));
                if self.fails.get() > 0 {
                    self.fails.set(self.fails.get() - 1);
                    return Err(Error::from_raw_os_error(libc::ENOSPC));
                }
                r.put(&home)
            },
            foreign: &|p| {
                between.step();
                p.join("foreign").exists()
            },
            place: &self.plan.at,
            stores: &|| {
                between.step();
                let known = !self.no_table.get();
                known
                    .then(|| ("floor".into(), self.store()))
                    .into_iter()
                    .collect()
            },
            log: &|_| {},
            waits: &|w: Option<&Told>| {
                let Some(t) = w else { return };
                self.said.borrow_mut().push(t.clone());
                if t.answers.contains(&Answer::ByHand) {
                    between.offered.store(true, SeqCst);
                }
                between.step();
                let next = self.acts.borrow().first().is_some_and(|a| a(self, t));
                if next {
                    drop(self.acts.borrow_mut().remove(0));
                }
                if self.opens.take() {
                    self.jobs.restart(APP).unwrap();
                }
                if let Some(version) = self.put.take() {
                    std::fs::remove_dir_all(&self.plan.at).unwrap();
                    bundle(&self.plan.at, version);
                    self.no_table.set(false);
                }
                if self.said.borrow().len() >= self.waits.get() {
                    std::panic::resume_unwind(Box::new(Stopped));
                }
            },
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
                    .cloned()
                    .unwrap_or_default()),
                Err(e) => std::panic::resume_unwind(e),
            },
        }
    }

    fn told(&self, what: &str) -> bool {
        self.said.borrow().iter().any(|t| t.text.contains(what))
    }

    fn quit(&self, t: &Told) {
        helper::tell(&self.home(), Some(t));
        assert!(self.between.quit_to_replace(), "no app runs");
    }

    fn swaps(&self) -> u64 {
        journal::read(&self.home()).unwrap().swaps
    }

    /// The rule: the helper ends with an app that runs, or the update is still open and it says why. Returns whether it ended.
    fn ended_or_open(&self, what: &str) -> bool {
        let runs = || matches!(self.jobs.find(APP), Found::There(Some(_)));
        if self.state() == State::None {
            for _ in 0..15 {
                assert!(runs(), "{what}: it ended, and no app runs");
                std::thread::sleep(MS(20));
            }
            assert!(Lock::open(&self.home()).is_ok());
            return true;
        }
        let said = self.said.borrow();
        let last = said
            .last()
            .unwrap_or_else(|| panic!("{what}: open, and nothing was said"));
        assert!(last.text.len() > 20, "{what}: {last:?}");
        // Either an app runs, whose menu shows it, or the helper's own message comes, which names the version to download.
        assert!(runs() || last.version.is_some(), "{what}: {last:?}");
        false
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
        // One that nothing is wrong with is offered again.
        let how = self.report().outcome;
        let again = v == "1.2.0" && matches!(how, Outcome::Refused | Outcome::TryLater);
        let left = App::at(&self.plan.other).ok().map(|a| a.version);
        assert_eq!(left.as_deref(), again.then_some("1.3.0"), "{what}: {how:?}");
        self.fits(what);
        v
    }

    /// The data are those of the version in place.
    fn fits(&self, what: &str) {
        let v = App::at(&self.plan.at).unwrap().version;
        let upgraded = v == "1.3.0" && !self.plan.stores.is_empty();
        let want = if upgraded {
            (5, "upgraded")
        } else {
            (4, "mine")
        };
        assert_eq!(store_is(&self.store()), (want.0, want.1.into()), "{what}");
    }

    fn report(&self) -> Report {
        serde_json::from_slice(&std::fs::read(helper::report_file(&self.home())).unwrap()).unwrap()
    }
}

#[test]
fn stopped_after_every_step_it_ends_whole() {
    let kinds = [(true, true), (true, false), (false, true), (false, false)];
    each(MANY, &kinds, |&(changes, works)| {
        let w = World::new(changes, works);
        let steps = w.run(w.first(), 0, &swap::exchange).unwrap();
        println!("{changes} {works}: {steps:?}");
        let v = w.is_whole("not stopped");
        assert_eq!(v, if works { "1.3.0" } else { "1.2.0" });
        let want = if works { Outcome::Worked } else { Outcome::Bad };
        assert_eq!(w.report().outcome, want);
        assert_eq!(w.report().safe, !works, "it went back with all its data");
        assert!(steps.len() >= 10);
        drop(w);
        let stops: Vec<usize> = (1..=steps.len()).collect();
        each(MANY, &stops, |&stop| {
            let w = World::new(changes, works);
            let Err(step) = w.run(w.first(), stop, &swap::exchange) else {
                panic!("store changes {changes}, works {works}: not stopped at {stop}")
            };
            let what = format!("store changes {changes}, works {works}, stopped after {step}");
            let was = w.state();
            if changes && !matches!(was, State::None | State::Done) {
                assert_eq!(journal::commands(&w.home()), Commands::Wait, "{what}");
            }
            // The app starts as soon as it reads `done`, and then it reads how the update ended.
            if changes && !works && was == State::Done {
                assert_eq!(w.report().kept.len(), 1, "{what}");
            }
            // And stopped once more, one step further on.
            let _ = w.run(From::CutOff, 2, &swap::exchange);
            w.run(From::CutOff, 0, &swap::exchange).unwrap();
            let v = w.is_whole(&what);
            if !works {
                assert_eq!(v, "1.2.0", "{what}");
            }
            if w.report().outcome == Outcome::Bad {
                assert!(w.report().safe, "{what}");
            }
            if works && was == State::Swapped {
                assert_eq!(v, "1.3.0", "{what}");
            }
        });
    });
}

fn no(_: &Path, _: &Path) -> Result<()> {
    Err(Error::from_raw_os_error(libc::EPERM))
}

#[test]
fn an_exchange_that_macos_refuses_ends_on_the_old_app() {
    each(MANY, &[true, false], |&changes| {
        let w = World::new(changes, true);
        w.run(w.first(), 0, &no).unwrap();
        assert_eq!(w.is_whole("refused"), "1.2.0");
        let r = w.report();
        assert_eq!(r.outcome, Outcome::Refused);
        let why = r.why.unwrap();
        assert!(why.contains("version 1.2.0 is still in place") && why.contains("App Management"));
    });
}

#[test]
fn refused_on_the_way_back_it_waits_touches_no_store_and_goes_on_once_allowed() {
    each(MANY, &[true, false], |&changes| {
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
        assert!(w.told("App Management"));
        assert_eq!(
            w.report().outcome,
            Outcome::Bad,
            "why it went back is not forgotten"
        );
    });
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
    each(MANY, &[true, false], |&works| {
        let w = World::new(true, works);
        w.run(w.first(), 0, &made).unwrap();
        assert_eq!(w.is_whole("made"), if works { "1.3.0" } else { "1.2.0" });
    });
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
        w.swaps(),
        2,
        "it is not the app that commands were started from"
    );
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
    each(MANY, &[true, false], |&moved| {
        let w = World::new(true, false);
        let (at, other, home) = (w.plan.at.clone(), w.plan.other.clone(), w.home());
        let id = w.plan.id.clone();
        refused_then(&w, true, &|n| match n {
            // First the message is there: the new app runs, though it is not healthy.
            0..=20 => {}
            // The menu writes this and the app quits.
            21 => Answer::ByHand.write(&home, &id, &[]).unwrap(),
            22 => std::fs::remove_dir_all(&at).unwrap(),
            30 if moved => std::fs::rename(&other, &at).unwrap(),
            // Copied, slowly, and not whole for a while.
            30 => {
                // Never whole in between: the helper would rightly take that one.
                let part = home.join("part.app");
                bundle(&part, "1.2.0");
                std::fs::remove_file(part.join("Contents/MacOS/Millryte")).unwrap();
                std::fs::rename(&part, &at).unwrap();
            }
            80 if !moved => bundle(&at, "1.2.0"),
            _ => {}
        });
        assert_eq!(w.is_whole("by hand"), "1.2.0", "moved {moved}");
        assert_eq!(w.report().outcome, Outcome::Bad);
        assert_eq!(w.told("not whole"), !moved);
    });
}

#[test]
fn while_macos_refuses_the_new_app_runs_and_tells_the_user() {
    let w = World::new(true, false);
    let runs = AtomicUsize::new(0);
    let (jobs, at) = (&w.jobs, w.plan.at.clone());
    let (home, id) = (w.home(), w.plan.id.clone());
    refused_then(&w, true, &|n| {
        if matches!(jobs.find(APP), Found::There(Some(_)))
            && App::at(&at).is_ok_and(|a| a.version == "1.3.0")
        {
            runs.fetch_add(1, SeqCst);
        }
        if n == 60 {
            Answer::ByHand.write(&home, &id, &[]).unwrap();
            std::fs::remove_dir_all(&at).unwrap();
            bundle(&at, "1.2.0");
        }
    });
    assert!(runs.load(SeqCst) > 10, "{runs:?}");
    let said = w.said.borrow();
    let t = said
        .iter()
        .find(|t| t.refused)
        .expect("the way to System Settings");
    assert_eq!(t.answers, [Answer::Keep, Answer::ByHand]);
    assert_eq!(t.other.as_ref(), Some(&w.plan.other));
    drop(said);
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

fn cut(at: &Path) {
    let _ = std::fs::remove_file(at.join("Contents/MacOS/Millryte"));
}

type Harm = (&'static str, fn(&World));

/// Everything that can be missing or damaged when macOS starts the helper again.
const HARMS: [Harm; 9] = [
    ("nothing", |_| {}),
    ("the plan is gone", |w| {
        let _ = std::fs::remove_file(helper::folder(&w.home()).join("plan.json"));
    }),
    ("the plan is damaged", |w| {
        std::fs::write(helper::folder(&w.home()).join("plan.json"), "{\"id\":").unwrap()
    }),
    ("the other app is gone", |w| {
        let _ = std::fs::remove_dir_all(&w.plan.other);
    }),
    ("the other app is damaged", |w| cut(&w.plan.other)),
    ("the app in place is gone", |w| {
        let _ = std::fs::remove_dir_all(&w.plan.at);
    }),
    ("the app in place is damaged", |w| cut(&w.plan.at)),
    ("both are gone", |w| {
        let _ = std::fs::remove_dir_all(&w.plan.at);
        let _ = std::fs::remove_dir_all(&w.plan.other);
    }),
    ("the backups are gone", |w| {
        let _ = std::fs::remove_dir_all(w.home().join("backups"));
    }),
];

/// After every stop, with every harm, and with an exchange that macOS allows or refuses: an app runs, or the update is open and
/// somebody can see it.
#[test]
fn it_ends_with_an_app_that_runs_or_stays_open_and_says_so() {
    let mut all = vec![];
    for (works, steps) in [(true, 12), (false, 22)] {
        for stop in 1..=steps {
            for harm in HARMS {
                all.push((works, stop, harm, false));
                // Every harm together with a refusal takes two minutes: `MILLRYTE_TEST_ALL=1`.
                if harm.0 == "nothing" || std::env::var_os("MILLRYTE_TEST_ALL").is_some() {
                    all.push((works, stop, harm, true));
                }
            }
        }
    }
    let (ended, open) = (AtomicUsize::new(0), AtomicUsize::new(0));
    each(MANY, &all, |(works, stop, (harm, f), refused)| {
        let w = World::new(true, *works);
        let Err(step) = w.run(w.first(), *stop, &swap::exchange) else {
            panic!("only {stop} steps")
        };
        let what = format!("works {works}, stopped after {step}, {harm}, refused {refused}");
        if step == "cleared" {
            return;
        }
        f(&w);
        w.said.borrow_mut().clear();
        w.waits.set(12);
        let exchange: &(dyn Fn(&Path, &Path) -> Result<()> + Sync) =
            if *refused { &no } else { &swap::exchange };
        let _ = w.run(From::CutOff, 0, exchange);
        let done = w.ended_or_open(&what);
        if done { &ended } else { &open }.fetch_add(1, SeqCst);
        let whole = *harm == "nothing" && !refused;
        assert!(done || !whole, "{what}: {:?}", w.said.borrow().last());
    });
    let (ended, open) = (ended.into_inner(), open.into_inner());
    println!("{ended} ended with an app that runs, {open} stay open and say why");
    assert!(ended > 100 && open > 50, "{ended} {open}");
}

#[test]
fn an_app_that_is_just_quitting_does_not_count_as_one_that_runs() {
    let w = World::new(true, true);
    assert!(w.run(w.first(), "app ended", &swap::exchange).is_err());
    // The app of the hand-over is still there when the helper is back, and quits a moment later,
    // after the helper would have seen enough of it.
    w.jobs.restart(APP).unwrap();
    let Found::There(Some(pid)) = w.jobs.find(APP) else {
        panic!()
    };
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(MS(200));
            unsafe { libc::kill(pid, libc::SIGTERM) };
        });
        w.run(From::CutOff, 0, &swap::exchange).unwrap();
    });
    assert_eq!(w.is_whole("quitting"), "1.2.0");
    assert!(w.ended_or_open("quitting"));
}

fn lose_the_plan(w: &World) {
    std::fs::remove_file(helper::folder(&w.home()).join("plan.json")).unwrap();
}

#[test]
fn without_its_plan_an_update_goes_back_by_itself() {
    let all = [
        (true, "ready"),
        (true, "exchanged"),
        (true, "swapped"),
        (true, "new app started"),
        (false, "going back"),
        (false, "old app started"),
        (false, "kept"),
        (false, "put back"),
    ];
    each(MANY, &all, |&(works, after)| {
        let w = World::new(true, works);
        w.copying.set(MS(1500));
        assert!(w.run(w.first(), after, &swap::exchange).is_err());
        lose_the_plan(&w);
        if after == "kept" {
            std::fs::write(w.store(), "").unwrap();
        }
        w.run(From::CutOff, 0, &swap::exchange).unwrap();
        assert!(w.ended_or_open(after));
        assert_eq!(App::at(&w.plan.at).unwrap().version, "1.2.0", "{after}");
        w.fits(after);
    });
}

#[test]
fn the_new_version_is_kept_only_if_the_user_says_so_and_it_is_whole() {
    each(MANY, &[true, false], |&plan| {
        let w = World::new(true, false);
        assert!(w.run(w.first(), "going back", &swap::exchange).is_err());
        if !plan {
            lose_the_plan(&w);
        }
        std::fs::remove_dir_all(&w.plan.other).unwrap();
        let waits = |n: usize| {
            w.said.borrow_mut().clear();
            w.waits.set(n);
            assert!(w.run(From::CutOff, 0, &swap::exchange).is_err());
            w.said.borrow().last().unwrap().clone()
        };
        // An answer to another update counts for nothing.
        Answer::Keep.write(&w.home(), "another", &[]).unwrap();
        let t = waits(5);
        assert_eq!(t.answers, [Answer::Keep, Answer::ByHand]);
        // Which tool it was, and the other way out.
        assert!(
            t.text.contains("Floor does not answer") && t.text.contains("Download Millryte 1.2.0")
        );
        assert_eq!(t.bad.as_deref(), Some("Floor does not answer"));
        assert!(t.backup && t.other.is_none() && !t.refused);
        helper::tell(&w.home(), Some(&t));
        assert!(t.answer(&w.home(), Answer::GiveUp).is_err(), "not asked");
        // It is not whole: not offered, and an answer from before does not count.
        cut(&w.plan.at);
        // As the menu does it.
        helper::tell(&w.home(), Some(&t));
        t.answer(&w.home(), Answer::Keep).unwrap();
        assert!(!waits(5).answers.contains(&Answer::Keep));
        std::fs::remove_dir_all(&w.plan.at).unwrap();
        bundle(&w.plan.at, "1.3.0");
        let before = w.swaps();
        w.waits.set(usize::MAX);
        w.run(From::CutOff, 0, &swap::exchange).unwrap();
        assert!(w.ended_or_open("kept"));
        assert_eq!(App::at(&w.plan.at).unwrap().version, "1.3.0");
        assert_eq!(
            store_is(&w.store()),
            (5, "upgraded".into()),
            "no data is put back"
        );
        assert_eq!(w.report().outcome, Outcome::Kept);
        assert!(w.report().why.unwrap().contains("Floor does not answer"));
        let backup = millryte::update::store::backup_of(&w.home(), &w.plan.id).unwrap();
        assert!(backup.join("protected").exists());
        assert!(w.swaps() > before);
    });
}

#[test]
fn a_version_that_was_kept_unchecked_is_not_called_bad() {
    let w = World::new(true, true);
    assert!(w
        .run(w.first(), "new app started", &swap::exchange)
        .is_err());
    lose_the_plan(&w);
    std::fs::remove_dir_all(&w.plan.other).unwrap();
    Answer::Keep.write(&w.home(), &w.plan.id, &[]).unwrap();
    w.run(From::CutOff, 0, &swap::exchange).unwrap();
    let r = w.report();
    assert_eq!(r.outcome, Outcome::Kept);
    let why = r.why.unwrap();
    assert!(
        !why.contains("did not pass") && !why.contains("taken back"),
        "{why}"
    );
}

#[test]
fn stores_that_cannot_be_found_are_never_passed_over() {
    let w = World::new(true, false);
    assert!(w.run(w.first(), "not healthy", &swap::exchange).is_err());
    lose_the_plan(&w);
    w.no_table.set(true);
    w.waits.set(5);
    assert!(w.run(From::CutOff, 0, &swap::exchange).is_err());
    assert!(!w.ended_or_open("no table") && w.told("does not say where"));
    w.no_table.set(false);
    w.waits.set(usize::MAX);
    w.run(From::CutOff, 0, &swap::exchange).unwrap();
    assert!(w.ended_or_open("no table"));
    w.fits("no table");
}

/// It waits because the app in place does not say where the data are. Then the user puts in another one, which does.
#[test]
fn an_app_put_in_while_the_stores_are_not_known_gets_the_data_that_it_can_read() {
    each(
        MANY,
        &[("1.4.0", (5, "upgraded")), ("1.2.5", (4, "mine"))],
        |&(version, data)| {
            let w = World::new(true, false);
            assert!(w.run(w.first(), "not healthy", &swap::exchange).is_err());
            lose_the_plan(&w);
            w.no_table.set(true);
            w.put.set(Some(version));
            w.run(From::CutOff, 0, &swap::exchange).unwrap();
            assert!(w.ended_or_open(version) && w.told("does not say where"));
            assert_eq!(App::at(&w.plan.at).unwrap().version, version);
            assert_eq!(store_is(&w.store()), (data.0, data.1.into()), "{version}");
        },
    );
}

/// This test itself is the session.
fn a_session(w: &World) {
    let me = std::process::id();
    let mut ps = std::process::Command::new("/bin/ps");
    ps.args(["-o", "lstart=", "-p", &me.to_string()]);
    let ps = ps.env("TZ", "UTC").env("LC_ALL", "C").output().unwrap();
    let start = String::from_utf8(ps.stdout).unwrap();
    let r = serde_json::json!({
        "pid": me, "name": "Fix the login", "procStart": start.trim(), "cwd": "/a/website",
    });
    let at = w.home().join("records");
    std::fs::create_dir(&at).unwrap();
    std::fs::write(at.join(format!("{me}.json")), r.to_string()).unwrap();
}

fn names_it(h: &Option<millryte::update::sessions::Holding>) -> bool {
    let h = h.as_ref().unwrap();
    assert_eq!(h.tools, ["floor"]);
    let mut all = h.by.iter().filter_map(|b| b.session.as_ref());
    all.any(|s| s.name == "Fix the login" && s.project.as_deref() == Some("website"))
}

#[test]
fn a_session_with_a_store_open_before_the_backup_is_named_in_the_report() {
    let w = World::new(true, true);
    a_session(&w);
    w.quiet.set(MS(100));
    let open = std::fs::File::open(w.store()).unwrap();
    w.run(w.first(), 0, &swap::exchange).unwrap();
    drop(open);
    assert_eq!(w.is_whole("called off"), "1.2.0");
    let r = w.report();
    assert_eq!(r.outcome, Outcome::TryLater);
    assert!(names_it(&r.open), "{r:?}");
    let why = r.why.unwrap();
    let me = format!("(pid {})", std::process::id());
    assert!(why.contains(&me) && !why.contains("login"), "{why}");
}

#[test]
fn the_names_are_not_forgotten_when_the_helper_is_stopped_after_done() {
    each(MANY, &["done", "app runs", "cleared"], |&stop| {
        let w = World::new(true, true);
        a_session(&w);
        w.quiet.set(MS(100));
        let open = std::fs::File::open(w.store()).unwrap();
        let stopped = w.run(w.first(), stop, &swap::exchange);
        assert_eq!(stopped.unwrap_err(), stop);
        // The one that is started again finds nobody.
        drop(open);
        w.run(From::CutOff, 0, &swap::exchange).unwrap();
        let r = w.report();
        assert!(names_it(&r.open), "{stop}: {r:?}");
    });
}

/// Word for word as version 0.11.0 writes them. A new app can find both.
#[test]
fn the_files_of_the_version_before_are_read() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(helper::folder(d.path())).unwrap();
    let report = r#"{"update":"u","outcome":"try_later","from":"1.2.0","to":"1.3.0","why":"Millryte did not quit","unchecked":[],"kept":[]}"#;
    std::fs::write(helper::report_file(d.path()), report).unwrap();
    let r = Report::read(d.path()).unwrap();
    assert_eq!((r.outcome, r.open), (Outcome::TryLater, None));
    let told = r#"{"update":"u","version":"1.3.0","text":"Waiting","answers":[],"tools":[],"safe":true,"by_hand":false,"bad":null,"backup":true,"other":null,"refused":false}"#;
    std::fs::write(helper::folder(d.path()).join("waiting.json"), told).unwrap();
    let t = helper::told(d.path()).unwrap();
    assert_eq!((t.text.as_str(), t.open), ("Waiting", None));
}

#[test]
fn a_session_with_a_store_open_on_the_way_back_is_named_and_waited_for() {
    let w = World::new(true, false);
    a_session(&w);
    // Opened when the new version is in place.
    let open = std::sync::Arc::new(std::sync::Mutex::new(None));
    let (opens, closes, store) = (open.clone(), open.clone(), w.store());
    let exchange = move |a: &Path, b: &Path| {
        let mut o = opens.lock().unwrap();
        o.get_or_insert_with(|| std::fs::File::open(&store).unwrap());
        swap::exchange(a, b)
    };
    // Closed at the first word about it, also if that names nobody, or this would never end.
    *w.acts.borrow_mut() = vec![Box::new(move |_: &World, t: &Told| {
        let waits = t.text.contains("data open");
        if waits {
            drop(closes.lock().unwrap().take());
        }
        waits
    })];
    w.run(w.first(), 0, &exchange).unwrap();
    let said = w.said.borrow().clone();
    let t = said.iter().find(|t| t.text.contains("data open")).unwrap();
    assert!(names_it(&t.open), "{t:?}");
    assert!(t.text.contains("(pid ") && !t.text.contains("login"));
    assert_eq!(w.is_whole("after it was closed"), "1.2.0");
}

#[test]
fn what_was_not_the_new_versions_fault_is_not_said_of_one_that_is_kept() {
    let w = World::new(true, false);
    assert!(w.run(w.first(), "going back", &swap::exchange).is_err());
    let r = Report {
        outcome: Outcome::TryLater,
        why: Some("The port was taken".into()),
        ..w.report()
    };
    let text = serde_json::to_vec(&r).unwrap();
    std::fs::write(helper::report_file(&w.home()), text).unwrap();
    std::fs::remove_dir_all(&w.plan.other).unwrap();
    Answer::Keep.write(&w.home(), &w.plan.id, &[]).unwrap();
    w.run(From::CutOff, 0, &swap::exchange).unwrap();
    assert_eq!(w.report().outcome, Outcome::Kept);
    let why = w.report().why.unwrap();
    assert!(
        !why.contains("did not pass") && !why.contains("port"),
        "{why}"
    );
}

#[test]
fn an_older_backup_is_protected_until_an_update_has_worked() {
    each(MANY, &[false, true], |&works| {
        let w = World::new(true, works);
        let old = w
            .home()
            .join("backups/20200101T000000.000Z-0123456789abcdef");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("protected"), "").unwrap();
        w.run(w.first(), 0, &swap::exchange).unwrap();
        assert_eq!(old.join("protected").exists(), !works);
    });
}

#[test]
fn an_app_that_the_user_quits_stays_down_although_the_job_cannot_be_removed() {
    let w = World::new(true, true);
    w.stuck.set(true);
    // The update is over, and the user quits before the job tries again.
    assert!(w.run(w.first(), "cleared", &swap::exchange).is_err());
    let Found::There(Some(pid)) = w.jobs.find(APP) else {
        panic!("no app runs");
    };
    unsafe { libc::kill(pid, libc::SIGTERM) };
    while w.jobs.find(APP) != Found::There(None) {
        std::thread::sleep(MS(10));
    }
    w.said.borrow_mut().clear();
    w.run(From::CutOff, 0, &swap::exchange).unwrap();
    std::thread::sleep(MS(200));
    assert_eq!(w.jobs.find(APP), Found::There(None));
    assert!(w.said.borrow().is_empty(), "there is nothing to say");
}

/// The way out when nothing else can tell the user: download Millryte and put it into Applications. Whichever version that
/// is, it ends with that app, or offers the answers, and the data fit the app.
#[test]
fn any_millryte_that_the_user_puts_there_is_a_way_out() {
    let mut all = vec![];
    for (works, after) in [
        (true, "ready"),
        (true, "swapped"),
        (false, "going back"),
        (false, "kept"),
    ] {
        for version in ["1.1.0", "1.2.0", "1.2.5", "1.3.0", "1.4.0"] {
            for plan in [true, false] {
                for other in [true, false] {
                    all.push((works, after, version, plan, other));
                }
            }
        }
    }
    each(MANY, &all, |&(works, after, version, plan, other)| {
        let what = format!("{after}, {version}, plan {plan}, other {other}");
        let w = World::new(true, works);
        w.copying.set(MS(1500));
        assert!(w.run(w.first(), after, &swap::exchange).is_err());
        if after == "swapped" {
            // As if the new version had run already.
            let c = Connection::open(w.store()).unwrap();
            c.execute_batch("PRAGMA user_version=5; UPDATE notes SET text='upgraded'")
                .unwrap();
        }
        if !plan {
            lose_the_plan(&w);
        }
        if !other {
            std::fs::remove_dir_all(&w.plan.other).unwrap();
        }
        let _ = std::fs::remove_dir_all(&w.plan.at);
        bundle(&w.plan.at, version);
        w.waits.set(6);
        let r = w.run(From::CutOff, 0, &swap::exchange);
        let done = w.ended_or_open(&what);
        assert_eq!(done, r.is_ok(), "{what}");
        let now = App::at(&w.plan.at).unwrap().version;
        if !done {
            // Only the new version again, and there is no old one any more: it was where this one is now, or it
            // was thrown away. It asks.
            let gone = !other || after == "ready" || after == "kept";
            assert!(
                version == "1.3.0" && gone,
                "{what}: {:?}",
                w.said.borrow().last()
            );
            assert_eq!(
                w.said.borrow().last().unwrap().answers,
                [Answer::Keep, Answer::ByHand],
                "{what}"
            );
            assert_eq!(now, version, "{what}");
        }
        if version != "1.3.0" {
            assert_eq!(now, version, "{what}");
        }
        // Before the new version ran, its data are still the old ones, whichever app that is.
        let (n, text) = store_is(&w.store());
        let old = (n, text.as_str()) == (4, "mine");
        let new = (n, text.as_str()) == (5, "upgraded");
        // In `ready` no new version has run.
        if after == "ready" || now.as_str() < "1.3.0" {
            assert!(old, "{what}: {n} {text}");
        } else {
            assert!(new, "{what}: {n} {text}");
        }
    });
}

/// Applications is empty in the middle of an update, and somebody opens a download, which offers to be moved there.
#[test]
fn an_app_that_moves_itself_there_during_an_update_ends_it_and_touches_nothing_else() {
    use millryte::place::{self, Moved};
    fn all(at: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut found = vec![];
        for f in std::fs::read_dir(at).unwrap().map(|f| f.unwrap().path()) {
            if f.is_dir() {
                found.extend(all(&f));
            } else {
                found.push((f.clone(), std::fs::read(&f).unwrap()));
            }
        }
        found.sort();
        found
    }
    let mut cases = vec![];
    for (works, after) in [(true, "ready"), (false, "going back")] {
        for version in ["1.1.0", "1.2.0", "1.2.5", "1.4.0"] {
            cases.push((works, after, version));
        }
    }
    each(MANY, &cases, |&(works, after, version)| {
        let what = format!("{after}, {version}");
        let w = World::new(true, works);
        assert!(w.run(w.first(), after, &swap::exchange).is_err());
        let _ = std::fs::remove_dir_all(&w.plan.at);
        let download = w.dir.path().join("Downloads/Millryte.app");
        bundle(&download, version);
        let folder = [w.plan.at.parent().unwrap().to_owned()];
        let before = all(&w.home());
        let ours = |p: &Path| sealed(p).is_some();
        let moved = place::move_in(&download, &folder, ours);
        assert_eq!(moved, Moved::To(w.plan.at.clone()), "{what}");
        assert!(all(&w.home()) == before, "{what}: the update's own files");
        w.waits.set(6);
        assert!(w.run(From::CutOff, 0, &swap::exchange).is_ok(), "{what}");
        assert!(w.ended_or_open(&what), "{what}");
        assert_eq!(App::at(&w.plan.at).unwrap().version, version, "{what}");
        // Put back for one that is older than the new version. A later one may read either.
        if version < "1.3.0" {
            assert_eq!(store_is(&w.store()), (4, "mine".into()), "{what}");
        }
        // And the other way round: the move does not touch the app that the update has put there.
        let again = place::move_in(&download, &folder, ours);
        assert!(matches!(again, Moved::Not(_)), "{what}: {again:?}");
    });
}

#[test]
fn the_new_app_is_never_put_in_as_the_old_one_and_a_download_ends_it() {
    // The old app is thrown away before the exchange, and separately after it.
    each(
        MANY,
        &[(true, "ready"), (false, "going back")],
        |&(works, after)| {
            let w = World::new(true, works);
            assert!(w.run(w.first(), after, &swap::exchange).is_err());
            let old = if after == "ready" {
                &w.plan.at
            } else {
                &w.plan.other
            };
            std::fs::remove_dir_all(old).unwrap();
            w.waits.set(8);
            assert!(w.run(From::CutOff, 0, &swap::exchange).is_err());
            assert!(!w.ended_or_open(after) && w.told("Download Millryte 1.2.0"));
            if after == "ready" {
                assert!(!w.plan.at.exists(), "the new one was not moved in");
            }
            // The user does.
            let _ = std::fs::remove_dir_all(&w.plan.at);
            bundle(&w.plan.at, "1.2.0");
            w.waits.set(usize::MAX);
            w.run(From::CutOff, 0, &swap::exchange).unwrap();
            assert_eq!(w.is_whole(after), "1.2.0");
        },
    );
}

#[test]
fn a_damaged_old_app_is_not_put_in_place() {
    let w = World::new(true, false);
    assert!(w.run(w.first(), "going back", &swap::exchange).is_err());
    cut(&w.plan.other);
    w.waits.set(8);
    assert!(w.run(From::CutOff, 0, &swap::exchange).is_err());
    assert_eq!(
        App::at(&w.plan.at).unwrap(),
        w.plan.new,
        "the new one stays"
    );
    assert!(!w.ended_or_open("damaged") && w.told("Download Millryte 1.2.0"));
    assert_eq!(
        w.said.borrow().last().unwrap().answers,
        [Answer::Keep, Answer::ByHand]
    );
}

#[test]
fn a_copy_that_breaks_off_is_replaced_in_the_end() {
    let w = World::new(true, false);
    w.copying.set(MS(1500));
    assert!(w.run(w.first(), "going back", &swap::exchange).is_err());
    std::fs::remove_dir_all(&w.plan.at).unwrap();
    bundle(&w.plan.at, "1.2.0");
    cut(&w.plan.at);
    w.run(From::CutOff, 0, &swap::exchange).unwrap();
    assert!(w.told("not whole"));
    assert_eq!(w.is_whole("broken off"), "1.2.0");
}

/// As with a full disk, but only for the file that says how it ended. Nothing waits for that file: neither the way back nor the
/// app. It is written later, and if it never can be, the update ends all the same.
#[test]
fn how_it_ended_is_written_late_and_holds_nothing_up() {
    let yes: &(dyn Fn(&Path, &Path) -> Result<()> + Sync) = &swap::exchange;
    for (changes, works, exchange, outcome) in [
        (true, true, yes, Outcome::Worked),
        (false, true, yes, Outcome::Worked),
        (true, true, &no, Outcome::Refused),
        (true, false, yes, Outcome::Bad),
        (false, false, yes, Outcome::Bad),
    ] {
        for fails in [1, 3, usize::MAX] {
            let what = format!("{outcome:?}, {changes}, {fails} times");
            let w = World::new(changes, works);
            w.fails.set(fails);
            if fails == usize::MAX {
                w.late.set(MS(200));
            }
            w.run(w.first(), 0, exchange).unwrap();
            let puts = w.puts.take();
            assert!(puts.iter().all(|p| p.0 == outcome), "{what}: {puts:?}");
            // Before the end there is one try for each time that it is known, and all others come when the app runs.
            let early = puts.iter().filter(|p| p.1 != State::Done).count();
            let most = if outcome == Outcome::Bad { 3 } else { 1 };
            assert!(early <= most, "{what}: {puts:?}");
            assert!(puts.iter().all(|p| p.1 != State::Done || p.2), "{what}");
            if fails < usize::MAX {
                w.is_whole(&what);
                let r = w.report();
                assert_eq!(r.outcome, outcome, "{what}");
                let kept = usize::from(changes && outcome == Outcome::Bad);
                assert_eq!(r.kept.len(), kept, "{what}");
            } else {
                assert!(puts.len() > most && w.ended_or_open(&what), "{what}");
                assert!(!helper::report_file(&w.home()).exists());
                w.fits(&what);
                // One that was only refused is still there, and a bad one is not.
                let there = w.plan.other.exists();
                assert_eq!(there, outcome == Outcome::Refused, "{what}");
            }
        }
    }
}

/// As with a full disk: nothing can be made in the app's folder for a while. It waits, and nothing is decided anew.
#[test]
fn a_disk_that_takes_nothing_only_makes_it_wait() {
    use std::os::unix::fs::PermissionsExt;
    let may = |at: &Path, mode| {
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let all = [
        (true, "swapped", "1.3.0"),
        (true, "reported", "1.3.0"),
        (true, "done", "1.3.0"),
        (false, "old app started", "1.2.0"),
        (false, "reported", "1.2.0"),
        (false, "done", "1.2.0"),
    ];
    each(MANY, &all, |&(works, after, version)| {
        let w = World::new(true, works);
        assert!(w.run(w.first(), after, &swap::exchange).is_err());
        let home = w.home();
        may(&home, 0o500);
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(MS(700));
                let still = journal::read(&home).unwrap().state;
                may(&home, 0o700);
                assert_ne!(still, State::None, "{after}");
            });
            // macOS starts it again if it ends with an error.
            let end = std::time::Instant::now() + Duration::from_secs(20);
            while catch_unwind(AssertUnwindSafe(|| w.run(From::CutOff, 0, &swap::exchange)))
                .is_err()
            {
                assert!(std::time::Instant::now() < end, "{after}");
                std::thread::sleep(MS(50));
            }
        });
        assert_eq!(w.is_whole(after), version, "{after}");
    });
}

/// The old version is gone, so the text says to download one. The user quits for that, and nothing starts the app meanwhile.
#[test]
fn an_app_that_was_quit_to_replace_it_stays_down_until_then_or_for_a_while() {
    each(
        MANY,
        &[Some("1.2.0"), Some("1.3.0"), Some("1.4.0"), None],
        |&put| {
            let w = World::new(true, false);
            assert!(w.run(w.first(), "going back", &swap::exchange).is_err());
            std::fs::remove_dir_all(&w.plan.other).unwrap();
            w.waits.set(8);
            assert!(w.run(From::CutOff, 0, &swap::exchange).is_err());
            let t = w.said.borrow().last().unwrap().clone();
            assert_eq!(t.answers, [Answer::Keep, Answer::ByHand]);
            assert!(t.text.contains("Download Millryte 1.2.0") && !t.by_hand);
            w.said.borrow_mut().clear();
            w.quit(&t);
            w.waits.set(5);
            assert!(w.run(From::CutOff, 0, &swap::exchange).is_err());
            assert_eq!(w.jobs.find(APP), Found::There(None), "{put:?}");
            assert!(w
                .said
                .borrow()
                .iter()
                .all(|t| t.by_hand && t.answers.is_empty()));
            w.said.borrow_mut().clear();
            if put.is_none() {
                w.by_hand.set(MS(600));
            }
            w.put.set(put);
            w.waits.set(match put {
                Some("1.2.0" | "1.4.0") => usize::MAX,
                // The same one again: it says so at once.
                Some(_) => 3,
                None => 20,
            });
            let over = w.run(From::CutOff, 0, &swap::exchange).is_ok();
            assert_eq!(over, w.ended_or_open(&format!("{put:?}")));
            let now = App::at(&w.plan.at).unwrap().version;
            match put {
                Some("1.2.0") => assert_eq!(w.is_whole("replaced"), "1.2.0"),
                Some("1.4.0") => assert!(over && now == "1.4.0" && store_is(&w.store()).0 == 5),
                _ => {
                    assert!(!over && now == "1.3.0");
                    let said = w.said.borrow();
                    let last = said.last().unwrap();
                    assert!(!last.by_hand && last.answers == [Answer::Keep, Answer::ByHand]);
                    assert!(
                        matches!(w.jobs.find(APP), Found::There(Some(_))),
                        "it is back"
                    );
                }
            }
        },
    );
}

#[test]
fn an_app_that_does_not_say_where_the_data_are_can_be_quit_to_replace_it() {
    let w = World::new(true, false);
    assert!(w.run(w.first(), "not healthy", &swap::exchange).is_err());
    lose_the_plan(&w);
    w.no_table.set(true);
    w.waits.set(3);
    assert!(w.run(From::CutOff, 0, &swap::exchange).is_err());
    let t = w.said.borrow().last().unwrap().clone();
    assert_eq!(t.answers, [Answer::ByHand]);
    w.quit(&t);
    w.said.borrow_mut().clear();
    assert!(w.run(From::CutOff, 0, &swap::exchange).is_err());
    assert_eq!(w.jobs.find(APP), Found::There(None), "also after a stop");
    w.said.borrow_mut().clear();
    // The user opens it again, and has to be able to quit it again.
    w.opens.set(true);
    assert!(w.run(From::CutOff, 0, &swap::exchange).is_err());
    let t = w.said.borrow().last().unwrap().clone();
    assert!(!t.by_hand && t.answers == [Answer::ByHand]);
    w.said.borrow_mut().clear();
    // The same version, but one that says it.
    w.put.set(Some("1.2.0"));
    w.waits.set(usize::MAX);
    w.run(From::CutOff, 0, &swap::exchange).unwrap();
    // Without a plan the other app is only deleted before the next update.
    assert!(w.ended_or_open("replaced"));
    assert_eq!(App::at(&w.plan.at).unwrap().version, "1.2.0");
    w.fits("replaced");
}

/// It is open, so the Finder cannot replace it, and it is the only one that can say so.
#[test]
fn an_app_that_is_opened_again_before_it_is_replaced_offers_the_same_again() {
    let w = World::new(true, false);
    assert!(w.run(w.first(), "going back", &swap::exchange).is_err());
    std::fs::remove_dir_all(&w.plan.other).unwrap();
    let told = || {
        w.said.borrow_mut().clear();
        w.waits.set(4);
        assert!(w.run(From::CutOff, 0, &swap::exchange).is_err());
        w.said.borrow().last().unwrap().clone()
    };
    let t = told();
    let offers = |t: &Told| !t.by_hand && t.answers == [Answer::Keep, Answer::ByHand];
    assert!(offers(&t), "{t:?}");
    w.quit(&t);
    assert!(told().by_hand);
    w.opens.set(true);
    let t = told();
    assert!(offers(&t), "{t:?}");
    // A new click counts, also for a copy that was put in after the first one.
    std::fs::remove_dir_all(&w.plan.at).unwrap();
    bundle(&w.plan.at, "1.3.0");
    w.quit(&t);
    assert!(told().by_hand);
    assert_eq!(w.jobs.find(APP), Found::There(None));
}

#[test]
fn giving_up_one_backup_is_no_answer_for_another() {
    let mut w = World::new(true, false);
    let two = w.dir.path().join("rulebook.db");
    std::fs::copy(w.store(), &two).unwrap();
    w.plan.stores.push(("rulebook".into(), two));
    w.plan.write(&w.home()).unwrap();
    let j = w.home().join("journal.json");
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&j).unwrap()).unwrap();
    let rulebook = serde_json::json!({"tool": "rulebook", "from": 4, "to": 5});
    v["stores"].as_array_mut().unwrap().push(rulebook);
    std::fs::write(&j, v.to_string()).unwrap();
    assert!(w.run(w.first(), "going back", &swap::exchange).is_err());
    assert!(!w.report().safe, "nothing is back yet");
    std::fs::remove_dir_all(w.home().join("backups")).unwrap();
    let both = ["floor".to_string(), "rulebook".to_string()];
    for agreed in [&["floor"][..], &["floor", "rulebook"]] {
        Answer::GiveUp.write(&w.home(), &w.plan.id, agreed).unwrap();
        w.said.borrow_mut().clear();
        w.waits.set(if agreed.len() == 1 { 3 } else { usize::MAX });
        let over = w.run(From::CutOff, 0, &swap::exchange).is_ok();
        assert_eq!(over, agreed.len() == 2);
        if !over {
            assert_eq!(w.said.borrow().last().unwrap().tools, both);
        }
        assert_eq!(w.report().outcome, Outcome::Bad);
        assert!(!w.report().safe, "a backup was given up");
    }
}

/// All in one run of the helper, which must not take the first copy for the one that the second click is about.
#[test]
fn a_second_quit_is_about_the_copy_that_is_there_then() {
    let w = World::new(true, false);
    assert!(w.run(w.first(), "going back", &swap::exchange).is_err());
    std::fs::remove_dir_all(&w.plan.other).unwrap();
    let quits = |w: &World, t: &Told| {
        let offered = !t.by_hand && t.answers.contains(&Answer::ByHand);
        if offered {
            w.quit(t);
        }
        offered
    };
    let same_version_again = |w: &World, t: &Told| {
        if t.by_hand {
            std::fs::remove_dir_all(&w.plan.at).unwrap();
            bundle(&w.plan.at, "1.3.0");
        }
        t.by_hand
    };
    let down = |w: &World, t: &Told| t.by_hand && w.jobs.find(APP) == Found::There(None);
    *w.acts.borrow_mut() = vec![
        Box::new(quits),
        Box::new(same_version_again),
        Box::new(quits),
        Box::new(down),
        Box::new(down),
        Box::new(down),
    ];
    w.said.borrow_mut().clear();
    w.waits.set(40);
    assert!(w.run(From::CutOff, 0, &swap::exchange).is_err());
    assert_eq!(w.acts.borrow().len(), 0, "not all of it happened");
    assert!(w.said.borrow().last().unwrap().by_hand, "and it stays so");
    assert_eq!(w.jobs.find(APP), Found::There(None));
}

/// Whenever the user clicks, and whatever the helper is waiting for.
#[test]
fn an_app_that_was_quit_to_replace_it_is_not_started_again() {
    let folder = |w: &World, mode: u32| {
        let at = w.plan.at.parent().unwrap();
        std::fs::set_permissions(at, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    };
    type Way = (&'static str, &'static str, fn(&World), &'static str);
    let ways: [Way; 5] = [
        (
            "the old one is gone",
            "going back",
            |_| {},
            "is gone or damaged",
        ),
        (
            "macOS refuses",
            "going back",
            |_| {},
            "does not let Millryte",
        ),
        (
            "the data are not known",
            "not healthy",
            |w| w.no_table.set(true),
            "does not say where",
        ),
        (
            "it cannot look",
            "going back",
            |_| {},
            "could not be finished yet",
        ),
        (
            "the journal is damaged",
            "going back",
            |_| {},
            "could not be finished yet",
        ),
    ];
    // False if there was no such moment any more.
    let click = |(what, until, first, says): Way, n: usize| {
        let w = World::new(true, false);
        assert!(w.run(w.first(), until, &swap::exchange).is_err());
        first(&w);
        match what {
            "macOS refuses" => {}
            "the data are not known" => lose_the_plan(&w),
            _ => std::fs::remove_dir_all(&w.plan.other).unwrap(),
        }
        // What comes after the menu has offered it.
        *w.acts.borrow_mut() = vec![Box::new(move |w: &World, _: &Told| {
            if !w.between.quit.load(SeqCst) {
                w.between.ready();
            }
            if what == "it cannot look" {
                folder(w, 0o000);
            }
            true
        })];
        w.between.at.store(n, SeqCst);
        // The helper reads it only when it begins. The app still shows what it was told before.
        if what == "the journal is damaged" {
            std::fs::write(w.home().join("journal.json"), "{").unwrap();
            w.between.offered.store(true, SeqCst);
        }
        w.said.borrow_mut().clear();
        w.waits.set(4);
        let known = what != "the data are not known";
        let exchange = if known { no } else { swap::exchange };
        let open = w.run(From::CutOff, 0, &exchange).is_err();
        folder(&w, 0o700);
        assert!(open, "{what}: it ended after a click at {n}");
        assert!(w.told(says), "{what}: {:?}", w.said.borrow());
        if !w.between.quit.load(SeqCst) {
            return false;
        }
        let again = w.between.again.load(SeqCst);
        assert!(!again, "{what}: it was started again after a click at {n}");
        assert_eq!(w.jobs.find(APP), Found::There(None), "{what}, {n}");
        true
    };
    each(MANY, &ways, |&way| {
        // A few moments at once, until there are no more.
        const ROW: usize = 4;
        let (what, mut tried) = (way.0, 0);
        loop {
            let hit = [const { AtomicBool::new(false) }; ROW];
            let row: Vec<usize> = (0..ROW).collect();
            each(ROW, &row, |&i| hit[i].store(click(way, tried + i), SeqCst));
            let n = hit.iter().take_while(|h| h.load(SeqCst)).count();
            tried += n;
            if n < ROW {
                break;
            }
        }
        println!("{what}: {tried} moments");
        assert!(tried > 3, "{what}: only {tried} moments");
    });
}

/// Nobody else could say what is wrong.
#[test]
fn an_app_that_is_down_is_started_also_when_the_journal_is_damaged() {
    let w = World::new(true, false);
    assert!(w.run(w.first(), "new app ended", &swap::exchange).is_err());
    assert_eq!(w.jobs.find(APP), Found::There(None));
    std::fs::write(w.home().join("journal.json"), "{").unwrap();
    w.waits.set(2);
    assert!(w.run(From::CutOff, 0, &swap::exchange).is_err());
    assert!(w.told("could not be finished yet"));
    assert!(matches!(w.jobs.find(APP), Found::There(Some(_))));
}
