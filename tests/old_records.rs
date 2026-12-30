//! Setting a Mac's own records aside, with made-up stores.

mod budget;

use millryte::config::Config;
use millryte::old_records::{self as old, About, Place};
use millryte::update::lock::{Alone, Lock};
use millryte::update::look::{Looker, Quiet, LIMIT};
use millryte::update::store;
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

const TOOLS: [&str; 4] = ["drafting-desk", "review-desk", "floor", "rulebook"];

struct World {
    dir: tempfile::TempDir,
    config: Config,
    lock: Alone,
    _budget: budget::Budget,
}

impl World {
    /// Nothing but the folder of Millryte.
    fn new() -> World {
        let budget = budget::Budget::take(1);
        let dir = tempfile::tempdir_in(budget::short()).unwrap();
        let home = dir.path().join("millryte");
        std::fs::create_dir(&home).unwrap();
        let mut port = 0;
        let tools = TOOLS.map(|t| {
            port += 1;
            let path = dir.path().join(t).join("store.db");
            serde_json::json!({ "name": t, "title": t, "port": port, "program": "x",
                "store": { "variable": format!("{t}_DB"), "path": path } })
        });
        let table = serde_json::json!({ "identifier": "test", "home": home, "tools": tools });
        let file = dir.path().join("table.json");
        std::fs::write(&file, table.to_string()).unwrap();
        let config = Config::load(&file).unwrap();
        let lock = Lock::open(&home).unwrap().try_alone().unwrap();
        World {
            dir,
            config,
            lock,
            _budget: budget,
        }
    }

    /// The four tools have records: the first as after a clean end, the second as after a kill, with rows only in the log.
    fn full() -> World {
        let w = World::new();
        for (i, t) in TOOLS.iter().enumerate() {
            let at = w.dir.path().join(t);
            std::fs::create_dir_all(at.join("logs")).unwrap();
            std::fs::write(at.join("logs/a.log"), t).unwrap();
            fill(&at.join("store.db"), i + 3);
        }
        let at = w.dir.path().join("review-desk");
        let c = Connection::open(at.join("store.db")).unwrap();
        c.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; INSERT INTO a VALUES (100);",
        )
        .unwrap();
        // As a kill leaves it: the files are copied while the store is open.
        for f in ["store.db", "store.db-wal"] {
            std::fs::copy(at.join(f), at.join(format!("{f}.x"))).unwrap();
        }
        drop(c);
        for f in ["store.db", "store.db-wal"] {
            std::fs::rename(at.join(format!("{f}.x")), at.join(f)).unwrap();
        }
        w
    }

    fn home(&self) -> &Path {
        &self.config.home
    }

    fn places(&self) -> Vec<Place> {
        old::places(&self.config, |_| None).unwrap()
    }

    fn quiet(&self, stores: &[PathBuf]) -> Quiet<'_> {
        let l = Looker::new(Path::new(env!("CARGO_BIN_EXE_millryte")));
        // Another test that starts a program has our files open for a moment.
        for _ in 0..50 {
            if let Ok(q) = l.look(&self.lock, stores, LIMIT) {
                return q;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("somebody has a store open")
    }

    fn prepare(&self) -> (String, PathBuf) {
        let p = self.places();
        let stores: Vec<_> = p.iter().map(Place::store).collect();
        let name = old::prepare(
            self.home(),
            &p,
            Some(millryte::version()),
            &self.quiet(&stores),
        )
        .unwrap();
        let at = old::folder(self.home(), &name).unwrap();
        (name, at)
    }

    fn put_aside(&self, archive: &Path) -> Result<About, String> {
        let p = self.places();
        let q = self.quiet(&old::stores(&p, archive));
        old::put_aside(self.home(), &p, archive, &q)
    }

    fn put_back(&self, archive: &Path) -> Result<(), String> {
        let p = self.places();
        old::put_back(&p, archive, &self.quiet(&old::stores(&p, archive)))
    }

    fn back_up(&self, archive: &Path) -> Result<Option<PathBuf>, String> {
        let p = self.places();
        let q = self.quiet(&old::stores(&p, archive));
        old::back_up(self.home(), &p, archive, &q)
    }

    /// What is in the folder for backups, the oldest first.
    fn backups(&self) -> Vec<PathBuf> {
        let all = std::fs::read_dir(self.home().join("backups"));
        let mut all: Vec<_> = all
            .into_iter()
            .flatten()
            .map(|e| e.unwrap().path())
            .collect();
        all.sort();
        all
    }

    /// Every file of the tools' folders, with what is in it.
    fn files(&self, under: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut all = BTreeMap::new();
        for t in TOOLS {
            add(&under.join(t), Path::new(t), &mut all);
        }
        all
    }
}

