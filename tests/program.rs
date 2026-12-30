//! A whole update with real processes: the app without its menu in a signed bundle, the helper's own program, and the
//! stand-in as every tool. Only macOS's service manager is played. An agent writes to a store all the time, and the programs
//! are killed with SIGKILL at every step.

mod budget;
mod github;
mod service;

use budget::Budget;
use millryte::config::Config;
use millryte::control::{ask, Ask};
use millryte::link::keep;
use millryte::status::State as Tool;
use millryte::update::helper::{self, Outcome, Report};
use millryte::update::jobs::{Found, Job, Jobs};
use millryte::update::journal::{self, Commands, Owner, State};
use millryte::update::lock::Lock;
use millryte::update::{begin, helper_job};
use service::{each, link, script, shared, Pretend};
use std::collections::{BTreeMap, HashMap};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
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

/// Where one update can run, with ports of its own. A test waits until one is free. The next one there has the same ports, and so the same signed apps.
struct Place([u16; 2], #[allow(dead_code)] Budget);

const PLACES: usize = 8;
/// Mostly fewer, and a few more for a moment.
const PROCESSES: usize = 4;
static FREE: (Mutex<Option<Vec<[u16; 2]>>>, Condvar) = (Mutex::new(None), Condvar::new());

impl Place {
    fn take() -> Place {
        let budget = Budget::take(PROCESSES);
        let mut free = FREE.0.lock().unwrap();
        let all = free.get_or_insert_with(|| {
            // Below those that macOS hands out, or somebody could get one between two tests.
            let first = 20_000 + (std::process::id() % 20_000) as u16;
            let mut ports = (first..49_000).filter(|p| is_free(*p));
            let mut next = || ports.next().unwrap();
            (0..PLACES).map(|_| [next(), next()]).collect()
        });
        if let Some(p) = all.pop() {
            return Place(p, budget);
        }
        let none = |f: &mut Option<Vec<_>>| f.as_ref().unwrap().is_empty();
        free = FREE.1.wait_while(free, none).unwrap();
        Place(free.as_mut().unwrap().pop().unwrap(), budget)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        // The tools end by themselves once their app is gone.
        let end = Instant::now() + S(20);
        while !self.0.iter().all(|p| is_free(*p)) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut free = FREE.0.lock().unwrap_or_else(|e| e.into_inner());
        free.as_mut().unwrap().push(self.0);
        FREE.1.notify_one();
    }
}

fn is_free(port: u16) -> bool {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
        && TcpListener::bind((Ipv6Addr::LOCALHOST, port)).is_ok()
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
    // A clone, which takes no room.
    let main = c.join("MacOS/Millryte");
    sh(
        "/bin/cp",
        &["-c", env!("CARGO_BIN_EXE_headless"), main.to_str().unwrap()],
    );
    for f in std::fs::read_dir(helpers()).unwrap() {
        let f = f.unwrap();
        link(&f.path(), &c.join("Helpers").join(f.file_name()));
    }
    sign(at);
}

/// The programs in `Helpers`, signed once for all apps.
fn helpers() -> &'static Path {
    static AT: OnceLock<PathBuf> = OnceLock::new();
    AT.get_or_init(|| {
        let at = shared().join("helpers");
        std::fs::create_dir(&at).unwrap();
        for (from, name) in [
            (env!("CARGO_BIN_EXE_millryte"), "millryte"),
            (env!("CARGO_BIN_EXE_millryte-helper"), "millryte-helper"),
            (env!("CARGO_BIN_EXE_stand-in"), "stand-in"),
        ] {
            let to = at.join(name);
            sh("/bin/cp", &["-c", from, to.to_str().unwrap()]);
            sign_as(
                &to,
                &format!("{APP}.{}", name.trim_start_matches("millryte-")),
            );
            start_once(&to);
        }
        at
    })
}

/// The same as `bundle`, but signed only once for each version and table.
fn known_bundle(at: &Path, version: &str, table: &str) {
    type One = Arc<OnceLock<PathBuf>>;
    static MADE: Mutex<Option<HashMap<(String, String), One>>> = Mutex::new(None);
    static N: AtomicUsize = AtomicUsize::new(0);
    let one = {
        let mut made = MADE.lock().unwrap();
        let key = (version.to_owned(), table.to_owned());
        made.get_or_insert_default().entry(key).or_default().clone()
    };
    let from = one.get_or_init(|| {
        let at = shared().join(format!("{}.app", N.fetch_add(1, SeqCst)));
        bundle(&at, version, table);
        at
    });
    lay(from, at);
}

/// The programs are links. The other files are copies, because tests write into them.
fn lay(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for f in std::fs::read_dir(from).unwrap() {
        let f = f.unwrap();
        let at = to.join(f.file_name());
        if f.file_type().unwrap().is_dir() {
            lay(&f.path(), &at);
        } else if from.ends_with("MacOS") || from.ends_with("Helpers") {
            link(&f.path(), &at);
        } else {
            std::fs::copy(f.path(), at).unwrap();
        }
    }
}

/// A real one can be named, such as "Developer ID Application". Then the programs ask for the company's signature, too.
fn signer() -> Option<String> {
    std::env::var("MILLRYTE_TEST_SIGN").ok()
}

fn sign(app: &Path) {
    sign_as(app, APP);
    let program = app.join("Contents/MacOS/Millryte");
    if program.exists() {
        start_once(&program);
    }
}

/// macOS checks a new file at its first start, which takes seconds on a busy Mac. An update that has only a few seconds to judge the
/// new version would blame it. What a slow start does has a test of its own. Without arguments these programs only end.
fn start_once(program: &Path) {
    let out = Command::new(program).stdin(Stdio::null()).output().unwrap();
    assert!(out.status.code().is_some(), "{out:?}");
}

fn sign_as(what: &Path, identifier: &str) {
    let who = signer().unwrap_or("-".into());
    let what = what.to_str().unwrap();
    sh(
        "/usr/bin/codesign",
        &[
            "--force",
            "--timestamp=none",
            "--sign",
            &who,
            "--identifier",
            identifier,
            what,
        ],
    );
}

/// For the programs. Without a certificate they only ask for the identifiers.
fn no_certificate() -> &'static [(&'static str, &'static str)] {
    match signer() {
        Some(_) => &[],
        None => &[("MILLRYTE_TEST_NO_CERTIFICATE", "1")],
    }
}

struct World {
    /// A short path: a socket's may only have 104 characters.
    dir: tempfile::TempDir,
    jobs: Pretend,
    port: u16,
    /// Of version 1.2.0.
    table: String,
    /// Free again after everything above has ended.
    _place: Place,
    /// A program that has a store open.
    _open: Mutex<Option<rusqlite::Connection>>,
}

/// What this Mac is to others.
#[derive(Clone, Copy, PartialEq)]
enum Joined {
    No,
    Yes,
    /// Its records are still in their place, because a program has one of them open.
    NotAside,
    /// DEV-2006. It has not joined, and by this rule of `link/moves.rs` nobody can tell whether it still has its records.
    Unclear(u8),
}

impl World {
    /// `words` are the stand-in's, for `floor` in the new version. `kill` is where a program is killed.
    fn new(words: &str, kill: &str) -> World {
        World::with(words, kill, 0, 0)
    }

    /// The new app takes `slow` milliseconds before it does anything. If it does, every wait is as in a release. A look of the
    /// helper that finds everything well takes `look` milliseconds longer.
    fn with(words: &str, kill: &str, slow: u64, look: u64) -> World {
        World::made(words, kill, slow, look, Joined::No)
    }

