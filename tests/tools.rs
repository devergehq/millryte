//! The supervisor against the stand-in tool, on free ports and in throwaway folders.

mod budget;

use budget::Budget;
use millryte::config::{Config, Timing, ToolConfig};
use millryte::http;
use millryte::status::{State, ToolStatus};
use millryte::supervisor::{Act, Supervisor};
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::time::{Duration, Instant};

const MS: fn(u64) -> Duration = Duration::from_millis;

/// Everything about twenty times faster than the agreement, in the same order.
fn quick() -> Timing {
    Timing {
        port_patience: MS(700),
        port_try: MS(20),
        port_retry: MS(200),
        holder_wait: MS(20_000),
        stop_term: MS(500),
        stop_kill: MS(300),
        health_every: MS(250),
        // A tool that is well answers in a millisecond, but a busy Mac can stand still for seconds.
        health_wait: MS(10_000),
        health_misses: 3,
        failures: 5,
        failure_window: Duration::from_secs(60),
        restart_after: MS(20),
    }
}

/// With time to see that a tool crashed before it is started again.
fn seen() -> Timing {
    Timing {
        restart_after: MS(1500),
        ..quick()
    }
}

/// For a tool that does not answer, which has to be waited for.
fn silent() -> Timing {
    Timing {
        health_wait: MS(1000),
        ..seen()
    }
}

/// A port that is free on both addresses now.
fn free() -> u16 {
    loop {
        let a = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = a.local_addr().unwrap().port();
        if TcpListener::bind((Ipv6Addr::LOCALHOST, port)).is_ok() {
            return port;
        }
    }
}

struct Run {
    s: Supervisor,
    port: u16,
    dir: tempfile::TempDir,
    _budget: Budget,
}

impl Run {
    fn new(words: &str, timing: Timing, change: impl FnOnce(&mut ToolConfig)) -> Run {
        Run::with(false, words, timing, change)
    }

    fn with(real: bool, words: &str, timing: Timing, change: impl FnOnce(&mut ToolConfig)) -> Run {
        let helper = env!("CARGO_BIN_EXE_millryte").into();
        Run::helped(helper, real, words, timing, change)
    }

    fn helped(
        helper: std::path::PathBuf,
        real: bool,
        words: &str,
        timing: Timing,
        change: impl FnOnce(&mut ToolConfig),
    ) -> Run {
        let budget = Budget::take(1);
        let dir = tempfile::tempdir().unwrap();
        let port = free();
        let mut t = ToolConfig {
            name: "floor".into(),
            title: "Floor".into(),
            port,
            program: env!("CARGO_BIN_EXE_stand-in").into(),
            version: None,
            store: None,
            env: BTreeMap::from([
                ("STAND_IN".into(), words.into()),
                (
                    "STAND_IN_DB".into(),
                    dir.path().join("db").display().to_string(),
                ),
            ]),
        };
        change(&mut t);
        let config = Config {
            identifier: "test".into(),
            home: dir.path().into(),
            tools: vec![t],
            real,
            helper,
        };
        Run {
            s: Supervisor::start(&config, timing).unwrap(),
            port,
            dir,
            _budget: budget,
        }
    }

    fn now(&self) -> ToolStatus {
        self.s.status().tools.remove(0)
    }

    /// Wait for a state, and give what is shown then.
    fn until(&self, want: State) -> ToolStatus {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let t = self.now();
            if t.state == want {
                return t;
            }
            assert!(Instant::now() < end, "wanted {want:?}, still {t:?}");
            std::thread::sleep(MS(5));
        }
    }

    fn at(&self) -> [SocketAddr; 2] {
        [
            (Ipv4Addr::LOCALHOST, self.port).into(),
            (Ipv6Addr::LOCALHOST, self.port).into(),
        ]
    }

    fn get(&self, path: &str) -> http::Message {
        let host = format!("floor.localhost:{}", self.port);
        http::get(self.at()[0], &host, path, Duration::from_secs(5)).unwrap()
    }

    fn given(&self) -> serde_json::Value {
        serde_json::from_slice(&self.get("/given").body).unwrap()
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.s.quit();
    }
}

fn alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

#[test]
fn a_tool_is_started_and_answers_on_both_addresses() {
    let r = Run::new("", quick(), |_| {});
    let t = r.until(State::Running);
    assert_eq!(
        (t.summary.as_str(), t.version.as_deref()),
        ("Running", Some("0.0.1"))
    );
    assert!(!t.needs_attention);
    for at in r.at() {
        let m = http::get(at, &format!("floor.localhost:{}", r.port), "/", MS(2000)).unwrap();
        assert!(String::from_utf8_lossy(&m.body).contains("in place of floor"));
    }
}