impl Drop for World {
    fn drop(&mut self) {
        for t in TOOLS {
            let _ = mode(&self.dir.path().join(t), 0o700);
        }
    }
}

fn mode(at: &Path, m: u32) -> std::io::Result<()> {
    std::fs::set_permissions(at, PermissionsExt::from_mode(m))
}

fn add(at: &Path, name: &Path, all: &mut BTreeMap<PathBuf, Vec<u8>>) {
    for e in std::fs::read_dir(at).into_iter().flatten() {
        let e = e.unwrap();
        let name = name.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            add(&e.path(), &name, all);
        } else {
            all.insert(name, std::fs::read(e.path()).unwrap());
        }
    }
}

fn fill(at: &Path, rows: usize) {
    let c = Connection::open(at).unwrap();
    c.execute_batch(
        "CREATE TABLE a (n); CREATE TABLE \"b \"\"x\" (n); CREATE VIRTUAL TABLE words USING fts5(t);",
    )
    .unwrap();
    for n in 0..rows {
        c.execute("INSERT INTO a VALUES (?1)", [n as i64]).unwrap();
    }
}

fn is_aside(w: &World, archive: &Path, before: &BTreeMap<PathBuf, Vec<u8>>) {
    assert_eq!(&w.files(archive), before, "every file is there, unchanged");
    for t in TOOLS {
        let at = w.dir.path().join(t);
        let names: Vec<_> = std::fs::read_dir(&at)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["Where these records are.txt"]);
        assert_eq!(at.metadata().unwrap().mode() & 0o777, 0o500);
        let new = Connection::open(at.join("store.db"));
        let made = new.and_then(|c| c.execute_batch("CREATE TABLE x (n)"));
        assert!(made.is_err(), "an old tool made a store in {t}");
        assert!(!at.join("store.db").exists());
    }
}

#[test]
fn every_file_goes_along_unchanged_and_the_counts_are_the_same() {
    let w = World::full();
    let before = w.files(w.dir.path());
    assert!(before.contains_key(Path::new("review-desk/store.db-wal")));
    let (_, archive) = w.prepare();
    assert_eq!(w.files(w.dir.path()), before, "only counted so far");
    let a = w.put_aside(&archive).unwrap();
    is_aside(&w, &archive, &before);
    assert!(a.finished && a.tools.iter().all(|k| k.differs.is_none() && k.had_folder));
    let rows = |t: &str| &a.tools.iter().find(|k| k.tool == t).unwrap().rows;
    assert_eq!((rows("floor")["a"], rows("floor")["b \"x"]), (5, 0));
    assert_eq!(rows("review-desk")["a"], 5, "also the one in the log");
    assert!(!rows("floor").contains_key("words"));
    assert_eq!(old::about(&archive).unwrap(), a);
    assert!(!w.home().join("old-records.counting").exists());
    // Again, as at every start.
    assert_eq!(w.put_aside(&archive).unwrap(), a);
    is_aside(&w, &archive, &before);
}

/// The app is killed after any of the folders, or before a placeholder is read-only.
#[test]
fn it_goes_on_from_wherever_it_was_stopped() {
    for done in 0..=4 {
        for locked in [false, true] {
            let w = World::full();
            let before = w.files(w.dir.path());
            let (name, archive) = w.prepare();
            for t in &TOOLS[..done] {
                let here = w.dir.path().join(t);
                millryte::update::swap::exchange(&here, &archive.join(t)).unwrap();
                if locked {
                    mode(&here, 0o500).unwrap();
                }
            }
            old::clear_unused(w.home(), Some(&name)).unwrap();
            assert!(w.put_aside(&archive).unwrap().finished);
            is_aside(&w, &archive, &before);
        }
    }
}

