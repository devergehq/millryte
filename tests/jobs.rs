//! What an update relies on in macOS's service manager. The same test for the real one and for the one that tests play, so
//! that the two cannot drift apart.

mod launchd;
mod service;

use launchd::JobFolder;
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
/// and keeps its file in a folder of its own, so that nothing is left for the next login.
#[test]
#[ignore = "adds a job to this Mac's service manager for some seconds"]
fn the_real_one() {
    let label = format!("test.millryte.jobs-{}", std::process::id());
    let folder = JobFolder::new(&label);
    let real = Launchd {
        files: folder.path.clone(),
    };
    let tidy = Tidy(&real, label.clone());
    what_an_update_relies_on(&real, &label);
    drop(tidy);
    assert_eq!(real.find(&label), Found::Gone);
}

/// In place of `launchctl`: writes down what it was asked, and has no job.
fn no_jobs(d: &Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let file = d.join("launchctl");
    std::fs::write(&file, "#!/bin/sh\necho \"$@\" >> \"$0.asked\"\nexit 113\n").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    file
}

fn folders(d: &Path) -> Vec<std::path::PathBuf> {
    let all = std::fs::read_dir(d).unwrap().map(|f| f.unwrap().path());
    all.filter(|p| p.is_dir()).collect()
}

/// Both files that `Launchd` can leave.
fn fill(folder: &JobFolder, label: &str) {
    std::fs::write(folder.path.join(format!("{label}.plist")), "").unwrap();
    std::fs::write(folder.path.join(format!(".{label}.new")), "").unwrap();
}

fn only_its_own_job_was_ended(d: &Path, label: &str) {
    let job = format!("gui/{}/{label}", unsafe { libc::getuid() });
    let asked = std::fs::read_to_string(d.join("launchctl.asked")).unwrap();
    assert_eq!(asked, format!("bootout {job}\nprint {job}\n"));
}

#[test]
fn the_folder_of_a_job_file_goes_with_the_test() {
    let d = tempfile::tempdir().unwrap();
    let label = "test.millryte.folder";
    let folder = JobFolder::at(d.path(), label, &no_jobs(d.path()));
    fill(&folder, label);
    assert_eq!(folders(d.path()), std::slice::from_ref(&folder.path));
    drop(folder);
    assert!(folders(d.path()).is_empty());
    only_its_own_job_was_ended(d.path(), label);
}

/// It starts itself again, and kills that one.
#[test]
fn the_folder_of_a_job_file_goes_also_when_the_test_is_killed() {
    const HERE: &str = "MILLRYTE_TEST_JOB_FOLDER";
    let label = "test.millryte.killed";
    if let Some(d) = std::env::var_os(HERE) {
        let d = Path::new(&d);
        let folder = JobFolder::at(d, label, &d.join("launchctl"));
        fill(&folder, label);
        std::fs::write(d.join("ready"), "").unwrap();
        std::thread::sleep(S(60));
        return;
    }
    let d = tempfile::tempdir().unwrap();
    no_jobs(d.path());
    let name = "the_folder_of_a_job_file_goes_also_when_the_test_is_killed";
    let mut other = std::process::Command::new(std::env::current_exe().unwrap())
        .args([name, "--exact"])
        .env(HERE, d.path())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    soon("it has its folder", || {
        d.path().join("ready").exists().then_some(())
    });
    assert_eq!(folders(d.path()).len(), 1);
    other.kill().unwrap();
    other.wait().unwrap();
    soon("the folder goes", || {
        folders(d.path()).is_empty().then_some(())
    });
    only_its_own_job_was_ended(d.path(), label);
}
