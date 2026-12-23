//! A whole update with real processes: the app without its menu in a signed bundle, the helper's own program, and the
//! stand-in as every tool. Only macOS's service manager is played. An agent writes to a store all the time, and the programs
//! are killed with SIGKILL at every step.

mod service;

use millryte::config::Config;
use millryte::control::{ask, Ask};
use millryte::status::State as Tool;
use millryte::update::helper::{self, Outcome, Report};
use millryte::update::jobs::{Found, Job, Jobs};
use millryte::update::journal::{self, Commands, Owner, State};
use millryte::update::lock::Lock;
use millryte::update::{begin, helper_job};
use service::Pretend;
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

const APP: &str = "test.millryte.program";
const S: fn(u64) -> Duration = Duration::from_secs;

fn free() -> u16 {
    loop {
        let a = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = a.local_addr().unwrap().port();
        if TcpListener::bind((Ipv6Addr::LOCALHOST, port)).is_ok() {
            return port;
        }
    }
}

fn sh(program: &str, args: &[&str]) {
    let done = Command::new(program).args(args).output().unwrap();
    assert!(done.status.success(), "{program} {args:?}: {done:?}");
}

/// `floor` changes the version of its store with the app's; `rulebook` does not.
fn bundle(at: &Path, version: &str, table: &str) {
    let c = at.join("Contents");
    for d in ["MacOS", "Helpers", "Resources"] {
        std::fs::create_dir_all(c.join(d)).unwrap();
    }
    std::fs::write(c.join("Resources/millryte.json"), table).unwrap();
    std::fs::write(c.join("Resources/test-version"), version).unwrap();
    let list = format!(
        "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>Millryte</string>\
         <key>CFBundleIdentifier</key><string>{APP}</string>\
         <key>CFBundlePackageType</key><string>APPL</string>\
         <key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"
    );
    std::fs::write(c.join("Info.plist"), list).unwrap();
    // A real one can be named, such as "Developer ID Application".
    let id = std::env::var("MILLRYTE_TEST_SIGN").unwrap_or("-".into());
    for (from, to) in [
        (env!("CARGO_BIN_EXE_headless"), "MacOS/Millryte"),
        (env!("CARGO_BIN_EXE_millryte"), "Helpers/millryte"),
        (
            env!("CARGO_BIN_EXE_millryte-helper"),
            "Helpers/millryte-helper",
        ),
        (env!("CARGO_BIN_EXE_stand-in"), "Helpers/stand-in"),
    ] {
        let to = c.join(to);
        // A clone, which takes no room.
        sh("/bin/cp", &["-c", from, to.to_str().unwrap()]);
        if to.parent().unwrap().ends_with("Helpers") {
            sh(
                "/usr/bin/codesign",
                &["--force", "--sign", &id, to.to_str().unwrap()],
            );
        }
    }
    sh(
        "/usr/bin/codesign",
        &["--force", "--sign", &id, at.to_str().unwrap()],
    );
}

struct World {
    /// A short path: a socket's may only have 104 characters.
    dir: tempfile::TempDir,
    jobs: Pretend,
    port: u16,
    /// Of version 1.2.0.
    table: String,
}