#[test]
fn a_mac_without_some_of_the_tools_can_join_too() {
    for left in [&TOOLS[..2], &[]] {
        let w = World::full();
        for t in TOOLS.iter().filter(|t| !left.contains(t)) {
            std::fs::remove_dir_all(w.dir.path().join(t)).unwrap();
        }
        // It has a folder, but no store yet.
        std::fs::create_dir(w.dir.path().join("floor")).unwrap();
        let before = w.files(w.dir.path());
        let (_, archive) = w.prepare();
        let a = w.put_aside(&archive).unwrap();
        is_aside(&w, &archive, &before);
        let had: Vec<_> = a.tools.iter().map(|k| k.had_folder).collect();
        let was = |t: &&str| left.contains(t) || **t == *"floor";
        assert_eq!(had, TOOLS.iter().map(was).collect::<Vec<_>>());
        assert!(!archive.join("rulebook").exists());
        w.put_aside(&archive).unwrap();
    }
}

#[test]
fn an_archive_that_was_never_used_is_deleted_and_one_with_records_never() {
    let w = World::full();
    let before = w.files(w.dir.path());
    let (_, unused) = w.prepare();
    let (_, half) = w.prepare();
    let (here, there) = (w.dir.path().join("floor"), half.join("floor"));
    millryte::update::swap::exchange(&here, &there).unwrap();
    let (name, named) = w.prepare_beside(&here);
    old::clear_unused(w.home(), Some(&name)).unwrap();
    assert!(!unused.exists() && named.exists());
    old::clear_unused(w.home(), None).unwrap();
    assert!(!named.exists());
    assert!(
        there.join("store.db").exists(),
        "no list names it, and it stays"
    );
    millryte::update::swap::exchange(&here, &there).unwrap();
    assert_eq!(w.files(w.dir.path()), before);
    old::clear_unused(w.home(), None).unwrap();
    assert!(!half.exists());
}

impl World {
    /// Another archive while the folder of one tool is a placeholder, which `prepare` refuses.
    fn prepare_beside(&self, placeholder: &Path) -> (String, PathBuf) {
        let away = placeholder.with_extension("away");
        std::fs::rename(placeholder, &away).unwrap();
        let made = self.prepare();
        std::fs::rename(&away, placeholder).unwrap();
        made
    }
}

#[test]
fn records_that_were_changed_meanwhile_are_kept_and_it_is_said() {
    let w = World::full();
    let (_, archive) = w.prepare();
    let c = Connection::open(w.dir.path().join("floor/store.db")).unwrap();
    c.execute("INSERT INTO a VALUES (1)", []).unwrap();
    drop(c);
    let c = Connection::open(w.dir.path().join("rulebook/store.db")).unwrap();
    c.execute("UPDATE a SET n = n + 1", []).unwrap();
    drop(c);
    let a = w.put_aside(&archive).unwrap();
    let differs = |t: &str| {
        a.tools
            .iter()
            .find(|k| k.tool == t)
            .unwrap()
            .differs
            .clone()
    };
    assert_eq!(differs("drafting-desk"), None);
    assert!(differs("floor").unwrap().contains("rows are others"));
    assert!(differs("rulebook").unwrap().contains("not the files"));
    assert_eq!(old::about(&archive).unwrap(), a);
    assert!(archive.join("floor/store.db").exists());
}

#[test]
fn new_records_in_the_old_place_are_not_touched() {
    let w = World::full();
    let (_, archive) = w.prepare();
    w.put_aside(&archive).unwrap();
    let floor = w.dir.path().join("floor");
    let gone = || {
        mode(&floor, 0o700).unwrap();
        std::fs::remove_dir_all(&floor).unwrap();
    };
    gone();
    w.put_aside(&archive).unwrap();
    assert!(floor.join("Where these records are.txt").exists());
    gone();
    std::fs::create_dir(&floor).unwrap();
    fill(&floor.join("store.db"), 1);
    let before = (w.files(w.dir.path()), w.files(&archive));
    let e = w.put_aside(&archive).unwrap_err();
    assert!(e.contains("new records"), "{e}");
    assert_eq!((w.files(w.dir.path()), w.files(&archive)), before);
}

