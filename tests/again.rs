//! An update that is open, with nobody to finish it: the app gives macOS the helper's job again. That the update then ends
//! whole, from every step, is in `tests/program.rs`.

use millryte::update::again::{Again, Seen, Went};
use millryte::update::jobs::{Found, Job, Jobs, Refused};
use millryte::update::{begin, helper_job, no_helper};
use std::io::{Error, ErrorKind, Result};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

const APP: &str = "test.millryte.again";
const OPEN: &str = r#"{"format":1,"state":"swapped","owner":"helper","swaps":1,"from":"1.2.0","to":"1.3.0","update":"u","stores":[]}"#;

/// Holds the jobs, and starts none.
#[derive(Default)]
struct Macos {
    jobs: Mutex<Vec<(Job, Option<i32>)>>,
    added: Mutex<usize>,
    asked: Mutex<usize>,
    /// What it says to every job.
    no: Option<fn() -> Error>,
    unknown: bool,
}

impl Jobs for Macos {
    fn find(&self, label: &str) -> Found {
        if self.unknown {
            return Found::Unknown;
        }
        let all = self.jobs.lock().unwrap();
        let one = all.iter().find(|(j, _)| j.label == label);
        one.map_or(Found::Gone, |(_, pid)| Found::There(*pid))
    }
    fn add(&self, job: &Job) -> Result<()> {
        *self.asked.lock().unwrap() += 1;
        let mut all = self.jobs.lock().unwrap();
        if let Some(no) = &self.no {
            return Err(no());
        }
        if all.iter().any(|(j, _)| j.label == job.label) {
            return Err(Error::from(ErrorKind::AlreadyExists));
        }
        all.push((job.clone(), None));
        *self.added.lock().unwrap() += 1;
        Ok(())
    }
    fn restart(&self, _: &str) -> Result<()> {
        unreachable!()
    }
    fn remove(&self, label: &str) -> Result<()> {
        self.jobs.lock().unwrap().retain(|(j, _)| j.label != label);
        Ok(())
    }
}

fn home(journal: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("journal.json"), journal).unwrap();
    let helpers = dir.path().join("App.app/Contents/Helpers");
    std::fs::create_dir_all(&helpers).unwrap();
    std::fs::write(helpers.join("millryte-helper"), "whole, from the app").unwrap();
    dir
}

fn whole(p: &Path) -> Option<String> {
    std::fs::read_to_string(p)
        .ok()
        .filter(|t| t.starts_with("whole"))
}

fn again<'a>(home: &'a Path, place: &'a Path, macos: &'a Macos) -> Again<'a> {
    Again {
        home,
        identifier: APP,
        place,
        jobs: macos,
        sealed: &whole,
        no_process: Duration::from_millis(100),
        seen: Seen::default(),
    }
}

#[test]
fn a_missing_helper_is_taken_from_this_app_unless_the_copy_is_whole() {
    for (copy, then) in [
        (None, "whole, from the app"),
        (Some("damaged"), "whole, from the app"),
        (Some("whole, the first one"), "whole, the first one"),
    ] {
        let dir = home(OPEN);
        let (h, place, macos) = (dir.path(), dir.path().join("App.app"), Macos::default());
        let to = begin::helper_copy(h);
        if let Some(text) = copy {
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(&to, text).unwrap();
        }
        assert_eq!(again(h, &place, &macos).look(), Went::Registered);
        assert_eq!(std::fs::read_to_string(&to).unwrap(), then);
        let (job, _) = macos.jobs.lock().unwrap()[0].clone();
        assert_eq!(job.label, helper_job(APP));
        assert_eq!(job.program, to, "never the one inside the app");
    }
}

#[test]
fn nothing_is_touched_unless_a_known_journal_belongs_to_a_missing_helper() {
    let newer = OPEN.replace("\"format\":1", "\"format\":2");
    let ours = OPEN.replace("\"owner\":\"helper\"", "\"owner\":\"app\"");
    for journal in [newer.as_str(), &ours, "torn"] {
        let dir = home(journal);
        let (place, macos) = (dir.path().join("App.app"), Macos::default());
        assert_eq!(again(dir.path(), &place, &macos).look(), Went::Fine);
        assert_eq!(*macos.added.lock().unwrap(), 0, "{journal}");
        assert!(!dir.path().join("update").exists(), "{journal}");
        let now = std::fs::read_to_string(dir.path().join("journal.json")).unwrap();
        assert_eq!(now, journal);
    }
    let dir = home(OPEN);
    let place = dir.path().join("App.app");
    let macos = Macos {
        unknown: true,
        ..Macos::default()
    };
    assert_eq!(again(dir.path(), &place, &macos).look(), Went::Fine);
    assert_eq!(*macos.added.lock().unwrap(), 0, "it may be there");
}

