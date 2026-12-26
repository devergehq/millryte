//! The custom host names, with stand-ins for the tools. Nothing here looks at the network, and neither does the app.

mod budget;

use budget::Budget;
use millryte::config::{Config, Timing, ToolConfig};
use millryte::hosts::{self, Hosts};
use millryte::http;
use millryte::status::{Notice, State, ToolStatus};
use millryte::supervisor::{Act, Supervisor};
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::time::{Duration, Instant};

const MS: fn(u64) -> Duration = Duration::from_millis;
const NAME: &str = "floor.example.test";

struct Run {
    tools: Supervisor,
    config: Config,
    _dir: tempfile::TempDir,
    _budget: Budget,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.tools.quit();
    }
}

fn free(not: u16) -> u16 {
    loop {
        let a = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = a.local_addr().unwrap().port();
        if port != not && TcpListener::bind((Ipv6Addr::LOCALHOST, port)).is_ok() {
            return port;
        }
    }
}

fn timing() -> Timing {
    Timing {
        health_every: MS(100),
        health_wait: MS(10_000),
        ..Timing::default()
    }
}

fn typed(all: &[(&str, &str)]) -> Hosts {
    let own = |(t, n): &(&str, &str)| (t.to_string(), n.to_string());
    all.iter().map(own).collect()
}

impl Run {
    /// `real`: takes the names that the user's own app takes. The folder, the ports and the tools are the test's in any case.
    fn new(real: bool, saved: Option<&str>) -> Run {
        let budget = Budget::take(2);
        let dir = tempfile::tempdir_in(budget::short()).unwrap();
        let tool = |name: &str, title: &str, port| ToolConfig {
            name: name.into(),
            title: title.into(),
            port,
            program: env!("CARGO_BIN_EXE_stand-in").into(),
            version: None,
            store: None,
            env: BTreeMap::new(),
        };
        let port = free(0);
        let config = Config {
            identifier: "test".into(),
            home: dir.path().into(),
            tools: vec![
                tool("floor", "Floor", port),
                tool("rulebook", "Rulebook", free(port)),
            ],
            real,
            helper: env!("CARGO_BIN_EXE_millryte").into(),
        };
        if let Some(text) = saved {
            std::fs::write(hosts::file(dir.path()), text).unwrap();
        }
        let tools = Supervisor::start(&config, timing()).unwrap();
        Run {
            tools,
            config,
            _dir: dir,
            _budget: budget,
        }
    }

    fn now(&self, tool: &str) -> ToolStatus {
        let all = self.tools.status().tools;
        all.into_iter().find(|t| t.name == tool).unwrap()
    }

    /// Runs with this name, or without one. Gives its process.
    #[track_caller]
    fn runs(&self, tool: &str, name: Option<&str>) -> i32 {
        let end = Instant::now() + Duration::from_secs(40);
        loop {
            let t = self.now(tool);
            if t.state == State::Running && t.hostname.as_deref() == name {
                return t.pid.unwrap();
            }
            assert!(Instant::now() < end, "{t:?}");
            std::thread::sleep(MS(5));
        }
    }

    fn code(&self, tool: usize, host: &str, method: &str, origin: Option<&str>) -> u16 {
        let origin = origin.map_or(String::new(), |o| format!("Origin: {o}\r\n"));
        let path = if method == "GET" {
            "/health"
        } else {
            "/change"
        };
        let at = SocketAddr::from((Ipv4Addr::LOCALHOST, self.config.tools[tool].port));
        let ask = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\n{origin}\r\n");
        let m = http::ask(at, &ask, Duration::from_secs(5)).unwrap();
        m.code().unwrap()
    }

    fn starts(&self, tool: &str) -> i32 {
        self.now(tool).pid.unwrap()
    }

    fn file(&self) -> String {
        std::fs::read_to_string(hosts::file(&self.config.home)).unwrap()
    }
}

#[test]
fn both_addresses_work_and_no_other_and_changes_need_the_sign_in_there_too() {
    let r = Run::new(true, None);
    r.runs("floor", None);
    let own = r.config.tools[0].host();
    assert_eq!(r.code(0, NAME, "GET", None), 403, "nobody set it yet");

    r.tools.set_hosts(&typed(&[("floor", NAME)])).unwrap();
    r.runs("floor", Some(NAME));
    assert_eq!(r.now("floor").page(), format!("https://{NAME}"));
    assert_eq!(r.now("floor").address, format!("http://{own}"));
    for host in [NAME, &own] {
        assert_eq!(r.code(0, host, "GET", None), 200, "{host}");
    }
    for host in [
        "other.example.test",
        "rulebook.example.test",
        "a.floor.example.test",
    ] {
        assert_eq!(r.code(0, host, "GET", None), 403, "{host}");
    }
    let (at_name, at_own) = (format!("https://{NAME}"), format!("http://{own}"));
    assert_eq!(r.code(0, NAME, "POST", Some(&at_name)), 401, "no sign-in");
    assert_eq!(r.code(0, NAME, "POST", Some(&at_own)), 403, "another page");
    assert_eq!(
        r.code(0, NAME, "POST", Some(&format!("http://{NAME}"))),
        403
    );
    assert_eq!(r.code(0, NAME, "POST", None), 403);

    r.tools.set_hosts(&typed(&[("floor", "")])).unwrap();
    r.runs("floor", None);
    assert_eq!(r.now("floor").page(), at_own);
    assert_eq!(r.code(0, NAME, "GET", None), 403);
    assert_eq!(r.code(0, &own, "GET", None), 200);
}

