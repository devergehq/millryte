//! The whole app without its menu, as a process of its own: the command, a second app, and being killed.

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
}

fn headless(dir: &Path, path: Option<&str>) -> Child {
    let mut c = Command::new(env!("CARGO_BIN_EXE_headless"));
    c.arg(dir.join("table.json"))
        .stdin(Stdio::null())
        .stderr(Stdio::piped());
    if let Some(p) = path {
        c.env("PATH", p);
    }
    c.spawn().unwrap()
}

impl App {
    fn new(path: Option<&str>) -> App {
        // A socket's path must be short, and the usual temporary folder is not.
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let tool = |name: &str| {
            serde_json::json!({ "name": name, "title": name, "port": free(),
                "program": env!("CARGO_BIN_EXE_stand-in") })
        };
        let table = serde_json::json!({ "identifier": "test", "home": dir.path().join("home"),
            "tools": [tool("floor"), tool("rulebook")] });
        std::fs::write(dir.path().join("table.json"), table.to_string()).unwrap();
        let child = headless(dir.path(), path);
        App { dir, child }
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
        let end = Instant::now() + Duration::from_secs(25);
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
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let _ = self.child.wait();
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
    let a = App::new(None);
    a.running();
    let o = a.command(&["status"]);
    let s = text(&o.stdout);
    assert!(
        o.status.success() && s.contains("floor") && s.contains("  Running"),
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
    let a = App::new(None);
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
    let a = App::new(None);
    let pids = a.running();
    let mut second = headless(a.dir.path(), None);
    let end = Instant::now() + Duration::from_secs(15);
    let code = loop {
        if let Some(e) = second.try_wait().unwrap() {
            break e.code();
        }
        if Instant::now() > end {
            unsafe { libc::kill(second.id() as i32, libc::SIGTERM) };
            second.wait().unwrap();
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
    let mut a = App::new(None);
    let before = a.running();
    a.child.kill().unwrap();
    a.child.wait().unwrap();
    // At once, as macOS does it, while the old tools are still finishing.
    a.child = headless(a.dir.path(), None);
    let after = a.running();
    assert!(
        before.iter().all(|p| !alive(*p)),
        "the old tools have ended"
    );
    assert!(after.iter().all(|p| !before.contains(p)));
}

#[test]
fn asked_to_stop_the_app_ends_with_0_and_no_tool_is_left() {
    let mut a = App::new(None);
    let pids = a.running();
    unsafe { libc::kill(a.child.id() as i32, libc::SIGTERM) };
    assert_eq!(a.child.wait().unwrap().code(), Some(0));
    assert!(pids.iter().all(|p| !alive(*p)));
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

    let a = App::new(Some(short));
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
