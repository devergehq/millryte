//! An agent's connection to the Floor, before, during and after an update. The test plays the session. The Floor is a
//! shell script that runs what a test puts in `on-start`, `on-call` and `on-end`, and writes down each call it is given.

mod budget;

use budget::Budget;
use millryte::update::lock::Lock;
use serde_json::{json, Value};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const MS: fn(u64) -> Duration = Duration::from_millis;

/// How long a call waits. One of another release, named by `LAUNCHER`, has no shorter time for a test.
fn patience() -> Duration {
    match std::env::var_os("LAUNCHER") {
        Some(_) => Duration::from_secs(45),
        None => MS(5400),
    }
}

const FLOOR: &str = r#"#!/bin/sh
run() { if [ -f "$HOME/HOOK$1" ]; then . "$HOME/HOOK$1"; fi; }
# Not after the test has ended and its folder is gone.
wait_for() { while [ -d "$HOME" ] && [ ! -f "$HOME/$1" ]; do sleep 0.02; done; }
say() { printf '%s\n' "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$1}"; }
echo start VERSION >> "$HOME/log"
run on-start
while IFS= read -r line; do
  id=${line#*\"id\":}; id=${id%%,*}
  case $line in
    *'"initialize"'*) say '{"protocolVersion":"2025-11-25","capabilities":{"tools":{"listChanged":true}},"serverInfo":{"name":"floor","version":"VERSION"},"instructions":"INTRO VERSION"}' ;;
    *notifications/initialized*) echo ready >> "$HOME/log"; run on-ready ;;
    *'"tools/list"'*) say '{"tools":[TOOLS]}' ;;
    *'"tools/call"'*)
      echo "call $id VERSION" >> "$HOME/log"
      text="VERSION $MILLRYTE_SWAPS $FLOOR_AGENT $PWD"
      run on-call
      say "{\"content\":[{\"type\":\"text\",\"text\":\"$text\"}],\"isError\":false}" ;;
  esac
done
run on-end
echo end >> "$HOME/log"
"#;

