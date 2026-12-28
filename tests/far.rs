//! A command and an agent's connection on a joined Mac: docs/mac-agreement.md. Both Macs are folders here. The launcher, what passes its
//! calls on and what answers them are the real ones. The link between them is a pair of sockets that a test can break at any byte.

mod budget;

use budget::Budget;
use millryte::across::calls::Calls;
use millryte::across::check::{Approved, Code, Mac as Of, Refused};
use millryte::across::link::{Answers, Road, Socket, Stream};
use millryte::across::pass;
use millryte::across::run::{Runner, Tool};
use millryte::across::serve::Records;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::symlink;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const LAPTOP: &str = "3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a";
const TOWER: &str = "c01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01d";
const LONG: Duration = Duration::from_secs(40);
/// How long the launcher tries anything in these tests.
const PATIENCE: Duration = Duration::from_secs(3);

struct Macs;
impl Approved for Macs {
    fn while_approved<T>(&self, id: &str, f: impl FnOnce(&Of) -> T) -> Option<T> {
        let mac = Of {
            name: "Laptop".into(),
            sign_off: false,
        };
        (id == LAPTOP).then(|| f(&mac))
    }
}

/// The link. It answers as the real one: at once, with a stream or with why there is none.
struct Link {
    records: Arc<dyn Answers>,
    down: AtomicBool,
    connection: AtomicU64,
    streams: Mutex<Vec<UnixStream>>,
    /// How often a stream was asked for, also while there is no link.
    opened: AtomicU64,
    /// Of the next answer only so many bytes arrive.
    cut_after: Mutex<Option<usize>>,
    /// All that was said to the other Mac.
    said: Arc<Mutex<Vec<u8>>>,
    /// The next stream breaks before anything of it arrives.
    loses_next: AtomicBool,
}

struct Cut(Socket<UnixStream>, Option<usize>, Arc<Mutex<Vec<u8>>>);

impl Read for Cut {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        let Some(left) = &mut self.1 else {
            return self.0.read(to);
        };
        let most = to.len().min(*left);
        if most == 0 {
            // Not before there is one. Whoever asks for the number sooner can overtake the call, which then never runs.
            let _ = self.0.read(&mut [0]);
            return Ok(0);
        }
        let n = self.0.read(&mut to[..most])?;
        *left -= n;
        Ok(n)
    }
}

