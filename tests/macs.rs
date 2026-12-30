//! Two whole apps without their menu, as two Macs, each with a folder and ports of its own.

mod budget;
mod quit;

use budget::Budget;
use millryte::link::keep;
use serde_json::Value;
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, UdpSocket};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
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
            // As with the real tools: a folder of its own for each, which goes along when this Mac joins another one.
            let store = dir.path().join(name).join("store.db");
            std::fs::create_dir(dir.path().join(name)).unwrap();
            serde_json::json!({ "name": name, "title": name, "port": port, "program": env!("CARGO_BIN_EXE_stand-in"),
                "store": { "variable": "STAND_IN_DB", "path": store }, "env": { "STAND_IN_DB": store } })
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

    fn asked_to_end(&mut self) -> Result<ExitStatus, String> {
        let log = self.dir.path().join("app.log");
        quit::ask(&mut self.child, |_| {
            std::fs::read_to_string(log).unwrap_or_default()
        })
    }

    #[track_caller]
    fn ends(&mut self) {
        quit::fails(self.asked_to_end());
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

    fn click_only(&self, line: &str) {
        let at = self.dir.path().join("home/test-link");
        std::fs::write(at.with_extension("new"), line).unwrap();
        std::fs::rename(at.with_extension("new"), &at).unwrap();
    }

    fn click(&self, line: &str) {
        let at = self.dir.path().join("home/test-link");
        self.click_only(line);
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
    // Of all apps that this Mac had.
    let mut log = std::fs::OpenOptions::new();
    let log = log.create(true).append(true).open(dir.join("app.log"));
    Command::new(env!("CARGO_BIN_EXE_headless"))
        .arg(dir.join("table.json"))
        .env("MILLRYTE_LINK_PORT", link.to_string())
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stderr(log.unwrap())
        .spawn()
        .unwrap()
}

impl Drop for Mac {
    fn drop(&mut self) {
        let asked = self.asked_to_end();
        // Or the folder could not be deleted.
        for t in TOOLS {
            let _ =
                std::fs::set_permissions(self.dir.path().join(t), PermissionsExt::from_mode(0o700));
        }
        quit::fails(asked);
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
        mac.ends();
        mac.child = run(mac.dir.path(), mac.link);
        mac.all_run();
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
        m.ends();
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
        m.ends();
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

// ---------------------------------------------------------------- this Mac's own records

impl Mac {
    fn store(&self, tool: &str) -> PathBuf {
        self.dir.path().join(tool).join("store.db")
    }

    /// So that a store that was made anew is not taken for the old one.
    fn mark_records(&self, tools: &[&str]) {
        for t in tools {
            let c = rusqlite::Connection::open(self.store(t)).unwrap();
            c.busy_timeout(Duration::from_secs(10)).unwrap();
            c.execute("INSERT INTO notes VALUES (?1)", [format!("mine, {t}")])
                .unwrap();
        }
    }

    fn all_elsewhere(&self) -> Value {
        self.until("a tool is not elsewhere", |s| {
            let all = s["tools"].as_array();
            all.is_some_and(|a| a.iter().all(|t| t["state"] == "elsewhere"))
        })
    }

    fn joined_as_file(&self) -> bool {
        self.file("mac.json")["role"] == "joined"
    }

    fn archive(&self) -> PathBuf {
        let name = self.file("mac.json")["old_records"].clone();
        let name = name.as_str().expect("mac.json names no archive").to_owned();
        self.dir.path().join("home/old-records").join(name)
    }

    fn are_aside(&self, tools: &[&str]) {
        self.until("not all are set aside", |s| {
            s["link"]["old"]["waits"].is_null() && {
                let about = std::fs::read(self.archive().join("about.json")).unwrap_or_default();
                let about: Value = serde_json::from_slice(&about).unwrap_or_default();
                about["finished"] == true
                    && tools.iter().all(|t| {
                        let m = self.dir.path().join(t).metadata();
                        m.is_ok_and(|m| m.permissions().mode() & 0o777 == 0o500)
                    })
            }
        });
        for t in tools {
            assert!(!self.store(t).exists(), "{t} has a store in the old place");
            assert_eq!(notes(&self.archive().join(t).join("store.db"), t), 1, "{t}");
        }
    }

    fn are_back(&self, tools: &[&str]) {
        for t in tools {
            assert_eq!(notes(&self.store(t), t), 1, "{t}");
        }
        let left = std::fs::read_dir(self.dir.path().join("home/old-records"));
        assert_eq!(left.map_or(0, Iterator::count), 0, "an archive stays");
    }

    fn was_killed(&mut self, mark: &Path, step: &str) {
        let end = Instant::now() + Duration::from_secs(60);
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "{step}: it was not killed");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(mark.exists(), "{step}");
    }

    fn port_says(&self) -> String {
        use std::io::{Read, Write};
        let mut c = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, self.tool)).unwrap();
        let host = format!("{}.localhost:{}", TOOLS[0], self.tool);
        write!(c, "GET / HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        let mut text = String::new();
        let _ = c.read_to_string(&mut text);
        text
    }
}

/// How often this Mac's own note is there. A copy is read, because opening a store changes it.
fn notes(store: &Path, tool: &str) -> i64 {
    let dir = tempfile::tempdir_in(budget::short()).unwrap();
    for end in ["", "-wal"] {
        let from = format!("{}{end}", store.display());
        if Path::new(&from).exists() {
            std::fs::copy(from, dir.path().join(format!("x.db{end}"))).unwrap();
        }
    }
    let c = rusqlite::Connection::open(dir.path().join("x.db")).unwrap();
    let ask = "SELECT count(*) FROM notes WHERE text = ?1";
    c.query_row(ask, [format!("mine, {tool}")], |r| r.get(0))
        .unwrap()
}

/// A8 and A12 of the agreement between two Macs, in the app.
#[test]
fn a_mac_that_joins_runs_no_tool_and_has_its_own_records_again_when_it_leaves() {
    let _budget = Budget::take(9);
    let (hub, mut mac) = (Mac::new(), Mac::with(&TOOLS, &[]));
    mac.mark_records(&TOOLS);
    for round in 1..=2 {
        mac.joins(&hub);
        let now = mac.all_elsewhere();
        assert_eq!(now["tools"][0]["needs_attention"], false);
        let says = now["tools"][0]["summary"].as_str().unwrap().to_owned();
        assert!(says.starts_with("Uses the records on "), "{says}");
        let page = mac.port_says();
        // It asks the other Mac, and that one does not have this tool.
        assert!(
            page.starts_with("HTTP/1.1 503 ") && page.contains("Millryte-Says: unreachable"),
            "{page}"
        );
        mac.are_aside(&TOOLS);
        let text = mac.command(&["status"]).1;
        let folder = mac.archive().display().to_string();
        assert!(text.contains(&folder), "{text}");
        // Nobody can start one here, and an app that starts again starts none either.
        mac.command(&["start", "floor"]);
        mac.ends();
        mac.child = run(mac.dir.path(), mac.link);
        mac.state("connected");
        mac.all_elsewhere();
        mac.are_aside(&TOOLS);

        mac.click("leave");
        mac.until("still joined", |s| s.get("link").is_none());
        mac.all_run();
        mac.are_back(&TOOLS);
        hub.until("still on the list", |s| s.get("link").is_none());
        let id = mac.file("mac.json")["id"].clone();
        for t in TOOLS {
            let mut want = vec![Value::Null];
            want.extend(vec![id.clone(); round]);
            assert_eq!(mac.ids(t), want, "{t}: no start while it was joined");
        }
        assert_eq!(mac.file("mac.json").get("old_records"), None);
        // No update in between, so nothing is copied.
        assert!(!mac.dir.path().join("home/backups").exists());
        assert_eq!(mac.file("journal.json")["state"], "none");
    }
}

fn killed_while_joining(steps: &[(&str, bool)]) {
    let _budget = Budget::take(9);
    let hub = Mac::new();
    for (kill, joined) in steps {
        let marks = tempfile::tempdir().unwrap();
        let mark = marks.path().join("killed");
        let env = [
            ("MILLRYTE_TEST_KILL", *kill),
            ("MILLRYTE_TEST_KILLED", mark.to_str().unwrap()),
        ];
        let mut mac = Mac::with(&TOOLS, &env);
        mac.mark_records(&TOOLS);
        mac.says_yes(&hub);
        mac.was_killed(&mark, kill);
        assert_eq!(mac.joined_as_file(), *joined, "{kill}");
        mac.child = run(mac.dir.path(), mac.link);
        if *joined {
            // The other Mac let it in, and the kill was no goodbye.
            mac.state("connected");
            mac.all_elsewhere();
            mac.are_aside(&TOOLS);
            mac.click("leave");
            mac.until("still joined", |s| s.get("link").is_none());
        }
        mac.all_run();
        mac.are_back(&TOOLS);
        assert_eq!(mac.file("journal.json")["state"], "none", "{kill}");
        for t in TOOLS {
            assert_eq!(mac.ids(t).len(), 2, "{kill}: {t} ran while it was joined");
        }
        // The hub keeps an entry of a Mac that was killed before it had joined. The user can remove it.
        let macs = hub.now()["link"]["macs"].clone();
        for m in macs.as_array().into_iter().flatten() {
            hub.click(&format!("remove {}", m["name"].as_str().unwrap()));
        }
        hub.until("still on the list", |s| s.get("link").is_none());
    }
}

#[test]
fn killed_before_it_has_joined_a_mac_has_its_own_records() {
    killed_while_joining(&[
        ("role:holding", false),
        ("role:locked", false),
        ("own:prepared", false),
    ]);
}

#[test]
fn killed_after_it_has_joined_the_next_start_sets_the_rest_aside() {
    killed_while_joining(&[
        ("own:joined", true),
        ("old-records:drafting-desk", true),
        ("old-records:floor", true),
        ("old-records:rulebook", true),
        ("old-records:finished", true),
        ("role:cleared", true),
    ]);
}

fn seconds() -> u64 {
    let now = std::time::SystemTime::now();
    let since = now.duration_since(std::time::UNIX_EPOCH);
    since.unwrap().as_secs()
}

#[test]
fn killed_while_it_leaves_a_mac_is_joined_or_has_all_its_records_back() {
    let _budget = Budget::take(9);
    let hub = Mac::new();
    for (kill, joined) in [
        ("records-back:drafting-desk", true),
        ("records-back:floor", true),
        ("own:back", true),
        ("own:left", false),
    ] {
        let marks = tempfile::tempdir().unwrap();
        let mark = marks.path().join("killed");
        let env = [
            ("MILLRYTE_TEST_KILL", kill),
            ("MILLRYTE_TEST_KILLED", mark.to_str().unwrap()),
        ];
        let mut mac = Mac::with(&TOOLS, &env);
        mac.mark_records(&TOOLS);
        let before = seconds();
        mac.joins(&hub);
        mac.are_aside(&TOOLS);
        let set_aside = |m: &Mac| m.now()["link"]["old"]["set_aside"].as_u64();
        let first = set_aside(&mac).expect("it does not say when");
        assert!((before..=seconds()).contains(&first), "{first}, {before}");
        mac.click_only("leave");
        mac.was_killed(&mark, kill);
        assert_eq!(mac.joined_as_file(), joined, "{kill}");
        mac.child = run(mac.dir.path(), mac.link);
        if joined {
            mac.state("connected");
            mac.are_aside(&TOOLS);
            assert_eq!(set_aside(&mac), Some(first), "{kill}: another day");
            mac.click("leave");
        }
        mac.until("still joined", |s| s.get("link").is_none());
        mac.all_run();
        mac.are_back(&TOOLS);
        hub.until("still on the list", |s| {
            s["link"]["macs"][0]["connected"] != true
        });
        if !joined {
            // It could not say goodbye.
            let name = hub.now()["link"]["macs"][0]["name"].clone();
            if let Some(name) = name.as_str() {
                hub.click(&format!("remove {name}"));
            }
        }
        hub.until("still on the list", |s| s.get("link").is_none());
    }
}

/// A damaged store, and one that somebody has open: this Mac does not join, says why, and goes on as before. The other one has no entry.
#[test]
fn a_mac_whose_records_cannot_be_set_aside_does_not_join_and_says_why() {
    let _budget = Budget::take(9);
    let (hub, mac) = (Mac::new(), Mac::with(&TOOLS, &[]));
    mac.mark_records(&TOOLS[..3]);
    let fails = |why: &str| {
        mac.says_yes(&hub);
        let s = mac.until("it does not say why", |s| {
            s["link"]["joining"]["step"] == "failed"
        });
        let text = s["link"]["joining"]["why"]["own_records"].clone();
        let text = text.as_str().unwrap_or_else(|| panic!("{s:#}"));
        assert!(text.contains(why), "{text}");
        assert_ne!(mac.file("mac.json")["role"], "joined");
        hub.until("still on the list", |s| {
            s["link"]["macs"].as_array().is_none_or(Vec::is_empty)
                && s["link"]["asking"].as_array().is_none_or(Vec::is_empty)
        });
        mac.until("the others do not run", |s| {
            (0..3).all(|n| s["tools"][n]["state"] == "running")
        });
        hub.click("stop");
    };
    // It knows nothing of the lock, as an old tool that was started by hand.
    let open = rusqlite::Connection::open(mac.store("floor")).unwrap();
    open.query_row("SELECT count(*) FROM notes", [], |_| Ok(()))
        .unwrap();
    fails("still has a tool's data open");
    drop(open);

    mac.command(&["stop", "rulebook"]);
    for end in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", mac.store("rulebook").display()));
    }
    std::fs::write(mac.store("rulebook"), "no store at all, but long enough").unwrap();
    fails("The records of rulebook could not be counted, because they are damaged");
    for t in &TOOLS[..3] {
        assert_eq!(notes(&mac.store(t), t), 1, "{t}");
    }
}

