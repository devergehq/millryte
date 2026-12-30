//! The whole app without its menu, as a process of its own: the command, a second app, and being killed.

mod budget;
mod quit;

use budget::Budget;
use std::io::Read;
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

fn free() -> u16 {
    loop {
        let a = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = a.local_addr().unwrap().port();
        if TcpListener::bind((Ipv6Addr::LOCALHOST, port)).is_ok() {
            return port;
        }
    }
}

struct App {
    dir: tempfile::TempDir,
    child: Child,
    _budget: Budget,
}

fn headless(dir: &Path, env: &[(&str, &str)]) -> Child {
    let mut c = Command::new(env!("CARGO_BIN_EXE_headless"));
    c.arg(dir.join("table.json"))
        .stdin(Stdio::null())
        .stderr(Stdio::piped());
    c.envs(env.iter().copied());
    c.spawn().unwrap()
}

impl App {
    fn new(env: &[(&str, &str)]) -> App {
        let budget = Budget::take(3);
        // A socket's path must be short.
        let dir = tempfile::tempdir_in(budget::short()).unwrap();
        let tool = |name: &str| {
            serde_json::json!({ "name": name, "title": name, "port": free(),
                "program": env!("CARGO_BIN_EXE_stand-in") })
        };
        let table = serde_json::json!({ "identifier": "test", "home": dir.path().join("home"),
            "tools": [tool("floor"), tool("rulebook")] });
        std::fs::write(dir.path().join("table.json"), table.to_string()).unwrap();
        let child = headless(dir.path(), env);
        App {
            dir,
            child,
            _budget: budget,
        }
    }

    fn command(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_millryte"))
            .args(args)
            .env("MILLRYTE_SAFE_MODE", "1")
            .env("MILLRYTE_HOME", self.dir.path().join("home"))
            .output()
            .unwrap()
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.command(&["status", "--json"]).stdout).unwrap_or_default()
    }

    /// Wait until both tools run, and give their process ids.
    fn running(&self) -> Vec<i32> {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let j = self.json();
            let up: Vec<i32> = (0..2)
                .filter(|i| j["tools"][i]["state"] == "running")
                .filter_map(|i| j["tools"][i]["pid"].as_i64().map(|p| p as i32))
                .collect();
            if up.len() == 2 {
                return up;
            }
            assert!(Instant::now() < end, "{j}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let asked = quit::ask(&mut self.child, quit::piped);
        // A panic in the app leaves nothing else.
        if std::thread::panicking() && self.child.stderr.is_some() {
            let said = quit::piped(&mut self.child);
            millryte::tell!("the app said:\n{}", quit::masked(&said));
        }
        quit::fails(asked);
    }
}

fn alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn the_command_shows_and_does_what_the_menu_does() {
    let a = App::new(&[]);
    a.running();
    let o = a.command(&["status"]);
    let s = text(&o.stdout);
    assert!(
        o.status.success() && s.contains("floor") && s.contains("  Running"),
        "{s}"
    );
    assert!(
        s.lines()
            .next()
            .unwrap()
            .ends_with("TEST COPY, not your real tools"),
        "{s}"
    );

    let o = a.command(&["stop", "floor"]);
    assert_eq!(
        (o.status.code(), text(&o.stdout).as_str()),
        (Some(0), "floor: Stopped\n")
    );
    let j = a.json();
    assert_eq!(
        (&j["tools"][0]["state"], &j["tools"][1]["state"]),
        (&"stopped".into(), &"running".into())
    );
    let o = a.command(&["restart", "floor"]);
    assert_eq!(
        (o.status.code(), text(&o.stdout).as_str()),
        (Some(0), "floor: Running\n")
    );

    let o = a.command(&["stop", "nothing"]);
    assert_eq!(o.status.code(), Some(64));
    assert!(text(&o.stderr).contains("no tool named nothing"));
    assert_eq!(a.command(&["stop"]).status.code(), Some(64));
}

#[test]
fn without_an_app_the_command_says_so() {
    let d = tempfile::tempdir().unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_millryte"))
        .arg("status")
        .env("MILLRYTE_SAFE_MODE", "1")
        .env("MILLRYTE_HOME", d.path())
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(69));
    assert!(text(&o.stderr).contains("Millryte is not running"));
}