#[test]
fn what_cannot_be_exchanged_is_known_before() {
    type Spoil = fn(&World, &Path);
    let cases: [(&str, Spoil); 6] = [
        ("is a link", |w, at| {
            std::fs::rename(at, w.dir.path().join("real")).unwrap();
            symlink(w.dir.path().join("real"), at).unwrap();
        }),
        ("store that is a link", |_, at| {
            std::fs::rename(at.join("store.db"), at.join("real.db")).unwrap();
            symlink(at.join("real.db"), at.join("store.db")).unwrap();
        }),
        ("is not a folder", |_, at| {
            std::fs::remove_dir_all(at).unwrap();
            std::fs::write(at, "").unwrap();
        }),
        ("only be read", |_, at| mode(at, 0o500).unwrap()),
        ("is locked", |_, at| flags(at, libc::UF_IMMUTABLE)),
        ("could not be counted", |_, at| {
            std::fs::write(at.join("store.db"), "no store at all, but long enough").unwrap()
        }),
    ];
    for (why, spoil) in cases {
        let w = World::full();
        let at = w.dir.path().join("floor");
        spoil(&w, &at);
        let p = w.places();
        // The damaged store is only found when it is read.
        let e = old::check(w.home(), &p).err().unwrap_or_else(|| {
            assert_eq!(why, "could not be counted");
            let stores: Vec<_> = p.iter().map(Place::store).collect();
            let e = old::prepare(w.home(), &p, None, &w.quiet(&stores)).unwrap_err();
            // The user reads this instead of having joined.
            let place = p[2].folder.display().to_string();
            for part in [
                "floor",
                "damaged",
                "Nothing was changed",
                "Time Machine",
                &place,
            ] {
                assert!(e.contains(part), "{part}: {e}");
            }
            e
        });
        assert!(e.contains(why) && e.contains("floor"), "{why}: {e}");
        let left = std::fs::read_dir(w.home().join("old-records"));
        assert_eq!(left.map_or(0, Iterator::count), 0, "{why}");
        assert!(!w.home().join("old-records.counting").exists());
        if why == "is locked" {
            flags(&at, 0);
        }
    }
}

fn flags(at: &Path, to: u32) {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(at.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::chflags(name.as_ptr(), to) }, 0);
}

#[test]
fn records_that_are_somewhere_else_are_named_and_not_left_behind() {
    let mut w = World::full();
    let own = w.dir.path().join("floor/store.db").into_os_string();
    let set = |to: std::ffi::OsString| {
        let r = old::places(&w.config, |v| (v == "floor_DB").then(|| to.clone()));
        r.map(|p| p.len())
    };
    assert_eq!((set(own), set("".into())), (Ok(4), Ok(4)));
    let e = set("/elsewhere/f.db".into()).unwrap_err();
    assert!(
        e.contains("floor_DB") && e.contains("/elsewhere/f.db"),
        "{e}"
    );
    let shared = [
        w.dir.path().join("f.db"),
        w.home().join("f.db"),
        w.dir.path().join("review-desk/f.db"),
        w.dir.path().join("review-desk/in/f.db"),
        millryte::env::home().join("f.db"),
    ];
    for at in shared {
        w.config.tools[2].store.as_mut().unwrap().path = at.clone();
        let e = old::places(&w.config, |_| None).unwrap_err();
        assert!(e.contains("not a folder of its own"), "{at:?}: {e}");
    }
}

#[test]
fn a_name_in_mac_json_leads_nowhere_else() {
    let at = Path::new("/m");
    for wrong in ["", ".", "..", "../x", "a/b", "/etc"] {
        assert!(old::folder(at, wrong).is_err(), "{wrong}");
    }
    assert_eq!(old::folder(at, "x").unwrap(), Path::new("/m/old-records/x"));
}

/// As they were, and a tool can write there again.
fn is_back(w: &World, before: &BTreeMap<PathBuf, Vec<u8>>) {
    assert_eq!(&w.files(w.dir.path()), before);
    for t in TOOLS {
        let at = w.dir.path().join(t);
        if at.exists() {
            assert_eq!(at.metadata().unwrap().mode() & 0o700, 0o700, "{t}");
        }
    }
}

#[test]
fn every_file_comes_back_and_nothing_of_ours_stays() {
    // With all the tools, and on a Mac that had only some of them.
    for left in [&TOOLS[..], &TOOLS[..2], &[]] {
        let w = World::full();
        for t in TOOLS.iter().filter(|t| !left.contains(t)) {
            std::fs::remove_dir_all(w.dir.path().join(t)).unwrap();
        }
        let before = w.files(w.dir.path());
        let (_, archive) = w.prepare();
        w.put_aside(&archive).unwrap();
        w.put_back(&archive).unwrap();
        is_back(&w, &before);
        for t in TOOLS {
            assert_eq!(w.dir.path().join(t).exists(), left.contains(&t), "{t}");
        }
        // Again, as after an error that came late.
        w.put_back(&archive).unwrap();
        is_back(&w, &before);
        old::clear_unused(w.home(), None).unwrap();
        assert!(!archive.exists(), "it holds only placeholders");
    }
}

