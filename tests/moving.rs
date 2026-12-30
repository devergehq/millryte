//! The copy of the records that goes to another Mac, and the comparison of two, with made-up stores.

mod budget;

use millryte::config::{Config, ToolConfig};
use millryte::moving::{self, Copied, Ready, Records, Sent};
use millryte::old_records::{self as old, Place};
use millryte::update::lock::{Alone, Lock};
use millryte::update::look::{Looker, Quiet, LIMIT};
use millryte::update::trial::{on_copies, Says};
use millryte::update::Patience;
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

const TOOLS: [&str; 4] = ["drafting-desk", "review-desk", "floor", "rulebook"];
/// The Mac that the old rows belong to, and the one that the records go to.
const OLD: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const NEW: (&str, &str) = (
    "2222222222222222222222222222222222222222222222222222222222222222",
    "New",
);

struct World {
    dir: tempfile::TempDir,
    config: Config,
    lock: Alone,
    _budget: budget::Budget,
}

impl World {
    /// Four tools with records. The second is as after a kill, with a row that is only in SQLite's log.
    fn new() -> World {
        let budget = budget::Budget::take(1);
        let dir = tempfile::tempdir_in(budget::short()).unwrap();
        let home = dir.path().join("millryte");
        std::fs::create_dir(&home).unwrap();
        let mut port = 0;
        let tools = TOOLS.map(|t| {
            port += 1;
            let folder = dir.path().join(t);
            std::fs::create_dir(&folder).unwrap();
            let path = folder.join("store.db");
            fill(&path, port + 2);
            serde_json::json!({ "name": t, "title": t, "port": port,
                "program": env!("CARGO_BIN_EXE_stand-in"),
                "env": { "STAND_IN": format!("rows-of={OLD}") },
                "store": { "variable": "STAND_IN_DB", "path": path } })
        });
        let table = serde_json::json!({ "identifier": "test", "home": home, "tools": tools });
        let file = dir.path().join("table.json");
        std::fs::write(&file, table.to_string()).unwrap();
        let config = Config::load(&file).unwrap();
        fill(&home.join("calls.db"), 7);
        let lock = Lock::open(&home).unwrap().try_alone().unwrap();

        std::fs::write(dir.path().join("floor/lessons.json"), "[1]").unwrap();
        let run = dir.path().join("review-desk/evidence-files/run-1/pictures");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("a.png"), "a picture").unwrap();
        // What does not belong to the records.
        std::fs::write(dir.path().join("floor/tool.log"), "x").unwrap();

        let store = dir.path().join("review-desk/store.db");
        let c = Connection::open(&store).unwrap();
        c.execute_batch("PRAGMA wal_autocheckpoint=0; INSERT INTO notes VALUES ('in the log');")
            .unwrap();
        for part in ["", "-wal"] {
            let at = format!("{}{part}", store.display());
            std::fs::copy(&at, format!("{at}.x")).unwrap();
        }
        drop(c);
        for part in ["", "-wal"] {
            let at = format!("{}{part}", store.display());
            std::fs::rename(format!("{at}.x"), at).unwrap();
        }
        World {
            dir,
            config,
            lock,
            _budget: budget,
        }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn places(&self) -> Vec<Place> {
        old::places(&self.config, |_| None).unwrap()
    }