    /// `state`: this Mac may have joined another one, which is not there. Each tool has a folder of its own then.
    fn made(words: &str, kill: &str, slow: u64, look: u64, state: Joined) -> World {
        let joined = matches!(state, Joined::Yes | Joined::NotAside);
        let dir = tempfile::Builder::new()
            .prefix("m")
            .tempdir_in(budget::short())
            .unwrap();
        let place = Place::take();
        let [port, other] = place.0;
        let mut w = World {
            table: String::new(),
            jobs: Pretend::new(),
            port,
            dir,
            _place: place,
            _open: Mutex::default(),
        };
        // Nothing in it belongs to one test only: `~` is the folder of the test.
        let table = |words: &str| {
            let tool = |name: &str, port: u16, words: &str| {
                let store = match joined {
                    true => format!("~/{name}/{name}.db"),
                    false => format!("~/{name}.db"),
                };
                serde_json::json!({
                    "name": name, "title": name, "port": port, "program": "Helpers/stand-in",
                    "store": { "variable": "STAND_IN_DB", "path": store },
                    "env": { "STAND_IN_DEFAULT_DB": store, "STAND_IN": words },
                })
            };
            let tools = [
                tool("floor", w.port, words),
                tool("rulebook", other, "store=1"),
            ];
            serde_json::json!({ "identifier": APP, "home": "~/h", "tools": tools }).to_string()
        };
        if joined {
            w.has_joined(state == Joined::NotAside);
        }
        if let Joined::Unclear(rule) = state {
            w.is_unclear(rule);
        }
        if state == Joined::NotAside {
            let c = rusqlite::Connection::open(w.root().join("floor/floor.db")).unwrap();
            c.query_row("SELECT count(*) FROM notes", [], |_| Ok(()))
                .unwrap();
            w._open = Mutex::new(Some(c));
        }
        let (old, new) = (table("store=1"), table(words));
        known_bundle(&w.place(), "1.2.0", &old);
        known_bundle(&begin::new_app(&w.home()), "1.3.0", &new);
        if slow > 0 {
            let app = begin::new_app(&w.home());
            let file = app.join("Contents/Resources/test-slow");
            std::fs::write(file, slow.to_string()).unwrap();
            sign(&app);
        }
        // Plays what macOS says of the battery: a line of `battery` each time, the last one from then on.
        let pmset = w.root().join("pmset");
        let text = "#!/bin/sh\n[ \"$1\" = warm ] && exit\ncd \"${0%/*}\"\necho >> asked\nn=$(wc -l < asked)\n\
             left=$(head -n $n battery | tail -n 1)\n\
             echo \"Now drawing from 'Battery Power'\"\n\
             echo \" -InternalBattery-0 (id=1)\t$left%; discharging; 1:00 remaining present: true\"\n";
        std::fs::write(w.root().join("battery"), "20\n").unwrap();
        script("pmset", text, &pmset);
        w.table = old;
        let (user, killed) = (w.root(), w.root().join("killed"));
        let look = look.to_string();
        let env = [
            ("MILLRYTE_TEST_FAST", "1"),
            ("MILLRYTE_TEST_SLOW_LOOK", look.as_str()),
            ("MILLRYTE_TEST_KILL", kill),
            ("MILLRYTE_TEST_KILLED", killed.to_str().unwrap()),
            ("MILLRYTE_TEST_PMSET", pmset.to_str().unwrap()),
        ];
        // Without the first one for a slow app.
        let env = &env[usize::from(slow > 0)..];
        let env = [
            &[("HOME", user.to_str().unwrap()), ("SHELL", "/bin/sh")],
            env,
            no_certificate(),
        ]
        .concat();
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
        let up = match state {
            Joined::No => Tool::Running,
            Joined::Unclear(_) => Tool::Refused,
            _ => Tool::Elsewhere,
        };
        w.soon("the app runs", S(30), || {
            w.all_are(up) == Some("1.2.0".into())
        });
        w
    }

    /// As a version before this one could leave it: joined, and its own records still in their place. `named`: as after a kill right after
    /// joining, `mac.json` names a folder for them. With that, a store that is open is found before anything is held.
    fn has_joined(&self, named: bool) {
        for tool in ["floor", "rulebook"] {
            let folder = self.root().join(tool);
            std::fs::create_dir(&folder).unwrap();
            let c = rusqlite::Connection::open(folder.join(format!("{tool}.db"))).unwrap();
            c.execute_batch(
                "CREATE TABLE notes (text TEXT); INSERT INTO notes VALUES ('mine'); PRAGMA user_version = 1",
            )
            .unwrap();
        }
        let home = self.home();
        std::fs::create_dir(&home).unwrap();
        let (mut b, _) = keep::begin(&home, "Laptop").unwrap();
        b.role = keep::Role::Joined;
        // Nobody is there.
        b.records = Some(
            serde_json::from_value(serde_json::json!({
                "id": "ab".repeat(32), "name": "Studio", "host": "localhost", "port": free(),
            }))
            .unwrap(),
        );
        if named {
            b.more
                .insert("old_records".into(), "20261229T101500.000Z".into());
        }
        keep::save(&home, &b).unwrap();
    }

    fn is_unclear(&self, rule: u8) {
        use std::os::unix::fs::PermissionsExt;
        for tool in ["floor", "rulebook"] {
            let c = rusqlite::Connection::open(self.root().join(format!("{tool}.db"))).unwrap();
            c.execute_batch(
                "CREATE TABLE notes (text TEXT); INSERT INTO notes VALUES ('mine'); PRAGMA user_version = 1",
            )
            .unwrap();
        }
        let home = self.home();
        std::fs::create_dir(&home).unwrap();
        let (mut b, _) = keep::begin(&home, "Laptop").unwrap();
        if rule > 1 {
            let line = serde_json::json!({ "kind": "undone", "move": "1" });
            b.more.insert("line".into(), line);
        }
        keep::save(&home, &b).unwrap();
        let text = match rule {
            1 => "{",
            2 => return,
            _ => r#"{ "format": 1, "lines": [] }"#,
        };
        let at = home.join("moves.json");
        std::fs::write(&at, text).unwrap();
        std::fs::set_permissions(at, PermissionsExt::from_mode(0o600)).unwrap();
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
        self.all_are(Tool::Running)
    }

    fn all_are(&self, state: Tool) -> Option<String> {
        let s = ask(&self.home(), &Ask::Status).ok()?;
        let all = s.notice.is_none() && s.tools.iter().all(|t| t.state == state);
        all.then_some(s.version)
    }

    fn go(&self) {
        std::fs::write(self.root().join("go"), "").unwrap();
    }

    /// All that a notification would have said. Also after another start of the app.
    fn told(&self, want: &str) {
        let news =
            || std::fs::read_to_string(self.home().join("logs/news.log")).unwrap_or_default();
        // If the app ends just before it has noted that, it tells it again, and macOS puts the second in the place of the first.
        let noted =
            || std::fs::read_to_string(self.home().join("update-news.json")).unwrap_or_default();
        self.soon("the news", S(20), || noted().contains(r#""told":true"#));
        self.jobs.restart(APP).unwrap();
        self.soon("the app runs again", S(30), || {
            ask(&self.home(), &Ask::Status)
                .is_ok_and(|s| s.tools.iter().all(|t| t.state == Tool::Running))
        });
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(news(), want, "{}", self.log());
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
        let files = self.root().join("Library/LaunchAgents");
        self.soon(&format!("{what}: the job's file is gone"), S(10), || {
            std::fs::read_dir(&files).map_or(0, Iterator::count) == 0
        });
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
                if words == GOOD {
                    // No tool has a version in these tables, so nothing is said about that.
                    w.told("Millryte 1.3.0 is installed\n\n");
                }
                assert!(written > 20, "{written}");
                println!("{words}: {written} notes\n{}", w.log());
            });
        }
    });
}

/// Between two looks that are more than a second apart, a tool can crash and be started again. These times are chosen so that a
/// look always finds it running.
#[test]
fn a_version_that_keeps_crashing_is_taken_back_also_when_the_looks_are_slow() {
    let words = [BAD, "store=1,outside,crash=300"];
    let all: Vec<_> = [1100, 1600]
        .into_iter()
        .flat_map(|look| words.map(|w| (look, w)))
        .collect();
    each(PLACES, &all, |&(look, words)| {
        let w = World::with(words, "", 0, look);
        let written = w.while_an_agent_writes(|| {
            w.go();
            w.soon("a result", S(60), || w.report().is_some());
            w.soon("it is over", S(60), || over(&w));
        });
        let what = format!("{words}, {look} ms");
        w.is_whole("1.2.0", 1, written, &what);
        let outcome = w.report().unwrap().outcome;
        assert_eq!(outcome, Outcome::Bad, "{what}\n{}", w.log());
    });
}