/// It was killed right after it had joined, and at the next start somebody has a store open.
#[test]
fn an_open_store_at_a_start_is_named_and_the_mac_stays_joined() {
    let _budget = Budget::take(9);
    let marks = tempfile::tempdir().unwrap();
    let mark = marks.path().join("killed");
    let env = [
        ("MILLRYTE_TEST_KILL", "own:joined"),
        ("MILLRYTE_TEST_KILLED", mark.to_str().unwrap()),
    ];
    let (hub, mut mac) = (Mac::new(), Mac::with(&TOOLS, &env));
    mac.mark_records(&TOOLS);
    mac.says_yes(&hub);
    mac.was_killed(&mark, "own:joined");
    let open = rusqlite::Connection::open(mac.store("floor")).unwrap();
    open.query_row("SELECT count(*) FROM notes", [], |_| Ok(()))
        .unwrap();
    mac.child = run(mac.dir.path(), mac.link);
    let s = mac.until("it names nobody", |s| s["link"]["old"]["waits"].is_string());
    let why = s["link"]["old"]["waits"].as_str().unwrap();
    let me = format!("(pid {}) still has a tool's data open", std::process::id());
    assert!(why.contains(&me), "{why}");
    mac.state("connected");
    mac.all_elsewhere();
    assert!(mac.store("floor").exists(), "nothing is moved under it");
    let text = mac.command(&["status"]).1;
    assert!(text.contains("not all set aside yet"), "{text}");
    drop(open);
    mac.are_aside(&TOOLS);

    // The same when it wants to leave: it stays joined, with nothing moved, until that program is gone.
    let at = mac.archive().join("floor/store.db");
    let open = rusqlite::Connection::open(&at).unwrap();
    open.query_row("SELECT count(*) FROM notes", [], |_| Ok(()))
        .unwrap();
    mac.click("leave");
    assert!(mac.joined_as_file() && at.exists());
    mac.all_elsewhere();
    mac.are_aside(&TOOLS);
    drop(open);
    mac.click("leave");
    mac.until("still joined", |s| s.get("link").is_none());
    mac.all_run();
    mac.are_back(&TOOLS);
}

