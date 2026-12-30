//! The records move from one Mac to another: two apps as two processes, over the real link on this Mac, with made-up stores. They are killed
//! at each step and started again, and the files are looked at from outside all the time.

mod budget;

use millryte::across::link::{Answers, Calls};
use millryte::config::Config;
use millryte::link::carry::Moving;
use millryte::link::keep::{self, Book, Role};
use millryte::link::steps::{Hands, Mover, MoverRef};
use millryte::link::{find, Handle, Link, Pace, With};
use millryte::move_lines::{Steps, Tried};
use millryte::moving::{self, Sent};
use millryte::old_records::{self as old, Old, Place};
use millryte::own::Own;
use millryte::update::lock::{Alone, Lock};
use millryte::update::look::{Looker, Quiet, LIMIT};
use millryte::update::trial::{on_copies, Says};
use millryte::update::Patience;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TOOLS: [&str; 4] = ["drafting-desk", "review-desk", "floor", "rulebook"];
/// Old has never used this one.
const UNUSED: &str = "rulebook";
/// What a call has said on Old.
const SAID: &str = "said-only-to-the-one-who-asked";

/// Why the records stay if somebody has written to them.
const CHANGED: &str = "written to the records";

// ---------------------------------------------------------------- one Mac, in a process of its own

struct Tools {
    config: Config,
    me: (String, String),
}

impl Tools {
    fn all(&self) -> Vec<Place> {
        old::places(&self.config, |_| None).unwrap()
    }
}

