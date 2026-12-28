//! Two whole apps without their menu, as two Macs, each with a folder and ports of its own.

mod budget;

use budget::Budget;
use serde_json::Value;
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, UdpSocket};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn free() -> u16 {
    loop {
        let a = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let port = a.local_addr().unwrap().port();
        let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok();
        if udp && TcpListener::bind((Ipv6Addr::LOCALHOST, port)).is_ok() {
            return port;
        }
    }
}

struct Mac {
    dir: tempfile::TempDir,
    child: Child,
    link: u16,
    tool: u16,
}

impl Mac {
    fn new() -> Mac {
        let dir = tempfile::tempdir_in(budget::short()).unwrap();
        let (tool, link) = (free(), free());
        let table = serde_json::json!({ "identifier": "test", "home": dir.path().join("home"), "tools": [
            { "name": "floor", "title": "Floor", "port": tool, "program": env!("CARGO_BIN_EXE_stand-in") }] });
        std::fs::write(dir.path().join("table.json"), table.to_string()).unwrap();
        let child = run(dir.path(), link);
        let m = Mac {
            dir,
            child,
            link,
            tool,
        };
        m.until("the tool does not run", |s| {
            s["tools"][0]["state"] == "running"
        });
        m
    }

    fn signal(&self, n: i32) {
        assert_eq!(unsafe { libc::kill(self.child.id() as i32, n) }, 0);
    }

    fn command(&self, args: &[&str]) -> (i32, String) {
        let o = Command::new(env!("CARGO_BIN_EXE_millryte"))
            .args(args)
            .env("MILLRYTE_SAFE_MODE", "1")
            .env("MILLRYTE_HOME", self.dir.path().join("home"))
            .output()
            .unwrap();
        (
            o.status.code().unwrap(),
            String::from_utf8_lossy(&o.stdout).into_owned(),
        )
    }

    fn now(&self) -> Value {
        serde_json::from_str(&self.command(&["status", "--json"]).1).unwrap_or_default()
    }

    fn until(&self, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(45);
        loop {
            let now = self.now();
            if f(&now) {
                return now;
            }
            assert!(Instant::now() < end, "{what}: {now:#}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn state(&self, want: &str) {
        self.until(want, |s| s["link"]["joined"]["state"] == want);
    }

    fn click(&self, line: &str) {
        let at = self.dir.path().join("home/test-link");
        std::fs::write(at.with_extension("new"), line).unwrap();
        std::fs::rename(at.with_extension("new"), &at).unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while at.exists() {
            assert!(Instant::now() < end, "{line} was not taken");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn joins(&self, hub: &Mac) {
        hub.click("let");
        hub.until("does not let", |s| s["link"]["letting"].is_array());
        std::thread::sleep(Duration::from_millis(500));
        self.click(&format!("join localhost:{}", hub.link));
        let s = self.until("no number", |s| s["link"]["joining"]["step"] == "compare");
        let number = s["link"]["joining"]["number"].as_str().unwrap().to_owned();
        let q = hub.until("no question", |s| s["link"]["asking"][0].is_object());
        assert_eq!(q["link"]["asking"][0]["number"], *number);
        hub.click(&format!("approve {number}"));
        self.click("yes");
        self.state("connected");
    }

    /// The app's own sockets, without those of its tools: `UDP *:1234`.
    fn sockets(&self) -> Vec<String> {
        let pid = self.child.id().to_string();
        let o = Command::new("/usr/sbin/lsof")
            .args(["-nP", "-a", "-i", "-p", &pid, "-F", "Pn"])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&o.stdout).into_owned();
        let mut all = vec![];
        let mut kind = "";
        for l in text.lines() {
            match l.split_at(1) {
                ("P", k) => kind = k,
                ("n", at) => all.push(format!("{kind} {at}")),
                _ => {}
            }
        }
        all.retain(|s| !s.ends_with(&format!(":{}", self.tool)));
        all.sort();
        all.dedup();
        all
    }
}

fn run(dir: &std::path::Path, link: u16) -> Child {
    Command::new(env!("CARGO_BIN_EXE_headless"))
        .arg(dir.join("table.json"))
        .env("MILLRYTE_LINK_PORT", link.to_string())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

impl Drop for Mac {
    fn drop(&mut self) {
        self.signal(libc::SIGCONT);
        self.signal(libc::SIGTERM);
        let _ = self.child.wait();
    }
}

#[test]
fn an_app_that_never_joins_is_as_before_and_the_command_cannot_change_that() {
    let _budget = Budget::take(3);
    let m = Mac::new();
    assert_eq!(m.sockets(), Vec::<String>::new(), "only the tool's port");
    assert_eq!(m.now().get("link"), None);
    let text = m.command(&["status"]).1;
    assert_eq!(text.lines().count(), 2, "{text}");
    let home = m.dir.path().join("home");
    assert!(!home.join("mac.json").exists() && !home.join("mac.key").exists());
    // No way around the menu.
    for word in ["let", "join", "approve", "remove", "leave", "link"] {
        assert_eq!(m.command(&[word, "x"]).0, 64, "{word}");
    }
    use std::io::{BufRead, BufReader, Write};
    for ask in [
        r#"{"do":"join"}"#,
        r#"{"do":"let_join"}"#,
        r#"{"do":"approve","ticket":1}"#,
        r#"{"do":"remove"}"#,
    ] {
        let mut c = std::os::unix::net::UnixStream::connect(home.join("app.sock")).unwrap();
        writeln!(c, "{ask}").unwrap();
        let mut line = String::new();
        BufReader::new(c).read_line(&mut line).unwrap();
        assert!(line.contains("not understood"), "{line}");
    }
}

#[test]
fn a_mac_that_stands_still_as_if_asleep_comes_back_by_itself() {
    let _budget = Budget::take(6);
    let (hub, mac) = (Mac::new(), Mac::new());
    mac.joins(&hub);
    assert!(mac.command(&["status"]).1.contains("Joined to "));
    // Nothing but the link, and no name of a server.
    assert_eq!(hub.sockets(), [format!("UDP *:{}", hub.link)]);
    // The socket for joining goes once its goodbye is sent, and only the one of the link stays.
    let one = |s: &[String]| s.len() == 1 && s[0].starts_with("UDP *:");
    let end = Instant::now() + Duration::from_secs(10);
    while !one(&mac.sockets()) {
        assert!(Instant::now() < end, "{:?}", mac.sockets());
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(500));
    assert!(one(&mac.sockets()), "{:?}", mac.sockets());

    // As a Mac that sleeps: it does nothing, and the other one gives the connection up.
    mac.signal(libc::SIGSTOP);
    hub.until("does not notice", |s| {
        s["link"]["macs"][0]["connected"] == false
    });
    mac.signal(libc::SIGCONT);
    hub.until("not back", |s| s["link"]["macs"][0]["connected"] == true);
    mac.state("connected");
}

#[test]
fn after_the_mac_with_the_records_was_killed_the_link_comes_back() {
    let _budget = Budget::take(6);
    let (mut hub, mac) = (Mac::new(), Mac::new());
    mac.joins(&hub);
    // Killed, it cannot say goodbye.
    hub.signal(libc::SIGKILL);
    let _ = hub.child.wait();
    mac.state("cannot_reach");
    hub.child = run(hub.dir.path(), hub.link);
    mac.state("connected");
}
