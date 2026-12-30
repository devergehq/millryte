//! Updates as far as they cannot change anything real, with the stand-in as every tool, on throwaway stores and free
//! ports.

mod budget;
mod quit;

use budget::Budget;
use millryte::config::{Config, StorePlace, Timing, ToolConfig};
use millryte::status::State;
use millryte::supervisor::{Act, Supervisor};
use millryte::update::hold::hold;
use millryte::update::journal::{self, Change, Commands, Owner, Pen};
use millryte::update::lock::{Alone, Lock};
use millryte::update::look::{Looker, NotQuiet, Program, LIMIT};
use millryte::update::store::{self, Problem};
use millryte::update::trial::{self, Attempt, Tried};
use millryte::update::{words, CalledOff, Patience};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const S: fn(u64) -> Duration = Duration::from_secs;
const HELPER: &str = env!("CARGO_BIN_EXE_millryte");

fn free() -> u16 {
    loop {
        let a = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = a.local_addr().unwrap().port();
        if TcpListener::bind((Ipv6Addr::LOCALHOST, port)).is_ok() {
            return port;
        }
    }
}

fn soon(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + S(60);
    while !f() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A store as the tools make it, with some notes.
fn make_store(at: &Path, version: i64, notes: usize) {
    let c = Connection::open(at).unwrap();
    c.execute_batch(&format!(
        "PRAGMA journal_mode=WAL; CREATE TABLE notes(text TEXT); PRAGMA user_version={version};"
    ))
    .unwrap();
    for i in 0..notes {
        c.execute("INSERT INTO notes VALUES (?)", [format!("note {i}")])
            .unwrap();
    }
}

fn notes(at: &Path) -> Vec<String> {
    let c = Connection::open(at).unwrap();
    let mut q = c.prepare("SELECT text FROM notes ORDER BY rowid").unwrap();
    let all = q.query_map([], |r| r.get(0)).unwrap();
    all.map(Result::unwrap).collect()
}

fn beside(p: &Path, end: &str) -> PathBuf {
    let mut p = p.to_owned().into_os_string();
    p.push(end);
    p.into()
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

/// A script in place of `millryte store-holders`.
fn fake(dir: &Path, body: &str) -> PathBuf {
    let f = dir.join("asker");
    std::fs::write(
        &f,
        format!("#!/bin/sh\n[ \"$1\" = warm ] && exit\n{body}\n"),
    )
    .unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
    // macOS scans a new program before its first start, which takes seconds on a busy Mac.
    assert!(Command::new(&f).arg("warm").status().unwrap().success());
    f
}

/// A process that starts at the same moment has a copy of every open file until it becomes its own program. So a lock that
/// was closed can be held a moment longer.
#[track_caller]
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

// ---------------------------------------------------------------- who has a store open

#[test]
fn a_program_with_a_store_open_is_found_and_apples_own_programs_stop_nothing() {
    let d = tempfile::tempdir().unwrap();
    let _budget = Budget::take(2);
    let (a, b) = (d.path().join("a.db"), d.path().join("b.db"));
    make_store(&a, 1, 1);
    make_store(&b, 1, 1);
    let stores = [a.clone(), b.clone()];
    let l = Looker::new(Path::new(HELPER));
    let me = std::process::id() as i32;
    // Every program of this Mac is asked about, and none may count as "no answer".
    let look = |stores: &[PathBuf]| {
        let all = l.who(stores, S(60)).unwrap();
        all.into_iter()
            .map(|(p, s)| {
                assert!(!p.name.is_empty());
                (p.pid, s)
            })
            .collect::<Vec<_>>()
    };
    // A program that another test is starting has a copy of every open file until its own code runs. So one more can be found
    // for a moment, and rightly. The app looks again, too.
    let finds = |stores: &[PathBuf], want: &[(i32, PathBuf)], what: &str| {
        let end = Instant::now() + S(20);
        loop {
            let found = look(stores);
            if found == want {
                return;
            }
            assert!(Instant::now() < end, "{what}: {found:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    finds(&stores, &[], "nobody");
    let open = File::open(&b).unwrap();
    finds(&stores, &[(me, b.clone())], "the store");
    drop(open);
    for end in ["-wal", "-shm"] {
        let open = File::create(beside(&a, end)).unwrap();
        finds(&stores, &[(me, a.clone())], end);
        drop(open);
        std::fs::remove_file(beside(&a, end)).unwrap();
    }
    // SQLite puts them beside the file, and not beside a link to it.
    let link = d.path().join("link.db");
    std::os::unix::fs::symlink(&a, &link).unwrap();
    let open = File::create(beside(&a, "-wal")).unwrap();
    finds(std::slice::from_ref(&link), &[(me, link.clone())], "a link");
    drop(open);
}

#[test]
fn no_answer_is_never_taken_for_nobody() {
    let d = tempfile::tempdir().unwrap();
    let _budget = Budget::take(2);
    let lock = alone(d.path());
    let look = |body: &str, limit| {
        let l = Looker::new(&fake(d.path(), body));
        let t = Instant::now();
        let r = l.look(&lock, &["/s".into()], limit).map(|_| ());
        assert!(t.elapsed() < limit + S(10));
        r
    };
    let who = Program {
        pid: 812,
        name: "stuck one".into(),
    };
    let asks = "echo ask 811; echo name 811 fine; echo ask 812; echo name 812 stuck one";
    let named = Err(NotQuiet::NoAnswer(Some(who.clone())));
    // It hangs, or ends before its last word, well or badly.
    assert_eq!(look(&format!("{asks}; exec sleep 60"), S(3)), named);
    assert_eq!(look(asks, S(30)), named);
    assert_eq!(look(&format!("{asks}; exit 1"), S(30)), named);
    assert_eq!(look("exec sleep 60", S(1)), Err(NotQuiet::NoAnswer(None)));
    assert_eq!(look("echo what", S(30)), Err(NotQuiet::NoAnswer(None)));
    let open = "echo ask 812; echo name 812 stuck one; echo open 812 0; echo end";
    assert_eq!(
        look(open, S(30)),
        Err(NotQuiet::Open(vec![(who, "/s".into())]))
    );
    assert_eq!(look(&format!("{asks}; echo end"), S(30)), Ok(()));
}

#[test]
fn one_that_did_not_answer_is_ended_and_does_not_get_the_lock() {
    let d = tempfile::tempdir().unwrap();
    let _budget = Budget::take(2);
    let pid = d.path().join("pid");
    let body = format!("echo $$ > '{}'; echo ask 1; exec sleep 60", pid.display());
    let lock = alone(d.path());
    let l = Looker::new(&fake(d.path(), &body));
    assert!(l.look(&lock, &[], S(5)).is_err());
    let pid: i32 = std::fs::read_to_string(&pid)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    soon("it has ended", || unsafe { libc::kill(pid, 0) } != 0);
    // The next look is free to start.
    std::fs::write(d.path().join("asker"), "#!/bin/sh\necho end\n").unwrap();
    soon("the next one answers", || l.look(&lock, &[], S(20)).is_ok());

    // While one hangs, letting go of the lock is enough for the others.
    std::fs::write(d.path().join("asker"), "#!/bin/sh\nexec sleep 60\n").unwrap();
    std::thread::scope(|s| {
        s.spawn(|| l.who(&[], S(8)));
        std::thread::sleep(S(1));
        drop(lock);
        // A program that another test is starting can hold a copy for a moment. Well before the one that hangs is ended.
        let end = Instant::now() + S(4);
        while !Lock::open(d.path()).unwrap().try_shared() {
            assert!(Instant::now() < end, "the one that hangs has the lock");
            std::thread::sleep(Duration::from_millis(20));
        }
    });
}

// ---------------------------------------------------------------- stores

#[test]
fn a_copy_is_whole_private_and_leaves_the_store_as_it_was() {
    let d = tempfile::tempdir().unwrap();
    let _budget = Budget::take(2);
    let (s, to) = (d.path().join("s.db"), d.path().join("copy.db"));
    make_store(&s, 4, 50);
    // In use, with rows that are only in the -wal.
    let c = Connection::open(&s).unwrap();
    c.execute_batch("PRAGMA wal_autocheckpoint=0; INSERT INTO notes VALUES ('late');")
        .unwrap();
    let bytes = || {
        (
            std::fs::read(&s).unwrap(),
            std::fs::read(beside(&s, "-wal")).unwrap(),
        )
    };
    let before = bytes();
    assert!(!before.1.is_empty());
    let (version, size) = store::about(&s).unwrap();
    assert!(version == 4 && size > 0);
    store::copy(&s, &to).unwrap();
    assert_eq!(bytes(), before);
    drop(c);
    assert_eq!(notes(&to), notes(&s));
    assert_eq!(notes(&to).last().unwrap(), "late");
    assert_eq!((store::about(&to).unwrap().0, mode(&to)), (4, 0o600));
    assert!(store::copy(&s, &to).is_err(), "never over another file");
}

/// A write that was cut off in a store that is not in WAL mode: the state on the disk, with the writer gone.
fn cut_off(dir: &Path, at: &Path) -> usize {
    let live = dir.join("live.db");
    let c = Connection::open(&live).unwrap();
    c.execute_batch(
        "PRAGMA journal_mode=DELETE; CREATE TABLE notes(text TEXT); PRAGMA user_version=3;
         INSERT INTO notes VALUES ('whole');
         PRAGMA cache_size=5; PRAGMA cache_spill=5; BEGIN;",
    )
    .unwrap();
    for _ in 0..2000 {
        c.execute("INSERT INTO notes VALUES (?)", ["half".repeat(100)])
            .unwrap();
    }
    std::fs::copy(&live, at).unwrap();
    std::fs::copy(beside(&live, "-journal"), beside(at, "-journal")).unwrap();
    1
}

#[test]
fn a_store_that_needs_recovery_is_only_touched_when_nobody_else_can() {
    let d = tempfile::tempdir().unwrap();
    let _budget = Budget::take(2);
    let s = d.path().join("s.db");
    let whole = cut_off(d.path(), &s);
    let before = std::fs::read(&s).unwrap();
    assert_eq!(store::about(&s), Err(Problem::NeedsRecovery));
    let to = d.path().join("copy.db");
    assert_eq!(store::copy(&s, &to), Err(Problem::NeedsRecovery));
    assert!(std::fs::read(&s).unwrap() == before && beside(&s, "-journal").exists());

    let lock = alone(d.path());
    let l = Looker::new(Path::new(HELPER));
    let quiet = l.look(&lock, std::slice::from_ref(&s), S(60)).unwrap();
    let at = store::back_up(d.path(), "a", &[("floor".into(), s.clone())], &quiet).unwrap();
    assert_eq!(notes(&at.join("floor.db")).len(), whole);
}

#[test]
fn the_last_five_backups_are_kept_for_the_user_only() {
    let d = tempfile::tempdir().unwrap();
    let _budget = Budget::take(2);
    let home = d.path();
    let (s, other) = (home.join("s.db"), home.join("other.db"));
    make_store(&s, 4, 0);
    make_store(&other, 1, 0);
    let lock = alone(home);
    let l = Looker::new(Path::new(HELPER));
    let stores = [("floor".to_string(), s.clone())];
    let quiet = l.look(&lock, std::slice::from_ref(&s), S(60)).unwrap();
    let all = home.join("backups");
    // One that was cut off, and one from a clock that was ahead.
    std::fs::create_dir_all(all.join("20200101T000000.000Z-x.part")).unwrap();
    std::fs::create_dir_all(all.join("29990101T000000.000Z-x")).unwrap();
    let mut made = vec![];
    for i in 0..7 {
        let c = Connection::open(&s).unwrap();
        c.execute("INSERT INTO notes VALUES (?)", [i.to_string()])
            .unwrap();
        drop(c);
        made.push(store::back_up(home, "1.2.0-to-1.3.0", &stores, &quiet).unwrap());
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut left: Vec<_> = std::fs::read_dir(&all)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    left.sort();
    assert_eq!(left.len(), 5);
    assert_eq!(left[..4], made[3..]);
    for (i, p) in made[3..].iter().enumerate() {
        assert_eq!(notes(&p.join("floor.db")).len(), 4 + i);
    }
    let last = made.last().unwrap();
    assert_eq!((mode(&all), mode(last)), (0o700, 0o700));
    assert_eq!(mode(&last.join("floor.db")), 0o600);

    // The backup of a version that was kept after a failed check outlives them, until an update has passed.
    let more = || {
        for i in 0..6 {
            store::back_up(home, &format!("later-{i}"), &stores, &quiet).unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        std::fs::read_dir(&all).unwrap().count()
    };
    store::back_up(home, "failed", &stores, &quiet).unwrap();
    store::protect(home, "failed").unwrap();
    assert_eq!(more(), 6);
    assert!(store::backup_of(home, "failed").is_ok());
    store::protect_no_longer(home);
    assert_eq!(more(), 5);
    assert!(store::backup_of(home, "failed").is_err());
    let last = &store::back_up(home, "last", &stores, &quiet).unwrap();

    // Nobody looked who has this one open.
    let not = [("rulebook".to_string(), other.clone())];
    assert!(store::back_up(home, "x", &not, &quiet).is_err());
    let floor = last.join("floor.db");
    assert!(store::keep(&floor, &other, &quiet).is_err());
    let kept = store::keep(&floor, &stores[0].1, &quiet).unwrap();
    assert!(store::put_back(&floor, &other, &quiet, &kept).is_err());
    // Somebody looked, but nothing was kept of it.
    let both = [stores[0].1.clone(), other.clone()];
    let quiet = l.look(&lock, &both, S(60)).unwrap();
    let e = store::put_back(&floor, &other, &quiet, &kept).unwrap_err();
    assert!(e.to_string().starts_with("nothing was kept of"), "{e}");
    assert_eq!(store::about(&other).unwrap().0, 1);
}

#[test]
fn a_store_put_back_holds_what_the_backup_held_with_readers_connected() {
    for mode in ["WAL", "DELETE"] {
        let d = tempfile::tempdir().unwrap();
        let _budget = Budget::take(2);
        let s = d.path().join("s.db");
        make_store(&s, 4, 300);
        let set = Connection::open(&s).unwrap();
        set.query_row(&format!("PRAGMA journal_mode={mode}"), [], |_| Ok(()))
            .unwrap();
        drop(set);
        let had = notes(&s);
        let lock = alone(d.path());
        let l = Looker::new(Path::new(HELPER));
        let paths = [s.clone()];
        let quiet = l.look(&lock, &paths, S(60)).unwrap();
        let stores = [("floor".to_string(), s.clone())];
        let backup = store::back_up(d.path(), "x", &stores, &quiet).unwrap();
        let backup = backup.join("floor.db");
        let kept = std::fs::read(&backup).unwrap();

        // The new version upgrades it, and changes what was there.
        let c = Connection::open(&s).unwrap();
        c.execute_batch(
            "ALTER TABLE notes ADD COLUMN extra; UPDATE notes SET text='changed';
             CREATE TABLE more(x); INSERT INTO more VALUES (1); PRAGMA user_version=5;",
        )
        .unwrap();
        drop(c);
        let count = |c: &Connection| -> (i64, i64) {
            let n = c.query_row("SELECT count(*) FROM notes WHERE text='changed'", [], |r| {
                r.get(0)
            });
            let v = c.query_row("PRAGMA user_version", [], |r| r.get(0));
            (v.unwrap(), n.unwrap())
        };
        // One reader is idle. In WAL mode another is in the middle of reading; in the other mode that would hold it up.
        let idle = Connection::open(&s).unwrap();
        assert_eq!(count(&idle), (5, 300));
        let busy = Connection::open(&s).unwrap();
        if mode == "WAL" {
            busy.execute_batch("BEGIN").unwrap();
            assert_eq!(count(&busy), (5, 300));
        }
        let copy = store::keep(&backup, &s, &quiet).unwrap();
        store::put_back(&backup, &s, &quiet, &copy).unwrap();
        assert_eq!(count(&idle), (4, 0), "{mode}: a reader sees the old data");
        if mode == "WAL" {
            assert_eq!(count(&busy), (5, 300), "what it began with, whole");
            busy.execute_batch("COMMIT").unwrap();
            assert_eq!(count(&busy), (4, 0));
        }
        drop((idle, busy));
        assert_eq!(notes(&s), had);
        let more = Connection::open(&s).unwrap();
        assert!(more.prepare("SELECT * FROM more").is_err());
        drop(more);
        assert_eq!(std::fs::read(&backup).unwrap(), kept, "to be used again");
        assert_eq!(
            std::fs::read_dir(backup.parent().unwrap()).unwrap().count(),
            2
        );
        let copy = Connection::open(copy.at.unwrap()).unwrap();
        assert_eq!(count(&copy), (5, 300), "what was there is kept");
    }
}

/// What a bad version, or anything else, can have done to a store.
#[test]
fn a_store_that_sqlite_refuses_is_put_back_all_the_same() {
    use std::os::unix::fs::{FileExt, MetadataExt};
    let garbage = |f: &Path, at: u64, n: usize| {
        let f = std::fs::File::options().write(true).open(f).unwrap();
        f.write_all_at(&vec![0xA5; n], at).unwrap();
    };
    let beside = |s: &Path, end: &str| PathBuf::from(format!("{}{end}", s.display()));
    type Harm<'a> = (&'a str, &'a dyn Fn(&Path));
    let harms: [Harm; 12] = [
        ("nothing", &|_| {}),
        ("the header", &|s| garbage(s, 0, 100)),
        ("the first page", &|s| garbage(s, 100, 3996)),
        ("the middle", &|s| garbage(s, 8192, 4096)),
        ("cut in half", &|s| {
            let f = std::fs::File::options().write(true).open(s).unwrap();
            f.set_len(f.metadata().unwrap().len() / 2 + 100).unwrap();
        }),
        ("empty", &|s| std::fs::write(s, "").unwrap()),
        ("missing", &|s| std::fs::remove_file(s).unwrap()),
        ("missing, with its -wal", &|s| {
            std::fs::remove_file(s).unwrap();
            std::fs::write(beside(s, "-wal"), [0xA5; 5000]).unwrap();
        }),
        ("a -wal of garbage", &|s| {
            std::fs::write(beside(s, "-wal"), [0xA5; 5000]).unwrap()
        }),
        ("a bad header and a -wal that is whole", &|s| {
            let c = Connection::open(s).unwrap();
            c.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))
                .unwrap();
            c.execute_batch("UPDATE notes SET text='in the -wal'")
                .unwrap();
            let wal = std::fs::read(beside(s, "-wal")).unwrap();
            drop(c);
            std::fs::write(beside(s, "-wal"), wal).unwrap();
            garbage(s, 0, 100);
        }),
        ("a -journal of garbage and a bad header", &|s| {
            garbage(s, 0, 100);
            std::fs::write(beside(s, "-journal"), [0xA5; 5000]).unwrap()
        }),
        ("another page size", &|s| {
            let c = Connection::open(s).unwrap();
            let mode = |m: &str| {
                let q = format!("PRAGMA journal_mode={m}");
                c.query_row(&q, [], |r| r.get::<_, String>(0)).unwrap()
            };
            let was: String = c
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap();
            mode("DELETE");
            c.execute_batch("PRAGMA page_size=8192; VACUUM;").unwrap();
            mode(&was);
        }),
    ];
    for mode in ["WAL", "DELETE"] {
        for (what, harm) in &harms {
            let d = tempfile::tempdir().unwrap();
            let _budget = Budget::take(2);
            let s = d.path().join("s.db");
            make_store(&s, 4, 3000);
            let c = Connection::open(&s).unwrap();
            c.query_row(&format!("PRAGMA journal_mode={mode}"), [], |_| Ok(()))
                .unwrap();
            drop(c);
            let had = notes(&s);
            let lock = alone(d.path());
            let l = Looker::new(Path::new(HELPER));
            let paths = [s.clone()];
            let quiet = l.look(&lock, &paths, S(60)).unwrap();
            let stores = [("floor".to_string(), s.clone())];
            let folder = store::back_up(d.path(), "x", &stores, &quiet).unwrap();
            let backup = folder.join("floor.db");

            let c = Connection::open(&s).unwrap();
            c.execute_batch("UPDATE notes SET text='changed'; PRAGMA user_version=5;")
                .unwrap();
            drop(c);
            harm(&s);
            let before = std::fs::read(&s).ok();
            let ino = std::fs::metadata(&s).map(|m| m.ino()).ok();
            let kept = store::keep(&backup, &s, &quiet).unwrap();
            let something = before.as_ref().is_some_and(|b| !b.is_empty());
            assert_eq!(kept.at.is_some(), something, "{mode}, {what}");
            store::put_back(&backup, &s, &quiet, &kept)
                .unwrap_or_else(|e| panic!("{mode}, {what}: {e}"));

            assert_eq!(notes(&s), had, "{mode}, {what}");
            assert_eq!(store::about(&s).unwrap().0, 4);
            let c = Connection::open(&s).unwrap();
            let now: String = c
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap();
            assert!(now.eq_ignore_ascii_case(mode), "{mode}, {what}: {now}");
            drop(c);
            let m = std::fs::metadata(&s).unwrap();
            match ino {
                Some(i) => assert_eq!(m.ino(), i, "{mode}, {what}: never another file"),
                None => assert_eq!(m.permissions().mode() & 0o777, 0o600),
            }
            if ["the header", "the first page", "cut in half"].contains(what) {
                let copy = std::fs::read(kept.at.unwrap()).unwrap();
                assert_eq!(Some(copy), before, "{mode}, {what}: kept as it was");
            }
        }
    }
}

#[test]
fn a_copy_is_kept_only_when_there_is_something_new_in_it() {
    let d = tempfile::tempdir().unwrap();
    let _budget = Budget::take(2);
    let s = d.path().join("s.db");
    make_store(&s, 4, 300);
    let lock = alone(d.path());
    let l = Looker::new(Path::new(HELPER));
    let paths = [s.clone()];
    let quiet = l.look(&lock, &paths, S(60)).unwrap();
    let stores = [("floor".to_string(), s.clone())];
    let folder = store::back_up(d.path(), "x", &stores, &quiet).unwrap();
    let backup = folder.join("floor.db");
    let keep = || store::keep(&backup, &s, &quiet).unwrap();
    let write = |sql: &str| Connection::open(&s).unwrap().execute_batch(sql).unwrap();
    assert!(keep().at.is_none(), "the backup has it");

    write("UPDATE notes SET text='changed'; PRAGMA user_version=5;");
    let first = keep().at.unwrap();
    assert!(first.ends_with("floor.before-going-back-1.db"));
    let was = std::fs::read(&first).unwrap();
    // A helper that crashes each time, just before or just after the backup is back.
    for n in 0..10 {
        let kept = keep();
        assert!(kept.at.is_none(), "again, {n}");
        if n > 4 {
            store::put_back(&backup, &s, &quiet, &kept).unwrap();
        }
    }
    // Another program writes in between.
    write("INSERT INTO notes (text) VALUES ('from outside')");
    let second = keep().at.unwrap();
    assert!(second.ends_with("floor.before-going-back-2.db"));
    assert_eq!(std::fs::read(&first).unwrap(), was, "never overwritten");
    assert_eq!(notes(&second), notes(&s));
    let names = std::fs::read_dir(&folder).unwrap().count();
    assert_eq!(names, 3, "nothing else is left there");
}

#[test]
fn a_damaged_backup_leaves_the_store_alone() {
    let d = tempfile::tempdir().unwrap();
    let _budget = Budget::take(2);
    let s = d.path().join("s.db");
    make_store(&s, 4, 300);
    let lock = alone(d.path());
    let l = Looker::new(Path::new(HELPER));
    let paths = [s.clone()];
    let quiet = l.look(&lock, &paths, S(60)).unwrap();
    let stores = [("floor".to_string(), s.clone())];
    let backup = store::back_up(d.path(), "x", &stores, &quiet).unwrap();
    let backup = backup.join("floor.db");
    std::fs::write(&backup, [0xA5; 9000]).unwrap();
    let had = std::fs::read(&s).unwrap();
    let kept = store::keep(&backup, &s, &quiet).unwrap();
    let e = store::put_back(&backup, &s, &quiet, &kept).unwrap_err();
    assert!(matches!(e, Problem::NoBackup(_)), "{e:?}");
    assert_eq!(std::fs::read(&s).unwrap(), had);
}

#[test]
fn too_little_room_is_known_beforehand() {
    let d = tempfile::tempdir().unwrap();
    let _budget = Budget::take(2);
    assert_eq!(store::room(d.path(), 1), Ok(()));
    let e = store::room(d.path(), 1 << 60).unwrap_err();
    assert!(matches!(e, Problem::NoSpace { .. }));
    assert!(e.to_string().starts_with("the disk needs "), "{e}");
}

// ---------------------------------------------------------------- the trial and the hold

struct World {
    dir: tempfile::TempDir,
    now: Config,
    new: Config,
    patience: Patience,
    healthy: Vec<String>,
    agreed: Vec<String>,
    helper: PathBuf,
    /// Of made-up sessions. None, if a test makes none.
    records: PathBuf,
    _budget: Budget,
}

impl World {
    /// The Floor and the rulebook, each with a store of version 1. The words are for the new Floor.
    fn new(words: &str) -> World {
        let budget = Budget::take(3);
        let dir = tempfile::tempdir_in(budget::short()).unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let table = |words: &str| {
            let tool = |name: &str, words: &str| {
                let path = dir.path().join(format!("{name}.db"));
                ToolConfig {
                    name: name.into(),
                    title: name.into(),
                    port: free(),
                    program: env!("CARGO_BIN_EXE_stand-in").into(),
                    version: Some("0.0.1".into()),
                    env: BTreeMap::from([
                        ("STAND_IN".into(), words.into()),
                        ("STAND_IN_DB".into(), path.display().to_string()),
                    ]),
                    store: Some(StorePlace {
                        variable: "STAND_IN_DB".into(),
                        path,
                    }),
                }
            };
            Config {
                identifier: "test".into(),
                home: home.clone(),
                tools: vec![tool("floor", words), tool("rulebook", "")],
                real: false,
                helper: HELPER.into(),
            }
        };
        let (now, new) = (table(""), table(words));
        for t in &now.tools {
            make_store(&t.store_path().unwrap(), 1, 20);
        }
        World {
            now,
            new,
            dir,
            patience: Patience {
                hold: S(20),
                ..Patience::default()
            },
            healthy: vec![],
            agreed: vec![],
            helper: HELPER.into(),
            records: home.join("records"),
            _budget: budget,
        }
    }

    fn store(&self, i: usize) -> PathBuf {
        self.now.tools[i].store_path().unwrap()
    }

    fn try_it(&self) -> Result<Tried, CalledOff> {
        self.try_with(&|_| {})
    }

    fn try_with(&self, step: &(dyn Fn(&str) + Sync)) -> Result<Tried, CalledOff> {
        trial::run(&Attempt {
            now: &self.now,
            new: &self.new,
            from: "1.2.0",
            to: "1.3.0",
            healthy: &self.healthy,
            agreed: &self.agreed,
            patience: self.patience,
            step,
        })
    }

    /// Every file of the real stores, and what is in it. Not the `-shm`, which each reader changes.
    fn bytes(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let all = std::fs::read_dir(self.dir.path()).unwrap();
        all.map(|e| e.unwrap().path())
            .filter(|p| p.is_file() && !p.to_str().unwrap().ends_with("-shm"))
            .map(|p| (p.clone(), std::fs::read(p).unwrap()))
            .filter(|(p, b)| !(p.to_str().unwrap().ends_with("-wal") && b.is_empty()))
            .collect()
    }

    fn is_clean(&self) {
        let home = &self.now.home;
        assert!(!home.join("trial").exists(), "copies are left");
        assert_eq!(
            journal::read(home).unwrap().state,
            journal::State::None,
            "the journal is not clear"
        );
        // Not at the first look: see `alone`.
        alone(home).unlock();
    }

    fn supervisor(&self) -> Supervisor {
        let s = Supervisor::start(&self.now, Timing::default()).unwrap();
        self.all_run(&s);
        s
    }

    fn all_run(&self, s: &Supervisor) {
        soon("both tools run", || {
            s.status().tools.iter().all(|t| t.state == State::Running)
        });
    }
}

#[test]
fn a_good_version_passes_and_says_which_stores_change() {
    let w = World::new("");
    let before = w.bytes();
    let t = w.try_it().unwrap();
    assert!(t.changes.is_empty() && t.stores.is_empty());
    assert!(!w.now.home.join("trial").exists());
    assert_eq!(journal::commands(&w.now.home), Commands::Run(0));
    t.end();
    w.is_clean();

    let w = World::new("store=2");
    let t = w.try_it().unwrap();
    let want = Change {
        tool: "floor".into(),
        from: 1,
        to: 2,
    };
    assert_eq!(t.changes, [want]);
    assert_eq!(t.stores, [("floor".to_string(), w.store(0))]);
    t.end();
    assert_eq!(w.bytes().len(), before.len());
    assert_eq!(store::about(&w.store(0)).unwrap().0, 1);
    w.is_clean();
}

#[test]
fn a_bad_version_is_caught_on_the_copy_and_nothing_real_changes() {
    for (words, says) in [
        ("exit=1", "it ended with code 1"),
        ("store=0", "this store is version 1, and I read up to 0"),
        ("failing", "the store cannot be read"),
        ("half", "no answer"),
        ("deaf", "no answer"),
        ("store=2,loses", "it counts 19 notes, and there are 20"),
        ("forgets", "it no longer says how many notes there are"),
        ("store=2,loses,forgets", "it no longer says how many notes"),
        ("lies", "it says that its store is version 2, and it is 1"),
        ("real", "it is not in safe mode"),
        ("crash=0,slow=300", "as I was told to"),
    ] {
        let mut w = World::new(words);
        w.patience.first_answer = S(6);
        w.patience.health_wait = S(2);
        // The rows of a tool that runs are in the -wal.
        let c = Connection::open(w.store(0)).unwrap();
        c.execute_batch("PRAGMA wal_autocheckpoint=0; UPDATE notes SET text = text || '!';")
            .unwrap();
        let before = w.bytes();
        assert_eq!(before.len(), 3, "two stores and a -wal");
        match w.try_it() {
            Err(CalledOff::Bad { tool, why }) => {
                assert_eq!(tool, "floor", "{words}");
                assert!(why.contains(says), "{words}: {why}");
            }
            other => panic!("{words}: {other:?}"),
        }
        assert!(w.bytes() == before, "{words}: a real store has changed");
        w.is_clean();
    }
}

#[test]
fn a_wrong_or_missing_program_is_caught_too() {
    let mut w = World::new("");
    w.new.tools[0].version = Some("9.9.9".into());
    let e = w.try_it().unwrap_err().to_string();
    assert!(e.contains("version 0.0.1, not 9.9.9"), "{e}");
    w.new.tools[0].program = "/no/such/tool".into();
    let e = w.try_it().unwrap_err().to_string();
    assert!(e.contains("its program is missing"), "{e}");
    w.is_clean();
}

#[test]
fn what_is_not_the_new_versions_fault_is_not_blamed_on_it() {
    let later = |w: &World, says: &str| {
        let before = w.bytes();
        match w.try_it() {
            Err(CalledOff::Later(why)) => assert!(why.contains(says), "{why}"),
            other => panic!("{says}: {other:?}"),
        }
        assert!(w.bytes() == before);
        w.is_clean();
    };
    // The version there is now does not run on a copy, although it runs in the app. Then the copy may be to blame, and
    // neither a changed store nor a new version that fails there too is accepted.
    for words in ["store=2", "exit=1"] {
        let mut w = already_broken("exit=1", words);
        w.healthy = vec!["floor".into()];
        w.agreed = w.healthy.clone();
        later(&w, "the version you have now did not run");
    }

    // A store that cannot be copied.
    let w = World::new("");
    std::fs::write(
        w.store(0),
        "no store at all, but some other file".repeat(99),
    )
    .unwrap();
    later(&w, "The data of floor could not be copied");

    // A write was cut off.
    let w = World::new("");
    std::fs::remove_file(w.store(0)).unwrap();
    let other = tempfile::tempdir().unwrap();
    cut_off(other.path(), &w.store(0));
    later(&w, "needs recovery first");

    // The table names a store that a healthy tool cannot be using.
    let mut w = World::new("");
    w.healthy = vec!["floor".into()];
    let gone = w.dir.path().join("elsewhere.db");
    w.now.tools[0]
        .env
        .insert("STAND_IN_DB".into(), gone.display().to_string());
    later(&w, "there is no store at");
    // One that does not run may never have made one. It is tried on an empty one.
    w.healthy = vec![];
    w.try_it().unwrap().end();
    assert!(!gone.exists());
    w.is_clean();
}

/// The words for the Floor as it is now, and for the new one.
fn already_broken(now: &str, new: &str) -> World {
    let mut w = World::new(new);
    w.now.tools[0].env.insert("STAND_IN".into(), now.into());
    w.patience.first_answer = S(6);
    w.patience.health_wait = S(2);
    w
}

#[test]
fn a_tool_that_is_broken_already_does_not_stop_an_update() {
    for (now, new) in [
        ("exit=1", ""),
        // It runs, and only leaves a number out.
        ("failing", "forgets"),
        // It drops a row of the copy before it fails, and that is not held against the new version.
        ("loses,failing", ""),
        // The current one upgrades the copy before it fails. The new one gets another copy, or it could not read it.
        ("store=2,failing", ""),
    ] {
        let w = already_broken(now, new);
        let before = w.bytes();
        let t = w.try_it().unwrap_or_else(|e| panic!("{now}, {new}: {e}"));
        assert_eq!(t.unchecked, ["floor"], "{now}, {new}");
        assert!(t.changes.is_empty() && t.stores.is_empty(), "{now}, {new}");
        t.end();
        assert!(
            w.bytes() == before,
            "{now}, {new}: a real store has changed"
        );
        w.is_clean();
    }
    // Its program is not even there.
    let mut w = World::new("");
    w.now.tools[0].program = "/no/such/tool".into();
    let t = w.try_it().unwrap();
    assert_eq!(t.unchecked, ["floor"]);
    t.end();
}

#[test]
fn the_other_tools_are_still_tried_when_one_is_broken_already() {
    let mut w = already_broken("exit=1", "store=2");
    w.new.tools[1]
        .env
        .insert("STAND_IN".into(), "exit=1".into());
    match w.try_it() {
        Err(CalledOff::Bad { tool, .. }) => assert_eq!(tool, "rulebook"),
        other => panic!("nobody is asked about a version that is bad: {other:?}"),
    }
    w.is_clean();
}

#[test]
fn the_store_of_a_tool_that_is_broken_already_changes_only_if_the_user_says_so() {
    // Also if the new version upgrades the store and fails only then.
    for new in ["store=2", "store=2,failing"] {
        let mut w = already_broken("exit=1", new);
        let before = w.bytes();
        for agreed in [vec![], vec!["rulebook".to_string()]] {
            w.agreed = agreed;
            match w.try_it() {
                Err(CalledOff::Ask { tools, may }) => {
                    assert_eq!((&tools[..], may), (&["floor".into()][..], false), "{new}")
                }
                other => panic!("{new}: {other:?}"),
            }
            assert!(w.bytes() == before);
            w.is_clean();
        }
        w.agreed = vec!["floor".into()];
        let t = w.try_it().unwrap();
        // So it is backed up like any other.
        assert_eq!(t.stores, [("floor".to_string(), w.store(0))], "{new}");
        assert_eq!((t.changes[0].from, t.changes[0].to), (1, 2), "{new}");
        assert_eq!(t.unchecked, ["floor"]);
        t.end();
        assert!(w.bytes() == before);
        w.is_clean();
    }
}

#[test]
fn a_store_may_change_if_the_new_version_of_a_broken_tool_does_not_run_either() {
    for (now, new) in [("exit=1", "exit=1"), ("deaf", "failing")] {
        let mut w = already_broken(now, new);
        let before = w.bytes();
        match w.try_it() {
            Err(e @ CalledOff::Ask { .. }) => {
                let text = e.to_string();
                assert!(
                    text.contains("floor, and the new one may change how"),
                    "{text}"
                );
            }
            other => panic!("{now}, {new}: {other:?}"),
        }
        w.is_clean();
        w.agreed = vec!["floor".into()];
        let t = w.try_it().unwrap();
        assert_eq!(t.unchecked, ["floor"], "{now}, {new}");
        assert_eq!(t.stores, [("floor".to_string(), w.store(0))]);
        assert_eq!((t.changes[0].from, t.changes[0].to), (1, 1));
        t.end();
        assert!(w.bytes() == before, "{now}, {new}");
        w.is_clean();
    }
}

#[test]
fn nobody_is_asked_about_a_broken_tool_that_has_no_data() {
    for new in ["exit=1", "store=2", "store=2,failing"] {
        for empty in [false, true] {
            let w = already_broken("exit=1", new);
            std::fs::remove_file(w.store(0)).unwrap();
            if empty {
                std::fs::write(w.store(0), "").unwrap();
            }
            let t = w.try_it().unwrap_or_else(|e| panic!("{new}, {empty}: {e}"));
            assert_eq!(t.unchecked, ["floor"]);
            assert!(t.changes.is_empty() && t.stores.is_empty());
            t.end();
            w.is_clean();
        }
    }
}

#[test]
fn one_question_is_true_for_a_store_that_changes_and_one_that_may() {
    let mut w = already_broken("exit=1", "store=2");
    for table in [&mut w.now, &mut w.new] {
        table.tools[1]
            .env
            .insert("STAND_IN".into(), "exit=1".into());
    }
    match w.try_it() {
        Err(CalledOff::Ask { tools, may }) => {
            assert_eq!(tools, ["floor", "rulebook"]);
            assert!(may);
        }
        other => panic!("{other:?}"),
    }
    w.agreed = vec!["floor".into(), "rulebook".into()];
    let t = w.try_it().unwrap();
    let versions: Vec<_> = t.changes.iter().map(|c| (c.from, c.to)).collect();
    assert_eq!(versions, [(1, 2), (1, 1)]);
    t.end();
    w.is_clean();
}

#[test]
fn a_tool_that_does_not_run_in_the_app_but_on_the_copy_is_not_broken() {
    // Stopped by the user, or its port was taken: it is not among the healthy ones.
    let mut w = World::new("");
    w.healthy = vec!["rulebook".into()];
    let t = w.try_it().unwrap();
    assert!(t.unchecked.is_empty());
    t.end();
    // So its new version has to work, and its store may change without a question.
    w.new.tools[0]
        .env
        .insert("STAND_IN".into(), "exit=1".into());
    assert!(matches!(w.try_it(), Err(CalledOff::Bad { .. })));
    w.new.tools[0]
        .env
        .insert("STAND_IN".into(), "store=2".into());
    let t = w.try_it().unwrap();
    assert_eq!(t.changes.len(), 1);
    t.end();
}

#[test]
fn a_tool_that_runs_in_the_app_but_not_on_the_copy_is_checked_after_the_exchange() {
    let mut w = already_broken("exit=1", "");
    w.healthy = vec!["floor".into()];
    let t = w.try_it().unwrap();
    assert!(t.unchecked.is_empty());
    t.end();
}

#[test]
fn a_program_that_takes_30_seconds_to_start_passes() {
    let w = World::new("slow=30000");
    let t = Instant::now();
    w.try_it().unwrap().end();
    assert!(t.elapsed() > S(30));
    w.is_clean();
}

#[test]
fn a_wrong_answer_counts_once_it_has_lasted() {
    // It answers before its store is open.
    let mut w = World::new("opening=3000");
    w.try_it().unwrap().end();
    w.patience.wrong = S(1);
    let t = Instant::now();
    let e = w.try_it().unwrap_err().to_string();
    assert!(e.contains("the store cannot be read"), "{e}");
    assert!(t.elapsed() < S(60), "not the two minutes of a silent one");
    w.is_clean();
}

#[test]
fn what_a_trial_says_never_holds_its_address() {
    let w = World::new("tells");
    let e = w.try_it().unwrap_err().to_string();
    assert!(!e.contains("://") && !e.contains("localhost") && !e.contains("secret"));
    assert!(e.contains("it did not run"), "{e}");
}

fn held_or<'a>(
    w: &World,
    s: &'a Supervisor,
) -> Result<millryte::update::hold::Held<'a>, CalledOff> {
    let l = Looker::with_records(&w.helper, &w.records);
    hold(w.try_it()?, &w.now.home, s, &l, &w.patience, &|_| {})
}

#[test]
fn while_everything_is_held_no_tool_can_be_started_and_afterwards_they_run() {
    let w = World::new("store=2");
    let s = w.supervisor();
    // The user has stopped this one.
    s.act("rulebook", Act::Stop);
    let state = |i: usize| s.status().tools[i].clone();
    soon("stopped", || state(1).state == State::Stopped);
    let before = notes(&w.store(0));

    let Ok(held) = held_or(&w, &s) else { panic!() };
    assert_eq!(journal::commands(&w.now.home), Commands::Wait);
    assert!(!Lock::open(&w.now.home).unwrap().try_shared());
    assert_eq!(state(0).summary, "Stopped for an update");
    for act in [Act::Start, Act::Restart, Act::Start] {
        s.act("floor", act);
        s.act("rulebook", act);
    }
    std::thread::sleep(S(1));
    assert!((0..2).all(|i| state(i).pid.is_none() && state(i).state == State::Stopped));
    // The user changes their mind again.
    s.act("rulebook", Act::Stop);

    held.let_go();
    soon("the Floor runs", || state(0).state == State::Running);
    std::thread::sleep(S(1));
    assert_eq!(state(1).state, State::Stopped, "as the user left it");
    assert_eq!(notes(&w.store(0)), before);
    w.is_clean();
    s.quit();
}

#[test]
fn a_tool_that_does_not_stop_in_time_calls_it_off() {
    let mut w = World::new("store=2");
    let words = "stubborn".to_string();
    w.now.tools[0].env.insert("STAND_IN".into(), words);
    (w.patience.stop_term, w.patience.stop_kill) = (S(1), S(1));
    w.patience.stop = Duration::from_millis(300);
    let s = w.supervisor();
    s.act("rulebook", Act::Stop);
    let state = |i: usize| s.status().tools[i].clone();
    soon("stopped", || state(1).state == State::Stopped);
    let first = state(0).pid;
    let e = held_or(&w, &s).err().unwrap().to_string();
    assert_eq!(e, "A tool could not be stopped");
    w.is_clean();
    // It is killed in the end, and started again.
    soon("a new one runs", || {
        let t = state(0);
        t.state == State::Running && t.pid != first
    });
    assert_eq!(state(1).state, State::Stopped, "as the user left it");
    s.quit();
}

#[test]
fn what_is_missing_before_the_hold_calls_it_off_and_no_tool_is_stopped() {
    let w = World::new("store=2");
    let s = w.supervisor();
    let pids = || s.status().tools.iter().map(|t| t.pid).collect::<Vec<_>>();
    let before = pids();
    let l = Looker::new(&w.helper);
    let steps = Mutex::new(vec![]);
    let try_to = |t: Tried| {
        let step = |x: &str| steps.lock().unwrap().push(x.to_owned());
        let r = hold(t, &w.now.home, &s, &l, &w.patience, &step);
        r.err().unwrap().to_string()
    };
    // The store has gone since the trial.
    let (at, away) = (w.store(0), w.dir.path().join("away.db"));
    let t = w.try_it().unwrap();
    std::fs::rename(&at, &away).unwrap();
    try_to(t);
    w.is_clean();
    // It has grown to 8 TB since the trial: a file with nothing in it, whose first page says so.
    std::fs::rename(&away, &at).unwrap();
    let t = w.try_it().unwrap();
    std::fs::rename(&at, &away).unwrap();
    huge(&at);
    let e = try_to(t);
    assert!(e.starts_with("For a backup, the disk needs "), "{e}");
    w.is_clean();
    assert!(steps.lock().unwrap().is_empty(), "nobody had to wait");
    assert_eq!(pids(), before);
    s.quit();
}

fn huge(at: &Path) {
    use std::os::unix::fs::FileExt;
    let c = Connection::open(at).unwrap();
    c.execute_batch("PRAGMA page_size=4096; CREATE TABLE notes(text TEXT); PRAGMA user_version=1;")
        .unwrap();
    drop(c);
    let pages = 1u32 << 31;
    let f = File::options().write(true).open(at).unwrap();
    f.set_len(u64::from(pages) * 4096).unwrap();
    f.write_all_at(&pages.to_be_bytes(), 28).unwrap();
}

#[test]
fn a_program_with_a_store_open_is_named_and_the_tools_start_again() {
    let mut w = World::new("store=2");
    w.patience.hold = S(3);
    let s = w.supervisor();
    let open = File::open(w.store(0)).unwrap();
    let e = held_or(&w, &s).err().unwrap();
    let CalledOff::Open(NotQuiet::Open(who), _) = &e else {
        panic!("{e:?}")
    };
    // Beside it there can be a program that another test is just starting.
    let me = std::process::id() as i32;
    assert!(who.iter().any(|(p, _)| p.pid == me), "{who:?}");
    let text = e.to_string();
    assert!(text.contains(&format!("(pid {me})")), "{text}");
    assert!(text.ends_with(" a tool's data open"), "{text}");
    w.all_run(&s);
    w.is_clean();

    // One that closes it a moment later does not call it off.
    w.patience.hold = S(30);
    std::thread::scope(|t| {
        t.spawn(|| {
            soon("held", || journal::commands(&w.now.home) == Commands::Wait);
            std::thread::sleep(S(2));
            drop(open);
        });
        let Ok(h) = held_or(&w, &s) else { panic!() };
        h.let_go();
    });
    w.all_run(&s);
    s.quit();
}

#[test]
fn the_session_that_holds_an_update_up_is_named_and_goes_on() {
    let mut w = World::new("store=2");
    w.patience.hold = S(3);
    let s = w.supervisor();
    // Plays the look. The names come from the real one, with a record of this test as the session.
    let me = std::process::id() as i32;
    let mut child = Command::new("/bin/sleep").arg("60").spawn().unwrap();
    let pid = child.id();
    let look = format!("echo ask {pid}; echo name {pid} floor; echo open {pid} 0; echo end");
    // By then commands run again: the lock is free, and the journal is clear. Every time that somebody asks is noted.
    let (home, then) = (w.now.home.display(), w.dir.path().join("then"));
    let notes = format!(
        "{{ cat '{home}/journal.json'; /usr/bin/lockf -k -s -t 0 '{home}/lock' echo free; }} >> '{}'",
        then.display()
    );
    let real = format!("[ \"$1\" = whose ] && {{ {notes}; exec '{HELPER}' \"$@\"; }}");
    w.helper = fake(w.dir.path(), &format!("{real}\n{look}"));
    let mut ps = Command::new("/bin/ps");
    ps.args(["-o", "lstart=", "-p", &me.to_string()]);
    let ps = ps.env("TZ", "UTC").env("LC_ALL", "C").output().unwrap();
    let start = String::from_utf8(ps.stdout).unwrap();
    let r = serde_json::json!({"pid": me, "name": "Fix the login", "procStart": start.trim(), "cwd": "/a/website"});
    std::fs::create_dir(&w.records).unwrap();
    std::fs::write(w.records.join(format!("{me}.json")), r.to_string()).unwrap();
    let e = held_or(&w, &s).err().unwrap();
    let then = std::fs::read_to_string(then).unwrap();
    let journal = then.strip_suffix("free\n").expect("the lock is still held");
    let journal: serde_json::Value = serde_json::from_str(journal).unwrap();
    assert_eq!(journal["state"], "none", "commands still wait");
    assert!(!e.to_string().contains("login"), "no name in the log: {e}");
    let said = words::called_off("0.9.0", &e, |t| t.to_uppercase());
    assert_eq!(
        said.text,
            "Millryte 0.9.0 was not installed. The session “Fix the login” (website) still has FLOOR's data open. Close it, \
             then install again. Nothing was changed."
    );
    assert!(child.try_wait().unwrap().is_none(), "nobody ended it");
    child.kill().unwrap();
    child.wait().unwrap();
    w.all_run(&s);
    w.is_clean();
    s.quit();
}

/// It has for a moment all that the one that starts it has open.
#[test]
fn a_program_that_is_just_starting_is_not_named() {
    let mut w = World::new("store=2");
    w.patience.hold = S(2);
    let s = w.supervisor();
    // Another one at every look, and before the one that stays.
    w.helper = fake(
        w.dir.path(),
        "echo ask $$; echo name $$ starting; echo open $$ 0; echo ask 812; echo name 812 real; echo open 812 0; echo end",
    );
    let e = held_or(&w, &s).err().unwrap();
    assert_eq!(e.to_string(), "real (pid 812) still has a tool's data open");
    w.all_run(&s);
    s.quit();
}

#[test]
fn a_program_that_never_answers_calls_it_off_and_the_tools_start_again() {
    let mut w = World::new("store=2");
    // Longer than one look, so that this one had its full time.
    w.patience.hold = LIMIT + S(2);
    let s = w.supervisor();
    w.helper = fake(
        w.dir.path(),
        "echo ask 812; echo name 812 stuck; exec sleep 60",
    );
    let e = held_or(&w, &s).err().unwrap();
    assert_eq!(e.to_string(), "macOS gave no answer about stuck (pid 812)");
    w.all_run(&s);
    w.is_clean();
    s.quit();
}

#[test]
fn a_command_that_runs_on_calls_it_off_and_the_tools_start_again() {
    let mut w = World::new("store=2");
    w.patience.hold = S(1);
    let s = w.supervisor();
    let command = Lock::open(&w.now.home).unwrap();
    assert!(command.try_shared());
    let e = held_or(&w, &s).err().unwrap().to_string();
    assert!(e.contains("A command was still running"), "{e}");
    assert!(command.try_shared(), "it was never in its way");
    drop(command);
    w.all_run(&s);
    w.is_clean();
    s.quit();
}

/// With the journal clear, a change of this Mac's role can hold the tools at once. A word to let them go that comes after that would end
/// its hold.
#[test]
fn an_update_that_is_called_off_lets_the_tools_go_before_anybody_else_can_hold_them() {
    let mut w = World::new("store=2");
    w.patience.hold = S(1);
    let s = w.supervisor();
    let home = w.now.home.clone();
    let command = Lock::open(&home).unwrap();
    assert!(command.try_shared());
    let tried = w.try_it().unwrap();
    let step = |at: &str| {
        if at == "tools stopped" {
            budget::the_journal_waits(&home);
        }
    };
    let l = Looker::with_records(&w.helper, &w.records);
    std::thread::scope(|t| {
        let goes_on = budget::GoesOn(&home);
        let holds = t.spawn(|| {
            hold(tried, &home, &s, &l, &w.patience, &step)
                .err()
                .unwrap()
        });
        // It has stopped them, and then the time is up.
        soon("they stop", || budget::the_journal_is_stuck(&home));
        w.all_run(&s);
        assert_eq!(journal::commands(&home), journal::Commands::Wait);
        assert!(!holds.is_finished());
        drop(goes_on);
        let e = holds.join().unwrap().to_string();
        assert!(e.contains("A command was still running"), "{e}");
    });
    drop(command);
    w.is_clean();
    s.quit();
}

// ---------------------------------------------------------------- the whole app, killed

struct App {
    dir: tempfile::TempDir,
    child: Child,
    /// Kept open, or the app could not print any more.
    out: BufReader<ChildStdout>,
    _budget: Budget,
}

impl App {
    fn dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir_in(budget::short()).unwrap();
        let ports = [free(), free()];
        for (file, words) in [("now.json", ""), ("new.json", "store=2")] {
            let tool = |i: usize, name: &str, words: &str| {
                let path = dir.path().join(format!("{name}.db"));
                serde_json::json!({ "name": name, "title": name, "port": ports[i], "version": "0.0.1",
                    "program": env!("CARGO_BIN_EXE_stand-in"),
                    "store": { "variable": "STAND_IN_DB", "path": path },
                    "env": { "STAND_IN": words, "STAND_IN_DB": path } })
            };
            let table = serde_json::json!({ "identifier": "millryte.test.none", "home": dir.path().join("home"),
                "tools": [tool(0, "floor", words), tool(1, "rulebook", "")] });
            std::fs::write(dir.path().join(file), table.to_string()).unwrap();
        }
        for name in ["floor", "rulebook"] {
            make_store(&dir.path().join(format!("{name}.db")), 1, 20);
        }
        dir
    }

    fn start(dir: tempfile::TempDir, more: &[&str]) -> App {
        let budget = Budget::take(3);
        // Of all apps that had this folder.
        let mut log = std::fs::OpenOptions::new();
        let log = log.create(true).append(true);
        let log = log.open(dir.path().join("app.log")).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_headless"))
            .arg(dir.path().join("now.json"))
            .args(more)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        App {
            dir,
            child,
            out,
            _budget: budget,
        }
    }

    fn trying(dir: tempfile::TempDir, stop_at: Option<&str>) -> App {
        let new = dir.path().join("new.json").display().to_string();
        let mut more = vec!["--try", &new];
        if let Some(at) = stop_at {
            more.extend(["--stop-at", at]);
        }
        App::start(dir, &more)
    }

    /// Its steps, until this one, or until it says what came of it.
    fn steps(&mut self, until: Option<&str>) -> (Vec<String>, String) {
        let mut steps = vec![];
        for line in (&mut self.out).lines().map(Result::unwrap) {
            match line.strip_prefix("step: ") {
                Some(s) => {
                    steps.push(s.to_owned());
                    if until == Some(s) {
                        return (steps, String::new());
                    }
                }
                None => return (steps, line),
            }
        }
        panic!("it ended after {steps:?}");
    }

    fn command(&self, args: &[&str]) -> String {
        let o = Command::new(HELPER)
            .args(args)
            .env("MILLRYTE_SAFE_MODE", "1")
            .env("MILLRYTE_HOME", self.home())
            .output()
            .unwrap();
        String::from_utf8(o.stdout).unwrap()
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.command(&["status", "--json"])).unwrap_or_default()
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn run(&self) {
        soon("both tools run", || {
            let j = self.json();
            (0..2).all(|i| j["tools"][i]["state"] == "running")
        });
    }

    fn kill(mut self) -> tempfile::TempDir {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.leave()
    }

    /// As at a logout, or when the user quits it.
    fn ask_to_stop(mut self) -> (Option<i32>, tempfile::TempDir) {
        let log = self.dir.path().join("app.log");
        let ended = quit::quits(&mut self.child, |_| logged(&log));
        (ended.code(), self.leave())
    }

    fn leave(&mut self) -> tempfile::TempDir {
        let new = tempfile::tempdir().unwrap();
        std::mem::replace(&mut self.dir, new)
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let log = self.dir.path().join("app.log");
        let asked = quit::ask(&mut self.child, |_| logged(&log));
        if std::thread::panicking() {
            millryte::tell!("the app said:\n{}", quit::masked(&logged(&log)));
        }
        quit::fails(asked);
    }
}

fn logged(at: &Path) -> String {
    std::fs::read_to_string(at).unwrap_or_default()
}

#[test]
fn killed_at_every_step_the_next_app_cleans_up_and_the_tools_run() {
    let mut a = App::trying(App::dir(), None);
    let (steps, end) = a.steps(None);
    assert_eq!(end, "held: floor 1 to 2");
    a.run();
    drop(a);
    for s in [
        "trying",
        "floor copied",
        "floor current version up",
        "rulebook new version down",
        "copies deleted",
        "holding",
        "tools stopped",
        "locked",
        "nobody has them open",
        "let go",
    ] {
        assert!(steps.iter().any(|x| x == s), "{s} is not in {steps:?}");
    }
    let left = Mutex::new(steps.clone());
    let seen = Mutex::new(vec![]);
    // Four apps at a time, with at most four tools each.
    std::thread::scope(|t| {
        for _ in 0..4 {
            t.spawn(|| loop {
                let Some(step) = left.lock().unwrap().pop() else {
                    return;
                };
                let mut a = App::trying(App::dir(), Some(&step));
                a.steps(Some(&step));
                let dir = a.kill();
                let home = dir.path().join("home");
                let state = journal::read(&home).unwrap().state;
                let copies = home.join("trial").exists();
                seen.lock().unwrap().push((state, copies));

                let a = App::start(dir, &[]);
                a.run();
                assert!(!home.join("trial").exists(), "{step}: copies are left");
                let j = journal::read(&home).unwrap();
                assert_eq!(j.state, journal::State::None, "{step}");
                println!("{step}: is the lock free?");
                alone(&home).unlock();
                for name in ["floor", "rulebook"] {
                    let s = a.dir.path().join(format!("{name}.db"));
                    assert_eq!(store::about(&s).unwrap().0, 1, "{step}");
                    assert_eq!(notes(&s).len(), 20, "{step}");
                }
            });
        }
    });
    // It was really cut off in the middle of things.
    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), steps.len());
    let count = |s, c| seen.iter().filter(|x| **x == (s, c)).count();
    assert!(count(journal::State::Trying, true) >= 6, "{seen:?}");
    assert!(count(journal::State::Holding, false) >= 4, "{seen:?}");
}

