//! Putting the changed stores back, the last part of going back, killed at every step. On throwaway stores.

mod budget;

use budget::Budget;
use millryte::update::journal::{self, Change, Commands, Owner, Pen, State};
use millryte::update::lock::{Alone, Lock};
use millryte::update::look::{Looker, NotQuiet};
use millryte::update::restore::{End, Hears, Return, Waits};
use millryte::update::store::{self, Problem};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const S: fn(u64) -> Duration = Duration::from_secs;
const HELPER: &str = env!("CARGO_BIN_EXE_millryte");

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

/// Two stores of version 4, backed up, and since then at version 5. The journal says `going_back` and is the helper's.
struct GoingBack {
    dir: tempfile::TempDir,
    stores: Vec<(String, PathBuf)>,
    had: Vec<Vec<String>>,
    id: String,
    _budget: Budget,
}

impl GoingBack {
    fn new() -> GoingBack {
        GoingBack::to(5)
    }

    /// What the trial said of the new version. If that is 4, both may change.
    fn to(to: i64) -> GoingBack {
        GoingBack::from(4, to)
    }

    /// Stores that never had a version.
    fn at_zero() -> GoingBack {
        GoingBack::from(0, 0)
    }

    fn from(from: i64, to: i64) -> GoingBack {
        let budget = Budget::take(2);
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let stores: Vec<(String, PathBuf)> = ["floor", "rulebook"]
            .iter()
            .map(|t| (t.to_string(), home.join(format!("{t}-store.db"))))
            .collect();
        let app = Pen::take(home, Owner::App).unwrap();
        let id = app.begin("1", "2").unwrap();
        for (_, s) in &stores {
            make_store(s, from, 200);
        }
        let lock = alone(home);
        let l = Looker::new(Path::new(HELPER));
        let paths: Vec<PathBuf> = stores.iter().map(|(_, p)| p.clone()).collect();
        let quiet = l.look(&lock, &paths, S(60)).unwrap();
        store::back_up(home, &id, &stores, &quiet).unwrap();
        let had = stores.iter().map(|(_, s)| notes(s)).collect();
        for (_, s) in &stores {
            let c = Connection::open(s).unwrap();
            c.execute_batch("UPDATE notes SET text='changed'; PRAGMA user_version=5;")
                .unwrap();
        }
        let change = |t: &(String, PathBuf)| Change {
            tool: t.0.clone(),
            from,
            to,
        };
        app.hold(&stores.iter().map(change).collect::<Vec<_>>())
            .unwrap();
        app.sign_over().unwrap();
        let helper = Pen::take(home, Owner::Helper).unwrap();
        helper.swapped(State::GoingBack).unwrap();
        GoingBack {
            dir,
            stores,
            had,
            id,
            _budget: budget,
        }
    }

    fn home(&self) -> &Path {
        self.dir.path()
    }

    /// In a process of its own, which kills itself at the step of this number, or at a place with this name.
    fn killed_at(&self, step: usize, place: &str) -> std::process::ExitStatus {
        self.command(step, place).status().unwrap()
    }

    fn command(&self, step: usize, place: &str) -> Command {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "in_a_process_of_its_own", "--ignored"])
            .env("GOING_BACK", self.home())
            .env("STEP", step.to_string())
            .env("MILLRYTE_TEST_CUT", place)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        c
    }

    fn backup(&self, tool: &str) -> PathBuf {
        let f = store::backup_of(self.home(), &self.id).unwrap();
        f.join(format!("{tool}.db"))
    }

    fn all_back(&self, what: &str) {
        for ((_, s), had) in self.stores.iter().zip(&self.had) {
            assert_eq!(&notes(s), had, "{what}");
            assert_eq!(store::about(s).unwrap().0, 4, "{what}");
        }
        let j = journal::read(self.home()).unwrap();
        assert_eq!((j.state, j.owner), (State::Done, Owner::Helper), "{what}");
        drop(alone(self.home()));
    }

    /// The rows, but not the version and the list of tables.
    fn damage_rows(&self, tool: usize) {
        let store = &self.stores[tool].1;
        assert!(std::fs::metadata(store).unwrap().len() >= 8192);
        let f = std::fs::File::options().write(true).open(store).unwrap();
        std::os::unix::fs::FileExt::write_all_at(&f, &[0xA5; 4096], 4096).unwrap();
        assert!(store::about(store).is_ok(), "that alone does not show it");
    }

    fn damage(&self, tool: usize) {
        let f = std::fs::File::options()
            .write(true)
            .open(&self.stores[tool].1);
        std::os::unix::fs::FileExt::write_all_at(&f.unwrap(), &[0xA5; 100], 0).unwrap();
    }
}