impl World {
    /// `words` are the stand-in's, for `floor` in the new version. `kill` is where a program is killed.
    fn new(words: &str, kill: &str) -> World {
        let dir = tempfile::Builder::new()
            .prefix("m")
            .tempdir_in("/tmp")
            .unwrap();
        let mut w = World {
            table: String::new(),
            jobs: Pretend::new(),
            port: free(),
            dir,
        };
        let other = free();
        let table = |words: &str| {
            let tool = |name: &str, port: u16, words: &str| {
                let store = w.root().join(format!("{name}.db"));
                serde_json::json!({
                    "name": name, "title": name, "port": port, "program": "Helpers/stand-in",
                    "store": { "variable": "STAND_IN_DB", "path": store },
                    "env": { "STAND_IN_DB": store, "STAND_IN": words },
                })
            };
            let tools = [
                tool("floor", w.port, words),
                tool("rulebook", other, "store=1"),
            ];
            serde_json::json!({ "identifier": APP, "home": w.home(), "tools": tools }).to_string()
        };
        std::fs::create_dir_all(w.root().join("user")).unwrap();
        let (old, new) = (table("store=1"), table(words));
        bundle(&w.place(), "1.2.0", &old);
        bundle(&begin::new_app(&w.home()), "1.3.0", &new);
        w.table = old;
        let (user, killed) = (w.root().join("user"), w.root().join("killed"));
        let env = [
            ("HOME", user.to_str().unwrap()),
            ("SHELL", "/bin/sh"),
            ("MILLRYTE_TEST_FAST", "1"),
            ("MILLRYTE_TEST_KILL", kill),
            ("MILLRYTE_TEST_KILLED", killed.to_str().unwrap()),
        ];
        w.jobs.open(&w.root(), &env);
        let text = |p: PathBuf| p.to_str().unwrap().to_owned();
        let table = w.place().join("Contents/Resources/millryte.json");
        let app = Job {
            label: APP.into(),
            program: w.place().join("Contents/MacOS/Millryte"),
            args: vec![
                text(table),
                "--update-when".into(),
                text(w.root().join("go")),
            ],
        };
        w.jobs.add(&app).unwrap();
        w.soon("the app runs", S(30), || w.runs() == Some("1.2.0".into()));
        w
    }

    fn root(&self) -> PathBuf {
        self.dir.path().to_owned()
    }

    fn home(&self) -> PathBuf {
        self.root().join("h")
    }

    fn place(&self) -> PathBuf {
        self.root().join("Applications/Millryte.app")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.home().join("logs/helper.log")).unwrap_or_default()
    }

    fn soon(&self, what: &str, limit: Duration, f: impl Fn() -> bool) {
        let end = Instant::now() + limit;
        while !f() {
            if Instant::now() > end {
                let why = std::fs::read_to_string(self.root().join("go.why"));
                panic!(
                    "not so: {what}\n{:?}\nhelper {:?}, app {:?}, {why:?}\n{:?}\n{}",
                    journal::read(&self.home()),
                    self.jobs.find(&helper_job(APP)),
                    self.jobs.find(APP),
                    ask(&self.home(), &Ask::Status).map(|s| s.text()),
                    self.log()
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The version that runs, if all its tools do.
    fn runs(&self) -> Option<String> {
        let s = ask(&self.home(), &Ask::Status).ok()?;
        let all = s.notice.is_none() && s.tools.iter().all(|t| t.state == Tool::Running);
        all.then_some(s.version)
    }

    fn go(&self) {
        std::fs::write(self.root().join("go"), "").unwrap();
    }

    fn report(&self) -> Option<Report> {
        serde_json::from_slice(&std::fs::read(helper::report_file(&self.home())).ok()?).ok()
    }

    /// Nothing is left of an update, and this version runs with a store of this version that has every note.
    fn is_whole(&self, version: &str, store: i64, written: usize, what: &str) {
        let home = self.home();
        let over = || {
            journal::read(&home).is_ok_and(|j| j.state == State::None && j.owner == Owner::App)
                && self.jobs.find(&helper_job(APP)) == Found::Gone
                && self.runs().as_deref() == Some(version)
        };
        self.soon(&format!("{what}: whole, with {version}"), S(60), over);
        let table = Config::load(&self.place().join("Contents/Resources/millryte.json"));
        assert_eq!(table.unwrap().tools.len(), 2, "{what}");
        let c = rusqlite::Connection::open(self.root().join("floor.db")).unwrap();
        let got: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(got, store, "{what}\n{}", self.log());
        let sum: (i64, i64) = c
            .query_row(
                "SELECT count(DISTINCT text), count(*) FROM notes WHERE text LIKE 'agent %'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            sum,
            (written as i64, written as i64),
            "{what}: a write is lost\n{}",
            self.log()
        );
        let ok: String = c
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ok, "ok", "{what}");
        for f in ["plan.json", "hand", "waiting.json", "message", "keep"] {
            assert!(
                !helper::folder(&home).join(f).exists(),
                "{what}: {f} is left"
            );
        }
        let files = self.root().join("user/Library/LaunchAgents");
        let jobs = std::fs::read_dir(files).map_or(0, Iterator::count);
        assert_eq!(jobs, 0, "{what}: the job's file is left");
        // Asked of the tool itself: a request to change something is refused for other reasons, too.
        self.soon(&format!("{what}: changes are accepted"), S(5), || {
            self.takes_changes(store) == Some(true)
        });
    }

    /// Whether floor takes changes, as it says itself, if it runs and its store has this version.
    fn takes_changes(&self, store: i64) -> Option<bool> {
        let at = (Ipv4Addr::LOCALHOST, self.port).into();
        let host = format!("floor.localhost:{}", self.port);
        let m = millryte::http::get(at, &host, "/health", S(2)).ok()?;
        let v: serde_json::Value = serde_json::from_slice(&m.body).ok()?;
        (v["store"]["version"] == store).then(|| v["changes"].as_bool())?
    }

    /// Writes as a command does: shares the lock, asks the journal, and counts only what was stored.
    fn agent(&self, stop: &AtomicBool) -> usize {
        let mut n = 0;
        while !stop.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(15));
            let lock = Lock::open(&self.home()).unwrap();
            if !lock.try_shared() || !matches!(journal::commands(&self.home()), Commands::Run(_)) {
                continue;
            }
            let c = rusqlite::Connection::open(self.root().join("floor.db")).unwrap();
            c.busy_timeout(S(5)).unwrap();
            c.execute("INSERT INTO notes VALUES (?)", [format!("agent {n}")])
                .unwrap();
            n += 1;
        }
        n
    }

    /// Run `f` while the agent writes, and give what it wrote.
    fn while_an_agent_writes(&self, f: impl FnOnce()) -> usize {
        let stop = AtomicBool::new(false);
        struct Stop<'a>(&'a AtomicBool);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                self.0.store(true, SeqCst);
            }
        }
        std::thread::scope(|s| {
            let agent = s.spawn(|| self.agent(&stop));
            {
                let _stop = Stop(&stop);
                f();
                // And a little after it.
                std::thread::sleep(Duration::from_millis(200));
            }
            agent.join().unwrap()
        })
    }
}

