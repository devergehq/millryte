//! Commands of one Mac on another, with everything in between as it is: the launcher, two whole apps without their menu, and the link.
//!
//! The apps connect over `localhost`, and nothing is announced. Each has a folder, a key and ports of its own.

mod budget;

use budget::Budget;
use millryte::across::link::Road;
use millryte::across::list::Lists;
use millryte::link::{find, Link, LinkState, Pace, With};
use millryte::update::lock::Lock;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, UdpSocket};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(45);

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
    /// The HOME of its agents.
    dir: tempfile::TempDir,
    app: Option<Child>,
    port: u16,
    tool: u16,
    desk: u16,
}

/// Whether nobody has this port, on any of the addresses that the app and its tool use.
fn is_free(port: u16) -> bool {
    UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok()
        && TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
        && TcpListener::bind((Ipv6Addr::LOCALHOST, port)).is_ok()
}

impl Mac {
    fn new() -> Mac {
        let dir = tempfile::tempdir_in(budget::short()).unwrap();
        let at = |p: &str| dir.path().join(p);
        for d in [
            ".millryte",
            "bin",
            "M.app/Contents/Helpers",
            "place",
            "data",
            "desk",
            "links",
        ] {
            std::fs::create_dir_all(at(d)).unwrap();
        }
        // As the app of a bundle does it.
        std::fs::copy(env!("CARGO_BIN_EXE_launcher"), at(".millryte/launcher")).unwrap();
        symlink(at("M.app"), at(".millryte/app")).unwrap();
        let tool = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/across/tool.sh");
        let program = at("M.app/Contents/Helpers/floor");
        symlink(tool, &program).unwrap();
        symlink(at(".millryte/launcher"), at("bin/floor")).unwrap();
        let desk = at("M.app/Contents/Helpers/review-desk");
        symlink(tool, &desk).unwrap();
        symlink(at(".millryte/launcher"), at("bin/review-desk")).unwrap();
        symlink(at(".millryte/launcher"), at("bin/millryte")).unwrap();
        // macOS checks a new program at its first start.
        assert_eq!(
            Command::new(at(".millryte/launcher"))
                .output()
                .unwrap()
                .status
                .code(),
            Some(64)
        );
        let (tool_port, desk_port) = (free(), free());
        let table = json!({ "identifier": "test", "home": at(".millryte"), "tools": [
            { "name": "floor", "title": "Floor", "port": tool_port, "program": program,
              // Set aside when this Mac joins another one.
              "store": { "variable": "STAND_IN_DB", "path": at("data/store.db") },
              "env": { "STAND_IN_DB": at("data/store.db"), "STAND_IN_LINKS": at("links"), "PLACE": at("place"), "SERVES": env!("CARGO_BIN_EXE_stand-in"),
                "PLAYS": concat!(env!("CARGO_MANIFEST_DIR"), "/tests/far/tool.sh") } },
            { "name": "review-desk", "title": "Review Desk", "port": desk_port, "program": desk,
              "store": { "variable": "STAND_IN_DB", "path": at("desk/store.db") },
              "env": { "STAND_IN_DB": at("desk/store.db"), "PLACE": at("place"), "SERVES": env!("CARGO_BIN_EXE_stand-in") } }] });
        std::fs::write(at("table.json"), table.to_string()).unwrap();
        let mut m = Mac {
            dir,
            app: None,
            port: free(),
            tool: tool_port,
            desk: desk_port,
        };
        m.starts_its_app(None);
        m
    }

    fn at(&self, p: &str) -> PathBuf {
        self.dir.path().join(p)
    }

    /// It kills itself at this step.
    fn starts_its_app(&mut self, killed_at: Option<&str>) {
        let mut c = Command::new(env!("CARGO_BIN_EXE_headless"));
        c.arg(self.at("table.json"))
            .env("MILLRYTE_LINK_PORT", self.port.to_string())
            .env("MILLRYTE_TEST_LINKS", self.at("links"))
            .env("RUST_BACKTRACE", "full")
            .stdin(Stdio::null())
            .stderr(std::fs::File::create(self.at("app.log")).unwrap());
        if let Some(step) = killed_at {
            c.env("MILLRYTE_TEST_KILL", format!("side:{step}"))
                .env("MILLRYTE_TEST_KILLED", self.at("killed"));
        }
        self.app = Some(c.spawn().unwrap());
        self.until("the tool is not as it has to be", |s| {
            let joined = s["link"]["joined"].is_object();
            s["tools"][0]["state"] == if joined { "elsewhere" } else { "running" }
        });
    }

    /// Only ever the one that this test has started.
    fn kills_its_app(&mut self) {
        let mut app = self.app.take().unwrap();
        app.kill().unwrap();
        app.wait().unwrap();
    }

    fn now(&self) -> Value {
        let o = Command::new(env!("CARGO_BIN_EXE_millryte"))
            .args(["status", "--json"])
            .env("MILLRYTE_SAFE_MODE", "1")
            .env("MILLRYTE_HOME", self.at(".millryte"))
            .output()
            .unwrap();
        serde_json::from_slice(&o.stdout).unwrap_or_default()
    }