    fn quiet(&self) -> Quiet<'_> {
        let l = Looker::new(Path::new(env!("CARGO_BIN_EXE_millryte")));
        let stores: Vec<_> = self.places().iter().map(Place::store).collect();
        // Another test that starts a program has our files open for a moment.
        for _ in 0..50 {
            if let Ok(q) = l.look(&self.lock, &stores, LIMIT) {
                return q;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("somebody has a store open")
    }

    fn copy(&self, step: &(dyn Fn(&str) + Sync)) -> Result<Vec<Copied>, String> {
        moving::copy(
            &self.config.home,
            &self.places(),
            &self.at("copy"),
            &self.quiet(),
            step,
        )
    }

    fn look(&self) -> Vec<Records> {
        moving::look(&self.places(), &self.at("copy")).unwrap()
    }

    /// Every file that the four tools have, with what is in it.
    fn everything(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(at: &Path, all: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for e in std::fs::read_dir(at).unwrap() {
                let p = e.unwrap().path();
                match p.is_dir() {
                    true => walk(&p, all),
                    false => drop(all.insert(p.clone(), std::fs::read(p).unwrap())),
                }
            }
        }
        let mut all = BTreeMap::new();
        TOOLS.iter().for_each(|t| walk(&self.at(t), &mut all));
        all
    }

    /// The four tools, the Floor with these words.
    fn tools(&self, words: &str) -> Vec<ToolConfig> {
        let mut tools = self.config.tools.clone();
        tools[2].env.insert("STAND_IN".into(), words.into());
        tools
    }

    fn says(&self, words: &str) -> Result<Vec<(String, Says)>, String> {
        let store = |t: &ToolConfig| self.at("copy").join(&t.name).join("store.db");
        let tools = self
            .tools(words)
            .into_iter()
            .map(|t| (t.clone(), store(&t)));
        let there: Vec<_> = tools.filter(|(_, s)| s.exists()).collect();
        on_copies(&self.config.home, &there, NEW, &patience())
    }

    /// Makes a copy, asks the tools about it, and brings it to where it arrives.
    fn send(&self) -> Sent {
        let records = made(&self.copy(&|_| {}).unwrap());
        let calls = moving::copy_calls(&self.config.home, &self.at("copy")).unwrap();
        let says = self.says(&format!("rows-of={OLD}")).unwrap();
        let mut c = std::process::Command::new("/bin/cp");
        c.arg("-R").arg(self.at("copy")).arg(self.at("arrived"));
        assert!(c.status().unwrap().success());
        Sent {
            id: "move-1".into(),
            copy: "copy-1".into(),
            records,
            calls,
            says,
        }
    }

    fn check(&self, sent: &Sent, words: &str) -> Result<Ready, Vec<String>> {
        let (tools, at) = (self.tools(words), self.at("arrived"));
        let home = &self.config.home;
        moving::check_arrived(home, &tools, &self.places(), &at, sent, NEW, &patience())
    }
}

fn patience() -> Patience {
    Patience {
        health_wait: Duration::from_secs(10),
        wrong: Duration::from_secs(1),
        ..Patience::default()
    }
}

fn fill(at: &Path, rows: usize) {
    let c = Connection::open(at).unwrap();
    c.execute_batch(
        "PRAGMA journal_mode=WAL; CREATE TABLE notes(text TEXT); PRAGMA user_version=1;",
    )
    .unwrap();
    for i in 0..rows {
        write(&c, &format!("row {i}"));
    }
}

fn write(c: &Connection, text: &str) {
    c.execute("INSERT INTO notes VALUES (?1)", [text]).unwrap();
}

fn made(all: &[Copied]) -> Vec<Records> {
    all.iter().map(|c| c.records.clone()).collect()
}

#[test]
fn a_copy_has_everything_and_the_records_are_only_read() {
    let w = World::new();
    let before = w.everything();
    let made = made(&w.copy(&|_| {}).unwrap());
    let rows: Vec<u64> = made.iter().map(|r| r.rows["notes"]).collect();
    // The one that is only in the log is there.
    assert_eq!(rows, [3, 5, 5, 6]);
    assert!(made.iter().all(|r| r.version == Some(1)));
    let files: Vec<Vec<&str>> = made
        .iter()
        .map(|r| r.files.keys().map(String::as_str).collect())
        .collect();
    let picture = "evidence-files/run-1/pictures/a.png";
    assert_eq!(files[1], [picture, "store.db"]);
    assert_eq!(files[2], ["lessons.json", "store.db"]);
    assert_eq!(files[3], ["store.db"]);

    let arrived = w.look();
    assert_eq!(moving::differences(&made, &arrived), [""; 0]);
    // Looking has changed nothing, also not in the copy.
    assert_eq!(moving::differences(&made, &w.look()), [""; 0]);
    assert_eq!(w.everything(), before);
    assert!(!w.at("copy.counting").exists());
    // One that is there is never written over.
    assert!(w.copy(&|_| {}).unwrap_err().contains("already"));
    assert_eq!(w.look(), arrived);
}

#[test]
fn each_fault_in_a_copy_is_found_and_named() {
    let w = World::new();
    let made = made(&w.copy(&|_| {}).unwrap());
    let whole = w.at("whole");
    std::fs::rename(w.at("copy"), &whole).unwrap();
    let store = w.at("copy/floor/store.db");
    let picture = w.at("copy/review-desk/evidence-files/run-1/pictures/a.png");
    let with = |fault: &dyn Fn()| {
        let _ = std::fs::remove_dir_all(w.at("copy"));
        let mut c = std::process::Command::new("/bin/cp");
        assert!(c
            .arg("-R")
            .arg(&whole)
            .arg(w.at("copy"))
            .status()
            .unwrap()
            .success());
        fault();
        moving::differences(&made, &w.look())
    };
    assert_eq!(with(&|| {}), [""; 0]);

    // One byte, which leaves SQLite and every count as they are.
    let found = with(&|| {
        let mut b = std::fs::read(&store).unwrap();
        let at = b.windows(5).position(|p| p == b"row 1").unwrap();
        b[at + 4] = b'7';
        std::fs::write(&store, b).unwrap();
    });
    assert_eq!(found, ["floor: the file store.db is not the same"]);

    let found = with(&|| {
        let c = Connection::open(&store).unwrap();
        c.execute("DELETE FROM notes WHERE text = 'row 1'", [])
            .unwrap();
    });
    assert!(
        found.contains(&"floor: rows in notes: there were 5, and there are 4".into()),
        "{found:?}"
    );

    let named = "review-desk: the file evidence-files/run-1/pictures/a.png";
    let found = with(&|| std::fs::remove_file(&picture).unwrap());
    assert_eq!(found, [format!("{named} is missing")]);
    // As long as before.
    let found = with(&|| std::fs::write(&picture, "a pictur3").unwrap());
    assert_eq!(found, [format!("{named} is not the same")]);
    let found = with(&|| std::fs::write(w.at("copy/floor/more"), "").unwrap());
    assert_eq!(found, ["floor: the file more was not in the copy"]);

    let found = with(&|| std::fs::remove_file(&store).unwrap());
    let none = "floor: the store was version 1, and no store has arrived";
    assert!(found.contains(&none.into()), "{found:?}");

    // Nothing compared is never the same.
    assert!(!moving::differences(&[], &[]).is_empty());
    assert!(!moving::differences(&made, &made[1..]).is_empty());
    assert!(!moving::differences(&made[1..], &made).is_empty());
}

/// A program that knows nothing of the lock writes one row, once at each step there is. The row is in the copy, or it is known that one is
/// missing.
#[test]
fn a_write_between_any_two_steps_is_copied_or_found() {
    let w = World::new();
    let place = w.places().remove(2);
    let (mut copied, mut found) = (0, 0);
    for n in 0.. {
        let _ = std::fs::remove_dir_all(w.at("copy"));
        let before: i64 = Connection::open(place.store())
            .unwrap()
            .query_row("SELECT count(*) FROM notes", [], |r| r.get(0))
            .unwrap();
        let (step, wrote) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let late = |_: &str| {
            if step.fetch_add(1, SeqCst) == n {
                write(&Connection::open(place.store()).unwrap(), "late");
                wrote.store(1, SeqCst);
            }
        };
        let quiet = w.quiet();
        let one = std::slice::from_ref(&place);
        let all = moving::copy(&w.config.home, one, &w.at("copy"), &quiet, &late).unwrap();
        if wrote.load(SeqCst) == 0 {
            break;
        }
        let there = all[0].records.rows["notes"] as i64 == before + 1;
        let known = moving::written_since(&all[0], &place.store()).unwrap();
        assert!(there != known, "step {n}: copied {there}, found {known}");
        copied += usize::from(there);
        found += usize::from(known);
        assert_eq!(moving::look(one, &w.at("copy")).unwrap()[0], all[0].records);
    }
    assert!(copied >= 4 && found >= 2, "{copied} and {found}");
}

#[test]
fn a_store_that_is_written_to_all_the_time_is_not_copied() {
    let w = World::new();
    let store = w.at("floor/store.db");
    let e = w.copy(&|s| {
        if s == "floor hashed" {
            write(&Connection::open(&store).unwrap(), "again");
        }
    });
    assert!(e.unwrap_err().contains("keeps writing"));
    assert!(!w.at("copy").exists() && !w.at("copy.counting").exists());
}

#[test]
fn what_cannot_come_along_stops_the_copy() {
    let w = World::new();
    let link = w.at("review-desk/evidence-files/run-1/link");
    symlink(w.at("table.json"), &link).unwrap();
    let e = w.copy(&|_| {}).unwrap_err();
    assert!(e.contains("review-desk") && e.contains("run-1/link"), "{e}");
    std::fs::remove_file(link).unwrap();

    let lessons = w.at("floor/lessons.json");
    let e = w.copy(&|s| {
        if s == "floor a file cloned" {
            std::fs::write(&lessons, "[1,2]").unwrap();
        }
    });
    assert!(e.unwrap_err().contains("lessons.json has changed"));

    std::fs::write(
        w.at("floor/store.db"),
        "no database, and long enough to be read",
    )
    .unwrap();
    let _ = std::fs::remove_file(w.at("floor/store.db-wal"));
    let e = w.copy(&|_| {}).unwrap_err();
    assert!(e.contains("floor") && !w.at("copy").exists(), "{e}");
}

#[test]
fn a_tool_that_nobody_has_used_has_no_store_and_that_is_the_same() {
    let w = World::new();
    std::fs::remove_dir_all(w.at("rulebook")).unwrap();
    let made = made(&w.copy(&|_| {}).unwrap());
    assert!(made[3].version.is_none() && made[3].files.is_empty());
    let named = ["rulebook has no records yet"];
    assert_eq!(moving::without_records(&made), named);
    assert_eq!(moving::without_records(&w.look()), named);
    assert_eq!(moving::differences(&made, &w.look()), [""; 0]);
}

/// Otherwise both Macs would find nothing, and nothing would differ.
#[test]
fn a_store_that_is_gone_is_not_taken_for_one_that_nobody_has_used() {
    let w = World::new();
    let gone = |t: &str| {
        for part in ["", "-wal", "-journal", "-shm"] {
            let _ = std::fs::remove_file(w.at(&format!("{t}/store.db{part}")));
        }
    };
    for part in ["-wal", "-journal", "-shm"] {
        gone("rulebook");
        let left = w.at(&format!("rulebook/store.db{part}"));
        std::fs::write(&left, "").unwrap();
        let e = w.copy(&|_| {}).unwrap_err();
        let says = format!("the store is gone, and store.db{part} is still there");
        assert!(e.contains("rulebook") && e.contains(&says), "{e}");
        assert!(!w.at("copy").exists());
        std::fs::remove_file(left).unwrap();
    }
    // With nothing left of it, nobody can tell. The copy names it.
    let made = made(&w.copy(&|_| {}).unwrap());
    assert_eq!(moving::without_records(&made).len(), 1);
    std::fs::remove_dir_all(w.at("copy")).unwrap();

    // What stays behind when the records are set aside.
    let note = w.at("rulebook/Where these records are.txt");
    std::fs::write(&note, "In another folder").unwrap();
    let e = w.copy(&|_| {}).unwrap_err();
    assert!(e.contains("rulebook") && e.contains("set aside"), "{e}");
    std::fs::remove_file(note).unwrap();

    gone("floor");
    let e = w.copy(&|_| {}).unwrap_err();
    assert!(e.contains("lessons.json is still there"), "{e}");
}

#[test]
fn a_file_beside_the_store_that_changes_after_the_copy_is_found() {
    let w = World::new();
    let all = w.copy(&|_| {}).unwrap();
    let stores: Vec<_> = w.places().iter().map(Place::store).collect();
    let written = || -> Vec<bool> {
        let each = all.iter().zip(&stores);
        each.map(|(c, s)| moving::written_since(c, s).unwrap())
            .collect()
    };
    assert_eq!(written(), [false; 4]);
    std::fs::write(w.at("floor/lessons.json"), "[2]").unwrap();
    assert_eq!(written(), [false, false, true, false]);
    std::fs::write(w.at("review-desk/evidence-files/run-1/b.png"), "b").unwrap();
    assert_eq!(written(), [false, true, true, false]);
}

#[test]
fn each_tool_says_the_same_on_the_copy() {
    let w = World::new();
    w.copy(&|_| {}).unwrap();
    let arrived = w.look();
    let words = format!("rows-of={OLD}");
    let good = w.says(&words).unwrap();
    assert_eq!(good.len(), 4);
    assert!(good
        .iter()
        .all(|(_, s)| s.old_rows_mac.as_deref() == Some(OLD)));
    assert_eq!(good[1].1.counts["notes"], 5);
    assert_eq!(moving::differences_said(&good, &good), [""; 0]);

    let other = w.says(&format!("rows-of={}", NEW.0)).unwrap();
    let found = moving::differences_said(&good, &other);
    assert_eq!(found, ["floor: its old rows would show another Mac"]);
    // One that does not know it stops the move, also when both do not.
    let none = w.says("").unwrap();
    assert_eq!(moving::differences_said(&good, &none).len(), 1);
    assert_eq!(moving::differences_said(&none, &none).len(), 1);
    assert_eq!(moving::differences_said(&none, &good).len(), 1);
    let mut less = good.clone();
    less[2].1.counts.insert("notes".into(), 4);
    let found = moving::differences_said(&good, &less);
    assert_eq!(found, ["floor: notes: there were 5, and there are 4"]);
    assert!(!moving::differences_said(&good, &good[1..]).is_empty());
    assert!(!moving::differences_said(&[], &[]).is_empty());

    // It would do the same to the records once it runs with them.
    for changes in ["writes", "store=2"] {
        let e = w.says(&format!("{words},{changes}")).unwrap_err();
        assert!(e.starts_with("floor: ") && e.contains("changes"), "{e}");
    }
    assert!(w.says("exit=78").unwrap_err().starts_with("floor: "));
    // Whatever they did, they did it to a copy of the copy.
    assert_eq!(w.look(), arrived);
    assert!(!w.config.home.join("trial").exists());
}

#[test]
fn a_copy_that_was_checked_is_ready_and_no_other_one() {
    let w = World::new();
    let before = w.everything();
    let sent = w.send();
    let at = w.at("arrived");
    assert_eq!(moving::ready(&at, &sent), Ok(None));
    let good = w.check(&sent, &format!("rows-of={OLD}")).unwrap();
    assert_eq!((&good.records, &good.says), (&sent.records, &sent.says));
    assert_eq!((&good.calls, good.calls.rows["notes"]), (&sent.calls, 7));
    assert_eq!(moving::ready(&at, &sent), Ok(Some(good)));
    assert_eq!(moving::look(&w.places(), &at).unwrap(), sent.records);
    // The tools never saw the stores in their usual places.
    assert_eq!(w.everything(), before);

    // Another move, another copy of the same move, and the same name for a copy with something else in it.
    let mut others = [sent.clone(), sent.clone(), sent.clone()];
    others[0].id = "move-2".into();
    others[1].copy = "copy-2".into();
    others[2].records[0].rows.insert("notes".into(), 4);
    for other in &others {
        assert_eq!(moving::ready(&at, other), Ok(None));
    }

    // Not to be read is not the same as not there.
    let whole = std::fs::read_to_string(at.join("ready.json")).unwrap();
    let newer = whole.replacen("\"format\": 1", "\"format\": 2", 1);
    assert_ne!(newer, whole);
    for text in ["", "{\"format\":1", &newer] {
        std::fs::write(at.join("ready.json"), text).unwrap();
        assert!(moving::ready(&at, &sent).is_err(), "{text}");
    }
    moving::not_ready(&at).unwrap();
    assert_eq!(moving::ready(&at, &sent), Ok(None));
    moving::not_ready(&at).unwrap();
}

#[test]
fn whatever_is_wrong_a_copy_is_not_ready_afterwards() {
    let w = World::new();
    let sent = w.send();
    let (at, good) = (w.at("arrived"), format!("rows-of={OLD}"));
    let stores = || moving::look(&w.places(), &at).unwrap();
    // As an earlier check has left it.
    let earlier = || std::fs::write(at.join("ready.json"), "{}").unwrap();
    let gone = || !at.join("ready.json").exists() && !at.join("ready.json.new").exists();
    for words in [
        "exit=78".to_string(),
        "failing".into(),
        format!("rows-of={}", NEW.0),
        String::new(),
        format!("{good},loses"),
        format!("{good},writes"),
        format!("{good},store=2"),
        format!("{good},forgets"),
    ] {
        earlier();
        let e = w.check(&sent, &words).unwrap_err();
        assert!(e.len() == 1 && e[0].starts_with("floor"), "{words}: {e:?}");
        assert!(gone(), "{words}");
        assert_eq!(stores(), sent.records, "{words}");
    }

    let mut less = sent.clone();
    less.says[1].1.counts.insert("notes".into(), 4);
    earlier();
    assert_eq!(w.check(&less, &good).unwrap_err().len(), 1);
    assert!(gone());

    let places = w.places();
    let two = &w.tools(&good)[..2];
    let e = moving::check_arrived(&w.config.home, two, &places, &at, &sent, NEW, &patience());
    assert_eq!(e.unwrap_err().len(), 2);

    earlier();
    let picture = "review-desk/evidence-files/run-1/pictures/a.png";
    std::fs::remove_file(at.join(picture)).unwrap();
    let e = w.check(&sent, &good).unwrap_err();
    assert!(e.len() == 1 && e[0].contains("a.png is missing"), "{e:?}");
    assert!(gone());
}

/// Both copies have no store then, so they are the same. Only the tool itself can tell.
#[test]
fn a_tool_without_a_store_in_the_copy_has_to_say_that_it_has_none() {
    let w = World::new();
    std::fs::remove_dir_all(w.at("rulebook")).unwrap();
    let mut sent = w.send();
    let good = format!("rows-of={OLD}");
    assert_eq!(sent.says.len(), 3);
    let e = w.check(&sent, &good).unwrap_err();
    assert_eq!(e, ["Nobody has asked rulebook whether it has records"]);

    let rows = sent.says[0].1.clone();
    let (mut no_rows, mut no_version) = (rows.clone(), rows.clone());
    no_rows.counts.clear();
    no_version.version = 0;
    sent.says.push(("rulebook".into(), rows));
    for says in [None, Some(no_rows), Some(no_version)] {
        if let Some(says) = says {
            sent.says[3].1 = says;
        }
        let e = w.check(&sent, &good).unwrap_err();
        assert_eq!(e, ["rulebook has records, and no store has arrived"]);
        assert_eq!(moving::ready(&w.at("arrived"), &sent), Ok(None));
    }
    sent.says[3].1 = Says::default();
    w.check(&sent, &good).unwrap();
}

/// Without them a call could run twice.
#[test]
fn the_answers_to_calls_are_checked_like_a_store() {
    let w = World::new();
    let (sent, good) = (w.send(), format!("rows-of={OLD}"));
    let (home, at) = (&w.config.home, w.at("arrived"));
    let calls = at.join("calls/calls.db");
    let whole = std::fs::read(&calls).unwrap();
    // The size and the pages stay as they are, and only the SHA-256 tells.
    let mut one_byte = whole.clone();
    let row = one_byte.windows(5).position(|b| b == b"row 3").unwrap();
    one_byte[row] = b'R';
    std::fs::write(&calls, one_byte).unwrap();
    let e = w.check(&sent, &good).unwrap_err();
    assert!(e.len() == 1 && e[0].contains("calls.db"), "{e:?}");

    for damaged in [&b"this is no store"[..], b""] {
        std::fs::write(&calls, damaged).unwrap();
        w.check(&sent, &good).unwrap_err();
    }
    std::fs::remove_file(&calls).unwrap();
    w.check(&sent, &good).unwrap_err();
    // Nor if the other Mac says that it has none.
    let mut none = sent.clone();
    (none.calls.version, none.calls.rows, none.calls.files) = Default::default();
    let e = w.check(&none, &good).unwrap_err();
    assert_eq!(e, ["The answers to calls have not arrived"]);
    assert_eq!(moving::ready(&at, &none), Ok(None));
    std::fs::write(&calls, whole).unwrap();
    w.check(&sent, &good).unwrap();

    // The app has it open, with rows that are only in SQLite's log.
    let open = Connection::open(home.join("calls.db")).unwrap();
    open.execute_batch("PRAGMA wal_autocheckpoint=0;").unwrap();
    write(&open, "in the log");
    let to = w.at("second");
    std::fs::create_dir(&to).unwrap();
    assert_eq!(moving::copy_calls(home, &to).unwrap().rows["notes"], 8);
    assert!(moving::copy_calls(home, &to).is_err());
    drop(open);
    std::fs::remove_file(home.join("calls.db")).unwrap();
    std::fs::remove_dir_all(to.join("calls")).unwrap();
    assert!(moving::copy_calls(home, &to).is_err());
    assert!(!to.join("calls").exists());
}

#[test]
fn a_copy_that_changes_while_it_is_checked_is_not_ready() {
    let w = World::new();
    let (sent, at) = (w.send(), w.at("arrived"));
    let picture = at.join("review-desk/evidence-files/run-1/pictures/a.png");
    let words = format!("rows-of={OLD},spoils={}", picture.display());
    let e = w.check(&sent, &words).unwrap_err();
    assert_eq!(e, ["The copy has changed while it was checked"]);
    assert_eq!(moving::ready(&at, &sent), Ok(None));
}

#[test]
fn a_check_that_cannot_be_written_down_is_none() {
    let w = World::new();
    let (sent, at) = (w.send(), w.at("arrived"));
    // Nothing can be written where a folder is.
    std::fs::create_dir(at.join("ready.json.new")).unwrap();
    let e = w.check(&sent, &format!("rows-of={OLD}")).unwrap_err();
    assert!(
        e.len() == 1 && e[0].starts_with("The check could not be written down"),
        "{e:?}"
    );
    assert_eq!(moving::ready(&at, &sent), Ok(None));
}

#[test]
fn stores_are_copied_for_the_trial_while_they_are_written_to() {
    let w = World::new();
    let open: Vec<Connection> = w
        .places()
        .iter()
        .map(|p| {
            let c = Connection::open(p.store()).unwrap();
            let rows = c.query_row("SELECT count(*) FROM notes", [], |r| r.get::<_, i64>(0));
            assert!(rows.unwrap() > 0);
            c
        })
        .collect();
    let (stop, wrote) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let floor = w.at("floor/store.db");
    let all = std::thread::scope(|s| {
        s.spawn(|| {
            let c = Connection::open(&floor).unwrap();
            c.busy_timeout(Duration::from_secs(10)).unwrap();
            while stop.load(SeqCst) == 0 {
                write(&c, "at work");
                wrote.fetch_add(1, SeqCst);
            }
        });
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while wrote.load(SeqCst) == 0 && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
        let all = moving::copy_while_used(&w.config.home, &w.places(), &w.at("copy"));
        stop.store(1, SeqCst);
        all
    })
    .unwrap();
    drop(open);
    let rows: Vec<u64> = all.iter().map(|r| r.rows["notes"]).collect();
    assert_eq!((rows[0], rows[1], rows[3]), (3, 5, 6));
    let most = 5 + wrote.load(SeqCst) as u64;
    assert!(rows[2] > 5 && rows[2] <= most, "{rows:?}, at most {most}");
    let picture = "evidence-files/run-1/pictures/a.png";
    assert!(all[1].files.contains_key(picture) && all[2].files.contains_key("lessons.json"));
    assert_eq!(w.look(), all);
    assert!(!w.at("copy.counting").exists());
}

/// Its row may be in the copy already, so the file has to come along.
#[test]
fn a_file_that_comes_while_its_store_is_copied_is_in_the_copy() {
    let w = World::new();
    let new = w.at("review-desk/evidence-files/run-1/b.png");
    let step = |s: &str| {
        if s == "review-desk counted" {
            std::fs::write(&new, "another").unwrap();
        }
    };
    let all = made(&w.copy(&step).unwrap());
    assert!(all[1].files.contains_key("evidence-files/run-1/b.png"));
}