const GOOD: &str = "store=2";
/// Passes the trial, upgrades the store, and then crashes.
const BAD: &str = "store=2,outside,crash=300";

/// The update is over: decided, or called off.
fn over(w: &World) -> bool {
    let quiet = journal::read(&w.home()).is_ok_and(|j| j.state == State::None);
    quiet && w.jobs.find(&helper_job(APP)) == Found::Gone && w.runs().is_some()
}

#[test]
fn a_good_version_stays_and_a_bad_one_is_taken_back_while_an_agent_writes() {
    std::thread::scope(|s| {
        for (words, version, store, outcome) in [
            (GOOD, "1.3.0", 2, Outcome::Worked),
            (BAD, "1.2.0", 1, Outcome::Bad),
            // No store changes.
            ("store=1", "1.3.0", 1, Outcome::Worked),
            ("store=1,outside,crash=300", "1.2.0", 1, Outcome::Bad),
        ] {
            s.spawn(move || {
                let w = World::new(words, "");
                let written = w.while_an_agent_writes(|| {
                    w.go();
                    if words == GOOD {
                        w.soon("the new version is checked", S(60), || {
                            w.takes_changes(2).is_some()
                        });
                        let state = journal::read(&w.home()).unwrap().state;
                        assert_eq!(state, State::Swapped);
                        assert_eq!(w.takes_changes(2), Some(false), "not decided yet");
                    }
                    w.soon("a result", S(60), || w.report().is_some());
                    w.soon("it is over", S(60), || over(&w));
                });
                w.is_whole(version, store, written, words);
                assert_eq!(w.report().unwrap().outcome, outcome, "{words}\n{}", w.log());
                assert!(written > 20, "{written}");
                println!("{words}: {written} notes\n{}", w.log());
            });
        }
    });
}