/// `mac.json` still says that this Mac has joined: whatever is back already is set aside again, and after that all of it can come back.
#[test]
fn stopped_on_the_way_back_all_are_set_aside_again() {
    for done in 0..=4 {
        for left in [4, 2] {
            let w = World::full();
            for t in &TOOLS[left..] {
                std::fs::remove_dir_all(w.dir.path().join(t)).unwrap();
            }
            let before = w.files(w.dir.path());
            let (name, archive) = w.prepare();
            let first = w.put_aside(&archive).unwrap().set_aside();
            assert!(first.is_some());
            // Only the first ones.
            let some = &w.places()[..done];
            let q = w.quiet(&old::stores(some, &archive));
            old::put_back(some, &archive, &q).unwrap();
            old::clear_unused(w.home(), Some(&name)).unwrap();
            let again = w.put_aside(&archive).unwrap();
            assert!(again.finished);
            assert_eq!(again.set_aside(), first, "the day is still the first one");
            is_aside(&w, &archive, &before);
            w.put_back(&archive).unwrap();
            is_back(&w, &before);
        }
    }
}

#[test]
fn what_is_in_the_way_is_said_before_any_folder_comes_back() {
    let w = World::full();
    let (_, archive) = w.prepare();
    w.put_aside(&archive).unwrap();
    let floor = w.dir.path().join("floor");
    let everything = || (w.files(w.dir.path()), w.files(&archive));
    let delete = |at: &Path| {
        mode(at, 0o700).unwrap();
        std::fs::remove_dir_all(at).unwrap();
    };

    // A tool has made new records after the placeholder was deleted.
    delete(&floor);
    std::fs::create_dir(&floor).unwrap();
    fill(&floor.join("store.db"), 1);
    let before = everything();
    let e = w.put_back(&archive).unwrap_err();
    assert!(e.contains("new records") && e.contains("floor"), "{e}");
    assert_eq!(everything(), before);

    // The user has moved the new ones away, and the placeholder is gone.
    delete(&floor);
    std::fs::rename(archive.join("floor"), w.dir.path().join("moved")).unwrap();
    std::fs::create_dir(&floor).unwrap();
    std::fs::write(floor.join("Where these records are.txt"), "").unwrap();
    let before = everything();
    let e = w.put_back(&archive).unwrap_err();
    assert!(e.contains("are not in") && e.contains("floor"), "{e}");
    assert_eq!(everything(), before, "the others did not move either");

    // As the text says: put back into the archive.
    std::fs::rename(w.dir.path().join("moved"), archive.join("floor")).unwrap();
    w.put_back(&archive).unwrap();
    assert_eq!(w.files(w.dir.path()).len(), 9);
}

/// Somebody has put a link into the old place. What it leads to is not ours.
#[test]
fn a_link_in_the_old_place_is_never_followed() {
    let w = World::full();
    let (_, archive) = w.prepare();
    w.put_aside(&archive).unwrap();
    let (floor, other) = (w.dir.path().join("floor"), w.dir.path().join("other"));
    mode(&floor, 0o700).unwrap();
    std::fs::rename(&floor, &other).unwrap();
    mode(&other, 0o750).unwrap();
    symlink(&other, &floor).unwrap();
    assert!(w.put_aside(&archive).is_err());
    assert!(w.put_back(&archive).is_err());
    assert_eq!(other.metadata().unwrap().mode() & 0o777, 0o750);
    assert!(archive.join("floor/store.db").exists());
}

// ---------------------------------------------------------------- the backup before they come back

/// As if Millryte had been updated since. `None`: an archive that does not say who made it.
fn made_by(archive: &Path, version: Option<&str>) {
    let at = archive.join("about.json");
    let mut a: serde_json::Value = serde_json::from_slice(&std::fs::read(&at).unwrap()).unwrap();
    assert_eq!(a["millryte"], millryte::version());
    match version {
        Some(v) => a["millryte"] = v.into(),
        None => drop(a.as_object_mut().unwrap().remove("millryte")),
    }
    std::fs::write(&at, a.to_string()).unwrap();
}

