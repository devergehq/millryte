//! Which agent session a program belongs to. The sessions are made up: this test plays one, with a record of itself.

mod budget;

use budget::Budget;
use millryte::update::sessions::{whose, Session, Whose};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const COMMAND: &str = env!("CARGO_BIN_EXE_millryte");
const HELPER: &str = env!("CARGO_BIN_EXE_millryte-helper");
/// Long, because a busy Mac is slow. What the app waits is shorter.
const LIMIT: Duration = Duration::from_secs(30);

/// Ends with the test, and no other program does.
struct Runs(Child);

impl Drop for Runs {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct World {
    dir: tempfile::TempDir,
    _budget: Budget,
}

impl World {
    /// The most programs that the test has at once: those that it starts, and the one that is asked about them.
    fn new(programs: usize) -> World {
        let budget = Budget::take(programs);
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("records")).unwrap();
        World {
            dir,
            _budget: budget,
        }
    }

    fn records(&self) -> PathBuf {
        self.dir.path().join("records")
    }

    fn record(&self, text: &str) {
        let at = self.records().join(format!("{}.json", me()));
        std::fs::write(at, text).unwrap();
    }

    /// As Claude Code writes it, with more in it than is read.
    fn session(&self, name: &str, start: &str) {
        let r = serde_json::json!({
            "pid": me(), "name": name, "procStart": start, "cwd": "/somewhere/website",
            "sessionId": "0", "version": "9.9.9", "kind": "interactive",
        });
        self.record(&r.to_string());
    }

    fn ask(&self, pids: &[i32]) -> Vec<Whose> {
        whose(
            Path::new(COMMAND),
            &self.records(),
            self.dir.path(),
            pids,
            LIMIT,
        )
    }

    fn of(&self, c: &Runs) -> Option<Session> {
        let all = self.ask(&[pid(c)]);
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].pid, pid(c));
        all[0].session.clone()
    }
}

fn me() -> i32 {
    std::process::id() as i32
}

fn pid(c: &Runs) -> i32 {
    c.0.id() as i32
}

/// What macOS says about when this test began, in UTC.
fn began() -> String {
    let mut ps = Command::new("/bin/ps");
    ps.args(["-o", "lstart=", "-p", &me().to_string()]);
    let out = ps.env("TZ", "UTC").env("LC_ALL", "C").output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().into()
}

fn sleeps() -> Runs {
    Runs(Command::new("/bin/sleep").arg("120").spawn().unwrap())
}

fn website(name: &str) -> Option<Session> {
    Some(Session {
        pid: me(),
        name: name.into(),
        project: Some("website".into()),
    })
}

#[test]
fn a_program_is_found_to_be_a_sessions_also_through_a_shell() {
    let w = World::new(4);
    w.session("Fix the login", &began());
    let direct = sleeps();
    assert_eq!(w.of(&direct), website("Fix the login"));
    // The shell stays, because it has something to do afterwards.
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", "/bin/sleep 120 & echo $!; wait; true"]);
    let mut shell = Runs(shell.stdout(Stdio::piped()).spawn().unwrap());
    let mut line = String::new();
    let mut out = BufReader::new(shell.0.stdout.take().unwrap());
    out.read_line(&mut line).unwrap();
    let below: i32 = line.trim().parse().unwrap();
    let all = w.ask(&[below, pid(&direct)]);
    unsafe { libc::kill(below, libc::SIGKILL) };
    let names: Vec<_> = all.iter().map(|w| w.session.clone()).collect();
    assert_eq!(names, [website("Fix the login"), website("Fix the login")]);
}

#[test]
fn the_helper_answers_like_the_command() {
    let w = World::new(2);
    w.session("Fix the login", &began());
    let c = sleeps();
    let all = whose(
        Path::new(HELPER),
        &w.records(),
        w.dir.path(),
        &[pid(&c)],
        LIMIT,
    );
    assert_eq!(all, w.ask(&[pid(&c)]));
    assert_eq!(all[0].session, website("Fix the login"));
}

