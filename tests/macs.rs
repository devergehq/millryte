//! Two whole apps without their menu, as two Macs, each with a folder and ports of its own.

mod budget;

use budget::Budget;
use millryte::link::keep;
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
        Mac::with(&["floor"], &[])
    }

    fn with(tools: &[&str], env: &[(&str, &str)]) -> Mac {
        let dir = tempfile::tempdir_in(budget::short()).unwrap();
        let link = free();
        let ports: Vec<u16> = tools.iter().map(|_| free()).collect();
        let tool = ports[0];
        let all = tools.iter().zip(&ports).map(|(name, port)| {
            serde_json::json!({ "name": name, "title": name, "port": port, "program": env!("CARGO_BIN_EXE_stand-in") })
        });
        let table = serde_json::json!({ "identifier": "test", "home": dir.path().join("home"), "tools": all.collect::<Vec<_>>() });
        std::fs::write(dir.path().join("table.json"), table.to_string()).unwrap();
        let child = run_with(dir.path(), link, env);
        let m = Mac {
            dir,
            child,
            link,
            tool,
        };
        m.all_run();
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

    fn all_run(&self) {
        self.until("a tool does not run", |s| {
            let all = s["tools"].as_array();
            all.is_some_and(|a| a.iter().all(|t| t["state"] == "running"))
        });
    }

    fn file(&self, name: &str) -> Value {
        let text = std::fs::read(self.dir.path().join("home").join(name)).unwrap_or_default();
        serde_json::from_slice(&text).unwrap_or_default()
    }

    /// The id in each start line that a tool was given, the oldest first.
    fn ids(&self, tool: &str) -> Vec<Value> {
        let log = format!("home/logs/{tool}.out.log");
        let text = std::fs::read_to_string(self.dir.path().join(log)).unwrap_or_default();
        let lines = text
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok());
        lines.map(|l| l["mac"]["id"].clone()).collect()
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
        self.says_yes(hub);
        self.state("connected");
    }

    /// Both users do.
    fn says_yes(&self, hub: &Mac) {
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
    run_with(dir, link, &[])
}

fn run_with(dir: &std::path::Path, link: u16, env: &[(&str, &str)]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_headless"))
        .arg(dir.join("table.json"))
        .env("MILLRYTE_LINK_PORT", link.to_string())
        .envs(env.iter().copied())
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

const TOOLS: [&str; 4] = ["drafting-desk", "review-desk", "floor", "rulebook"];

#[test]
fn the_first_approval_starts_all_four_tools_again_with_this_macs_id_and_the_next_one_none() {
    let _budget = Budget::take(9);
    let (hub, mac) = (Mac::with(&TOOLS, &[]), Mac::new());
    for t in TOOLS {
        assert_eq!(hub.ids(t), [Value::Null], "normal mode has no id");
    }
    mac.joins(&hub);
    hub.all_run();
    let id = hub.file("mac.json")["id"].clone();
    assert!(id.is_string());
    for t in TOOLS {
        assert_eq!(hub.ids(t), [Value::Null, id.clone()], "{t}");
    }
    // Again: the tools know it already.
    mac.click("leave");
    hub.until("still on the list", |s| s.get("link").is_none());
    mac.joins(&hub);
    hub.all_run();
    for t in TOOLS {
        assert_eq!(hub.ids(t).len(), 2, "{t}");
    }
}

#[test]
fn killed_at_any_step_of_the_first_approval_the_tools_run_with_what_the_file_says() {
    let _budget = Budget::take(9);
    let mut mac = Mac::new();
    for (step, written) in [
        ("holding", false),
        ("tools stopped", false),
        ("locked", false),
        ("written", true),
        ("cleared", true),
    ] {
        let marks = tempfile::tempdir().unwrap();
        let mark = marks.path().join("killed");
        let kill = format!("role:{step}");
        let env = [
            ("MILLRYTE_TEST_KILL", kill.as_str()),
            ("MILLRYTE_TEST_KILLED", mark.to_str().unwrap()),
        ];
        let mut hub = Mac::with(&TOOLS, &env);
        mac.says_yes(&hub);
        let end = Instant::now() + Duration::from_secs(45);
        while hub.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "{step}: it was not killed");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(mark.exists(), "{step}");
        assert_eq!(!hub.file("mac.json").is_null(), written, "{step}");
        // Quicker than waiting until it notices.
        mac.signal(libc::SIGTERM);
        let _ = mac.child.wait();
        mac.child = run(mac.dir.path(), mac.link);
        mac.until("it is back", |s| s["tools"][0]["state"] == "running");
        hub.child = run(hub.dir.path(), hub.link);
        hub.all_run();
        assert_eq!(hub.file("journal.json")["state"], "none", "{step}");
        let id = hub.file("mac.json")["id"].clone();
        for t in TOOLS {
            let ids = hub.ids(t);
            assert_eq!(ids[0], Value::Null, "{step}: {t}");
            assert!(
                ids.len() > 1 && ids[1..].iter().all(|i| *i == id),
                "{step}: {t}: {ids:?}"
            );
            // The last step comes after the tools were let go, so one of them can have started just before.
            assert!(ids.len() == 2 || step == "cleared", "{step}: {t}: {ids:?}");
        }
        let macs = hub.now()["link"]["macs"].as_array().map_or(0, Vec::len);
        assert_eq!(macs, usize::from(written), "{step}");
        // And it can be done again.
        mac.joins(&hub);
        mac.click("leave");
        mac.until("still joined", |s| s.get("link").is_none());
    }
}

/// As after moving to a new Mac whose disk is full. A row that is written with the other Mac's id keeps it for ever.
#[test]
fn while_a_copied_list_cannot_get_a_new_id_no_tool_starts_and_the_menu_says_why() {
    let _budget = Budget::take(5);
    // Before the new key is made, and after it.
    for stuck in ["mac.json.from-another-mac.new", "mac.json.new"] {
        let mut m = Mac::with(&TOOLS, &[]);
        m.signal(libc::SIGTERM);
        let _ = m.child.wait();
        let home = m.dir.path().join("home");
        let (b, _) = keep::begin(&home, "Old").unwrap();
        keep::save(&home, &b).unwrap();
        let mut key = m.file("mac.key");
        key["hardware"] = "00".repeat(16).into();
        std::fs::write(home.join("mac.key"), key.to_string()).unwrap();
        // Nothing can be written there.
        std::fs::create_dir(home.join(stuck)).unwrap();
        m.child = run(m.dir.path(), m.link);
        let now = m.until("a tool is not refused", |s| {
            let all = s["tools"].as_array();
            all.is_some_and(|a| a.len() == 4 && a.iter().all(|t| t["state"] == "refused"))
        });
        for t in now["tools"].as_array().unwrap() {
            let why = t["reason"].as_str().unwrap();
            assert!(why.contains("mac.json: it is from another Mac"), "{why}");
        }
        assert_eq!(now["link"]["broken"], true, "{now:#}");
        for t in TOOLS {
            assert_eq!(m.ids(t), [Value::Null], "{stuck}: {t} has started");
        }
        m.signal(libc::SIGTERM);
        let _ = m.child.wait();
        std::fs::remove_dir(home.join(stuck)).unwrap();
        m.child = run(m.dir.path(), m.link);
        m.all_run();
        let id = m.file("mac.json")["id"].clone();
        assert!(id.is_string() && id != *b.id);
        for t in TOOLS {
            assert_eq!(m.ids(t), [Value::Null, id.clone()], "{stuck}: {t}");
        }
    }
}
