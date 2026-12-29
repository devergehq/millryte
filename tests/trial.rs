//! What `scripts/trial.sh end` removes and stops, in a made-up home folder. And which app a tool of a trial asks for a sign-in.
//!
//! **A trial may be running on this Mac, and no test can touch it**: each runs a copy of the script with another identifier, folder and
//! ports, and `launchctl` is a stand-in there. So nothing here can name the trial's own.

#[allow(dead_code)]
mod budget;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// The lines of the script that say what is the trial's own.
const ITS_OWN: [&str; 5] = [
    "ID=test.millryte.trial2",
    "NAME=millryte-trial2",
    "PORTS=(28421 28422 28423 28424)",
    "LINK=47342 ",
    "PLACE=/Users/Shared ",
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
            format!("PLACE='{}' ", at.join("home").display()),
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
        for its in [
            "millryte.trial",
            "millryte-trial",
            "2842",
            "47342",
            "/Users/Shared",
        ] {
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
        self.script("end")
    }

    fn script(&self, what: &str) -> (bool, String) {
        let done = self.command(&[what]).output().unwrap();
        let said = [done.stdout, done.stderr].concat();
        (done.status.success(), String::from_utf8_lossy(&said).into())
    }

    fn command(&self, args: &[&str]) -> Command {
        let bin = self.dir.path().join("bin");
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let mut c = Command::new("/bin/bash");
        c.arg(self.dir.path().join("end.sh"))
            .args(args)
            .env("HOME", &self.home)
            .env("PATH", path);
        c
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
    let locked = t.own.join("floor.db");
    std::fs::write(&locked, "").unwrap();
    // As the Finder's "Locked" does it.
    let flags = |f: &str| {
        let done = Command::new("/usr/bin/chflags")
            .arg(f)
            .arg(&locked)
            .status();
        assert!(done.unwrap().success());
    };
    flags("uchg");
    let (well, said) = t.end();
    flags("nouchg");
    assert!(!well && said.contains("LEFT  folder"), "{said}");
    t.ends_clean();
}

/// A Mac that has joined another one has such folders in the place of its own records.
#[test]
fn a_folder_that_can_only_be_read_is_deleted_as_well() {
    let t = Trial::new();
    let folder = t.own.join(".floor");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("Where these records are.txt"), "").unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    t.ends_clean();
}

const WALL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/trial-tool.c");

/// A program made of these files, for a trial with this folder.
fn made(to: &Path, own: &Path, from: &[&Path]) {
    let mut c = Command::new("/usr/bin/cc");
    c.args(["-Wall", "-Werror"])
        .arg(format!("-DDIR=\"{}\"", own.display()));
    let done = c.arg("-o").arg(to).args(from).status().unwrap();
    assert!(done.success(), "{}", to.display());
}