fn rows(store: &Path) -> i64 {
    let c = Connection::open(store).unwrap();
    c.query_row("SELECT count(*) FROM a", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn after_an_update_the_records_are_backed_up_and_stay_as_they_are() {
    for version in [Some("0.1.0"), None] {
        let w = World::full();
        std::fs::remove_dir_all(w.dir.path().join("rulebook")).unwrap();
        let (_, archive) = w.prepare();
        w.put_aside(&archive).unwrap();
        // The same Millryte: its tools change nothing.
        assert_eq!(w.back_up(&archive), Ok(None));
        assert!(!w.home().join("backups").exists());

        made_by(&archive, version);
        let before = w.files(&archive);
        let first = w.back_up(&archive).unwrap().unwrap();
        // Not even a file of SQLite's own beside a store.
        assert_eq!(w.files(&archive), before);
        assert!(!w.home().join("old-records.counting").exists());
        // Again, as after a leaving that failed later. It takes the first one's place.
        let made = w.back_up(&archive).unwrap().unwrap();
        assert_ne!(made, first);
        assert_eq!(w.backups(), [&*made]);
        for (tool, n) in [("drafting-desk", 3), ("review-desk", 5), ("floor", 5)] {
            let at = made.join(format!("{tool}.db"));
            assert_eq!(rows(&at), n, "{tool}: also what is only in the log");
            assert_eq!(at.metadata().unwrap().mode() & 0o777, 0o600);
            assert_eq!(store::before_leaving(w.home(), tool), Some(at));
        }
        assert!(!made.join("rulebook.db").exists());
        assert_eq!(store::before_leaving(w.home(), "rulebook"), None);
        w.put_back(&archive).unwrap();
        assert_eq!(rows(&w.dir.path().join("review-desk/store.db")), 5);
    }
}

#[test]
fn a_backup_that_a_tool_may_still_need_outlives_those_of_updates() {
    let w = World::full();
    let (_, archive) = w.prepare();
    w.put_aside(&archive).unwrap();
    made_by(&archive, Some("0.1.0"));
    let made = w.back_up(&archive).unwrap().unwrap();
    w.put_back(&archive).unwrap();
    let floor = w.dir.path().join("floor/store.db");
    let q = w.quiet(std::slice::from_ref(&floor));
    let updates = || {
        for i in 0..6 {
            let stores = [("floor".to_owned(), floor.clone())];
            store::back_up(w.home(), &format!("update-{i}"), &stores, &q).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    };
    updates();
    assert_eq!(w.backups().len(), 6);
    // Three have run, and one has not.
    for t in &TOOLS[1..] {
        std::fs::remove_file(made.join(format!("{t}.not-started"))).unwrap();
        assert_eq!(store::before_leaving(w.home(), t), None);
    }
    updates();
    assert!(made.exists());
    // Nobody is sent to a file that is gone.
    let at = made.join("drafting-desk.db");
    assert_eq!(store::before_leaving(w.home(), TOOLS[0]), Some(at.clone()));
    std::fs::remove_file(at).unwrap();
    assert_eq!(store::before_leaving(w.home(), TOOLS[0]), None);
    std::fs::remove_file(made.join("drafting-desk.not-started")).unwrap();
    updates();
    assert!(!made.exists());
    assert_eq!(w.backups().len(), 5);
}

#[test]
fn without_a_backup_nothing_has_changed_and_the_text_says_what_helps() {
    let w = World::full();
    let (_, archive) = w.prepare();
    w.put_aside(&archive).unwrap();
    made_by(&archive, Some("0.1.0"));
    let whole = w.files(&archive);
    let refused = |want: &[&str]| {
        let before = (w.files(&archive), w.files(w.dir.path()));
        let e = w.back_up(&archive).unwrap_err();
        for part in want {
            assert!(e.contains(part), "{part}: {e}");
        }
        assert!(e.contains("This Mac is still joined, and nothing was changed"));
        assert_eq!((w.files(&archive), w.files(w.dir.path())), before);
        assert!(!w.home().join("old-records.counting").exists());
    };

    std::fs::write(w.home().join("backups"), "in the way").unwrap();
    refused(&["could not be made: ", "Try again in a minute"]);
    std::fs::remove_file(w.home().join("backups")).unwrap();

    // The third one, so that the first two are copied already.
    let store = archive.join("floor/store.db");
    let folder = archive.join("floor");
    let mut bytes = whole[Path::new("floor/store.db")].clone();
    // Its first page is whole, so only the look at the copy finds it.
    bytes[4096..].fill(0x5a);
    for spoilt in [bytes, b"no store at all, but long enough".to_vec()] {
        std::fs::write(&store, spoilt).unwrap();
        let place = format!("Move the folder {} to", folder.display());
        refused(&["the records of floor are damaged", "Time Machine", &place]);
        assert_eq!(w.backups(), [] as [PathBuf; 0], "half a backup stays");
    }
}

/// The log beside a damaged store belongs to that one, and would spoil a whole copy that is put beside it.
#[test]
fn what_the_text_says_about_a_damaged_store_helps_also_with_a_log_beside_it() {
    for empty in [false, true] {
        let w = World::full();
        // The one with rows only in the log, so its copy has a log of its own.
        let kept = w.dir.path().join("kept");
        std::fs::create_dir(&kept).unwrap();
        for f in ["store.db", "store.db-wal"] {
            std::fs::copy(w.dir.path().join("review-desk").join(f), kept.join(f)).unwrap();
        }
        let (_, archive) = w.prepare();
        w.put_aside(&archive).unwrap();
        made_by(&archive, Some("0.1.0"));
        let folder = archive.join("review-desk");
        std::fs::write(folder.join("store.db"), "no store at all, but long enough").unwrap();
        assert!(folder.join("store.db-wal").exists());
        let e = w.back_up(&archive).unwrap_err();
        assert!(e.contains("the records of review-desk are damaged"), "{e}");

        std::fs::rename(&folder, w.dir.path().join("moved")).unwrap();
        if empty {
            std::fs::create_dir(&folder).unwrap();
        } else {
            std::fs::rename(&kept, &folder).unwrap();
        }
        let made = w.back_up(&archive).unwrap().unwrap();
        assert_eq!(made.join("review-desk.db").exists(), !empty);
        w.put_back(&archive).unwrap();
        old::clear_unused(w.home(), None).unwrap();
        assert!(!archive.exists());
        let store = w.dir.path().join("review-desk/store.db");
        assert_eq!(store.exists(), !empty);
        if !empty {
            assert_eq!((rows(&made.join("review-desk.db")), rows(&store)), (5, 5));
        }
        assert!(w.dir.path().join("moved/store.db-wal").exists());
    }
}

/// The new one is whole, so this Mac can leave.
#[test]
fn an_old_backup_that_cannot_be_deleted_keeps_nobody_from_leaving() {
    let w = World::full();
    let (_, archive) = w.prepare();
    w.put_aside(&archive).unwrap();
    made_by(&archive, None);
    let first = w.back_up(&archive).unwrap().unwrap();
    mode(&first, 0o500).unwrap();
    let made = w.back_up(&archive);
    mode(&first, 0o700).unwrap();
    let made = made.unwrap().unwrap();
    assert_eq!(w.backups(), [first, made]);
}

#[test]
fn nothing_is_copied_if_the_records_cannot_come_back_anyway() {
    let w = World::full();
    let (_, archive) = w.prepare();
    w.put_aside(&archive).unwrap();
    made_by(&archive, Some("0.1.0"));
    let floor = w.dir.path().join("floor");
    mode(&floor, 0o700).unwrap();
    fill(&floor.join("store.db"), 1);
    let e = w.back_up(&archive).unwrap_err();
    assert!(e.contains("new records") && e.contains("floor"), "{e}");
    assert_eq!(w.backups(), [] as [PathBuf; 0]);
}

// ---------------------------------------------------------------- DEV-2128

/// Whoever calls it has looked, too. Here it has not.
#[test]
fn no_folder_moves_before_somebody_has_looked_who_has_the_stores_open() {
    let w = World::full();
    let before = w.files(w.dir.path());
    let (_, archive) = w.prepare();
    let p = w.places();
    let some = w.quiet(&[p[0].store()]);
    let e = old::put_aside(w.home(), &p, &archive, &some).unwrap_err();
    assert!(e.contains("nobody looked who has"), "{e}");
    assert_eq!(w.files(w.dir.path()), before);
    w.put_aside(&archive).unwrap();
    let e = old::put_back(&p, &archive, &some).unwrap_err();
    assert!(e.contains("nobody looked who has"), "{e}");
    made_by(&archive, None);
    let e = old::back_up(w.home(), &p, &archive, &some).unwrap_err();
    assert!(e.contains("nobody looked who has"), "{e}");
    is_aside(&w, &archive, &before);
}

/// The user may open the archive. That is no loss, and nobody is told of one.
#[test]
fn records_that_were_compared_once_are_not_compared_again() {
    let w = World::full();
    let (_, archive) = w.prepare();
    let a = w.put_aside(&archive).unwrap();
    let c = Connection::open(archive.join("floor/store.db")).unwrap();
    c.execute("INSERT INTO a VALUES (7)", []).unwrap();
    drop(c);
    // There is something to do again.
    let floor = w.dir.path().join("floor");
    mode(&floor, 0o700).unwrap();
    assert!(!old::is_finished(&a, &w.places(), &archive));
    assert_eq!(w.put_aside(&archive).unwrap(), a);
    assert_eq!(floor.metadata().unwrap().mode() & 0o777, 0o500);
}

// ---------------------------------------------------------------- DEV-2006: records that move to another Mac

fn moved(archive: &Path) {
    let at = archive.join("about.json");
    let mut a: serde_json::Value = serde_json::from_slice(&std::fs::read(&at).unwrap()).unwrap();
    a["moved"] = serde_json::json!({ "mac": "a", "id": "b", "to": "Studio" });
    std::fs::write(&at, a.to_string()).unwrap();
}

/// `mac.json` is lost, or an older one is back. Whoever follows the advice for a joined Mac then has the records on two Macs.
#[test]
fn nobody_is_told_to_put_records_back_that_have_moved() {
    let w = World::full();
    // One tool had none. "Delete that folder" would let it begin with none here.
    std::fs::remove_dir_all(w.dir.path().join(TOOLS[1])).unwrap();
    let (_, archive) = w.prepare();
    w.put_aside(&archive).unwrap();
    let says = |w: &World, n: usize| old::left_behind(w.home(), &w.config.tools[n]).unwrap();
    let n = |t: &str| w.config.tools.iter().position(|c| c.name == t).unwrap();
    let (had, none) = (n(TOOLS[0]), n(TOOLS[1]));
    // As before, for a Mac that only joined another one.
    assert!(says(&w, had).contains("To use them here, put that folder in the place of"));
    assert!(says(&w, none).contains("Delete that folder"));

    moved(&archive);
    let silent = |e: &str| {
        for advice in ["put that folder", "Delete that folder", "docs/app.md"] {
            assert!(!e.contains(advice), "{e}");
        }
    };
    for t in [had, none] {
        let e = says(&w, t);
        assert!(
            e.contains("moved to Studio") && e.contains("do not put it back"),
            "{e}"
        );
        silent(&e);
    }
    // Also if a later archive, of another time, has no mark.
    let later = w.home().join("old-records/99991231T000000.000Z");
    std::fs::create_dir(&later).unwrap();
    std::fs::copy(archive.join("about.json"), later.join("about.json")).unwrap();
    made_plain(&later);
    silent(&says(&w, had));
    std::fs::remove_dir_all(&later).unwrap();

    // Nobody can read it: no advice either.
    std::fs::write(archive.join("about.json"), "{").unwrap();
    for t in [had, none] {
        let e = says(&w, t);
        assert!(e.contains("cannot tell") && e.contains("about.json"), "{e}");
        silent(&e);
    }
}

fn made_plain(archive: &Path) {
    let at = archive.join("about.json");
    let mut a: serde_json::Value = serde_json::from_slice(&std::fs::read(&at).unwrap()).unwrap();
    a.as_object_mut().unwrap().remove("moved");
    std::fs::write(&at, a.to_string()).unwrap();
}

#[test]
fn a_mac_cannot_leave_with_records_that_have_moved() {
    let w = World::full();
    let before = w.files(w.dir.path());
    let (_, archive) = w.prepare();
    w.put_aside(&archive).unwrap();
    // It would need a backup first. None is made for nothing.
    made_by(&archive, Some("0.1.0"));
    moved(&archive);
    let e = old::may_come_back(w.home(), &archive).unwrap_err();
    assert!(
        e.contains("moved to Studio") && e.contains("not put back"),
        "{e}"
    );
    is_aside(&w, &archive, &before);
    // The mark survives what else is written into the file, and without it all is as before.
    assert_eq!(old::about(&archive).unwrap().moved.unwrap().to, "Studio");
    made_plain(&archive);
    old::may_come_back(w.home(), &archive).unwrap();

    // Nobody can read it. That stops a Mac only where records have ever moved.
    let at = archive.join("about.json");
    let good = std::fs::read(&at).unwrap();
    std::fs::write(&at, "{").unwrap();
    old::may_come_back(w.home(), &archive).unwrap();
    let moves = w.home().join("moves.json");
    std::fs::write(&moves, "{").unwrap();
    let e = old::may_come_back(w.home(), &archive).unwrap_err();
    assert!(e.contains("cannot tell"), "{e}");
    std::fs::remove_file(moves).unwrap();
    std::fs::write(at, good).unwrap();
    w.put_back(&archive).unwrap();
}
