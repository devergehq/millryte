//! The app hands an update to its helper: two real processes, the second one started by the played service manager.

// Only for the folder.
#[allow(dead_code)]
mod budget;
mod service;

use millryte::update::handover::{receive, Door};
use millryte::update::helper;
use millryte::update::jobs::{Found, Job, Jobs};
use millryte::update::lock::{Alone, Lock};
use service::Pretend;
use std::io::Error;
use std::path::Path;
use std::time::{Duration, Instant};

const ME: &str = "test.millryte.hand";
const S: fn(u64) -> Duration = Duration::from_secs;

/// Plays the helper. What it does is in the file `how`.
#[test]
#[ignore = "only started by the tests in here"]
fn the_other_process() {
    let home = std::env::args().next_back().unwrap();
    let home = Path::new(&home);
    let Ok(how) = std::fs::read_to_string(home.join("how")) else {
        return;
    };
    let id = if how == "another update" { "bb" } else { "aa" };
    let fine = |lock: Option<&Alone>| {
        if how == "not fine" {
            return Err(Error::other("the plan is gone"));
        }
        std::fs::write(
            home.join("got"),
            if lock.is_some() { "lock" } else { "none" },
        )
    };
    let got = receive(home, id, S(10), fine);
    if let Err(e) = &got {
        std::fs::write(home.join("error"), e.to_string()).unwrap();
        // As one that macOS does not start again.
        std::process::exit(0);
    }
    let _lock = got.unwrap();
    std::fs::write(home.join("ready"), "").unwrap();
    loop {
        std::thread::park();
    }
}

struct World {
    dir: tempfile::TempDir,
    jobs: Pretend,
    door: Door,
}

impl World {
    fn new(how: &str) -> World {
        let dir = tempfile::tempdir_in(budget::short()).unwrap();
        let door = Door::open(dir.path()).unwrap();
        std::fs::write(dir.path().join("how"), how).unwrap();
        let w = World {
            dir,
            jobs: Pretend::new(),
            door,
        };
        w.jobs.add(&w.job(ME)).unwrap();
        w
    }

    fn home(&self) -> &Path {
        self.dir.path()
    }

    fn job(&self, label: &str) -> Job {
        let args = ["--exact", "the_other_process", "--ignored", "--"];
        let mut args = args.map(str::to_owned).to_vec();
        // The test program takes this for a filter, and skips nothing by it.
        args[3] = self.home().to_str().unwrap().into();
        Job {
            label: label.into(),
            program: std::env::current_exe().unwrap(),
            args,
        }
    }

    fn there(&self, f: &str) -> bool {
        let end = Instant::now() + S(10);
        while !self.home().join(f).exists() {
            if Instant::now() > end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }
}

fn free(home: &Path) -> bool {
    Lock::open(home).unwrap().try_alone().is_ok()
}

/// A program that another test starts at this moment has a copy of the open file for an instant.
#[track_caller]
fn becomes_free(home: &Path) {
    let end = Instant::now() + S(5);
    while !free(home) {
        assert!(Instant::now() < end, "the lock is held");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_lock_goes_over_and_stays_when_the_app_is_gone() {
    // Also with a lock that is open for reading only, as in a sandbox that may not write there.
    for read_only in [false, true] {
        let w = World::new("");
        let mut lock = Lock::open(w.home()).unwrap();
        if read_only {
            let f = std::fs::File::open(w.home().join("lock")).unwrap();
            let fd = std::os::fd::OwnedFd::from(f);
            lock = Alone::received(w.home(), fd).unwrap().unlock();
        }
        let lock = lock.try_alone().unwrap();
        let met = w.door.wait(&w.jobs, ME, "aa", S(10)).unwrap();
        met.hand(Some(&lock), S(10)).unwrap();
        assert!(w.there("ready"));
        assert_eq!(
            std::fs::read_to_string(w.home().join("got")).unwrap(),
            "lock"
        );
        // The app ends.
        drop(lock);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!free(w.home()), "read only: {read_only}");
        // And the helper: then it is free.
        w.jobs.remove(ME).unwrap();
        becomes_free(w.home());
    }
}

#[test]
fn without_a_store_that_changes_there_is_no_lock() {
    let w = World::new("");
    let met = w.door.wait(&w.jobs, ME, "aa", S(10)).unwrap();
    met.hand(None, S(10)).unwrap();
    assert!(w.there("ready"));
    assert_eq!(
        std::fs::read_to_string(w.home().join("got")).unwrap(),
        "none"
    );
    becomes_free(w.home());
}

#[test]
fn a_helper_that_is_not_ready_is_noticed() {
    let w = World::new("not fine");
    let met = w.door.wait(&w.jobs, ME, "aa", S(10)).unwrap();
    assert!(met.hand(None, S(10)).is_err());
    assert!(w.there("error") && !w.home().join("ready").exists());
}

#[test]
fn a_helper_of_another_update_is_sent_away() {
    let w = World::new("another update");
    let e = w.door.wait(&w.jobs, ME, "aa", S(2)).err().unwrap();
    assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
    assert!(w.there("error"));
}

#[test]
fn only_the_process_that_macos_names_is_let_in() {
    let w = World::new("");
    w.jobs.remove(ME).unwrap();
    // The same program with the right id, but another job.
    w.jobs.add(&w.job("test.millryte.stranger")).unwrap();
    let e = w.door.wait(&w.jobs, ME, "aa", S(2)).err().unwrap();
    assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
    assert!(!w.home().join("ready").exists());
    assert_eq!(w.jobs.find(ME), Found::Gone);
    let at = helper::folder(w.home()).join("hand");
    assert!(at.exists());
    drop(w.door);
    assert!(!at.exists());
}
