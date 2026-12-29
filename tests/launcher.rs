//! The launcher behind the commands on PATH, in a folder of its own. The names of files, the journal and the variables
//! are written out here and not taken from the code: a launcher and an app can be one version apart, so these must not
//! change without anyone noticing.

mod budget;
mod quit;

use budget::Budget;
use millryte::config::Config;
use millryte::update::lock::{Alone, Lock};
use std::ffi::{CString, OsStr};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const MS: fn(u64) -> Duration = Duration::from_millis;

/// `LAUNCHER` names the one of another release: see "At each release" in docs/app.md.
fn launcher() -> PathBuf {
    let other = std::env::var_os("LAUNCHER");
    other.map_or(env!("CARGO_BIN_EXE_launcher").into(), PathBuf::from)
}

/// The user's home folder, an app in it, and the four links in `bin`. Every tool is bash: a test says what it does.
struct Mac(tempfile::TempDir, #[allow(dead_code)] Budget);

impl Mac {
    fn new() -> Mac {
        Mac::with(2)
    }

    /// For a test that runs so many programs at once.
    fn with(programs: usize) -> Mac {
        let dir = tempfile::tempdir_in(budget::short()).unwrap();
        let m = Mac(dir, Budget::take(programs));
        for d in [".millryte", "bin", "M.app/Contents/Helpers"] {
            std::fs::create_dir_all(m.at(d)).unwrap();
        }
        std::fs::copy(launcher(), m.at(".millryte/launcher")).unwrap();
        // macOS checks a new program at its first start, which can take longer than a test waits. By its own name it only
        // says that it is no tool.
        let first = Command::new(m.at(".millryte/launcher")).output().unwrap();
        assert_eq!(first.status.code(), Some(64));
        symlink(m.at("M.app"), m.at(".millryte/app")).unwrap();
        for t in ["drafting-desk", "review-desk", "floor", "rulebook"] {
            symlink("/bin/bash", m.at("M.app/Contents/Helpers").join(t)).unwrap();
            symlink(m.at(".millryte/launcher"), m.at("bin").join(t)).unwrap();
        }
        m
    }

    fn at(&self, p: &str) -> PathBuf {
        self.0.path().join(p)
    }

    fn command(&self, name: &str) -> Command {
        let mut c = Command::new(self.at("bin").join(name));
        c.env("HOME", self.0.path())
            .env("LAUNCHER_PATIENCE_MS", "1500")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for v in [
            "MILLRYTE_HOME",
            "MILLRYTE_SAFE_MODE",
            "MILLRYTE_LOCK_FD",
            "MILLRYTE_SWAPS",
        ] {
            c.env_remove(v);
        }
        c
    }

    /// The Floor, which does this.
    fn floor(&self, script: &str) -> Command {
        let mut c = self.command("floor");
        c.args(["-c", script]);
        c
    }

    fn journal(&self, text: &str) {
        // As it is written: a new file, and a rename.
        std::fs::write(self.at(".millryte/j"), text).unwrap();
        std::fs::rename(self.at(".millryte/j"), self.at(".millryte/journal.json")).unwrap();
    }

    fn says(&self, state: &str, swaps: u64, store_changes: bool) {
        let stores = if store_changes {
            r#"[{"tool":"floor","from":4,"to":5}]"#
        } else {
            "[]"
        };
        self.journal(&format!(r#"{{"format":1,"state":"{state}","owner":"helper","swaps":{swaps},"from":"1.2.0","to":"1.3.0","stores":{stores}}}"#));
    }

    /// Take the lock alone, as an update does. A process that another test is just starting has our open files for a
    /// moment, so a lock that was let go here can be held a little longer.
    fn update(&self) -> Option<Alone> {
        let end = Instant::now() + MS(2000);
        loop {
            match self.lock().try_alone() {
                Ok(l) => return Some(l),
                Err(_) if Instant::now() > end => return None,
                Err(_) => std::thread::sleep(MS(5)),
            }
        }
    }

    fn lock(&self) -> Lock {
        Lock::open(&self.at(".millryte")).unwrap()
    }
}

/// Hand this open file on, as one of the tools does.
fn hand(c: &mut Command, l: &Lock) {
    let fd = l.as_fd().as_raw_fd();
    c.env("MILLRYTE_LOCK_FD", fd.to_string());
    unsafe {
        c.pre_exec(move || {
            libc::fcntl(fd, libc::F_SETFD, 0);
            Ok(())
        });
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

#[track_caller]
fn stopped(c: &mut Command, code: i32, why: &str) {
    let o = c.output().unwrap();
    let e = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(code), "{e}");
    assert!(e.starts_with("floor: ") && e.contains(why), "{e}");
    assert_eq!(e.lines().count(), 1, "{e}");
    assert!(o.stdout.is_empty(), "the tool ran");
}

fn waits(c: &mut Child, how_long: Duration) -> bool {
    std::thread::sleep(how_long);
    c.try_wait().unwrap().is_none()
}

#[test]
fn a_command_that_starts_while_the_app_replaces_its_link_runs() {
    let m = Mac::new();
    // macOS checks a new program at its first start, which takes longer than this test waits.
    assert!(m.floor("true").status().unwrap().success());
    let link = m.at(".millryte/app");
    // Reading what is no link fails as it does at that moment.
    std::fs::remove_file(&link).unwrap();
    std::fs::write(&link, "").unwrap();
    let mut c = m.floor("echo ran").spawn().unwrap();
    std::thread::sleep(MS(300));
    assert!(c.try_wait().unwrap().is_none(), "it gave up at once");
    symlink(m.at("M.app"), m.at(".millryte/new")).unwrap();
    std::fs::rename(m.at(".millryte/new"), &link).unwrap();
    let o = c.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success() && o.stdout == b"ran\n", "{said}");
}

#[test]
fn it_is_as_if_the_tool_had_been_started_itself() {
    let m = Mac::new();
    let script = r#"printf '[%s]' "$0" "$@"; echo; pwd; echo $PPID; cat; echo oops >&2; env | grep -v '^_=' | sort; exit 7"#;
    let run = |program: PathBuf| {
        let mut c = m.floor(script);
        let mut direct = Command::new(program);
        direct
            .arg0("my name")
            .args(c.get_args())
            .args(["", "a b", "*", "--json"])
            .arg(OsStr::from_bytes(b"not \xff text"))
            .current_dir("/usr")
            .env_clear()
            .envs([("HOME", m.0.path().as_os_str()), ("X", OsStr::new("a\nb"))])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c.stdin(Stdio::null());
        let mut p = direct.spawn().unwrap();
        std::io::Write::write_all(&mut p.stdin.take().unwrap(), b"from the caller\n").unwrap();
        p.wait_with_output().unwrap()
    };
    let without = run("/bin/bash".into());
    let with = run(m.at("bin/floor"));
    assert_eq!(with.status.code(), Some(7));
    assert_eq!(
        (with.status, &with.stderr),
        (without.status, &without.stderr)
    );
    let text = String::from_utf8_lossy(&with.stdout);
    let (ours, rest): (Vec<_>, Vec<_>) = text.lines().partition(|l| l.starts_with("MILLRYTE_"));
    assert_eq!(
        rest,
        String::from_utf8_lossy(&without.stdout)
            .lines()
            .collect::<Vec<_>>()
    );
    assert_eq!(ours, ["MILLRYTE_LOCK_FD=3", "MILLRYTE_SWAPS=0"]);

    // The same process, so signals and the caller's look at its parents work as before.
    let p = m.floor("echo $$; kill -TERM $$").spawn().unwrap();
    let id = p.id();
    let o = p.wait_with_output().unwrap();
    assert_eq!(
        (out(&o), o.status.signal()),
        (id.to_string(), Some(libc::SIGTERM))
    );
}

#[test]
fn the_links_own_name_says_which_tool() {
    let m = Mac::new();
    for t in ["drafting-desk", "review-desk", "floor", "rulebook"] {
        let p = m.at("M.app/Contents/Helpers").join(t);
        std::fs::remove_file(&p).unwrap();
        std::fs::write(&p, format!("#!/bin/sh\necho I am {t}\n")).unwrap();
        std::fs::set_permissions(&p, PermissionsExt::from_mode(0o755)).unwrap();
        let o = m.command(t).arg0("floor").output().unwrap();
        assert_eq!(out(&o), format!("I am {t}"));
    }
    symlink(m.at("bin/floor"), m.at("bin/fl")).unwrap();
    let held = m.update().unwrap();
    for (name, program) in [("fl", "bin/fl"), ("launcher", ".millryte/launcher")] {
        let mut c = m.command("floor");
        let o = Command::new(m.at(program))
            .envs(c.arg("x").get_envs().filter_map(|(k, v)| Some((k, v?))))
            .output()
            .unwrap();
        let e = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(64), "{e}");
        assert!(
            e.starts_with(&format!("{name}: ")) && e.contains("floor, rulebook"),
            "{e}"
        );
    }
    drop(held);
}

#[test]
fn who_runs_and_who_waits() {
    let m = Mac::new();
    let run = || {
        out(&m
            .floor("echo ran $MILLRYTE_SWAPS")
            .env("LAUNCHER_PATIENCE_MS", "150")
            .output()
            .unwrap())
    };
    assert_eq!(run(), "ran 0", "no journal");
    for state in [
        "none",
        "trying",
        "holding",
        "backing_up",
        "ready",
        "swapped",
        "going_back",
        "done",
    ] {
        for store_changes in [false, true] {
            m.says(state, 12, store_changes);
            let wait = store_changes && !["none", "trying", "done"].contains(&state);
            assert_eq!(
                run(),
                if wait { "" } else { "ran 12" },
                "{state} {store_changes}"
            );
        }
    }
}

#[test]
fn after_a_minute_it_says_why_and_nothing_was_done() {
    let m = Mac::new();
    m.says("backing_up", 1, true);
    let start = Instant::now();
    stopped(
        &mut m.floor("echo ran"),
        75,
        "The update of Millryte is not finished. Nothing was done. Open Millryte, then try again.",
    );
    assert!(start.elapsed() >= MS(1500));
    for bad in [
        "",
        "{\"format\":2,\"state\":\"none\",\"owner\":\"app\",\"swaps\":3,\"stores\":[]}",
    ] {
        m.journal(bad);
        stopped(
            &mut m.floor("echo ran"),
            75,
            "cannot tell whether an update is running",
        );
    }
    // Nobody left the lock behind.
    assert!(m.update().is_some());

    // A person at a terminal is told while they wait.
    m.says("ready", 1, true);
    let o = Command::new("/usr/bin/script")
        .args(["-q", "/dev/null"])
        .arg(m.at("bin/floor"))
        .env("HOME", m.0.path())
        .env("LAUNCHER_PATIENCE_MS", "1500")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out(&o).contains("floor: waiting for an update"),
        "{}",
        out(&o)
    );
}

#[test]
fn a_waiting_command_runs_the_version_that_is_there_afterwards() {
    let m = Mac::new();
    m.says("holding", 4, true);
    let mut c = m
        .floor("echo ran $MILLRYTE_SWAPS")
        .env("LAUNCHER_PATIENCE_MS", "20000")
        .spawn()
        .unwrap();
    assert!(waits(&mut c, MS(300)));
    let update = m.update().unwrap();
    m.says("done", 5, true);
    assert!(waits(&mut c, MS(400)), "it did not wait for the lock");
    drop(update);
    assert_eq!(out(&c.wait_with_output().unwrap()), "ran 5");
}

#[test]
fn waiting_commands_are_not_in_the_way_of_an_update() {
    let m = Mac::with(8);
    m.says("holding", 4, true);
    let mut floor = m.floor("echo ran");
    let floor = floor.env("LAUNCHER_PATIENCE_MS", "20000");
    let mut all: Vec<_> = (0..8).map(|_| floor.spawn().unwrap()).collect();
    std::thread::sleep(MS(500));
    // Without a pause, so that it meets a lock that is held for a few microseconds.
    let mut lock = m.lock();
    let mut held = 0;
    let end = Instant::now() + MS(1500);
    while Instant::now() < end {
        lock = match lock.try_alone() {
            Ok(alone) => alone.unlock(),
            Err(lock) => {
                held += 1;
                lock
            }
        };
    }
    let waiting = all.iter_mut().all(|c| c.try_wait().unwrap().is_none());
    for c in &mut all {
        c.kill().unwrap();
        c.wait().unwrap();
    }
    assert!(waiting);
    assert_eq!(held, 0);
}

#[test]
fn it_holds_the_lock_as_long_as_the_tool_runs() {
    let m = Mac::new();
    let mut c = m.floor("echo runs; read x");
    let mut c = c.stdin(Stdio::piped()).spawn().unwrap();
    let mut said = [0; 5];
    std::io::Read::read_exact(c.stdout.as_mut().unwrap(), &mut said).unwrap();
    assert!(m.lock().try_alone().is_err());
    drop(c.stdin.take());
    c.wait().unwrap();
    assert!(m.update().is_some());
}

#[test]
fn a_command_that_was_handed_the_lock_does_not_wait_for_the_one_who_waits_for_it() {
    let m = Mac::new();
    let mine = m.lock();
    assert!(mine.try_shared());
    let run = |swaps: Option<&str>| {
        let mut c = m.floor("echo ran $MILLRYTE_SWAPS");
        hand(&mut c, &mine);
        swaps.map(|s| c.env("MILLRYTE_SWAPS", s));
        c
    };
    m.says("holding", 8, true);
    assert_eq!(out(&run(Some("6")).output().unwrap()), "ran 8");
    // No number in the journal: then the caller's, and with neither it is like any other command.
    m.journal("{");
    assert_eq!(out(&run(Some("6")).output().unwrap()), "ran 6");
    stopped(&mut run(None), 75, "cannot tell");
    assert!(
        m.lock().try_alone().is_err(),
        "it took the lock from its caller"
    );
}

#[test]
fn what_the_tool_leaves_behind_does_not_keep_the_handed_lock() {
    let m = Mac::new();
    let mine = m.lock();
    assert!(mine.try_shared());
    // The tool looks after the one it was told of, and starts something that goes on without it.
    let mut c = m.floor(r#"eval "exec $MILLRYTE_LOCK_FD>&-"; sleep 5 >/dev/null 2>&1 & echo $!"#);
    hand(&mut c, &mine);
    let left: i32 = out(&c.output().unwrap()).parse().unwrap();
    assert!(
        m.lock().try_alone().is_err(),
        "the caller has lost its lock"
    );
    drop(mine);
    assert_eq!(unsafe { libc::kill(left, 0) }, 0, "it has ended already");
    let free = m.update().is_some();
    unsafe { libc::kill(left, libc::SIGKILL) };
    assert!(free, "a program left behind keeps the lock");
}

#[test]
fn a_number_alone_proves_nothing() {
    let m = Mac::new();
    m.says("holding", 1, true);
    stopped(
        m.floor("echo ran").env("MILLRYTE_LOCK_FD", "9"),
        75,
        "is not finished",
    );
    // Open, and not the lock file.
    let mut c = m.floor("echo ran");
    c.env("MILLRYTE_LOCK_FD", "2");
    stopped(&mut c, 75, "is not finished");
    // The lock file, but its owner has let go, and an update has it.
    let theirs = m.lock();
    let update = m.update().unwrap();
    let mut c = m.floor("echo ran");
    hand(&mut c, &theirs);
    let c = c.env("MILLRYTE_SWAPS", "1").spawn().unwrap();
    std::thread::sleep(MS(500));
    // Free now, and the journal still says wait.
    drop(update);
    let o = c.wait_with_output().unwrap();
    assert_eq!((o.status.code(), out(&o).as_str()), (Some(75), ""));
}

#[test]
fn with_no_app_it_says_what_to_do_and_runs_nothing_else() {
    let m = Mac::new();
    let start = Instant::now();
    let tool = m.at("M.app/Contents/Helpers/floor");
    std::fs::remove_file(&tool).unwrap();
    stopped(
        &mut m.floor(""),
        69,
        "Contents/Helpers/floor cannot be started: No such file",
    );
    assert!(start.elapsed() > MS(1000), "it did not look again");
    std::fs::write(&tool, "").unwrap();
    stopped(&mut m.floor(""), 69, "cannot be started: Permission denied");
    let lock = m.at(".millryte/lock");
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();
    stopped(&mut m.floor(""), 69, ".millryte/lock cannot be opened");
    std::fs::remove_dir(&lock).unwrap();
    std::fs::rename(m.at("M.app"), m.at("moved")).unwrap();
    stopped(
        &mut m.floor(""),
        69,
        "M.app. Nothing was done. Open Millryte once, or install",
    );
    std::fs::remove_file(&lock).unwrap();
    std::fs::remove_file(m.at(".millryte/app")).unwrap();
    let folder = format!(
        "HOME is another folder here: nothing in {}",
        m.at(".millryte").display()
    );
    stopped(&mut m.floor(""), 69, &folder);
    assert!(!lock.exists(), "it left something behind");
}

#[test]
fn an_app_that_is_just_changing_places_is_waited_for() {
    let m = Mac::new();
    std::fs::rename(m.at("M.app"), m.at("moved")).unwrap();
    let mut c = m.floor("echo ran").spawn().unwrap();
    assert!(waits(&mut c, MS(300)));
    std::fs::rename(m.at("moved"), m.at("M.app")).unwrap();
    assert_eq!(out(&c.wait_with_output().unwrap()), "ran");
}

#[test]
fn after_a_wait_it_is_the_app_that_is_there_then() {
    let m = Mac::new();
    std::fs::create_dir_all(m.at("N.app/Contents/Helpers")).unwrap();
    let tool = m.at("N.app/Contents/Helpers/floor");
    std::fs::write(&tool, "#!/bin/sh\necho the other app\n").unwrap();
    std::fs::set_permissions(&tool, PermissionsExt::from_mode(0o755)).unwrap();
    m.says("ready", 1, true);
    let mut c = m.floor("echo ran");
    let mut c = c.env("LAUNCHER_PATIENCE_MS", "20000").spawn().unwrap();
    assert!(waits(&mut c, MS(400)));
    std::fs::remove_file(m.at(".millryte/app")).unwrap();
    symlink(m.at("N.app"), m.at(".millryte/app")).unwrap();
    m.says("done", 2, true);
    assert_eq!(out(&c.wait_with_output().unwrap()), "the other app");
}

/// As an agent's sandbox may be: it can read this folder and not write to it. No tool starts without the lock.
#[test]
fn where_the_folder_cannot_be_written_the_lock_counts_as_much() {
    let m = Mac::new();
    let folder = m.at(".millryte").canonicalize().unwrap();
    let rules = format!(
        r#"(version 1)(allow default)(deny file-write* (subpath "{}"))"#,
        folder.display()
    );
    let sandboxed = |script: &str| {
        let inside = m.floor(script);
        let mut c = Command::new("/usr/bin/sandbox-exec");
        c.args(["-p", &rules]).arg(inside.get_program());
        c.args(inside.get_args());
        for (k, v) in inside.get_envs() {
            match v {
                Some(v) => c.env(k, v),
                None => c.env_remove(k),
            };
        }
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    };
    stopped(&mut sandboxed("echo ran"), 69, "lock cannot be opened");
    drop(m.lock());

    let mut c = sandboxed(r#": 2>/dev/null >"$HOME/.millryte/x" || echo runs; read x"#);
    let mut c = c.stdin(Stdio::piped()).spawn().unwrap();
    let mut said = [0; 5];
    std::io::Read::read_exact(c.stdout.as_mut().unwrap(), &mut said).unwrap();
    assert_eq!(&said, b"runs\n", "it could write");
    assert!(m.lock().try_alone().is_err());
    drop(c.stdin.take());
    c.wait().unwrap();

    let update = m.update().unwrap();
    stopped(&mut sandboxed("echo ran"), 75, "is not finished");
    drop(update);
    m.says("ready", 1, true);
    stopped(&mut sandboxed("echo ran"), 75, "is not finished");
    m.says("done", 2, true);
    let o = sandboxed("echo ran $MILLRYTE_SWAPS").output().unwrap();
    assert_eq!(out(&o), "ran 2");
}

#[test]
fn another_folder_counts_in_safe_mode_only() {
    let m = Mac::new();
    let other = Mac::new();
    m.says("none", 1, false);
    other.says("none", 2, false);
    let run = |safe: &str| {
        out(&m
            .floor("echo $MILLRYTE_SWAPS")
            .env("MILLRYTE_HOME", other.at(".millryte"))
            .env("MILLRYTE_SAFE_MODE", safe)
            .output()
            .unwrap())
    };
    assert_eq!([run(""), run("0"), run("1")], ["1", "1", "2"]);
}

#[test]
fn a_waiting_command_ends_at_once_when_it_is_told_to() {
    let m = Mac::new();
    let end = |signal: i32| {
        let mut c = m.floor("echo ran");
        c.env("LAUNCHER_PATIENCE_MS", "20000");
        // A shell ignores SIGINT for what it starts with `&`, such as a whole run of the tests, and that is passed on.
        // It is set for this process, and what it starts gets it. No other test here needs it to be off.
        unsafe { libc::signal(libc::SIGINT, libc::SIG_DFL) };
        let mut c = c.spawn().unwrap();
        assert!(waits(&mut c, MS(300)));
        let start = Instant::now();
        unsafe { libc::kill(c.id() as i32, signal) };
        assert_eq!(c.wait().unwrap().signal(), Some(signal));
        assert!(start.elapsed() < MS(500));
    };
    for signal in [libc::SIGINT, libc::SIGTERM] {
        let update = m.update().unwrap();
        end(signal);
        drop(update);
        m.says("ready", 1, true);
        end(signal);
        assert!(m.update().is_some());
        m.says("none", 1, false);
    }
}

#[test]
fn a_command_finds_one_version_or_the_other_while_they_change_places() {
    let m = Mac::with(4);
    std::fs::create_dir_all(m.at("other/Contents/Helpers")).unwrap();
    for (app, says) in [("M.app", "old"), ("other", "new")] {
        // A program of one file, as the tools are.
        let p = m.at(app).join("Contents/Helpers/floor");
        let _ = std::fs::remove_file(&p);
        symlink(m.at(says), &p).unwrap();
        std::fs::write(m.at(says), format!("#!/bin/sh\necho {says}\n")).unwrap();
        std::fs::set_permissions(m.at(says), PermissionsExt::from_mode(0o755)).unwrap();
    }
    let c = |p: &str| CString::new(m.at(p).as_os_str().as_bytes()).unwrap();
    let (a, b) = (c("M.app"), c("other"));
    let stop = std::sync::atomic::AtomicBool::new(false);
    let seen = std::thread::scope(|s| {
        s.spawn(|| {
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                assert_eq!(
                    unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) },
                    0
                );
            }
        });
        let all: Vec<_> = (0..4)
            .map(|_| {
                s.spawn(|| {
                    (0..50)
                        .map(|_| m.command("floor").output().unwrap())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let all: Vec<_> = all.into_iter().flat_map(|t| t.join().unwrap()).collect();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        all
    });
    for o in &seen {
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    let of = |v: &str| seen.iter().filter(|o| out(o) == v).count();
    assert_eq!(of("old") + of("new"), 200);
    assert!(of("old") > 0 && of("new") > 0);
}

/// An app that is started with this table is in a bundle, as far as the code can tell.
fn bundle(m: &Mac, name: &str, launcher: &[u8]) -> PathBuf {
    let c = m.at(name).join("Contents");
    for d in ["Resources", "Helpers"] {
        std::fs::create_dir_all(c.join(d)).unwrap();
    }
    std::fs::write(c.join("Helpers/launcher"), launcher).unwrap();
    let table = c.join("Resources/millryte.json");
    std::fs::write(
        &table,
        format!(
            r#"{{"identifier":"test","home":"{}","tools":[]}}"#,
            m.at("app-home").display()
        ),
    )
    .unwrap();
    table
}

#[test]
fn an_app_writes_its_own_launcher_and_says_where_it_is() {
    let m = Mac::new();
    let home = m.at("app-home");
    std::fs::create_dir(&home).unwrap();
    let write = |name: &str, launcher: &[u8]| {
        millryte::commands::write(&Config::load(&bundle(&m, name, launcher)).unwrap())
    };
    let is = |name: &str, launcher: &[u8]| {
        assert_eq!(std::fs::read_link(home.join("app")).unwrap(), m.at(name));
        assert_eq!(std::fs::read(home.join("launcher")).unwrap(), launcher);
        let mode = std::fs::metadata(home.join("launcher")).unwrap().mode();
        assert_eq!(mode & 0o777, 0o755);
    };
    let file = || std::fs::metadata(home.join("launcher")).unwrap().ino();
    write("A.app", b"one").unwrap();
    is("A.app", b"one");
    assert!(
        home.join("lock").exists(),
        "a sandboxed command cannot make it"
    );
    // The same content is left alone, and macOS has nothing new to look through.
    let before = file();
    write("moved/A.app", b"one").unwrap();
    is("moved/A.app", b"one");
    assert_eq!(file(), before);
    // Another one is a new file: a command may be starting the old one.
    write("A.app", b"two").unwrap();
    is("A.app", b"two");
    assert_ne!(file(), before);
    // Going back brings the older one back.
    write("A.app", b"one").unwrap();
    is("A.app", b"one");
    // Left by an app that was cut off.
    std::fs::write(home.join("launcher.new"), "half").unwrap();
    write("A.app", b"two").unwrap();
    is("A.app", b"two");
    // From a path that goes away again, it writes nothing.
    write("AppTranslocation/X/A.app", b"three").unwrap();
    is("A.app", b"two");
}

#[test]
fn the_app_notices_a_command_that_was_replaced() {
    let m = Mac::new();
    let table = bundle(&m, "M.app", &std::fs::read(launcher()).unwrap());
    let home = m.at("app-home");
    let path = |d: &Path| format!("{}:{}:/usr/bin:/bin", m.at("mine").display(), d.display());
    let status = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_millryte"));
        c.arg("status")
            .env("MILLRYTE_SAFE_MODE", "1")
            .env("MILLRYTE_HOME", &home);
        c.output().unwrap()
    };
    let short = std::cell::Cell::new(false);
    let start = |links: &str| {
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("commands.json"), links).unwrap();
        let mut app = Command::new(env!("CARGO_BIN_EXE_headless"))
            .arg(&table)
            .env(
                "PATH",
                if short.get() {
                    "/usr/bin:/bin".into()
                } else {
                    path(&m.at("bin"))
                },
            )
            .env("SHELL", "/usr/bin/false")
            .env("HOME", m.0.path())
            .stderr(std::fs::File::create(m.at("app.log")).unwrap())
            .spawn()
            .unwrap();
        let end = Instant::now() + MS(15_000);
        while !status().status.success() && Instant::now() < end {
            std::thread::sleep(MS(50));
        }
        // The look itself takes a moment.
        std::thread::sleep(MS(300));
        let o = status();
        quit::quits(&mut app, |_| {
            std::fs::read_to_string(m.at("app.log")).unwrap_or_default()
        });
        assert!(o.status.success(), "the app did not answer");
        out(&o)
    };
    let link = |t: &str| {
        let p = m.at("bin").join(t);
        std::fs::remove_file(&p).unwrap();
        symlink(home.join("launcher"), &p).unwrap();
    };
    for t in ["floor", "rulebook", "review-desk"] {
        link(t);
    }
    let links =
        r#"{"links":{"floor":"/x/floor","rulebook":"/x/rulebook","review-desk":"/x/review-desk"}}"#;
    let said = start(links);
    assert!(!said.contains("The command"), "{said}");
    assert_eq!(std::fs::read_link(home.join("app")).unwrap(), m.at("M.app"));

    // `cargo install` puts a file in place of the link. Another one can also come first on PATH.
    let program = |p: PathBuf| {
        let _ = std::fs::remove_file(&p);
        std::fs::write(&p, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&p, PermissionsExt::from_mode(0o755)).unwrap();
    };
    program(m.at("bin/floor"));
    std::fs::create_dir(m.at("mine")).unwrap();
    program(m.at("mine/rulebook"));
    std::fs::remove_file(m.at("bin/review-desk")).unwrap();
    let said = start(links);
    for line in [
        "The command floor is not Millryte's: ~/bin/floor",
        "The command rulebook is not Millryte's: ~/mine/rulebook",
        "The command review-desk is not on your PATH",
    ] {
        assert!(said.contains(line), "{said}");
    }
    assert!(start("{").contains("commands.json cannot be read"));
    // The shell does not say what the user's PATH is, so nobody knows.
    short.set(true);
    let said = start(links);
    assert!(!said.contains("The command"), "{said}");
    short.set(false);
    // Nothing was taken over yet, so nothing is wrong.
    assert!(!start(r#"{"links":{}}"#).contains("ommand"));
}

#[test]
fn a_second_app_with_the_same_folder_changes_nothing() {
    let m = Mac::new();
    let ours = std::fs::read(launcher()).unwrap();
    let app = |name: &str, launcher: &[u8]| {
        Command::new(env!("CARGO_BIN_EXE_headless"))
            .arg(bundle(&m, name, launcher))
            .env("HOME", m.0.path())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let mut first = app("M.app", &ours);
    let link = m.at("app-home/app");
    let end = Instant::now() + MS(15_000);
    while !link.exists() && Instant::now() < end {
        std::thread::sleep(MS(20));
    }
    let second = app("Downloads/M.app", b"another")
        .wait_with_output()
        .unwrap();
    let said = String::from_utf8_lossy(&second.stderr).into_owned();
    let now = std::fs::read_link(&link);
    quit::quits(&mut first, quit::piped);
    assert!(
        !second.status.success() && said.contains("already running"),
        "{said}"
    );
    assert_eq!(now.unwrap(), m.at("M.app"));
    assert_eq!(std::fs::read(m.at("app-home/launcher")).unwrap(), ours);
}

#[test]
fn a_launcher_that_cannot_be_written_stops_no_tool_and_is_said() {
    let m = Mac::new();
    let table = bundle(&m, "M.app", b"x");
    std::fs::remove_file(m.at("M.app/Contents/Helpers/launcher")).unwrap();
    let app = millryte::app::start(&Config::load(&table).unwrap(), Default::default()).unwrap();
    let end = Instant::now() + MS(15_000);
    while app.tools.status().commands.is_empty() && Instant::now() < end {
        std::thread::sleep(MS(20));
    }
    let s = app.tools.status();
    assert!(s.notice.is_none() && s.needs_attention());
    assert!(
        s.text().contains("The commands were not renewed: "),
        "{}",
        s.text()
    );
}
