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

/// `d`: for what the jobs read and write.
fn what_an_update_relies_on(jobs: &dyn Jobs, label: &str, d: &Path) {
    let running = || match jobs.find(label) {
        Found::There(p) => p,
        _ => None,
    };
    assert_eq!(jobs.find(label), Found::Gone);
    assert!(jobs.restart(label).is_err(), "no such job");
    jobs.remove(label).unwrap();

    // It runs at once, and a second one with its name is refused.
    let job = script(d, label, "exec sleep 600\n");
    jobs.add(&job).unwrap();
    let first = soon("starts at once", running);
    assert!(jobs.add(&job).is_err());
    assert_eq!(running(), Some(first), "and the first goes on");

    // Killed, it comes back.
    unsafe { libc::kill(first, libc::SIGKILL) };
    let second = soon("comes back", || running().filter(|p| *p != first));

    // Restarted, it is another process, with what is in place now.
    script(d, label, "echo new > \"$0.new\"\nexec sleep 600\n");
    jobs.restart(label).unwrap();
    let third = soon("starts again", || running().filter(|p| *p != second));
    assert_ne!(first, third);
    soon("the new one", || {
        d.join("job.sh.new").exists().then_some(())
    });

    // Removed, it is gone with its process.
    jobs::removed(jobs, label, S(20)).unwrap();
    assert_eq!(jobs.find(label), Found::Gone);
    soon("its process ends", || {
        (unsafe { libc::kill(third, 0) } != 0).then_some(())
    });

    // One that ends with 0 is not started again, and the job stays.
    let count = "echo x >> \"$0.count\"\n";
    let job = script(d, label, &format!("{count}exit 0\n"));
    let times = || std::fs::read_to_string(d.join("job.sh.count")).map_or(0, |s| s.len() / 2);
    jobs.add(&job).unwrap();
    soon("runs", || (times() == 1).then_some(()));
    std::thread::sleep(S(3));
    assert_eq!((times(), jobs.find(label)), (1, Found::There(None)));
    jobs::removed(jobs, label, S(20)).unwrap();

    // One that ends with anything else is.
    jobs.add(&script(d, label, &format!("{count}exit 3\n")))
        .unwrap();
    soon("again and again", || (times() >= 3).then_some(()));
    jobs::removed(jobs, label, S(20)).unwrap();
}