struct To<'a>(&'a dyn Fn(&Waits));

impl Hears for To<'_> {
    fn waits(&self, w: &Waits) {
        (self.0)(w)
    }
    fn kept(&self, _: &str, _: &Path) {}
}

fn go_back<T>(
    home: &Path,
    stores: &[(String, PathBuf)],
    step: &(dyn Fn(&str) + Sync),
    waits: &dyn Fn(&Waits),
    f: impl FnOnce(&Return) -> T,
) -> T {
    f(&Return {
        home,
        stores,
        looker: &Looker::new(Path::new(HELPER)),
        again: Duration::from_millis(200),
        waits: &To(waits),
        step,
    })
}

#[test]
#[ignore = "only started by the tests that kill it"]
fn in_a_process_of_its_own() {
    let Some(home) = std::env::var_os("GOING_BACK").map(PathBuf::from) else {
        return;
    };
    let at: usize = std::env::var("STEP").unwrap().parse().unwrap();
    let stores = ["floor", "rulebook"]
        .map(|t| (t.to_string(), home.join(format!("{t}-store.db"))))
        .to_vec();
    let n = std::sync::atomic::AtomicUsize::new(0);
    let step = |_: &str| {
        if n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == at {
            unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
            loop {
                std::thread::park();
            }
        }
    };
    let up = std::env::var_os("GIVE_UP").is_some();
    let f = |r: &Return| if up { r.give_up(&|_| false) } else { r.run() };
    go_back(&home, &stores, &step, &|_| {}, f).unwrap();
}

#[test]
fn stores_come_back_whole_wherever_it_was_killed() {
    let mut steps = 0;
    for at in 1.. {
        let g = GoingBack::new();
        let ended = g.killed_at(at, "");
        if ended.success() {
            break;
        }
        steps += 1;
        // While it is not finished, the journal keeps everybody out, and an app that starts or quits leaves it alone.
        if journal::read(g.home()).unwrap().state != State::Done {
            assert_eq!(journal::commands(g.home()), Commands::Wait);
            assert!(Pen::take(g.home(), Owner::App).is_err());
            go_back(g.home(), &g.stores, &|_| {}, &|_| {}, |r| r.run()).unwrap();
        }
        g.all_back(&format!("killed at step {at}"));
    }
    assert_eq!(steps, 7, "locked, looked, two each for two stores, done");
}

#[test]
fn a_store_that_was_just_emptied_comes_back() {
    let g = GoingBack::new();
    g.damage(0);
    assert!(!g.killed_at(0, "emptied").success());
    assert_eq!(std::fs::metadata(&g.stores[0].1).unwrap().len(), 0);
    assert_eq!(journal::commands(g.home()), Commands::Wait);
    let j = journal::read(g.home()).unwrap();
    assert_eq!(j.owner, Owner::Helper, "so no app clears it");
    // Again, just before the backup goes in.
    assert!(!g.killed_at(3, "").success());
    go_back(g.home(), &g.stores, &|_| {}, &|_| {}, |r| r.run()).unwrap();
    g.all_back("after it was emptied");
    let folder = g.backup("floor").parent().unwrap().to_owned();
    let copies = std::fs::read_dir(folder).unwrap();
    let names = copies.map(|e| e.unwrap().file_name().into_string().unwrap());
    let floor: Vec<_> = names.filter(|n| n.starts_with("floor.before")).collect();
    assert_eq!(
        floor,
        ["floor.before-going-back-1.db"],
        "the empty one is not kept"
    );
}