#[test]
fn the_user_is_told_in_the_app_or_by_one_message_and_a_download_ends_it() {
    let w = World::new(GOOD, "helper:new app started");
    let message = w.home().join("logs/message.log");
    let status = || ask(&w.home(), &Ask::Status).ok();
    let written = w.while_an_agent_writes(|| {
        w.go();
        w.soon("killed", S(60), || w.root().join("killed").exists());
        // Before macOS starts the helper again: the files that it needs are gone, and the old app, too.
        std::fs::remove_file(helper::folder(&w.home()).join("plan.json")).unwrap();
        std::fs::remove_dir_all(begin::new_app(&w.home())).unwrap();
        // The new version is in place. Its tools take no changes, and it says why.
        w.soon("the new version tells", S(30), || {
            status().is_some_and(|s| {
                let said = s
                    .notice
                    .is_some_and(|n| n.wrong && n.text.contains("Download Millryte 1.2.0"));
                said && s.version == "1.3.0"
            })
        });
        // What the menu gets.
        let notice = status().unwrap().notice.unwrap();
        assert!(notice.busy, "no Quit now");
        let answers = notice.told.unwrap().answers;
        assert_eq!(answers, [helper::Answer::Keep]);
        std::thread::sleep(S(3));
        assert!(!message.exists(), "an app can tell it");
        // Now nobody can.
        std::fs::remove_dir_all(w.place()).unwrap();
        w.jobs.restart(APP).unwrap();
        w.soon("the message", S(30), || message.exists());
        let text = std::fs::read_to_string(&message).unwrap();
        assert!(
            text.contains("Millryte 1.2.0") && text.contains("Your data is safe"),
            "{text}"
        );
        std::fs::remove_file(&message).unwrap();
        std::thread::sleep(S(5));
        assert!(!message.exists(), "only once");
        // Whole, as the Finder does it. In an app that macOS has started, it does not let every program change something.
        let download = w.root().join("Millryte.app");
        bundle(&download, "1.2.0", &w.table);
        std::fs::rename(&download, w.place()).unwrap();
        w.soon("it is over", S(60), || over(&w));
    });
    w.is_whole("1.2.0", 1, written, "downloaded");
    println!("{written} notes\n{}", w.log());
}

/// The steps that the helper of one run writes to its log.
fn steps(words: &str) -> Vec<String> {
    let w = World::new(words, "");
    w.go();
    w.soon("a result", S(60), || w.report().is_some());
    w.soon("it is over", S(60), || over(&w));
    let log = w.log();
    let mut all: Vec<String> = log
        .lines()
        .map(|l| l.split_once(' ').unwrap().1.to_owned())
        .filter(|l| !l.contains('.') && l != "it goes on")
        .collect();
    all.dedup();
    all
}

#[test]
fn killed_at_every_step_it_ends_whole() {
    let mut all: Vec<(&str, String)> = vec![];
    for words in [GOOD, BAD] {
        for step in ["handed", "taken"]
            .map(str::to_owned)
            .into_iter()
            .chain(steps(words))
        {
            all.push((words, format!("helper:{step}")));
            all.push((words, format!("both:{step}")));
        }
    }
    for step in [
        "trying",
        "copies deleted",
        "helper registered",
        "helper connected",
        "holding",
        "tools stopped",
        "locked",
        "nobody has them open",
        "helper ready",
        "signed over",
    ] {
        all.push((GOOD, format!("app:{step}")));
    }
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some((words, kill)) = all.get(next.fetch_add(1, SeqCst)) {
                    let w = World::new(words, kill);
                    let killed = || w.root().join("killed").exists();
                    let written = w.while_an_agent_writes(|| {
                        w.go();
                        // "handed" and "taken" are not known to both.
                        let none = kill == "both:handed" || kill == "both:taken";
                        w.soon(&format!("{kill} is reached"), S(60), || none || killed());
                        std::thread::sleep(Duration::from_millis(500));
                        w.soon(&format!("{words} {kill}: over"), S(60), || over(&w));
                    });
                    let now = w.runs().unwrap_or_default();
                    // Which one it is depends on the step. What counts is that all of it is of one version.
                    let store = if now == "1.3.0" { 2 } else { 1 };
                    w.is_whole(&now, store, written, &format!("{words} {kill}"));
                    if *words == BAD {
                        assert_eq!(now, "1.2.0", "{kill}\n{}", w.log());
                    }
                    println!("{words} {kill}: {now}, {written} notes");
                }
            });
        }
    });
}