/// Two slow looks at the same processes are enough.
#[test]
fn a_good_version_stays_also_when_the_looks_are_slow() {
    let w = World::with(GOOD, "", 0, 1600);
    let written = w.while_an_agent_writes(|| {
        w.go();
        w.soon("a result", S(60), || w.report().is_some());
        w.soon("it is over", S(60), || over(&w));
    });
    w.is_whole("1.3.0", 2, written, "slow looks");
    assert_eq!(w.report().unwrap().outcome, Outcome::Worked, "{}", w.log());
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
        let told = notice.told.unwrap();
        assert_eq!(told.answers, [helper::Answer::Keep, helper::Answer::ByHand]);
        std::thread::sleep(S(10));
        assert!(!message.exists(), "an app can tell it");
        // The user quits to replace it, as the menu does it, but leaves it at that.
        told.answer(&w.home(), helper::Answer::ByHand).unwrap();
        let Found::There(Some(pid)) = w.jobs.find(APP) else {
            panic!("no app runs");
        };
        unsafe { libc::kill(pid, libc::SIGTERM) };
        w.soon("it has quit", S(10), || {
            w.jobs.find(APP) == Found::There(None)
        });
        std::thread::sleep(S(1));
        assert_eq!(
            w.jobs.find(APP),
            Found::There(None),
            "the Finder can replace it\n{}",
            w.log()
        );
        w.soon("it comes back", S(30), || status().is_some());
        assert!(!message.exists(), "an app can tell it");
        // Now nobody can.
        std::fs::remove_dir_all(w.place()).unwrap();
        w.jobs.restart(APP).unwrap();
        // The file is there before its text is.
        let text = || std::fs::read_to_string(&message).unwrap_or_default();
        w.soon("the message", S(30), || text().ends_with('\n'));
        let text = text();
        assert!(
            text.contains("Millryte 1.2.0") && text.contains("Your data is safe"),
            "{text}"
        );
        std::fs::remove_file(&message).unwrap();
        std::thread::sleep(S(10));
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
    static KNOWN: [OnceLock<Vec<String>>; 2] = [const { OnceLock::new() }; 2];
    let known = &KNOWN[usize::from(words == BAD)];
    known.get_or_init(|| look_at_steps(words)).clone()
}

