//! What `scripts/trial.sh end` removes and stops, in a made-up home folder. Nothing is signed or started here but a small program.

use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

const ID: &str = "test.millryte.trial1";

fn run(home: &Path, what: &str) -> Output {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/trial.sh");
    let mut c = Command::new("/bin/bash");
    c.arg(script).arg(what).env("HOME", home);
    c.output().unwrap()
}

/// A program at this place that waits until it is stopped.
fn waits(at: &Path) -> Child {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_stand-in"), at).unwrap();
    started(Command::new(at))
}

/// It reads its start line from its input, and that never comes.
fn started(mut c: Command) -> Child {
    c.args(["serve", "--from-app"]).stdin(Stdio::piped());
    c.spawn().unwrap()
}

#[test]
fn the_end_of_a_trial_takes_only_what_is_its_own() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().canonicalize().unwrap();
    let own = home.join("millryte-trial");
    // Its name begins like the trial's.
    let other = home.join("millryte-trial-2");
    let mut mine = waits(&own.join("Millryte.app/Contents/Helpers/floor"));
    let mut foreign = waits(&other.join("floor"));
    // As macOS starts the app: its folder is not in what `ps` says.
    let app = "Contents/MacOS/Millryte";
    let at = own.join("Millryte.app").join(app);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_stand-in"), &at).unwrap();
    let mut c = Command::new("/bin/sh");
    c.current_dir(own.join("Millryte.app"));
    c.args(["-c", &format!("exec {app} \"$@\""), "sh"]);
    let mut app = started(c);

    // Without the mark it is not the trial's folder.
    assert!(!run(&home, "end").status.success());
    std::fs::write(own.join("trial"), "another\n").unwrap();
    assert!(!run(&home, "end").status.success());
    assert!(own.exists() && mine.try_wait().unwrap().is_none());

    std::fs::write(own.join("trial"), format!("{ID}\n")).unwrap();
    let done = run(&home, "end");
    let said = [done.stdout, done.stderr].concat();
    let said = String::from_utf8_lossy(&said).into_owned();
    // It has its signal, and on a busy Mac it can take a moment to be gone.
    let stopped = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        mine.try_wait().unwrap().is_some() && app.try_wait().unwrap().is_some()
    });
    let lives = foreign.try_wait().unwrap().is_none();
    for c in [&mut mine, &mut app, &mut foreign] {
        let _ = (c.kill(), c.wait());
    }
    assert!(said.contains("ok    no folder is left"), "{said}");
    assert!(stopped && !own.exists(), "{said}");
    assert!(lives && other.join("floor").exists(), "{said}");
}

#[test]
fn a_link_in_the_place_of_the_trial_is_left_alone() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().canonicalize().unwrap();
    let real = home.join("important");
    std::fs::create_dir(&real).unwrap();
    std::fs::write(real.join("trial"), format!("{ID}\n")).unwrap();
    symlink(&real, home.join("millryte-trial")).unwrap();
    assert!(!run(&home, "end").status.success());
    assert!(real.join("trial").exists() && home.join("millryte-trial").exists());
}