/// macOS leaves the app down after this, so nobody else would clean up.
#[test]
fn asked_to_stop_at_every_step_it_leaves_nothing_behind() {
    let mut a = App::trying(App::dir(), None);
    let (steps, _) = a.steps(None);
    drop(a);
    assert!(steps.len() > 15 && steps.iter().any(|s| s == "locked"));
    let left = Mutex::new(steps);
    let check = |a: App, step: &str| {
        let (code, dir) = a.ask_to_stop();
        assert_eq!(code, Some(0), "{step}");
        let home = dir.path().join("home");
        let j = journal::read(&home).unwrap();
        assert_eq!(j.state, journal::State::None, "{step}");
        assert!(!home.join("trial").exists(), "{step}: copies are left");
        println!("{step}: is the lock free?");
        alone(&home).unlock();
        for name in ["floor", "rulebook"] {
            let s = dir.path().join(format!("{name}.db"));
            assert_eq!(store::about(&s).unwrap().0, 1, "{step}");
            assert_eq!(notes(&s).len(), 20, "{step}");
        }
    };
    std::thread::scope(|t| {
        for _ in 0..4 {
            t.spawn(|| loop {
                let Some(step) = left.lock().unwrap().pop() else {
                    return;
                };
                // Once standing still there, and once in full run just after it.
                let mut a = App::trying(App::dir(), Some(&step));
                a.steps(Some(&step));
                check(a, &step);
                let mut a = App::trying(App::dir(), None);
                a.steps(Some(&step));
                check(a, &step);
            });
        }
    });
}