#[test]
fn with_a_damaged_backup_it_can_be_given_up_and_no_store_is_left_empty() {
    for how in ["damaged", "gone"] {
        let g = GoingBack::new();
        g.damage(0);
        let was = std::fs::read(&g.stores[0].1).unwrap();
        assert!(!g.killed_at(0, "emptied").success());
        let b = g.backup("floor");
        if how == "gone" {
            std::fs::remove_file(&b).unwrap();
        } else {
            std::fs::write(&b, [0xA5; 9000]).unwrap();
        }
        let end = go_back(g.home(), &g.stores, &|_| {}, &|_| {}, |r| r.run()).unwrap();
        assert!(
            matches!(&end, End::NoBackup { tools, why: Problem::NoBackup(_) } if *tools == ["floor"]),
            "{how}: {end:?}"
        );
        assert_eq!(
            notes(&g.stores[1].1),
            g.had[1],
            "the other tool has its data"
        );
        let state = || journal::read(g.home()).unwrap().state;
        assert_eq!(state(), State::GoingBack, "nobody is let in");

        let end = go_back(g.home(), &g.stores, &|_| {}, &|_| {}, |r| {
            r.give_up(&|_| false)
        });
        assert_eq!(end.unwrap(), End::Done);
        assert_eq!(state(), State::Done);
        let now = std::fs::read(&g.stores[0].1).unwrap();
        assert!(now == was, "{how}: as it was, so its tool refuses it");
        assert_eq!(notes(&g.stores[1].1), g.had[1], "left alone");
    }
}

#[test]
fn a_store_that_only_may_have_changed_is_put_back_only_if_it_has() {
    let run = |g: &GoingBack| {
        let end = go_back(g.home(), &g.stores, &|_| {}, &|_| {}, |r| r.run());
        assert_eq!(end.unwrap(), End::Done);
    };
    let kept = |g: &GoingBack, tool: &str| store::last_kept(g.home(), &g.id, tool);
    // The Floor's has not changed its version, and somebody has written to it.
    let g = GoingBack::to(4);
    let c = Connection::open(&g.stores[0].1).unwrap();
    c.execute_batch("PRAGMA user_version=4; UPDATE notes SET text='new'")
        .unwrap();
    drop(c);
    run(&g);
    assert_eq!(notes(&g.stores[0].1), vec!["new"; 200], "nothing is lost");
    assert_eq!(kept(&g, "floor"), None);
    assert_eq!(notes(&g.stores[1].1), g.had[1], "this one has changed");
    assert!(kept(&g, "rulebook").is_some());

    // One that is gone, and one that cannot be read.
    let g = GoingBack::to(4);
    std::fs::remove_file(&g.stores[0].1).unwrap();
    g.damage(1);
    run(&g);
    g.all_back("gone, and damaged");

    // One at the same version whose rows cannot be read.
    let g = GoingBack::to(4);
    for (_, s) in &g.stores {
        let c = Connection::open(s).unwrap();
        c.execute_batch("PRAGMA user_version=4").unwrap();
    }
    g.damage_rows(0);
    run(&g);
    assert_eq!(notes(&g.stores[0].1), g.had[0], "the backup is better");
    assert!(kept(&g, "floor").is_some(), "the damaged one is kept");
    assert_eq!(notes(&g.stores[1].1), vec!["changed"; 200], "still whole");
}

#[test]
fn a_store_that_may_have_changed_comes_back_whole_wherever_it_was_killed() {
    for at in 1.. {
        let g = GoingBack::to(4);
        let done = g.killed_at(at, "").success();
        if journal::read(g.home()).unwrap().state != State::Done {
            go_back(g.home(), &g.stores, &|_| {}, &|_| {}, |r| r.run()).unwrap();
        }
        g.all_back(&format!("killed at step {at}"));
        if done {
            break;
        }
    }
    // Emptied, a store has version 0. If that is also what it had before, it still has to come back.
    let g = GoingBack::at_zero();
    g.damage(0);
    assert!(!g.killed_at(0, "emptied").success());
    assert_eq!(std::fs::metadata(&g.stores[0].1).unwrap().len(), 0);
    go_back(g.home(), &g.stores, &|_| {}, &|_| {}, |r| r.run()).unwrap();
    assert_eq!(notes(&g.stores[0].1), g.had[0]);
}