#[test]
fn check_refuses_a_tool_that_was_built_without_the_wall() {
    let t = Trial::new();
    let helpers = t.own.join("Millryte.app/Contents/Helpers");
    for d in [&helpers, &t.own.join("tmp")] {
        std::fs::create_dir_all(d).unwrap();
    }
    let bare = t.dir.path().join("bare.c");
    std::fs::write(&bare, "int main(void) { return 0; }").unwrap();
    let wall = Path::new(WALL);
    made(&helpers.join("floor"), &t.own, &[&bare, wall]);
    made(&helpers.join("rulebook"), &t.own, &[&bare]);
    let says = |at: &str| {
        write_program(&helpers.join("millryte"), &format!("echo '{at}'"));
        let said = t.script("check").1;
        said.contains("ok    it asks only its own stand-in, and never this user's Allele")
    };
    let own = t.own.join(".millryte/stand-in-allele.sock");
    assert!(says(own.to_str().unwrap()));
    assert!(!says("/somebody/.allele/control.sock"));
    let (well, said) = t.script("check");
    assert!(!well, "{said}");
    for line in [
        "ok    floor shuts itself in",
        "ok    floor can reach nothing outside of it",
        "FAIL  rulebook shuts itself in",
        "FAIL  rulebook can reach nothing outside of it",
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
}

/// `ditto` puts what it unpacks among whatever is there already.
#[test]
fn check_refuses_a_folder_with_something_old_in_it() {
    let t = Trial::new();
    let own_folder = |t: &Trial| {
        let said = t.script("check").1;
        said.contains("ok    it was unpacked into a folder of its own")
    };
    for d in ["Millryte.app", "tmp"] {
        std::fs::create_dir(t.own.join(d)).unwrap();
    }
    for f in ["build", "trial.sh"] {
        std::fs::write(t.own.join(f), "this one\n").unwrap();
    }
    assert!(own_folder(&t));
    std::fs::create_dir(t.own.join(".floor")).unwrap();
    assert!(!own_folder(&t), "records from before");
    // `show` leaves this, and from then on the tools' records are there.
    std::fs::write(t.own.join("shown"), "this one\n").unwrap();
    assert!(own_folder(&t));
    std::fs::write(t.own.join("shown"), "another one\n").unwrap();
    assert!(!own_folder(&t), "an older copy was shown here");
}

/// The wall, linked into a program that tries to get out.
#[test]
fn a_tool_of_the_trial_reaches_nothing_outside_its_folder() {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().canonicalize().unwrap();
    let (own, other) = (at.join("own"), at.join("other"));
    for d in [&own.join("tmp"), &other] {
        std::fs::create_dir_all(d).unwrap();
    }
    let from = Path::new(WALL);
    let inside = at.join("inside.c");
    let made = |wall: &Path, name: &str| {
        made(&at.join(name), &own, &[&inside, wall]);
        at.join(name)
    };
    let said = |program: &Path, args: &[&str]| {
        let mut c = Command::new(program);
        let o = c.args(args).env("GH_TOKEN", "made-up").output().unwrap();
        let all = [o.stdout, o.stderr].concat();
        (o.status.code(), String::from_utf8_lossy(&all).into_owned())
    };
    std::fs::write(
        &inside,
        r#"#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
int main(int n, char **a) {
  if (n == 2 && a[1][0] == '-') return puts("floor 1.2.3") < 0;
  if (open("made", O_CREAT | O_WRONLY, 0600) < 0) return 1;
  if (open(a[1], O_CREAT | O_WRONLY, 0600) >= 0 || errno != EPERM) return 2;
  if (getenv("GH_TOKEN")) return 3;
  execl("/usr/bin/git", "git", "--version", NULL);
  if (errno != EPERM) return 4;
  puts(getenv("HOME"));
  return n != 2;
}"#,
    )
    .unwrap();
    let tool = made(from, "floor");
    assert_eq!(
        said(&tool, &["--version"]),
        (Some(0), "floor 1.2.3\n".into())
    );
    let kept = format!("floor is kept in {}\n", own.display());
    assert_eq!(said(&tool, &["--kept-in"]), (Some(0), kept));
    let out = other.join("no");
    let home = format!("{}\n", own.display());
    assert_eq!(said(&tool, &[out.to_str().unwrap()]), (Some(0), home));
    assert!(own.join("made").exists() && !out.exists());

    // Whatever starts before main() could open a file before the wall is up, in whichever order the linker has put the two.
    let early = at.join("early.c");
    let opens = "#include <fcntl.h>\n__attribute__((constructor)) static void e(void) { open(\"/etc/hosts\", O_RDONLY); }";
    std::fs::write(&early, opens).unwrap();
    for files in [[&early, from], [from, &early]] {
        let two = at.join("two");
        self::made(&two, &own, &[&inside, files[0], files[1]]);
        let (code, says) = said(&two, &["--kept-in"]);
        assert!(code == Some(78) && says.contains("runs before"), "{says}");
    }

    // Without one of the rules it does not start.
    let text = std::fs::read_to_string(from).unwrap();
    let home = r#"(subpath \"%s\") (subpath \"/Users\")"#;
    for (rule, instead, why) in [
        (home, r#"(literal \"%s/no\")"#, "read the home folder"),
        (r#" (subpath \"/Users\")"#, "", "read other home folders"),
        (r#" (subpath \"/Volumes\")"#, "", "read other disks"),
        ("(deny file-write*)", "", "write outside"),
        ("(deny network-outbound)", "", "connect to something"),
        ("(deny process-exec*)", "", "start other programs"),
        ("(deny lsopen)", "", "have macOS open"),
        ("(deny appleevent-send)", "", "send Apple events"),
        ("(deny signal)", "", "send signals"),
        (
            r#"(deny mach-lookup (global-name \"au.com.deverge.millryte.links\"))"#,
            "",
            "ask the installed Millryte",
        ),
    ] {
        assert_eq!(text.matches(rule).count(), 1, "{rule}");
        let c = at.join("without.c");
        std::fs::write(&c, text.replace(rule, instead)).unwrap();
        let (code, says) = said(&made(&c, "without"), &["--kept-in"]);
        assert!(code == Some(78) && says.contains(why), "{rule}: {says}");
    }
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

/// The stand-in for Allele, and a made-up `sessions.sock` that passes on what it is asked, as the app does: a notice only once.
#[test]
fn a_notice_that_is_given_twice_is_counted_by_the_stand_in() {
    let t = Trial::new();
    let folder = t.own.join(".millryte");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("mac.json"), r#"{"id":"here"}"#).unwrap();
    // The path of a socket may have only 103 bytes.
    let short = tempfile::tempdir_in(budget::short()).unwrap();
    let near = short.path().join("m");
    symlink(&folder, &near).unwrap();
    let starts = || {
        let mut c = t.command(&["allele"]);
        Runs(c.stdout(Stdio::null()).spawn().unwrap())
    };
    let mut stand_in = starts();
    let allele = near.join("stand-in-allele.sock");
    let end = Instant::now() + Duration::from_secs(20);
    while UnixStream::connect(&allele).is_err() {
        assert!(Instant::now() < end, "the stand-in does not answer");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut second = starts();
    assert!(second.ends(), "a second one runs beside the first");
    assert!(!second.0.wait().unwrap().success());

    let ask = |line: &str| {
        let mut c = UnixStream::connect(&allele).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        c.write_all(format!("{line}\n").as_bytes()).unwrap();
        let mut said = String::new();
        BufReader::new(c).read_line(&mut said).unwrap();
        said
    };
    let hello = ask(r#"{"op":"hello","capabilities":["observe","prompt"]}"#);
    assert!(
        hello.contains(r#""granted":["observe","prompt"]"#),
        "{hello}"
    );
    let other = ask(r#"{"op":"sessions_prompt","session_id":"x","prompt":"made up: tea"}"#);
    assert!(other.contains("session_not_found"), "{other}");
    let count = |word: &str| t.command(&["typed", word]).status().unwrap().success();
    assert!(!count("tea"), "it was not given yet");

    let l = UnixListener::bind(near.join("sessions.sock")).unwrap();
    let app = std::thread::spawn(move || {
        let mut heard = vec![];
        for c in l.incoming().take(3) {
            let mut c = c.unwrap();
            let mut line = String::new();
            BufReader::new(&c).read_line(&mut line).unwrap();
            let says = match line.contains("sessions_list") {
                true => r#"{"macs":[{"id":"here","reached":true},{"id":"far","reached":true}]}"#,
                false => r#"{"result":"prompted"}"#,
            };
            c.write_all(format!("{says}\n").as_bytes()).unwrap();
            heard.push(line);
        }
        heard
    });
    let done = t.command(&["notice", "tea"]).output().unwrap();
    assert!(done.status.success(), "{done:?}");
    let heard = app.join().unwrap();
    assert!(heard[1].contains(r#""mac":"far""#), "{heard:?}");
    assert_eq!(heard[1], heard[2], "the same notice with the same id");
    ask(&heard[1]);
    assert!(count("tea"));
    ask(&heard[2]);
    assert!(!count("tea"), "it was given twice");

    // It goes with the folder.
    std::fs::remove_file(t.own.join("trial")).unwrap();
    assert!(stand_in.ends(), "the stand-in did not end");
}

/// Runs one function of the script, and says whether it ended well, and what it said.
fn only(t: &Trial, function: &str, with: [&Path; 2]) -> (bool, String) {
    let text = std::fs::read_to_string(t.dir.path().join("end.sh")).unwrap();
    let last = "\nmain \"$@\"";
    assert_eq!(text.matches(last).count(), 1);
    let parts = t.dir.path().join("parts.sh");
    std::fs::write(&parts, text.replace(last, "")).unwrap();
    let done = Command::new("/bin/bash")
        .args(["-c", ". \"$0\"; \"$@\""])
        .arg(parts)
        .arg(function)
        .args(with)
        .env("HOME", &t.home)
        .output()
        .unwrap();
    let said = [done.stdout, done.stderr].concat();
    (done.status.success(), String::from_utf8_lossy(&said).into())
}

const SERVICE: &str = "const SERVICE: &CStr = c\"au.com.deverge.millryte.links\";\n";
const APP: &str =
    "const APP: &str = \"anchor apple generic and identifier \\\"au.com.deverge.millryte\\\"\";\n";

#[test]
fn a_tool_of_a_trial_asks_the_app_of_the_trial_and_differs_in_nothing_else() {
    let t = Trial::new();
    let git = |at: &Path, what: &[&str]| {
        let done = Command::new("git").arg("-C").arg(at).args(what).output();
        assert!(done.unwrap().status.success(), "{what:?}");
    };
    let good = format!("{SERVICE}{APP}");
    let no_app = "const APP: &str = \"another\";\n";
    let elsewhere = "// It asks au.com.deverge.millryte.links.\n";
    for (n, (link, main, changed, says)) in [
        (good.clone(), "", "", ""),
        (format!("{good}{SERVICE}"), "", "", "once each"),
        (APP.to_owned(), "", "", "once each"),
        (format!("{SERVICE}{no_app}"), "", "", "once each"),
        (good.clone(), "", "// new\n", "more than two lines"),
        (good.clone(), elsewhere, "", "in another place"),
    ]
    .into_iter()
    .enumerate()
    {
        // The function takes the folder's name for the tool's, too.
        let at = t.dir.path().join(format!("tool-{n}"));
        std::fs::create_dir_all(at.join("src")).unwrap();
        std::fs::write(at.join("src/link.rs"), &link).unwrap();
        std::fs::write(at.join("src/main.rs"), main).unwrap();
        git(&at, &["init", "-q", "--template="]);
        git(&at, &["add", "."]);
        if !changed.is_empty() {
            std::fs::write(at.join("src/main.rs"), changed).unwrap();
        }
        let (well, said) = only(&t, "asks_this_one", [&at, &at]);
        assert_eq!(well, says.is_empty(), "{n}: {said}");
        assert!(said.contains(says), "{n}: {said}");
        if well {
            let now = std::fs::read_to_string(at.join("src/link.rs")).unwrap();
            assert_eq!(now, link.replace("au.com.deverge.millryte", &t.id));
        }
    }
}

#[test]
fn a_finished_tool_that_would_ask_another_app_is_noticed() {
    let t = Trial::new();
    let (real, id) = ("au.com.deverge.millryte", &t.id);
    let wall = format!("(deny \"{real}.links\") {real}.links ");
    let wall = &*wall;
    let its = format!("{id}.links identifier \"{id}\" ");
    let (tool, keeps) = (t.dir.path().join("tool"), t.dir.path().join("wall.o"));
    for (program, in_wall, well) in [
        (format!("{wall}{its}"), wall, true),
        (format!("{wall}{its}{real}.links"), wall, false),
        (format!("{wall}{its}identifier \"{real}\""), wall, false),
        (format!("{wall}{id}.links"), wall, false),
        (format!("{wall}identifier \"{id}\""), wall, false),
        // Without what keeps it in.
        (its.clone(), wall, false),
        (its.clone(), "", false),
    ] {
        std::fs::write(&tool, &program).unwrap();
        std::fs::write(&keeps, in_wall).unwrap();
        let (is, said) = only(&t, "asks_no_other", [&tool, &keeps]);
        assert_eq!(is, well, "{program}: {said}");
    }
}