#[test]
fn a_trials_tool_that_will_not_stop_does_not_outlive_the_app() {
    let runs = |pid| unsafe { libc::kill(pid, 0) } == 0;
    for killed in [false, true] {
        let dir = App::dir();
        let new = dir.path().join("new.json");
        let table = std::fs::read_to_string(&new).unwrap();
        std::fs::write(&new, table.replace("store=2", "store=2,stubborn")).unwrap();
        let mut a = App::trying(dir, Some("floor new version up"));
        a.steps(Some("floor new version up"));
        let copy = a.home().join("trial/floor/copy.db");
        let l = Looker::new(Path::new(HELPER));
        let who = l.who(std::slice::from_ref(&copy), S(60)).unwrap();
        let pid = who[0].0.pid;
        if killed {
            let dir = a.kill();
            assert!(runs(pid), "nobody ended it");
            // This test has the copy open too, and is not one of the app's tools.
            let _mine = File::open(&copy).unwrap();
            let a = App::start(dir, &[]);
            a.run();
            soon("the next app has ended it", || !runs(pid));
        } else {
            let t = Instant::now();
            let (code, dir) = a.ask_to_stop();
            assert_eq!(code, Some(0));
            assert!(t.elapsed() < S(12), "macOS gives it 15 seconds");
            assert!(!runs(pid), "{pid} still runs");
            assert!(!dir.path().join("home/trial").exists());
        }
    }
}