    #[track_caller]
    fn until(&self, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + LONG;
        loop {
            let now = self.now();
            if f(&now) {
                return now;
            }
            let log = || std::fs::read_to_string(self.at("app.log")).unwrap_or_default();
            assert!(Instant::now() < end, "{what}: {now:#}\n{}", log());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[track_caller]
    fn waits_for(&self, what: &str, f: impl Fn() -> bool) {
        let end = Instant::now() + LONG;
        while !f() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn click(&self, line: &str) {
        let at = self.at(".millryte/test-link");
        std::fs::write(at.with_extension("new"), line).unwrap();
        std::fs::rename(at.with_extension("new"), &at).unwrap();
        self.waits_for(line, || !at.exists());
    }

    /// Up to the last click. What comes of it is not waited for.
    fn asks_to_join(&self, hub: &Mac) {
        hub.click("let");
        hub.until("does not let", |s| s["link"]["letting"].is_array());
        std::thread::sleep(Duration::from_millis(500));
        self.click(&format!("join localhost:{}", hub.port));
        let s = self.until("no number", |s| s["link"]["joining"]["step"] == "compare");
        let number = s["link"]["joining"]["number"].as_str().unwrap().to_owned();
        hub.until("no question", |s| s["link"]["asking"][0].is_object());
        hub.click(&format!("approve {number}"));
        self.click("yes");
    }

    fn is_connected(&self) {
        self.until("not connected", |s| {
            s["link"]["joined"]["state"] == "connected"
        });
    }

    fn joins(&self, hub: &Mac) {
        self.asks_to_join(hub);
        self.is_connected();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(self.at("bin/floor"));
        c.args(args)
            .env_clear()
            .env("HOME", self.dir.path())
            .env("PATH", "/usr/bin:/bin")
            .env("PLACE", self.at("place"))
            .env("CLAUDE_CODE_SESSION_ID", "one")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }

    /// `floor say`: what it does, and what came of it.
    fn say(&self, does: &str) -> (Option<i32>, String, String) {
        said(self.command(&["say", does]).spawn().unwrap())
    }

    /// Of its own Floor.
    fn starts(&self) -> usize {
        let all = std::fs::read_to_string(self.at("place/starts"));
        all.unwrap_or_default().lines().count()
    }

    fn role(&self) -> Value {
        let text = std::fs::read(self.at(".millryte/mac.json")).unwrap();
        serde_json::from_slice::<Value>(&text).unwrap()["role"].take()
    }

    /// All numbers in `calls.db`, also those that never had a call.
    fn numbers(&self) -> Vec<String> {
        let at = self.at(".millryte/calls.db");
        let db = Connection::open_with_flags(at, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        db.busy_timeout(LONG).unwrap();
        let mut all = db.prepare("SELECT number FROM calls").unwrap();
        let all = all.query_map([], |r| r.get(0)).unwrap();
        all.map(Result::unwrap).collect()
    }

    fn leaves(&self) {
        self.click("leave");
        self.until("has not left", |s| s["link"]["joined"].is_null());
    }

    /// How many numbers `calls.db` has, and how many answers.
    fn kept(&self) -> (i64, i64) {
        let at = self.at(".millryte/calls.db");
        let db = Connection::open_with_flags(at, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        db.busy_timeout(LONG).unwrap();
        let count = "SELECT count(*), sum(kept) FROM calls WHERE tool IS NOT NULL";
        db.query_row(count, [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
    }
}

impl Mac {
    /// Its programs, by the folder in their command line, and its ports.
    fn left(&self) -> Vec<String> {
        let o = Command::new("/bin/ps")
            .args(["-axo", "pid=,command="])
            .output()
            .unwrap();
        let here = self.dir.path().to_str().unwrap();
        let all = String::from_utf8_lossy(&o.stdout).into_owned();
        let programs = all.lines().filter(|l| l.contains(here)).map(str::to_owned);
        let ports = [self.port, self.tool, self.desk]
            .into_iter()
            .filter(|p| !is_free(*p));
        programs.chain(ports.map(|p| format!("port {p}"))).collect()
    }
}

/// Also after a check that failed.
impl Drop for Mac {
    fn drop(&mut self) {
        if let Some(mut app) = self.app.take() {
            // It ends its tool first. If it has ended by itself, its number may be somebody else's by now.
            if matches!(app.try_wait(), Ok(None)) {
                unsafe { libc::kill(app.id() as i32, libc::SIGTERM) };
            }
            let _ = app.wait();
        }
        // What stands in the place of its records can only be read, and could not be deleted.
        for d in ["data", "desk"] {
            let _ = std::fs::set_permissions(self.at(d), PermissionsExt::from_mode(0o700));
        }
        let end = Instant::now() + Duration::from_secs(15);
        while !self.left().is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        // A second failure on the way out would end the whole program, and nothing after it would be cleaned up.
        if !std::thread::panicking() {
            assert_eq!(self.left(), Vec::<String>::new(), "this is left behind");
        }
    }
}

fn said(c: Child) -> (Option<i32>, String, String) {
    let o = c.wait_with_output().unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (o.status.code(), text(&o.stdout), text(&o.stderr))
}

#[test]
fn a_command_of_a_joined_mac_runs_on_the_one_with_the_records() {
    let _budget = Budget::take(8);
    let (hub, mac) = (Mac::new(), Mac::new());
    // Before that each is a Mac alone, and has nothing of all this.
    for m in [&hub, &mac] {
        assert_eq!(m.say("echo here").1, "here\n");
        assert_eq!(m.starts(), 1);
        for f in [
            "mac.json",
            "calls.db",
            "calls.sock",
            "sessions.sock",
            "notices.db",
        ] {
            assert!(!m.at(".millryte").join(f).exists(), "{f}");
        }
    }
    mac.joins(&hub);
    let all = mac.say("echo out; echo err >&2; exit 3");
    assert_eq!(all, (Some(3), "out\n".into(), "err\n".into()));
    assert_eq!((hub.starts(), mac.starts()), (2, 1));
    let caller = std::fs::read(hub.at("place/caller")).unwrap();
    let caller: Value = serde_json::from_slice(&caller).unwrap();
    assert_eq!(
        (&caller["here"], &caller["session"]),
        (&json!(false), &json!("one"))
    );

    // More than the link takes at once.
    let (code, out, _) = mac.say("head -c 20000000 /dev/zero | tr '\\0' a");
    assert_eq!((code, out.len()), (Some(0), 20_000_000));
    assert!(out.bytes().all(|b| b == b'a'));

    // The Mac with the records uses its own as before.
    assert_eq!(hub.say("echo own").1, "own\n");

    // The other one is removed, and hears so.
    let name = hub.now()["link"]["macs"][0]["name"]
        .as_str()
        .unwrap()
        .to_owned();
    hub.click(&format!("remove {name}"));
    let before = hub.starts();
    mac.until("still connected", |s| {
        s["link"]["joined"]["state"] == "removed"
    });
    let (code, _, err) = mac.say("echo no");
    assert_eq!(code, Some(77), "{err}");
    assert_eq!((hub.starts(), mac.starts()), (before, 1));
}

/// Files of many megabytes, over the link itself. One that is refused while they are still on their way hears why.
#[test]
fn files_go_over_the_link_and_a_refusal_does_not_wait_for_them() {
    let _budget = Budget::take(8);
    let (hub, mac) = (Mac::new(), Mac::new());
    mac.joins(&hub);
    let review = |args: &[&str]| {
        let mut c = mac.command(args);
        let mut desk = Command::new(mac.at("bin/review-desk"));
        desk.args(args).env_clear().current_dir(mac.at("place"));
        desk.envs(
            c.stdin(Stdio::null())
                .get_envs()
                .filter_map(|(k, v)| Some((k, v?))),
        );
        desk.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        said(desk.spawn().unwrap())
    };
    let large: Vec<u8> = (0..40_000_000u32).map(|n| (n % 251) as u8).collect();
    std::fs::write(mac.at("place/large.bin"), &large).unwrap();
    let names = r#"{"evidence":[{"file":"large.bin"}]}"#;
    std::fs::write(mac.at("place/names.json"), names).unwrap();
    let sum = |f: &str| {
        let o = Command::new("/usr/bin/shasum")
            .args(["-a", "256", f])
            .current_dir(mac.at("place"))
            .output()
            .unwrap();
        String::from_utf8(o.stdout).unwrap()
    };
    let put = ["evidence", "put", "--review", "7", "--file", "names.json"];
    let all = review(&put);
    // With the names that the agent knows.
    let want = sum("names.json") + &sum("large.bin");
    assert_eq!(all, (Some(0), want, String::new()));
    let folders = || {
        std::fs::read_dir(hub.at(".millryte/calls"))
            .unwrap()
            .count()
    };
    hub.waits_for("the files are left", || folders() == 0);

    // A list from another day has an option that the other Mac never allowed.
    let kept = mac.at(".millryte/mcp/commands.json");
    let role: Value =
        serde_json::from_slice(&std::fs::read(mac.at(".millryte/mac.json")).unwrap()).unwrap();
    let old = json!({ "format": 1, "mac": role["records"]["id"], "commands": "write review-desk evidence put --review= --file=<- --burn\n" });
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    std::fs::write(&kept, old.to_string()).unwrap();
    let start = Instant::now();
    let (code, out, err) = review(&[&put[..5], &["large.bin", "--burn"]].concat());
    assert_eq!((code, &*out), (Some(77), ""), "{err}");
    assert!(err.contains("Nothing was done."), "{err}");
    // Before anybody's patience of 30 seconds is over.
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
    assert_eq!((hub.starts(), folders()), (1, 0));
}

/// With an app that was killed, whichever of the two it was, nothing is run, and the next one deletes what had arrived.
#[test]
fn an_app_that_is_killed_inside_the_files_of_a_call_leaves_nothing_and_runs_nothing() {
    let _budget = Budget::take(8);
    let (mut hub, mut mac) = (Mac::new(), Mac::new());
    mac.joins(&hub);
    // The numbers are whole only from the start of the other app on, and an age is rounded up.
    std::thread::sleep(Duration::from_millis(2500));
    std::fs::write(mac.at("place/large.bin"), vec![b'x'; 60 << 20]).unwrap();
    let folders = |hub: &Mac| std::fs::read_dir(hub.at(".millryte/calls")).map_or(0, |d| d.count());
    for the_hub in [false, true] {
        let c = mac.command(&["brief", "put", "--review", "7", "--file", "large.bin"]);
        let mut desk = Command::new(mac.at("bin/review-desk"));
        desk.args(c.get_args()).env_clear();
        desk.envs(c.get_envs().filter_map(|(k, v)| Some((k, v?))));
        desk.current_dir(mac.at("place"));
        desk.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let c = desk.spawn().unwrap();
        let start = Instant::now();
        while folders(&hub) == 0 {
            assert!(start.elapsed() < LONG, "nothing arrives");
            std::thread::sleep(Duration::from_millis(1));
        }
        let killed = if the_hub { &mut hub } else { &mut mac };
        killed.kills_its_app();
        killed.starts_its_app(None);
        let (code, out, err) = said(c);
        // 75 if it is known that it never ran, and 76 if the app that would know has just begun.
        assert!(matches!(code, Some(75 | 76)), "{code:?} {err}");
        assert_eq!(out, "");
        hub.waits_for("the files are left", || folders(&hub) == 0);
        assert_eq!((hub.starts(), mac.starts()), (0, 0), "{err}");
        mac.is_connected();
    }
}

/// The link of a Mac whose app has ended, with its key: a joined Mac that checks nothing.
fn in_its_place(mac: &Mac) -> Link {
    let link = Link::start(With {
        own: None,
        home: mac.at(".millryte"),
        real: false,
        port: mac.port,
        pace: Pace::default(),
        near: find::at_home,
        name: Box::new(|| "Laptop".into()),
        tools: Box::new(Default::default),
        still: Box::new(|write| {
            write();
            Ok(())
        }),
        calls: None,
    });
    mac.waits_for("not connected again", || {
        let joined = link.status().and_then(|s| s.joined);
        joined.is_some_and(|j| j.state == LinkState::Connected)
    });
    link
}

/// The first line of the answer, and what stands behind it. An error if the stream was not finished.
fn sends(link: &Link, line: &Value, body: &str) -> (Value, String) {
    let mut s = link.handle().open().expect("a stream");
    // In one piece: a refusal can come after the line, and before a body that is sent by itself.
    s.write_all(format!("{line}\n{body}").as_bytes()).unwrap();
    s.finish().unwrap();
    let mut all = String::new();
    s.read_to_string(&mut all).unwrap();
    let (first, rest) = all.split_once('\n').expect("a line");
    (serde_json::from_str(first).unwrap(), rest.into())
}

/// What stands on the link itself. Once two apps have joined, this takes the place of the joined one, with its key, and speaks to the other
/// over the link.
#[test]
fn a_page_of_the_mac_with_the_records_is_read_and_changed_over_the_link() {
    let _budget = Budget::take(8);
    let (hub, mut mac) = (Mac::new(), Mac::new());
    mac.joins(&hub);
    mac.kills_its_app();
    let link = in_its_place(&mac);
    let sends = |line: Value, body: &str| sends(&link, &line, body);
    let ask = |line: Value| sends(line, "");
    let page = |method: &str, path: &str| json!({ "page": { "tool": "floor", "method": method, "path": path, "headers": [] } });

    let (said, body) = ask(page("GET", "/health"));
    assert_eq!(said["answer"]["status"], 200, "{said}");
    assert_eq!(said["answer"]["stdout"], body.len());
    let health: Value = serde_json::from_str(&body).unwrap();
    // Not the Floor of this Mac.
    assert_eq!(health["store"]["path"], json!(hub.at("data/store.db")));
    let (said, body) = ask(page("GET", "/"));
    assert_eq!(said["answer"]["status"], 200, "{said}");
    assert!(body.starts_with("This is a test page"), "{body}");

    for (line, code) in [
        (
            page("GET", "/ HTTP/1.1\r\nHost: x\r\n\r\nPOST /use"),
            "malformed",
        ),
        (page("GET", "/a%2fb"), "malformed"),
        (page("POST", "/use"), "malformed"),
    ] {
        let (said, body) = ask(line);
        assert_eq!((&said["refused"]["code"], &*body), (&json!(code), ""));
    }

    // A change that `/health` shows.
    let number = |n: u32| format!("{n:032x}");
    let change = |n: u32, tool: &str, path: &str, body: &str| {
        let line = json!({ "call": { "number": number(n), "kind": "page", "tool": tool, "method": "POST", "path": path,
            "headers": [["Origin", "http://localhost:1"]], "start_within": 20,
            "files": [{ "name": "", "size": body.len(), "modified": 0 }] } });
        sends(line, body).0
    };
    let unsent = || {
        let health: Value = serde_json::from_str(&ask(page("GET", "/health")).1).unwrap();
        health["unsent"].clone()
    };
    let (yes, no) = (r#"{"unsent":true}"#, r#"{"unsent":false}"#);
    let said = change(1, "floor", "/use", yes);
    assert_eq!(said["answer"]["status"], 204, "{said}");
    assert_eq!(unsent(), true);
    assert_eq!(change(2, "floor", "/use", no)["answer"]["status"], 204);
    assert_eq!(unsent(), false);
    // The first one again. Only that it was made is said, and it is not made a second time.
    let known = json!({ "answer": { "number": number(1), "state": "ended", "status": 204 } });
    assert_eq!(change(1, "floor", "/use", yes), known);
    assert_eq!(unsent(), false);
    let said = change(3, "rulebook", "/decide", "{}");
    assert_eq!(said["refused"]["code"], "sign_off", "{said}");

    // No command was run for any of it.
    assert_eq!(hub.starts(), 0);
    link.shut_down();
}

/// The user switches the right to sign off while changes are on their way over the link, from a Mac that checks nothing itself.
#[test]
fn no_decision_gets_past_the_moment_when_the_right_is_switched_off() {
    let _budget = Budget::take(8);
    let (hub, mut mac) = (Mac::new(), Mac::new());
    mac.joins(&hub);
    let name = hub.now()["link"]["macs"][0]["name"].clone();
    let shown = |s: &Value| s["link"]["macs"][0]["sign_off"].clone();
    let switch = |may: bool| {
        let what = if may { "may" } else { "may-not" };
        hub.click(&format!("{what} {}", name.as_str().unwrap()));
        hub.until("not switched", |s| shown(s) == may);
    };
    let list = || std::fs::read(hub.at(".millryte/mac.json")).unwrap();
    let before = list();

    // Nothing that is said to an app on either Mac, or over the link, switches it on.
    let id = hub.now()["link"]["macs"][0]["id"].clone();
    let lies = [
        json!({ "do": "status", "sign_off": true }),
        json!({ "do": "sign_off", "id": id, "may": true }),
        json!({ "list": {}, "sign_off": true }),
        json!({ "sign_off": { "id": id, "may": true } }),
        json!({ "page": { "tool": "floor", "method": "GET", "path": "/", "headers": [], "sign_off": true } }),
        json!({ "ask": { "number": "e".repeat(32), "age": 1, "sign_off": true } }),
    ];
    // The app opens it a moment after it has joined.
    let calls = mac.at(".millryte/calls.sock");
    mac.waits_for("nobody hears this Mac's programs", || {
        UnixStream::connect(&calls).is_ok()
    });
    let to = between(&mac);
    for line in &lies {
        for m in [&hub, &mac] {
            let mut s = UnixStream::connect(m.at(".millryte/app.sock")).unwrap();
            s.set_read_timeout(Some(LONG)).unwrap();
            writeln!(s, "{line}").unwrap();
            BufReader::new(s).read_line(&mut String::new()).unwrap();
        }
        hears(&mac, &to, line);
    }
    mac.kills_its_app();
    let link = in_its_place(&mac);
    for line in &lies {
        sends(&link, line, "");
    }
    assert_eq!(list(), before);
    assert_eq!(shown(&hub.now()), false);

    let next = AtomicU32::new(1);
    let number = |n: u32| format!("{n:032x}");
    // The number, and whether it was made.
    let decides = |method: &str, path: &str| {
        let n = next.fetch_add(1, SeqCst);
        let line = json!({ "call": { "number": number(n), "kind": "page", "tool": "review-desk", "method": method, "path": path,
            "headers": [["Origin", "http://localhost:1"]], "start_within": 20, "sign_off": true,
            "files": [{ "name": "", "size": 2, "modified": 0 }] } });
        let said = sends(&link, &line, "{}").0;
        let made = said["answer"]["status"] == 204;
        assert!(made || said["refused"]["code"] == "sign_off", "{said}");
        (n, made)
    };
    let decided = || std::fs::read_to_string(hub.at("place/decided")).unwrap_or_default();

    // Every line of the list, on one connection.
    let all = &Lists::built_in().pages;
    let all = all.iter().filter(|p| p.sign_off && p.tool == "review-desk");
    let all: Vec<_> = all
        .map(|p| {
            let parts = p.path.split('/');
            let parts = parts.map(|p| if p.starts_with('{') { "1" } else { p });
            (p.method.as_str(), parts.collect::<Vec<_>>().join("/"))
        })
        .collect();
    assert!(all.len() > 10);
    for may in [false, true, false] {
        if may != shown(&hub.now()) {
            switch(may);
        }
        for (method, path) in &all {
            assert_eq!(decides(method, path).1, may, "{method} {path}");
        }
    }
    assert_eq!(decided().lines().count(), all.len());

    // Many at once, while it is switched again and again. What began after it was off, and ended before it was on, is refused.
    const CONFIRM: &str = "/api/v1/reviews/1/brief/confirm";
    let over = AtomicBool::new(false);
    let mut off = vec![];
    let made: Vec<_> = std::thread::scope(|s| {
        let sender = || {
            let mut all = vec![];
            while !over.load(SeqCst) {
                let began = Instant::now();
                let (n, made) = decides("POST", CONFIRM);
                all.push((n, made, began, Instant::now()));
            }
            all
        };
        let senders: Vec<_> = (0..6).map(|_| s.spawn(sender)).collect();
        // Also if a switch fails: otherwise the others would never end.
        let switched = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for _ in 0..10 {
                switch(true);
                std::thread::sleep(Duration::from_millis(150));
                switch(false);
                let since = Instant::now();
                std::thread::sleep(Duration::from_millis(150));
                off.push((since, Instant::now()));
            }
        }));
        over.store(true, SeqCst);
        let all = senders
            .into_iter()
            .flat_map(|t| t.join().unwrap())
            .collect();
        switched.unwrap();
        all
    });
    let at_the_tool = decided();
    let at_the_tool: BTreeSet<_> = at_the_tool.lines().collect();
    let (mut yes, mut no) = (0, 0);
    for (n, made, began, ended) in made {
        // Refused means that the tool has heard nothing of it.
        assert_eq!(at_the_tool.contains(&*number(n)), made, "{n}");
        if off.iter().any(|(from, to)| began >= *from && ended <= *to) {
            assert!(!made, "{n} was made while the right was off");
            no += 1;
        }
        yes += usize::from(made);
    }
    assert!(
        yes > 10 && no > 10,
        "{yes} made, {no} refused: too few to say anything"
    );

    // They are noted with the right, and wait for an update to end. It is switched off before they begin.
    switch(true);
    // The last call has been answered, and can still have the lock for a moment.
    let mut lock = Lock::open(&hub.at(".millryte")).unwrap();
    let until = Instant::now() + LONG;
    let alone = loop {
        match lock.try_alone() {
            Ok(alone) => break alone,
            Err(held) => lock = held,
        }
        assert!(Instant::now() < until, "somebody has the lock");
        std::thread::sleep(Duration::from_millis(10));
    };
    std::thread::scope(|s| {
        let from = next.load(SeqCst);
        let wait: Vec<_> = (0..6)
            .map(|_| s.spawn(|| decides("POST", CONFIRM)))
            .collect();
        hub.waits_for("they are not noted", || {
            let noted = hub.numbers();
            (from..from + 6).all(|n| noted.contains(&number(n)))
        });
        switch(false);
        drop(alone);
        for t in wait {
            let (n, made) = t.join().unwrap();
            assert!(!made && !decided().contains(&number(n)), "{n}");
        }
    });
    link.shut_down();
}

/// What a browser on this Mac gets from a tool's usual address.
fn browser(m: &Mac, method: &str, path: &str, body: &str) -> (u16, String) {
    let (status, _, body) = browser_with(m, method, path, "", body);
    (status, body)
}

/// `more`: whole lines of the request. With the head of the answer.
fn browser_with(
    m: &Mac,
    method: &str,
    path: &str,
    more: &str,
    body: &str,
) -> (u16, String, String) {
    answer(m, method, path, more, body).expect("an answer")
}

/// `None`: closed without a byte.
fn answer(
    m: &Mac,
    method: &str,
    path: &str,
    more: &str,
    body: &str,
) -> Option<(u16, String, String)> {
    let mut c = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, m.tool)).unwrap();
    c.set_read_timeout(Some(LONG)).unwrap();
    let host = format!("floor.localhost:{}", m.tool);
    let size = body.len();
    let more = match method {
        "GET" => more.to_owned(),
        _ => format!("{more}Origin: http://{host}\r\nContent-Length: {size}\r\n"),
    };
    write!(
        c,
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nAccept: text/html\r\n{more}\r\n{body}"
    )
    .unwrap();
    let mut all = String::new();
    c.read_to_string(&mut all).unwrap();
    if all.is_empty() {
        return None;
    }
    let (head, body) = all.split_once("\r\n\r\n").expect("a whole answer");
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    Some((status, head.into(), body.into()))
}

/// The other one is gone, in the middle of a change on a page, and this Mac joins again: another one.
#[test]
fn a_mac_that_joins_another_one_without_leaving_first_shows_the_pages_of_that_one() {
    let _budget = Budget::take(12);
    let (mut hub, new, mac) = (Mac::new(), Mac::new(), Mac::new());
    let store = |health: &str| {
        let v: Value = serde_json::from_str(health).unwrap();
        v["store"]["path"].clone()
    };
    let own = |m: &Mac| json!(m.at("data/store.db"));
    // Which cookies the tool got, and the one that it gave, as the browser sends it.
    let cookies = |sends: &str| {
        let sends = format!("Cookie: {sends}\r\n");
        let (status, head, got) = browser_with(&mac, "GET", "/cookies", &sends, "");
        assert_eq!(status, 200, "{got}");
        let gives = head.lines().find_map(|l| l.strip_prefix("set-cookie: "));
        let gives = gives.expect("no cookie").split(';').next().unwrap();
        (got, gives.to_owned())
    };
    mac.joins(&hub);
    mac.until("not elsewhere", |s| s["tools"][0]["state"] == "elsewhere");
    let (status, body) = browser(&mac, "GET", "/health", "");
    assert_eq!(status, 200, "{body}");
    assert_eq!(store(&body), own(&hub));
    let (got, old) = cookies("a=b");
    assert_eq!(got, "none");
    assert!(cookies(&old).0.starts_with("who="));

    let slow = json!({ "unsent": true, "slow": 40_000 }).to_string();
    std::thread::scope(|s| {
        let change = s.spawn(|| browser(&mac, "POST", "/use", &slow));
        let unsent = |m: &Mac| {
            browser(m, "GET", "/health", "")
                .1
                .contains("\"unsent\":true")
        };
        hub.waits_for("the change does not arrive", || unsent(&hub));
        hub.kills_its_app();
        mac.until("the link still seems to be there", |s| {
            s["link"]["joined"]["state"] != "connected"
        });
        mac.asks_to_join(&new);
        // What comes for the one before while it changes over is closed without a byte, so that nothing of it reaches the new one. Only here
        // that counts as "not yet".
        let (end, mut closed) = (Instant::now() + LONG, 0);
        loop {
            match answer(&mac, "GET", "/health", "", "") {
                None => closed += 1,
                Some((200, _, body)) => {
                    assert_eq!(store(&body), own(&new), "{body}");
                    break;
                }
                Some(_) => {}
            }
            assert!(
                Instant::now() < end,
                "not the pages of the new one, and closed {closed} times without an answer"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let (status, said) = change.join().unwrap();
        assert!(
            status == 502 && said.contains("It is not known whether this was done"),
            "{status} {said}"
        );
        assert!(!unsent(&new), "it was sent to the new one");
    });
    let (got, given) = cookies(&old);
    assert_eq!(got, "none", "a cookie of the one before");
    let mark = |c: &str| c.split("who=").next().unwrap().to_owned();
    assert_ne!(mark(&old), mark(&given));
    assert!(cookies(&given).0.starts_with("who="));
    let (status, _) = browser(&mac, "POST", "/use", r#"{"unsent":true}"#);
    assert_eq!(status, 204);
    assert_eq!(hub.starts() + new.starts() + mac.starts(), 0);
}

#[test]
fn a_browser_on_a_joined_mac_has_the_pages_of_the_other_one_at_the_usual_address() {
    let _budget = Budget::take(8);
    let (mut hub, mac) = (Mac::new(), Mac::new());
    let health = |m: &Mac| -> Value {
        let (status, body) = browser(m, "GET", "/health", "");
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    };
    let store = |m: &Mac| json!(m.at("data/store.db"));
    assert_eq!(health(&mac)["store"]["path"], store(&mac), "its own");
    mac.joins(&hub);
    mac.until("not elsewhere", |s| s["tools"][0]["state"] == "elsewhere");
    assert_eq!(health(&mac)["store"]["path"], store(&hub));
    let (status, page) = browser(&mac, "GET", "/", "");
    assert!(
        status == 200 && page.starts_with("This is a test page"),
        "{page}"
    );
    for unsent in [true, false] {
        let body = json!({ "unsent": unsent }).to_string();
        assert_eq!(browser(&mac, "POST", "/use", &body), (204, String::new()));
        assert_eq!(health(&hub)["unsent"], unsent);
    }
    // Not on the other Mac's list for this tool.
    let (status, said) = browser(&mac, "POST", "/decide", "{}");
    assert!(
        status == 400 && said.starts_with("This request cannot be passed on to "),
        "{status} {said}"
    );

    // The other Mac goes, and comes back.
    hub.kills_its_app();
    mac.waits_for("the page does not wait", || {
        let (status, page) = browser(&mac, "GET", "/", "");
        status == 503 && page.contains("This page looks again every few seconds")
    });
    hub.starts_its_app(None);
    mac.waits_for("the page does not come back", || {
        browser(&mac, "GET", "/", "").0 == 200
    });

    mac.click("leave");
    mac.until("its own does not run", |s| {
        s["tools"][0]["state"] == "running"
    });
    assert_eq!(health(&mac)["store"]["path"], store(&mac));
    assert_eq!(hub.starts() + mac.starts(), 0, "no command was run for it");
}

/// One session, as an agent's program has it.
#[test]
fn an_agent_of_a_joined_mac_uses_the_tools_of_the_one_with_the_records() {
    let _budget = Budget::take(8);
    let (hub, mac) = (Mac::new(), Mac::new());
    mac.joins(&hub);
    for (m, text) in [(&hub, "from the hub"), (&mac, "from here")] {
        let call = format!("echo x >> ran; TEXT='{text}'");
        std::fs::write(m.at("place/call"), call).unwrap();
    }
    let mut c = mac.command(&["mcp"]).stdin(Stdio::piped()).spawn().unwrap();
    let mut to = c.stdin.take().unwrap();
    let mut from = BufReader::new(c.stdout.take().unwrap()).lines();
    let mut ask = |id: u32, method: &str, params: Value| -> Value {
        let line = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(to, "{line}").unwrap();
        let said: Value = serde_json::from_str(&from.next().unwrap().unwrap()).unwrap();
        assert_eq!(said["id"], id, "{said}");
        said["result"].clone()
    };
    let hello = ask(
        1,
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {} }),
    );
    assert_eq!(hello["instructions"], "from there");
    let list = ask(2, "tools/list", json!({}));
    let names: Vec<_> = list["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| &t["name"])
        .collect();
    assert_eq!(
        names,
        ["floor_say", "floor_inbox"],
        "one of them is not for agents"
    );
    let said = ask(
        3,
        "tools/call",
        json!({ "name": "floor_say", "arguments": { "body": "x" } }),
    );
    assert_eq!(said["content"][0]["text"], "from the hub");
    let ran = |m: &Mac| std::fs::read_to_string(m.at("place/ran")).unwrap_or_default();
    assert_eq!((&*ran(&hub), &*ran(&mac)), ("x\n", ""));
    let caller = std::fs::read(hub.at("place/caller")).unwrap();
    let caller: Value = serde_json::from_slice(&caller).unwrap();
    assert_eq!(
        (&caller["here"], &caller["session"]),
        (&json!(false), &json!("one"))
    );
    // It ends with its input, as when the session is closed.
    drop(to);
    assert!(c.wait().unwrap().success());
}

#[test]
fn a_call_survives_the_end_of_the_app_here_and_is_not_run_again_after_the_end_of_the_one_there() {
    let _budget = Budget::take(8);
    let (mut hub, mut mac) = (Mac::new(), Mac::new());
    mac.joins(&hub);
    // The numbers are whole only from the start of the other app on, and an age is rounded up.
    std::thread::sleep(Duration::from_millis(2500));
    let waits = "touch runs; while [ ! -e go ] && kill -0 $PPID; do sleep 0.05; done; echo done";
    let c = mac.command(&["say", waits]).spawn().unwrap();
    hub.waits_for("it does not run", || hub.at("place/runs").exists());
    mac.kills_its_app();
    mac.starts_its_app(None);
    mac.is_connected();
    std::fs::write(hub.at("place/go"), "").unwrap();
    assert_eq!(said(c), (Some(0), "done\n".into(), String::new()));
    assert_eq!(hub.starts(), 1);

    let c = mac
        .command(&["say", "touch again; sleep 3; echo late"])
        .spawn()
        .unwrap();
    hub.waits_for("it does not run", || hub.at("place/again").exists());
    hub.kills_its_app();
    hub.starts_its_app(None);
    let (code, out, err) = said(c);
    assert_eq!((code, &*out), (Some(76), ""), "{err}");
    assert!(err.contains("may have been done"), "{err}");
    assert_eq!((hub.starts(), mac.starts()), (2, 0));
}

#[test]
fn a_call_that_still_runs_when_the_other_app_ends_has_its_answer() {
    let _budget = Budget::take(8);
    let (mut hub, mac) = (Mac::new(), Mac::new());
    mac.joins(&hub);
    let short = mac
        .command(&["say", "touch runs; sleep 2; echo done"])
        .spawn()
        .unwrap();
    // It takes longer than anybody waits for it.
    let long = "touch long; sleep 14";
    let long = mac.command(&["say", long]).spawn().unwrap();
    for f in ["runs", "long"] {
        hub.waits_for("it does not run", || hub.at("place").join(f).exists());
    }
    let start = Instant::now();
    let mut app = hub.app.take().unwrap();
    unsafe { libc::kill(app.id() as i32, libc::SIGTERM) };
    app.wait().unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(13),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(said(short), (Some(0), "done\n".into(), String::new()));
    hub.starts_its_app(None);
    let (code, _, err) = said(long);
    assert_eq!(code, Some(76), "{err}");
}

/// Its command writes into the records of that Mac, so these cannot be given up yet.
#[test]
fn a_mac_does_not_join_while_a_command_of_an_app_that_was_killed_still_runs() {
    let _budget = Budget::take(12);
    let (hub, guest, mut mac) = (Mac::new(), Mac::new(), Mac::new());
    guest.joins(&mac);
    // Not for as long as its app runs, as the others: that one is killed here. It ends by itself after a while.
    let slow = "touch runs; for i in {1..400}; do [ -e go ] && break; sleep 0.1; done; touch over";
    let mut c = guest.command(&["say", slow]).spawn().unwrap();
    mac.waits_for("it does not run", || mac.at("place/runs").exists());
    mac.kills_its_app();
    mac.starts_its_app(None);
    let name = mac.now()["link"]["macs"][0]["name"]
        .as_str()
        .unwrap()
        .to_owned();
    mac.click(&format!("remove {name}"));
    c.kill().unwrap();
    c.wait().unwrap();
    mac.asks_to_join(&hub);
    let s = mac.until("it is not refused", |s| {
        s["link"]["joining"]["step"] == "failed"
    });
    let go = std::fs::write(mac.at("place/go"), "");
    let why = s["link"]["joining"].to_string();
    assert!(why.contains("started again"), "{why}");
    assert_eq!(mac.role(), "records");
    go.unwrap();
    mac.waits_for("it does not end", || mac.at("place/over").exists());
    std::thread::sleep(Duration::from_millis(500));
    mac.joins(&hub);
    assert_eq!(mac.role(), "joined");
}

/// Killed, and not only told to end. The next start finds a Mac with records and all answers, or a joined one without any.
#[test]
fn an_app_that_is_killed_while_it_joins_has_all_answers_or_none() {
    let _budget = Budget::take(12);
    let guest = Mac::new();
    let hub = Mac::new();
    for step in ["closed", "written", "removed"] {
        let mut mac = Mac::new();
        mac.app
            .as_mut()
            .map(|a| unsafe { libc::kill(a.id() as i32, libc::SIGTERM) });
        mac.app.take().unwrap().wait().unwrap();
        mac.starts_its_app(Some(step));
        guest.joins(&mac);
        assert_eq!(guest.say("echo Kuchen").1, "Kuchen\n");
        assert_eq!(mac.kept(), (1, 1), "{step}");
        // It can only join when none is joined to it.
        let name = mac.now()["link"]["macs"][0]["name"]
            .as_str()
            .unwrap()
            .to_owned();
        mac.click(&format!("remove {name}"));
        guest.click("leave");
        guest.until("has not left", |s| s["link"]["joined"].is_null());

        mac.asks_to_join(&hub);
        mac.waits_for("it was not killed", || mac.at("killed").exists());
        mac.app.take().unwrap().wait().unwrap();
        let joined = step != "closed";
        let role = if joined { "joined" } else { "records" };
        assert_eq!(mac.role(), role, "{step}");
        assert_eq!(mac.kept(), (1, i64::from(step != "removed")), "{step}");

        mac.starts_its_app(None);
        if joined {
            mac.waits_for("the answers are still there", || mac.kept() == (1, 0));
            mac.is_connected();
            assert_eq!(mac.say("echo there").1, "there\n", "{step}");
        } else {
            assert_eq!(mac.kept(), (1, 1), "{step}");
            assert_eq!(mac.say("echo own").1, "own\n", "{step}");
        }
    }
}

/// Joined to the first. The second one has run a command before, so its numbers are whole for longer than any call to the first, and of one
/// that it does not know it says that it never arrived. A Mac that never ran any would only say that it cannot know.
fn three() -> (Mac, Mac, Mac) {
    let (first, second, mac) = (Mac::new(), Mac::new(), Mac::new());
    mac.joins(&second);
    assert_eq!(mac.say("echo there").1, "there\n");
    mac.leaves();
    mac.joins(&first);
    // An age is rounded up.
    std::thread::sleep(Duration::from_millis(2500));
    (first, second, mac)
}

/// For which two Macs a program on this one speaks now.
fn between(mac: &Mac) -> Value {
    let book = std::fs::read(mac.at(".millryte/mac.json")).unwrap();
    let book: Value = serde_json::from_slice(&book).unwrap();
    json!({ "this": book["id"], "records": book["records"]["id"] })
}

/// What a program hears that says one line to the app on this Mac.
#[track_caller]
fn hears(mac: &Mac, between: &Value, line: &Value) -> Value {
    let mut c = UnixStream::connect(mac.at(".millryte/calls.sock")).unwrap();
    c.set_read_timeout(Some(LONG)).unwrap();
    let hello = json!({ "link": 1, "oldest": 1, "millryte": "0" });
    let hello = json!({ "hello": hello, "between": between });
    write!(c, "{hello}\n{line}\n").unwrap();
    c.shutdown(std::net::Shutdown::Write).unwrap();
    let mut from = BufReader::new(c);
    let mut said = String::new();
    from.read_line(&mut said).unwrap();
    said.clear();
    from.read_line(&mut said).unwrap();
    serde_json::from_str(&said).expect(&said)
}

/// Without this the tests here would pass if anything were asked of the second Mac.
#[track_caller]
fn would_say_never(mac: &Mac, since: Instant) {
    let age = since.elapsed().as_secs() + 1;
    let ask = json!({ "ask": { "number": "e".repeat(32), "age": age } });
    let said = hears(mac, &between(mac), &ask);
    assert_eq!(said["answer"]["state"], "never", "{said}");
}

/// Joins the second Mac while a call to the first one runs. Only a Mac that cannot reach the other one can do that without leaving.
#[track_caller]
fn joins_another(mac: &Mac, first: &mut Mac, second: &Mac, leaves: bool) {
    if leaves {
        mac.leaves();
    } else {
        first.kills_its_app();
        mac.until("still in reach", |s| {
            s["link"]["joined"]["state"] == "cannot_reach"
        });
    }
    mac.joins(second);
}

const SLOW: &str =
    "touch runs; for i in {1..900}; do [ -e go ] && break; sleep 0.05; done; echo done";

/// The number in "`millryte call <number>`".
#[track_caller]
fn number_in(err: &str) -> String {
    let (_, after) = err.split_once("millryte call ").expect(err);
    after[..32].into()
}

/// What came of a call to the first Mac, once this one has joined the second.
#[track_caller]
fn nobody_knows(all: &(Option<i32>, String, String)) {
    let (code, out, err) = all;
    assert_eq!((*code, &**out), (Some(76), ""), "{err}");
    assert!(err.contains("The call may have been done."), "{err}");
    assert!(!err.contains("Nothing was done"), "{err}");
}

#[test]
fn a_command_asks_no_other_mac_what_became_of_it() {
    let _budget = Budget::take(12);
    for leaves in [true, false] {
        let (mut first, second, mac) = three();
        let before = second.numbers();
        let since = Instant::now();
        let c = mac.command(&["say", SLOW]).spawn().unwrap();
        first.waits_for("it does not run", || first.at("place/runs").exists());
        joins_another(&mac, &mut first, &second, leaves);
        let all = said(c);
        std::fs::write(first.at("place/go"), "").unwrap();
        nobody_knows(&all);
        assert_eq!(second.numbers(), before, "it has heard of the call");
        assert_eq!((first.starts(), second.starts()), (1, 1));

        // Asked for by hand, it goes to the second one, which does not know it. That is not the same as never done.
        for _ in 0..2 {
            let mut c = Command::new(mac.at("bin/millryte"));
            c.args(["call", &number_in(&all.2)])
                .env_clear()
                .env("HOME", mac.dir.path())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let (code, _, err) = said(c.spawn().unwrap());
            assert_eq!(code, Some(76), "{err}");
            assert!(!err.contains("Nothing was done"), "{err}");
        }
        would_say_never(&mac, since);
    }
}

/// As a program says it that was started before.
#[test]
fn nothing_for_the_mac_before_reaches_the_one_that_is_joined_now() {
    let _budget = Budget::take(12);
    let (_first, second, mac) = three();
    let old = between(&mac);
    let since = Instant::now();
    mac.leaves();
    mac.joins(&second);
    let before = second.numbers();
    let of = json!({ "number": "a".repeat(32), "age": 1 });
    // Whether the other Mac would take it is not looked at here.
    let mut call = of.clone();
    call["kind"] = json!("command");
    for line in [
        json!({ "call": call }),
        json!({ "ask": of }),
        json!({ "stop": of }),
        json!({ "got": of }),
    ] {
        let said = hears(&mac, &old, &line);
        assert_eq!(said["refused"]["code"], "other_mac", "{line} {said}");
    }
    assert_eq!(second.numbers(), before);
    assert_eq!(second.starts(), 1);
    would_say_never(&mac, since);
}

#[test]
fn a_command_whose_mac_is_removed_while_it_runs_does_not_hear_that_nothing_was_done() {
    let _budget = Budget::take(8);
    let (hub, mac) = (Mac::new(), Mac::new());
    mac.joins(&hub);
    let c = mac.command(&["say", SLOW]).spawn().unwrap();
    hub.waits_for("it does not run", || hub.at("place/runs").exists());
    let name = hub.now()["link"]["macs"][0]["name"]
        .as_str()
        .unwrap()
        .to_owned();
    hub.click(&format!("remove {name}"));
    let all = said(c);
    std::fs::write(hub.at("place/go"), "").unwrap();
    nobody_knows(&all);
    // One that begins after that is refused before anything is done.
    let (code, _, err) = mac.say("touch wrong");
    assert_eq!(code, Some(77), "{err}");
    assert!(err.contains("Nothing was done."), "{err}");
    assert_eq!(hub.starts(), 1);
}

/// The numbers belong to this Mac's id. With the same one, the other Mac says what became of the call. With a new key it does not know the
/// number, and must not be believed.
#[test]
fn a_command_whose_mac_was_left_and_joined_again_has_its_answer_unless_the_key_is_new() {
    let _budget = Budget::take(8);
    for new_key in [false, true] {
        let (hub, mac) = (Mac::new(), Mac::new());
        mac.joins(&hub);
        std::thread::sleep(Duration::from_millis(2500));
        let id = || {
            let text = std::fs::read(mac.at(".millryte/mac.json")).unwrap();
            serde_json::from_slice::<Value>(&text).unwrap()["id"].take()
        };
        let before = id();
        let c = mac.command(&["say", SLOW]).spawn().unwrap();
        hub.waits_for("it does not run", || hub.at("place/runs").exists());
        if new_key {
            std::fs::remove_file(mac.at(".millryte/mac.key")).unwrap();
        }
        mac.leaves();
        // For a while it is joined to none, and goes on asking.
        std::thread::sleep(Duration::from_secs(1));
        mac.joins(&hub);
        assert_eq!(id() != before, new_key);
        if new_key {
            nobody_knows(&said(c));
            assert_eq!(hub.numbers().len(), 1);
            std::fs::write(hub.at("place/go"), "").unwrap();
        } else {
            std::fs::write(hub.at("place/go"), "").unwrap();
            assert_eq!(said(c), (Some(0), "done\n".into(), String::new()));
        }
        assert_eq!(hub.starts(), 1);
    }
}

/// It holds the port no longer than a moment, whatever still runs for that Mac.
#[track_caller]
fn lets_go_of_the_port(hub: &Mac) {
    let end = Instant::now() + Duration::from_secs(5);
    while !is_free(hub.port) {
        assert!(Instant::now() < end, "port {} is still taken", hub.port);
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// No other Mac is joined here, so the hub stops listening, and begins again for the next one.
#[test]
fn the_only_mac_leaves_during_a_command_and_joins_again_before_its_end() {
    let _budget = Budget::take(8);
    let (hub, mac) = (Mac::new(), Mac::new());
    mac.joins(&hub);
    // It has a history, or the hub could not tell a call that never came.
    std::thread::sleep(Duration::from_millis(2500));
    let mut c = mac.command(&["say", SLOW]).spawn().unwrap();
    hub.waits_for("it does not run", || hub.at("place/runs").exists());
    mac.leaves();
    lets_go_of_the_port(&hub);
    mac.joins(&hub);
    assert!(c.try_wait().unwrap().is_none(), "it ran no longer");
    std::fs::write(hub.at("place/go"), "").unwrap();
    assert_eq!(said(c), (Some(0), "done\n".into(), String::new()));
    assert_eq!(hub.starts(), 1);
}

#[test]
fn the_only_mac_is_removed_during_a_command_and_joins_again_before_its_end() {
    let _budget = Budget::take(8);
    let (hub, mac) = (Mac::new(), Mac::new());
    mac.joins(&hub);
    std::thread::sleep(Duration::from_millis(2500));
    let c = mac
        .command(&["say", &format!("{SLOW}; touch ended")])
        .spawn()
        .unwrap();
    hub.waits_for("it does not run", || hub.at("place/runs").exists());
    let name = hub.now()["link"]["macs"][0]["name"].take();
    hub.click(&format!("remove {}", name.as_str().unwrap()));
    let all = said(c);
    nobody_knows(&all);
    lets_go_of_the_port(&hub);
    mac.joins(&hub);
    assert!(!hub.at("place/ended").exists(), "it ran no longer");
    let look = || {
        let mut c = Command::new(mac.at("bin/millryte"));
        c.args(["call", &number_in(&all.2)])
            .env_clear()
            .env("HOME", mac.dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        said(c.spawn().unwrap())
    };
    std::fs::write(hub.at("place/go"), "").unwrap();
    hub.waits_for("it does not end", || hub.at("place/ended").exists());
    mac.waits_for("its outcome is not there", || {
        look() == (Some(0), "done\n".into(), String::new())
    });
    assert_eq!(hub.starts(), 1);
}

/// One that waits is ended with that. It would wait for hours.
#[test]
fn the_only_mac_leaves_while_a_command_waits_and_can_join_again() {
    let _budget = Budget::take(8);
    let (hub, mac) = (Mac::new(), Mac::new());
    mac.joins(&hub);
    std::thread::sleep(Duration::from_millis(2500));
    let c = mac
        .command(&["inbox", "--wait", "--timeout", &format!("x; {SLOW}")])
        .spawn()
        .unwrap();
    hub.waits_for("it does not run", || hub.at("place/runs").exists());
    mac.leaves();
    lets_go_of_the_port(&hub);
    mac.joins(&hub);
    let (code, out, err) = said(c);
    assert!(code != Some(0) && out.is_empty(), "{code:?} {out} {err}");
    assert!(!err.contains("Nothing was done"), "{err}");
    assert_eq!(hub.starts(), 1);
}

#[test]
fn an_agent_tool_asks_no_other_mac_what_became_of_it() {
    let _budget = Budget::take(12);
    for leaves in [true, false] {
        let (mut first, second, mac) = three();
        let before = second.numbers();
        std::fs::write(first.at("place/call"), format!("{SLOW} >&2; TEXT=done")).unwrap();
        std::fs::write(second.at("place/call"), "touch wrong; TEXT=wrong").unwrap();
        let mut c = mac.command(&["mcp"]).stdin(Stdio::piped()).spawn().unwrap();
        let mut to = c.stdin.take().unwrap();
        let mut from = BufReader::new(c.stdout.take().unwrap()).lines();
        let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "floor_say", "arguments": { "body": "x" } } });
        let since = Instant::now();
        writeln!(to, "{call}").unwrap();
        first.waits_for("it does not run", || first.at("place/runs").exists());
        joins_another(&mac, &mut first, &second, leaves);
        let said = from.next().unwrap().unwrap();
        std::fs::write(first.at("place/go"), "").unwrap();
        assert!(said.contains("may have been done"), "{said}");
        assert!(!said.contains("Nothing was done"), "{said}");
        assert_eq!(second.numbers(), before, "it has heard of the call");
        assert!(!second.at("place/wrong").exists());
        would_say_never(&mac, since);
        drop(to);
        assert!(c.wait().unwrap().success());
    }
}

/// It was made for the first one, with the words and the files that this one takes.
#[test]
fn a_call_that_is_tried_again_goes_to_no_other_mac() {
    let _budget = Budget::take(12);
    let (first, second, mac) = three();
    let before = second.numbers();
    // As while the app starts again.
    let (at, aside) = (mac.at(".millryte/calls.sock"), mac.at("calls.sock"));
    std::fs::rename(&at, &aside).unwrap();
    let mut c = mac.command(&["say", "touch wrong"]);
    c.env("LAUNCHER_PATIENCE_MS", "40000");
    let c = c.spawn().unwrap();
    // It has read which Mac it is for by then.
    std::thread::sleep(Duration::from_secs(1));
    mac.leaves();
    mac.joins(&second);
    std::fs::rename(&aside, &at).unwrap();
    let (code, _, err) = said(c);
    assert_eq!(code, Some(75), "{err}");
    let why = "broke before the call arrived. Nothing was done. You can run it again.";
    assert!(err.contains(why), "{err}");
    assert_eq!((first.starts(), second.starts()), (0, 1));
    assert_eq!(second.numbers(), before, "it has heard of the call");
    // A new one goes there.
    assert_eq!(mac.say("echo there").1, "there\n");
}

impl Mac {
    /// What the app has opened since the last look, once there is something, or nothing after `for_none`.
    fn opened(&self, for_none: Option<Duration>) -> Vec<String> {
        let file = self.at("links/opened");
        let there = || std::fs::read_to_string(&file).unwrap_or_default();
        match for_none {
            Some(long) => std::thread::sleep(long),
            None => self.waits_for("nothing is opened", || there().ends_with('\n')),
        }
        let all = there().lines().map(str::to_owned).collect();
        let _ = std::fs::remove_file(&file);
        all
    }

    fn opens(&self) -> String {
        self.click("open floor");
        let all = self.opened(None);
        assert_eq!(all.len(), 1, "{all:?}");
        all[0].clone()
    }

    fn page(&self) -> String {
        format!("http://floor.localhost:{}", self.tool)
    }

    /// The token of an address that this Mac opened.
    fn token(&self, opened: &str) -> String {
        let own = format!("{}/#sign-in=", self.page());
        opened.strip_prefix(&own).expect(opened).to_owned()
    }

    /// How its Floor answers the clicks from now on.
    fn links(&self, how: &str) {
        std::fs::write(self.at("links/how"), how).unwrap();
    }

    fn asked(&self) -> usize {
        let all = std::fs::read_to_string(self.at("links/asked"));
        all.unwrap_or_default().lines().count()
    }

    fn note(&self) -> Value {
        self.now()["tools"][0]["note"].clone()
    }

    fn is_elsewhere(&self) {
        self.until("not elsewhere", |s| s["tools"][0]["state"] == "elsewhere");
    }

    /// Everything that it has written, with these words in it. What a test itself notes is not looked at.
    fn files_with(&self, words: &[&str]) -> Vec<PathBuf> {
        let (mut left, mut found, mut seen) = (vec![self.dir.path().to_owned()], vec![], 0);
        while let Some(at) = left.pop() {
            let kind = std::fs::symlink_metadata(&at).unwrap().file_type();
            if kind.is_dir() {
                let all = std::fs::read_dir(&at).unwrap();
                left.extend(all.map(|e| e.unwrap().path()));
            } else if kind.is_file() {
                seen += 1;
                let has = std::fs::read(&at).unwrap();
                let any = |w: &&str| has.windows(w.len()).any(|p| p == w.as_bytes());
                if words.iter().any(any) {
                    found.push(at);
                }
            }
        }
        assert!(seen > 5, "it looked at nothing");
        found
    }
}

const UNSIGNED: &str = "Opened without signing in. Click again to retry";

/// Trades the token of an address for a cookie, and makes a change with it.
fn signs_in(mac: &Mac, opened: &str) {
    let token = json!({ "token": mac.token(opened) }).to_string();
    let (status, head, _) = browser_with(mac, "POST", "/sign-in", "", &token);
    assert_eq!(status, 200, "{head}");
    let given = |l: &str| {
        let (name, value) = l.split_once(": ")?;
        name.eq_ignore_ascii_case("set-cookie")
            .then(|| value.to_owned())
    };
    let cookie = head.lines().find_map(given).expect("no cookie");
    let cookie = cookie.split(';').next().unwrap();
    let close = |more: &str| browser_with(mac, "POST", "/close", more, "{}").0;
    assert_eq!(close(""), 401);
    assert_eq!(close(&format!("Cookie: {cookie}\r\n")), 204);
    let (status, _) = browser(mac, "POST", "/sign-in", &token);
    assert_eq!(status, 403, "it works once");
}

#[test]
fn a_click_on_a_joined_mac_opens_the_page_signed_in_and_nothing_is_written_down() {
    let _budget = Budget::take(8);
    let (hub, mut mac) = (Mac::new(), Mac::new());
    // Each is a Mac alone at first, and a click there is as ever.
    let own = mac.opens();
    signs_in(&mac, &own);
    assert_eq!((hub.asked(), mac.asked()), (0, 1));
    mac.joins(&hub);
    mac.is_elsewhere();

    let opened = mac.opens();
    assert_eq!((hub.asked(), mac.asked()), (1, 1));
    signs_in(&mac, &opened);
    assert_eq!(mac.note(), Value::Null);
    assert_eq!(hub.opened(Some(Duration::ZERO)), [""; 0]);

    // Two quick clicks are one question and open one page. One on the other Mac, which waits already, still gets its own.
    hub.links("late=1500");
    hub.click("open floor");
    hub.waits_for("its tool is not asked", || hub.asked() == 2);
    mac.click("open floor\nopen floor");
    let all = mac.opened(Some(Duration::from_secs(6)));
    assert_eq!(all.len(), 1, "{all:?}");
    signs_in(&mac, &all[0]);
    let theirs = hub.opened(None);
    assert_eq!(theirs.len(), 1);
    signs_in(&hub, &theirs[0]);
    assert_eq!((mac.note(), hub.note()), (Value::Null, Value::Null));

    // It is no file of the app, and no agent gets one.
    let words = ["SECRET-WORD", "COOKIE-WORD"];
    for m in [&hub, &mac] {
        let mut s = UnixStream::connect(m.at(".millryte/app.sock")).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let _ = s.write_all(b"{\"sign_in\":{\"tool\":\"floor\"}}\n");
        let mut said = String::new();
        let _ = BufReader::new(s).read_line(&mut said);
        assert!(!said.contains("SECRET-WORD"), "{said}");
        assert_eq!(m.files_with(&words), Vec::<PathBuf>::new());
        assert!(!m.now().to_string().contains("-WORD"));
    }
    let between = between(&mac);
    let no = hears(&mac, &between, &json!({ "sign_in": { "tool": "floor" } }));
    assert_eq!(no["refused"]["code"], "not_allowed", "{no}");
    // Once for each page.
    assert_eq!(hub.asked(), 3);

    // The app breaks with one in its hands, and says so in its log.
    hub.links("");
    std::fs::write(mac.at("links/panics"), "").unwrap();
    mac.click("open floor");
    let mut app = mac.app.take().unwrap();
    let end = Instant::now() + LONG;
    while app.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "it goes on");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(hub.asked(), 4);
    let log = std::fs::read_to_string(mac.at("app.log")).unwrap();
    assert!(log.contains("told to panic"), "{log}");
    assert_eq!(mac.files_with(&words), Vec::<PathBuf>::new());
    assert_eq!(hub.files_with(&words), Vec::<PathBuf>::new());
}

#[test]
fn a_click_without_a_sign_in_opens_the_page_and_says_so_until_this_mac_leaves() {
    let _budget = Budget::take(12);
    let (mut hub, new, mac) = (Mac::new(), Mac::new(), Mac::new());
    // The one that it joins later is no new one: it has served its own user.
    signs_in(&new, &new.opens());
    mac.joins(&hub);
    mac.is_elsewhere();
    for how in ["none", "wrong"] {
        hub.links(how);
        let start = Instant::now();
        assert_eq!(mac.opens(), mac.page(), "{how}");
        assert!(start.elapsed() < Duration::from_secs(10), "{how}");
        assert_eq!(mac.note(), UNSIGNED, "{how}");
        // What helps against it.
        hub.links("");
        signs_in(&mac, &mac.opens());
        assert_eq!(mac.note(), Value::Null, "{how}");
    }
    // There is nothing to sign in with, and nothing is wrong.
    hub.links("plain");
    assert_eq!(mac.opens(), mac.page());
    assert_eq!(mac.note(), Value::Null);

    // It leaves while it waits. The page is its own again by then.
    hub.links("late=4000");
    mac.click("open floor");
    hub.waits_for("the tool is not asked", || hub.asked() == 6);
    mac.leaves();
    assert_eq!(mac.opened(None), [mac.page()]);
    assert_eq!(mac.note(), Value::Null);
    mac.until("its own tool does not run", |s| {
        s["tools"][0]["state"] == "running"
    });
    signs_in(&mac, &mac.opens());

    // Without the other Mac it says so at once, and joining another one ends that.
    mac.joins(&hub);
    mac.is_elsewhere();
    hub.kills_its_app();
    mac.until("the link still seems to be there", |s| {
        s["link"]["joined"]["state"] != "connected"
    });
    let start = Instant::now();
    assert_eq!(mac.opens(), mac.page());
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(mac.note(), UNSIGNED);
    mac.asks_to_join(&new);
    mac.until("the note stays", |s| s["tools"][0]["note"].is_null());
    mac.is_connected();
    let before = new.asked();
    signs_in(&mac, &mac.opens());
    assert_eq!(new.asked(), before + 1);
}

/// In the place of the Allele of a Mac, where a test copy asks. It has one session, `s1`.
struct Allele {
    at: PathBuf,
    i: Arc<(Mutex<Heard>, Condvar)>,
}

#[derive(Default)]
struct Heard {
    all: Vec<Value>,
    /// It does not answer this request until it may go on.
    stops_at: &'static str,
    stands: bool,
    /// It ends instead of the answer that it is waited for.
    ends: bool,
    /// No workspace is open: it knows no session, and says `internal` to every notice.
    closed: bool,
}

impl Allele {
    fn of(m: &Mac) -> Allele {
        let a = Allele {
            at: m.at(".millryte/test-allele.sock"),
            i: Arc::default(),
        };
        a.starts();
        a
    }
    fn starts(&self) {
        let l = UnixListener::bind(&self.at).unwrap();
        let mine = self.i.clone();
        // Until the test program ends.
        std::thread::spawn(move || {
            for c in l.incoming() {
                let (c, i) = (c.unwrap(), mine.clone());
                std::thread::spawn(move || answers(&c, &i));
            }
        });
    }
    /// Nobody can connect any more. Allele leaves its socket behind only if it is killed, and then nobody answers there either.
    fn quits(&self) {
        std::fs::remove_file(&self.at).unwrap();
    }
    fn is_closed(&self, closed: bool) {
        self.i.0.lock().unwrap().closed = closed;
    }
    fn stops_at(&self, op: &'static str) {
        self.i.0.lock().unwrap().stops_at = op;
    }
    #[track_caller]
    fn stands(&self) {
        let s = self.i.0.lock().unwrap();
        let (s, _) = self.i.1.wait_timeout_while(s, LONG, |s| !s.stands).unwrap();
        assert!(s.stands, "it was not asked");
    }
    fn goes_on(&self) {
        let mut s = self.i.0.lock().unwrap();
        (s.stops_at, s.stands) = ("", false);
        self.i.1.notify_all();
    }
    /// How often it has typed this.
    fn typed(&self, text: &str) -> usize {
        let s = self.i.0.lock().unwrap();
        s.all.iter().filter(|v| v["prompt"] == text).count()
    }
}

fn answers(mut c: &UnixStream, i: &(Mutex<Heard>, Condvar)) -> Option<()> {
    for line in BufReader::new(c).lines() {
        let v: Value = serde_json::from_str(&line.ok()?).ok()?;
        let op = v["op"].as_str()?.to_owned();
        let mut s = i.0.lock().unwrap();
        s.all.push(v);
        if s.stops_at == op {
            s.stands = true;
            i.1.notify_all();
            s = i.1.wait_timeout_while(s, LONG, |s| s.stands).unwrap().0;
            if s.ends {
                return None;
            }
        }
        let closed = s.closed;
        drop(s);
        let one = json!({ "session_id": "s1", "name": "One", "project": "bakery", "state": "idle",
            "input": "deliverable_now", "turn": 1, "state_age_secs": 5, "reply_to": null });
        let says = match &*op {
            "hello" => {
                json!({ "result": "hello", "granted": ["observe", "prompt"], "prompt_guards": ["unsent_text"] })
            }
            "sessions_list" if closed => json!({ "result": "sessions", "sessions": [] }),
            "sessions_status" if closed => {
                json!({ "result": "error", "code": "session_not_found", "message": "none" })
            }
            _ if closed => json!({ "result": "error", "code": "internal", "message": "none" }),
            "sessions_list" => json!({ "result": "sessions", "sessions": [one] }),
            "sessions_status" => json!({ "result": "status", "session": one }),
            _ => json!({ "result": "prompted", "session": { "session_id": "s1" } }),
        };
        c.write_all(format!("{says}\n").as_bytes()).ok()?;
    }
    None
}

/// As a tool asks. `None`: the app ended before it answered.
fn asks_all(sock: &Path, ask: &Value) -> Option<Value> {
    let mut c = UnixStream::connect(sock).ok()?;
    c.set_read_timeout(Some(Duration::from_secs(75))).unwrap();
    c.write_all(format!("{ask}\n").as_bytes()).ok()?;
    let mut said = String::new();
    BufReader::new(c).read_line(&mut said).ok()?;
    serde_json::from_str(&said).ok()
}

impl Mac {
    fn sessions(&self) -> PathBuf {
        self.at(".millryte/sessions.sock")
    }
    /// The Macs in the list of this one, and whether each was reached.
    fn reaches(&self) -> Vec<bool> {
        let list = asks_all(&self.sessions(), &json!({ "op": "sessions_list" }));
        let macs = list.map(|mut l| l["macs"].take()).unwrap_or_default();
        let macs = macs.as_array().cloned().unwrap_or_default();
        macs.iter().map(|m| m["reached"] == true).collect()
    }
}

#[test]
fn the_sessions_of_both_macs_are_at_one_socket_for_as_long_as_there_are_records() {
    let _budget = Budget::take(8);
    let (mut hub, mac) = (Mac::new(), Mac::new());
    let (_here, _there) = (Allele::of(&hub), Allele::of(&mac));
    mac.joins(&hub);
    hub.waits_for("not both", || hub.reaches() == [true, true]);
    let list = asks_all(&hub.sessions(), &json!({ "op": "sessions_list" })).unwrap();
    let of = |i: usize| (&list["sessions"][i]["mac"], &list["macs"][i]["id"]);
    assert_eq!(list["sessions"].as_array().unwrap().len(), 2);
    assert!(of(0).0 == of(0).1 && of(1).0 == of(1).1 && of(0).0 != of(1).0);
    assert!(!mac.sessions().exists(), "a joined Mac has no such socket");
    mac.leaves();
    hub.until("it is still on the list", |s| {
        s["link"]["macs"].as_array().is_none_or(Vec::is_empty)
    });
    // Also with no other Mac any more, and after a new start.
    assert_eq!(hub.reaches(), [true]);
    hub.kills_its_app();
    hub.starts_its_app(None);
    hub.waits_for("the socket is not there again", || hub.reaches() == [true]);
}

/// Either app is killed before the notice is typed, while it is, and after it. The tool asks again with the same id.
#[test]
fn a_notice_is_typed_once_wherever_an_app_is_killed() {
    let _budget = Budget::take(8);
    let (mut hub, mut mac) = (Mac::new(), Mac::new());
    let allele = Allele::of(&mac);
    mac.joins(&hub);
    let id = asks_all(&hub.sessions(), &json!({ "op": "sessions_list" })).unwrap()["macs"][1]["id"]
        .take();
    for there in [true, false] {
        for at in ["sessions_status", "sessions_prompt", ""] {
            let what = format!("floor:{there}:{at}");
            hub.waits_for("the other Mac is not reached", || {
                hub.reaches().get(1) == Some(&true)
            });
            let ask = json!({ "op": "sessions_prompt", "mac": id, "session_id": "s1", "notice": what, "prompt": what });
            allele.stops_at(at);
            let (sock, first) = (hub.sessions(), ask.clone());
            let first = std::thread::spawn(move || asks_all(&sock, &first));
            let first = match at {
                "" => {
                    let said = first.join().unwrap().unwrap();
                    assert_eq!(said["result"], "prompted", "{what}: {said}");
                    None
                }
                _ => {
                    allele.stands();
                    Some(first)
                }
            };
            let killed = if there { &mut mac } else { &mut hub };
            killed.kills_its_app();
            allele.goes_on();
            killed.starts_its_app(None);
            // The tool's first question has no answer from Allele. What the link says to it is that nobody knows.
            if let Some(said) = first.and_then(|f| f.join().unwrap()) {
                assert_eq!(said["code"], "not_known", "{what}: {said}");
            }
            hub.waits_for("the other Mac does not come back", || {
                hub.reaches().get(1) == Some(&true)
            });
            let said = asks_all(&hub.sessions(), &ask).unwrap();
            // Killed while Allele typed it: nobody can know, so it is not typed again.
            match there && at == "sessions_prompt" {
                true => assert_eq!(
                    said["code"], "prompt_delivery_unconfirmed",
                    "{what}: {said}"
                ),
                false => assert_eq!(said["result"], "prompted", "{what}: {said}"),
            }
            assert_eq!(allele.typed(&what), 1, "{what}");
        }
    }
}

/// A tool keeps its notice and asks again with the same id, whatever is not there at the moment.
#[test]
fn a_notice_waits_for_allele_for_its_workspace_and_for_the_other_mac() {
    let _budget = Budget::take(8);
    let (hub, mut mac) = (Mac::new(), Mac::new());
    let allele = Allele::of(&mac);
    mac.joins(&hub);
    let far = |hub: &Mac| hub.reaches().get(1).copied();
    hub.waits_for("the other Mac is not reached", || far(&hub) == Some(true));
    let list = || asks_all(&hub.sessions(), &json!({ "op": "sessions_list" })).unwrap();
    let id = list()["macs"][1]["id"].take();
    let gives = |what: &str| {
        let ask = json!({ "op": "sessions_prompt", "mac": id, "session_id": "s1", "notice": what, "prompt": what });
        asks_all(&hub.sessions(), &ask).unwrap()
    };

    // Allele restarts: first it is not there, and then it has no workspace open yet.
    allele.quits();
    let said = gives("restart");
    assert_eq!(said["code"], "cannot_reach", "{said}");
    assert_eq!(
        far(&hub),
        Some(false),
        "without a list no session has ended"
    );
    allele.is_closed(true);
    allele.starts();
    let said = gives("restart");
    assert_eq!(said["code"], "session_not_live", "{said}");
    let now = list();
    assert_eq!(now["macs"][1]["reached"], true, "{now}");
    let one = &now["sessions"][0];
    let is = (&one["session_id"], &one["state"]);
    assert_eq!(is, (&json!("s1"), &json!("suspended")), "{now}");
    assert_eq!(allele.typed("restart"), 0);
    allele.is_closed(false);
    for _ in 0..2 {
        let said = gives("restart");
        assert_eq!(said["result"], "prompted", "{said}");
    }
    assert_eq!(allele.typed("restart"), 1);

    // It ends while it types.
    allele.stops_at("sessions_prompt");
    std::thread::scope(|s| {
        let first = s.spawn(|| gives("typing"));
        allele.stands();
        allele.i.0.lock().unwrap().ends = true;
        allele.goes_on();
        let said = first.join().unwrap();
        assert_eq!(said["code"], "prompt_delivery_unconfirmed", "{said}");
    });
    allele.i.0.lock().unwrap().ends = false;
    let said = gives("typing");
    assert_eq!(said["code"], "prompt_delivery_unconfirmed", "{said}");
    assert_eq!(allele.typed("typing"), 1);

    mac.kills_its_app();
    hub.until("it still counts as connected", |s| {
        s["link"]["macs"][0]["connected"] == false
    });
    let said = gives("away");
    assert_eq!(said["code"], "cannot_reach", "{said}");
    assert_eq!(far(&hub), Some(false));
    mac.starts_its_app(None);
    hub.waits_for("the other Mac does not come back", || {
        far(&hub) == Some(true)
    });
    let said = gives("away");
    assert_eq!(said["result"], "prompted", "{said}");
    assert_eq!(allele.typed("away"), 1);
}