#[test]
fn the_one_that_tests_play() {
    let label = "test.millryte.pretend";
    let p = service::Pretend::new();
    let d = tempfile::tempdir().unwrap();
    what_an_update_relies_on(&p, label, d.path());
    p.switch(label, false);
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
/// and keeps all of it in a folder of its own, so that nothing is left for the next login.
#[test]
#[ignore = "adds a job to this Mac's service manager for some seconds"]
fn the_real_one() {
    let folder = JobFolder::new("jobs", "");
    let label = folder.label.clone();
    let real = Launchd {
        files: folder.path.clone(),
    };
    let tidy = Tidy(&real, label.clone());
    what_an_update_relies_on(&real, &label, &folder.path);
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

/// As a job leaves it: with folders, and files in them.
fn fill(folder: &Path) {
    std::fs::create_dir_all(folder.join("home/logs")).unwrap();
    std::fs::write(folder.join("home/logs/a"), "").unwrap();
    std::fs::write(folder.join(".job.new"), "").unwrap();
}

fn only_its_own_job_was_ended(d: &Path, name: &str) {
    let job = format!("gui/{}/test.millryte.{name}", unsafe { libc::getuid() });
    let asked = std::fs::read_to_string(d.join("launchctl.asked")).unwrap();
    assert_eq!(asked, format!("bootout {job}\nprint {job}\n"));
}

#[test]
fn the_folder_of_a_job_goes_with_the_test() {
    let d = tempfile::tempdir().unwrap();
    let folder = JobFolder::at(d.path(), &no_jobs(d.path()), "folder", "one");
    fill(&folder.path);
    assert_eq!(folders(d.path()), std::slice::from_ref(&folder.path));
    drop(folder);
    assert!(folders(d.path()).is_empty());
    only_its_own_job_was_ended(d.path(), &format!("folder-{}-one", std::process::id()));
}

/// It starts itself again, and kills that one.
#[test]
fn the_folder_of_a_job_goes_also_when_the_test_is_killed() {
    const HERE: &str = "MILLRYTE_TEST_JOB_FOLDER";
    if let Some(d) = std::env::var_os(HERE) {
        let d = Path::new(&d);
        let folder = JobFolder::at(d, &d.join("launchctl"), "killed", "");
        fill(&folder.path);
        std::fs::write(d.join("ready"), "").unwrap();
        std::thread::sleep(S(60));
        return;
    }
    let d = tempfile::tempdir().unwrap();
    no_jobs(d.path());
    let name = "the_folder_of_a_job_goes_also_when_the_test_is_killed";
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
    only_its_own_job_was_ended(d.path(), &format!("killed-{}", other.id()));
}

/// Killed before it has heard that there is a folder: nobody reads what the keeper says.
#[test]
fn the_folder_of_a_job_goes_also_when_nobody_waits_for_it() {
    let d = tempfile::tempdir().unwrap();
    let launchctl = no_jobs(d.path());
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let name = format!("nobody-{}", std::process::id());
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/job-folder.sh");
    let mut keeper = std::process::Command::new(script);
    keeper.arg("keep").args([d.path(), &launchctl]).arg(&name);
    keeper.stdin(std::process::Stdio::null()).stdout(writer);
    let o = keeper.output().unwrap();
    assert!(folders(d.path()).is_empty(), "{o:?}");
    // It was there: only then is its job ended.
    only_its_own_job_was_ended(d.path(), &name);
}

/// The process that has ended for sure: a child that was waited for.
fn ended() -> u32 {
    let mut c = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    c.wait().unwrap();
    c.id()
}

/// Its keeper was killed too, or the Mac was switched off.
#[test]
fn the_next_test_removes_what_a_killed_one_has_left_and_nothing_else() {
    let d = tempfile::tempdir().unwrap();
    let at = |n: &str| d.path().join(format!("millryte-test-job-file.{n}"));
    let (dead, me) = (ended(), std::process::id());
    let left = at(&format!("left-{dead}-one"));
    let stay = [
        at(&format!("left-{me}")),
        at(&format!("left-{dead}-one.txt")),
        at(&format!("LEFT-{dead}")),
        at("notes"),
        at(""),
        d.path().join(format!("left-{dead}")),
    ];
    for f in stay.iter().chain([&left]) {
        std::fs::create_dir(f).unwrap();
        fill(f);
    }
    // A link with such a name, and one inside a folder that goes: what they lead to stays.
    let link = at(&format!("link-{dead}"));
    std::os::unix::fs::symlink(&stay[3], &link).unwrap();
    std::os::unix::fs::symlink(&stay[3], left.join("to")).unwrap();

    let folder = JobFolder::at(d.path(), &no_jobs(d.path()), "folder", "");
    assert!(!left.exists());
    only_its_own_job_was_ended(d.path(), &format!("left-{dead}-one"));
    drop(folder);
    for f in &stay {
        assert!(f.join("home/logs/a").exists(), "{}", f.display());
    }
    assert!(link.is_symlink());
}

/// It would go on writing there.
#[test]
fn the_folder_stays_while_its_job_does_not_end() {
    let d = tempfile::tempdir().unwrap();
    let launchctl = no_jobs(d.path());
    let name = format!("left-{}", ended());
    let left = d.path().join(format!("millryte-test-job-file.{name}"));
    std::fs::create_dir(&left).unwrap();
    std::fs::write(&launchctl, "#!/bin/sh\nexit 0\n").unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/job-folder.sh");
    let o = std::process::Command::new(script)
        .arg("remove")
        .env("JOB_FOLDER_TRIES", "2")
        .args([d.path(), &launchctl])
        .arg(&name)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&o.stderr);
    assert!(
        !o.status.success() && said.contains("does not end"),
        "{said}"
    );
    assert!(left.exists());
}