struct Mac(tempfile::TempDir, #[allow(dead_code)] Budget);

impl Mac {
    fn new() -> Mac {
        let m = Mac(tempfile::tempdir().unwrap(), Budget::take(3));
        for d in [".millryte", "bin", "work"] {
            std::fs::create_dir_all(m.at(d)).unwrap();
        }
        let other = std::env::var_os("LAUNCHER");
        let launcher = other.map_or(env!("CARGO_BIN_EXE_launcher").into(), PathBuf::from);
        std::fs::copy(launcher, m.at(".millryte/launcher")).unwrap();
        // macOS checks a new program at its first start, which can take longer than a test waits.
        let first = Command::new(m.at(".millryte/launcher")).output().unwrap();
        assert_eq!(first.status.code(), Some(64));
        for t in ["floor", "review-desk", "millryte"] {
            symlink(m.at(".millryte/launcher"), m.at("bin").join(t)).unwrap();
        }
        m.app("one", &["read"]);
        m.says("none", 1, false);
        m
    }

    fn at(&self, p: &str) -> PathBuf {
        self.0.path().join(p)
    }

    /// Put an app of this version in place.
    fn app(&self, version: &str, tools: &[&str]) {
        self.make(version, tools);
        self.place(version);
    }

    /// Takes seconds on a busy Mac, so not while a call waits.
    fn make(&self, version: &str, tools: &[&str]) {
        for t in ["floor", "review-desk"] {
            self.program(version, t, "", "Version", tools);
        }
    }

    /// `hook` stands before the names of the files that this one runs.
    fn program(&self, version: &str, t: &str, hook: &str, intro: &str, tools: &[&str]) {
        let helpers = self.at(&format!("{version}.app/Contents/Helpers"));
        std::fs::create_dir_all(&helpers).unwrap();
        let tools: Vec<String> = tools
            .iter()
            .map(|t| json!({ "name": t, "inputSchema": { "type": "object" } }).to_string())
            .collect();
        let text = FLOOR
            .replace("VERSION", version)
            .replace("HOOK", hook)
            .replace("INTRO", intro)
            .replace("TOOLS", &tools.join(","));
        std::fs::write(helpers.join(t), &text).unwrap();
        std::fs::set_permissions(helpers.join(t), PermissionsExt::from_mode(0o755)).unwrap();
        // As for the launcher. This one finds no home, no input and nothing to do.
        let mut first = Command::new(helpers.join(t));
        first.env("HOME", "/nowhere").stdin(Stdio::null());
        first.stderr(Stdio::null()).status().unwrap();
    }

    /// An app with a Floor and a rulebook that offer these, and with this list of allowed tools.
    fn both(&self, version: &str, floor: &[&str], rulebook: &[&str], allowed: &str) {
        self.program(version, "floor", "", "Floor", floor);
        self.program(version, "rulebook", "rules-", "Rules", rulebook);
        let to = self.at(&format!("{version}.app/Contents/Resources"));
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(to.join("agent-tools.txt"), allowed).unwrap();
    }

    /// `millryte mcp`, that has not said anything yet.
    fn connect_all(&self) -> Session {
        let floor = self.command();
        let mut c = Command::new(self.at("bin/millryte"));
        c.arg("mcp").current_dir(self.at("work"));
        for (k, v) in floor.get_envs() {
            match v {
                Some(v) => c.env(k, v),
                None => c.env_remove(k),
            };
        }
        Session::new(c)
    }

    fn place(&self, version: &str) {
        let link = self.at("link");
        symlink(self.at(&format!("{version}.app")), &link).unwrap();
        std::fs::rename(link, self.at(".millryte/app")).unwrap();
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.at("part"), text).unwrap();
        std::fs::rename(self.at("part"), self.at(name)).unwrap();
    }

    fn says(&self, state: &str, swaps: u64, store_changes: bool) {
        let stores = match store_changes {
            true => r#"[{"tool":"floor","from":4,"to":5}]"#,
            false => "[]",
        };
        self.write(".millryte/journal.json", &format!(r#"{{"format":1,"state":"{state}","owner":"helper","swaps":{swaps},"from":"1.2.0","to":"1.3.0","stores":{stores}}}"#));
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.at("log")).unwrap_or_default()
    }

    /// The calls that reached a server, with its version.
    fn calls(&self) -> Vec<String> {
        let log = self.log();
        let calls = log.lines().filter_map(|l| l.strip_prefix("call "));
        calls.map(str::to_owned).collect()
    }

    fn free(&self) -> bool {
        let lock = Lock::open(&self.at(".millryte")).unwrap();
        lock.try_alone().is_ok()
    }

    fn command(&self) -> Command {
        let mut c = Command::new(self.at("bin/floor"));
        c.arg("mcp")
            .env("HOME", self.0.path())
            .env("LAUNCHER_PATIENCE_MS", patience().as_millis().to_string())
            .env("FLOOR_AGENT", "ann")
            .current_dir(self.at("work"));
        for v in ["HOME", "SAFE_MODE", "LOCK_FD", "SWAPS"] {
            c.env_remove(format!("MILLRYTE_{v}"));
        }
        c
    }

    /// A session that has not said anything yet.
    fn connect(&self) -> Session {
        Session::new(self.command())
    }

    /// One that is ready to work, as Claude opens it.
    fn session(&self) -> Session {
        let mut s = self.connect();
        s.open();
        s
    }
}

/// Ended with the test, also when that fails.
struct Ends(Child);

impl Drop for Ends {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Session {
    process: Child,
    to: Option<ChildStdin>,
    from: Receiver<Value>,
    id: u64,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.to.take();
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Session {
    fn new(mut c: Command) -> Session {
        let mut process = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = std::io::BufReader::new(process.stdout.take().unwrap());
        let (tx, from) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufRead::lines(out).map_while(Result::ok) {
                let _ = tx.send(serde_json::from_str(&line).expect(&line));
            }
        });
        Session {
            to: process.stdin.take(),
            process,
            from,
            id: 0,
        }
    }

    fn send(&mut self, line: &str) {
        let to = self.to.as_mut().unwrap();
        std::io::Write::write_all(to, format!("{line}\n").as_bytes()).unwrap();
    }

    fn tell(&mut self, method: &str, params: Value) {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }).to_string());
    }

    /// Returns the id, and does not wait.
    fn ask(&mut self, method: &str, params: Value) -> u64 {
        self.id += 1;
        let m = json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params });
        self.send(&m.to_string());
        self.id
    }

    fn call_to(&mut self, tool: &str) -> u64 {
        self.ask("tools/call", json!({ "name": tool, "arguments": {} }))
    }

    fn call(&mut self) -> u64 {
        self.ask("tools/call", json!({ "name": "read", "arguments": {} }))
    }

    #[track_caller]
    fn next(&self) -> Value {
        let long = patience() + Duration::from_secs(15);
        self.from.recv_timeout(long).expect("an answer")
    }

    #[track_caller]
    fn answer(&self, id: u64) -> Value {
        let m = self.next();
        assert_eq!(m["id"], id, "{m}");
        m["result"].clone()
    }

    #[track_caller]
    fn text(&self, id: u64) -> String {
        let r = self.answer(id);
        let text = r["content"][0]["text"].as_str().unwrap_or_default();
        format!("{}{text}", if r["isError"] == true { "NO: " } else { "" })
    }

    #[track_caller]
    fn quiet(&self, how_long: Duration) {
        let r = self.from.recv_timeout(how_long);
        assert_eq!(r, Err(RecvTimeoutError::Timeout));
    }

    #[track_caller]
    fn hello(&mut self) -> Value {
        let id = self.ask("initialize", json!({ "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": "test" } }));
        let hello = self.answer(id);
        self.tell("notifications/initialized", json!({}));
        hello
    }

    #[track_caller]
    fn tools(&mut self) -> Vec<String> {
        let id = self.ask("tools/list", json!({}));
        let r = self.answer(id);
        let tools = r["tools"].as_array().expect("a list").iter();
        tools.map(|t| t["name"].as_str().unwrap().into()).collect()
    }

    #[track_caller]
    fn open(&mut self) {
        self.hello();
        self.tools();
    }

    #[track_caller]
    fn is_told_of_new_tools(&self) {
        assert_eq!(self.next()["method"], "notifications/tools/list_changed");
    }
}

#[track_caller]
fn soon(what: &str, mut is: impl FnMut() -> bool) {
    let end = Instant::now() + patience() + Duration::from_secs(15);
    while !is() {
        assert!(Instant::now() < end, "not soon enough: {what}");
        std::thread::sleep(MS(5));
    }
}

#[test]
fn each_request_has_a_server_of_its_own_with_the_sessions_name_and_folder() {
    let m = Mac::new();
    let mut s = m.connect();
    assert_eq!(s.hello()["instructions"], "Version one");
    assert_eq!(s.tools(), ["read"]);
    let work = m.at("work").canonicalize().unwrap();
    for _ in 0..2 {
        let id = s.call();
        assert_eq!(s.text(id), format!("one 1 ann {}", work.display()));
    }
    soon("the last server ends", || m.log().ends_with("end\n"));
    let one = "start one\nready\n";
    assert_eq!(
        m.log(),
        format!("start one\nend\n{one}end\n{one}call 3 one\nend\n{one}call 4 one\nend\n")
    );
}

