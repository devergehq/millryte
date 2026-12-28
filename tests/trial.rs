//! What `scripts/trial.sh end` removes and stops, in a made-up home folder.
//!
//! **A trial may be running on this Mac, and no test can touch it**: each runs a copy of the script with another identifier, folder and
//! ports, and `launchctl` is a stand-in there. So nothing here can name the trial's own.

use std::net::TcpListener;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// The lines of the script that say what is the trial's own.
const ITS_OWN: [&str; 4] = [
    "ID=test.millryte.trial1",
    "NAME=millryte-trial",
    "PORTS=(28411 28412 28413 28414)",
    "LINK=47342 ",
];

struct Trial {
    dir: TempDir,
    home: PathBuf,
    /// Its folder.
    own: PathBuf,
    id: String,
}

impl Trial {
    fn new() -> Trial {
        Trial::with_ports_held().0
    }

    /// Its ports are in use until the listeners are dropped. So nothing else can have them before that.
    fn with_ports_held() -> (Trial, Vec<TcpListener>) {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().canonicalize().unwrap();
        let n = format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed));
        let (id, name) = (format!("test.millryte.no-trial-{n}"), "made-up");
        let held: Vec<_> = (0..5)
            .map(|_| TcpListener::bind("127.0.0.1:0").unwrap())
            .collect();
        let port = |n: usize| held[n].local_addr().unwrap().port();
        let new = [
            format!("ID={id}"),
            format!("NAME={name}"),
            format!("PORTS=({} {} {} {})", port(0), port(1), port(2), port(3)),
            format!("LINK={} ", port(4)),
        ];
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/trial.sh");
        let mut text = std::fs::read_to_string(from).unwrap();
        for (old, new) in ITS_OWN.iter().zip(&new) {
            let line = |t: &str| t.lines().filter(|l| l.starts_with(old)).count();
            assert_eq!(line(&text), 1, "{old}");
            text = text.replacen(&format!("\n{old}"), &format!("\n{new}"), 1);
        }
        let lines = text.lines().filter(|l| !l.trim_start().starts_with('#'));
        let lines = lines.collect::<Vec<_>>().join("\n");
        for its in ["millryte.trial", "millryte-trial", "2841", "47342"] {
            assert!(!lines.contains(its), "the copy still names {its}");
        }
        let patience = "\nPATIENCE=20 ";
        assert!(text.contains(patience));
        let text = text.replace(patience, "\nPATIENCE=3 ");
        std::fs::write(at.join("end.sh"), text).unwrap();
        let home = at.join("home");
        let own = home.join(name);
        for d in [&own, &at.join("bin"), &at.join("caches"), &at.join("temp")] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(own.join("trial"), format!("{id}\n")).unwrap();
        let t = Trial { dir, home, own, id };
        t.no_job();
        let (caches, temp) = (at.join("caches"), at.join("temp"));
        t.says(
            "getconf",
            &format!(
                "case $1 in *CACHE*) echo '{}/' ;; *) echo '{}/' ;; esac",
                caches.display(),
                temp.display()
            ),
        );
        (t, held)
    }

    /// A stand-in for a command of macOS.
    fn says(&self, command: &str, script: &str) {
        let at = self.dir.path().join("bin").join(command);
        write_program(&at, script);
    }

    fn as_ever(&self, command: &str) {
        std::fs::remove_file(self.dir.path().join("bin").join(command)).unwrap();
    }

    fn no_job(&self) {
        self.says("launchctl", "echo 'Could not find service'; exit 113");
    }

    /// Whether it ended well, and what it said.
    fn end(&self) -> (bool, String) {
        let bin = self.dir.path().join("bin");
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let mut c = Command::new("/bin/bash");
        c.arg(self.dir.path().join("end.sh")).arg("end");
        let done = c
            .env("HOME", &self.home)
            .env("PATH", path)
            .output()
            .unwrap();
        let said = [done.stdout, done.stderr].concat();
        (done.status.success(), String::from_utf8_lossy(&said).into())
    }

    fn ends_clean(&self) -> String {
        let (well, said) = self.end();
        assert!(
            well && !self.own.exists() && !said.contains("LEFT"),
            "{said}"
        );
        said
    }
}

fn write_program(at: &Path, script: &str) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Stopped with the test, whatever becomes of that.
struct Runs(Child);

impl Runs {
    fn still(&mut self) -> bool {
        self.0.try_wait().unwrap().is_none()
    }

    /// It has its signal, and on a busy Mac it can take a moment to be gone.
    fn ends(&mut self) -> bool {
        let until = Instant::now() + Duration::from_secs(10);
        while self.still() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        !self.still()
    }
}

impl Drop for Runs {
    fn drop(&mut self) {
        let _ = (self.0.kill(), self.0.wait());
    }
}

/// A program at this place that waits until it is stopped: it reads its start line from its input, and that never comes.
fn runs(at: &Path) -> Runs {
    put(at);
    started(Command::new(at))
}

/// The same as macOS starts an app: its folder is not in what `ps` says.
fn runs_from(folder: &Path, program: &str) -> Runs {
    put(&folder.join(program));
    let mut c = Command::new("/bin/sh");
    c.current_dir(folder);
    c.args(["-c", &format!("exec {program} \"$@\""), "sh"]);
    started(c)
}

fn put(at: &Path) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_stand-in"), at).unwrap();
}

fn started(mut c: Command) -> Runs {
    c.args(["serve", "--from-app"]).stdin(Stdio::piped());
    Runs(c.spawn().unwrap())
}