#[test]
fn whoever_does_not_get_the_lock_writes_nothing() {
    let g = GoingBack::new();
    let held = alone(g.home());
    let home = g.home().to_owned();
    let stores = g.stores.clone();
    let before: Vec<_> = stores
        .iter()
        .map(|(_, s)| std::fs::read(s).unwrap())
        .collect();
    let (tell, told) = std::sync::mpsc::channel();
    let second = std::thread::spawn(move || {
        let waits = |w: &Waits| tell.send(w.clone()).unwrap();
        go_back(&home, &stores, &|_| {}, &waits, |r| r.run())
    });
    assert_eq!(told.recv_timeout(S(10)), Ok(Waits::Lock));
    for ((_, s), b) in g.stores.iter().zip(&before) {
        assert!(&std::fs::read(s).unwrap() == b);
    }
    // The first one finishes, and the second has nothing left to do.
    let first = Pen::take(g.home(), Owner::Helper).unwrap();
    first.write(State::Done).unwrap();
    drop(held);
    assert!(second.join().unwrap().is_err());
    for ((_, s), b) in g.stores.iter().zip(&before) {
        assert!(&std::fs::read(s).unwrap() == b);
    }
}

#[test]
fn it_waits_for_a_program_that_has_a_store_open_and_names_it() {
    let g = GoingBack::new();
    let open = Connection::open(&g.stores[0].1).unwrap();
    let n: i64 = open
        .query_row("SELECT count(*) FROM notes", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 200);
    let (home, stores) = (g.home().to_owned(), g.stores.clone());
    let (tell, told) = std::sync::mpsc::channel();
    let going = std::thread::spawn(move || {
        let waits = |w: &Waits| tell.send(w.clone()).unwrap();
        go_back(&home, &stores, &|_| {}, &waits, |r| r.run())
    });
    let me = std::process::id() as i32;
    match told.recv_timeout(S(30)).unwrap() {
        Waits::Open(NotQuiet::Open(who)) => assert!(who.iter().any(|(p, _)| p.pid == me)),
        other => panic!("{other:?}"),
    }
    assert_eq!(store::about(&g.stores[0].1).unwrap().0, 5, "not touched");
    drop(open);
    assert_eq!(going.join().unwrap().unwrap(), End::Done);
    g.all_back("after it was closed");
}

/// It has for a moment all that the one that starts it has open.
#[test]
fn a_program_that_is_just_starting_is_not_named() {
    let g = GoingBack::new();
    // Plays the look: another one at every look, and before the one that stays. Nobody, once `closed` is there.
    let (asker, closed) = (g.home().join("asker"), g.home().join("closed"));
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = warm ] && exit\nif [ ! -e '{}' ]; then\n\
         echo ask $$; echo name $$ starting; echo open $$ 0; echo ask 812; echo name 812 real; echo open 812 0\n\
         fi; echo end\n",
        closed.display()
    );
    std::fs::write(&asker, script).unwrap();
    let may_run = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(&asker, may_run).unwrap();
    // macOS scans it before its first start.
    assert!(Command::new(&asker).arg("warm").status().unwrap().success());
    let named = std::cell::RefCell::new(vec![]);
    let waits = |w: &Waits| {
        if let Waits::Open(NotQuiet::Open(who)) = w {
            let pids: Vec<i32> = who.iter().map(|(p, _)| p.pid).collect();
            named.borrow_mut().push(pids);
            std::fs::write(&closed, "").unwrap();
        }
    };
    let end = Return {
        home: g.home(),
        stores: &g.stores,
        looker: &Looker::new(&asker),
        again: Duration::from_millis(200),
        waits: &To(&waits),
        step: &|_| {},
    }
    .run();
    assert_eq!(end.unwrap(), End::Done);
    assert_eq!(*named.borrow(), [[812]]);
}

#[test]
fn a_backup_is_found_by_its_id_also_after_the_clock_was_set_back() {
    let g = GoingBack::new();
    let mine = g.backup("floor").parent().unwrap().to_owned();
    for other in [
        "20991231T000000.000Z-0011223344556677",
        "19990101T000000.000Z-aabb",
    ] {
        std::fs::create_dir(mine.parent().unwrap().join(other)).unwrap();
    }
    let part = format!("{}.part", mine.display());
    std::fs::create_dir(part).unwrap();
    assert_eq!(store::backup_of(g.home(), &g.id).unwrap(), mine);
    assert!(store::backup_of(g.home(), "ffff").is_err());
}