impl Write for Cut {
    fn write(&mut self, all: &[u8]) -> std::io::Result<usize> {
        let n = self.0.write(all)?;
        self.2.lock().unwrap().extend(&all[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Stream for Cut {
    fn finish(&mut self) -> std::io::Result<()> {
        self.0.finish()
    }
    fn limit(&mut self, limit: Option<Duration>) -> std::io::Result<()> {
        self.0.limit(limit)
    }
}

impl Road for Link {
    fn open(&self) -> Result<Box<dyn Stream>, Refused> {
        self.opened.fetch_add(1, SeqCst);
        if self.down.load(SeqCst) {
            return Err(Refused::new(Code::Unavailable, "Tower cannot be reached"));
        }
        let (ours, theirs) = UnixStream::pair().unwrap();
        if self.loses_next.swap(false, SeqCst) {
            // What is written goes nowhere.
            std::thread::spawn(move || {
                let _ = Socket(theirs).read_to_end(&mut vec![]);
            });
            return Ok(Box::new(Cut(Socket(ours), Some(0), self.said.clone())));
        }
        let copy = theirs.try_clone().unwrap();
        self.streams.lock().unwrap().push(copy);
        let (records, n) = (self.records.clone(), self.connection.load(SeqCst));
        std::thread::spawn(move || records.serve(LAPTOP, n, Box::new(Socket(theirs))));
        let cut = self.cut_after.lock().unwrap().take();
        Ok(Box::new(Cut(Socket(ours), cut, self.said.clone())))
    }
}

impl Link {
    /// The numbers in the lines of this kind.
    fn numbers(&self, kind: &str) -> Vec<String> {
        let said = String::from_utf8(self.said.lock().unwrap().clone()).unwrap();
        let lines = said
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap());
        let numbers = lines.filter_map(|l| Some(l[kind]["number"].as_str()?.to_string()));
        numbers.collect()
    }

    fn cut(&self) {
        self.down.store(true, SeqCst);
        self.records.broke(self.connection.load(SeqCst));
        for s in self.streams.lock().unwrap().drain(..) {
            // Not `Both`: macOS refuses that once the other side has said everything, and then nothing breaks. One that has ended
            // already refuses this, too.
            let _ = s.shutdown(std::net::Shutdown::Write);
        }
    }

    /// Broken for a moment, and whoever used it has noticed.
    #[track_caller]
    fn breaks(&self) {
        let before = self.opened.load(SeqCst);
        self.cut();
        let start = Instant::now();
        while self.opened.load(SeqCst) == before {
            assert!(start.elapsed() < LONG, "nobody noticed the break");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn up(&self) {
        let n = self.connection.fetch_add(1, SeqCst) + 1;
        self.records.connected(n);
        self.down.store(false, SeqCst);
    }
}

struct Two {
    /// The joined Mac: its HOME.
    here: tempfile::TempDir,
    /// The other one: its folder of Millryte, and the place of its Floor.
    there: tempfile::TempDir,
    link: Arc<Link>,
    _budget: Budget,
}

fn joined() -> Value {
    json!({ "format": 1, "role": "joined", "id": LAPTOP, "name": "Laptop",
        "records": { "id": TOWER, "name": "Tower", "host": "tower.local" }, "macs": [] })
}

impl Two {
    /// Without the app on the joined Mac.
    fn alone() -> Two {
        let here = tempfile::tempdir_in(budget::short()).unwrap();
        let there = tempfile::tempdir_in(budget::short()).unwrap();
        let at = |p: &str| here.path().join(p);
        for d in [".millryte", "bin", "M.app/Contents/Helpers", "work"] {
            std::fs::create_dir_all(at(d)).unwrap();
        }
        std::fs::copy(env!("CARGO_BIN_EXE_launcher"), at(".millryte/launcher")).unwrap();
        // macOS checks a new program at its first start, which can take longer than a test waits.
        let first = Command::new(at(".millryte/launcher")).output().unwrap();
        assert_eq!(first.status.code(), Some(64));
        symlink(at("M.app"), at(".millryte/app")).unwrap();
        for t in ["drafting-desk", "review-desk", "floor", "rulebook"] {
            // The tool of this Mac. It leaves a mark, and only help may ever start it.
            symlink("/usr/bin/env", at("M.app/Contents/Helpers").join(t)).unwrap();
            symlink(at(".millryte/launcher"), at("bin").join(t)).unwrap();
        }
        symlink(at(".millryte/launcher"), at("bin/millryte")).unwrap();
        std::fs::write(at(".millryte/mac.json"), joined().to_string()).unwrap();

        let program = there.path().join("floor");
        let tool = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/far/tool.sh");
        symlink(tool, &program).unwrap();
        let place = there.path().to_str().unwrap().to_string();
        let tool = Tool {
            program,
            env: [("PLACE".into(), place)].into(),
        };
        let home = there.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let calls = Arc::new(Calls::open(&home).unwrap());
        let runner = Runner::new(home, [("floor".into(), tool)].into(), calls);
        let records = Records::new(runner, Macs, TOWER.into());
        let records: Arc<dyn Answers> = Arc::new(records);
        records.connected(1);
        let link = Link {
            records,
            down: false.into(),
            connection: 1.into(),
            streams: Mutex::default(),
            opened: 0.into(),
            cut_after: Mutex::default(),
            said: Arc::default(),
            loses_next: false.into(),
        };
        Two {
            here,
            there,
            link: Arc::new(link),
            _budget: Budget::take(4),
        }
    }

    fn new() -> Two {
        let t = Two::alone();
        t.opens_the_app();
        t
    }

    fn opens_the_app(&self) {
        let home = self.at(".millryte");
        pass::serve(&home, Arc::new(pass::hello), self.link.clone()).unwrap();
    }

    fn at(&self, p: &str) -> PathBuf {
        self.here.path().join(p)
    }

    fn command(&self, name: &str, args: &[&str]) -> Command {
        let mut c = Command::new(self.at("bin").join(name));
        c.args(args)
            .env_clear()
            .env("HOME", self.here.path())
            .env("PATH", "/usr/bin:/bin")
            // For the tool of this Mac, where a test puts the other one's in its place.
            .env("PLACE", self.there.path())
            .env("LAUNCHER_PATIENCE_MS", PATIENCE.as_millis().to_string())
            .env("CLAUDE_CODE_SESSION_ID", "one")
            .current_dir(self.at("work"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }

    fn floor(&self, args: &[&str]) -> Said {
        said(self.command("floor", args).spawn().unwrap())
    }

    /// `floor say`, which does this on the other Mac.
    fn say(&self, does: &str) -> Said {
        self.floor(&["say", does])
    }

    fn begins(&self, args: &[&str]) -> Child {
        self.command("floor", args).spawn().unwrap()
    }

    fn writes(&self, name: &str, text: &str) {
        let part = self.there.path().join("part");
        std::fs::write(&part, text).unwrap();
        std::fs::rename(part, self.there.path().join(name)).unwrap();
    }

    fn reads(&self, name: &str) -> String {
        std::fs::read_to_string(self.there.path().join(name)).unwrap_or_default()
    }

    /// Of commands. A list and an agent tool take a server.
    fn starts(&self) -> usize {
        self.reads("starts").lines().count()
    }

    fn caller(&self) -> Value {
        serde_json::from_str(&self.reads("caller")).unwrap()
    }

    #[track_caller]
    fn until(&self, name: &str) {
        let start = Instant::now();
        while !self.there.path().join(name).exists() {
            assert!(start.elapsed() < LONG, "no {name}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The numbers of the other Mac are whole only from its start on, and an age is rounded up.
    fn some_time_later(&self) {
        std::thread::sleep(Duration::from_millis(2500));
    }
}

#[derive(Debug, PartialEq)]
struct Said {
    code: Option<i32>,
    out: String,
    err: String,
}

/// Its end. One that hangs is killed, and the test fails.
#[track_caller]
fn said(c: Child) -> Said {
    let id = c.id() as i32;
    let (tx, done) = channel();
    std::thread::spawn(move || tx.send(c.wait_with_output()));
    let o: Output = match done.recv_timeout(LONG) {
        Ok(o) => o.unwrap(),
        Err(_) => {
            unsafe { libc::kill(id, libc::SIGKILL) };
            panic!("it hangs");
        }
    };
    Said {
        code: o.status.code(),
        out: String::from_utf8_lossy(&o.stdout).into(),
        err: String::from_utf8_lossy(&o.stderr).into(),
    }
}

impl Said {
    #[track_caller]
    fn is(&self, code: i32, says: &[&str]) {
        assert_eq!(self.code, Some(code), "{self:?}");
        for s in says {
            assert!(self.err.contains(s), "no {s:?} in {self:?}");
        }
        assert_eq!(self.err.lines().count(), 1, "{self:?}");
    }
}

#[test]
fn a_command_runs_on_the_other_mac_as_if_it_was_this_one() {
    let t = Two::new();
    let s = t.say("echo out; printf 'no line end'; echo e >&2; exit 3");
    let want = Said {
        code: Some(3),
        out: "out\nno line end".into(),
        err: "e\n".into(),
    };
    assert_eq!(s, want);
    assert_eq!(t.starts(), 1);
    let c = t.caller();
    assert_eq!(c["mac"], LAPTOP);
    assert_eq!(c["mac_name"], "Laptop");
    assert_eq!((&c["here"], &c["session"]), (&json!(false), &json!("one")));

    // The words are made anew there: options with their value, and then all others.
    let args = ["--json", "say", "echo hi", "--topic", "a b", "--lesson"];
    assert_eq!(t.floor(&args).out, "hi\n");
    assert_eq!(
        t.reads("words"),
        "say --json --topic=a b --lesson -- echo hi\n"
    );
    // What looks like an option after `--` is a text.
    t.floor(&["say", "--", "--help"]);
    assert_eq!(t.reads("words"), "say -- --help\n");
}

#[test]
fn an_agent_in_allele_is_known_by_its_folder() {
    let t = Two::new();
    let at = t.at("u/.allele/sessions/bakery/9f2c1a7b/deep/er");
    std::fs::create_dir_all(&at).unwrap();
    let mut c = t.command("floor", &["say", ":"]);
    c.current_dir(at).env("FLOOR_AGENT", "ann");
    c.env("ALLELE_SESSION_ID", "two");
    // A claim about the Mac is not even read.
    c.env("MILLRYTE_CALLER", r#"{"format":1,"mac":"me"}"#);
    said(c.spawn().unwrap());
    let c = t.caller();
    assert_eq!(c["mac"], LAPTOP);
    assert_eq!(
        (&c["project"], &c["workspace"]),
        (&json!("bakery"), &json!("9f2c1a7b"))
    );
    assert_eq!(
        (&c["session"], &c["agent"]["floor"]),
        (&json!("two"), &json!("ann"))
    );
}

#[test]
fn what_is_not_on_the_list_is_refused_and_help_is_given_here() {
    let t = Two::new();
    t.floor(&["serve"])
        .is(77, &["`floor serve`", "Nothing was done."]);
    t.floor(&["who", "--secret"]).is(77, &["--secret"]);
    t.floor(&["topics", "--project"])
        .is(64, &["--project", "needs a value"]);
    let s = t.floor(&["serve", "--json"]);
    let error: Value = serde_json::from_str(&s.out).unwrap();
    assert!(error["error"].as_str().unwrap().contains("floor serve"));
    assert_eq!(t.starts(), 0);

    // These open no store. The tool of this Mac is `env`, which refuses such an argument with its own words.
    for (tool, args) in [
        ("floor", &["--help"] as &[&str]),
        ("floor", &["say", "-h"]),
        ("floor", &["help", "say"]),
        ("floor", &["--version"]),
        ("drafting-desk", &["sheet"]),
    ] {
        let s = said(t.command(tool, args).spawn().unwrap());
        assert!(
            !s.err.contains("Tower") && s.code != Some(77),
            "{args:?} {s:?}"
        );
    }
    // Without any word it shows what it was started with. It is the tool itself, and not what the other Mac says.
    assert!(t.floor(&[]).out.contains("MILLRYTE_LOCK_FD="));
    assert_eq!(t.starts(), 0);
}

#[test]
fn while_the_other_mac_is_away_every_command_says_so_and_does_nothing() {
    let t = Two::new();
    t.link.cut();
    let start = Instant::now();
    t.say("touch done")
        .is(69, &["Tower cannot be reached", "Nothing was done."]);
    assert!(start.elapsed() < PATIENCE, "it is known at once");
    // Also one that this Mac's own list does not have.
    t.floor(&["who", "--secret"])
        .is(69, &["Tower cannot be reached"]);
    assert_eq!(t.starts(), 0);
    t.link.up();
    assert_eq!(t.say("echo ok").out, "ok\n");
}

#[test]
fn without_the_app_on_this_mac_it_says_what_to_do_and_waits_for_one_that_is_starting() {
    let t = Two::alone();
    t.say("touch done").is(69, &["Tower", "Open Millryte."]);
    let c = t.begins(&["say", "echo ok"]);
    std::thread::sleep(Duration::from_millis(500));
    t.opens_the_app();
    assert_eq!(said(c).out, "ok\n");
    assert_eq!(t.starts(), 1);
}

#[test]
fn an_answer_that_is_cut_anywhere_is_asked_for_again_and_the_command_runs_once() {
    let t = Two::new();
    // In the line, at its end, in the first output, between the two, and just before the end.
    let whole = |n: usize| {
        let line = json!({ "answer": { "number": "0".repeat(32), "state": "ended", "exit": 7, "stdout": 6, "stderr": 4, "files": [] } });
        line.to_string().len() + 1 + n
    };
    for (i, cut) in [
        0,
        1,
        40,
        whole(0) - 1,
        whole(0),
        whole(3),
        whole(6),
        whole(9),
    ]
    .into_iter()
    .enumerate()
    {
        *t.link.cut_after.lock().unwrap() = Some(cut);
        let s = t.say("echo 12345; echo err >&2; exit 7");
        let want = Said {
            code: Some(7),
            out: "12345\n".into(),
            err: "err\n".into(),
        };
        assert_eq!(s, want, "cut after {cut}");
        assert_eq!(t.starts(), i + 1);
    }
}

#[test]
fn a_break_while_a_command_runs_ends_nothing() {
    let t = Two::new();
    let does =
        "touch began; while [ ! -e go ]; do kill -0 $PPID || exit 1; sleep 0.02; done; echo done";
    let c = t.begins(&["say", does]);
    t.until("began");
    t.link.breaks();
    t.link.up();
    t.writes("go", "");
    assert_eq!(said(c).out, "done\n");
    assert_eq!(t.starts(), 1);
}

#[test]
fn if_the_link_stays_away_nobody_knows_and_later_the_number_tells() {
    let t = Two::new();
    let does = "touch began; while [ ! -e go ]; do kill -0 $PPID || exit 1; sleep 0.02; done; echo done; exit 5";
    let c = t.begins(&["say", does]);
    t.until("began");
    t.link.cut();
    let s = said(c);
    s.is(
        76,
        &[
            "The link to Tower broke.",
            "may have been done",
            "floor search",
        ],
    );
    let (_, after) = s.err.split_once("millryte call ").unwrap();
    let number = &after[..32];
    let look = || said(t.command("millryte", &["call", number]).spawn().unwrap());
    look().is(69, &["Tower cannot be reached"]);
    t.link.up();
    look().is(76, &["still running"]);
    t.writes("go", "");
    let start = Instant::now();
    while look().code != Some(5) {
        assert!(start.elapsed() < LONG);
    }
    assert_eq!(look().out, "done\n");
    assert_eq!(t.starts(), 1);
    let wrong = t.command("millryte", &["call", "12"]).spawn().unwrap();
    said(wrong).is(64, &["no number"]);
}

#[test]
fn a_call_that_never_arrived_is_said_to_have_done_nothing() {
    let t = Two::new();
    t.some_time_later();
    t.link.loses_next.store(true, SeqCst);
    t.say("touch done")
        .is(75, &["broke before the call arrived", "Nothing was done."]);
    assert_eq!(t.starts(), 0);
}

#[test]
fn a_command_that_waits_survives_a_short_break_and_ends_after_a_long_one() {
    let t = Two::new();
    t.writes(
        "inbox",
        "touch waits; while [ ! -e news ]; do kill -0 $PPID || exit 1; sleep 0.02; done; cat news",
    );
    let c = t.begins(&["inbox", "--wait"]);
    t.until("waits");
    t.link.breaks();
    t.writes("news", "hello\n");
    t.link.up();
    assert_eq!(said(c).out, "hello\n");
    assert_eq!(t.starts(), 1);

    std::fs::remove_file(t.there.path().join("news")).unwrap();
    std::fs::remove_file(t.there.path().join("waits")).unwrap();
    let c = t.begins(&["inbox", "--wait"]);
    t.until("waits");
    t.link.cut();
    said(c).is(75, &["Tower could not be reached", "Start this again"]);
    t.writes("news", "");
}

#[test]
fn the_other_mac_hears_that_an_inbox_arrived_and_only_then() {
    let t = Two::new();
    t.writes("inbox", "echo news");
    assert_eq!(t.floor(&["inbox"]).out, "news\n");
    let calls = t.link.numbers("call");
    assert_eq!((calls.len(), t.link.numbers("got")), (1, calls));
    // Nobody needs to know that of a command that marks nothing as read, nor if its output went nowhere.
    t.floor(&["who"]);
    let mut c = t.command("floor", &["inbox"]);
    let (reads, writes) = std::io::pipe().unwrap();
    drop(reads);
    c.stdout(writes);
    said(c.spawn().unwrap());
    assert_eq!(t.link.numbers("call").len(), 3);
    assert_eq!(t.link.numbers("got").len(), 1);
}

#[test]
fn an_unreadable_role_is_never_taken_for_normal() {
    let t = Two::new();
    let mut newer = joined();
    newer["format"] = json!(2);
    let mut other = joined();
    other["role"] = json!("something");
    let mut nowhere = joined();
    nowhere["records"] = Value::Null;
    for bad in [
        "",
        "{",
        &newer.to_string(),
        &other.to_string(),
        &nowhere.to_string(),
    ] {
        std::fs::write(t.at(".millryte/mac.json"), bad).unwrap();
        t.say("touch done")
            .is(78, &["mac.json", "Nothing was done."]);
    }
    assert_eq!(t.starts(), 0);
}

#[test]
fn a_joined_mac_opens_no_store_of_its_own_but_for_a_copy() {
    let t = Two::new();
    let mut c = t.command("floor", &["who"]);
    c.env("FLOOR_DB", "/nowhere/floor.db");
    said(c.spawn().unwrap()).is(78, &["FLOOR_DB", "Tower"]);
    let mut c = t.command("floor", &[]);
    c.env("FLOOR_DB", "/nowhere/copy.db");
    c.env("MILLRYTE_SAFE_MODE", "1");
    let s = said(c.spawn().unwrap());
    assert!(s.out.contains("FLOOR_DB=/nowhere/copy.db"), "{s:?}");
    assert!(!s.out.contains("MILLRYTE_CALLER"), "{s:?}");
    assert_eq!(t.starts(), 0);
}

/// What `env`, the tool of this Mac, says about who calls.
fn caller_here(t: &Two, given: Option<&str>) -> Option<Value> {
    let mut c = t.command("floor", &[]);
    if let Some(given) = given {
        c.env("MILLRYTE_CALLER", given);
    }
    let s = said(c.spawn().unwrap());
    assert_eq!(s.code, Some(0), "{s:?}");
    let mut all = s.out.lines();
    let of = all.find_map(|l| l.strip_prefix("MILLRYTE_CALLER="))?;
    Some(serde_json::from_str(of).unwrap())
}

#[test]
fn the_mac_with_the_records_says_who_calls_and_a_mac_alone_says_nothing() {
    let t = Two::alone();
    let records =
        json!({ "format": 1, "role": "records", "id": TOWER, "name": "Tower", "macs": [] });
    std::fs::write(t.at(".millryte/mac.json"), records.to_string()).unwrap();
    let want = json!({ "format": 1, "mac": TOWER, "mac_name": "Tower", "here": true, "project": null, "workspace": null,
        "session": "one", "agent": { "floor": null, "rulebook": null }, "sign_off": true, "call": null, "lost": [] });
    assert_eq!(caller_here(&t, None), Some(want.clone()));
    assert_eq!(caller_here(&t, Some(r#"{"mac":"another"}"#)), Some(want));
    // A folder that only looks like a session, and a name that a tool would refuse, take nothing away from a command.
    let odd = t.at("u/.allele/sessions/bakery/old");
    std::fs::create_dir_all(&odd).unwrap();
    let mut c = t.command("floor", &[]);
    c.current_dir(odd).env("FLOOR_AGENT", "a\nb");
    let out = said(c.spawn().unwrap()).out;
    let of = out.lines().find_map(|l| l.strip_prefix("MILLRYTE_CALLER="));
    let caller: Value = serde_json::from_str(of.unwrap()).unwrap();
    assert_eq!(
        (&caller["workspace"], &caller["project"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(
        (&caller["agent"]["floor"], &caller["sign_off"]),
        (&Value::Null, &json!(true))
    );

    std::fs::remove_file(t.at(".millryte/mac.json")).unwrap();
    assert_eq!(caller_here(&t, None), None);
    assert_eq!(caller_here(&t, Some(r#"{"mac":"another"}"#)), None);
}

#[test]
fn a_program_that_does_not_fit_the_app_says_so() {
    let t = Two::alone();
    let app = UnixListener::bind(t.at(".millryte/calls.sock")).unwrap();
    std::thread::spawn(move || {
        for c in app.incoming() {
            let mut c = c.unwrap();
            let _ = c.write_all(b"{\"hello\":{\"link\":9,\"oldest\":9,\"millryte\":\"9.0.0\"}}\n");
            let _ = c.shutdown(std::net::Shutdown::Write);
            let _ = Socket(c).read_to_end(&mut vec![]);
        }
    });
    t.say("touch done")
        .is(78, &["Open a new session", "Nothing was done."]);
}

#[test]
fn the_list_of_the_other_mac_counts() {
    let t = Two::new();
    let kept = t.at(".millryte/mcp/commands.json");
    // As it was sent by an older one, which did not have `say` yet.
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    let old = json!({ "format": 1, "mac": TOWER, "commands": "read floor who --project=\n" });
    std::fs::write(&kept, old.to_string()).unwrap();
    let said = t.say("echo ok");
    assert_eq!(said.out, "ok\n", "{said:?}");
    let now: Value = serde_json::from_slice(&std::fs::read(&kept).unwrap()).unwrap();
    assert!(now["commands"]
        .as_str()
        .unwrap()
        .contains("floor say <BODY>"));
    // That of another Mac is none.
    let other = json!({ "format": 1, "mac": LAPTOP, "commands": "here floor say <BODY>\n" });
    std::fs::write(&kept, other.to_string()).unwrap();
    let said = t.say("echo ok");
    assert_eq!(said.out, "ok\n", "{said:?}");
}

/// An agent's connection.
struct Session {
    process: Child,
    to: std::process::ChildStdin,
    from: Receiver<Value>,
    id: u64,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Session {
    fn new(t: &Two, name: &str) -> Session {
        // The first list takes the other Mac a start of its tool, which can be longer than the ninth of its patience that a session gets
        // here for its own start. Once it is known there, it is there at once.
        if !t.link.down.load(SeqCst) {
            let mut list = t.link.open().unwrap();
            list.write_all(b"{\"list\":{}}\n").unwrap();
            list.finish().unwrap();
            let mut all = String::new();
            list.read_to_string(&mut all).unwrap();
        }
        let mut c = t.command(name, &["mcp"]);
        c.env("LAUNCHER_PATIENCE_MS", "5400");
        let mut process = c
            .stdin(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let out = BufReader::new(process.stdout.take().unwrap());
        let (tx, from) = channel();
        std::thread::spawn(move || {
            for line in out.lines().map_while(Result::ok) {
                let _ = tx.send(serde_json::from_str(&line).unwrap());
            }
        });
        Session {
            to: process.stdin.take().unwrap(),
            process,
            from,
            id: 0,
        }
    }

    fn send(&mut self, m: Value) {
        self.to.write_all(format!("{m}\n").as_bytes()).unwrap();
    }

    fn ask(&mut self, method: &str, params: Value) -> u64 {
        self.id += 1;
        let id = self.id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    #[track_caller]
    fn answer(&self, id: u64) -> Value {
        let m = self.from.recv_timeout(LONG).expect("an answer");
        assert_eq!(m["id"], id, "{m}");
        m["result"].clone()
    }

    fn call(&mut self, tool: &str, arguments: Value) -> u64 {
        self.ask(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        )
    }

    /// With a "NO: " if it did not work.
    #[track_caller]
    fn text(&self, id: u64) -> String {
        let r = self.answer(id);
        let text = r["content"][0]["text"].as_str().unwrap_or_default();
        format!("{}{text}", if r["isError"] == true { "NO: " } else { "" })
    }

    #[track_caller]
    fn open(&mut self) -> (Value, Vec<String>) {
        let id = self.ask(
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": {} }),
        );
        let hello = self.answer(id);
        self.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        let id = self.ask("tools/list", json!({}));
        let list = self.answer(id);
        let tools = list["tools"].as_array().unwrap().iter();
        let names = tools.map(|t| t["name"].as_str().unwrap().into());
        (hello, names.collect())
    }
}

#[test]
fn an_agent_tool_runs_on_the_other_mac() {
    let t = Two::new();
    t.writes("call", "TEXT=hi");
    let mut s = Session::new(&t, "floor");
    let (hello, tools) = s.open();
    assert_eq!(hello["instructions"], "from there");
    assert_eq!(hello["protocolVersion"], "2025-06-18");
    assert_eq!(
        tools,
        ["floor_say", "floor_inbox"],
        "and not what agents may not use"
    );
    let id = s.call("floor_say", json!({ "body": "x" }));
    assert_eq!(s.text(id), "hi");
    assert_eq!(t.caller()["mac"], LAPTOP);
    let id = s.call("floor_secret", json!({}));
    assert!(s
        .text(id)
        .starts_with("NO: Millryte has no tool floor_secret"));

    // What it was given arrived, and the other Mac hears so.
    let id = s.call("floor_inbox", json!({}));
    assert_eq!(s.text(id), "hi");
    let start = Instant::now();
    while t.link.numbers("got").is_empty() {
        assert!(start.elapsed() < LONG, "the other Mac did not hear of it");
        std::thread::sleep(Duration::from_millis(5));
    }
    let calls = t.link.numbers("call");
    assert_eq!(t.link.numbers("got"), calls[calls.len() - 1..]);
}

#[test]
fn a_session_keeps_its_tools_while_the_other_mac_is_away() {
    let t = Two::new();
    t.writes("call", "TEXT=hi");
    let all = Session::new(&t, "millryte").open();
    assert_eq!(all.1, ["floor_say", "floor_inbox"]);
    t.link.cut();
    let calls = || t.reads("calls").lines().count();
    assert_eq!(calls(), 0);
    let mut s = Session::new(&t, "millryte");
    assert_eq!(s.open().1, all.1, "as the last one had them");
    let id = s.call("floor_say", json!({ "body": "x" }));
    let no = s.text(id);
    assert!(
        no.starts_with("NO: ") && no.contains("Tower") && no.contains("Nothing was done"),
        "{no}"
    );
    assert_eq!(calls(), 0);
    t.link.up();
    let id = s.call("floor_say", json!({ "body": "x" }));
    assert_eq!(s.text(id), "hi", "and goes on when it is back");
}

#[test]
fn an_agent_tool_is_never_run_twice_and_the_agent_hears_what_became_of_it() {
    let t = Two::new();
    t.writes(
        "call",
        "touch began; while [ ! -e go ]; do kill -0 $PPID || exit 1; sleep 0.02; done; TEXT=done; echo x >> ran",
    );
    let mut s = Session::new(&t, "floor");
    s.open();
    let id = s.call("floor_say", json!({ "body": "x" }));
    t.until("began");
    t.link.breaks();
    t.link.up();
    t.writes("go", "");
    assert_eq!(s.text(id), "done");

    std::fs::remove_file(t.there.path().join("go")).unwrap();
    std::fs::remove_file(t.there.path().join("began")).unwrap();
    let id = s.call("floor_say", json!({ "body": "x" }));
    t.until("began");
    t.link.cut();
    let no = s.text(id);
    assert!(
        no.starts_with("NO: ") && no.contains("may have been done") && no.contains("floor_search"),
        "{no}"
    );
    t.writes("go", "");
    t.link.up();
    let start = Instant::now();
    while t.reads("ran").lines().count() < 2 {
        assert!(start.elapsed() < LONG);
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(t.reads("ran").lines().count(), 2);
}

/// The messages that it took were not given to anybody, so the next look at the inbox gets them again.
#[test]
fn an_agent_that_gives_up_on_a_call_has_not_got_its_answer() {
    let t = Two::new();
    t.writes(
        "call",
        "touch began; while [ ! -e go ]; do kill -0 $PPID || exit 1; sleep 0.02; done; TEXT=done",
    );
    let mut s = Session::new(&t, "floor");
    s.open();
    let id = s.call("floor_inbox", json!({}));
    t.until("began");
    let opened = t.link.opened.load(SeqCst);
    s.send(json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id } }));
    let start = Instant::now();
    while t.link.opened.load(SeqCst) == opened {
        assert!(start.elapsed() < LONG, "the other Mac was not told");
        std::thread::sleep(Duration::from_millis(5));
    }
    t.writes("go", "");
    let id = s.call("floor_inbox", json!({}));
    assert_eq!(s.text(id), "done", "and the first one is not answered");
    assert_eq!(t.caller()["lost"].as_array().map(Vec::len), Some(1));
}

#[test]
fn an_agent_on_the_mac_with_the_records_is_served_there_and_named() {
    let t = Two::alone();
    let records =
        json!({ "format": 1, "role": "records", "id": TOWER, "name": "Tower", "macs": [] });
    std::fs::write(t.at(".millryte/mac.json"), records.to_string()).unwrap();
    // The tool of this Mac is the same script here, in the same place.
    let program = t.at("M.app/Contents/Helpers/floor");
    std::fs::remove_file(&program).unwrap();
    symlink(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/far/tool.sh"),
        program,
    )
    .unwrap();
    t.writes("call", "TEXT=hi");
    let mut s = Session::new(&t, "floor");
    s.open();
    let id = s.call("floor_say", json!({ "body": "x" }));
    assert_eq!(s.text(id), "hi");
    let c = t.caller();
    assert_eq!((&c["mac"], &c["here"]), (&json!(TOWER), &json!(true)));
    assert_eq!(
        (&c["sign_off"], &c["session"]),
        (&json!(true), &json!("one"))
    );
}

#[test]
fn nothing_is_left_behind_in_the_folder_of_a_mac_alone() {
    let t = Two::alone();
    std::fs::remove_file(t.at(".millryte/mac.json")).unwrap();
    assert_eq!(t.floor(&[]).code, Some(0));
    let names = |p: &Path| {
        let all = std::fs::read_dir(p).unwrap();
        let mut all: Vec<_> = all
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        all.sort();
        all
    };
    assert_eq!(names(&t.at(".millryte")), ["app", "launcher", "lock"]);
}