#[test]
fn the_tools_start_also_when_what_was_left_cannot_be_deleted() {
    let dir = App::dir();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let pen = Pen::take(&home, Owner::App).unwrap();
    pen.begin("1", "2").unwrap();
    let change = Change {
        tool: "floor".into(),
        from: 1,
        to: 2,
    };
    pen.hold(&[change]).unwrap();
    let stuck = home.join("trial/floor");
    std::fs::create_dir_all(&stuck).unwrap();
    std::fs::write(stuck.join("copy.db"), "x").unwrap();
    let may = |m| std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(m)).unwrap();
    may(0o500);
    let a = App::start(dir, &[]);
    a.run();
    assert_eq!(journal::commands(&home), Commands::Run(0), "commands go on");
    assert!(stuck.exists() && a.json()["notice"].is_null());
    may(0o700);
    soon("it is deleted later", || !home.join("trial").exists());
    a.run();
}

#[test]
fn nothing_shows_a_trial_while_it_runs() {
    let mut a = App::trying(App::dir(), Some("floor new version up"));
    a.steps(Some("floor new version up"));
    // The copies' own servers, found the way an outsider would find them.
    let copy = a.home().join("trial/floor/copy.db");
    let who = Looker::new(Path::new(HELPER)).who(&[copy], S(60)).unwrap();
    assert_eq!(who.len(), 1);
    let trial = who[0].0.pid;
    let o = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-a", "-p", &trial.to_string(), "-iTCP", "-Fn"])
        .output()
        .unwrap();
    let o = String::from_utf8(o.stdout).unwrap();
    let port = o.lines().find_map(|l| l.strip_prefix("n127.0.0.1:"));
    let port = port.unwrap_or_else(|| panic!("{o}")).to_owned();

    let mut shown = a.command(&["status"]) + &a.command(&["status", "--json"]);
    for f in std::fs::read_dir(a.home().join("logs")).unwrap() {
        shown += &std::fs::read_to_string(f.unwrap().path()).unwrap();
    }
    assert!(shown.contains("floor.localhost"));
    assert!(!shown.contains(&format!(":{port}")), "{shown}");
    assert!(!shown.contains(&format!("\"pid\": {trial}")) && !shown.contains("trial"));
    // The menu is made from the same status.
    let j = a.json();
    assert_eq!(j["tools"].as_array().unwrap().len(), 2);
    assert!((0..2).all(|i| j["tools"][i]["state"] == "running"));
}