#[test]
fn a_tool_gets_a_clean_environment_and_stays_in_the_apps_group() {
    // Set for the whole test program. No other test here reads them.
    for k in millryte::env::NOT_FOR_TOOLS {
        std::env::set_var(k, "from outside");
    }
    let r = Run::new("", quick(), |t| {
        t.env.insert("FLOOR_DB".into(), "/meant".into());
    });
    r.until(State::Running);
    let g = r.given();
    assert_eq!(g["env"]["FLOOR_DB"], "/meant");
    for k in millryte::env::NOT_FOR_TOOLS
        .iter()
        .filter(|k| **k != "FLOOR_DB")
    {
        assert!(g["env"][k].is_null(), "{k} reached the tool");
    }
    assert_eq!(g["group"], unsafe { libc::getpgrp() });
    assert_eq!(g["folder"], millryte::env::home().display().to_string());
}

#[test]
fn a_stopped_tool_keeps_its_port_and_says_so() {
    let r = Run::new("", quick(), |_| {});
    let pid = r.until(State::Running).pid.unwrap();
    assert!(r.s.act("floor", Act::Stop));
    let t = r.until(State::Stopped);
    assert!(!alive(pid) && t.pid.is_none() && !t.needs_attention);
    let m = r.get("/");
    assert_eq!(m.code(), Some(503));
    assert!(String::from_utf8_lossy(&m.body).contains("not running"));
    assert!(TcpListener::bind(r.at()[0]).is_err() && TcpListener::bind(r.at()[1]).is_err());
    std::thread::sleep(MS(300));
    assert_eq!(r.now().state, State::Stopped, "it stays stopped");
    r.s.act("floor", Act::Start);
    assert_ne!(r.until(State::Running).pid.unwrap(), pid);
    assert!(!r.s.act("no-such-tool", Act::Stop));
}

#[test]
fn a_request_is_finished_before_a_restart() {
    let mut slow = quick();
    slow.stop_term = Duration::from_secs(5);
    let r = Run::new("", slow, |_| {});
    let pid = r.until(State::Running).pid;
    let m = std::thread::scope(|s| {
        let asked = s.spawn(|| r.get("/slow"));
        std::thread::sleep(MS(200));
        let asked_at = Instant::now();
        r.s.act("floor", Act::Restart);
        assert_eq!(r.now().state, State::Stopping);
        let m = asked.join().unwrap();
        r.until(State::Running);
        // SIGTERM comes after 5 seconds. Closing its input was enough.
        assert!(
            asked_at.elapsed() < Duration::from_secs(4),
            "{:?}",
            asked_at.elapsed()
        );
        m
    });
    assert_eq!(
        (m.code(), m.body.as_slice()),
        (Some(200), b"whole\n".as_slice())
    );
    assert_ne!(r.until(State::Running).pid, pid);
}

#[test]
fn a_crash_is_followed_by_a_start_and_the_port_is_never_free() {
    let mut t = quick();
    t.restart_after = MS(400);
    let r = Run::new("", t, |_| {});
    let pid = r.until(State::Running).pid.unwrap();
    unsafe { libc::kill(pid, libc::SIGKILL) };
    let t = r.until(State::Restarting);
    assert!(
        t.summary.starts_with("Crashed, starting again in"),
        "{}",
        t.summary
    );
    assert!(t.reason.unwrap().contains("signal 9"));
    assert_eq!(r.get("/").code(), Some(503));
    while r.now().state != State::Running {
        assert!(TcpListener::bind(r.at()[0]).is_err() && TcpListener::bind(r.at()[1]).is_err());
        std::thread::sleep(MS(1));
    }
    assert_ne!(r.now().pid.unwrap(), pid);
}

#[test]
fn after_five_crashes_it_stops_trying_until_it_is_asked() {
    let r = Run::new("crash=10", quick(), |_| {});
    let t = r.until(State::GaveUp);
    assert_eq!(t.summary, "Stopped trying after 5 crashes");
    assert!(t.reason.unwrap().contains("as I was told to"));
    assert!(t.needs_attention && r.s.status().needs_attention());
    let starts = || {
        let log = std::fs::read_to_string(r.dir.path().join("logs/floor.log")).unwrap();
        let n = log
            .lines()
            .filter(|l| l.starts_with("stand-in: crashing"))
            .count();
        (n, log)
    };
    let (n, log) = starts();
    assert_eq!(n, 5, "{log}");
    std::thread::sleep(MS(500));
    assert_eq!(starts().0, 5, "no sixth try");
    assert_eq!(r.get("/").code(), Some(503));
    r.s.act("floor", Act::Start);
    r.until(State::Restarting);
    r.until(State::GaveUp);
    assert_eq!(starts().0, 10, "asking for it gives it five more");
}