#[test]
fn a_record_that_does_not_fit_is_no_session() {
    let w = World::new(2);
    let c = sleeps();
    assert_eq!(w.of(&c), None, "no record");
    // The number was used before by another program.
    w.session("Older", "Thu Jan 1 00:00:00 1970");
    assert_eq!(w.of(&c), None, "another start");
    let other = serde_json::json!({"pid": 1, "name": "Other", "procStart": began()});
    let long = serde_json::json!({
        "pid": me(), "procStart": began(), "name": "x".repeat(1 << 20),
    });
    let nameless = serde_json::json!({"pid": me(), "procStart": began()});
    let blank = serde_json::json!({"pid": me(), "procStart": began(), "name": "\n"});
    for r in [other, long, nameless, blank] {
        w.record(&r.to_string());
        assert_eq!(w.of(&c), None, "{:.80}", r.to_string());
    }
    for r in ["", "{", "[]", "null"] {
        w.record(r);
        assert_eq!(w.of(&c), None, "{r}");
    }
    std::fs::remove_file(w.records().join(format!("{}.json", me()))).unwrap();
    std::fs::create_dir(w.records().join(format!("{}.json", me()))).unwrap();
    assert_eq!(w.of(&c), None, "a folder");
    std::fs::remove_dir(w.records().join(format!("{}.json", me()))).unwrap();
    // Reading it would wait for ever.
    let pipe = w.records().join(format!("{}.json", me()));
    assert!(Command::new("/usr/bin/mkfifo")
        .arg(&pipe)
        .status()
        .unwrap()
        .success());
    assert_eq!(w.of(&c), None, "a pipe");
}

#[test]
fn a_name_from_outside_stays_text() {
    let w = World::new(2);
    let c = sleeps();
    w.session("Fix\n{\"pid\":1}\u{202e} \"it\" $(id)", &began());
    assert_eq!(w.of(&c), website("Fix {\"pid\":1} \"it\" $(id)"));
}

#[test]
fn a_restart_helps_only_if_the_same_path_is_the_launcher_now() {
    let w = World::new(3);
    let (tool, launcher) = (w.dir.path().join("floor"), w.dir.path().join("launcher"));
    symlink("/bin/sleep", &tool).unwrap();
    let c = Runs(Command::new(&tool).arg("120").spawn().unwrap());
    let restart = || w.ask(&[pid(&c)])[0].restart;
    assert!(!restart(), "there is no launcher");
    std::fs::write(&launcher, "x").unwrap();
    assert!(!restart(), "it is still the old one");
    std::fs::remove_file(&tool).unwrap();
    assert!(!restart(), "nothing is there");
    symlink(&launcher, w.dir.path().join("elsewhere")).unwrap();
    assert!(!restart(), "a link in another place");
    symlink(&launcher, &tool).unwrap();
    assert!(restart());
    assert!(!w.ask(&[pid(&sleeps())])[0].restart, "another program");
}

#[test]
fn without_an_answer_in_time_nobody_is_named_and_the_program_goes_on() {
    let w = World::new(2);
    w.session("Fix the login", &began());
    let mut c = sleeps();
    let slow = w.dir.path().join("slow");
    std::fs::write(
        &slow,
        "#!/bin/sh\n[ \"$1\" = warm ] && exit\nexec sleep 60\n",
    )
    .unwrap();
    std::fs::set_permissions(&slow, PermissionsExt::from_mode(0o755)).unwrap();
    // macOS looks through a new program before its first start.
    assert!(Command::new(&slow).arg("warm").status().unwrap().success());
    let t = Instant::now();
    let limit = Duration::from_secs(1);
    let all = whose(&slow, &w.records(), w.dir.path(), &[pid(&c)], limit);
    assert_eq!(all, []);
    assert!(t.elapsed() < Duration::from_secs(10));
    let gone = whose(
        &w.dir.path().join("none"),
        &w.records(),
        w.dir.path(),
        &[1],
        LIMIT,
    );
    assert_eq!(gone, []);
    assert!(w.of(&c).is_some());
    assert!(c.0.try_wait().unwrap().is_none(), "nobody ends it");
}
