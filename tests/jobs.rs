//! What an update relies on in macOS's service manager. The same test for the real one and for the one that tests play, so
//! that the two cannot drift apart.

mod service;

use millryte::update::jobs::{self, Found, Job, Jobs, Launchd};
use std::path::Path;
use std::time::{Duration, Instant};

const S: fn(u64) -> Duration = Duration::from_secs;

fn soon<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + S(30);
    loop {
        if let Some(t) = f() {
            return t;
        }
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn script(d: &Path, label: &str, text: &str) -> Job {
    let file = d.join("job.sh");
    std::fs::write(&file, text).unwrap();
    Job {
        label: label.into(),
        program: "/bin/sh".into(),
        args: vec![file.to_str().unwrap().into()],
    }
}

fn what_an_update_relies_on(jobs: &dyn Jobs, label: &str) {
    let d = tempfile::tempdir().unwrap();
    let running = || match jobs.find(label) {
        Found::There(p) => p,
        _ => None,
    };
    assert_eq!(jobs.find(label), Found::Gone);
    assert!(jobs.restart(label).is_err(), "no such job");
    jobs.remove(label).unwrap();

    // It runs at once, and a second one with its name is refused.
    let job = script(d.path(), label, "exec sleep 600\n");
    jobs.add(&job).unwrap();
    let first = soon("starts at once", running);
    assert!(jobs.add(&job).is_err());
    assert_eq!(running(), Some(first), "and the first goes on");

    // Killed, it comes back.
    unsafe { libc::kill(first, libc::SIGKILL) };
    let second = soon("comes back", || running().filter(|p| *p != first));

    // Restarted, it is another process, with what is in place now.
    script(d.path(), label, "echo new > \"$0.new\"\nexec sleep 600\n");
    jobs.restart(label).unwrap();
    let third = soon("starts again", || running().filter(|p| *p != second));
    assert_ne!(first, third);
    soon("the new one", || {
        d.path().join("job.sh.new").exists().then_some(())
    });

    // Removed, it is gone with its process.
    jobs::removed(jobs, label, S(20)).unwrap();
    assert_eq!(jobs.find(label), Found::Gone);
    soon("its process ends", || {
        (unsafe { libc::kill(third, 0) } != 0).then_some(())
    });

    // One that ends with 0 is not started again, and the job stays.
    let count = "echo x >> \"$0.count\"\n";
    let job = script(d.path(), label, &format!("{count}exit 0\n"));
    let times =
        || std::fs::read_to_string(d.path().join("job.sh.count")).map_or(0, |s| s.len() / 2);
    jobs.add(&job).unwrap();
    soon("runs", || (times() == 1).then_some(()));
    std::thread::sleep(S(3));
    assert_eq!((times(), jobs.find(label)), (1, Found::There(None)));
    jobs::removed(jobs, label, S(20)).unwrap();

    // One that ends with anything else is.
    jobs.add(&script(d.path(), label, &format!("{count}exit 3\n")))
        .unwrap();
    soon("again and again", || (times() >= 3).then_some(()));
    jobs::removed(jobs, label, S(20)).unwrap();
}

#[test]
fn the_one_that_tests_play() {
    let label = "test.millryte.pretend";
    let p = service::Pretend::new();
    what_an_update_relies_on(&p, label);
    p.switch(label, false);
    let d = tempfile::tempdir().unwrap();
    let job = script(d.path(), label, "exec sleep 600\n");
    assert!(p.add(&job).is_err(), "switched off");
    p.switch(label, true);
    p.add(&job).unwrap();
}

/// Removes the job also when the test fails.
struct Tidy<'a>(&'a Launchd, String);

impl Drop for Tidy<'_> {
    fn drop(&mut self) {
        let _ = jobs::removed(self.0, &self.1, S(20));
    }
}

/// `cargo test --test jobs -- --ignored`. It gives the real service manager a job with a name of its own for some seconds,
/// and keeps its file in a temporary folder, so that nothing is left for the next login.
#[test]
#[ignore = "adds a job to this Mac's service manager for some seconds"]
fn the_real_one() {
    let d = tempfile::tempdir().unwrap();
    let real = Launchd {
        files: d.path().to_owned(),
    };
    let label = format!("test.millryte.jobs-{}", std::process::id());
    let tidy = Tidy(&real, label.clone());
    what_an_update_relies_on(&real, &label);
    drop(tidy);
    assert_eq!(real.find(&label), Found::Gone);
}