#[test]
fn the_folder_is_the_users_own() {
    use std::os::unix::fs::PermissionsExt;
    let a = App::new(&[]);
    a.running();
    let mode = |p: &str| {
        std::fs::metadata(a.dir.path().join(p))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!((mode("home"), mode("home/app.sock")), (0o700, 0o600));
}

#[test]
fn a_second_app_in_the_same_folder_gives_up() {
    let a = App::new(&[]);
    let pids = a.running();
    let mut second = headless(a.dir.path(), &[]);
    let end = Instant::now() + Duration::from_secs(15);
    let code = loop {
        if let Some(e) = second.try_wait().unwrap() {
            break e.code();
        }
        if Instant::now() > end {
            quit::quits(&mut second, quit::piped);
            panic!("the second app kept running");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(code, Some(1));
    let mut s = String::new();
    second
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut s)
        .unwrap();
    assert!(s.contains("already running"), "{s}");
    assert_eq!(a.running(), pids, "the first one was left alone");
}

#[test]
fn when_the_app_is_killed_its_tools_end_and_the_next_app_gets_the_ports() {
    let mut a = App::new(&[]);
    let before = a.running();
    a.child.kill().unwrap();
    a.child.wait().unwrap();
    // At once, as macOS does it, while the old tools are still finishing.
    a.child = headless(a.dir.path(), &[]);
    let after = a.running();
    assert!(
        before.iter().all(|p| !alive(*p)),
        "the old tools have ended"
    );
    assert!(after.iter().all(|p| !before.contains(p)));
}

#[test]
fn asked_to_stop_the_app_ends_with_0_and_no_tool_is_left() {
    let mut a = App::new(&[]);
    let pids = a.running();
    assert_eq!(quit::quits(&mut a.child, quit::piped).code(), Some(0));
    assert!(pids.iter().all(|p| !alive(*p)));
}

/// What the tests of the whole app rely on when it hangs.
#[test]
fn an_app_that_does_not_end_when_asked_is_ended_and_its_last_words_are_shown() {
    let deaf = "trap '' TERM; echo of a tool >&2; echo millryte: the last words >&2; echo ready; while :; do sleep 0.05; done";
    let mut c = Command::new("/bin/sh")
        .args(["-c", deaf])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = [0; 6];
    let out = c.stdout.as_mut().unwrap();
    out.read_exact(&mut ready).unwrap();
    let why = quit::ask_within(Duration::from_millis(300), &mut c, quit::piped).unwrap_err();
    assert!(
        why.contains(": the app was asked to end")
            && why.ends_with(" 1 lines of another kind:\nmillryte: the last words"),
        "{why}"
    );
    assert!(c.try_wait().unwrap().is_some());
}

/// The logs of GitHub's runs are public.
#[test]
fn what_an_app_logged_is_shown_without_folders_keys_and_numbers() {
    let key = "3f".repeat(32);
    let says = format!("the key {key} is new");
    let link = format!("http://floor.localhost:7341/?ticket={key}");
    for (is, shown) in [
        (
            "/Users/somebody/x/calls.db: no such file",
            "…/calls.db: no such file",
        ),
        ("at \"/Volumes/A/b.json\", then", "at \"…/b.json\", then"),
        (
            "approve 123 456: there is no such Mac",
            "approve … … there is no such Mac",
        ),
        ("the number is 123456.", "the number is …."),
        (says.as_str(), "the key … is new"),
        (link.as_str(), "http:…/?ticket=…"),
        (
            "panicked at src/app.rs:35:9: in 300 ms",
            "panicked at src/app.rs:35:9: in 300 ms",
        ),
    ] {
        assert_eq!(quit::masked(is), shown);
    }
    let home = std::env::var("HOME").unwrap();
    let said = quit::masked(&format!("in {home}/a b/c.db"));
    assert!(!said.contains(&home) && said.ends_with("/c.db"), "{said}");
}

#[test]
fn a_tool_gets_the_users_path_when_the_app_was_given_a_short_one() {
    // The shell's own answer to the same question, asked the way a terminal would.
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let short = "/usr/bin:/bin:/usr/sbin:/sbin";
    let o = Command::new(shell)
        .args(["-ilc", "command printf '\\n%s' \"$PATH\""])
        .env("PATH", short)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let want = text(&o.stdout).lines().last().unwrap().to_string();
    assert_ne!(
        want, short,
        "this machine's shell adds nothing, so there is nothing to check"
    );

    let a = App::new(&[("PATH", short)]);
    a.running();
    let port = a.json()["tools"][0]["address"]
        .as_str()
        .unwrap()
        .rsplit(':')
        .next()
        .unwrap()
        .to_owned();
    let m = millryte::http::get(
        (Ipv4Addr::LOCALHOST, port.parse::<u16>().unwrap()).into(),
        &format!("floor.localhost:{port}"),
        "/given",
        Duration::from_secs(5),
    )
    .unwrap();
    let g: serde_json::Value = serde_json::from_slice(&m.body).unwrap();
    assert_eq!(g["env"]["PATH"], want.as_str());
}

#[test]
fn a_shell_that_hangs_is_asked_once_and_keeps_nobody_waiting() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let (shell, asked) = (d.path().join("shell"), d.path().join("asked"));
    let body = format!(
        "#!/bin/sh\n[ \"$1\" = first ] && exit\necho x >> '{}'\nexec /bin/sleep 60\n",
        asked.display()
    );
    std::fs::write(&shell, body).unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
    // macOS checks a new program at its first start, which can take seconds on a busy Mac.
    assert!(Command::new(&shell)
        .arg("first")
        .status()
        .unwrap()
        .success());
    let env = [
        ("PATH", "/usr/bin:/bin:/usr/sbin:/sbin"),
        ("SHELL", shell.to_str().unwrap()),
    ];
    let is_asked = || {
        let end = Instant::now() + Duration::from_secs(60);
        while !asked.exists() {
            assert!(Instant::now() < end, "the shell is asked");
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    // Asked to stop meanwhile, the app does not wait for the shell.
    let mut a = App::new(&env);
    is_asked();
    let t = Instant::now();
    assert_eq!(quit::quits(&mut a.child, quit::piped).code(), Some(0));
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());

    std::fs::remove_file(&asked).unwrap();
    let a = App::new(&env);
    is_asked();
    // The port answers while the shell is being asked.
    let j = a.json();
    assert_eq!(j["tools"][0]["state"], "starting", "{j}");
    let host = j["tools"][0]["address"].as_str().unwrap()[7..].to_owned();
    let port: u16 = host.rsplit(':').next().unwrap().parse().unwrap();
    let at = (Ipv4Addr::LOCALHOST, port).into();
    let m = millryte::http::get(at, &host, "/", Duration::from_secs(5)).unwrap();
    assert_eq!(m.code(), Some(503));
    // Both tools start once the 10 seconds are over, and not one after the other.
    a.running();
    let asked = std::fs::read_to_string(&asked).unwrap();
    assert_eq!(asked.lines().count(), 1, "one question for all tools");
}

/// As on a full disk: nothing can be noted about a tool that starts, and the message about that cannot be written either. A
/// message that ends the app would take the tools with it, and macOS would start it again and again.
#[test]
fn an_app_that_cannot_write_its_messages_goes_on() {
    let mut a = App::new(&[]);
    let before = a.running();
    // From here on nobody reads.
    drop(a.child.stderr.take());
    std::fs::create_dir(a.dir.path().join("home/started.new")).unwrap();
    let o = a.command(&["restart", "floor"]);
    assert_eq!(a.child.try_wait().unwrap(), None);
    assert!(o.status.success(), "{o:?}");
    let now = a.running();
    assert!(now[0] != before[0] && now[1] == before[1]);
}

/// A program that is ended by a signal would show the user a crash window, or leave a report at least.
#[test]
fn a_program_that_nobody_reads_ends_quietly() {
    let _budget = Budget::take(1);
    let nobody = || {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        writer
    };
    for (program, args, code) in [
        // As the tests start each new copy once. The test can be stopped meanwhile.
        (env!("CARGO_BIN_EXE_headless"), &[][..], 64),
        (env!("CARGO_BIN_EXE_millryte-helper"), &[], 0),
        (env!("CARGO_BIN_EXE_launcher"), &[], 64),
        (env!("CARGO_BIN_EXE_millryte"), &[], 64),
        // They were asked for something and could not give it.
        (env!("CARGO_BIN_EXE_millryte"), &["version"], 1),
        (env!("CARGO_BIN_EXE_millryte"), &["help"], 1),
    ] {
        let s = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(nobody())
            .stderr(nobody())
            .status()
            .unwrap();
        assert_eq!(s.code(), Some(code), "{program} {args:?}: {s}");
    }
}