#[test]
fn the_end_of_a_trial_takes_only_what_is_its_own() {
    let t = Trial::new();
    // Its name begins like the trial's.
    let other = t.home.join("made-up-2/floor");
    let mut foreign = runs(&other);
    let app = t.own.join("Millryte.app");
    let mut its = [
        runs(&app.join("Contents/Helpers/floor")),
        runs_from(&app, "Contents/MacOS/Millryte"),
        runs_from(&app, "Contents/Helpers/rulebook"),
    ];
    let traces = ["caches/ID", "temp/ID.not-started"];
    let traces = traces.map(|p| t.dir.path().join(p.replace("ID", &t.id)));
    traces.iter().for_each(|p| std::fs::write(p, "").unwrap());

    // Without the mark it is not the trial's folder.
    for mark in ["", "test.millryte.another\n"] {
        std::fs::write(t.own.join("trial"), mark).unwrap();
        assert!(!t.end().0);
        assert!(t.own.exists() && its.iter_mut().all(Runs::still));
    }
    std::fs::write(t.own.join("trial"), format!("{}\n", t.id)).unwrap();
    let said = t.ends_clean();
    assert!(its.iter_mut().all(Runs::ends), "{said}");
    assert!(foreign.still() && other.exists(), "{said}");
    assert!(traces.iter().all(|p| !p.exists()), "{said}");
}

#[test]
fn a_link_in_the_place_of_the_trial_is_left_alone() {
    let t = Trial::new();
    let real = t.home.join("important");
    std::fs::rename(&t.own, &real).unwrap();
    symlink(&real, &t.own).unwrap();
    assert!(!t.end().0);
    assert!(real.join("trial").exists() && t.own.exists());
}

/// "I could not look" is not "there is nothing". `lsof` says nothing and gives 1 in both cases.
#[test]
fn a_command_that_fails_is_not_taken_for_nothing_there() {
    let t = Trial::new();
    let app = t.own.join("Millryte.app");
    let mut it = runs_from(&app, "Contents/MacOS/Millryte");
    for (command, how, says) in [
        ("ps", "exit 1", "failed with 1"),
        ("ps", "exit 0", "failed with 0"),
        ("lsof", "exit 1", "failed with 1"),
        ("lsof", "exec /bin/sleep 60", "no answer"),
        (
            "launchctl",
            "echo 'Domain does not support'; exit 125",
            "failed with 125",
        ),
        (
            "launchctl",
            "echo 'Something else'; exit 113",
            "failed with 113",
        ),
        ("launchctl", "exec /bin/sleep 60", "no answer"),
    ] {
        t.says(command, how);
        let (well, said) = t.end();
        assert!(!well && said.contains(says), "{command} {how}: {said}");
        assert!(
            said.contains(&format!("`{command}` could not say")),
            "{said}"
        );
        assert!(
            !said.contains("ok ") && !said.contains(" is left"),
            "{said}"
        );
        assert!(it.still() && app.exists(), "{command} {how}: {said}");
        if command == "launchctl" {
            t.no_job();
        } else {
            t.as_ever(command);
        }
    }
    t.ends_clean();
    assert!(it.ends());
}

#[test]
fn an_app_that_does_not_answer_does_not_hold_up_the_end() {
    let t = Trial::new();
    let app = t.own.join("Millryte.app/Contents/MacOS/Millryte");
    write_program(&app, "exec /bin/sleep 60");
    let from = Instant::now();
    let said = t.ends_clean();
    assert!(said.contains("the app gave no answer"), "{said}");
    assert!(from.elapsed() < Duration::from_secs(30), "{said}");
}

#[test]
fn the_folder_stays_until_macos_has_given_up_the_login_item() {
    let t = Trial::new();
    let gone = t.dir.path().join("gone");
    let (id, gone) = (&t.id, gone.display());
    let job = |bootout: &str| {
        format!(
            "case \"$1 $2\" in
              print*/{id}) [ -e '{gone}' ] || exit 0 ;;
              bootout*/{id}) {bootout} ;;
              print*/au.com.deverge.millryte) ;;
              *) echo \"$*\" >> '{gone}.wrong' ;;
            esac
            echo 'Could not find service'; exit 113"
        )
    };
    t.says("launchctl", &job("exit 5"));
    let (well, said) = t.end();
    assert!(
        !well && t.own.exists() && said.contains("login item"),
        "{said}"
    );
    t.says("launchctl", &job(&format!("touch '{gone}'; exit 0")));
    t.ends_clean();
    assert!(
        !t.dir.path().join("gone.wrong").exists(),
        "it asked for another one"
    );
}

#[test]
fn what_cannot_be_deleted_is_said_and_the_next_time_ends_it() {
    let t = Trial::new();
    let locked = t.own.join("data");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("floor.db"), "").unwrap();
    let may = |mode| std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode));
    may(0o500).unwrap();
    let (well, said) = t.end();
    may(0o700).unwrap();
    assert!(!well && said.contains("LEFT  folder"), "{said}");
    t.ends_clean();
}

#[test]
fn a_port_that_is_still_in_use_is_said() {
    let (t, mut held) = Trial::with_ports_held();
    // One is enough. The others are free again, and if another program takes one of them, it is named as well.
    held.truncate(1);
    let (well, said) = t.end();
    let me = std::process::id().to_string();
    let mut who = said
        .lines()
        .filter_map(|l| l.strip_prefix("LEFT  port in use: "))
        .flat_map(str::split_whitespace);
    assert!(!well && who.any(|pid| pid == me), "{said}");
}