#[test]
fn old_crashes_are_forgotten() {
    let mut t = quick();
    // Each life is 100 ms, so five never fall within the window.
    t.failure_window = MS(300);
    let r = Run::new("crash=100", t, |_| {});
    // Long enough for well over five crashes, also on a busy machine.
    let end = Instant::now() + MS(4000);
    while Instant::now() < end {
        assert_ne!(r.now().state, State::GaveUp);
        std::thread::sleep(MS(5));
    }
}

#[test]
fn a_tool_that_refuses_is_not_tried_again() {
    for code in [64, 78] {
        let r = Run::new(&format!("exit={code}"), quick(), |_| {});
        let t = r.until(State::Refused);
        assert!(t.reason.unwrap().contains("this store is version 10"));
        assert!(t.needs_attention);
        std::thread::sleep(MS(300));
        let log = std::fs::read_to_string(r.dir.path().join("logs/floor.log")).unwrap();
        assert_eq!(
            log.lines().filter(|l| l.starts_with("stand-in: ")).count(),
            1,
            "one start for {code}"
        );
        assert!(
            log.contains("millryte] Would not start: stand-in: this store"),
            "{log}"
        );
    }
}

#[test]
fn an_address_the_tool_does_not_accept_is_refused_and_not_tried_again() {
    let r = Run::new("", quick(), |t| t.name = "someone-else".into());
    let t = r.until(State::Refused);
    assert!(t
        .reason
        .unwrap()
        .contains("is not an address for this tool"));
}

#[test]
fn a_test_copy_is_told_from_the_real_app() {
    // Another table than the one that ships.
    let r = Run::new("", quick(), |_| {});
    assert!(r.s.status().test_copy);
    // The table that ships, with nothing odd about its tools.
    let r = Run::with(true, "", quick(), |t| t.program = "/no/such/tool".into());
    r.until(State::Missing);
    assert!(!r.s.status().test_copy);
    // The same table, but the stand-in has a tool's name.
    let r = Run::with(true, "", quick(), |_| {});
    r.until(State::Running);
    assert!(r.s.status().test_copy);
}

#[test]
fn an_end_with_0_that_nobody_asked_for_is_a_crash() {
    let r = Run::new("exit=0,once", seen(), |_| {});
    // The first start makes the store and ends with 0. The second one behaves.
    r.until(State::Restarting);
    r.until(State::Running);
}

#[test]
fn a_tool_that_does_not_answer_is_restarted() {
    let r = Run::new("deaf,once", silent(), |_| {});
    let t = r.until(State::Restarting);
    assert!(t
        .reason
        .unwrap()
        .contains("3 health checks failed: no answer"));
    r.until(State::Running);
}

#[test]
fn failing_health_and_a_wrong_version_count_as_misses() {
    let r = Run::new("failing", seen(), |_| {});
    let why = r.until(State::Restarting).reason.unwrap();
    assert!(why.contains("the store cannot be read"), "{why}");
    let r = Run::new("half", silent(), |_| {});
    let why = r.until(State::Restarting).reason.unwrap();
    assert!(
        why.contains("no answer"),
        "one address is not enough: {why}"
    );
    let r = Run::new("", seen(), |t| t.version = Some("9.9.9".into()));
    let why = r.until(State::Restarting).reason.unwrap();
    assert!(why.contains("version 0.0.1, not 9.9.9"), "{why}");
}