/// Too many open files, for example, or a file that is just being put back: one look at `mac.json` fails, and the next one does not.
#[test]
fn a_mac_json_that_cannot_be_read_for_a_moment_starts_no_tool_on_a_joined_mac() {
    let _budget = Budget::take(3);
    let (hub, mut mac) = (Mac::new(), Mac::new());
    mac.mark_records(&["floor"]);
    mac.joins(&hub);
    mac.are_aside(&["floor"]);
    mac.ends();
    let before = mac.ids("floor");
    let file = mac.dir.path().join("home/mac.json");
    let may = |m: u32| std::fs::set_permissions(&file, PermissionsExt::from_mode(m)).unwrap();
    // A tool looks, then the login shell is asked for a `PATH`, and then the tool looks again. This shell makes the file whole.
    let (shell, asked) = (mac.dir.path().join("shell"), mac.dir.path().join("asked"));
    let text = format!(
        "#!/bin/sh\nchmod 600 '{}'\ntouch '{}'\nexit 1\n",
        file.display(),
        asked.display()
    );
    std::fs::write(&shell, text).unwrap();
    std::fs::set_permissions(&shell, PermissionsExt::from_mode(0o700)).unwrap();
    may(0o000);
    let env = [
        ("SHELL", shell.to_str().unwrap()),
        ("PATH", "/usr/bin:/bin"),
    ];
    mac.child = run_with(mac.dir.path(), mac.link, &env);
    mac.all_elsewhere();
    assert!(asked.exists(), "the first look has not failed");
    assert_eq!(mac.ids("floor"), before, "it was started");
}