#[test]
fn the_lock_is_held_until_the_server_has_ended_and_not_between_calls() {
    let m = Mac::new();
    let mut s = m.session();
    soon("the lock is free between calls", || m.free());
    m.write("on-call", r#"wait_for go"#);
    m.write("on-end", r#"wait_for end"#);
    let id = s.call();
    soon("the call runs", || m.calls().len() == 1);
    assert!(!m.free());
    m.write("go", "");
    s.answer(id);
    // It has answered, and may still have its store open.
    std::thread::sleep(MS(200));
    assert!(!m.free());
    m.write("end", "");
    soon("the lock is free again", || m.free());
}

#[test]
fn a_session_from_before_an_update_gets_the_new_version_and_is_told_once() {
    let m = Mac::new();
    let mut s = m.session();
    m.app("two", &["read", "write"]);
    m.says("done", 2, false);
    s.is_told_of_new_tools();
    assert_eq!(s.tools(), ["read", "write"]);
    let id = s.call();
    assert!(s.text(id).starts_with("two 2 ann "));

    // The same tools again, in another version.
    m.app("three", &["read", "write"]);
    m.says("done", 3, false);
    s.quiet(MS(2500));
    let id = s.call();
    assert!(s.text(id).starts_with("three 3 ann "));
}

#[test]
fn a_call_in_progress_finishes_once_on_the_version_it_began_on() {
    let m = Mac::new();
    m.make("two", &["read"]);
    let mut s = m.session();
    m.write("on-call", r#"wait_for go"#);
    let first = s.call();
    soon("the call runs", || m.calls().len() == 1);
    m.says("holding", 1, true);
    let second = s.call();
    s.quiet(MS(300));
    m.write("go", "");
    assert!(s.text(first).starts_with("one 1 "));
    soon("the update gets the lock", || m.free());
    m.place("two");
    m.says("swapped", 2, true);
    s.quiet(MS(300));
    m.says("done", 2, true);
    assert!(s.text(second).starts_with("two 2 "));
    assert_eq!(m.calls(), ["3 one", "4 two"]);
}

#[test]
fn when_an_update_takes_too_long_the_call_is_not_done_and_the_session_goes_on() {
    let m = Mac::new();
    let mut s = m.session();
    m.says("ready", 1, true);
    let start = Instant::now();
    let id = s.call();
    assert_eq!(
        s.text(id),
        "NO: Millryte is being updated. Nothing was done. Try again in a minute."
    );
    assert!(start.elapsed() >= patience());
    m.write(".millryte/journal.json", r#"{"format":2}"#);
    let id = s.call();
    let said = s.text(id);
    assert!(
        said.contains("Nothing was done") && said.contains("reconnect with /mcp"),
        "{said}"
    );
    m.says("done", 2, true);
    let id = s.call();
    assert!(s.text(id).starts_with("one 2 "));
    assert_eq!(m.calls(), ["5 one"]);
}

#[test]
fn a_cancelled_call_that_was_waiting_never_runs() {
    let m = Mac::new();
    let mut s = m.session();
    m.says("ready", 1, true);
    let (first, second, third) = (s.call(), s.call(), s.call());
    std::thread::sleep(MS(300));
    for id in [first, second] {
        s.tell("notifications/cancelled", json!({ "requestId": id }));
    }
    // The first is waiting for the update, the second behind the first.
    std::thread::sleep(MS(200));
    m.says("done", 2, true);
    assert!(s.text(third).starts_with("one 2 "));
    assert_eq!(m.calls(), [format!("{third} one")]);

    // The server has started, and has not answered the session's `initialize` yet.
    m.write("on-start", r#"wait_for go"#);
    let starts = || m.log().matches("start").count();
    let before = starts();
    let id = s.call();
    soon("the server starts", || starts() > before);
    s.tell("notifications/cancelled", json!({ "requestId": id }));
    std::thread::sleep(MS(200));
    m.write("go", "");
    let last = s.call();
    s.text(last);
    assert_eq!(m.calls(), [format!("{third} one"), format!("{last} one")]);
}

#[test]
fn a_cancelled_call_that_runs_already_finishes_without_an_answer() {
    let m = Mac::new();
    let mut s = m.session();
    m.write("on-call", r#"wait_for go; echo finished >> "$HOME/log""#);
    let id = s.call();
    soon("the call runs", || m.calls().len() == 1);
    s.tell("notifications/cancelled", json!({ "requestId": id }));
    s.quiet(MS(300));
    m.write("go", "");
    let next = s.call();
    assert!(s.text(next).starts_with("one "));
    assert_eq!(m.log().matches("finished").count(), 2);

    // One that never finishes does not hold up updates and later calls for good.
    m.write("on-call", "exec sleep 60");
    let id = s.call();
    soon("it hangs", || m.calls().len() == 3);
    s.tell("notifications/cancelled", json!({ "requestId": id }));
    soon("the lock is free", || {
        std::thread::sleep(MS(50));
        m.free()
    });
    m.write("on-call", "");
    let id = s.call();
    assert!(s.text(id).starts_with("one "));
}

#[test]
fn a_server_that_dies_in_a_call_may_have_done_it_and_is_not_asked_again() {
    let m = Mac::new();
    let mut s = m.session();
    m.write("on-call", "kill -9 $$");
    let id = s.call();
    assert_eq!(
        s.text(id),
        "NO: The Floor ended during this call. It may have been done. Look for it with floor_search before you repeat it."
    );
    m.write("on-call", "");
    let id = s.call();
    assert!(s.text(id).starts_with("one "));
    assert_eq!(m.calls(), ["3 one", "4 one"]);
}

#[test]
fn a_server_that_does_not_get_to_the_call_has_done_nothing() {
    let m = Mac::new();
    let mut s = m.session();
    for (does, why) in [
        (
            "exit 1",
            "ended before this request reached it. Nothing was done. Try again. If it happens again, run `floor brief`: \
             it says why.",
        ),
        (
            "exec sleep 60",
            "did not answer in time. Nothing was done. Try again.",
        ),
    ] {
        m.write("on-start", does);
        let id = s.call();
        assert_eq!(s.text(id), format!("NO: The Floor {why}"));
    }
    m.write("on-start", "");
    let id = s.call();
    s.text(id);
    assert_eq!(m.calls(), ["5 one"]);
}

#[test]
fn a_session_that_does_not_read_does_not_hold_up_an_update() {
    let m = Mac::new();
    // Many times what a pipe takes: once as one answer, and once as news during a call.
    let long = "text=$(printf '%0400000d' 0)";
    let news =
        r#"printf '{"jsonrpc":"2.0","method":"notifications/message","params":"%s"}\n' "$text""#;
    for on_call in [long.to_string(), format!("{long}; {news}; text=short")] {
        m.write("on-call", &on_call);
        let before = m.calls().len();
        let mut c = m.command();
        let p = c.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn();
        let mut p = Ends(p.unwrap());
        let to = p.0.stdin.as_mut().unwrap();
        let hello = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} });
        let call = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {} });
        std::io::Write::write_all(to, format!("{hello}\n{call}\n").as_bytes()).unwrap();
        soon("the call runs", || m.calls().len() > before);
        let began = Instant::now();
        soon("the lock is free", || m.free());
        assert!(began.elapsed() < Duration::from_secs(5), "it was killed");
        // It reads again, after it has closed its end, and has lost nothing.
        drop(p.0.stdin.take());
        let mut all = String::new();
        std::io::Read::read_to_string(p.0.stdout.as_mut().unwrap(), &mut all).unwrap();
        let last: Value = serde_json::from_str(all.lines().last().unwrap()).unwrap();
        assert_eq!(last["id"], 2);
        assert!(all.len() > 400_000 && p.0.wait().unwrap().success());
    }
}

#[test]
fn a_server_that_hangs_and_does_not_read_is_ended_after_the_call_is_cancelled() {
    let m = Mac::new();
    let mut s = m.session();
    m.write("on-ready", "wait_for never");
    let big = json!({ "name": "read", "arguments": { "text": "x".repeat(400_000) } });
    let first = s.ask("tools/call", big);
    let second = s.call();
    let began = Instant::now();
    let said = s.text(second);
    assert!(said.contains("busy with an earlier call. Nothing was done"));
    assert!(began.elapsed() < patience() + Duration::from_secs(2));
    assert!(!m.free());
    s.tell("notifications/cancelled", json!({ "requestId": first }));
    soon("the lock is free", || m.free());
    std::fs::remove_file(m.at("on-ready")).unwrap();
    let id = s.call();
    assert!(s.text(id).starts_with("one 1 ann "));
}

#[test]
fn a_server_that_closes_its_input_during_a_call_is_not_waited_for() {
    let m = Mac::new();
    let mut s = m.session();
    // It lives on, so only the failed write tells.
    m.write("on-ready", "exec 0</dev/null; wait_for never");
    let big = json!({ "name": "read", "arguments": { "text": "x".repeat(400_000) } });
    let id = s.ask("tools/call", big);
    let m = s.from.recv_timeout(Duration::from_secs(20));
    let m = m.expect("an answer").to_string();
    assert!(m.contains(&format!("\"id\":{id},")) && m.contains("It may have been done"));
}

#[test]
fn a_server_that_goes_on_talking_does_not_make_others_wait_longer() {
    let m = Mac::new();
    let mut s = m.session();
    let news = r#"while [ -d "$HOME" ] && [ ! -f "$HOME/go" ]; do printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/progress"}'; sleep 0.01; done"#;
    m.write("on-call", news);
    let first = s.call();
    let second = s.call();
    let began = Instant::now();
    let answer = || loop {
        let v = s.next();
        // The news never ends by itself.
        assert!(began.elapsed() < patience() * 2, "no answer among the news");
        if !v["id"].is_null() {
            return v;
        }
    };
    assert_eq!(answer()["id"], second);
    assert!(began.elapsed() < patience() + Duration::from_secs(1));
    m.write("go", "");
    assert_eq!(answer()["id"], first);
}

#[test]
fn an_update_that_begins_just_before_the_lock_is_taken_is_seen_under_it() {
    let m = Mac::new();
    let mut s = m.connect();
    // Without a list it does not read the journal between requests, so only the call does.
    s.hello();
    soon("the first server ends", || m.log().ends_with("end\n"));
    let journal = m.at(".millryte/journal.json");
    let says = |state: &str, swaps: u64| {
        m.says(state, swaps, true);
        std::fs::read(&journal).unwrap()
    };
    let (before, during) = (says("none", 1), says("holding", 1));
    // A pipe in place of the file: each read waits here until the test has said what it reads.
    let pipe = || {
        let p = m.at("pipe");
        let c = std::ffi::CString::new(p.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        std::fs::rename(p, &journal).unwrap();
    };
    let open = || std::fs::File::options().write(true).open(&journal).unwrap();
    pipe();
    let id = s.call();
    let mut first = open();
    pipe();
    std::io::Write::write_all(&mut first, &before).unwrap();
    drop(first);
    let mut second = open();
    assert!(!m.free(), "this read is under the lock");
    says("holding", 1);
    std::io::Write::write_all(&mut second, &during).unwrap();
    drop(second);
    soon("the update gets the lock", || m.free());
    std::thread::sleep(MS(300));
    assert_eq!(m.log().matches("start").count(), 1, "no server came in");
    says("done", 2);
    assert!(s.text(id).starts_with("one 2 ann "));
}

#[test]
fn a_session_that_opens_during_an_update_has_the_last_versions_tools_at_once() {
    let m = Mac::new();
    m.make("two", &["read", "write"]);
    let first = m.session();
    let file = m.at(".millryte/mcp/floor.json");
    // The session has its answer before the list is kept.
    soon("the list is kept", || file.exists() && m.free());
    drop(first);
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&file), mode(file.parent().unwrap())), (0o600, 0o700));
    assert_eq!(
        std::fs::read_dir(file.parent().unwrap()).unwrap().count(),
        1
    );
    let before = m.log();

    m.says("ready", 1, true);
    let mut s = m.connect();
    let start = Instant::now();
    let id = s.ask("initialize", json!({ "protocolVersion": "2099-01-01" }));
    let hello = s.answer(id);
    assert_eq!(
        (&hello["instructions"], &hello["protocolVersion"]),
        (&json!("Version one"), &json!("2099-01-01"))
    );
    s.tell("notifications/initialized", json!({}));
    assert_eq!(s.tools(), ["read"]);
    assert!(start.elapsed() < patience() / 9);
    let id = s.call();
    s.quiet(MS(300));
    assert_eq!(m.log(), before, "no server starts during an update");
    m.place("two");
    m.says("done", 2, true);
    assert!(s.text(id).starts_with("two 2 "));
    s.is_told_of_new_tools();
    assert_eq!(s.tools(), ["read", "write"]);
    s.quiet(MS(1500));

    // And one whose list turns out to be right is told nothing.
    m.says("ready", 2, true);
    let s = m.session();
    m.says("done", 3, true);
    s.quiet(MS(2500));
}