#[test]
fn giving_up_can_be_cut_off_in_the_middle_of_a_copy() {
    let g = GoingBack::new();
    g.damage(0);
    let was = std::fs::read(&g.stores[0].1).unwrap();
    assert!(!g.killed_at(0, "emptied").success());
    std::fs::write(g.backup("floor"), [0xA5; 9000]).unwrap();
    for _ in 0..2 {
        let cut = g.command(0, "half put back").env("GIVE_UP", "1").status();
        assert!(!cut.unwrap().success());
        let now = std::fs::read(&g.stores[0].1).unwrap();
        assert!(
            now != was && now.starts_with(&[0; 4096]),
            "{} of {}, {:?}",
            now.len(),
            was.len(),
            &now[..now.len().min(20)]
        );
    }
    let end = go_back(g.home(), &g.stores, &|_| {}, &|_| {}, |r| {
        r.give_up(&|_| false)
    });
    assert_eq!(end.unwrap(), End::Done);
    assert!(std::fs::read(&g.stores[0].1).unwrap() == was);
}

#[test]
fn a_tool_begins_empty_only_if_the_user_agrees() {
    let g = GoingBack::new();
    g.damage(0);
    assert!(!g.killed_at(0, "emptied").success());
    let folder = g.backup("floor").parent().unwrap().to_owned();
    std::fs::remove_dir_all(folder).unwrap();
    let agreed = std::cell::Cell::new(false);
    let said = std::cell::Cell::new(0);
    let waits = |w: &Waits| {
        let Waits::Store { tool, why } = w else {
            panic!("{w:?}")
        };
        assert_eq!((tool.as_str(), why), ("floor", &Problem::NothingLeft));
        assert_eq!(journal::commands(g.home()), Commands::Wait);
        said.set(said.get() + 1);
        agreed.set(true);
    };
    let end = go_back(g.home(), &g.stores, &|_| {}, &waits, |r| {
        r.give_up(&|tool| tool == "floor" && agreed.get())
    });
    assert_eq!((end.unwrap(), said.get()), (End::Done, 1));
}

#[test]
fn it_looks_again_after_each_wait() {
    let g = GoingBack::new();
    // The first try fails, and while it waits, somebody opens the store.
    let folder = g.backup("floor").parent().unwrap().to_owned();
    let may = |m| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(m)).unwrap();
    };
    may(0o500);
    let open = std::cell::RefCell::new(None);
    let saw = std::cell::RefCell::new(vec![]);
    let waits = |w: &Waits| match w {
        Waits::Store { .. } => {
            may(0o700);
            let c = Connection::open(&g.stores[0].1).unwrap();
            let _: i64 = c
                .query_row("SELECT count(*) FROM notes", [], |r| r.get(0))
                .unwrap();
            *open.borrow_mut() = Some(c);
            saw.borrow_mut().push("could not");
        }
        Waits::Open(_) => {
            assert_eq!(store::about(&g.stores[0].1).unwrap().0, 5, "not touched");
            open.borrow_mut().take();
            saw.borrow_mut().push("open");
        }
        Waits::Lock => {}
    };
    go_back(g.home(), &g.stores, &|_| {}, &waits, |r| r.run()).unwrap();
    assert_eq!(*saw.borrow(), ["could not", "open"]);
    g.all_back("after both");
}

/// The folder of the backups is gone, and so are all of them.
#[test]
fn every_tool_whose_backup_is_gone_is_named() {
    let g = GoingBack::new();
    std::fs::remove_dir_all(g.backup("floor").parent().unwrap()).unwrap();
    let end = go_back(g.home(), &g.stores, &|_| {}, &|_| {}, |r| r.run()).unwrap();
    let all: Vec<String> = g.stores.iter().map(|(t, _)| t.clone()).collect();
    assert!(
        all.len() > 1 && matches!(&end, End::NoBackup { tools, .. } if *tools == all),
        "{end:?}"
    );
}