/// Deleted by hand, or everything but this file was put back from a backup.
#[test]
fn without_mac_json_a_tool_says_where_its_records_are() {
    let _budget = Budget::take(3);
    let (hub, mut mac) = (Mac::new(), Mac::new());
    mac.mark_records(&["floor"]);
    mac.joins(&hub);
    mac.are_aside(&["floor"]);
    mac.ends();
    let (before, kept) = (mac.ids("floor"), mac.archive().join("floor"));
    std::fs::remove_file(mac.dir.path().join("home/mac.json")).unwrap();
    mac.child = run(mac.dir.path(), mac.link);
    let now = mac.until("it is not refused", |s| s["tools"][0]["state"] == "refused");
    let why = now["tools"][0]["reason"].as_str().unwrap();
    assert!(why.contains(&kept.display().to_string()), "{why}");
    assert_eq!(mac.ids("floor"), before, "it was started");
    let text = mac.command(&["status"]).1;
    assert!(text.contains(&kept.display().to_string()), "{text}");

    // What it says helps.
    let place = mac.dir.path().join("floor");
    std::fs::set_permissions(&place, PermissionsExt::from_mode(0o700)).unwrap();
    std::fs::remove_dir_all(&place).unwrap();
    std::fs::rename(&kept, &place).unwrap();
    mac.command(&["start", "floor"]);
    mac.all_run();
    assert_eq!(notes(&mac.store("floor"), "floor"), 1);
}