#[test]
fn only_the_tool_whose_name_is_another_one_starts_again() {
    let r = Run::new(true, None);
    let (floor, rulebook) = (r.runs("floor", None), r.runs("rulebook", None));
    r.tools.set_hosts(&typed(&[("floor", NAME)])).unwrap();
    let floor_2 = r.runs("floor", Some(NAME));
    assert_ne!(floor, floor_2);
    let both = typed(&[("floor", NAME), ("rulebook", "rules.example.test")]);
    r.tools.set_hosts(&both).unwrap();
    assert_ne!(r.runs("rulebook", Some("rules.example.test")), rulebook);
    // The same again, written in another way.
    r.tools
        .set_hosts(&typed(&[
            ("floor", "https://Floor.example.test/"),
            ("rulebook", "rules.example.test"),
        ]))
        .unwrap();
    std::thread::sleep(MS(500));
    assert_eq!(r.starts("floor"), floor_2);
}

#[test]
fn a_saved_name_is_there_from_the_first_start_on() {
    let mut r = Run::new(true, None);
    r.runs("floor", None);
    r.tools.set_hosts(&typed(&[("floor", NAME)])).unwrap();
    r.runs("floor", Some(NAME));
    r.tools.quit();

    r.tools = Supervisor::start(&r.config, timing()).unwrap();
    // Seen from the start: it never runs without the name, and it starts once.
    let end = Instant::now() + Duration::from_secs(40);
    let first = loop {
        if let Some(pid) = r.now("floor").pid {
            break pid;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(MS(1));
    };
    assert_eq!(r.runs("floor", Some(NAME)), first);
    assert_eq!(r.tools.hosts().hosts, typed(&[("floor", NAME)]));

    // Set while the tool is stopped: it is not started for that, and has the name when it starts.
    r.tools.act("floor", Act::Stop);
    while r.now("floor").state != State::Stopped {
        assert!(Instant::now() < end);
        std::thread::sleep(MS(5));
    }
    r.tools
        .set_hosts(&typed(&[("floor", "b.example.test")]))
        .unwrap();
    std::thread::sleep(MS(300));
    assert_eq!(r.now("floor").state, State::Stopped);
    r.tools.act("floor", Act::Start);
    r.runs("floor", Some("b.example.test"));
}

#[test]
fn with_a_file_that_cannot_be_used_the_tools_run_at_localhost_and_it_is_kept() {
    for (text, why) in [
        ("what", "expected value"),
        ("[]", "not as Millryte writes it"),
        (r#"{"hosts":[]}"#, "not as Millryte writes it"),
    ] {
        let r = Run::new(true, Some(text));
        r.runs("floor", None);
        r.runs("rulebook", None);
        let saved = r.tools.hosts();
        assert!(saved.hosts.is_empty());
        let said = saved.unreadable;
        assert!(said.as_ref().unwrap().contains(why), "{text}: {said:?}");
        assert_eq!(r.file(), text, "nobody has saved");
        r.tools.set_hosts(&typed(&[("floor", NAME)])).unwrap();
        r.runs("floor", Some(NAME));
        assert_eq!(r.tools.hosts().unreadable, None);
    }
}

#[test]
fn a_wrong_name_in_the_file_turns_off_only_itself() {
    for wrong in [r#""a_b""#, "5", r#""1.2.3.4""#, r#""rules.example.test""#] {
        let text = format!(r#"{{"hosts":{{"floor":"rules.example.test","rulebook":{wrong}}}}}"#);
        let r = Run::new(true, Some(&text));
        r.runs("floor", Some("rules.example.test"));
        r.runs("rulebook", None);
        let saved = r.tools.hosts();
        assert_eq!(saved.unreadable, None);
        assert_eq!(saved.typed["rulebook"], wrong.trim_matches('"'));
        assert_eq!(r.file(), text, "nobody has saved");
    }
}

#[test]
fn what_is_refused_changes_nothing() {
    let r = Run::new(true, None);
    let pid = r.runs("floor", None);
    let same = typed(&[("floor", NAME), ("rulebook", NAME)]);
    assert_eq!(
        r.tools.set_hosts(&same).unwrap_err(),
        "Floor already has this name"
    );
    // While an update is being checked, a tool that starts again would count against the new version.
    r.tools.say(Some(Notice {
        busy: true,
        ..Notice::default()
    }));
    let why = r.tools.set_hosts(&typed(&[("floor", NAME)])).unwrap_err();
    assert!(why.contains("an update is not finished"), "{why}");
    r.tools.say(None);
    // Its folder cannot be written.
    std::fs::create_dir(r.config.home.join("settings.json.new")).unwrap();
    let why = r.tools.set_hosts(&typed(&[("floor", NAME)])).unwrap_err();
    assert!(why.starts_with("Not saved: "), "{why}");
    std::thread::sleep(MS(300));
    assert_eq!(
        (r.starts("floor"), r.tools.hosts().hosts),
        (pid, Hosts::new())
    );
    assert!(!hosts::file(&r.config.home).exists());
}

impl Run {
    /// Somebody types into the page right now, and has not sent it.
    fn types(&self, tool: usize) {
        let own = self.config.tools[tool].host();
        let body = r#"{"unsent":true}"#;
        let ask = format!(
            "POST /use HTTP/1.1\r\nHost: {own}\r\nOrigin: http://{own}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let at = SocketAddr::from((Ipv4Addr::LOCALHOST, self.config.tools[tool].port));
        let m = http::ask(at, &ask, Duration::from_secs(5)).unwrap();
        assert_eq!(m.code(), Some(204));
        let name = &self.config.tools[tool].name;
        let end = Instant::now() + Duration::from_secs(40);
        while !(self.now(name).unsent && self.now(name).last_use.is_some()) {
            assert!(Instant::now() < end);
            std::thread::sleep(MS(5));
        }
    }

    /// It is told to end at once. How long it takes for that is its own business.
    #[track_caller]
    fn stops_at_once(&self, tool: &str, pid: i32, asked: Instant) {
        while self.now(tool).pid == Some(pid) && self.now(tool).state == State::Running {
            assert!(asked.elapsed() < Duration::from_secs(2), "it waits");
            std::thread::sleep(MS(1));
        }
    }
}

#[test]
fn a_saved_name_waits_for_no_page_in_use_and_no_unsent_text() {
    let r = Run::new(true, None);
    let pid = r.runs("floor", None);
    r.types(0);
    let asked = Instant::now();
    r.tools.set_hosts(&typed(&[("floor", NAME)])).unwrap();
    r.stops_at_once("floor", pid, asked);
    r.runs("floor", Some(NAME));
}

#[test]
fn restarting_all_waits_for_nobody_and_reads_the_file_again() {
    let r = Run::new(true, None);
    let (floor, rulebook) = (r.runs("floor", None), r.runs("rulebook", None));
    r.types(0);
    r.types(1);
    // By hand, while the app runs. It has not looked yet.
    let text = format!(r#"{{"hosts":{{"floor":"{NAME}"}}}}"#);
    std::fs::write(hosts::file(&r.config.home), text).unwrap();
    assert_eq!(r.tools.hosts().hosts, Hosts::new());
    let asked = Instant::now();
    r.tools.restart_all();
    r.stops_at_once("floor", floor, asked);
    r.stops_at_once("rulebook", rulebook, asked);
    let floor = r.runs("floor", Some(NAME));
    assert_ne!(r.runs("rulebook", None), rulebook, "all of them");
    assert_eq!(r.tools.hosts().hosts, typed(&[("floor", NAME)]));
    std::thread::sleep(MS(500));
    assert_eq!(r.starts("floor"), floor, "once");

    // A tool that the user has stopped stays so, and has the name when it starts.
    r.tools.act("rulebook", Act::Stop);
    let end = Instant::now() + Duration::from_secs(40);
    while r.now("rulebook").state != State::Stopped {
        assert!(Instant::now() < end);
        std::thread::sleep(MS(5));
    }
    let text = r#"{"hosts":{"rulebook":"rules.example.test"}}"#;
    std::fs::write(hosts::file(&r.config.home), text).unwrap();
    r.tools.restart_all();
    r.runs("floor", None);
    assert_eq!(r.now("rulebook").state, State::Stopped);
    r.tools.act("rulebook", Act::Start);
    r.runs("rulebook", Some("rules.example.test"));

    // As at a start of the app.
    std::fs::write(hosts::file(&r.config.home), "what").unwrap();
    r.tools.restart_all();
    r.runs("rulebook", None);
    assert!(r.tools.hosts().unreadable.is_some());
}

#[test]
fn a_test_copy_never_gets_a_name_that_a_real_tool_can_have() {
    // Also if somebody writes it into the file.
    let r = Run::new(false, Some(r#"{"hosts":{"floor":"floor.example.test"}}"#));
    r.runs("floor", None);
    assert_eq!(r.tools.hosts().hosts, Hosts::new());
    for name in [
        NAME,
        "floor.localhost",
        "review-desk.localhost",
        "my.localhost",
    ] {
        assert!(
            r.tools.set_hosts(&typed(&[("floor", name)])).is_err(),
            "{name}"
        );
    }
    r.tools
        .set_hosts(&typed(&[("floor", "my.test-copy.localhost")]))
        .unwrap();
    r.runs("floor", Some("my.test-copy.localhost"));
    assert_eq!(r.code(0, "my.test-copy.localhost", "GET", None), 200);
}

/// Each of the four, in the version of the release: both addresses, no other, and only over https. `MILLRYTE_TEST_REAL` is the folder
/// that `scripts/real-tools.sh` makes. They get a home and stores of their own.
#[test]
#[ignore = "needs the four real tools: see docs/app.md"]
fn real_tools_answer_at_both_addresses_and_at_no_other() {
    let from = std::env::var("MILLRYTE_TEST_REAL").expect("MILLRYTE_TEST_REAL");
    let _budget = Budget::take(4);
    let dir = tempfile::tempdir_in(budget::short()).unwrap();
    let text = include_str!("../resources/millryte.json");
    let mut config: Config = serde_json::from_str(text).unwrap();
    config.home = dir.path().join("h");
    std::fs::create_dir(&config.home).unwrap();
    config.helper = env!("CARGO_BIN_EXE_millryte").into();
    // For the names only. The folder, the ports and the stores are the test's.
    config.real = true;
    let mut last = 0;
    for t in &mut config.tools {
        last = free(last);
        t.port = last;
        t.program = format!("{from}/old/{}", t.name).into();
        let store = dir.path().join(format!("{}.db", t.name));
        let variable = t.store.take().unwrap().variable;
        t.env.insert(variable, store.display().to_string());
        t.env
            .insert("HOME".into(), dir.path().display().to_string());
    }
    let r = Run {
        tools: Supervisor::start(&config, timing()).unwrap(),
        config,
        _dir: dir,
        _budget,
    };
    let name = |tool: &str| format!("{tool}.example.test");
    let all = r
        .config
        .tools
        .iter()
        .map(|t| (t.name.clone(), name(&t.name)));
    for t in &r.config.tools {
        r.runs(&t.name, None);
    }
    r.tools.set_hosts(&all.collect()).unwrap();
    for (i, t) in r.config.tools.iter().enumerate() {
        let (own, name) = (t.host(), name(&t.name));
        r.runs(&t.name, Some(&name));
        // What every page sends while it is used, without a sign-in.
        let used = |host: &str, origin: &str| {
            let body = r#"{"unsent":false}"#;
            let ask = format!(
                "POST /use HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let at = SocketAddr::from((Ipv4Addr::LOCALHOST, t.port));
            http::ask(at, &ask, Duration::from_secs(5))
                .unwrap()
                .code()
                .unwrap()
        };
        let good = 200..300;
        for (host, origin) in [(&own, t.address()), (&name, format!("https://{name}"))] {
            assert_eq!(r.code(i, host, "GET", None), 200, "{host}");
            assert!(good.contains(&used(host, &origin)), "{host} from {origin}");
        }
        for host in ["other.example.test", "example.test", &format!("a.{name}")] {
            assert!((400..500).contains(&r.code(i, host, "GET", None)), "{host}");
        }
        for origin in [
            format!("http://{name}"),
            t.address(),
            "https://other.test".into(),
        ] {
            assert!(
                (400..500).contains(&used(&name, &origin)),
                "{name} from {origin}"
            );
        }
    }
    // What the rules allow and could be strange to a tool, which then would not start.
    for ending in ["mine.localhost", "a-1.2b", "x.floor.localhost"] {
        let name = |tool: &str| format!("my-{tool}.{ending}");
        let all = r.config.tools.iter();
        let all = all.map(|t| (t.name.clone(), name(&t.name))).collect();
        r.tools.set_hosts(&all).unwrap();
        for (i, t) in r.config.tools.iter().enumerate() {
            r.runs(&t.name, Some(&name(&t.name)));
            assert_eq!(r.code(i, &name(&t.name), "GET", None), 200);
        }
    }
    r.tools.set_hosts(&Hosts::new()).unwrap();
    for (i, t) in r.config.tools.iter().enumerate() {
        r.runs(&t.name, None);
        assert_eq!(r.code(i, &t.host(), "GET", None), 200);
        let refused = r.code(i, &name(&t.name), "GET", None);
        assert!((400..500).contains(&refused), "{}: {refused}", t.name);
    }
}