impl Hands for Tools {
    fn places(&self) -> Result<Vec<Place>, String> {
        Ok(self.all())
    }
    fn says(&self) -> Result<Vec<(String, Says)>, String> {
        let there = self.config.tools.iter().zip(self.all());
        let there = there.map(|(t, p)| (t.clone(), p.store()));
        let there: Vec<_> = there.filter(|(_, s)| s.exists()).collect();
        let me = (self.me.0.as_str(), self.me.1.as_str());
        let mut says = on_copies(&self.config.home, &there, me, &patience())?;
        // One without a store runs as well, and says that it has nothing.
        for t in &self.config.tools {
            if says.iter().all(|(n, _)| *n != t.name) {
                says.push((t.name.clone(), Says::default()));
            }
        }
        Ok(says)
    }
    fn held(&self, f: &mut dyn FnMut(&Alone) -> Result<(), String>) -> Result<(), String> {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let lock = Lock::open(&self.config.home).map_err(|e| e.to_string())?;
            if let Ok(lock) = lock.try_alone() {
                return f(&lock);
            }
            if Instant::now() > end {
                return Err("somebody has the lock".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn quiet<'a>(&self, lock: &'a Alone, stores: &[PathBuf]) -> Result<Quiet<'a>, String> {
        let l = Looker::new(Path::new(env!("CARGO_BIN_EXE_millryte")));
        for _ in 0..50 {
            if let Ok(q) = l.look(lock, stores, LIMIT) {
                return Ok(q);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("somebody has a store open".into())
    }
    fn tried(&self, _: Option<&Sent>) -> Option<Vec<Tried>> {
        let one = |t: &str| Tried {
            tool: t.into(),
            wrong: None,
        };
        Some(TOOLS.map(one).into())
    }
}

/// Its own records are in the archive already.
struct Aside;

impl Own for Aside {
    fn check(&self) -> Result<(), String> {
        Ok(())
    }
    fn set_aside(
        &self,
        _: Instant,
        _: &dyn Fn() -> bool,
        _: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Option<Old>, String> {
        Ok(None)
    }
    fn put_back(&self, _: &mut dyn FnMut() -> bool) -> Result<(), String> {
        Err("not in this test".into())
    }
    fn now(&self) -> Option<(Old, bool)> {
        Some((Old::default(), true))
    }
    fn tidy(&self) {}
}

fn last_kind(home: &Path) -> Option<String> {
    let v: Value = serde_json::from_slice(&std::fs::read(home.join("moves.json")).ok()?).ok()?;
    Some(v["lines"].as_array()?.last()?["kind"].as_str()?.to_owned())
}

/// Takes the rows in, in one transaction. The real one is tested where it is.
struct Answered(PathBuf);

impl Calls for Answered {
    fn answers(&self, _: &Handle) -> Result<Arc<dyn Answers>, String> {
        Err("not in this test".into())
    }
    /// As the real one: on a Mac that has given its records away, nothing that a call has said stays.
    fn role_changed(&self, _: &Handle) {
        if last_kind(&self.0).as_deref() == Some("done") {
            for f in ["calls.db", "calls.db-wal", "calls.db-shm"] {
                let _ = std::fs::remove_file(self.0.join(f));
            }
        }
    }
    fn before_joining(&self) -> Result<(), String> {
        Ok(())
    }
    fn take_in(&self, from: &Path) -> Result<(), String> {
        let all = || -> rusqlite::Result<()> {
            let c = Connection::open(self.0.join("calls.db"))?;
            let from = format!("file:{}?immutable=1", from.display());
            c.execute("ATTACH ?1 AS theirs", [from])?;
            c.execute_batch("INSERT OR IGNORE INTO main.notes SELECT text FROM theirs.notes")
        };
        all().map_err(|e| e.to_string())
    }
    fn ending(&self) {}
}

fn patience() -> Patience {
    Patience {
        health_wait: Duration::from_secs(10),
        wrong: Duration::from_secs(1),
        ..Patience::default()
    }
}

/// Runs until it is killed. `MOVES_AT` is its folder, and with `MOVES_GIVES` it begins to give its records away.
#[test]
#[ignore = "a program for other tests"]
fn a_mac() {
    let Some(at) = std::env::var_os("MOVES_AT").map(PathBuf::from) else {
        return;
    };
    let config = Config::load(&at.join("table.json")).unwrap();
    let about: Value = serde_json::from_slice(&std::fs::read(at.join("about")).unwrap()).unwrap();
    let text = |k: &str| about[k].as_str().unwrap().to_owned();
    let (id, name, other) = (text("id"), text("name"), text("other"));
    let home = config.home.clone();
    let mover: Arc<Mutex<Option<Arc<Mover>>>> = Arc::default();
    let (keeps, c, me) = (mover.clone(), config.clone(), (id.clone(), name.clone()));
    let (check, mine) = (config.clone(), me.clone());
    let called = name.clone();
    let link = Link::start(With {
        own: Some(Box::new(Aside)),
        home: home.clone(),
        real: false,
        port: about["port"].as_u64().unwrap() as u16,
        pace: Pace {
            again: Duration::from_millis(50),
            again_at_most: Duration::from_millis(200),
            // Whoever is killed does not say so.
            silence: Duration::from_secs(3),
            ..Pace::default()
        },
        near: find::at_home,
        name: Box::new(move || called.clone()),
        tools: Box::new(Default::default),
        calls: Some(Box::new(Answered(home))),
        still: Box::new(|write| {
            write();
            Ok(())
        }),
        moving: Some(Moving {
            steps: Box::new(move |link| {
                let (config, me) = (c.clone(), me.clone());
                let m = Mover::new(link, Box::new(Tools { config, me }));
                *keeps.lock().unwrap() = Some(m.clone());
                Arc::new(MoverRef(m))
            }),
            tools: TOOLS.map(str::to_owned).into(),
            check: Box::new(move |at, sent| {
                let places = old::places(&check, |_| None).unwrap();
                let (home, me) = (&check.home, (mine.0.as_str(), mine.1.as_str()));
                moving::check_arrived(home, &check.tools, &places, at, sent, me, &patience())
            }),
        }),
    });
    let mover = mover.lock().unwrap().clone().unwrap();
    // What the link does: it begins them, and asks them once a Mac is connected.
    let steps = MoverRef(mover.clone());
    steps.begin(Arc::new(|_| {}));
    if std::env::var_os("MOVES_GIVES").is_some() {
        mover.give_to(&other).unwrap();
    }
    // A test that has failed leaves nothing behind.
    let end = Instant::now() + LONG * 2;
    let mut wait = SHORT;
    while Instant::now() < end {
        // Never two at once. What came of it is said before the next one, which waits longer after each failure.
        let next = steps.connected(&other, &*link.other(&other));
        match link.carry_out(&other, &next) {
            Ok(()) => wait = SHORT,
            Err(e) => {
                eprintln!("{name}: {e:?}");
                wait = (wait * 2).min(SHORT * 16);
            }
        }
        std::thread::sleep(wait);
    }
}

const SHORT: Duration = Duration::from_millis(30);

// ---------------------------------------------------------------- both of them, from outside

const LONG: Duration = Duration::from_secs(45);

struct Mac {
    at: PathBuf,
    config: Config,
    id: String,
    runs: Option<Child>,
    /// The next stops, one for each start.
    kills: Vec<&'static str>,
    /// How many of them have come.
    killed: usize,
}

impl Mac {
    fn home(&self) -> &Path {
        &self.config.home
    }

    fn places(&self) -> Vec<Place> {
        old::places(&self.config, |_| None).unwrap()
    }

    fn starts(&mut self, gives: bool) {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "a_mac", "--ignored", "--nocapture"]);
        c.env("MOVES_AT", &self.at).env_remove("MOVES_GIVES");
        if gives {
            c.env("MOVES_GIVES", "1");
        }
        c.env_remove("MILLRYTE_TEST_KILL");
        if let Some(kill) = self.kills.get(self.killed) {
            c.env("MILLRYTE_TEST_KILL", format!("move:{kill}"));
            let done = self.at.join(format!("killed-{}", self.killed));
            c.env("MILLRYTE_TEST_KILLED", done);
        }
        let log = std::fs::File::options()
            .create(true)
            .append(true)
            .open(self.at.join("log"))
            .unwrap();
        c.stdout(Stdio::null()).stderr(log);
        self.runs = Some(c.spawn().unwrap());
    }

    /// Starts it again once it was killed. `first` comes before the first of these starts.
    fn goes_on(&mut self, first: impl FnOnce(&Mac)) {
        let ended = self.runs.as_mut().unwrap().try_wait().unwrap();
        if ended.is_some() {
            let by_us = self.at.join(format!("killed-{}", self.killed)).exists();
            assert!(by_us, "it ended by itself: {ended:?}\n{}", self.log());
            if self.killed == 0 {
                first(self);
            }
            self.killed += 1;
            self.starts(false);
        }
    }

    fn stops(&mut self) {
        if let Some(mut c) = self.runs.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn log(&self) -> String {
        let all = std::fs::read_to_string(self.at.join("log")).unwrap_or_default();
        // What it tries again and again only once.
        let mut lines: Vec<_> = all.lines().collect();
        lines.dedup();
        lines.join("\n")
    }

    /// Whether its programs may use the records here, as they find it out themselves.
    fn gives_out(&self) -> bool {
        matches!(keep::role(self.home()), Ok(Some((Role::Records, _))))
    }

    fn kinds(&self) -> Vec<String> {
        let text = std::fs::read(self.home().join("moves.json")).unwrap_or_default();
        let v: Value = serde_json::from_slice(&text).unwrap_or_default();
        let all = v["lines"].as_array().cloned().unwrap_or_default();
        all.iter()
            .map(|l| l["kind"].as_str().unwrap().to_owned())
            .collect()
    }

    /// Whether its last line says that the records which came back are those of the copy.
    fn last_fits(&self) -> bool {
        let text = std::fs::read(self.home().join("moves.json")).unwrap_or_default();
        let v: Value = serde_json::from_slice(&text).unwrap_or_default();
        let all = v["lines"].as_array().cloned().unwrap_or_default();
        all.last().is_some_and(|l| l["fits"] == true)
    }

    fn rows(&self, tool: &str) -> Option<Vec<String>> {
        let p = self.places().into_iter().find(|p| p.tool == tool).unwrap();
        p.store().exists().then(|| rows(&p.store()))
    }
}

impl Drop for Mac {
    fn drop(&mut self) {
        self.stops();
    }
}

fn rows(store: &Path) -> Vec<String> {
    let c = Connection::open(store).unwrap();
    let mut q = c.prepare("SELECT text FROM notes ORDER BY text").unwrap();
    let all = q.query_map([], |r| r.get(0)).unwrap();
    all.map(Result::unwrap).collect()
}

fn fill(at: &Path, texts: &[String]) {
    let c = Connection::open(at).unwrap();
    c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE notes(text TEXT PRIMARY KEY); PRAGMA user_version=1;").unwrap();
    for t in texts {
        c.execute("INSERT INTO notes VALUES (?1)", [t]).unwrap();
    }
}

fn of(name: &str, tool: &str) -> Vec<String> {
    (0..5).map(|n| format!("{name} {tool} {n}")).collect()
}

fn new_mac(dir: &Path, name: &str, old_id: Option<&str>) -> (Mac, Book) {
    let at = dir.join(name);
    let home = at.join("millryte");
    std::fs::create_dir_all(&home).unwrap();
    let (book, _) = keep::begin(&home, name).unwrap();
    let rows_of = old_id.unwrap_or(&book.id).to_owned();
    let tools: Vec<_> = TOOLS
        .iter()
        .zip(1..)
        .map(|(t, port)| {
            let folder = at.join(t);
            std::fs::create_dir(&folder).unwrap();
            let path = folder.join("store.db");
            if *t != UNUSED || name == "New" {
                fill(&path, &of(name, t));
            }
            json!({ "name": t, "title": t, "port": port, "program": env!("CARGO_BIN_EXE_stand-in"),
                "env": { "STAND_IN": format!("rows-of={rows_of}") },
                "store": { "variable": "STAND_IN_DB", "path": path } })
        })
        .collect();
    let table = json!({ "identifier": "test", "home": home, "tools": tools });
    std::fs::write(at.join("table.json"), table.to_string()).unwrap();
    let config = Config::load(&at.join("table.json")).unwrap();
    let said = match name {
        "Old" => SAID,
        _ => "own",
    };
    fill(&home.join("calls.db"), &[said.to_owned()]);
    let mac = Mac {
        at,
        config,
        id: book.id.clone(),
        runs: None,
        kills: vec![],
        killed: 0,
    };
    (mac, book)
}

struct Two {
    old: Mac,
    new: Mac,
    /// What happens to both between the first stop and the start after it.
    between: fn(&Mac, &Mac),
    /// Somebody writes a row on Old once the copy is made, so the records do not move.
    wrong: bool,
    _dir: tempfile::TempDir,
    _budget: budget::Budget,
}

/// Not one that macOS picks: it gives those out again at once, also to the connections of these Macs. They begin at 49152.
fn free() -> u16 {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let is_free = |p: &u16| UdpSocket::bind(("0.0.0.0", *p)).is_ok();
    let mut all = (0..1000).map(|_| {
        let n = std::process::id()
            .wrapping_mul(64)
            .wrapping_add(NEXT.fetch_add(1, SeqCst));
        20_000 + (n % 28_000) as u16
    });
    all.find(is_free).expect("no port is free")
}

impl Two {
    /// New has joined Old, and its own records are set aside.
    fn new() -> Two {
        let budget = budget::Budget::take(4);
        let dir = tempfile::tempdir_in(budget::short()).unwrap();
        let (old_mac, mut a) = new_mac(dir.path(), "Old", None);
        std::fs::write(old_mac.at.join("floor/lessons.json"), "[1]").unwrap();
        let (new_mac, mut b) = new_mac(dir.path(), "New", Some(&old_mac.id));
        let ports = [free(), free()];
        a.macs.push(
            serde_json::from_value(json!({ "id": b.id, "name": "New", "sign_off": true })).unwrap(),
        );
        b.role = Role::Joined;
        let to = json!({ "id": a.id, "name": "Old", "host": format!("localhost:{}", ports[0]) });
        b.records = Some(serde_json::from_value(to).unwrap());
        let hands = Tools {
            config: new_mac.config.clone(),
            me: (b.id.clone(), "New".into()),
        };
        hands
            .held(&mut |lock| {
                let (home, places) = (new_mac.home(), new_mac.places());
                let stores: Vec<_> = places.iter().map(Place::store).collect();
                let name = old::prepare(home, &places, None, &hands.quiet(lock, &stores)?)?;
                let archive = old::folder(home, &name)?;
                let quiet = hands.quiet(lock, &old::stores(&places, &archive))?;
                old::put_aside(home, &places, &archive, &quiet)?;
                b.more.insert("old_records".into(), json!(name));
                Ok(())
            })
            .unwrap();
        for (mac, book, other, port) in [
            (&old_mac, &a, &new_mac, ports[0]),
            (&new_mac, &b, &old_mac, ports[1]),
        ] {
            keep::save(mac.home(), book).unwrap();
            let about = json!({ "id": mac.id, "name": book.name, "other": other.id, "port": port });
            std::fs::write(mac.at.join("about"), about.to_string()).unwrap();
        }
        Two {
            old: old_mac,
            new: new_mac,
            between: |_, _| {},
            wrong: false,
            _dir: dir,
            _budget: budget,
        }
    }

    fn log(&self) -> String {
        let of = |m: &Mac| format!("{:?}\n{}", m.kinds(), m.log());
        format!("Old: {}\nNew: {}", of(&self.old), of(&self.new))
    }

    /// Whether New has written down that Old does not have this move any more.
    fn new_has_heard(&self) -> bool {
        let text = std::fs::read_to_string(keep::file(self.new.home())).unwrap();
        text.contains("\"over\"")
    }

    /// What New has written down that Old said with `over`. **It writes that before it deletes a copy**, so the copy alone does not show it.
    fn new_was_told(&self) -> Option<bool> {
        let text = std::fs::read_to_string(keep::file(self.new.home())).unwrap();
        let all: Value = serde_json::from_str(&text).unwrap();
        let told = all["told"].as_array().unwrap();
        let over = told.iter().find(|t| t["said"] == "over").unwrap();
        over.get("undone").map(|is| is.as_bool().unwrap())
    }

    /// Until it is over on both. Then neither runs any more. True if New has the records.
    fn move_them(&mut self) -> bool {
        self.new.starts(false);
        self.old.starts(true);
        let end = Instant::now() + LONG;
        let mut writes = self.wrong;
        let moved = loop {
            // Twice, because nobody can look at both at once. Old gives them out no more once New does.
            let looks = [&self.old, &self.new, &self.old].map(Mac::gives_out);
            assert_ne!(looks, [true; 3], "both\n{}", self.log());
            let copied = || {
                let all = std::fs::read_dir(self.old.home().join("outgoing"));
                all.into_iter()
                    .flatten()
                    .flatten()
                    .any(|e| e.path().join("list.json").exists())
            };
            if writes && copied() {
                writes = false;
                let floor = self.old.places().into_iter().find(|p| p.tool == "floor");
                let c = Connection::open(floor.unwrap().store()).unwrap();
                c.execute("INSERT INTO notes VALUES ('written meanwhile')", [])
                    .unwrap();
            }
            let between = self.between;
            self.old.goes_on(|old| between(old, &self.new));
            self.new.goes_on(|new| between(&self.old, new));
            let last = |m: &Mac| m.kinds().last().cloned().unwrap_or_default();
            let gone = |m: &Mac, what: &str| {
                let all = std::fs::read_dir(m.home().join(what));
                all.map_or(true, |mut a| a.next().is_none())
            };
            // One that the records which came back are not known to be like stays, without what calls have said.
            let unlike = last(&self.old) == "undone" && !self.old.last_fits();
            let one_without_calls = || {
                let all = std::fs::read_dir(self.old.home().join("kept-copies"));
                let all: Vec<_> = all.into_iter().flatten().flatten().collect();
                all.len() == 1 && !all[0].path().join("calls").exists()
            };
            let clean = gone(&self.old, "outgoing") && (!unlike || one_without_calls());
            let said = self.old.home().join("calls.db").exists();
            let over = last(&self.old) == "done" && self.new.gives_out() && clean && !said;
            if over && gone(&self.new, "incoming") {
                break true;
            }
            let begun = self.old.killed > 0 && !self.wrong || last(&self.old) == "undone";
            let promised = std::fs::read_to_string(keep::file(self.new.home()));
            let promised = promised.unwrap().contains("promised");
            let back = last(&self.old) != "given" && self.old.gives_out() && clean;
            // An Old that knows of no move, or cannot say that its records are those of the copy, does not let New delete it.
            let knows = self.old.last_fits();
            let copy = gone(&self.new, "incoming") || !knows && self.new_has_heard();
            // It says why only after it has gone back.
            let said = !self.wrong || self.old.killed > 0 || self.old.log().contains(CHANGED);
            if begun && back && !promised && copy && said {
                break false;
            }
            assert!(Instant::now() < end, "it does not end\n{}", self.log());
            std::thread::sleep(Duration::from_millis(10));
        };
        self.old.stops();
        self.new.stops();
        for m in [&self.old, &self.new] {
            assert_eq!(
                m.killed,
                m.kills.len(),
                "not every stop came\n{}",
                self.log()
            );
        }
        moved
    }

    /// Exactly one Mac has the records, with every row, and nothing is left where it does not belong.
    fn all_is_there(&self, moved: bool) {
        let log = || self.log();
        let (has, has_not) = match moved {
            true => (&self.new, &self.old),
            false => (&self.old, &self.new),
        };
        assert!(has.gives_out(), "{}", log());
        assert!(!has_not.gives_out(), "{}", log());
        // The one that joins cannot sign off until the user allows it, also if the other one could. Without a move New keeps its right.
        let text = std::fs::read(has.home().join("mac.json")).unwrap();
        let book: Value = serde_json::from_slice(&text).unwrap();
        let mut macs = book["macs"].as_array().unwrap().iter();
        let other = macs.find(|m| m["id"] == *has_not.id);
        let signs_off = other.map(|m| m["sign_off"] == true);
        assert_eq!(signs_off, Some(!moved), "{}", log());
        for t in TOOLS {
            let want = (t != UNUSED).then(|| of("Old", t));
            assert_eq!(has.rows(t), want, "{t}\n{}", log());
            assert_eq!(has_not.rows(t), None, "{t}\n{}", log());
        }
        assert_eq!(
            std::fs::read_to_string(has.at.join("floor/lessons.json")).unwrap(),
            "[1]"
        );
        let calls = rows(&has.home().join("calls.db"));
        assert!(calls.contains(&SAID.to_owned()), "{}", log());
        // New's own ones are still set aside, whatever became of it.
        let archives = |m: &Mac| -> Vec<PathBuf> {
            let all = std::fs::read_dir(m.home().join("old-records"));
            all.into_iter()
                .flatten()
                .map(|e| e.unwrap().path())
                .collect()
        };
        let own = archives(&self.new);
        assert_eq!(own.len(), 1, "{own:?}");
        assert_eq!(rows(&own[0].join("floor/store.db")), of("New", "floor"));
        // What calls have said is in no copy any more, and only the Mac with the records has it.
        let home = has.home();
        for m in [&self.old, &self.new] {
            let mut all = vec![];
            files(m.home(), &mut all);
            for f in all {
                let name = f.file_name().unwrap().to_string_lossy().into_owned();
                let text = std::fs::read(&f).unwrap();
                let has = text.windows(SAID.len()).any(|w| w == SAID.as_bytes());
                let of_the_mac = f.parent() == Some(home) && name.starts_with("calls.db");
                assert!(!has || of_the_mac, "{}", f.display());
            }
        }
    }
}

fn files(at: &Path, all: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(at).unwrap() {
        let p = e.unwrap().path();
        match p.is_dir() {
            true => files(&p, all),
            false => all.push(p),
        }
    }
}

fn stopped(old: &[&'static str], new: &[&'static str], moves: bool) {
    with(old, new, moves, |_, _| {});
}

fn with(old: &[&'static str], new: &[&'static str], moves: bool, between: fn(&Mac, &Mac)) {
    let mut two = Two::new();
    two.between = between;
    (two.old.kills, two.new.kills) = (old.into(), new.into());
    let moved = two.move_them();
    assert_eq!(moved, moves, "{old:?} {new:?}\n{}", two.log());
    two.all_is_there(moved);
    // What was made only for comparing is gone, also after a stop in the middle of it.
    assert!(!two.old.home().join("outgoing/compared").exists());
}

#[test]
fn the_records_move_with_every_row() {
    stopped(&[], &[], true);
}

/// Before the line `given`, a stop on Old leads back.
#[test]
fn old_goes_back_after_a_stop_before_it_has_given_them_away() {
    for at in ["copied", "gives", "beside", "marked", "joined"] {
        stopped(&[at], &[], false);
    }
}

#[test]
fn a_second_stop_on_the_way_back_changes_nothing() {
    for at in ["back", "undone"] {
        stopped(&["joined", at], &[], false);
    }
    stopped(&["gives", "back", "undone"], &[], false);
}

/// After it, only on.
#[test]
fn old_goes_on_after_a_stop_once_it_has_given_them_away() {
    for at in ["given", "done"] {
        stopped(&[at], &[], true);
    }
}

#[test]
fn new_goes_on_after_a_stop_while_it_takes_them() {
    for at in ["promised", "takes", "named", "calls"] {
        stopped(&[], &[at], true);
    }
}

/// Once New has written that it takes them, it needs Old for nothing.
#[test]
fn new_takes_them_also_while_old_is_off() {
    let mut two = Two::new();
    two.new.kills = vec!["takes"];
    two.new.starts(false);
    two.old.starts(true);
    let end = Instant::now() + LONG;
    while two.new.killed == 0 || !two.new.gives_out() {
        let Two { old, new, .. } = &mut two;
        new.goes_on(|_| old.stops());
        assert!(Instant::now() < end, "it does not end\n{}", two.log());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(two.old.runs.is_none());
    two.new.stops();
    for t in TOOLS {
        let want = (t != UNUSED).then(|| of("Old", t));
        assert_eq!(two.new.rows(t), want, "{t}\n{}", two.log());
        assert_eq!(two.old.rows(t), None, "{t}\n{}", two.log());
    }
}

#[test]
fn new_goes_on_after_a_stop_between_the_folders() {
    for at in ["drafting-desk", "review-desk", "rulebook", "records"] {
        stopped(&[], &[at], true);
    }
}

#[test]
fn both_can_stop() {
    stopped(&["given"], &["takes", "floor"], true);
    stopped(&["given", "done"], &["records"], true);
}

/// The one copy that a folder of a Mac has.
fn copy(m: &Mac, folder: &str) -> PathBuf {
    let all = std::fs::read_dir(m.home().join(folder)).unwrap();
    let all: Vec<_> = all.map(|e| e.unwrap().path()).collect();
    assert_eq!(all.len(), 1, "{all:?}");
    all[0].clone()
}

fn lose(at: &Path) {
    std::fs::remove_dir_all(at).unwrap();
}

/// Old has nothing but the archive then, and New nothing but its promise.
#[test]
fn a_copy_that_is_lost_on_both_macs_is_made_again_from_the_archive() {
    // Only damaged on Old.
    with(&["given"], &[], true, |old, new| {
        std::fs::remove_file(copy(old, "outgoing").join("floor/store.db")).unwrap();
        lose(&copy(new, "incoming"));
    });
    with(&["given"], &[], true, |old, new| {
        lose(&copy(old, "outgoing"));
        lose(&copy(new, "incoming"));
    });
}

#[test]
fn folders_that_are_lost_after_new_has_taken_the_records_are_fetched_again() {
    with(&[], &["named"], true, |_, new| {
        lose(&copy(new, "incoming").join("floor"))
    });
    with(&[], &["drafting-desk"], true, |old, new| {
        lose(&copy(new, "incoming").join("review-desk"));
        lose(&copy(old, "outgoing"));
    });
}

/// What is on the disk at the moment of a stop, and not only what the next start makes of it.
#[test]
fn what_has_to_be_written_first_is_there_at_the_stop() {
    // Before its yes, New has written down that it is bound.
    with(&[], &["promised"], true, |_, new| {
        let text = std::fs::read_to_string(keep::file(new.home())).unwrap();
        assert!(text.contains("promised"), "{text}");
    });
    // Before `undone`, what calls have said is out of the archive. It goes back because somebody has written.
    let mut two = Two::new();
    two.old.kills = vec!["undone"];
    two.wrong = true;
    two.between = |old, _| {
        assert_eq!(old.kinds(), ["gives", "undone"]);
        let mut all = vec![];
        files(&old.home().join("old-records"), &mut all);
        let said = |f: &PathBuf| {
            let text = std::fs::read(f).unwrap();
            text.windows(SAID.len()).any(|w| w == SAID.as_bytes())
        };
        assert!(!all.iter().any(said), "{all:?}");
    };
    assert!(!two.move_them());
}

/// Whether macOS lets anybody delete or change this file.
fn locks(at: &Path, locked: bool) {
    let how = if locked { "uchg" } else { "nouchg" };
    let done = Command::new("/usr/bin/chflags").arg(how).arg(at).status();
    assert!(done.unwrap().success());
}

/// Old's copy of `calls.db` in its archive.
fn in_the_archive(old: &Mac) -> PathBuf {
    let mut all = vec![];
    files(&old.home().join("old-records"), &mut all);
    let said = |f: &PathBuf| {
        let text = std::fs::read(f).unwrap();
        text.windows(SAID.len()).any(|w| w == SAID.as_bytes())
    };
    all.retain(said);
    assert_eq!(all.len(), 1, "{all:?}");
    all.remove(0)
}

#[test]
fn what_cannot_be_deleted_keeps_nobody_from_the_records() {
    let mut two = Two::new();
    two.old.kills = vec!["joined"];
    two.between = |old, _| locks(&in_the_archive(old), true);
    assert!(!two.move_them());
    assert_eq!(two.old.kinds(), ["gives", "undone"]);
    assert_eq!(two.old.rows("floor"), Some(of("Old", "floor")));
    let stays = in_the_archive(&two.old);
    locks(&stays, false);
    two.old.starts(false);
    let end = Instant::now() + LONG;
    while stays.exists() {
        assert!(Instant::now() < end, "it stays\n{}", two.log());
        std::thread::sleep(Duration::from_millis(10));
    }
    two.old.stops();
    two.all_is_there(false);
}

/// As one that was restored from a backup: it has its records, and no line. What New has can be newer.
#[test]
fn a_whole_copy_stays_if_old_knows_nothing_of_the_move() {
    let mut two = Two::new();
    two.old.kills = vec!["gives"];
    two.between = |old, _| std::fs::remove_file(old.home().join("moves.json")).unwrap();
    assert!(!two.move_them());
    assert!(two.old.kinds().is_empty());
    assert_eq!(two.new_was_told(), None);
    assert_eq!(two.old.rows("floor"), Some(of("Old", "floor")));
    let at = copy(&two.new, "incoming");
    assert_eq!(rows(&at.join("floor/store.db")), of("Old", "floor"));
}

/// Old's archive, while the records are in it.
fn archive(old: &Mac) -> PathBuf {
    let all = std::fs::read_dir(old.home().join("old-records")).unwrap();
    all.map(|e| e.unwrap().path()).next().unwrap()
}

/// Something was damaged there. The records come back all the same, and New keeps what can be the only good copy.
#[test]
fn records_that_come_back_are_compared_with_the_copy() {
    let harm: [fn(&Mac, &Mac); 3] = [
        |old, _| {
            let at = archive(old).join("floor/lessons.json");
            assert_eq!(std::fs::read_to_string(&at).unwrap(), "[1]");
            std::fs::write(at, "[2]").unwrap();
        },
        |old, _| {
            std::fs::remove_file(archive(old).join("list.json")).unwrap();
            std::fs::remove_file(copy(old, "outgoing").join("list.json")).unwrap();
        },
        // The copy for the comparing cannot be made, as on a full disk.
        |old, _| std::fs::write(old.home().join("outgoing/compared"), "x").unwrap(),
    ];
    std::thread::scope(|s| {
        for between in harm {
            s.spawn(move || {
                let mut two = Two::new();
                two.old.kills = vec!["aside"];
                two.between = between;
                assert!(!two.move_them());
                assert_eq!(two.old.kinds(), ["gives", "undone"]);
                assert!(!two.old.last_fits());
                assert_eq!(two.new_was_told(), Some(false));
                // It can be the only good set on Old, too. A later start does not take it away.
                two.old.starts(false);
                std::thread::sleep(Duration::from_secs(1));
                two.old.stops();
                let sent = copy(&two.old, "kept-copies");
                assert_eq!(rows(&sent.join("floor/store.db")), of("Old", "floor"));
                let lessons = std::fs::read_to_string(sent.join("floor/lessons.json"));
                assert_eq!(lessons.unwrap(), "[1]");
                assert!(!sent.join("calls").exists());
                for t in TOOLS {
                    let want = (t != UNUSED).then(|| of("Old", t));
                    assert_eq!(two.old.rows(t), want, "{t}");
                }
                let at = copy(&two.new, "incoming");
                assert_eq!(rows(&at.join("floor/store.db")), of("Old", "floor"));
                let lessons = std::fs::read_to_string(at.join("floor/lessons.json"));
                assert_eq!(lessons.unwrap(), "[1]");
            });
        }
        // And nothing: then the copy goes, also if Old is stopped again on the way.
        for then in ["compares", "back", "unmarked", "undone"] {
            s.spawn(move || stopped(&["aside", then], &[], false));
        }
    });
}

/// New has taken the records, and then its own files are lost. It gives out nothing and moves nothing, and every row is still there.
#[test]
fn new_does_nothing_by_itself_once_its_files_are_lost() {
    std::thread::scope(|s| {
        for stop in ["calls", "drafting-desk"] {
            for file in ["moves.json", "mac.key"] {
                s.spawn(move || {
                    let mut two = Two::new();
                    two.new.kills = vec![stop];
                    two.new.starts(false);
                    two.old.starts(true);
                    let end = Instant::now() + LONG;
                    while two.new.killed == 0 {
                        two.new.goes_on(|new| {
                            std::fs::remove_file(new.home().join(file)).unwrap();
                        });
                        assert!(Instant::now() < end, "no stop\n{}", two.log());
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    let placed = |two: &Two| TOOLS.map(|t| two.new.rows(t));
                    let before = placed(&two);
                    let end = Instant::now() + Duration::from_secs(3);
                    while Instant::now() < end {
                        for m in [&two.old, &two.new] {
                            assert!(!m.gives_out(), "{stop} {file}\n{}", two.log());
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    two.old.stops();
                    two.new.stops();
                    assert_eq!(placed(&two), before, "{stop} {file}");
                    let copy = copy(&two.new, "incoming");
                    for (t, here) in TOOLS.iter().zip(before) {
                        let want = (*t != UNUSED).then(|| of("Old", t));
                        let there = copy.join(t).join("store.db");
                        let there = there.exists().then(|| rows(&there));
                        assert_eq!(here.or(there), want, "{stop} {file} {t}");
                    }
                });
            }
        }
    });
}

#[test]
fn new_finishes_the_deleting_after_a_stop() {
    std::thread::scope(|s| {
        for stop in ["over", "deletes"] {
            s.spawn(move || stopped(&["joined"], &[stop], false));
        }
    });
}

/// A program without the lock writes while New checks the copy.
#[test]
fn records_that_change_after_the_copy_stay_where_they_are() {
    let mut two = Two::new();
    two.wrong = true;
    assert!(!two.move_them());
    assert!(!two.old.last_fits());
    let mut want = of("Old", "floor");
    want.push("written meanwhile".into());
    want.sort();
    assert_eq!(two.old.rows("floor"), Some(want));
    assert_eq!(two.new.rows("floor"), None);
}

/// Its store is there, so it looks as if it had come.
#[test]
fn a_folder_that_has_come_in_part_is_not_put_in_its_place() {
    with(&[], &["calls"], true, |_, new| {
        std::fs::remove_file(copy(new, "incoming").join("floor/lessons.json")).unwrap();
    });
}