#[test]
fn there_is_only_one_however_many_look() {
    let dir = home(OPEN);
    let (place, macos) = (dir.path().join("App.app"), Macos::default());
    // Only one app runs in a folder, so the copying needs no more than that. The jobs belong to macOS.
    std::fs::create_dir_all(dir.path().join("update")).unwrap();
    std::fs::write(begin::helper_copy(dir.path()), "whole").unwrap();
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                let went = again(dir.path(), &place, &macos).look();
                assert!(matches!(went, Went::Fine | Went::Registered), "{went:?}");
            });
        }
    });
    assert_eq!(*macos.added.lock().unwrap(), 1);
}

#[test]
fn a_job_that_never_runs_is_renewed_once_and_then_the_user_is_told() {
    let dir = home(OPEN);
    let (place, macos) = (dir.path().join("App.app"), Macos::default());
    let mut a = again(dir.path(), &place, &macos);
    let wait = || std::thread::sleep(Duration::from_millis(110));
    assert_eq!(a.look(), Went::Registered);
    assert_eq!(a.look(), Went::Fine, "it may just be starting");
    wait();
    assert_eq!(a.look(), Went::Registered);
    assert_eq!(a.look(), Went::Fine);
    wait();
    assert_eq!(a.look(), Went::Fine, "twice as long now");
    wait();
    assert_eq!(a.look(), Went::Off);
    assert_eq!(a.look(), Went::Off, "it does not come and go");
    // Switched on.
    macos.jobs.lock().unwrap()[0].1 = Some(1);
    assert_eq!(a.look(), Went::Fine);
}

#[test]
fn a_job_is_left_alone_until_its_update_is_over_and_then_taken_away() {
    let over = r#"{"format":1,"state":"none","owner":"app","swaps":2,"stores":[]}"#;
    let next = OPEN
        .replace("\"owner\":\"helper\"", "\"owner\":\"app\"")
        .replace("swapped", "trying");
    for (journal, pid, done, left) in [
        (OPEN, None, false, 1),
        (next.as_str(), None, true, 1),
        (over, Some(1), false, 1),
        (over, None, true, 0),
    ] {
        let dir = home(journal);
        let (place, macos) = (dir.path().join("App.app"), Macos::default());
        macos.add(&begin::job(dir.path(), APP, &place)).unwrap();
        macos.jobs.lock().unwrap()[0].1 = pid;
        let mut a = again(dir.path(), &place, &macos);
        a.tidy();
        assert_eq!(
            macos.jobs.lock().unwrap().len(),
            1,
            "not at once: {journal}"
        );
        std::thread::sleep(Duration::from_millis(110));
        assert_eq!(a.tidy(), done, "{journal}");
        assert_eq!(macos.jobs.lock().unwrap().len(), left, "{journal}");
    }
}

#[test]
fn a_refusal_and_a_helper_that_is_not_whole_are_said() {
    let dir = home(OPEN);
    let place = dir.path().join("App.app");
    // A file that cannot be written is not the user's switch.
    let macos = Macos {
        no: Some(|| Error::from(ErrorKind::StorageFull)),
        ..Macos::default()
    };
    let failed = again(dir.path(), &place, &macos).look();
    assert!(matches!(failed, Went::Failed(_)), "{failed:?}");
    let macos = Macos {
        no: Some(|| Error::other(Refused("no".into()))),
        ..Macos::default()
    };
    let mut a = again(dir.path(), &place, &macos);
    let off = a.look();
    assert_eq!(off, Went::Off);
    // Each try can be a note of macOS on the screen. The pause is 200 ms now, and then 400.
    let begin = std::time::Instant::now();
    while begin.elapsed() < Duration::from_millis(500) {
        assert_eq!(a.look(), Went::Off);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(*macos.asked.lock().unwrap(), 2);
    assert!(no_helper(&off).unwrap().login_items);

    let dir = home(OPEN);
    let place = dir.path().join("App.app");
    std::fs::write(place.join("Contents/Helpers/millryte-helper"), "changed").unwrap();
    let macos = Macos::default();
    let failed = again(dir.path(), &place, &macos).look();
    assert!(matches!(failed, Went::Failed(_)), "{failed:?}");
    assert_eq!(*macos.added.lock().unwrap(), 0);
    assert!(!no_helper(&failed).unwrap().login_items);
}