#[test]
fn without_a_kept_list_it_opens_with_no_tools_and_has_them_later() {
    let m = Mac::new();
    m.says("ready", 1, true);
    std::fs::create_dir(m.at(".millryte/mcp")).unwrap();
    for damaged in [
        None,
        Some(r#"{"format":1,"initialize":{"#),
        Some(
            r#"{"format":2,"initialize":{"capabilities":{"tools":{}},"serverInfo":{"name":"floor"}},"tools/list":{"tools":[]}}"#,
        ),
        Some(
            r#"{"format":1,"initialize":{"capabilities":{"tools":{}},"serverInfo":{"name":"floor"}},"tools/list":{"tools":[{"name":"x"}]}}"#,
        ),
    ] {
        if let Some(text) = damaged {
            m.write(".millryte/mcp/floor.json", text);
        }
        let mut s = m.connect();
        let start = Instant::now();
        assert_eq!(s.hello()["serverInfo"]["name"], "floor");
        let took = start.elapsed();
        assert!(took >= patience() / 9 && took < patience() / 2, "{took:?}");
        assert!(s.tools().is_empty());
        m.says("done", 2, true);
        s.is_told_of_new_tools();
        assert_eq!(s.tools(), ["read"]);
        m.says("ready", 2, true);
    }
}

/// `initialize` with an error would lose the tool for the whole session.
#[test]
fn a_server_that_cannot_run_does_not_cost_the_session_its_tool() {
    let m = Mac::new();
    std::fs::remove_file(m.at(".millryte/app")).unwrap();
    let mut s = m.session();
    let id = s.call();
    let said = s.text(id);
    assert!(
        said.starts_with("NO: ") && said.contains("Open Millryte once"),
        "{said}"
    );
    m.write("on-start", "exit 1");
    m.app("one", &["read"]);
    let mut other = m.session();
    m.write("on-start", "");
    let id = other.call();
    assert!(other.text(id).starts_with("one "));
    s.is_told_of_new_tools();
    assert_eq!(s.tools(), ["read"]);
    other.is_told_of_new_tools();
}

#[test]
fn a_call_does_not_wait_longer_because_it_stands_behind_another() {
    let m = Mac::new();
    let mut s = m.session();
    m.write("on-call", r#"wait_for go"#);
    let first = s.call();
    let second = s.call();
    assert_eq!(
        s.text(second),
        "NO: The Floor is still busy with an earlier call. Nothing was done. Try again in a minute."
    );
    m.write("go", "");
    assert!(s.text(first).starts_with("one "));
    assert_eq!(m.calls().len(), 1);
}

#[test]
fn what_needs_no_tool_is_answered_at_any_time() {
    let m = Mac::new();
    let mut s = m.session();
    m.says("ready", 1, true);
    let call = s.call();
    let id = s.ask("ping", json!({}));
    assert_eq!(s.answer(id), json!({}));
    let id = s.ask("server/discover", json!({}));
    let r = s.next();
    assert_eq!(
        (&r["id"], &r["error"]["code"]),
        (&json!(id), &json!(-32601))
    );
    for (line, code) in [
        ("what?", -32700),
        (
            r#"[{"jsonrpc":"2.0","id":9,"method":"tools/call"}]"#,
            -32600,
        ),
    ] {
        s.send(line);
        let r = s.next();
        assert_eq!(
            (&r["id"], &r["error"]["code"]),
            (&Value::Null, &json!(code))
        );
    }
    m.says("done", 1, true);
    s.text(call);
    assert_eq!(m.calls().len(), 1);
}

#[test]
fn when_the_session_ends_it_ends_and_what_still_waits_for_an_update_is_not_done() {
    let m = Mac::new();
    let mut s = m.session();
    m.says("ready", 1, true);
    s.call();
    std::thread::sleep(MS(200));
    s.to.take();
    let start = Instant::now();
    assert_eq!(s.process.wait().unwrap().code(), Some(0));
    assert!(start.elapsed() < MS(1000));
    m.says("done", 1, true);
    std::thread::sleep(MS(300));
    assert!(m.calls().is_empty());

    // Everything at once, and the end of input right behind it, as from a script. The tool alone answers all of it too.
    let mut s = m.connect();
    let ids = [s.call(), s.call(), s.call()];
    s.to.take();
    for id in ids {
        assert!(s.text(id).starts_with("one "));
    }
    assert_eq!(s.process.wait().unwrap().code(), Some(0));
}

/// A session can be started by a command that holds the lock, and lives on for days.
#[test]
fn a_lock_that_was_handed_to_it_does_not_stay_open() {
    let m = Mac::new();
    let lock = Lock::open(&m.at(".millryte")).unwrap();
    assert!(lock.try_shared());
    let fd = lock.as_fd().as_raw_fd();
    let mut c = m.command();
    c.env("MILLRYTE_LOCK_FD", fd.to_string());
    unsafe {
        c.pre_exec(move || {
            libc::fcntl(fd, libc::F_SETFD, 0);
            Ok(())
        });
    }
    let mut s = Session::new(c);
    s.open();
    let other = Lock::open(&m.at(".millryte")).unwrap();
    assert!(other.try_alone().is_err(), "it unlocked the caller's");
    drop(lock);
    soon("the lock is free", || m.free());
    let id = s.call();
    s.text(id);
}

/// As an agent's sandbox may be: it can read this folder and not write to it.
#[test]
fn where_nothing_can_be_kept_the_rest_works() {
    let m = Mac::new();
    drop(Lock::open(&m.at(".millryte")).unwrap());
    let folder = m.at(".millryte").canonicalize().unwrap();
    let rules = format!(
        r#"(version 1)(allow default)(deny file-write* (subpath "{}"))"#,
        folder.display()
    );
    let inside = m.command();
    let mut c = Command::new("/usr/bin/sandbox-exec");
    c.args(["-p", &rules]).arg(inside.get_program()).arg("mcp");
    c.current_dir(m.at("work"));
    for (k, v) in inside.get_envs() {
        match v {
            Some(v) => c.env(k, v),
            None => c.env_remove(k),
        };
    }
    let mut s = Session::new(c);
    s.hello();
    assert_eq!(s.tools(), ["read"]);
    let id = s.call();
    assert!(s.text(id).starts_with("one "));
    assert!(!m.at(".millryte/mcp").exists());
}

#[test]
fn only_the_mcp_command_of_a_tool_that_has_one_stays() {
    let m = Mac::new();
    for (tool, args) in [
        ("review-desk", vec!["mcp"]),
        ("floor", vec!["mcp", "--help"]),
        ("floor", vec!["say", "mcp"]),
    ] {
        let inside = m.command();
        let mut c = Command::new(m.at("bin").join(tool));
        c.args(args).stdin(Stdio::piped()).stdout(Stdio::null());
        c.envs(inside.get_envs().filter_map(|(k, v)| Some((k, v?))));
        let before = m.log().matches("start").count();
        let mut p = c.spawn().unwrap();
        // It has become the tool, which starts without being asked anything.
        soon("the tool starts", || {
            m.log().matches("start").count() > before
        });
        assert!(!m.free());
        drop(p.stdin.take());
        assert!(p.wait().unwrap().success());
    }
}

/// `millryte mcp`. A launcher up to 0.13.0 does not know it, see docs/app.md.
mod together {
    use super::*;

    const BOTH: &str = "# made up\nfloor_say body\nrulebook_for project stage\n";

    fn with_both() -> Mac {
        let m = Mac::new();
        m.both("both", &["floor_say"], &["rulebook_for"], BOTH);
        m.place("both");
        m
    }

    #[test]
    fn one_connection_has_the_tools_of_all_and_each_call_finds_its_own() {
        let m = with_both();
        let mut s = m.connect_all();
        let hello = s.hello();
        assert_eq!(hello["serverInfo"]["name"], "millryte");
        assert_eq!(hello["instructions"], "Floor both\n\nRules both");
        assert_eq!(hello["protocolVersion"], "2025-11-25");
        assert_eq!(s.tools(), ["floor_say", "rulebook_for"]);
        m.write("rules-on-call", r#"text="from the rulebook""#);
        let id = s.call_to("rulebook_for");
        assert_eq!(s.text(id), "from the rulebook");
        let id = s.call_to("floor_say");
        assert!(s.text(id).starts_with("both 1 ann "));
        let id = s.ask("prompts/list", json!({}));
        assert_eq!(
            (s.next()["error"]["code"].clone(), id),
            (json!(-32601), s.id)
        );
        soon("the lock is free between calls", || m.free());
    }

    #[test]
    fn if_the_tools_speak_different_versions_the_session_gets_the_older_one() {
        let m = with_both();
        m.write("rules-on-start", r#"say() { printf '%s\n' "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$1}" | sed s/2025-11-25/2025-06-18/; }"#);
        let mut s = m.connect_all();
        assert_eq!(s.hello()["protocolVersion"], "2025-06-18");
    }

    #[test]
    fn a_tool_that_is_broken_in_any_way_costs_the_others_nothing() {
        let broken = [
            ("rules-on-start", "exit 1"),
            ("rules-on-start", "wait_for never"),
            ("rules-on-start", "while :; do echo what; sleep 0.01; done"),
            ("rules-on-ready", "exit 1"),
            ("rules-on-ready", "wait_for never"),
            (
                "rules-on-ready",
                r#"read -r line; id='"millryte"'; say '{"tools":[{"name":7}]}'; wait_for never"#,
            ),
            ("rules-on-ready", "read -r line; echo '[]'; echo '{\"id\":'"),
        ];
        for kept in [false, true] {
            let m = with_both();
            if kept {
                let mut s = m.connect_all();
                s.open();
                soon("both lists are kept", || {
                    m.at(".millryte/mcp/rulebook.json").exists()
                });
            }
            for (when, what) in broken {
                m.write(when, what);
                let mut s = m.connect_all();
                let start = Instant::now();
                let hello = s.hello();
                let took = start.elapsed();
                assert!(took < patience() / 2, "{what}: {took:?}");
                let (said, tools): (_, &[&str]) = match kept {
                    true => ("Floor both\n\nRules both", &["floor_say", "rulebook_for"]),
                    false => ("Floor both", &["floor_say"]),
                };
                assert_eq!(hello["instructions"], said, "{what}");
                assert_eq!(s.tools(), tools, "{what}");
                let id = s.call_to("floor_say");
                assert!(s.text(id).starts_with("both 1 "), "{what}");
                std::fs::remove_file(m.at(when)).unwrap();
            }
        }
    }

    #[test]
    fn a_slow_call_to_one_tool_holds_up_no_other_and_neither_does_its_cancel() {
        let m = with_both();
        let mut s = m.connect_all();
        s.open();
        m.write("rules-on-call", "wait_for go");
        let slow = s.call_to("rulebook_for");
        soon("the slow call runs", || m.calls().len() == 1);
        let id = s.call_to("floor_say");
        assert!(s.text(id).starts_with("both "));
        // A list does not wait for it either.
        assert_eq!(s.tools(), ["floor_say", "rulebook_for"]);
        m.write("on-call", "wait_for go");
        let other = s.call_to("floor_say");
        soon("both run", || m.calls().len() == 3);
        s.tell("notifications/cancelled", json!({ "requestId": slow }));
        std::thread::sleep(MS(100));
        m.write("go", "");
        assert!(s.text(other).starts_with("both "));
        s.quiet(MS(300));
    }

    #[test]
    fn only_what_is_on_the_apps_list_is_shown_and_passed_on() {
        let m = Mac::new();
        let offers = ["floor_say", "floor_freeze", "rulebook_for"];
        m.both("both", &offers, &["rulebook_for", "floor_say"], BOTH);
        m.both("two", &offers, &["rulebook_for"], "floor_freeze\n");
        m.place("both");
        let mut s = m.connect_all();
        s.hello();
        assert_eq!(s.tools(), ["floor_say", "rulebook_for"]);
        for name in ["floor_freeze", "shop_buy", ""] {
            let id = s.call_to(name);
            let said = s.text(id);
            assert!(
                said.starts_with("NO: ") && said.ends_with("Nothing was done."),
                "{said}"
            );
        }
        assert!(m.calls().is_empty());

        // The file has all that the Floor offers, because `floor mcp` uses it, too.
        let file = m.at(".millryte/mcp/floor.json");
        soon("the list is kept", || file.exists() && m.free());
        assert!(std::fs::read_to_string(&file)
            .unwrap()
            .contains("floor_freeze"));
        m.says("ready", 1, true);
        let mut late = m.connect_all();
        late.hello();
        assert_eq!(late.tools(), ["floor_say", "rulebook_for"]);

        // Allowed when it was asked, and not by the app that would do it.
        let id = s.call_to("floor_say");
        s.quiet(MS(200));
        m.place("two");
        m.says("done", 2, true);
        assert!(s.text(id).starts_with("NO: Millryte has no tool floor_say"));
        assert!(m.calls().is_empty());
    }

    #[test]
    fn a_session_that_is_open_gets_a_desk_that_an_update_brings() {
        let m = with_both();
        let desk = format!("{BOTH}review_find\n");
        m.both("two", &["floor_say"], &["rulebook_for"], &desk);
        m.program("two", "review-desk", "desk-", "Desk", &["review_find"]);
        let mut s = m.connect_all();
        s.open();
        m.place("two");
        m.says("done", 2, false);
        s.is_told_of_new_tools();
        assert_eq!(s.tools(), ["floor_say", "rulebook_for", "review_find"]);
        let id = s.call_to("review_find");
        assert!(s.text(id).starts_with("two 2 "));
    }

    /// Its desks have no MCP server. Going back to it must not cost an open session the other two.
    #[test]
    fn with_an_app_from_before_the_list_only_the_floor_and_the_rulebook_are_there() {
        let m = with_both();
        let all = ["floor_say", "floor_freeze"];
        m.both("old", &all, &["rulebook_for"], "");
        m.program("old", "review-desk", "desk-", "Desk", &["review_find"]);
        std::fs::remove_dir_all(m.at("old.app/Contents/Resources")).unwrap();
        m.place("old");
        m.write("desk-on-start", r#"touch "$HOME/desk-started""#);
        let mut s = m.connect_all();
        s.hello();
        assert_eq!(s.tools(), ["floor_say", "rulebook_for"]);
        let id = s.call_to("review_find");
        assert!(s.text(id).starts_with("NO: "));
        assert!(!m.at("desk-started").exists());
    }

    #[test]
    fn opening_during_an_update_takes_no_time_when_the_lists_are_kept() {
        let m = with_both();
        m.connect_all().open();
        soon("both lists are kept", || {
            ["floor", "rulebook"]
                .iter()
                .all(|t| m.at(&format!(".millryte/mcp/{t}.json")).exists())
        });
        m.says("ready", 1, true);
        let mut s = m.connect_all();
        let start = Instant::now();
        assert_eq!(s.hello()["instructions"], "Floor both\n\nRules both");
        assert_eq!(s.tools(), ["floor_say", "rulebook_for"]);
        assert!(start.elapsed() < patience() / 9);
    }

    #[test]
    fn any_other_word_after_millryte_runs_the_apps_own_command_and_waits_for_nothing() {
        let m = Mac::new();
        let own = m.at("one.app/Contents/Helpers/millryte");
        std::fs::write(&own, "#!/bin/sh\necho \"$* [$MILLRYTE_LOCK_FD]\"\n").unwrap();
        std::fs::set_permissions(&own, PermissionsExt::from_mode(0o755)).unwrap();
        m.says("ready", 1, true);
        let lock = Lock::open(&m.at(".millryte")).unwrap();
        let _alone = lock.try_alone().unwrap();
        for args in [vec!["status", "--json"], vec!["mcp", "--help"], vec![]] {
            let mut c = Command::new(m.at("bin/millryte"));
            let c = c.args(&args).env("HOME", m.0.path());
            let start = Instant::now();
            let out = c.env("MILLRYTE_LOCK_FD", "3").output().unwrap();
            assert!(start.elapsed() < patience() / 2);
            let said = String::from_utf8(out.stdout).unwrap();
            assert_eq!(said, format!("{} []\n", args.join(" ")));
        }
    }
}

/// One line of the list: a tool with every argument that its schema takes, also inside others, and with the values of one that
/// takes only certain ones. `.*` after one that takes anything.
fn line(tool: &Value) -> String {
    const KNOWN: &str =
        " type description properties required items enum additionalProperties minimum maximum ";
    fn inside(schema: &Value, before: &str, all: &mut Vec<String>) {
        for word in schema.as_object().expect("a schema").keys() {
            // It could let more in than this sees.
            assert!(KNOWN.contains(&format!(" {word} ")), "{before}: {word}");
        }
        let kind = schema["type"].as_str();
        let kind = kind.unwrap_or_else(|| panic!("{before}: one type, and not {}", schema["type"]));
        if let Some(values) = schema["enum"].as_array() {
            let values = values.iter().map(|v| v.as_str().expect("text"));
            let values: Vec<_> = values.collect();
            assert!(!values.concat().contains([' ', '|', '=']), "{before}");
            all.push(format!("{before}={}", values.join("|")));
        } else if !before.is_empty() && !before.ends_with("[]") {
            all.push(before.into());
        }
        match kind {
            "array" => inside(&schema["items"], &format!("{before}[]"), all),
            "object" => {
                let dot = if before.is_empty() { "" } else { "." };
                if schema["additionalProperties"] != false {
                    all.push(format!("{before}{dot}*"));
                }
                for (name, s) in schema["properties"].as_object().into_iter().flatten() {
                    inside(s, &format!("{before}{dot}{name}"), all);
                }
            }
            "string" | "integer" | "number" | "boolean" => {}
            other => panic!("{before}: {other}"),
        }
    }
    let mut all = vec![];
    inside(&tool["inputSchema"], "", &mut all);
    all.sort();
    all.insert(0, tool["name"].as_str().unwrap().into());
    all.join(" ")
}

#[test]
fn a_line_of_the_list_shows_every_argument() {
    let with = |properties: Value| {
        line(
            &json!({ "name": "shop_add", "inputSchema": { "type": "object", "additionalProperties": false, "properties": properties } }),
        )
    };
    let all = with(json!({
        "note": { "type": "string" },
        "size": { "type": "string", "enum": ["small", "large"] },
        "answer": { "type": "object" },
        "tags": { "type": "array", "items": { "type": "string", "enum": ["new", "old"] } },
        "items": { "type": "array", "items": { "type": "object", "additionalProperties": false, "properties": {
            "price": { "type": "integer" } } } },
    }));
    assert_eq!(
        all,
        "shop_add answer answer.* items items[].price note size=small|large tags tags[]=new|old"
    );
    // What could let anything in is refused, and not taken for an ordinary argument.
    for unclear in [
        json!({ "type": ["object", "null"] }),
        json!({}),
        json!({ "type": "array" }),
        json!({ "type": "string", "pattern": "a" }),
    ] {
        let of = json!({ "note": unclear });
        let said = std::panic::catch_unwind(|| with(of.clone()));
        assert!(said.is_err(), "{of}");
    }
}

/// A line of the list as the tool itself shows it, and the arguments in it that name a file or a folder. The tool's schema cannot say that.
fn marks(line: &str) -> (String, Vec<String>) {
    let mut paths = vec![];
    let plain = line.split(' ').map(|part| match part.split_once('=') {
        Some((name, sign)) if sign.starts_with(['<', '>']) => {
            paths.push(part.to_owned());
            name
        }
        _ => part,
    });
    let plain: Vec<_> = plain.collect();
    (plain.join(" "), paths)
}

/// A lost mark would pass every other test, and a call from another Mac could then name a file on this one. A new argument that takes a
/// path belongs here and on the list.
#[test]
fn the_list_marks_each_argument_that_names_a_file() {
    let list = include_str!("../resources/agent-tools.txt");
    let lines = list.lines().filter(|l| !l.starts_with('#'));
    let all: Vec<String> = lines
        .flat_map(|l| {
            let tool = l.split(' ').next().unwrap_or_default().to_owned();
            marks(l).1.into_iter().map(move |p| format!("{tool} {p}"))
        })
        .collect();
    let want = [
        "drafting_add figures[].png=<",
        "drafting_export repo=>docs/desk/*",
        "drafting_export verify=<*",
    ];
    assert_eq!(all, want);
}

/// The folder is from scripts/real-tools.sh. Made-up homes, and no store of the user's.
#[test]
#[ignore = "needs the real tools, see docs/app.md"]
fn real_tools_offer_what_is_on_the_list_and_nothing_else() {
    let real = PathBuf::from(std::env::var_os("MILLRYTE_TEST_REAL").expect("the folder"));
    let list = include_str!("../resources/agent-tools.txt");
    let mut left: Vec<&str> = list
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    let mut introductions = vec![];
    for (tool, begins) in [
        ("floor", "floor_"),
        ("rulebook", "rulebook_"),
        ("drafting-desk", "drafting_"),
        ("review-desk", "review_"),
    ] {
        let (ours, others): (Vec<_>, _) = left.into_iter().partition(|l| l.starts_with(begins));
        left = others;
        if ours.is_empty() {
            continue;
        }
        let home = tempfile::tempdir().unwrap();
        let mut c = Command::new(real.join("old").join(tool));
        c.arg("mcp").env_clear().env("HOME", home.path());
        c.env("MILLRYTE_SAFE_MODE", "1").current_dir(home.path());
        for t in ["FLOOR", "RULEBOOK", "DRAFTING_DESK", "REVIEW_DESK"] {
            c.env(format!("{t}_DB"), home.path().join(format!("{t}.db")));
        }
        let mut s = Session::new(c);
        let hello = s.hello();
        introductions.push(hello["instructions"].as_str().unwrap().to_owned());
        let id = s.ask("tools/list", json!({}));
        let answer = s.answer(id);
        assert!(answer["nextCursor"].is_null(), "{tool}: all in one answer");
        let tools = answer["tools"].as_array().unwrap();
        let offered: Vec<String> = tools.iter().map(line).collect();
        let ours: Vec<String> = ours.into_iter().map(|l| marks(l).0).collect();
        assert_eq!(offered, ours, "{tool}");
        for t in tools {
            // Codex shortens what is longer.
            let long = t["inputSchema"].to_string().len();
            assert!(long < 5000, "{}: {long} bytes", t["name"]);
        }
    }
    assert!(left.is_empty(), "no tool's: {left:?}");
    // Claude Code cuts what is longer.
    let long = introductions.join("\n\n").chars().count();
    assert!(long < 4096, "{long} characters");
}