fn look_at_steps(words: &str) -> Vec<String> {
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
    // Two updates that nobody kills, side by side.
    each(2, &[GOOD, BAD], |words| drop(steps(words)));
    for words in [GOOD, BAD] {
        for step in ["handed", "taken"]
            .map(str::to_owned)
            .into_iter()
            .chain(steps(words))
        {
            for who in ["helper", "both"] {
                let one = (words, format!("{who}:{step}"));
                // Some steps come twice, and it is always killed at the first of them.
                if !all.contains(&one) {
                    all.push(one);
                }
            }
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
    each(PLACES, &all, |(words, kill)| {
        let w = World::new(words, kill);
        let killed = || w.root().join("killed").exists();
        // "handed" and "taken" are not known to both, so nothing is killed.
        let none = kill == "both:handed" || kill == "both:taken";
        let written = w.while_an_agent_writes(|| {
            w.go();
            // Without a wait for the result, an update that has not begun yet would look like one that is over.
            w.soon(&format!("{kill} is reached"), S(60), || {
                if none {
                    w.report().is_some()
                } else {
                    killed()
                }
            });
            std::thread::sleep(Duration::from_millis(500));
            w.soon(&format!("{words} {kill}: over"), S(60), || over(&w));
        });
        let now = w.runs().unwrap_or_default();
        if none && *words == GOOD {
            assert_eq!(now, "1.3.0", "{kill}\n{}", w.log());
        }
        // Which one it is depends on the step. What counts is that all of it is of one version.
        let store = if now == "1.3.0" { 2 } else { 1 };
        w.is_whole(&now, store, written, &format!("{words} {kill}"));
        if *words == BAD {
            assert_eq!(now, "1.2.0", "{kill}\n{}", w.log());
        }
        println!("{words} {kill}: {now}, {written} notes");
    });
}

/// How a helper is gone for good.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Lost {
    /// Its job and its program.
    Files,
    /// Only the program. macOS keeps the job, and never gets it to run.
    Program,
    /// Switched off in System Settings, and on again once the app has asked for it.
    Off,
}

#[test]
fn without_a_helper_at_any_step_the_app_brings_it_back() {
    let mut all: Vec<(&str, String, Lost)> = vec![];
    let mut all_steps = 0;
    for words in [GOOD, BAD] {
        let first = ["handed", "taken"].map(str::to_owned);
        for step in first.into_iter().chain(steps(words)) {
            let every = std::env::var_os("MILLRYTE_TEST_ALL").is_some();
            for (i, lost) in [Lost::Files, Lost::Program, Lost::Off]
                .into_iter()
                .enumerate()
            {
                // All three at every step take eight minutes.
                if every || i == all_steps % 3 {
                    all.push((words, step.clone(), lost));
                }
            }
            all_steps += 1;
        }
    }
    each(PLACES, &all, |(words, step, lost)| {
        without_a_helper(words, step, *lost);
    });
}

fn without_a_helper(words: &str, step: &str, lost: Lost) {
    let what = format!("{words} {step} {lost:?}");
    let w = World::new(words, &format!("helper:{step}"));
    let me = helper_job(APP);
    let mut asked = false;
    let written = w.while_an_agent_writes(|| {
        w.go();
        let killed = w.root().join("killed");
        w.soon(&format!("{what}: killed"), S(60), || killed.exists());
        // Before macOS starts it again, which takes a second.
        let _ = std::fs::remove_file(begin::helper_copy(&w.home()));
        match lost {
            Lost::Files => w.jobs.remove(&me).unwrap(),
            Lost::Program => {}
            Lost::Off => w.jobs.switch(&me, false),
        }
        // Once it is decided, the tools run, and there is nothing to ask for.
        let open = || {
            journal::read(&w.home())
                .is_ok_and(|j| j.owner == Owner::Helper && j.state != State::Done)
        };
        // Nobody starts the app if the helper had just ended it. Then the user does, or the next login.
        std::thread::sleep(S(2));
        if w.jobs.find(APP) == Found::There(None) {
            w.jobs.restart(APP).unwrap();
        }
        if lost == Lost::Off && open() {
            w.soon(&format!("{what}: the app asks for it"), S(30), || {
                let s = ask(&w.home(), &Ask::Status);
                s.is_ok_and(|s| s.notice.is_some_and(|n| n.login_items))
            });
            asked = true;
            assert!(open(), "{what}: the app itself finishes nothing");
        }
        if !open() {
            w.soon(&format!("{what}: the tools run"), S(30), || {
                w.runs().is_some()
            });
        }
        w.jobs.switch(&me, true);
        w.soon(&format!("{what}: over"), S(60), || over(&w));
    });
    let now = w.runs().unwrap_or_default();
    let store = if now == "1.3.0" { 2 } else { 1 };
    w.is_whole(&now, store, written, &what);
    if words == BAD {
        assert_eq!(now, "1.2.0", "{what}\n{}", w.log());
    }
    println!("{what}: {now}, {written} notes, asked {asked}");
}

#[test]
fn an_app_that_needs_half_a_minute_to_start_is_not_a_bad_one() {
    let w = World::with(GOOD, "", 30_000, 0);
    let begun = Instant::now();
    let written = w.while_an_agent_writes(|| {
        w.go();
        w.soon("a result", S(150), || w.report().is_some());
        w.soon("it is over", S(90), || over(&w));
    });
    assert!(begun.elapsed() > S(30), "{:?}", begun.elapsed());
    assert_eq!(w.report().unwrap().outcome, Outcome::Worked, "{}", w.log());
    w.is_whole("1.3.0", 2, written, "slow");
}

#[test]
fn no_update_goes_on_with_a_battery_that_is_nearly_empty() {
    // Before the trial, and after it.
    each(PLACES, &["19\n", "20\n19\n"], |&battery| {
        let w = World::new(GOOD, "");
        std::fs::write(w.root().join("battery"), battery).unwrap();
        let registered = w.root().join("registered");
        let count = format!("[ \"$1\" = bootstrap ] && echo >> {}", registered.display());
        in_front_of_launchctl(&w, &count);
        let why = w.root().join("go.why");
        let written = w.while_an_agent_writes(|| {
            w.go();
            w.soon("it is called off", S(60), || why.exists());
            w.soon("why", S(5), || {
                std::fs::read_to_string(&why)
                    .unwrap()
                    .contains("The battery is at 19%")
            });
        });
        let asked = std::fs::read_to_string(w.root().join("asked")).unwrap();
        assert_eq!(asked.lines().count(), battery.lines().count());
        // Once is the look whether macOS runs it, which comes after the first question. The update's own would be the second.
        let times = std::fs::read_to_string(&registered).unwrap_or_default();
        let want = battery.lines().count() - 1;
        assert_eq!(times.lines().count(), want, "{battery}");
        assert_eq!(w.jobs.find(&helper_job(APP)), Found::Gone, "no helper");
        assert!(w.report().is_none(), "no update was begun");
        assert!(!w.home().join("trial").exists(), "the copies are deleted");
        w.is_whole("1.2.0", 1, written, battery);
    });
}

#[test]
fn the_app_can_quit_at_every_moment_of_the_hand_over() {
    let all = [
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
    ];
    each(PLACES, &all, |step| {
        let w = World::new(GOOD, &format!("app-quits:{step}"));
        let mut signed = false;
        let written = w.while_an_agent_writes(|| {
            w.go();
            let quit = w.root().join("killed");
            w.soon(&format!("{step}: quits"), S(60), || quit.exists());
            let j = || journal::read(&w.home()).unwrap();
            w.soon(&format!("{step}: decided"), S(30), || {
                j().owner == Owner::Helper || w.jobs.find(APP) == Found::There(None)
            });
            signed = j().owner == Owner::Helper;
            if !signed {
                assert_eq!(j().state, State::None, "{step}: the journal is clear");
                // It ended as the user wished, so only the user opens it again.
                std::thread::sleep(S(2));
                assert_eq!(w.jobs.find(APP), Found::There(None), "{step}");
                w.jobs.restart(APP).unwrap();
            }
            w.soon(&format!("{step}: over"), S(60), || over(&w));
        });
        if *step == "signed over" {
            assert!(signed);
        }
        let (now, store) = if signed { ("1.3.0", 2) } else { ("1.2.0", 1) };
        w.is_whole(now, store, written, step);
        println!("quit at {step}: {now}, {written} notes");
    });
}

/// Every row of every table, each value with the name of its column. The step of a throwaway version adds a table, which is left out.
type Rows = BTreeMap<String, Vec<BTreeMap<String, String>>>;

/// The session in Drafting Desk that the agent writes to.
const AGENT: &str = "the-agent-writes-here";

fn rows(store: &Path) -> Rows {
    let c = rusqlite::Connection::open(store).unwrap();
    let tables = "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name <> 'made_up_step'";
    let mut tables = c.prepare(tables).unwrap();
    let tables = tables.query_map([], |r| r.get::<_, String>(0)).unwrap();
    let read = |table: String| {
        let mut all = c.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
        let columns: Vec<String> = all.column_names().map(str::to_owned).collect();
        let row = |r: &rusqlite::Row| {
            let value = |(i, n): (usize, &String)| {
                let v: rusqlite::types::Value = r.get(i)?;
                Ok((n.clone(), format!("{v:?}")))
            };
            let mut row: BTreeMap<_, _> = columns
                .iter()
                .enumerate()
                .map(value)
                .collect::<rusqlite::Result<_>>()?;
            // When the agent was last there, on its own row. Nothing else may change.
            if table == "agents" {
                row.remove("seen_at");
            } else if row.get("slug").is_some_and(|s| s.contains(AGENT)) {
                row.remove("updated_at");
            }
            Ok(row)
        };
        let all = all.query_map([], row).unwrap().map(Result::unwrap);
        let all = all.collect();
        (table, all)
    };
    tables.map(|t| read(t.unwrap())).collect()
}

/// What is in one and not in the other, as `table: row`. A row with a new column is the same row.
fn missing(from: &Rows, there: &Rows) -> Vec<String> {
    let mut out = vec![];
    for (table, rows) in from {
        let none = vec![];
        let mut left: Vec<_> = there.get(table).unwrap_or(&none).iter().collect();
        for row in rows {
            let same = |o: &&BTreeMap<_, _>| row.iter().all(|(k, v)| o.get(k) == Some(v));
            match left.iter().position(same) {
                Some(i) => drop(left.swap_remove(i)),
                None => out.push(format!("{table}: {row:?}")),
            }
        }
    }
    out
}

/// The four real tools, on made-up stores that hold what a person signed off, while an agent writes through the launcher.
/// `MILLRYTE_TEST_REAL` is the folder that `scripts/real-tools.sh` makes. To go back, a fifth tool passes its trial and then crashes.
#[test]
#[ignore = "needs real tools: see scripts/real-tools.sh"]
fn real_tools_go_forward_and_back_and_everything_signed_off_stays() {
    const REAL: [(&str, &str); 4] = [
        ("floor", "FLOOR_DB"),
        ("rulebook", "RULEBOOK_DB"),
        ("drafting-desk", "DRAFTING_DESK_DB"),
        ("review-desk", "REVIEW_DESK_DB"),
    ];
    // Without `gh`, `floor` and `rulebook`: a desk would run them.
    const PATH: &str = "/usr/bin:/bin";
    const NONE: [String; 0] = [];
    let real = PathBuf::from(std::env::var("MILLRYTE_TEST_REAL").unwrap());
    for (words, version) in [("store=1", "1.3.0"), ("store=1,outside,crash=300", "1.2.0")] {
        let dir = tempfile::Builder::new()
            .prefix("m")
            .tempdir_in(budget::short())
            .unwrap();
        let mut w = World {
            table: String::new(),
            jobs: Pretend::new(),
            port: free(),
            dir,
            _place: Place::take(),
            _open: Mutex::default(),
        };
        let (user, root) = (w.root().join("user"), w.root());
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(w.home()).unwrap();
        // Where the launcher looks.
        std::os::unix::fs::symlink(w.home(), user.join(".millryte")).unwrap();
        let store = |name: &str| root.join(format!("{name}.db"));
        for (name, _) in &REAL[1..] {
            std::fs::copy(real.join(format!("{name}.db")), store(name)).unwrap();
        }
        let tool = |name: &str, var: &str, program: &str, words: &str| {
            let port = if name == "floor" { w.port } else { free() };
            serde_json::json!({
                "name": name, "title": name, "port": port, "program": format!("Helpers/{program}"),
                "store": { "variable": var, "path": store(name) },
                "env": { var: store(name), "STAND_IN": words, "PATH": PATH },
            })
        };
        let mut tools: Vec<_> = REAL.iter().map(|(n, var)| tool(n, var, n, "")).collect();
        tools.push(tool("fifth", "STAND_IN_DB", "stand-in", "store=1"));
        // Ports stay the same in both.
        let old = serde_json::json!({ "identifier": APP, "home": w.home(), "tools": tools });
        let old = old.to_string();
        let new = old.replace("\"store=1\"", &format!("\"{words}\""));
        for (app, v, table, set) in [
            (w.place(), "1.2.0", &old, "old"),
            (begin::new_app(&w.home()), "1.3.0", &new, "new"),
        ] {
            bundle(&app, v, table);
            let helpers = app.join("Contents/Helpers");
            for (name, _) in REAL {
                std::fs::copy(real.join(set).join(name), helpers.join(name)).unwrap();
                sign(&helpers.join(name));
            }
            std::fs::copy(env!("CARGO_BIN_EXE_launcher"), helpers.join("launcher")).unwrap();
            sign(&helpers.join("launcher"));
            sign(&app);
        }
        w.table = old;
        let killed = root.join("killed");
        w.jobs.open(
            &root,
            &[
                &[
                    ("HOME", user.to_str().unwrap()),
                    ("SHELL", "/bin/sh"),
                    ("MILLRYTE_TEST_FAST", "1"),
                    ("MILLRYTE_TEST_KILLED", killed.to_str().unwrap()),
                ][..],
                no_certificate(),
            ]
            .concat(),
        );
        let text = |p: PathBuf| p.to_str().unwrap().to_owned();
        let app = Job {
            label: APP.into(),
            program: w.place().join("Contents/MacOS/Millryte"),
            args: vec![
                text(w.place().join("Contents/Resources/millryte.json")),
                "--update-when".into(),
                text(root.join("go")),
            ],
        };
        w.jobs.add(&app).unwrap();
        w.soon("the app runs", S(60), || w.runs() == Some("1.2.0".into()));

        let run = |name: &str, args: &[&str]| {
            let link = root.join(name);
            let _ = std::os::unix::fs::symlink(user.join(".millryte/launcher"), &link);
            let out = Command::new(&link)
                .args(args)
                .current_dir(&user)
                .env("HOME", &user)
                .env("PATH", PATH)
                .envs(REAL.map(|(name, var)| (var, store(name))))
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{name} {args:?}: {out:?}\n{}",
                w.log()
            );
            String::from_utf8(out.stdout).unwrap()
        };
        // Each goes into a row of its own.
        let write = |n: &str| {
            let note = format!("note {n}");
            run("floor", &["say", &note]);
            run("drafting-desk", &["say", "--session", AGENT, &note]);
            let to = ["message", "reply", "--review", "2", "--step", "draft"];
            run("review-desk", &[&to[..], &["--body", &note]].concat());
            let rule =
                "--prevents loss --stages build --scope everywhere --why made-up --evidence mill";
            let rule: Vec<&str> = rule.split(' ').collect();
            run(
                "rulebook",
                &[&["propose", "--statement", &note], &rule[..]].concat(),
            );
        };
        run(
            "floor",
            &["join", "--project", "made-up", "--area", "agent"],
        );
        write("before");
        // What the tools themselves show.
        let shown = || {
            [
                run("rulebook", &["--json", "show", "1"]),
                run("drafting-desk", &["session", "show", "a-made-up-mill"]),
                run(
                    "review-desk",
                    &["--json", "review", "show", "--review", "1"],
                ),
            ]
        };
        let all = || REAL.map(|(name, _)| rows(&store(name)));
        let at = |store: &Path| {
            let c = rusqlite::Connection::open(store).unwrap();
            c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        let versions = || REAL.map(|(name, _)| at(&store(name)));
        let before = (versions(), shown(), all());
        assert!(before.1[0].contains("\"state\":\"active\""));

        let stop = AtomicBool::new(false);
        let notes = std::thread::scope(|s| {
            let agent = s.spawn(|| {
                let mut n = 0;
                while !stop.load(SeqCst) {
                    write(&n.to_string());
                    n += 1;
                }
                n
            });
            w.go();
            let end = Instant::now() + S(120);
            while w.report().is_none() || !over(&w) {
                if agent.is_finished() || Instant::now() > end {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            std::thread::sleep(S(1));
            stop.store(true, SeqCst);
            agent.join().unwrap()
        });
        assert!(over(&w), "{:?}\n{}", journal::read(&w.home()), w.log());
        assert_eq!(w.runs().as_deref(), Some(version), "{}", w.log());

        assert!(notes > 0, "the agent wrote nothing during the update");
        let next = before.0.map(|v| v + 1);
        let now = if version == "1.2.0" {
            // The new versions had raised them, and that is kept.
            let backups = std::fs::read_dir(w.home().join("backups"));
            let backups =
                backups.expect("no newer store was kept: did the new versions raise anything?");
            let folders: Vec<_> = backups.map(|f| f.unwrap().path()).collect();
            let [folder] = &folders[..] else {
                panic!("{folders:?}")
            };
            let kept = REAL.map(|(n, _)| folder.join(format!("{n}.before-going-back-1.db")));
            assert_eq!(kept.each_ref().map(|k| at(k)), next);
            for (kept, before) in kept.iter().zip(&before.2) {
                assert_eq!(missing(before, &rows(kept)), NONE);
            }
            before.0
        } else {
            next
        };
        assert_eq!(versions(), now);
        assert_eq!(shown(), before.1, "what the tools show");
        let after = all();
        for ((name, _), (before, after)) in REAL.iter().zip(before.2.iter().zip(&after)) {
            assert_eq!(missing(before, after), NONE, "{name} lost this");
            // The rulebook writes two rows for each, and only one has the words.
            let (rules, new): (Vec<_>, Vec<_>) = missing(after, before)
                .into_iter()
                .partition(|r| r.starts_with("rules: "));
            let number = |row: &String| {
                let (_, rest) = row
                    .split_once("note ")
                    .unwrap_or_else(|| panic!("{name}: {row}"));
                let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap();
                rest[..end].parse::<usize>().unwrap()
            };
            let mut new: Vec<_> = new.iter().map(number).collect();
            new.sort();
            assert_eq!(new, Vec::from_iter(0..notes), "{name}: each note once");
            assert_eq!(rules.len(), if *name == "rulebook" { notes } else { 0 });
        }

        // The versions that are there now can also write.
        write("after");
        assert_eq!(versions(), now);
        for ((name, _), (after, last)) in REAL.iter().zip(after.iter().zip(&all())) {
            assert_eq!(missing(after, last), NONE, "{name} lost this");
            let new = missing(last, after);
            assert!(
                new.iter().any(|r| r.contains("note after")),
                "{name}: {new:?}"
            );
        }

        // It would have been seen if one thing that a person signed had changed.
        for (i, change) in [
            (1, "DROP TRIGGER events_no_update; UPDATE events SET sig = 'other' WHERE id = (SELECT min(id) FROM events WHERE kind = 'activated')"),
            (2, "DROP TRIGGER confirmations_no_update; UPDATE confirmations SET confirmed_by = 'Another' WHERE id = 1"),
            (2, "DROP TRIGGER confirmations_no_update; UPDATE confirmations SET confirmed_at = 'later' WHERE id = 1"),
            (3, "UPDATE briefs SET confirmed_at = confirmed_at + 1"),
            (3, "UPDATE drafts SET approved_at = approved_at + 1"),
            (3, "DELETE FROM review_messages WHERE review_id = 1"),
        ] {
            let copy = root.join("changed.db");
            let _ = std::fs::remove_file(&copy);
            let c = rusqlite::Connection::open(store(REAL[i].0)).unwrap();
            c.execute("VACUUM INTO ?1", [copy.to_str().unwrap()]).unwrap();
            let c = rusqlite::Connection::open(&copy).unwrap();
            c.execute_batch(change).unwrap();
            assert_eq!(missing(&before.2[i], &rows(&copy)).len(), 1, "{change}");
        }
        println!(
            "{version}: {notes} notes in each, stores {:?} to {now:?}",
            before.0
        );
    }
}

/// It can end with 0, after which macOS leaves it down, or stay without a word, as with a message on the screen.
#[test]
fn a_new_app_that_refuses_to_start_is_taken_back() {
    each(PLACES, &["0", "1", "stays"], |&how| {
        let w = World::new(GOOD, "");
        let app = begin::new_app(&w.home());
        std::fs::write(app.join("Contents/Resources/test-refuses"), how).unwrap();
        sign(&app);
        let written = w.while_an_agent_writes(|| {
            w.go();
            w.soon("a result", S(60), || w.report().is_some());
            w.soon("it is over", S(60), || over(&w));
        });
        assert_eq!(
            w.report().unwrap().outcome,
            Outcome::Bad,
            "{how}\n{}",
            w.log()
        );
        w.is_whole("1.2.0", 1, written, how);
    });
}

/// No tool runs there, so only the app itself can be bad. Whatever comes of it, no store is touched and none is made in the old place.
#[test]
fn an_update_of_a_mac_that_has_joined_leaves_its_own_records_alone() {
    each(PLACES, &[true, false], |&good| {
        let w = World::made(GOOD, "", 0, 0, Joined::Yes);
        if !good {
            let app = begin::new_app(&w.home());
            std::fs::write(app.join("Contents/Resources/test-refuses"), "1").unwrap();
            sign(&app);
        }
        let archive = || keep::away(&w.home()).unwrap().unwrap().archive;
        w.soon("a folder is named", S(30), || archive().is_some());
        let at = w.home().join("old-records").join(archive().unwrap());
        let about = || std::fs::read_to_string(at.join("about.json")).unwrap_or_default();
        w.soon("they are set aside", S(30), || {
            about().contains(r#""finished": true"#)
        });
        // It had joined before anything was set aside, and can have been updated since. So leaving makes a backup.
        assert!(about().contains(r#""millryte": null"#), "{}", about());
        let stores = || {
            ["floor", "rulebook"]
                .map(|t| std::fs::read(at.join(t).join(format!("{t}.db"))).unwrap())
        };
        let before = (stores(), about());
        w.go();
        w.soon("a result", S(60), || w.report().is_some());
        let version = if good { "1.3.0" } else { "1.2.0" };
        w.soon("it is over", S(60), || {
            let j = journal::read(&w.home());
            j.is_ok_and(|j| j.state == State::None && j.owner == Owner::App)
                && w.jobs.find(&helper_job(APP)) == Found::Gone
                && w.all_are(Tool::Elsewhere).as_deref() == Some(version)
        });
        let want = if good { Outcome::Worked } else { Outcome::Bad };
        assert_eq!(w.report().unwrap().outcome, want, "{}", w.log());
        assert_eq!((stores(), about()), before);
        for t in ["floor", "rulebook"] {
            assert!(!w.root().join(t).join(format!("{t}.db")).exists(), "{t}");
        }
        let backups = std::fs::read_dir(w.home().join("backups"));
        assert_eq!(backups.map_or(0, Iterator::count), 0, "a backup was made");
        // Or the folder of the test could not be deleted.
        for t in ["floor", "rulebook"] {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(w.root().join(t), PermissionsExt::from_mode(0o700)).unwrap();
        }
    });
}

/// DEV-2128. They are about to be set aside, so no copy of them may be tried, held or backed up: a backup would be put back into a place that
/// is no store's any more.
#[test]
fn an_update_of_a_mac_that_has_joined_looks_at_no_store_that_is_not_aside_yet() {
    let w = World::made(GOOD, "", 0, 0, Joined::NotAside);
    let files = || {
        ["floor", "rulebook"]
            .map(|t| std::fs::read(w.root().join(t).join(format!("{t}.db"))).unwrap())
    };
    let before = files();
    w.go();
    w.soon("a result", S(60), || w.report().is_some());
    w.soon("it is over", S(60), || {
        let j = journal::read(&w.home());
        j.is_ok_and(|j| j.state == State::None && j.owner == Owner::App)
            && w.jobs.find(&helper_job(APP)) == Found::Gone
            && w.all_are(Tool::Elsewhere).as_deref() == Some("1.3.0")
    });
    assert_eq!(w.report().unwrap().outcome, Outcome::Worked, "{}", w.log());
    assert!(files() == before, "a store in the old place has changed");
    assert!(!w.home().join("backups").exists(), "a backup was made");
}

/// DEV-2006. The way out can be in the new version, so the update is made. But the stores may be old ones by now: none is tried, backed up or
/// put back, also when the update fails.
#[test]
fn an_update_of_a_mac_that_cannot_tell_who_has_the_records_leaves_them_alone() {
    let cases = [(1, true), (1, false), (2, false), (3, false)];
    each(PLACES, &cases, |&(rule, good)| {
        let w = World::made(GOOD, "", 0, 0, Joined::Unclear(rule));
        if !good {
            let app = begin::new_app(&w.home());
            std::fs::write(app.join("Contents/Resources/test-refuses"), "1").unwrap();
            sign(&app);
        }
        // With everything that SQLite could put beside them.
        let all = || {
            let all = std::fs::read_dir(w.root()).unwrap().map(|e| e.unwrap());
            let all = all.filter(|e| e.file_name().to_string_lossy().contains(".db"));
            let all = all.map(|e| (e.file_name(), std::fs::read(e.path()).unwrap()));
            all.collect::<std::collections::BTreeMap<_, _>>()
        };
        let before = all();
        assert_eq!(before.len(), 2);
        w.go();
        w.soon("a result", S(60), || w.report().is_some());
        let version = if good { "1.3.0" } else { "1.2.0" };
        w.soon("it is over", S(60), || {
            let j = journal::read(&w.home());
            j.is_ok_and(|j| j.state == State::None && j.owner == Owner::App)
                && w.jobs.find(&helper_job(APP)) == Found::Gone
                && w.all_are(Tool::Refused).as_deref() == Some(version)
        });
        let want = if good { Outcome::Worked } else { Outcome::Bad };
        assert_eq!(w.report().unwrap().outcome, want, "{}", w.log());
        assert!(all() == before, "rule {rule}: a store has changed");
        assert!(!w.home().join("backups").exists(), "a backup was made");
    });
}

/// The table is part of each app: with the new version comes the new one, and with the old version the old one.
#[test]
fn a_new_table_comes_and_goes_with_its_app() {
    each(PLACES, &[true, false], |&good| {
        let w = World::new(if good { GOOD } else { BAD }, "");
        let app = begin::new_app(&w.home());
        let file = app.join("Contents/Resources/millryte.json");
        let mut table: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let was = table["tools"][1]["port"].as_u64().unwrap() as u16;
        let new = free();
        table["tools"][1]["port"] = new.into();
        std::fs::write(&file, table.to_string()).unwrap();
        sign(&app);
        let answers = |port: u16| {
            let host = format!("rulebook.localhost:{port}");
            millryte::http::get((Ipv4Addr::LOCALHOST, port).into(), &host, "/health", S(2)).is_ok()
        };
        assert!(answers(was) && !answers(new));
        let written = w.while_an_agent_writes(|| {
            w.go();
            w.soon("a result", S(60), || w.report().is_some());
            w.soon("it is over", S(60), || over(&w));
        });
        if good {
            w.is_whole("1.3.0", 2, written, "a new table");
            assert!(answers(new) && !answers(was));
        } else {
            w.is_whole("1.2.0", 1, written, "the old table");
            assert!(answers(was) && !answers(new));
        }
    });
}

/// Forward and back. A tool has its name from its first start on: one that started again for it, while its version is checked, would
/// count against that version.
#[test]
fn a_custom_host_stays_through_an_update_that_works_and_one_that_does_not() {
    each(
        PLACES,
        &[(GOOD, "1.3.0"), (BAD, "1.2.0")],
        |&(words, last)| {
            let w = World::new(words, "");
            let file = millryte::hosts::file(&w.home());
            let text = r#"{"hosts":{"floor":"my.test-copy.localhost"},"later":true}"#;
            std::fs::write(&file, text).unwrap();
            let answers = |host: &str| {
                let at = (Ipv4Addr::LOCALHOST, w.port).into();
                let m = millryte::http::get(at, host, "/health", S(2));
                m.ok().and_then(|m| m.code())
            };
            w.go();
            w.soon("a result", S(60), || w.report().is_some());
            w.soon("it is over", S(60), || over(&w));
            w.soon("the right version", S(30), || {
                w.runs().as_deref() == Some(last)
            });
            let own = format!("floor.localhost:{}", w.port);
            w.soon("both addresses", S(30), || {
                answers("my.test-copy.localhost") == Some(200) && answers(&own) == Some(200)
            });
            assert_eq!(answers("other.localhost"), Some(403));
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        },
    );
}

/// Whole, but signed by somebody else or as another program: it is never put in place.
#[test]
fn an_app_that_is_not_ours_is_not_installed() {
    let w = World::new(GOOD, "");
    sign_as(&begin::new_app(&w.home()), "test.millryte.other");
    // The file is there before its text is.
    let why = || std::fs::read_to_string(w.root().join("go.why")).unwrap_or_default();
    let written = w.while_an_agent_writes(|| {
        w.go();
        w.soon("why not", S(30), || !why().is_empty());
    });
    let why = why();
    assert!(why.contains("not as it was signed"), "{why}");
    w.is_whole("1.2.0", 1, written, "not ours");
}

/// In the middle of an update somebody puts an app in place that is whole but not ours. Its table names other data.
#[test]
fn an_app_that_is_not_ours_is_named_so_and_its_table_is_not_believed() {
    let w = World::new(BAD, "helper:going back");
    let (other, decoy) = (w.root().join("Other.app"), w.root().join("decoy.db"));
    let table =
        std::fs::read_to_string(begin::new_app(&w.home()).join("Contents/Resources/millryte.json"));
    let table = table
        .unwrap()
        .replace("~/floor.db", decoy.to_str().unwrap());
    assert!(table.contains(decoy.to_str().unwrap()));
    bundle(&other, "1.2.0", &table);
    sign_as(&other, "test.millryte.other");
    std::fs::write(&decoy, "somebody else's").unwrap();
    let written = w.while_an_agent_writes(|| {
        w.go();
        w.soon("the helper is killed", S(60), || {
            w.root().join("killed").exists()
        });
        std::fs::rename(w.place(), w.root().join("Aside.app")).unwrap();
        std::fs::rename(&other, w.place()).unwrap();
        std::fs::remove_file(helper::folder(&w.home()).join("plan.json")).unwrap();
        w.soon("it says so", S(30), || {
            w.log()
                .contains("This copy of Millryte is not from Deverge.")
        });
        w.soon("it is over", S(60), || over(&w));
    });
    assert!(!w.log().contains("not whole"), "{}", w.log());
    assert_eq!(std::fs::read_to_string(&decoy).unwrap(), "somebody else's");
    w.is_whole("1.2.0", 1, written, "not ours");
}

/// What the menu says about an update that is over or was not begun, and whether it leads to Login Items.
fn said(w: &World) -> Option<millryte::update::words::Said> {
    ask(&w.home(), &Ask::Status).ok()?.update
}

/// The app again, with `floor` broken in the version that is in place.
fn floor_is_broken(w: &World) {
    let file = w.place().join("Contents/Resources/millryte.json");
    let mut table: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    table["tools"][0]["env"]["STAND_IN"] = "store=1,exit=78".into();
    std::fs::write(&file, table.to_string()).unwrap();
    sign(&w.place());
    w.jobs.restart(APP).unwrap();
    w.soon("only floor is broken", S(30), || {
        ask(&w.home(), &Ask::Status).is_ok_and(|s| {
            s.tools[0].state != Tool::Running
                && s.tools[0].state != Tool::Starting
                && s.tools[1].state == Tool::Running
        })
    });
}

#[test]
fn a_tool_that_was_broken_before_is_repaired_or_named_after_the_update() {
    std::thread::scope(|s| {
        for (words, works) in [
            (GOOD, true),
            ("store=2,exit=78", false),
            // Nobody knows whether this one would change its data.
            ("store=1,exit=78", false),
        ] {
            s.spawn(move || {
                let w = World::new(words, "");
                floor_is_broken(&w);
                // The user has agreed to it.
                std::fs::write(w.root().join("go.part"), "floor\n").unwrap();
                std::fs::rename(w.root().join("go.part"), w.root().join("go")).unwrap();
                w.soon("a result", S(180), || w.report().is_some());
                w.soon("it is over", S(60), || {
                    journal::read(&w.home()).is_ok_and(|j| j.state == State::None)
                        && w.jobs.find(&helper_job(APP)) == Found::Gone
                });
                let r = w.report().unwrap();
                assert_eq!(r.outcome, Outcome::Worked, "{words}\n{}", w.log());
                let backup =
                    millryte::update::store::backup_of(&w.home(), r.update.as_ref().unwrap());
                assert!(backup.unwrap().join("floor.db").exists(), "{words}");
                let status = ask(&w.home(), &Ask::Status).unwrap();
                assert_eq!(status.version, "1.3.0");
                assert_eq!(status.tools[1].state, Tool::Running);
                // Also of one that works now: the update has not waited for it. But then the menu need not say so.
                assert_eq!(r.unchecked, ["floor"]);
                if works {
                    w.is_whole("1.3.0", 2, 0, words);
                    assert_eq!(said(&w), None, "it is repaired");
                } else {
                    let text = "Millryte 1.3.0 is installed. Not checked: floor.";
                    w.soon("the menu says it", S(10), || {
                        said(&w).is_some_and(|s| s.text == text)
                    });
                }
            });
        }
    });
}

#[test]
fn after_a_bad_version_the_menu_says_so_and_where_the_newer_data_is() {
    let w = World::new(BAD, "");
    let written = w.while_an_agent_writes(|| {
        w.go();
        w.soon("a result", S(60), || w.report().is_some());
        w.soon("it is over", S(60), || over(&w));
    });
    w.is_whole("1.2.0", 1, written, BAD);
    w.told("Millryte 1.3.0 did not work\n1.2.0 is running again. No data was lost.\n");
    let s = said(&w).expect("the menu says how it ended");
    let start = "Millryte 1.3.0 did not work, so you have the version from before.";
    assert!(s.text.starts_with(start), "{}", s.text);
    assert!(s
        .text
        .contains("It is not offered again. floor has its data from before the update again."));
    let [at] = &s.kept[..] else {
        panic!("{:?}", s.kept)
    };
    let c = rusqlite::Connection::open(at).unwrap();
    let v: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 2, "what the new version left");
    let place = at.display().to_string();
    assert!(w.log().contains(&place), "the log names it\n{}", w.log());
    let status = ask(&w.home(), &Ask::Status).unwrap();
    assert!(status.text().contains(&place), "{}", status.text());
    assert!(millryte::update::is_bad(&w.home(), "1.3.0"));
    assert!(!millryte::update::is_bad(&w.home(), "1.3.1"));
}

/// A line of a script that sees each call of `launchctl` first.
fn in_front_of_launchctl(w: &World, line: &str) {
    use std::os::unix::fs::PermissionsExt;
    let file = |name: &str| w.root().join(name);
    std::fs::rename(file("launchctl"), file("launchctl.real")).unwrap();
    let real = file("launchctl.real");
    let script = format!("#!/bin/sh\n{line}\nexec {} \"$@\"\n", real.display());
    std::fs::write(file("launchctl.new"), script).unwrap();
    std::fs::set_permissions(file("launchctl.new"), PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::rename(file("launchctl.new"), file("launchctl")).unwrap();
}

/// macOS may not list everything that is switched off. Then nobody claims that it is.
#[test]
fn with_the_helper_switched_off_no_update_begins_and_the_menu_says_why() {
    for listed in [true, false] {
        let w = World::new(GOOD, "");
        if !listed {
            in_front_of_launchctl(&w, "[ \"$1\" = print-disabled ] && exit 0");
        }
        w.jobs.switch(&helper_job(APP), false);
        w.go();
        w.soon("it was called off", S(60), || {
            w.root().join("go.why").exists() && said(&w).is_some()
        });
        let s = said(&w).unwrap();
        let start = if listed {
            "Millryte the new version was not installed. Millryte is switched off under Login Items"
        } else {
            "Millryte the new version was not installed. macOS did not take Millryte's helper: "
        };
        assert!(s.text.starts_with(start), "{}", s.text);
        assert!(s.login_items && s.text.contains("Login Items"));
        assert!(w.report().is_none(), "no update was begun");
        w.is_whole("1.2.0", 1, 0, "switched off");
        // On again, it goes.
        w.jobs.switch(&helper_job(APP), true);
        w.go();
        w.soon("a result", S(60), || w.report().is_some());
        w.is_whole("1.3.0", 2, 0, "switched on again");
    }
}

/// The look before the trial went well.
#[test]
fn a_helper_that_is_switched_off_during_the_trial_is_said_the_same_way() {
    for listed in [true, false] {
        let w = World::new(GOOD, "");
        let off = w.root().join("off");
        let line = format!(
            "cd {0}\nif [ \"$1\" = bootstrap ]; then echo >> boots; [ $(wc -l < boots) -ge 2 ] && touch off && exit 5; fi\n\
             [ \"$1\" = print-disabled ] && {listed} && [ -e off ] && printf '\\t\"%s\" => disabled\\n' {1} && exit 0",
            w.root().display(),
            helper_job(APP)
        );
        in_front_of_launchctl(&w, &line);
        let written = w.while_an_agent_writes(|| {
            w.go();
            w.soon("it was called off", S(60), || {
                w.root().join("go.why").exists() && said(&w).is_some()
            });
        });
        assert!(off.exists(), "it was the second one that macOS refused");
        let s = said(&w).unwrap();
        let start = if listed {
            "Millryte the new version was not installed. Millryte is switched off under Login Items"
        } else {
            "Millryte the new version was not installed. macOS did not take Millryte's helper: "
        };
        assert!(s.text.starts_with(start), "{}", s.text);
        assert!(s.login_items && s.text.contains("Login Items"));
        assert!(w.report().is_none(), "no update was begun");
        w.is_whole("1.2.0", 1, written, "switched off during the trial");
    }
}

/// macOS keeps a job whose program is gone, and never gets it to run.
#[test]
fn a_helper_that_macos_takes_and_never_runs_stops_the_update_before_it_begins() {
    let w = World::new(GOOD, "");
    let program = begin::helper_copy(&w.home());
    let away = format!(
        "[ \"$1\" = bootstrap ] && mv {0} {0}.away",
        program.display()
    );
    in_front_of_launchctl(&w, &away);
    let written = w.while_an_agent_writes(|| {
        w.go();
        w.soon("it was called off", S(60), || {
            w.root().join("go.why").exists() && said(&w).is_some()
        });
    });
    let s = said(&w).unwrap();
    assert_eq!(
        s.text,
        "Millryte the new version was not installed. macOS did not start Millryte's helper within two minutes. Check that \
         Millryte is switched on under Login Items, then install again. Nothing was changed."
    );
    assert!(s.login_items && w.report().is_none());
    w.is_whole("1.2.0", 1, written, "never run");
}

/// The app again, which now looks for new versions at a server on this Mac. The new app is there as a release, and not in the
/// update's folder.
fn from_a_release(w: &World) -> github::Server {
    let s = github::server();
    let d = tempfile::tempdir().unwrap();
    std::fs::rename(begin::new_app(&w.home()), d.path().join("Millryte.app")).unwrap();
    s.release("1.3.0", &github::zip(d.path(), "1.3.0"));
    let file = w.place().join("Contents/Resources/test-github");
    std::fs::write(file, &s.at).unwrap();
    sign(&w.place());
    w.jobs.restart(APP).unwrap();
    s
}

fn waits(w: &World) -> Option<String> {
    let offer = ask(&w.home(), &Ask::Status).ok()?.offer;
    offer.filter(|o| !o.trying).map(|o| o.version)
}

#[test]
fn a_release_is_found_downloaded_offered_and_installed_on_a_click() {
    std::thread::scope(|s| {
        for (words, version, store) in [(GOOD, "1.3.0", 2), (BAD, "1.2.0", 1)] {
            s.spawn(move || {
                let w = World::new(words, "");
                let github = from_a_release(&w);
                w.soon("it is offered", S(30), || {
                    waits(&w).as_deref() == Some("1.3.0")
                });
                w.soon("all tools run", S(30), || w.runs().is_some());
                assert_eq!(w.runs().as_deref(), Some("1.2.0"), "not without a click");
                let written = w.while_an_agent_writes(|| {
                    w.go();
                    w.soon("a result", S(60), || w.report().is_some());
                    w.soon("it is over", S(60), || over(&w));
                });
                w.is_whole(version, store, written, words);
                assert_eq!(github.times(".zip"), 1);
                if words == BAD {
                    // It looks each second.
                    let n = github.times("/latest");
                    w.soon("it has looked again", S(30), || {
                        github.times("/latest") > n + 1
                    });
                    assert_eq!(waits(&w), None, "not offered again");
                    assert_eq!(github.times(".zip"), 1, "nor downloaded");
                }
            });
        }
    });
}

#[test]
fn the_command_hands_over_a_file_and_says_what_came_of_it() {
    let w = World::new(GOOD, "");
    let update = |file: &Path| {
        let out = Command::new(env!("CARGO_BIN_EXE_millryte"))
            .args(["update", file.to_str().unwrap()])
            .env("MILLRYTE_SAFE_MODE", "1")
            .env("MILLRYTE_HOME", w.home())
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        (out.status.code().unwrap(), text.trim().to_owned())
    };
    let d = tempfile::tempdir().unwrap();
    std::fs::rename(begin::new_app(&w.home()), d.path().join("Millryte.app")).unwrap();
    let files = github::zip(d.path(), "1.3.0");
    let own = "This build of Millryte does not update itself.";
    assert_eq!(update(&files.zip), (1, own.into()));

    let s = github::server();
    let page = format!("{}/o/r/releases", s.at);
    s.put("/o/r/releases/latest", 302, &page, b"");
    std::fs::write(w.place().join("Contents/Resources/test-github"), &s.at).unwrap();
    sign(&w.place());
    w.jobs.restart(APP).unwrap();
    w.soon("it looks for releases", S(30), || s.times("/latest") > 0);
    let no = |why: &str| {
        (
            1,
            format!("This file was not accepted: {why}. Nothing was changed."),
        )
    };
    let sum = std::fs::read(&files.sum).unwrap();
    std::fs::write(&files.sum, "0".repeat(64)).unwrap();
    assert_eq!(update(&files.zip), no("its sum is wrong"));
    std::fs::remove_file(&files.sum).unwrap();
    assert_eq!(update(&files.zip), no("there is no .sha256 file beside it"));
    std::fs::write(&files.sum, sum).unwrap();
    github::mark(&files.zip);
    let missing = update(&d.path().join("none.zip"));
    assert!(
        missing.1.contains("it could not be read: "),
        "{}",
        missing.1
    );
    assert_eq!(waits(&w), None);
    let good = "Millryte 1.3.0 passed the checks and waits in the menu.";
    assert_eq!(update(&files.zip), (0, good.into()));
    w.soon("it waits", S(5), || waits(&w).as_deref() == Some("1.3.0"));
    w.soon("all tools run", S(30), || w.runs().is_some());
    // macOS refuses the exchange. The file is not needed a second time.
    let folder = w.root().join("Applications");
    let may_write = |yes: bool| {
        let mode = std::os::unix::fs::PermissionsExt::from_mode(if yes { 0o755 } else { 0o555 });
        std::fs::set_permissions(&folder, mode).unwrap();
    };
    w.go();
    // Not before: an update does not even begin in a folder that cannot be changed.
    w.soon("the trial runs", S(30), || {
        journal::read(&w.home()).is_ok_and(|j| j.state == State::Trying)
    });
    may_write(false);
    w.soon("a result", S(60), || w.report().is_some());
    w.soon("it is over", S(60), || over(&w));
    assert_eq!(w.report().unwrap().outcome, Outcome::Refused);
    w.is_whole("1.2.0", 1, 0, "refused");
    w.soon("it is offered again", S(10), || {
        waits(&w).as_deref() == Some("1.3.0")
    });
    assert!(said(&w).unwrap().refused);
    may_write(true);
    w.go();
    w.soon("another result", S(60), || {
        w.report().is_some_and(|r| r.outcome != Outcome::Refused)
    });
    w.is_whole("1.3.0", 2, 0, "from a file");
    assert_eq!(github::marked(&w.place()), 0);
}