#[test]
fn a_paused_tool_is_restarted_and_can_be_stopped() {
    let pause = |r: &Run| {
        let pid = r.until(State::Running).pid.unwrap();
        unsafe { libc::kill(pid, libc::SIGSTOP) };
        pid
    };
    let r = Run::new("", silent(), |_| {});
    let pid = pause(&r);
    let t = r.until(State::Restarting);
    assert!(t.reason.unwrap().contains("3 health checks failed"));
    assert!(!alive(pid));

    let pid = pause(&r);
    r.s.act("floor", Act::Stop);
    r.until(State::Stopped);
    assert!(!alive(pid));

    r.s.act("floor", Act::Start);
    let pid = pause(&r);
    let t = Instant::now();
    r.s.quit();
    assert!(!alive(pid) && t.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_tool_that_will_not_stop_is_killed() {
    let r = Run::new("stubborn", quick(), |_| {});
    let pid = r.until(State::Running).pid.unwrap();
    let t = Instant::now();
    r.s.act("floor", Act::Stop);
    r.until(State::Stopped);
    assert!(!alive(pid));
    assert!(
        t.elapsed() >= MS(790),
        "both waits passed: {:?}",
        t.elapsed()
    );
}

#[test]
fn a_taken_port_is_named_and_taken_back_when_it_is_free() {
    let other = std::cell::RefCell::new(None);
    let r = Run::new("", quick(), |t| {
        *other.borrow_mut() = Some(TcpListener::bind((Ipv6Addr::LOCALHOST, t.port)).unwrap());
    });
    std::thread::sleep(MS(200));
    assert_eq!(r.now().state, State::Starting, "not worth a word yet");
    let t = r.until(State::PortTaken);
    let me = format!("(pid {})", std::process::id());
    assert!(
        t.summary
            .starts_with(&format!("Port {} is used by ", r.port)),
        "{}",
        t.summary
    );
    assert!(
        t.summary.ends_with(&format!("{me}, trying again")),
        "{}",
        t.summary
    );
    other.borrow_mut().take();
    r.until(State::Running);
}

#[test]
fn a_helper_that_never_answers_holds_nothing_up() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let (helper, asked) = (d.path().join("helper"), d.path().join("asked"));
    let body = format!(
        "#!/bin/sh\necho \"$1\" >> '{}'\nexec /bin/sleep 60\n",
        asked.display()
    );
    std::fs::write(&helper, body).unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let other = std::cell::RefCell::new(None);
    let take = |t: &mut ToolConfig| {
        *other.borrow_mut() = Some(TcpListener::bind((Ipv6Addr::LOCALHOST, t.port)).unwrap());
    };

    // While the helper is silent, the tool's thread still does what it is asked.
    let r = Run::helped(helper.clone(), false, "", quick(), take);
    let end = Instant::now() + Duration::from_secs(20);
    // The file is there before its text is.
    while std::fs::read_to_string(&asked).map_or(true, |t| t.is_empty()) {
        assert!(Instant::now() < end, "the helper is started");
        std::thread::sleep(MS(5));
    }
    // Time for a second one, which must not come.
    std::thread::sleep(MS(700));
    let t = Instant::now();
    r.s.act("floor", Act::Stop);
    assert_eq!(r.now().state, State::Stopped);
    r.s.quit();
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    let asked = std::fs::read_to_string(&asked).unwrap();
    assert_eq!(asked, "port-holder\n", "one helper at a time");

    // After the limit it says what it knows, and takes the port when that is free.
    let mut t = quick();
    t.holder_wait = MS(300);
    let r = Run::helped(helper, false, "", t, take);
    let t = r.until(State::PortTaken);
    let want = format!("Port {} is used by another program, trying again", r.port);
    assert_eq!(t.summary, want);
    other.borrow_mut().take();
    r.until(State::Running);
}

#[test]
fn what_was_last_used_is_kept_across_a_restart() {
    let r = Run::new("", quick(), |_| {});
    r.until(State::Running);
    let a = format!("http://floor.localhost:{}", r.port);
    let host = &a[7..];
    let body = r#"{"unsent":true}"#;
    let ask = format!(
        "POST /use HTTP/1.1\r\nHost: {host}\r\nOrigin: {a}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    assert_eq!(
        http::ask(r.at()[1], &ask, MS(2000)).unwrap().code(),
        Some(204)
    );
    let end = Instant::now() + MS(3000);
    while !r.now().unsent {
        assert!(Instant::now() < end);
        std::thread::sleep(MS(10));
    }
    r.s.act("floor", Act::Restart);
    let t = r.until(State::Running);
    assert_eq!(
        (t.last_use.as_deref(), t.unsent),
        (Some("2026-01-01T00:00:00Z"), false)
    );
}

#[test]
fn a_missing_program_is_said_and_its_port_is_held() {
    let r = Run::new("", quick(), |t| t.program = "/no/such/tool".into());
    let t = r.until(State::Missing);
    assert!(t.needs_attention && t.reason.as_ref().unwrap().contains("/no/such/tool"));
    assert_eq!(r.get("/").code(), Some(503));
    let log = std::fs::read_to_string(t.log).unwrap();
    assert!(
        log.contains("/no/such/tool does not exist"),
        "the menu has a log to show: {log}"
    );
}

#[test]
fn quitting_stops_the_tool_and_lets_the_port_go() {
    let r = Run::new("", quick(), |_| {});
    let pid = r.until(State::Running).pid.unwrap();
    r.s.quit();
    assert!(!alive(pid));
    // Not at once: see `soon` in src/ports.rs.
    let end = Instant::now() + Duration::from_secs(10);
    while !r.at().iter().all(|a| TcpListener::bind(a).is_ok()) {
        assert!(Instant::now() < end, "the port is still held");
        std::thread::sleep(MS(5));
    }
}