#[test]
fn a_journal_that_cannot_be_read_is_left_alone_and_the_menu_says_why() {
    let dir = App::dir();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let file = home.join("journal.json");
    std::fs::write(&file, r#"{"format":2}"#).unwrap();
    let mut a = App::start(dir, &[]);
    soon("it answers", || !a.json().is_null());
    let j = a.json();
    assert_eq!(j["notice"]["wrong"], true, "{j}");
    let says = a.command(&["status"]);
    assert!(says.contains("cannot be read") && says.contains("to the Bin"));
    a.command(&["start", "floor"]);
    std::thread::sleep(S(2));
    for t in a.json()["tools"].as_array().unwrap() {
        assert!(t["pid"].is_null() && t["state"] == "stopped", "{t}");
        let port = t["address"].as_str().unwrap().rsplit(':').next().unwrap();
        let port: u16 = port.parse().unwrap();
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok());
    }
    assert_eq!(std::fs::read(&file).unwrap(), br#"{"format":2}"#);
    // Put away, as the user is told to: the app ends with 1, and macOS starts it afresh.
    std::fs::rename(&file, home.join("put-away")).unwrap();
    let end = Instant::now() + S(30);
    let code = loop {
        if let Some(e) = a.child.try_wait().unwrap() {
            break e.code();
        }
        assert!(Instant::now() < end, "the app goes on");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(code, Some(1));
    let new = tempfile::tempdir().unwrap();
    let dir = std::mem::replace(&mut a.dir, new);
    let a = App::start(dir, &[]);
    a.run();
    assert!(a.json()["notice"].is_null());
}

#[test]
fn an_update_that_is_the_helpers_is_left_to_it() {
    let dir = App::dir();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    Pen::take(&home, Owner::App).unwrap().sign_over().unwrap();
    let helper = Pen::take(&home, Owner::Helper).unwrap();
    helper.write(journal::State::GoingBack).unwrap();
    std::fs::create_dir(home.join("trial")).unwrap();
    let a = App::start(dir, &[]);
    soon("it answers", || !a.json().is_null());
    assert!(a.json()["notice"]["text"].is_string());
    let j = journal::read(&home).unwrap();
    assert_eq!(
        (j.state, j.owner),
        (journal::State::GoingBack, Owner::Helper)
    );
    assert!(home.join("trial").exists());
}

#[test]
fn a_trials_tool_that_hung_before_it_opened_its_copy_is_ended_by_the_next_app() {
    let runs = |pid| unsafe { libc::kill(pid, 0) } == 0;
    let dir = App::dir();
    let new = dir.path().join("new.json");
    let table = std::fs::read_to_string(&new).unwrap();
    // The last of the times that are noted is its.
    std::fs::write(&new, table.replace("store=2", "store=2,slow=300000")).unwrap();
    let a = App::trying(dir, None);
    let noted = || -> Vec<i32> {
        let text = std::fs::read(a.home().join("started.json")).unwrap_or_default();
        let v: serde_json::Value = serde_json::from_slice(&text).unwrap_or_default();
        let all = v.as_array().cloned().unwrap_or_default();
        all.iter()
            .map(|p| p["pid"].as_i64().unwrap() as i32)
            .collect()
    };
    let sleeps = |pid: &i32| {
        let mut args = Command::new("/bin/ps");
        let out = args
            .args(["-E", "-o", "command=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).contains("slow=300000")
    };
    soon("it hangs", || noted().iter().any(sleeps));
    let pid = noted().into_iter().find(sleeps).unwrap();
    let copy = a.home().join("trial/floor/copy.db");
    let who = Looker::new(Path::new(HELPER)).who(&[copy], S(60)).unwrap();
    assert!(
        who.iter().all(|(p, _)| p.pid != pid),
        "it has opened its copy"
    );
    let dir = a.kill();
    std::thread::sleep(S(1));
    assert!(runs(pid), "nobody ended it");
    let a = App::start(dir, &[]);
    a.run();
    assert!(!runs(pid), "{pid} still runs");
}

/// The helper can write it only after the app has started, up to when it closes the update.
#[test]
fn how_an_update_ended_is_said_also_if_it_is_written_late() {
    let dir = App::dir();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    Pen::take(&home, Owner::App).unwrap().sign_over().unwrap();
    let helper = Pen::take(&home, Owner::Helper).unwrap();
    helper.write(journal::State::Done).unwrap();
    let a = App::start(dir, &[]);
    a.run();
    let says = || a.command(&["status"]);
    let said = "Millryte 99.0.0";
    assert!(!says().contains(said));
    millryte::update::helper::Report::not_begun("99.0.0", "Floor does not answer").write(&home);
    helper.clear().unwrap();
    soon("it is said", || says().contains(said));
}