// ---------------------------------------------------------------- Millryte was updated while this Mac was joined

impl Mac {
    /// Its own records are aside, and it was another Millryte that did it.
    fn was_updated(&self) {
        let at = self.archive().join("about.json");
        let mut a: Value = serde_json::from_slice(&std::fs::read(&at).unwrap()).unwrap();
        assert_eq!(a["millryte"], millryte::version());
        a["millryte"] = "0.1.0".into();
        std::fs::write(&at, a.to_string()).unwrap();
    }

    fn leaves(&self) {
        self.click("leave");
        self.until("still joined", |s| s.get("link").is_none());
    }

    /// The only one, and whole.
    fn backup(&self) -> PathBuf {
        let all = std::fs::read_dir(self.dir.path().join("home/backups")).unwrap();
        let all: Vec<_> = all.map(|e| e.unwrap().path()).collect();
        assert_eq!(all.len(), 1, "{all:?}");
        for t in TOOLS {
            let at = all[0].join(format!("{t}.db"));
            assert_eq!((notes(&at, t), version(&at)), (1, 1), "{t}");
        }
        all[0].clone()
    }

    fn has_run_since(&self, backup: &Path) {
        let end = Instant::now() + Duration::from_secs(10);
        while TOOLS
            .iter()
            .any(|t| backup.join(format!("{t}.not-started")).exists())
        {
            assert!(Instant::now() < end, "a tool that runs is marked");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Of a store that a tool may have open.
fn version(store: &Path) -> i64 {
    millryte::update::store::about(store).unwrap().0
}

#[test]
fn after_an_update_leaving_backs_the_records_up_before_a_tool_changes_them() {
    let _budget = Budget::take(9);
    let (hub, mut mac) = (Mac::new(), Mac::with(&TOOLS, &[]));
    mac.mark_records(&TOOLS);
    mac.joins(&hub);
    mac.are_aside(&TOOLS);
    mac.ends();
    mac.was_updated();
    mac.child = run_with(mac.dir.path(), mac.link, &[("STAND_IN", "store=2")]);
    mac.state("connected");

    // No backup, no leaving.
    let backups = mac.dir.path().join("home/backups");
    std::fs::write(&backups, "in the way").unwrap();
    mac.click("leave");
    // The next click is only taken once this one is done.
    mac.click("stop");
    assert!(mac.joined_as_file());
    mac.all_elsewhere();
    mac.are_aside(&TOOLS);
    std::fs::remove_file(&backups).unwrap();

    mac.leaves();
    mac.all_run();
    mac.are_back(&TOOLS);
    let backup = mac.backup();
    for t in TOOLS {
        assert_eq!(version(&mac.store(t)), 2, "{t} has changed its store");
    }
    mac.has_run_since(&backup);
}

#[test]
fn a_tool_that_does_not_start_after_leaving_says_where_the_backup_is_until_it_has_run() {
    let _budget = Budget::take(9);
    let (hub, mut mac) = (Mac::new(), Mac::with(&TOOLS, &[]));
    mac.mark_records(&TOOLS);
    mac.joins(&hub);
    mac.are_aside(&TOOLS);
    mac.ends();
    mac.was_updated();
    let fails = [("STAND_IN", "exit=78")];
    let all_are = |mac: &Mac, state: &str| {
        mac.until(state, |s| {
            let all = s["tools"].as_array();
            all.is_some_and(|a| a.iter().all(|t| t["state"] == state))
        })
    };
    mac.child = run_with(mac.dir.path(), mac.link, &fails);
    mac.state("connected");
    mac.leaves();
    let now = all_are(&mac, "refused");
    let backup = mac.backup();
    for (t, of) in TOOLS.iter().zip(now["tools"].as_array().unwrap()) {
        let why = of["reason"].as_str().unwrap();
        let at = backup.join(format!("{t}.db")).display().to_string();
        assert!(
            why.contains("store is version 10") && why.contains(&at),
            "{why}"
        );
    }
    let text = mac.command(&["status"]).1;
    assert!(text.contains(&backup.display().to_string()), "{text}");

    // Another way not to start.
    mac.ends();
    mac.child = run_with(mac.dir.path(), mac.link, &[("STAND_IN", "crash=0")]);
    let now = all_are(&mac, "gave_up");
    let why = now["tools"][2]["reason"].as_str().unwrap();
    let at = backup.join("floor.db").display().to_string();
    assert!(why.contains("crashing") && why.contains(&at), "{why}");

    // A later version works. After that, the backup is not what helps.
    mac.ends();
    mac.child = run(mac.dir.path(), mac.link);
    mac.all_run();
    mac.are_back(&TOOLS);
    mac.has_run_since(&backup);
    mac.ends();
    mac.child = run_with(mac.dir.path(), mac.link, &fails);
    let now = all_are(&mac, "refused");
    let why = now["tools"][0]["reason"].as_str().unwrap();
    assert!(!why.contains("backup"), "{why}");
}

#[test]
fn killed_while_it_backs_up_a_mac_is_joined_and_can_leave_again() {
    let _budget = Budget::take(9);
    let hub = Mac::new();
    for kill in [
        "backup:copied",
        "own:backed up",
        "records-back:floor",
        "own:back",
    ] {
        let marks = tempfile::tempdir().unwrap();
        let mark = marks.path().join("killed");
        let env = [
            ("MILLRYTE_TEST_KILL", kill),
            ("MILLRYTE_TEST_KILLED", mark.to_str().unwrap()),
        ];
        let mut mac = Mac::with(&TOOLS, &env);
        mac.mark_records(&TOOLS);
        mac.joins(&hub);
        mac.are_aside(&TOOLS);
        mac.was_updated();
        mac.click_only("leave");
        mac.was_killed(&mark, kill);
        assert!(mac.joined_as_file(), "{kill}");
        mac.child = run(mac.dir.path(), mac.link);
        mac.state("connected");
        mac.all_elsewhere();
        mac.are_aside(&TOOLS);
        mac.leaves();
        mac.all_run();
        mac.are_back(&TOOLS);
        // The first one, whole or not, is gone.
        let backup = mac.backup();
        mac.has_run_since(&backup);
        assert!(!mac.dir.path().join("home/old-records.counting").exists());
        hub.until("still on the list", |s| s.get("link").is_none());
    }
}
