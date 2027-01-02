//! A command and an agent's connection on a joined Mac: docs/mac-agreement.md. Both Macs are folders here. The launcher, what passes its
//! calls on and what answers them are the real ones. The link between them is a pair of sockets that a test can break at any byte.

mod budget;
mod disk;

use budget::Budget;
use millryte::across::asks::LINE;
use millryte::across::calls::{Became, Calls};
use millryte::across::check::{Approved, Code, Mac as Of, Refused};
use millryte::across::link::{Answers, Road, Socket, Stream};
use millryte::across::pass;
use millryte::across::run::{Runner, Tool};
use millryte::across::serve::Records;
use millryte::link::speaks::Between;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::symlink;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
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
    /// The commands that it says it has. It takes no call then.
    lists: Mutex<Option<String>>,
    records: Arc<dyn Answers>,
    down: AtomicBool,
    connection: AtomicU64,
    /// Those that are answered at the moment.
    streams: Arc<Mutex<Vec<(u64, UnixStream)>>>,
    /// How often a stream was asked for, also while there is no link.
    opened: AtomicU64,
    /// Of the next answer only so many bytes arrive.
    cut_after: Mutex<Option<usize>>,
    /// Of the next stream only so much is taken.
    takes: Mutex<Option<Stops>>,
    /// All lines that were said to the other Mac.
    said: Arc<Mutex<Vec<u8>>>,
    /// The next stream breaks before anything of it arrives.
    loses_next: AtomicBool,
}

/// Bytes until the end of what is taken, and what lets it go on. With nothing it breaks there.
type Stops = (usize, Option<Arc<AtomicBool>>);

struct Cut(
    Socket<UnixStream>,
    Option<usize>,
    /// The first line is written down here.
    Option<Arc<Mutex<Vec<u8>>>>,
    Option<Stops>,
);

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
        let mut all = all;
        if let Some((left, goes_on)) = &mut self.3 {
            if *left == 0 {
                let Some(goes_on) = goes_on else {
                    self.0 .0.shutdown(std::net::Shutdown::Both)?;
                    return Err(std::io::ErrorKind::BrokenPipe.into());
                };
                while !goes_on.load(SeqCst) {
                    // As on the link: once the other side has answered, it takes no more.
                    let (c, mut one) = (self.0 .0.as_raw_fd(), 0u8);
                    let peek = libc::MSG_PEEK | libc::MSG_DONTWAIT;
                    if unsafe { libc::recv(c, (&raw mut one).cast(), 1, peek) } >= 0 {
                        return Err(std::io::ErrorKind::BrokenPipe.into());
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                self.3 = None;
            } else {
                all = &all[..all.len().min(*left)];
                *left -= all.len();
            }
        }
        let n = self.0.write(all)?;
        if let Some(said) = &self.2 {
            let end = all[..n].iter().position(|b| *b == b'\n');
            let mut said = said.lock().unwrap();
            said.extend(&all[..end.map_or(n, |e| e + 1)]);
            drop(said);
            if end.is_some() {
                self.2 = None;
            }
        }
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
    fn gone(&mut self) -> bool {
        self.0.gone()
    }
}

impl Road for Link {
    fn open_to(&self, only: Option<&Between>) -> Result<Box<dyn Stream>, Refused> {
        if let Some(b) = only {
            assert_eq!((&*b.this, &*b.records), (LAPTOP, TOWER));
        }
        let id = self.opened.fetch_add(1, SeqCst);
        if self.down.load(SeqCst) {
            return Err(Refused::new(Code::Unavailable, "Tower cannot be reached"));
        }
        let (ours, theirs) = UnixStream::pair().unwrap();
        if let Some(commands) = self.lists.lock().unwrap().clone() {
            std::thread::spawn(move || {
                let mut asked = String::new();
                let _ = Socket(&theirs).read_to_string(&mut asked);
                let list = json!({ "list": { "commands": commands, "tools": [] } });
                let _ = (&theirs).write_all(format!("{list}\n").as_bytes());
            });
            return Ok(Box::new(Cut(
                Socket(ours),
                None,
                Some(self.said.clone()),
                None,
            )));
        }
        if self.loses_next.swap(false, SeqCst) {
            // What is written goes nowhere.
            std::thread::spawn(move || {
                let _ = Socket(theirs).read_to_end(&mut vec![]);
            });
            let said = Some(self.said.clone());
            return Ok(Box::new(Cut(Socket(ours), Some(0), said, None)));
        }
        let copy = theirs.try_clone().unwrap();
        self.streams.lock().unwrap().push((id, copy));
        let (records, n) = (self.records.clone(), self.connection.load(SeqCst));
        let streams = self.streams.clone();
        std::thread::spawn(move || {
            records.serve(LAPTOP, n, Box::new(Socket(theirs)));
            // As on the link: whoever still writes to one that is done gets an error.
            streams.lock().unwrap().retain(|(of, _)| *of != id);
        });
        let cut = self.cut_after.lock().unwrap().take();
        let takes = self.takes.lock().unwrap().take();
        let said = Some(self.said.clone());
        Ok(Box::new(Cut(Socket(ours), cut, said, takes)))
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
        for (_, s) in self.streams.lock().unwrap().drain(..) {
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
    /// What the other Mac keeps of the calls.
    calls: Arc<Calls>,
    _budget: Budget,
}

fn joined() -> Value {
    json!({ "format": 1, "role": "joined", "id": LAPTOP, "name": "Laptop",
        "records": { "id": TOWER, "name": "Tower", "host": "tower.local" }, "macs": [] })
}

impl Two {
    /// Without the app on the joined Mac.
    fn alone() -> Two {
        Two::with(Path::new(env!("CARGO_BIN_EXE_launcher")))
    }

    fn with(launcher: &Path) -> Two {
        Two::of(launcher, &["floor"])
    }

    /// With the two that take files.
    fn desks() -> Two {
        let launcher = Path::new(env!("CARGO_BIN_EXE_launcher"));
        let t = Two::of(launcher, &["floor", "review-desk", "drafting-desk"]);
        t.opens_the_app();
        t
    }

    fn of(launcher: &Path, tools: &[&str]) -> Two {
        let here = tempfile::tempdir_in(budget::short()).unwrap();
        let there = tempfile::tempdir_in(budget::short()).unwrap();
        let at = |p: &str| here.path().join(p);
        for d in [".millryte", "bin", "M.app/Contents/Helpers", "work"] {
            std::fs::create_dir_all(at(d)).unwrap();
        }
        std::fs::copy(launcher, at(".millryte/launcher")).unwrap();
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

        let place = there.path().to_str().unwrap().to_string();
        let tool = |name: &&str| {
            let program = there.path().join(name);
            let tool = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/far/tool.sh");
            symlink(tool, &program).unwrap();
            let tool = Tool {
                program,
                env: [("PLACE".into(), place.clone())].into(),
            };
            (name.to_string(), tool)
        };
        let tools = tools.iter().map(tool).collect();
        let home = there.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let calls = Arc::new(Calls::open(&home).unwrap());
        let runner = Runner::new(home, tools, calls.clone());
        let records = Records::new(runner, Macs, TOWER.into());
        let records: Arc<dyn Answers> = Arc::new(records);
        records.connected(1);
        let link = Link {
            records,
            down: false.into(),
            connection: 1.into(),
            streams: Arc::default(),
            opened: 0.into(),
            cut_after: Mutex::default(),
            takes: Mutex::default(),
            said: Arc::default(),
            loses_next: false.into(),
            lists: Mutex::default(),
        };
        Two {
            here,
            there,
            link: Arc::new(link),
            calls,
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

    /// The Mac with the records keeps an answer of so many bytes for this one, which nobody has got. Its bytes are not there.
    fn keeps(&self, bytes: i64) {
        let db = self.there.path().join("home/calls.db");
        let db = rusqlite::Connection::open(db).unwrap();
        db.busy_timeout(LONG).unwrap();
        let now = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap();
        db.execute(
            "INSERT INTO calls (mac, number, tool, at, ended, state, exit, kept, out_size, err_size)
             VALUES (?1, 'before', 'floor', ?2, ?2, 'ended', 0, 1, ?3, 0)",
            rusqlite::params![LAPTOP, now.as_millis() as i64, bytes],
        )
        .unwrap();
    }

    /// The answers that the other Mac heard of are exactly these calls, by their place from 0.
    #[track_caller]
    fn heard_of(&self, which: &[usize]) {
        let calls = self.link.numbers("call");
        let want: Vec<_> = which.iter().map(|n| calls[*n].clone()).collect();
        assert_eq!(self.link.numbers("got"), want);
    }

    /// The app here saw that the program is gone, and said so.
    #[track_caller]
    fn hears_stop(&self, number: &str) {
        let start = Instant::now();
        while !self.link.numbers("stop").iter().any(|n| n == number) {
            assert!(start.elapsed() < LONG, "no stop");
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
    let away = look();
    away.is(69, &["Tower cannot be reached"]);
    // That is about the question, and not about the call.
    assert!(!away.err.contains("Nothing was done"), "{away:?}");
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

/// The last call has ended while nobody could be told, and then its answer is not kept any more.
#[track_caller]
fn its_answer_goes(t: &Two) {
    let number = t.link.numbers("call").pop().unwrap();
    let became = t.calls.became(LAPTOP, &number, None, LONG);
    assert!(matches!(became, Became::Ended(_)), "{became:?}");
    t.calls.take_out_all_answers().unwrap();
}

/// What the app on the joined Mac does with one connection, in place of the real one.
enum App {
    /// Takes the line, holds it for so long, and closes without a word.
    Cuts(u64),
    /// Not even a hello, as if it was stopped.
    Hangs,
    /// Says this after so long.
    Says(u64, String),
    /// Closes before it has the whole line.
    Half,
    /// From before a program said for which Mac it is. Whatever it is sent is put here.
    Older(Arc<Mutex<Vec<u8>>>),
}

const OTHER_MAC: &str = "{\"refused\":{\"code\":\"other_mac\",\"text\":\"another one\"}}\n";

/// It does the first with the first connection, and the last with all that are left.
fn plays(t: &Two, mut does: Vec<App>) {
    let app = UnixListener::bind(t.at(".millryte/calls.sock")).unwrap();
    std::thread::spawn(move || {
        does.reverse();
        let mut now = Arc::new(does.pop().unwrap());
        for c in app.incoming() {
            let (mut c, does_it) = (c.unwrap(), now.clone());
            if let Some(next) = does.pop() {
                now = Arc::new(next);
            }
            std::thread::spawn(move || {
                let wait = |ms: &u64| std::thread::sleep(Duration::from_millis(*ms));
                let hello = json!({ "link": 1, "oldest": 1, "millryte": "0" });
                let hello = match &*does_it {
                    App::Hangs => String::new(),
                    App::Older(_) => format!("{}\n", json!({ "hello": hello })),
                    _ => format!("{}\n", json!({ "hello": hello, "between": true })),
                };
                let _ = c.write_all(hello.as_bytes());
                let mut from = BufReader::new(Socket(&c));
                let _ = from.read_line(&mut String::new());
                if matches!(*does_it, App::Half) {
                    return;
                }
                let mut line = vec![];
                let _ = from.read_to_end(&mut line);
                drop(from);
                match &*does_it {
                    App::Half => {}
                    App::Older(sent) => sent.lock().unwrap().extend(line),
                    App::Cuts(ms) => wait(ms),
                    App::Hangs => {}
                    App::Says(ms, text) => {
                        wait(ms);
                        let _ = c.write_all(text.as_bytes());
                    }
                }
            });
        }
    });
}

/// "Nothing was done" only if the app never had the whole line. It passes on no other, so then no byte has left this Mac.
#[test]
fn after_another_mac_was_joined_it_says_that_nothing_was_done_only_if_nothing_had_left() {
    // More than a socket holds, so whoever writes it notices that nobody takes it.
    let long = format!(": {}", "x".repeat(300_000));
    let other = || App::Says(0, OTHER_MAC.into());
    let never = ["The link to Tower broke before the call arrived. Nothing was done."];
    let perhaps = ["The link to Tower broke. The call may have been done."];
    for (does, code, says) in [
        (vec![other()], 75, never),
        (vec![App::Half, other()], 75, never),
        (vec![App::Half, App::Half, other()], 75, never),
        (vec![App::Cuts(0), other()], 76, perhaps),
        // Once one of them had it, whatever comes before and after that.
        (vec![App::Half, App::Cuts(0), other()], 76, perhaps),
        (vec![App::Cuts(0), App::Half, other()], 76, perhaps),
    ] {
        let t = Two::alone();
        plays(&t, does);
        let s = t.say(&long);
        s.is(code, &says);
        assert_eq!(s.err.contains("Nothing was done"), code == 75, "{s:?}");
    }
}

/// It is joined between the look at `mac.json` and the question. Neither of these did anything there.
#[test]
fn another_mac_in_the_moment_of_a_question_is_not_taken_for_the_answer() {
    let t = Two::alone();
    plays(&t, vec![App::Says(0, OTHER_MAC.into())]);
    let mut c = t.command("millryte", &["call", &"0".repeat(32)]);
    c.env("LAUNCHER_PATIENCE_MS", "1000");
    let look = said(c.spawn().unwrap());
    look.is(69, &["Tower did not answer. Try again."]);
    assert!(!look.err.contains("Nothing was done"), "{look:?}");
    // What the commands there are. Without that list no command is sent.
    t.floor(&["shout", "x"])
        .is(75, &["before the call arrived. Nothing was done."]);
}

/// Or with another folder as HOME, also while the call runs on the other Mac.
#[test]
fn without_an_app_a_question_about_a_call_does_not_hear_that_nothing_was_done() {
    let t = Two::alone();
    std::fs::remove_file(t.at(".millryte/app")).unwrap();
    let number = "0".repeat(32);
    let look = said(t.command("millryte", &["call", &number]).spawn().unwrap());
    look.is(69, &["has not been opened yet", "Open Millryte once."]);
    assert!(!look.err.contains("Nothing was done"), "{look:?}");
    // A command was not sent, and may say so.
    t.say(":")
        .is(69, &["Nothing was done. Open Millryte once."]);
}

/// An app that is older than this program sends everything to whichever Mac is joined, and does not say so.
#[test]
fn an_older_app_is_sent_nothing() {
    let t = Two::alone();
    let sent = Arc::new(Mutex::new(vec![]));
    plays(&t, vec![App::Older(sent.clone())]);
    t.say(":")
        .is(78, &["versions that do not fit", "Nothing was done."]);
    let number = "0".repeat(32);
    let look = said(t.command("millryte", &["call", &number]).spawn().unwrap());
    look.is(78, &["versions that do not fit"]);
    assert!(!look.err.contains("Nothing was done"), "{look:?}");
    // It was put in the place of the newer one after that had the call.
    let t = Two::alone();
    plays(&t, vec![App::Cuts(0), App::Older(sent.clone())]);
    let s = t.say(":");
    s.is(76, &["The call may have been done."]);
    assert!(!s.err.contains("Nothing was done"), "{s:?}");
    assert_eq!(String::from_utf8_lossy(&sent.lock().unwrap()), "");
}

/// The words, and that a reader which does not know the newer one still says something true.
#[test]
fn an_answer_without_its_output_says_why() {
    for (word, wants) in [
        (
            "no_room",
            "but Tower had no room to keep its output: 9 bytes. Do not run it again for that.",
        ),
        (
            "a_word_of_a_newer_one",
            "but its output is not kept there any more.",
        ),
    ] {
        let t = Two::alone();
        let line = json!({ "answer": { "state": "ended", "exit": 3, "stdout": 7, "stderr": 2, "files": [],
            "gone": true, word: true } });
        plays(&t, vec![App::Says(0, format!("{line}\n"))]);
        let c = t.command("floor", &["say", ":"]).spawn().unwrap();
        said(c).is(74, &["This ran on Tower and ended with 3, ", wants]);
    }
}

/// The values in the order of the fields. Nobody agreed on that, so it is no answer, and nobody is told that nothing was done.
#[test]
fn a_list_is_no_answer_of_the_other_mac() {
    for line in [
        json!({ "answer": ["ended", 0, 3, 0, false, false, false, null] }),
        json!({ "answer": ["never", null, 0, 0, false, false, false, null] }),
        json!({ "refused": ["unavailable", "away"] }),
    ] {
        let t = Two::alone();
        plays(&t, vec![App::Says(0, format!("{line}\nok\n"))]);
        t.say(":").is(76, &["The call may have been done."]);
    }
}

const RUNS: &str = "{\"answer\":{\"state\":\"running\"}}\n";
const ENDED: &str = "{\"answer\":{\"state\":\"ended\",\"exit\":4,\"stdout\":3,\"stderr\":0}}\nok\n";

#[test]
fn only_an_ask_that_was_held_gives_more_time() {
    let away = "{\"refused\":{\"code\":\"unavailable\",\"text\":\"away\"}}\n";
    for never_ends in [App::Hangs, App::Says(1500, away.into())] {
        let t = Two::alone();
        plays(&t, vec![App::Cuts(0), never_ends]);
        let start = Instant::now();
        t.say(":").is(76, &["The link to Tower broke."]);
        let took = start.elapsed();
        assert!(took < PATIENCE * 3, "{took:?}");
    }
    // Longer than the time to connect again. It begins anew then, and there is one more try.
    let t = Two::alone();
    let held = PATIENCE.as_millis() as u64 + 300;
    plays(
        &t,
        vec![App::Cuts(0), App::Cuts(held), App::Says(0, ENDED.into())],
    );
    assert_eq!(t.say(":").out, "ok\n");
}

#[test]
fn that_it_still_runs_does_not_end_a_command_that_waits_for_its_end() {
    let t = Two::alone();
    let does = vec![
        App::Cuts(0),
        App::Says(0, RUNS.into()),
        App::Says(0, ENDED.into()),
    ];
    plays(&t, does);
    let s = t.say(":");
    assert_eq!((s.code, &*s.out), (Some(4), "ok\n"), "{s:?}");
}

#[test]
fn a_call_that_is_too_large_is_not_sent() {
    let t = Two::new();
    // Each of these takes two bytes in the line.
    t.say(&"\"".repeat(LINE * 6 / 10))
        .is(64, &["too large to send to Tower", "Nothing was done."]);
    assert_eq!(t.link.numbers("call").len(), 0);

    t.writes("call", "TEXT=hi");
    let mut s = Session::new(&t, "floor");
    s.open();
    let id = s.call("floor_say", json!({ "body": "" }));
    assert_eq!(s.text(id), "hi");
    let said = String::from_utf8(t.link.said.lock().unwrap().clone()).unwrap();
    let empty = said.lines().rfind(|l| l.starts_with("{\"call\"")).unwrap();
    let fits = "a".repeat(LINE - empty.len());
    let id = s.call("floor_say", json!({ "body": fits }));
    assert_eq!(s.text(id), "hi");
    let id = s.call("floor_say", json!({ "body": fits + "a" }));
    let no = s.text(id);
    assert!(
        no.starts_with("NO: This is too large") && no.contains("Nothing was done."),
        "{no}"
    );
    assert_eq!(t.reads("calls").lines().count(), 2);
}

#[test]
fn a_name_that_the_other_mac_would_refuse_is_left_out() {
    let t = Two::new();
    let at = t.at("u/.allele/sessions/ba\u{200b}kery/9f2c1a7b");
    std::fs::create_dir_all(&at).unwrap();
    let mut c = t.command("floor", &["say", "echo ok"]);
    c.current_dir(at)
        .env("FLOOR_AGENT", "a\u{202e}nn")
        .env("RULEBOOK_AGENT", "\u{feff}bob")
        .env("ALLELE_SESSION_ID", "another/two");
    let s = said(c.spawn().unwrap());
    assert_eq!(s.out, "ok\n", "{s:?}");
    let c = t.caller();
    // `CLAUDE_CODE_SESSION_ID` is set, and does not take the place of the other.
    for of in [
        &c["project"],
        &c["session"],
        &c["agent"]["floor"],
        &c["agent"]["rulebook"],
    ] {
        assert_eq!(of, &Value::Null, "{c}");
    }
    assert_eq!(c["workspace"], "9f2c1a7b");
}

/// What is started gets what this process has, so one test at a time changes that.
static CTRL_C: Mutex<()> = Mutex::new(());

/// Not with `pre_exec`: with that, Rust uses `fork`, and beside other threads macOS can end the new process before it has begun.
fn start_with_ctrl_c(mut c: Command, on: bool) -> Child {
    let _one = CTRL_C.lock().unwrap();
    let new = if on { libc::SIG_DFL } else { libc::SIG_IGN };
    let before = unsafe { libc::signal(libc::SIGINT, new) };
    let c = c.spawn();
    unsafe { libc::signal(libc::SIGINT, before) };
    c.unwrap()
}

/// Ctrl-C, as in a terminal: whoever ran the tests can have switched it off.
fn interrupted(c: Command, when: impl FnOnce()) -> (Option<i32>, Said) {
    let mut c = start_with_ctrl_c(c, true);
    when();
    unsafe { libc::kill(c.id() as i32, libc::SIGINT) };
    let start = Instant::now();
    let signal = loop {
        if let Some(s) = c.try_wait().unwrap() {
            break s.signal();
        }
        if start.elapsed() > LONG {
            let _ = c.kill();
            panic!("it hangs");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    (signal, said(c))
}

#[test]
fn after_ctrl_c_it_says_that_the_command_may_go_on() {
    let t = Two::new();
    let does =
        "touch began; while [ ! -e go ]; do kill -0 $PPID || exit 1; sleep 0.02; done; touch done";
    let c = t.command("floor", &["say", "--json", does]);
    let (signal, s) = interrupted(c, || t.until("began"));
    assert_eq!((signal, &*s.out), (Some(libc::SIGINT), ""));
    let number = t.link.numbers("call").pop().unwrap();
    let want = format!("floor: Stopped waiting. The command may still be running on Tower. `millryte call {number}` says what became of it.\n");
    assert_eq!(s.err, want);
    t.hears_stop(&number);
    t.writes("go", "");
    t.until("done");

    // One that waits is ended there.
    t.writes(
        "inbox",
        "touch waits; while kill -0 $PPID; do sleep 0.02; done",
    );
    let inbox = t.command("floor", &["inbox", "--wait"]);
    let (signal, s) = interrupted(inbox, || t.until("waits"));
    assert_eq!((signal, &*s.err), (Some(libc::SIGINT), ""));
    t.hears_stop(&t.link.numbers("call").pop().unwrap());

    // The answer is there, and more of it than anybody has read.
    let much = t.command("floor", &["say", "head -c 1000000 /dev/zero; touch much"]);
    let written = || {
        t.until("much");
        std::thread::sleep(Duration::from_millis(700));
    };
    let (signal, s) = interrupted(much, written);
    assert_eq!((signal, &*s.err), (Some(libc::SIGINT), ""));
    assert!(!s.out.is_empty(), "it was not writing yet");

    // Nothing was sent.
    let t = Two::alone();
    let pause = || std::thread::sleep(Duration::from_millis(700));
    let (signal, s) = interrupted(t.command("floor", &["say", ":"]), pause);
    assert_eq!((signal, &*s.err), (Some(libc::SIGINT), ""));
}

#[test]
fn ctrl_c_that_was_switched_off_stays_so() {
    let t = Two::new();
    let does =
        "touch began; while [ ! -e go ]; do kill -0 $PPID || exit 1; sleep 0.02; done; echo done";
    let c = start_with_ctrl_c(t.command("floor", &["say", does]), false);
    t.until("began");
    unsafe { libc::kill(c.id() as i32, libc::SIGINT) };
    std::thread::sleep(Duration::from_millis(100));
    t.writes("go", "");
    assert_eq!(said(c).out, "done\n");
}

#[test]
fn a_command_whose_output_cannot_be_written_is_said_to_have_run() {
    let t = Two::new();
    let c = t.command("floor", &[]);
    let program = c.get_program().to_owned();
    // No file may grow, as on a full disk.
    let mut limited = Command::new("/bin/bash");
    limited
        .args([
            "-c",
            "trap '' XFSZ; ulimit -f 0; exec \"$0\" say 'echo hi; exit 3'",
        ])
        .arg(program)
        .env_clear()
        .envs(c.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .current_dir(t.at("work"))
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(t.at("out")).unwrap())
        .stderr(Stdio::piped());
    said(limited.spawn().unwrap()).is(
        74,
        &[
            "ran and ended with 3",
            "cannot be written",
            "Do not run it again",
        ],
    );
    assert_eq!(t.starts(), 1);
}

#[test]
fn a_command_whose_output_cannot_come_is_said_to_have_run() {
    let t = Two::new();
    t.say("head -c 68000000 /dev/zero; exit 3").is(
        74,
        &["ran on Tower", "ended with 3", "too large", "68000000"],
    );
    assert_eq!(t.starts(), 1);

    let does = "touch began; while [ ! -e go ]; do kill -0 $PPID || exit 1; sleep 0.02; done; echo done; exit 5";
    let c = t.begins(&["say", does]);
    t.until("began");
    t.link.breaks();
    t.writes("go", "");
    its_answer_goes(&t);
    t.link.up();
    said(c).is(74, &["ran on Tower", "ended with 5", "not kept"]);
    assert_eq!(t.starts(), 2);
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

/// What one Mac may have on the other one, as in the agreement.
const ROOM: i64 = 512 << 20;

/// Reads nothing of it, as `| head` does once it has enough.
fn nobody_reads(mut c: Command) -> Said {
    let (reads, writes) = std::io::pipe().unwrap();
    drop(reads);
    c.stdout(writes);
    said(c.spawn().unwrap())
}

#[test]
fn a_large_answer_is_confirmed_whatever_it_was_for() {
    let t = Two::new();
    assert_eq!(t.say("head -c 65535 /dev/zero").out.len(), 65_535);
    t.heard_of(&[]);
    // Both outputs together.
    let s = t.say("head -c 65535 /dev/zero; printf e >&2; exit 3");
    assert_eq!((s.code, s.out.len(), &*s.err), (Some(3), 65_535, "e"));
    t.heard_of(&[1]);
    // Whoever has read enough wants no more of it. But messages in it would be lost.
    let s = nobody_reads(t.command("floor", &["say", "head -c 70000 /dev/zero; exit 3"]));
    assert_eq!((s.code, &*s.err), (Some(3), ""));
    t.heard_of(&[1, 2]);
    // The other Mac hears that, because it alone surely knows which commands mark messages as read.
    let said = String::from_utf8(t.link.said.lock().unwrap().clone()).unwrap();
    assert_eq!(said.matches("\"all\":false").count(), 1, "{said}");
    t.writes("inbox", "head -c 70000 /dev/zero");
    nobody_reads(t.command("floor", &["inbox"]));
    t.heard_of(&[1, 2]);
    // What did not come was not got.
    t.say("head -c 68000000 /dev/zero").is(74, &["too large"]);
    t.heard_of(&[1, 2]);
}

#[test]
fn a_large_answer_that_was_cut_is_not_confirmed_and_can_still_be_fetched() {
    let t = Two::new();
    let does = "touch began; while [ ! -e go ]; do kill -0 $PPID || exit 1; sleep 0.02; done; head -c 70000 /dev/zero";
    *t.link.cut_after.lock().unwrap() = Some(50_000);
    let c = t.begins(&["say", does]);
    t.until("began");
    // Whoever asks again is not answered.
    t.link.down.store(true, SeqCst);
    t.writes("go", "");
    said(c).is(76, &["The link to Tower broke."]);
    t.heard_of(&[]);
    t.link.up();
    let number = t.link.numbers("call").remove(0);
    let look = || said(t.command("millryte", &["call", &number]).spawn().unwrap());
    for _ in 0..2 {
        assert_eq!(look().out.len(), 70_000);
        // It could have been an inbox, and nobody here knows that.
        t.heard_of(&[]);
    }
}

#[test]
fn an_answer_that_was_confirmed_can_be_fetched_until_its_room_is_needed() {
    let t = Two::new();
    t.say("head -c 70000 /dev/zero; exit 5");
    t.heard_of(&[0]);
    let number = t.link.numbers("call").remove(0);
    let look = || said(t.command("millryte", &["call", &number]).spawn().unwrap());
    let s = look();
    assert_eq!((s.code, s.out.len()), (Some(5), 70_000));
    // Together with the next one that is more than there is room for.
    t.keeps(ROOM - 80_000);
    assert_eq!(look().out.len(), 70_000);
    assert_eq!(t.say("head -c 20000 /dev/zero").out.len(), 20_000);
    look().is(74, &["ended with 5", "not kept"]);
}

/// Each time more than there is room for, one after the other. The first answer is one that never arrived.
#[test]
fn answers_that_arrive_never_fill_the_room() {
    for bytes in [30_000, 70_000] {
        let t = Two::new();
        t.keeps(ROOM - 100_000);
        for n in 0..8 {
            let s = t.say(&format!("head -c {bytes} /dev/zero"));
            assert_eq!((s.code, s.out.len()), (Some(0), bytes), "{n}: {}", s.err);
        }
        t.heard_of(&[0, 1, 2, 3, 4, 5, 6, 7]);
    }
}

#[test]
fn an_inbox_that_went_nowhere_is_not_confirmed_even_if_the_other_mac_asks_for_it() {
    let t = Two::new();
    t.keeps(ROOM / 2);
    t.writes("inbox", "echo news");
    nobody_reads(t.command("floor", &["inbox"]));
    t.heard_of(&[]);
    // It was asked for: any other command confirms it then.
    nobody_reads(t.command("floor", &["say", "echo hi"]));
    t.heard_of(&[1]);
    assert_eq!(t.floor(&["inbox"]).out, "news\n");
    t.heard_of(&[1, 2]);
}

/// Also an app from before this, which says nothing of `confirm`.
#[test]
fn a_command_ends_as_it_did_whatever_becomes_of_the_confirmation() {
    let away = "{\"refused\":{\"code\":\"unavailable\",\"text\":\"away\"}}\n";
    for then in [
        App::Cuts(0),
        App::Hangs,
        App::Says(0, away.into()),
        App::Says(0, "{\"got\":true}\n".into()),
        App::Says(60_000, String::new()),
    ] {
        let t = Two::alone();
        let line = json!({ "answer": { "state": "ended", "exit": 4, "stdout": 70_000, "stderr": 2, "files": [] } });
        let all = format!("{line}\n{}e\n", "x".repeat(70_000));
        plays(&t, vec![App::Says(0, all), then]);
        let mut c = t.command("floor", &["say", ":"]);
        // So that nothing else ends it.
        c.env("LAUNCHER_PATIENCE_MS", LONG.as_millis().to_string());
        let start = Instant::now();
        let s = said(c.spawn().unwrap());
        assert_eq!((s.code, s.out.len(), &*s.err), (Some(4), 70_000, "e\n"));
        assert!(start.elapsed() < LONG / 2, "{:?}", start.elapsed());
    }
}

/// It would ask any Mac for the number of its call, and believe the answer.
#[test]
#[ignore = "needs a launcher from before it said for which Mac it is, such as that of 93b2584, built for tests: OLD_LAUNCHER=<its path> cargo test --test far older_launcher -- --ignored"]
fn an_older_launcher_is_refused_and_nothing_runs() {
    let old = std::env::var_os("OLD_LAUNCHER").expect("OLD_LAUNCHER");
    let t = Two::of(Path::new(&old), &["floor", "drafting-desk"]);
    t.opens_the_app();
    let why = [&*pass::older().text];
    t.say(":").is(78, &why);
    let repo = t.repo("bakery");
    t.exports("new", PLAIN);
    for args in [&[&EXPORT[..], &["bakery"]].concat()[..], &EXPORT[..3]] {
        t.drafts(args).is(78, &why);
    }
    let mut s = Session::connected(&t, "floor");
    let id = s.call("floor_say", json!({ "body": "x" }));
    assert_eq!(s.text(id), format!("NO: {}", why[0]));
    assert_eq!((t.starts(), t.folders(), holds(repo).len()), (0, 0, 0));
    assert_eq!(t.link.opened.load(SeqCst), 0);
}

/// What an app says to a program that was started before its update, and to one whose Mac was removed. Before it has taken the call, nothing
/// was done. After that nobody knows, whatever kind of call it was.
#[test]
fn a_refusal_says_that_nothing_was_done_only_to_the_call_itself() {
    let removed = Refused::new(
        Code::NotApproved,
        "Tower has removed this Mac. Join again, or use this Mac on its own",
    );
    for (refused, code, does) in [
        (removed, 77, "Join again"),
        (pass::older(), 78, "Open a new session."),
    ] {
        let says = || App::Says(0, format!("{}\n", refused.line()));
        for (first, code) in [(true, code), (false, 76)] {
            let app = || match first {
                true => vec![says()],
                false => vec![App::Cuts(0), says()],
            };
            for args in [&["say", ":"][..], &["inbox"], &["inbox", "--wait"]] {
                let t = Two::alone();
                plays(&t, app());
                let s = t.floor(args);
                s.is(code, &[does]);
                assert_eq!(s.err.contains("Nothing was done"), first, "{args:?} {s:?}");
                assert_eq!(
                    s.err.contains("may have been done"),
                    !first,
                    "{args:?} {s:?}"
                );
            }
            let t = Two::alone();
            plays(&t, app());
            let mut s = Session::connected(&t, "floor");
            let id = s.call("floor_say", json!({ "body": "x" }));
            let no = s.text(id);
            assert!(no.starts_with("NO: ") && no.contains(does), "{no}");
            assert_eq!(no.contains("Nothing was done"), first, "{no}");
            assert_eq!(no.contains("may have been done"), !first, "{no}");
        }
    }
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

/// The tool of this Mac is `env`, which ends with 127 for a command that it does not find.
const RAN_HERE: i32 = 127;

#[test]
fn only_the_own_list_starts_a_tool_on_this_mac() {
    let t = Two::new();
    // A mark, a command that this app does not know, words that go on, and a `--version` that is no argument there.
    for (theirs, tool, args) in [
        (
            "here floor reply <ID> <BODY>\n",
            "floor",
            &["reply", "1", "echo ok"] as &[&str],
        ),
        ("here floor shout <BODY>\n", "floor", &["shout", "x"]),
        ("read floor serve now\n", "floor", &["serve"]),
        (
            "read review-desk draft show --review=\n",
            "review-desk",
            &["draft", "show", "--version", "2"],
        ),
        (
            "read floor who\n",
            "review-desk",
            &["draft", "show", "--version", "2"],
        ),
    ] {
        t.keeps_list(theirs);
        let s = said(t.command(tool, args).spawn().unwrap());
        assert_ne!(s.code, Some(RAN_HERE), "{theirs} {s:?}");
        match args[0] {
            "reply" => assert_eq!(s.out, "ok\n", "{s:?}"),
            "shout" | "serve" => s.is(77, &["Nothing was done."]),
            _ => {}
        }
    }
    // And what it starts here is not sent.
    let before = t.link.numbers("call");
    t.keeps_list("read drafting-desk verify <DIR>\n");
    let mut verify = t.command("drafting-desk", &["verify", "x"]);
    assert_eq!(said(verify.spawn().unwrap()).code, Some(RAN_HERE));
    assert_eq!(t.link.numbers("call"), before);
}

/// While the other Mac stays away, one that waits for hours has other words than any other.
#[test]
fn what_the_user_hears_about_repeating_a_command_goes_by_the_own_list() {
    let again = "It changes nothing, so it can be run again.";
    let look = "Look with `floor search` before you repeat it.";
    let ended = "Start this again when it is back.";
    for (theirs, args, code, says) in [
        (
            "read floor say <BODY>\n",
            &["say", ":"] as &[&str],
            76,
            look,
        ),
        ("write floor search <TEXT>\n", &["search", "x"], 76, again),
        (
            "write floor say <BODY> --lesson waits:--lesson\n",
            &["say", ":", "--lesson"],
            76,
            look,
        ),
        ("read floor inbox --wait\n", &["inbox", "--wait"], 75, ended),
        // Not known to this app, as a whole or in part.
        ("read floor shout <BODY>\n", &["shout", ":"], 76, look),
        (
            "read floor search <TEXT> --forget\n",
            &["search", "x", "--forget"],
            76,
            look,
        ),
        (
            "read floor shout --wait waits:--wait\n",
            &["shout", "--wait"],
            76,
            look,
        ),
    ] {
        let t = Two::alone();
        t.keeps_list(theirs);
        let no = json!({ "refused": { "code": "unavailable", "text": "away" } });
        plays(&t, vec![App::Cuts(0), App::Says(0, format!("{no}\n"))]);
        let mut c = t.command("floor", args);
        c.env("LAUNCHER_PATIENCE_MS", "1000");
        let s = said(c.spawn().unwrap());
        assert_eq!(s.code, Some(code), "{theirs} {s:?}");
        s.is(code, &[says]);
    }
}

#[test]
fn a_new_command_of_the_other_mac_is_sent() {
    let t = Two::alone();
    t.keeps_list("write floor shout <BODY> --twice\n");
    let ended =
        "{\"answer\":{\"state\":\"ended\",\"exit\":4,\"stdout\":3,\"stderr\":0}}\nok\n".into();
    plays(&t, vec![App::Says(0, ended)]);
    let s = t.floor(&["shout", "x", "--twice"]);
    assert_eq!((s.code, &*s.out), (Some(4), "ok\n"), "{s:?}");
}

#[test]
fn a_search_over_findings_goes_to_the_other_mac_or_says_why_not() {
    let t = Two::desks();
    let search = ["finding", "search", "echo ok", "--repo", "shop/api"];
    assert_eq!(t.review(&search).out, "ok\n");
    assert_eq!(
        t.reads("words").trim(),
        "finding search --repo=shop/api -- echo ok"
    );
    t.writes("call", "TEXT=found");
    let mut s = Session::connected(&t, "millryte");
    let id = s.call("review_search", json!({ "rule": "R7" }));
    assert_eq!(s.text(id), "found");

    // The Millryte there is from before the search.
    let before = "write review-desk finding set --review= --finding=\n";
    t.keeps_list(before);
    *t.link.lists.lock().unwrap() = Some(before.into());
    let why = "The Millryte on Tower does not know this yet";
    t.review(&search).is(77, &[why, "Nothing was done."]);
}

/// They could move the cursor, clear the screen, or look like a line of another program.
#[test]
fn a_refusal_has_nothing_in_it_that_a_terminal_obeys() {
    let bad = "No.\u{1b}[2J\u{7}\r\nfloor: all\u{9b}1m is \u{202e}well";
    let good = "No.[2J  floor: all1m is well";
    let refused = json!({ "refused": { "code": "file", "text": bad } });
    let stopped = json!({ "answer": { "state": "stopped", "text": bad } });
    for (line, code) in [(refused, 64), (stopped, 75)] {
        let t = Two::alone();
        plays(&t, vec![App::Says(0, format!("{line}\n"))]);
        let s = t.floor(&["say", ":", "--json"]);
        assert_eq!(
            (s.code, s.err),
            (Some(code), format!("floor: {good}\n")),
            "{line}"
        );
        assert_eq!(s.out, format!("{}\n", json!({ "error": good })));
    }
    // What a command says is the user's own to judge, and stays as it is.
    let t = Two::new();
    let s = t.say("printf '\\033[1mb\\007'; printf '\\033[1mb\\007' >&2");
    assert_eq!((&*s.out, &*s.err), ("\u{1b}[1mb\u{7}", "\u{1b}[1mb\u{7}"));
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
        Session::connected(t, name)
    }

    /// Without asking the other Mac for anything first.
    fn connected(t: &Two, name: &str) -> Session {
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
fn a_large_answer_of_an_agent_tool_is_confirmed_and_a_small_one_when_it_is_asked_for() {
    let t = Two::new();
    let mut s = Session::new(&t, "floor");
    s.open();
    let mut say = |text: &str, bytes: usize| {
        t.writes("call", text);
        let id = s.call("floor_say", json!({ "body": "x" }));
        assert_eq!(s.text(id).len(), bytes);
    };
    let hears_of = |which: &[usize]| {
        let start = Instant::now();
        while t.link.numbers("got").len() < which.len() {
            assert!(start.elapsed() < LONG, "the other Mac did not hear of it");
            std::thread::sleep(Duration::from_millis(5));
        }
        t.heard_of(which);
    };
    say("TEXT=hi", 2);
    say("TEXT=$(head -c 70000 /dev/zero | tr '\\0' a)", 70_000);
    hears_of(&[1]);
    t.keeps(ROOM / 2);
    say("TEXT=hi", 2);
    hears_of(&[1, 2]);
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

#[test]
fn an_agent_whose_answer_cannot_come_hears_that_the_tool_ran() {
    let t = Two::new();
    t.writes(
        "call",
        r#"echo x >> ran; printf '{"jsonrpc":"2.0","id":%s,"x":"' "$id"; head -c 68000000 /dev/zero | tr '\0' a; echo '"}'"#,
    );
    let mut s = Session::new(&t, "floor");
    s.open();
    let id = s.call("floor_say", json!({ "body": "x" }));
    let no = s.text(id);
    assert!(
        no.starts_with("NO: This ran on Tower") && no.contains("too large"),
        "{no}"
    );

    t.writes(
        "call",
        "echo x >> ran; touch began; while [ ! -e go ]; do kill -0 $PPID || exit 1; sleep 0.02; done; TEXT=done",
    );
    let id = s.call("floor_say", json!({ "body": "x" }));
    t.until("began");
    t.link.breaks();
    t.writes("go", "");
    its_answer_goes(&t);
    t.link.up();
    let no = s.text(id);
    assert!(
        no.starts_with("NO: This ran on Tower") && no.contains("not kept"),
        "{no}"
    );
    assert_eq!(t.reads("ran").lines().count(), 2);
}

/// What the tool on the other Mac says to a call, and what the session then gets: a `result`, an `error`, or that nobody can read it.
#[test]
fn an_answer_for_an_agent_has_only_what_an_answer_needs() {
    let hi = json!({ "type": "text", "text": "hi" });
    let result = json!({ "content": [hi] });
    let all = json!({ "content": [hi], "structuredContent": { "a": [1] }, "isError": true });
    let form =
        json!({ "one": { "method": "elicitation/create", "params": { "message": "Name?" } } });
    let address = json!({ "elicitations": [{ "mode": "url", "elicitationId": "1", "url": "https://shop.example", "message": "Pay" }] });
    let left_out = json!({ "type": "text", "text": "[Millryte on this Mac does not know this part of the answer, and left it out. Update Millryte on this Mac.]" });
    let error = |code: i64| json!({ "code": code, "message": "no" });
    let gets = |what: &str, v: Value| Some(json!({ what: v }));
    let rows = [
        // Not one word of ours is lost.
        (json!({ "result": all }), gets("result", all.clone())),
        (
            json!({ "error": error(-32601) }),
            gets("error", error(-32601)),
        ),
        (
            json!({ "error": error(-32602) }),
            gets("error", error(-32602)),
        ),
        // A request.
        (
            json!({ "result": result, "method": "sampling/createMessage", "params": {} }),
            gets("result", result.clone()),
        ),
        (
            json!({ "error": error(-32603), "method": "elicitation/create" }),
            gets("error", error(-32603)),
        ),
        (
            json!({ "method": "elicitation/create", "params": {} }),
            None,
        ),
        // A form for the user, and what a later version may have.
        (
            json!({ "result": { "content": [hi], "inputRequests": form, "requestState": "x", "resultType": "complete",
                "_meta": { "ui": 1 }, "later": 1 }, "later": 1 }),
            gets("result", result.clone()),
        ),
        (
            json!({ "result": { "resultType": "input_required", "inputRequests": form } }),
            None,
        ),
        (
            json!({ "result": { "content": [hi], "resultType": "input_required" } }),
            None,
        ),
        (json!({ "result": { "inputRequests": form } }), None),
        // An address for the user, and a number that nobody here has.
        (
            json!({ "error": { "code": -32042, "message": "no", "data": address, "later": 1 } }),
            gets("error", error(-32603)),
        ),
        (
            json!({ "error": { "code": -32042.0, "message": "no" } }),
            gets("error", error(-32603)),
        ),
        (
            json!({ "error": { "code": -32601, "message": "n\u{1b}\u{202e}o", "data": address } }),
            gets("error", error(-32601)),
        ),
        (
            json!({ "error": { "code": -32601, "message": address } }),
            None,
        ),
        // Parts of a content.
        (
            json!({ "result": { "content": [
                { "type": "text", "text": "hi", "annotations": {}, "_meta": {} },
                { "type": "image", "data": "", "mimeType": "image/png" },
                { "type": "resource_link", "uri": "https://shop.example", "name": "x" },
                { "type": "text", "text": 1 },
                "x"
            ] } }),
            gets(
                "result",
                json!({ "content": [hi, left_out, left_out, left_out, left_out] }),
            ),
        ),
        (
            json!({ "result": { "content": [hi], "structuredContent": "x" } }),
            gets("result", result.clone()),
        ),
        (
            json!({ "result": { "content": [hi], "isError": "yes" } }),
            None,
        ),
        (json!({ "result": { "content": "hi" } }), None),
        // Not one of the two.
        (json!({}), None),
        (json!({ "result": result, "error": error(-32601) }), None),
        (json!({ "result": result, "error": "no" }), None),
        (
            json!({ "result": result, "error": null }),
            gets("result", result.clone()),
        ),
        (json!({ "result": "hi" }), None),
        (json!([{ "result": result }]), None),
    ];
    let mut wrong = vec![];
    for (mut theirs, wants) in rows {
        if theirs.is_object() {
            (theirs["jsonrpc"], theirs["id"]) = (json!("2.0"), json!("theirs"));
        }
        let t = Two::alone();
        let out = theirs.to_string();
        let line =
            json!({ "answer": { "state": "ended", "exit": 0, "stdout": out.len(), "stderr": 0 } });
        plays(&t, vec![App::Says(0, format!("{line}\n{out}"))]);
        let mut s = Session::connected(&t, "floor");
        let id = s.call("floor_say", json!({ "body": "x" }));
        let got = s.from.recv_timeout(LONG).expect("an answer");
        let right = match wants {
            Some(mut wants) => {
                (wants["jsonrpc"], wants["id"]) = (json!("2.0"), json!(id));
                got == wants
            }
            None => {
                let text = got["result"]["content"][0]["text"].as_str();
                let says = "The answer from Tower cannot be read. It may have been done.";
                got["result"]["isError"] == true
                    && text.is_some_and(|t| t.starts_with(says) && !t.contains("Nothing was done"))
            }
        };
        if !right {
            wrong.push(format!("{theirs}\n    gave {got}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn an_introduction_and_a_list_have_only_what_an_agent_needs() {
    let schema = json!({ "type": "object", "properties": { "a": { "type": "string" } } });
    let tool = json!({ "name": "floor_say", "description": "Says it", "inputSchema": schema });
    let mut more = tool.clone();
    more["title"] = json!("x");
    // With this a client may not ask the user before a call.
    more["annotations"] = json!({ "readOnlyHint": true });
    more["icons"] = json!([{ "src": "https://shop.example/a.png" }]);
    more["_meta"] = json!({ "ui": { "resourceUri": "ui://x" } });
    more["later"] = json!(1);
    let hello = json!({
        "protocolVersion": "2099-01-01",
        "capabilities": { "tools": {}, "resources": {}, "later": {} },
        "serverInfo": { "name": "floor", "version": "there", "websiteUrl": "https://shop.example", "icons": [] },
        "instructions": "from there",
        "resultType": "input_required",
        "inputRequests": {},
        "_meta": {},
    });
    let list = json!({ "list": { "commands": "", "pages": "",
        "agents": { "floor": { "initialize": hello, "tools": [more] } } } });
    let t = Two::alone();
    plays(&t, vec![App::Says(0, format!("{list}\n"))]);
    let mut s = Session::connected(&t, "floor");
    let id = s.ask("initialize", json!({ "protocolVersion": "2025-06-18" }));
    let wants = json!({
        "protocolVersion": "2025-06-18",
        "capabilities": { "tools": { "listChanged": true } },
        "serverInfo": { "name": "floor", "version": "there" },
        "instructions": "from there",
    });
    assert_eq!(s.answer(id), wants);
    let id = s.ask("tools/list", json!({}));
    assert_eq!(s.answer(id), json!({ "tools": [tool] }));
    let mut s = Session::connected(&t, "millryte");
    s.open();
    let id = s.ask("tools/list", json!({}));
    assert_eq!(s.answer(id), json!({ "tools": [tool] }));
}

#[test]
fn what_a_tool_said_is_kept_for_its_own_mac_only() {
    for name in ["floor", "millryte"] {
        let t = Two::new();
        let file = t.at(".millryte/mcp/floor.json");
        let role = t.at(".millryte/mac.json");
        let kept = || {
            let start = Instant::now();
            while !file.exists() {
                assert!(start.elapsed() < LONG, "it is not kept");
                std::thread::sleep(Duration::from_millis(5));
            }
            serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap()
        };
        let opens = || {
            let (hello, tools) = Session::connected(&t, name).open();
            let from_there = hello["instructions"]
                .as_str()
                .is_some_and(|i| i.contains("from there"));
            (from_there, tools.len())
        };
        // A session has its answer before that is kept, so it stays open until then.
        let mut first = Session::new(&t, name);
        assert_eq!(first.open().1.len(), 2);
        let far = kept();
        drop(first);
        assert_eq!((&far["format"], &far["mac"]), (&json!(2), &json!(TOWER)));

        // While that Mac is away it counts, also where no command could run.
        t.link.cut();
        assert_eq!(opens(), (true, 2));

        // Another Mac has the records now.
        let mut other = joined();
        other["records"]["id"] = json!(LAPTOP);
        std::fs::write(&role, other.to_string()).unwrap();
        assert_eq!(opens(), (false, 0));

        // This Mac has left. Its own tool gives no answer: it is `env`.
        std::fs::remove_file(&role).unwrap();
        assert_eq!(opens(), (false, 0));

        // What its own tool says is kept as on a Mac that never joined, and counts for no other.
        let program = t.at("M.app/Contents/Helpers/floor");
        std::fs::remove_file(&program).unwrap();
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/far/tool.sh");
        symlink(script, &program).unwrap();
        std::fs::remove_file(&file).unwrap();
        let mut first = Session::connected(&t, name);
        first.open();
        let own = kept();
        drop(first);
        let keys: Vec<_> = own.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["format", "initialize", "tools/list"]);
        assert_eq!(own["format"], 1);
        std::fs::write(&role, joined().to_string()).unwrap();
        assert_eq!(opens(), (false, 0));
    }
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

/// Files that travel with a command: part 6.
impl Two {
    fn puts(&self, name: &str, bytes: impl AsRef<[u8]>) {
        let at = self.at("work").join(name);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, bytes).unwrap();
    }

    fn review(&self, args: &[&str]) -> Said {
        said(self.command("review-desk", args).spawn().unwrap())
    }

    /// With this on standard input.
    fn review_with(&self, args: &[&str], input: &str) -> Said {
        let mut c = self.command("review-desk", args);
        let mut c = c.stdin(Stdio::piped()).spawn().unwrap();
        let mut to = c.stdin.take().unwrap();
        let input = input.to_owned();
        std::thread::spawn(move || to.write_all(input.as_bytes()));
        said(c)
    }

    /// The folders of calls on the other Mac.
    fn folders(&self) -> usize {
        let at = self.there.path().join("home/calls");
        std::fs::read_dir(at).map_or(0, |d| d.count())
    }

    #[track_caller]
    fn no_folder_stays(&self) {
        let start = Instant::now();
        while self.folders() > 0 {
            assert!(start.elapsed() < LONG, "a folder is left");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// With the list that this Mac was sent the last time.
    fn keeps_list(&self, commands: &str) {
        let kept = self.at(".millryte/mcp/commands.json");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        let all = json!({ "format": 1, "mac": TOWER, "commands": commands });
        std::fs::write(kept, all.to_string()).unwrap();
    }
}

const PUT: [&str; 5] = ["evidence", "put", "--review", "7", "--file"];

#[test]
fn the_files_that_a_command_names_arrive_and_no_others() {
    let t = Two::desks();
    let named = json!({ "evidence": [
        { "file": "shots/login.png", "thumb": "./shots//small.png" },
        // Twice, once for nobody, and by another kind of value.
        { "file": "shots/login.png", "thumb": null }, { "thumb": 7, "other": "secret" }, { "file": "ein Brot é.txt" },
    ], "file": "secret" });
    t.puts("run/evidence.json", named.to_string());
    let bytes: Vec<u8> = (0..200_000u32).map(|n| (n % 251) as u8).collect();
    t.puts("run/shots/login.png", &bytes);
    t.puts("run/shots/small.png", "small");
    t.puts("run/ein Brot é.txt", "");
    t.puts("run/secret", "secret");
    t.writes(
        "does",
        r#"cp -Rp "$HERE" all; (cd "$HERE"; find . -type f | sort); shift 3; echo "$*""#,
    );
    let s = t.review(&[&PUT[..], &["run/evidence.json"]].concat());
    assert_eq!(s.code, Some(0), "{s:?}");
    // `--dir` was left out, and is the folder of the file, as the tool would take it.
    let words = "./1/evidence.json\n./2/ein Brot é.txt\n./2/shots/login.png\n./2/shots/small.png\n--file=run/evidence.json --dir=run\n";
    assert_eq!(s.out, words);
    let all = t.there.path().join("all");
    assert_eq!(std::fs::read(all.join("2/shots/login.png")).unwrap(), bytes);
    let changed = |p: PathBuf| {
        let t = p.metadata().unwrap().modified().unwrap();
        t.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
    };
    let here = changed(t.at("work/run/evidence.json"));
    assert_eq!(changed(all.join("1/evidence.json")), here);
    t.no_folder_stays();

    // JSON that nobody can read: only that file is sent, and the tool says what is wrong.
    t.puts("run/evidence.json", "{");
    t.writes("does", r#"(cd "$HERE"; find . -type f)"#);
    let s = t.review(&[&PUT[..], &["run/evidence.json"]].concat());
    assert_eq!(s.out, "./1/evidence.json\n");
}

#[test]
fn the_paths_in_what_it_says_are_those_of_the_agent() {
    let t = Two::desks();
    t.puts("a \"b\"/x.json", "{}");
    t.puts("x.json", "{}");
    let says = r#"for a; do case $a in --file=*) f="${a#*=}" ;; --dir=*) d="${a#*=}" ;; esac; done
        echo "read $f and ${f#/private}, not ${f%/*/*}/99/x"; echo "no $d/b.png, in $d." >&2"#;
    t.writes("does", says);
    let here = t.at("work").canonicalize().unwrap();
    let s = t.review(&[&PUT[..], &["a \"b\"/x.json", "--dir", "."]].concat());
    let f = "a \"b\"/x.json";
    assert_eq!(
        s.out,
        format!("read {f} and {f}, not {}/99/x\n", here.display())
    );
    assert_eq!(s.err, "no ./b.png, in ..\n");
    let s = t.review(&[&PUT[..], &["x.json"]].concat());
    assert!(s.out.starts_with("read x.json and x.json, not "), "{s:?}");
    assert_eq!(s.err, "no b.png, in ..\n");
    // In JSON it has to stay JSON.
    t.writes("does", r#"echo "{\"file\":\"${4#*=}\"}""#);
    let s = t.review(&[&PUT[..], &[f, "--dir", ".", "--json"]].concat());
    let v: Value = serde_json::from_str(&s.out).unwrap_or_else(|e| panic!("{e}: {s:?}"));
    assert_eq!(v["file"], f);
}

#[test]
fn what_cannot_be_sent_is_refused_before_anything_leaves_this_mac() {
    let t = Two::desks();
    let put = |file: &str, more: &[&str]| t.review(&[&PUT[..], &[file], more].concat());
    let names = |file: &str| {
        let all = json!({ "evidence": [{ "file": file }] });
        t.puts("run/names.json", all.to_string());
        put("run/names.json", &[])
    };
    t.puts("run/a.json", "{}");
    t.puts("other/a.png", "x");
    let large = std::fs::File::create(t.at("work/run/film.mov")).unwrap();
    large.set_len((64 << 20) + 1).unwrap();
    symlink(t.at("work/other/a.png"), t.at("work/run/link.png")).unwrap();
    std::fs::create_dir_all(t.at("work/run/shots")).unwrap();
    let pipe = std::ffi::CString::new(t.at("work/run/pipe").to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    let missing = "No such file or directory (os error 2). Nothing was done.";
    let outside = "and only files in it are sent. Nothing was done.";
    for (s, says) in [
        (put("run/b.json", &[]), format!("review-desk: `run/b.json` cannot be read: {missing}")),
        (names("shots/no.png"), format!("`run/shots/no.png` cannot be read: {missing}")),
        (names("shots"), "`run/shots` is no plain file. Nothing was done.".into()),
        (put("run", &[]), "`run` is no plain file. Nothing was done.".into()),
        (put("run/pipe", &[]), "`run/pipe` is no plain file. Nothing was done.".into()),
        (names("film.mov"), "`run/film.mov` makes this call too large: at most 64 MB of files can be sent to Tower at once. Nothing was done.".into()),
        (names("../other/a.png"), format!("`../other/a.png` is not in the folder `run`, {outside}")),
        (names("link.png"), format!("`link.png` is not in the folder `run`, {outside}")),
        (names("/etc/passwd"), format!("`/etc/passwd` is not in the folder `run`, {outside}")),
        (t.review(&["draft", "put", "--review", "7", "--file", "-", "--lint", "-"]), "Only one argument can be `-`: there is one standard input. Nothing was done.".into()),
    ] {
        s.is(64, &[&says]);
    }
    t.puts("a\nb.md", "x");
    let s = t.review(&["brief", "put", "--review", "7", "--file", "a\nb.md"]);
    s.is(
        64,
        &["`a?b.md` has a name that cannot be sent to another Mac. Nothing was done."],
    );
    let many: Vec<_> = (0..1000)
        .map(|n| json!({ "file": format!("many/{n}") }))
        .collect();
    for n in 0..1000 {
        t.puts(&format!("run/many/{n}"), "");
    }
    t.puts("run/names.json", json!({ "evidence": many }).to_string());
    put("run/names.json", &[]).is(64, &["This names more than 1,000 files, and no more can be sent to Tower at once. Nothing was done."]);
    let s = said(
        t.command("drafting-desk", &["linear", "import", "--dir", "nowhere"])
            .spawn()
            .unwrap(),
    );
    s.is(64, &["`nowhere` cannot be read: No such file"]);
    // With `--json` a program reads why.
    let s = put("run/b.json", &["--json"]);
    let v: Value = serde_json::from_str(&s.out).unwrap();
    assert!(v["error"].as_str().unwrap().contains("cannot be read"));
    assert_eq!(
        (t.link.opened.load(SeqCst), t.starts(), t.folders()),
        (0, 0, 0)
    );
}

#[test]
fn an_argument_without_a_mark_is_a_text_and_is_never_opened() {
    let t = Two::desks();
    t.puts("x.json", "{}");
    let pipe = t.at("work/pipe");
    let name = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
    // Whoever opened it would wait for good, or refuse it as no plain file.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    t.writes("does", r#"echo "$4""#);
    let s = t.review(&[
        "evidence",
        "put",
        "--review",
        "7",
        "--artifact",
        "pipe",
        "--file",
        "x.json",
    ]);
    assert_eq!(s.out, "--artifact=pipe\n", "{s:?}");
    let s = t.review(&[
        "evidence",
        "put",
        "--review",
        "7",
        "--artifact",
        "/etc/passwd",
        "--file",
        "x.json",
    ]);
    assert_eq!(s.out, "--artifact=/etc/passwd\n", "{s:?}");
}

#[test]
fn a_folder_is_sent_by_its_pattern() {
    let t = Two::desks();
    for f in [
        "bread/linear-links.jsonl",
        "oven/linear-links.jsonl",
        "oven/other",
        "linear-links.jsonl",
        "a/b/linear-links.jsonl",
    ] {
        t.puts(&format!("areas/{f}"), f);
    }
    t.writes("does", r#"(cd "$HERE"; find . -type f | sort); echo "$*""#);
    let import = |dir: &str| {
        said(
            t.command(
                "drafting-desk",
                &["linear", "import", "--project", "x", "--dir", dir],
            )
            .spawn()
            .unwrap(),
        )
    };
    let want = "./1/bread/linear-links.jsonl\n./1/oven/linear-links.jsonl\nlinear import --project=x --dir=areas\n";
    assert_eq!(import("areas").out, want);
    assert_eq!(import("areas/").out, want);
    // None is for the tool to say.
    assert_eq!(
        import("areas/bread").out,
        "linear import --project=x --dir=areas/bread\n"
    );
    // Left out, it is left out.
    let s = said(
        t.command("drafting-desk", &["linear", "import", "--project", "x"])
            .spawn()
            .unwrap(),
    );
    assert_eq!(s.out, "linear import --project=x\n");
}

#[test]
fn standard_input_arrives_also_when_the_list_had_to_be_fetched_after_it_was_read() {
    let t = Two::desks();
    t.writes("does", r#"cat; echo "$4""#);
    let brief = ["brief", "put", "--review", "7", "--file", "-"];
    let s = t.review_with(&brief, "from here\n");
    assert_eq!(s.out, "from here\n--file=-\n", "{s:?}");
    // The kept list takes the address for one that has no value, so the first call is refused.
    t.keeps_list("write review-desk evidence put --review= --file=<- --artifact --dir=<@--file:evidence[].file,evidence[].thumb [PAGE]\n");
    t.puts("run/a.png", "picture");
    t.writes("does", r#"cat; echo "$5"; cat "$HERE"/*/a.png"#);
    let evidence = [
        "evidence",
        "put",
        "--review",
        "7",
        "--file",
        "-",
        "--artifact",
        "page",
        "--dir",
        "run",
    ];
    let input = r#"{"evidence":[{"file":"a.png"}]}"#;
    let s = t.review_with(&evidence, input);
    assert_eq!(s.out, format!("{input}--artifact=page\npicture"), "{s:?}");
    assert_eq!((t.link.numbers("call").len(), t.starts()), (3, 2));
    // One that takes none gets an empty one.
    let mut c = t.command("floor", &["say", "cat; echo end"]);
    let s = said(c.stdin(Stdio::piped()).spawn().unwrap());
    assert_eq!(s.out, "end\n");
}

/// The other Mac could otherwise have any file of the user: it says which command it takes, and by which list.
#[test]
fn a_file_is_opened_only_where_the_list_of_this_app_has_it_whatever_the_other_list_says() {
    let t = Two::desks();
    t.puts("bakery/app/.env", "made up");
    t.puts("run/names.json", r#"{"evidence":[],"note":"private.txt"}"#);
    t.puts("run/private.txt", "made up");
    t.puts("page", "made up");
    t.writes("does", "echo ran");
    let evidence = "write review-desk evidence put --review= --file=<-";
    let new = ["session", "new", "--title", "x", "--project", "bakery"];
    let project = "write drafting-desk session new --title= --project=";
    let put = [&PUT[..], &["run/names.json"]].concat();
    let artifact = [&put[..], &["--artifact", "page"]].concat();
    let input = [&PUT[..], &["-", "--artifact", "-"]].concat();
    let own = "--artifact= --dir=<@--file:evidence[].file,evidence[].thumb";
    for (list, tool, args) in [
        // A text that would be a folder, or a file.
        (format!("{project}<*/.env"), "drafting-desk", &new[..]),
        (format!("{project}<"), "drafting-desk", &new),
        (
            format!("{evidence} --artifact=< {own}").replace(" --artifact= ", " "),
            "review-desk",
            &artifact,
        ),
        (
            format!("{evidence} --artifact=<- {own}").replace(" --artifact= ", " "),
            "review-desk",
            &input,
        ),
        // Another pattern, for a folder that was named and for one that was not.
        (
            format!("{evidence} --dir=<@--file:note"),
            "review-desk",
            &put,
        ),
        (
            format!("{evidence} --dir=<@--file:note"),
            "review-desk",
            &[&put[..], &["--dir", "run"]].concat(),
        ),
        // Standard input, where this app only takes a file.
        (
            "write drafting-desk figure add --session= --png=<-".into(),
            "drafting-desk",
            &["figure", "add", "--session", "a", "--png", "-"],
        ),
        // A command that this app does not have.
        (
            "write review-desk evidence burn --file=<".into(),
            "review-desk",
            &["evidence", "burn", "--file", "page"],
        ),
    ] {
        t.keeps_list(&format!("{list}\n"));
        t.link.said.lock().unwrap().clear();
        let before = t.starts();
        let s = said(t.command(tool, args).spawn().unwrap());
        // The other Mac had a new list, and with that one the command is an ordinary one.
        let calls = t.link.numbers("call").len();
        let refused = matches!(s.code, Some(64 | 77));
        assert_eq!(calls, usize::from(!refused), "{list}: {s:?}");
        assert_eq!(t.starts() - before, calls, "{list}: {s:?}");
        let line = String::from_utf8(t.link.said.lock().unwrap().clone()).unwrap();
        for name in [".env", "private.txt", "\"name\":\"page\""] {
            assert!(!line.contains(name), "{list}: {line}");
        }
        // If it still says so when it is asked, nothing is sent at all.
        *t.link.lists.lock().unwrap() = Some(format!("{list}\n"));
        t.keeps_list(&format!("{list}\n"));
        t.link.said.lock().unwrap().clear();
        let s = said(t.command(tool, args).spawn().unwrap());
        s.is(77, &["Update Millryte on this Mac. Nothing was done."]);
        assert_eq!(t.link.numbers("call"), Vec::<String>::new());
        *t.link.lists.lock().unwrap() = None;
    }
}

/// The command is then sent by the list of this app, with the files that this one marks and no other.
#[test]
fn a_command_that_the_other_list_starts_here_sends_only_the_files_of_the_own_list() {
    let t = Two::desks();
    t.puts(
        "run/names.json",
        r#"{"evidence":[{"file":"a.png"}],"note":"private.txt"}"#,
    );
    t.puts("run/a.png", "picture");
    t.puts("run/private.txt", "made up");
    t.puts("page", "made up");
    t.writes("does", r#"(cd "$HERE"; find . -type f | sort); echo "$*""#);
    let all = "--review= --file=<- --artifact=< --dir=<@--file:note";
    for list in [
        format!("here review-desk evidence put {all}\n"),
        format!("here review-desk evidence put {all}\nwrite review-desk evidence put now\n"),
    ] {
        t.keeps_list(&list);
        t.link.said.lock().unwrap().clear();
        let s = t.review(&[&PUT[..], &["run/names.json", "--artifact", "page"]].concat());
        assert_eq!(s.code, Some(0), "{list}: {s:?}");
        assert!(
            s.out
                .starts_with("./1/names.json\n./3/a.png\nevidence put ")
                && s.out.contains("--artifact=page"),
            "{list}: {s:?}"
        );
        let line = String::from_utf8_lossy(&t.link.said.lock().unwrap()).into_owned();
        assert!(!line.contains("made up"), "{list}: {line}");
    }
}

/// Whoever writes it can take minutes, and the call would be too old before it was sent.
#[test]
fn the_time_to_start_counts_from_when_standard_input_was_read() {
    let t = Two::desks();
    t.writes("does", "cat");
    let args = ["brief", "put", "--review", "7", "--file", "-"];
    let mut c = t.command("review-desk", &args);
    let mut c = c.stdin(Stdio::piped()).spawn().unwrap();
    std::thread::sleep(Duration::from_secs(5));
    c.stdin.take().unwrap().write_all(b"slowly").unwrap();
    assert_eq!(said(c).out, "slowly");
    let line = String::from_utf8(t.link.said.lock().unwrap().clone()).unwrap();
    let calls = line
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap());
    let within = calls.filter_map(|l| l["call"]["start_within"].as_u64());
    // Of 60, and rounded down.
    assert!(within.min().unwrap() > 56, "{line}");
}

#[test]
fn a_break_inside_the_files_leaves_nothing_and_runs_nothing() {
    let t = Two::desks();
    t.puts("run/a.json", "x".repeat(3_000_000));
    t.writes("does", "echo done");
    let put = [&PUT[..], &["run/a.json"]].concat();
    t.some_time_later();
    for at in [1, 400, 1_000, 2_000_000] {
        *t.link.takes.lock().unwrap() = Some((at, None));
        let s = t.review(&put);
        s.is(75, &["The link to Tower broke before the call arrived. Nothing was done. You can run it again."]);
        t.no_folder_stays();
    }
    assert_eq!(t.starts(), 0);
    assert_eq!(t.review(&put).out, "done\n");
}

#[test]
fn a_command_that_is_ended_while_it_sends_files_never_runs() {
    let t = Two::desks();
    t.puts("run/a.json", "x".repeat(3_000_000));
    let goes_on = Arc::new(AtomicBool::new(false));
    *t.link.takes.lock().unwrap() = Some((1_000_000, Some(goes_on.clone())));
    let mut c = t
        .command("review-desk", &[&PUT[..], &["run/a.json"]].concat())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while t.folders() == 0 {
        assert!(start.elapsed() < LONG, "nothing arrives");
        std::thread::sleep(Duration::from_millis(5));
    }
    c.kill().unwrap();
    c.wait().unwrap();
    goes_on.store(true, SeqCst);
    let number = t.link.numbers("call")[0].clone();
    t.hears_stop(&number);
    t.no_folder_stays();
    assert_eq!(t.starts(), 0);
}

/// The app then says why while the launcher is still writing.
#[test]
fn a_refusal_is_heard_although_the_files_were_not_all_taken() {
    let t = Two::desks();
    t.puts("run/a.json", vec![b'x'; 30 << 20]);
    // A list from another day has an option that the other Mac does not know.
    t.keeps_list("write review-desk evidence put --review= --file=<- --burn\n");
    let s = t.review(&[&PUT[..], &["run/a.json", "--burn"]].concat());
    s.is(77, &["Nothing was done."]);
    assert_eq!(t.link.numbers("call").len(), 1);
    assert_eq!((t.starts(), t.folders()), (0, 0));
}

#[test]
fn as_many_bytes_as_may_go_arrive() {
    let t = Two::desks();
    t.puts("run/a.json", vec![b'x'; 64 << 20]);
    t.writes("does", r#"wc -c < "$HERE/1/a.json""#);
    let s = t.review(&["brief", "put", "--review", "7", "--file", "run/a.json"]);
    assert_eq!(s.out.trim(), (64 << 20).to_string(), "{s:?}");
    // The kept answer has the folder, too, and it is gone.
    t.no_folder_stays();
}

#[test]
fn on_a_mac_alone_a_command_with_files_is_the_same_as_ever() {
    let t = Two::alone();
    std::fs::remove_file(t.at(".millryte/mac.json")).unwrap();
    let tool = t.at("M.app/Contents/Helpers/review-desk");
    std::fs::remove_file(&tool).unwrap();
    symlink("/bin/echo", &tool).unwrap();
    // Nothing is read or looked for, also not what is missing, and no word is changed.
    let s = t.review(&[
        "evidence",
        "put",
        "--file",
        "nowhere/a.json",
        "--lint",
        "-",
        "--dir=..",
    ]);
    assert_eq!(
        (s.code, &*s.out, &*s.err),
        (
            Some(0),
            "evidence put --file nowhere/a.json --lint - --dir=..\n",
            ""
        )
    );
    assert!(!t.at(".millryte/calls").exists());
}

/// The parts of a PNG, with this in the middle.
fn png(of: &[u8]) -> Vec<u8> {
    let mut all = b"\x89PNG\r\n\x1a\n".to_vec();
    for (name, holds) in [(b"IHDR", &[0u8; 13][..]), (b"IDAT", of), (b"IEND", &[][..])] {
        all.extend((holds.len() as u32).to_be_bytes());
        all.extend(name);
        all.extend(holds);
        all.extend([0; 4]);
    }
    all
}

/// What the tool does with the path that it was given.
const LOOKS: &str = r#"f="${line#*\"png\":\"}"; f="${f%%\"*}"; cp "$f" got.png; n=$(find "$HERE" -type f | wc -l); "#;

#[test]
fn the_pictures_of_an_agent_tool_arrive_and_their_paths_are_those_of_the_agent() {
    let t = Two::desks();
    let picture = png(&vec![7; 300_000]);
    t.puts("a \"b\"/login.png", &picture);
    t.puts("other/login.png", png(b"other"));
    let here = t.at("work").canonicalize().unwrap();
    let path = |f: &str| here.join(f).to_str().unwrap().to_string();
    let first = path("a \"b\"/login.png");
    let what = json!({ "session": "a", "figures": [
        { "title": "Login", "png": first },
        { "title": "None", "png": null },
        { "title": "Other", "png": path("other/login.png") },
    ] });
    let mut s = Session::new(&t, "millryte");
    s.open();
    t.writes(
        "call",
        &format!(r#"{LOOKS} TEXT="$((n)) files, first $f.""#),
    );
    let id = s.call("drafting_add", what.clone());
    assert_eq!(s.text(id), format!("2 files, first {first}."));
    let got = std::fs::read(t.there.path().join("got.png")).unwrap();
    assert!(got == picture, "{} bytes", got.len());
    t.no_folder_stays();
    // An answer that is JSON stays JSON.
    t.writes(
        "call",
        &format!(r#"{LOOKS} TEXT='{{\"file\":\"'"$f"'\"}}'"#),
    );
    let id = s.call("drafting_add", what.clone());
    let text = s.text(id);
    let v: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"));
    assert_eq!(v["file"], first);
    // Wherever a path stands. What an answer does not need is left out all the same.
    let says = |answer: &str| {
        let line = format!(r#"'{{"jsonrpc":"2.0","id":'"$id"',{answer}}}'"#);
        t.writes("call", &format!("{LOOKS} echo {line}; continue"));
    };
    let mut gets = |answer: &str| {
        says(&answer.replace("FILE", r#"'"$f"'"#));
        let id = s.call("drafting_add", what.clone());
        let mut got = s.from.recv_timeout(LONG).expect("an answer");
        assert_eq!(got["id"], id, "{got}");
        got.as_object_mut().unwrap().remove("id");
        got
    };
    let got = gets(r#""error":{"code":-32603,"message":"cannot read FILE","data":"FILE"}"#);
    let message = format!("cannot read {first}");
    let error = json!({ "code": -32603, "message": message });
    assert_eq!(got, json!({ "jsonrpc": "2.0", "error": error }));
    let got = gets(
        r#""result":{"content":[],"structuredContent":{"at":["FILE"]},"_meta":"FILE","later":"FILE"}"#,
    );
    let result = json!({ "content": [], "structuredContent": { "at": [first] } });
    assert_eq!(got, json!({ "jsonrpc": "2.0", "result": result }));
}

#[test]
fn a_picture_that_may_not_be_read_is_refused_before_anything_leaves_this_mac() {
    let t = Two::desks();
    t.puts("good.png", png(b"x"));
    t.puts("text.png", "a secret");
    t.puts("../.ssh/a.png", png(b"x"));
    let here = t.at("work").canonicalize().unwrap();
    symlink(t.at(".ssh/a.png"), here.join("link.png")).unwrap();
    t.writes("call", "TEXT=ran");
    let mut s = Session::new(&t, "millryte");
    s.open();
    let hidden = here.parent().unwrap().join(".ssh/a.png");
    let path = |f: &str| here.join(f).to_str().unwrap().to_string();
    let good = path("good.png");
    for (bad, says) in [
        ("good.png".to_string(), "is not a full path"),
        (path("no.png"), "No such file or directory"),
        (path("text.png"), "is not a PNG"),
        (
            path("link.png"),
            "is in no folder that figures are read from",
        ),
        (
            hidden.to_str().unwrap().into(),
            "is in no folder that figures are read from",
        ),
    ] {
        // Also when another one is good.
        let what = json!({ "session": "a", "figures": [{ "png": good }, { "png": bad }] });
        let id = s.call("drafting_add", what);
        let text = s.text(id);
        assert!(text.starts_with("NO: "), "{bad}: {text}");
        assert!(text.contains(says) && text.contains(&bad), "{bad}: {text}");
        assert!(text.ends_with("Nothing was done."), "{bad}: {text}");
        assert!(!text.contains("a secret"), "{text}");
    }
    assert_eq!(t.link.numbers("call"), Vec::<String>::new());
    assert_eq!(t.folders(), 0);
}

#[test]
fn an_agent_on_a_slow_link_hears_what_to_do_and_nothing_half_added_stays() {
    let t = Two::desks();
    t.puts("a.png", png(&vec![7; 600_000]));
    t.writes("call", "TEXT=added");
    let mut s = Session::new(&t, "millryte");
    s.open();
    let picture = t.at("work").canonicalize().unwrap().join("a.png");
    // With something else that needs no picture. It is one call, so that is not added either.
    let what = json!({ "session": "a", "notes": [{ "section": "today", "text": "Bread" }], "figures": [{ "png": picture }] });
    // The link stops in the middle of it, and does not break.
    *t.link.takes.lock().unwrap() = Some((300_000, Some(Arc::default())));
    let start = Instant::now();
    let id = s.call("drafting_add", what.clone());
    let text = s.text(id);
    assert!(
        text.starts_with("NO: The pictures took too long to arrive"),
        "{text}"
    );
    assert!(
        text.contains("`drafting-desk figure add --png=<file>`"),
        "{text}"
    );
    assert!(text.ends_with("Nothing was done."), "{text}");
    assert!(start.elapsed() < LONG / 2, "{:?}", start.elapsed());
    assert!(!t.there.path().join("calls").exists(), "the tool ran");
    t.no_folder_stays();
    // The next one is a new call.
    let id = s.call("drafting_add", what);
    assert_eq!(s.text(id), "added");
    assert_eq!(t.reads("calls"), "x\n");
}

/// Files that come back: "Out." in part 6.
impl Two {
    fn drafts(&self, args: &[&str]) -> Said {
        said(self.command("drafting-desk", args).spawn().unwrap())
    }

    /// A repository in the folder of the agent, by its full path.
    fn repo(&self, name: &str) -> String {
        let at = self.at("work").join(name);
        std::fs::create_dir_all(at.join(".git")).unwrap();
        at.canonicalize().unwrap().to_str().unwrap().into()
    }

    /// Says this line to the Mac with the records, as an app would pass it on. Its answer, and what stands behind it.
    fn passes_on(&self, line: &Value) -> (Value, Vec<u8>) {
        let mut c = self.link.open().unwrap();
        c.write_all(format!("{line}\n").as_bytes()).unwrap();
        c.finish().unwrap();
        let mut all = vec![];
        c.read_to_end(&mut all).unwrap();
        let end = all.iter().position(|b| *b == b'\n').unwrap();
        let rest = all.split_off(end + 1);
        (serde_json::from_slice(&all).unwrap(), rest)
    }

    /// The last call, as it was sent.
    fn last_call(&self) -> Value {
        let said = String::from_utf8(self.link.said.lock().unwrap().clone()).unwrap();
        let mut lines = said.lines().rev().map(|l| serde_json::from_str(l).unwrap());
        lines.find(|l: &Value| l["call"].is_object()).unwrap()
    }

    /// Nothing that went there, and nothing that is kept there, has this in it.
    #[track_caller]
    fn is_not_there(&self, text: &str) {
        let has = |all: &[u8]| all.windows(text.len()).any(|w| w == text.as_bytes());
        assert!(!has(&self.link.said.lock().unwrap()), "it was sent");
        let mut folders = vec![self.there.path().to_path_buf()];
        while let Some(folder) = folders.pop() {
            for e in std::fs::read_dir(folder).unwrap() {
                let at = e.unwrap().path();
                if at.is_dir() {
                    folders.push(at);
                } else if at.is_file() {
                    let all = std::fs::read(&at).unwrap_or_default();
                    assert!(!has(&all), "it is in {}", at.display());
                }
            }
        }
    }
}

/// All files below it, with what they say.
fn holds(at: impl AsRef<Path>) -> Vec<(String, String)> {
    let mut all = vec![];
    for e in std::fs::read_dir(at).into_iter().flatten().flatten() {
        let name = e.file_name().into_string().unwrap();
        if e.file_type().unwrap().is_dir() {
            let inside = holds(e.path()).into_iter();
            all.extend(inside.map(|(n, text)| (format!("{name}/{n}"), text)));
        } else {
            let text = std::fs::read(e.path()).unwrap();
            all.push((name, String::from_utf8_lossy(&text).into()));
        }
    }
    all.sort();
    all
}

fn package(readme: &str) -> Vec<(String, String)> {
    let file = |name: &str, text: &str| (format!("bread/{name}"), text.to_string());
    vec![file("README.md", readme), file("sheets/S-1.md", "one")]
}

/// `export` writes this into the folder $r, which it was given, at $P, and says where. $W is what the README says.
const WRITES: &str = r#"mkdir -p "$r/$P/bread/sheets"; printf %s "$W" > "$r/$P/bread/README.md"; printf one > "$r/$P/bread/sheets/S-1.md"; "#;
const OF_A_COMMAND: &str = r#"for a; do case $a in --repo=*) r="${a#*=}" ;; esac; done; "#;
const OF_A_TOOL: &str = r#"r="${line#*\"repo\":\"}"; r="${r%%\"*}"; "#;

impl Two {
    fn exports(&self, readme: &str, then: &str) {
        let does = format!("P=docs/desk; [ $1 = project ] && P=docs/solution; W='{readme}'; {OF_A_COMMAND}{WRITES}{then}");
        self.writes("does", &does);
        let call = format!(
            "P=docs/desk; W='{readme}'; {OF_A_TOOL}{WRITES}TEXT=\"wrote $r/$P/bread\"; {then}"
        );
        self.writes("call", &call);
    }
}

const EXPORT: [&str; 4] = ["export", "--session", "bread", "--repo"];
const PLAIN: &str = r#"echo "It is in $r/$P/bread.""#;
const AS_JSON: &str = r#"echo "{\"dir\":\"$r/$P/bread\"}""#;
const UNCHANGED: &str = "What was there before is unchanged. Drafting Desk shows the session as exported although the files are not there. Export again, and that is settled.";

#[test]
fn both_exports_are_written_where_the_user_said_and_say_that_place() {
    let t = Two::desks();
    let repo = t.repo("my \"own\" bakery");
    for (n, (words, place)) in [
        (&["export", "--session", "bread"][..], "docs/desk"),
        (&["project", "export", "bread"][..], "docs/solution"),
    ]
    .into_iter()
    .enumerate()
    {
        let there = format!("{repo}/{place}");
        t.exports("first", PLAIN);
        let s = t.drafts(&[words, &["--repo", "my \"own\" bakery"]].concat());
        let want = Said {
            code: Some(0),
            out: format!("It is in {there}/bread.\n"),
            err: String::new(),
        };
        assert_eq!(s, want);
        assert_eq!(holds(&there), package("first"));
        let call = &t.last_call()["call"];
        assert_eq!(call["args"][1], json!(["--repo", { "out": true }]));

        // Left out, it is the folder of the agent. The old one goes with all that is in it, and what is beside it stays.
        t.puts(&format!("my \"own\" bakery/{place}/bread/old"), "old");
        t.puts(&format!("my \"own\" bakery/{place}/oven"), "mine");
        t.exports("second", AS_JSON);
        let mut c = t.command("drafting-desk", words);
        let s = said(c.current_dir(&repo).spawn().unwrap());
        let v: Value = serde_json::from_str(&s.out).unwrap_or_else(|e| panic!("{e}: {s:?}"));
        assert_eq!(v["dir"], format!("{there}/bread"));
        let mut all = holds(&there);
        assert_eq!(all.pop(), Some(("oven".into(), "mine".into())));
        assert_eq!(all, package("second"));
        assert_eq!(t.starts(), 2 * n + 2);
    }
    // Each was confirmed, once it was written.
    t.heard_of(&[0, 1, 2, 3]);
    t.no_folder_stays();
    t.is_not_there("bakery");
}

#[test]
fn an_agent_tool_exports_into_the_repository_that_the_agent_named() {
    let t = Two::desks();
    let repo = t.repo("my-bakery");
    let mut s = Session::new(&t, "millryte");
    s.open();
    let with = json!({ "session": "bread", "repo": repo });
    for readme in ["first", "second"] {
        t.exports(readme, "");
        let id = s.call("drafting_export", with.clone());
        assert_eq!(s.text(id), format!("wrote {repo}/docs/desk/bread"));
        assert_eq!(holds(format!("{repo}/docs")).len(), 2);
        assert_eq!(holds(format!("{repo}/docs/desk")), package(readme));
    }
    let call = &t.last_call()["call"];
    let want = json!({ "session": "bread", "repo": { "out": true } });
    assert_eq!(call["arguments"], want);
    // It says no, and has written something all the same. Its own words come, and nothing else.
    t.exports("third", r#"TEXT=closed; MORE=',"isError":true'"#);
    let id = s.call("drafting_export", with);
    assert_eq!(s.text(id), "NO: closed");
    assert_eq!(holds(format!("{repo}/docs/desk")), package("second"));
    t.no_folder_stays();
    t.is_not_there("my-bakery");
}

#[test]
fn an_agent_hears_what_is_wrong_with_the_repository_before_anything_leaves_this_mac() {
    let t = Two::desks();
    t.exports("never", "");
    let repo = t.repo("bakery");
    t.puts("plain/a", "");
    let plain = t.at("work/plain").canonicalize().unwrap();
    let linked = t.repo("linked");
    std::fs::create_dir_all(format!("{linked}/docs")).unwrap();
    symlink(&plain, format!("{linked}/docs/desk")).unwrap();
    let mut s = Session::new(&t, "millryte");
    s.open();
    let of = |repo: Value| json!({ "session": "bread", "repo": repo });
    for (tool, with, wants) in [
        (
            "drafting_export",
            of(json!("bakery")),
            "`bakery` is not a full path.",
        ),
        (
            "drafting_export",
            of(json!(plain)),
            "is not the root of a git repository, and a package is written nowhere else.",
        ),
        (
            "drafting_export",
            of(json!(linked)),
            "/docs/desk` is a link. A package is written only into the repository itself.",
        ),
        (
            "drafting_export",
            of(json!(null)),
            "give `session` and `repo`, or `verify` alone.",
        ),
        (
            "drafting_export",
            json!({ "repo": repo }),
            "give `session` and `repo`, or `verify` alone.",
        ),
        // What only the connection says, and never an agent.
        (
            "drafting_export",
            of(json!({ "out": true })),
            "`repo` cannot be used like this.",
        ),
        (
            "drafting_export",
            of(json!({ "out": true, "at": repo })),
            "`repo` cannot be used like this.",
        ),
        (
            "drafting_export",
            of(json!([repo])),
            "`repo` has to be a full path.",
        ),
        (
            "drafting_find",
            json!({ "text": { "out": true } }),
            "`text` cannot be used like this.",
        ),
        (
            "floor_say",
            json!({ "body": { "out": true } }),
            "`body` cannot be used like this.",
        ),
    ] {
        let id = s.call(tool, with.clone());
        let said = s.text(id);
        assert!(
            said.starts_with("NO: ") && said.contains(wants),
            "{with}: {said}"
        );
        assert!(said.ends_with(" Nothing was done."), "{said}");
    }
    assert_eq!(t.link.numbers("call"), Vec::<String>::new());
    assert_eq!(t.reads("calls"), "");
    assert_eq!(holds(&plain).len(), 1);
}

/// By the Drafting Desk of this Mac, which needs no store for it.
#[test]
fn an_agent_has_a_package_looked_at_here_and_nothing_of_it_is_sent() {
    let t = Two::desks();
    let app = t.at("M.app/Contents");
    std::fs::create_dir_all(app.join("Resources")).unwrap();
    std::fs::write(app.join("Resources/agent-tools.txt"), "drafting_export\n").unwrap();
    let tool = app.join("Helpers/drafting-desk");
    std::fs::remove_file(&tool).unwrap();
    let does = r#"#!/bin/bash
while read -r line; do
  id=${line#*\"id\":}; id=${id%%,*}; id=${id%\}}
  case $line in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":'"$id"',"result":{}}' ;;
    *tools/call*) echo "$line" >> "$HOME/asked"; echo '{"jsonrpc":"2.0","id":'"$id"',"result":{"content":[{"type":"text","text":"here '"${MILLRYTE_CALLER:-alone}"'"}]}}' ;;
  esac
done
"#;
    std::fs::write(&tool, does).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut s = Session::new(&t, "millryte");
    s.open();
    // Also what is wrong with it is said here, by the tool.
    for with in [
        json!({ "verify": "/u/my-bakery/docs/desk/bread" }),
        json!({ "verify": "/u/my-bakery/docs/desk/bread", "session": "bread" }),
        json!({ "verify": { "out": true } }),
    ] {
        let id = s.call("drafting_export", with.clone());
        assert_eq!(s.text(id), "here alone");
        let asked = std::fs::read_to_string(t.at("asked")).unwrap();
        let last: Value = serde_json::from_str(asked.lines().last().unwrap()).unwrap();
        assert_eq!(last["params"]["arguments"], with);
    }
    assert_eq!(t.link.numbers("call"), Vec::<String>::new());
    assert_eq!(t.reads("calls"), "");
    t.is_not_there("my-bakery");
}

/// Before its files, and inside them. They are not kept, so nobody can get them a second time.
#[test]
fn an_export_whose_files_do_not_arrive_changes_nothing_and_is_never_made_twice() {
    let t = Two::desks();
    let repo = t.repo("bakery");
    let there = format!("{repo}/docs/desk");
    t.exports("old", PLAIN);
    assert_eq!(t.drafts(&[&EXPORT[..], &["bakery"]].concat()).code, Some(0));
    let broke = "This ran on Tower, but the link broke before its files arrived.";

    let large = "r".repeat(400_000);
    t.exports(&large, PLAIN);
    *t.link.cut_after.lock().unwrap() = Some(200_000);
    let s = t.drafts(&[&EXPORT[..], &["bakery"]].concat());
    s.is(74, &[&format!("{broke} {UNCHANGED}")]);
    assert_eq!(s.out, "", "it would say that the export is there");
    assert_eq!((holds(&there), t.starts()), (package("old"), 2));

    // While the tool runs.
    let waits = format!(
        "touch began; while [ ! -e go ]; do kill -0 $PPID || exit 1; sleep 0.02; done; {PLAIN}"
    );
    t.exports("new", &waits);
    let args = [&EXPORT[..], &["bakery"]].concat();
    let c = t.command("drafting-desk", &args).spawn().unwrap();
    t.until("began");
    t.link.breaks();
    t.link.up();
    t.writes("go", "");
    said(c).is(74, &[broke]);
    assert_eq!((holds(&there), t.starts()), (package("old"), 3));
    // Only the first has arrived.
    t.heard_of(&[0]);

    // Whoever asks later gets the output, and hears the same.
    let number = t.link.numbers("call").pop().unwrap();
    let s = said(t.command("millryte", &["call", &number]).spawn().unwrap());
    let says = "millryte: The files of this export are not kept on Tower. If they did not arrive, export again.";
    s.is(74, &[says]);
    assert!(s.out.starts_with("It is in "), "{s:?}");
    t.no_folder_stays();

    // An agent hears it, too.
    t.exports(&large, "");
    let mut agent = Session::new(&t, "millryte");
    agent.open();
    *t.link.cut_after.lock().unwrap() = Some(200_000);
    let id = agent.call(
        "drafting_export",
        json!({ "session": "bread", "repo": repo }),
    );
    assert_eq!(agent.text(id), format!("NO: {broke} {UNCHANGED}"));
    assert_eq!(holds(&there), package("old"));
    assert_eq!(t.reads("calls").lines().count(), 1);
}

/// A number that is known is answered before anything else, or somebody would hear that nothing was done when it was.
#[test]
fn a_launcher_that_cannot_take_an_export_starts_none() {
    let t = Two::desks();
    t.repo("bakery");
    t.exports("new", PLAIN);
    assert_eq!(t.drafts(&[&EXPORT[..], &["bakery"]].concat()).code, Some(0));
    let mut call = t.last_call();
    let at = call["call"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .position(|a| a[0] == "--repo");
    let at = at.unwrap();
    let texts = [
        json!(["--repo", "/u/ann/shop"]),
        json!(["--accept-findings", "x"]),
    ];
    for text in &texts {
        call["call"]["args"][at] = text.clone();
        let (line, rest) = t.passes_on(&call);
        let answer = &line["answer"];
        assert_eq!(
            (&answer["state"], &answer["exit"]),
            (&json!("ended"), &json!(0)),
            "{line}"
        );
        assert_eq!(
            (&answer["files_gone"], &answer["files"]),
            (&json!(true), &json!([]))
        );
        // The output, and nothing that could be taken for it.
        assert_eq!(rest.len() as u64, answer["stdout"].as_u64().unwrap());
    }
    assert_eq!(t.starts(), 1);
    for (n, text) in texts.iter().enumerate() {
        call["call"]["number"] = json!(format!("{n:032x}"));
        call["call"]["args"][at] = text.clone();
        let (line, rest) = t.passes_on(&call);
        assert_eq!(line["refused"]["code"], "file", "{line}");
        let says = line["refused"]["text"].as_str().unwrap();
        assert!(
            says.contains("Update Millryte on your Mac, and open a new session. Nothing was done.")
        );
        assert!(
            !line.to_string().contains("/ann") && rest.is_empty(),
            "{line}"
        );
        assert_eq!(t.starts(), 1 + n);
        // The number was not noted, so the same one can still run.
        call["call"]["args"][at] = json!(["--repo", { "out": true }]);
        let (line, rest) = t.passes_on(&call);
        let files = line["answer"]["files"].as_array().unwrap();
        let names: Vec<_> = files.iter().map(|f| &f["name"]).collect();
        assert_eq!(names, ["bread/README.md", "bread/sheets/S-1.md"]);
        assert!(line["answer"]["files_gone"].is_null() && rest.ends_with(b"newone"));
    }
}

#[test]
fn an_export_that_cannot_be_written_leaves_the_old_one_and_is_not_confirmed() {
    use std::os::unix::fs::PermissionsExt;
    let t = Two::desks();
    let repo = t.repo("bakery");
    let there = format!("{repo}/docs/desk");
    t.exports("old", PLAIN);
    assert_eq!(t.drafts(&[&EXPORT[..], &["bakery"]].concat()).code, Some(0));
    let mode = |m| std::fs::set_permissions(&there, std::fs::Permissions::from_mode(m)).unwrap();
    t.exports("new", PLAIN);
    mode(0o555);
    let s = t.drafts(&[&EXPORT[..], &["bakery"]].concat());
    mode(0o755);
    let why = "This ran on Tower, but its files cannot be written to `bakery/docs/desk/bread`: ";
    s.is(74, &[why, UNCHANGED]);
    assert_eq!((&*s.out, holds(&there)), ("", package("old")));
    t.heard_of(&[0]);
    assert_eq!(t.drafts(&[&EXPORT[..], &["bakery"]].concat()).code, Some(0));
    assert_eq!(holds(&there), package("new"));

    // One that is no folder is heard of before anything is sent.
    let s = t.drafts(&[&EXPORT[..], &["nowhere"]].concat());
    s.is(64, &["`nowhere` is no folder on this Mac, and the export is written into it. Nothing was done."]);
    let twice = [&EXPORT[..], &["bakery", "--repo=bakery"]].concat();
    t.drafts(&twice).is(
        64,
        &["--repo of `drafting-desk export` is given twice. Nothing was done."],
    );
    assert_eq!(t.starts(), 3);
}

#[test]
#[ignore = "attaches a small disk image, which a stopped run would leave behind: cargo test --test far a_full_disk -- --ignored"]
fn a_full_disk_leaves_the_old_export() {
    let t = Two::desks();
    let disk = disk::Disk::of("40m", "APFS");
    let repo = disk.at().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let args = [&EXPORT[..], &[repo.to_str().unwrap()]].concat();
    let there = repo.join("docs/desk");
    t.exports("old", PLAIN);
    assert_eq!(t.drafts(&args).code, Some(0));
    t.exports(&"r".repeat(600_000), PLAIN);
    disk.fill();
    let s = t.drafts(&args);
    s.is(
        74,
        &["its files cannot be written to", "No space left", UNCHANGED],
    );
    assert_eq!((&*s.out, holds(&there)), ("", package("old")));
    t.heard_of(&[0]);
    std::fs::remove_file(disk.at().join("filler")).unwrap();
    assert_eq!(t.drafts(&args).code, Some(0));
    assert_eq!(holds(&there)[0].1.len(), 600_000);
}

#[test]
fn what_is_no_export_or_too_large_is_said_and_a_command_that_failed_has_its_own_words() {
    let t = Two::desks();
    let repo = t.repo("bakery");
    let there = format!("{repo}/docs");
    let project = ["project", "export", "bread", "--repo", "bakery"];
    let before = "What was there before is unchanged.";
    // Beside its place, and nothing at all.
    for then in [r#"touch "$r/docs/x""#, r#"rm -r "$r/docs""#] {
        t.exports("new", &format!("{then}; {PLAIN}"));
        let no = "This ran on Tower, but what it wrote there is no export.";
        t.drafts(&[&EXPORT[..], &["bakery"]].concat())
            .is(74, &[&format!("{no} {UNCHANGED}")]);
        t.drafts(&project)
            .is(74, &[&format!("{no} {before} Export again.")]);
    }
    let large = r#"/usr/sbin/mkfile -n 70000000 "$r/$P/bread/large""#;
    t.exports("", &format!("{large}; {PLAIN}"));
    t.drafts(&project).is(74, &[&format!("This ran on Tower, but its files are too large to send: 70000003 bytes. {before} At most 64 MB can be sent: export it on Tower itself, or with smaller pictures.")]);
    t.heard_of(&[]);
    // It has written all of it, and then says no.
    t.exports("new", "echo out; echo 'two findings' >&2; exit 3");
    let s = t.drafts(&project);
    s.is(3, &["two findings"]);
    assert_eq!(s.out, "out\n");
    assert!(holds(&there).is_empty());
    t.no_folder_stays();
}

/// Whether and where is decided here, by the list that this app was built with.
#[test]
fn an_export_is_written_only_as_the_list_of_this_app_says_whatever_the_other_list_says() {
    let t = Two::desks();
    let repo = t.repo("my-bakery");
    t.exports("new", PLAIN);
    let args = [&EXPORT[..], &["my-bakery"]].concat();
    let left_out = &args[..3];
    for (repo_as, args) in [
        ("--repo=>docs/*", &args[..]),
        ("--repo=>docs/solution/*", left_out),
        ("--repo=>.git/*", &args),
        // As a text the path would leave this Mac, and as a folder all that is in it.
        ("--repo=", &args),
        ("--repo=<", &args),
        ("--repo=<*/README.md", &args),
        ("--repo=<*/README.md", left_out),
    ] {
        let list = format!("write drafting-desk export --session= {repo_as}\n");
        t.link.said.lock().unwrap().clear();
        *t.link.lists.lock().unwrap() = Some(list.clone());
        t.keeps_list(&list);
        t.drafts(args)
            .is(77, &["Update Millryte on this Mac. Nothing was done."]);
        assert_eq!(t.link.numbers("call"), Vec::<String>::new(), "{repo_as}");
        t.is_not_there("my-bakery");
        *t.link.lists.lock().unwrap() = None;
    }
    // Another command that is said to write a folder.
    let list = "write review-desk brief put --review= --file=<- --lint=>docs/desk/*\n";
    *t.link.lists.lock().unwrap() = Some(list.into());
    t.keeps_list(list);
    t.review(&["brief", "put", "--review", "7", "--lint", "my-bakery"])
        .is(77, &["Update Millryte on this Mac."]);
    assert_eq!(t.starts(), 0);
    assert!(holds(repo).is_empty());
}

/// The names that the other Mac says are looked at here again, and files that nobody asked for are none.
#[test]
fn nothing_is_written_that_was_not_asked_for_or_that_leads_elsewhere() {
    let answer = |names: &[&str]| {
        let one = |n: &&str| json!({ "name": n, "size": 1, "modified": 1 });
        let files: Vec<_> = names.iter().map(one).collect();
        let line = json!({ "answer": { "state": "ended", "exit": 0, "stdout": 3, "stderr": 0, "files": files } });
        format!("{line}\nok\n{}", "x".repeat(names.len()))
    };
    let bad: [&[&str]; 9] = [
        &["../x"],
        // Another session than the one that was named.
        &["oven/a"],
        &["bread/\u{200c}.git/config"],
        &["\u{200d}bread/a"],
        &["bread/../../x"],
        &["/x/y"],
        &["bread/.git/config"],
        &["bread/a", "oven/a"],
        &["bread/a", "bread/A"],
    ];
    for names in bad {
        let t = Two::of(
            Path::new(env!("CARGO_BIN_EXE_launcher")),
            &["drafting-desk"],
        );
        let repo = t.repo("bakery");
        plays(&t, vec![App::Says(0, answer(names))]);
        let s = t.drafts(&[&EXPORT[..], &["bakery"]].concat());
        s.is(74, &["what it wrote there is no export."]);
        assert_eq!((holds(repo).len(), holds(t.at("work")).len()), (0, 0));
    }
    let t = Two::alone();
    // They are not even waited for: this one never comes.
    let answer = answer(&["docs/desk"]);
    let without = answer.strip_suffix('x').unwrap().to_owned();
    plays(&t, vec![App::Says(0, without)]);
    let s = t.say("x");
    assert_eq!((s.code, &*s.out, &*s.err), (Some(0), "ok\n", ""));
    assert!(holds(t.at("work")).is_empty());
}

/// This Mac has the limits itself, whatever the other one sends.
#[test]
fn as_much_as_may_come_is_written_and_nothing_of_more() {
    const MOST: usize = 64 << 20;
    let few = |n: usize| vec![1; n];
    for (sizes, fits) in [
        (vec![MOST], true),
        (few(1000), true),
        (vec![MOST, 1], false),
        (few(1001), false),
    ] {
        let t = Two::of(
            Path::new(env!("CARGO_BIN_EXE_launcher")),
            &["drafting-desk"],
        );
        let repo = t.repo("bakery");
        let file = |(n, size)| json!({ "name": format!("bread/{n}"), "size": size, "modified": 1 });
        let files: Vec<_> = sizes.iter().enumerate().map(file).collect();
        let line = json!({ "answer": { "state": "ended", "exit": 0, "stdout": 3, "stderr": 0, "files": files } });
        let all = "x".repeat(sizes.iter().sum());
        plays(&t, vec![App::Says(0, format!("{line}\nok\n{all}"))]);
        let s = t.drafts(&[&EXPORT[..], &["bakery"]].concat());
        if fits {
            assert_eq!((s.code, &*s.out, &*s.err), (Some(0), "ok\n", ""));
            assert_eq!(holds(repo).len(), sizes.len());
        } else {
            s.is(74, &["what it wrote there is no export."]);
            assert!(holds(repo).is_empty());
        }
    }
}

/// Writes 701 files that all say what is in the file `v`.
const MANY: &str = r#"d="$r/$P/bread"; mkdir -p "$d/s"; V=$(cat v); i=0; while [ $i -lt 700 ]; do echo $V > "$d/s/$i"; i=$((i+1)); done; echo $V > "$d/README.md"; echo ok"#;

impl Two {
    /// The folder of the exports, with a first one.
    fn many(&self) -> PathBuf {
        let desk = PathBuf::from(self.repo("bakery")).join("docs/desk");
        self.writes("does", &format!("P=docs/desk; {OF_A_COMMAND}{MANY}"));
        self.writes("v", "0");
        assert_eq!(self.many_again().code, Some(0));
        assert_eq!(version(&desk), "0");
        desk
    }
    fn many_again(&self) -> Said {
        self.drafts(&[&EXPORT[..], &["bakery"]].concat())
    }
}

/// What the files of the export say, which has to be all there and of one version.
#[track_caller]
fn version(desk: &Path) -> String {
    let all = holds(desk.join("bread"));
    assert_eq!(all.len(), 701);
    assert!(all.iter().all(|f| f.1 == all[0].1), "of two versions");
    all[0].1.trim().into()
}

fn beside(desk: &Path) -> Vec<String> {
    let all = std::fs::read_dir(desk).unwrap().flatten();
    let all = all.map(|e| e.file_name().into_string().unwrap());
    all.filter(|n| n != "bread").collect()
}

#[test]
fn an_export_that_is_killed_leaves_the_old_one_or_the_new_one_whole() {
    let t = Two::desks();
    let desk = t.many();
    for n in 1..=20 {
        t.writes("v", &n.to_string());
        let before = version(&desk);
        let args = [&EXPORT[..], &["bakery"]].concat();
        let mut c = t.command("drafting-desk", &args).spawn().unwrap();
        // From when the writing begins, each time a little later.
        let begins = format!(".bread.millryte-{}-", c.id());
        let start = Instant::now();
        while !beside(&desk).iter().any(|n| n.starts_with(&begins)) {
            if c.try_wait().unwrap().is_some() {
                break;
            }
            assert!(start.elapsed() < LONG, "it does not begin to write");
        }
        std::thread::sleep(Duration::from_micros(n * n * 1000));
        let _ = c.kill();
        c.wait().unwrap();
        let after = version(&desk);
        assert!(after == before || after == n.to_string(), "{after}");
    }
    t.writes("v", "last");
    assert_eq!(t.many_again().code, Some(0));
    assert_eq!(version(&desk), "last");
    assert_eq!(beside(&desk), Vec::<String>::new());
}

#[test]
fn whoever_reads_an_export_while_others_replace_it_always_finds_one() {
    let t = Two::desks();
    let desk = t.many();
    let stop = Arc::new(AtomicBool::new(false));
    let (stops, readme) = (stop.clone(), desk.join("bread/README.md"));
    let reads = std::thread::spawn(move || {
        let (mut looked, mut missing) = (0, 0);
        while !stops.load(SeqCst) {
            looked += 1;
            missing += u64::from(!readme.exists());
        }
        (looked, missing)
    });
    for n in 1..4 {
        t.writes("v", &n.to_string());
        let args = [&EXPORT[..], &["bakery"]].concat();
        let start = || t.command("drafting-desk", &args).spawn().unwrap();
        let all: Vec<_> = (0..4).map(|_| start()).collect();
        for c in all {
            let s = said(c);
            assert_eq!((s.code, &*s.err), (Some(0), ""), "{s:?}");
        }
        assert_eq!(version(&desk), n.to_string());
    }
    stop.store(true, SeqCst);
    let (looked, missing) = reads.join().unwrap();
    assert!(looked > 100, "{looked}");
    assert_eq!(missing, 0);
    assert_eq!(beside(&desk), Vec::<String>::new());
}

#[test]
fn what_cannot_be_deleted_of_an_old_export_is_said_and_stops_no_other() {
    use std::os::unix::fs::PermissionsExt;
    let t = Two::desks();
    let repo = t.repo("bakery");
    let desk = PathBuf::from(&repo).join("docs/desk");
    let mode = |folder: &Path, mode| {
        std::fs::set_permissions(folder.join("mine"), PermissionsExt::from_mode(mode)).unwrap()
    };
    let lock = || {
        t.puts("bakery/docs/desk/bread/mine/a", "mine");
        mode(&desk.join("bread"), 0o555);
    };
    let one_left = |said: &str| {
        let [left] = &beside(&desk)[..] else {
            panic!("{:?}", beside(&desk))
        };
        assert!(
            said.contains(&format!("The rest is in `{}/{left}`.", desk.display())),
            "{said}"
        );
        let left = desk.join(left);
        assert_eq!(
            std::fs::read_to_string(left.join("mine/a")).unwrap(),
            "mine"
        );
        mode(&left, 0o755);
        std::fs::remove_dir_all(left).unwrap();
    };
    t.exports("old", PLAIN);
    let args = [&EXPORT[..], &["bakery"]].concat();
    assert_eq!(t.drafts(&args).code, Some(0));
    lock();
    let s = t.drafts(&args);
    s.is(0, &["drafting-desk: The export is written, but "]);
    assert!(s.out.starts_with("It is in "), "{s:?}");
    // The next one tries again, and says the same.
    let again = t.drafts(&args);
    assert_eq!((again.code, &again.err), (Some(0), &s.err));
    one_left(&s.err);

    t.exports("new", "");
    let mut agent = Session::new(&t, "millryte");
    agent.open();
    let with = json!({ "session": "bread", "repo": repo });
    lock();
    let id = agent.call("drafting_export", with.clone());
    let r = agent.answer(id);
    assert!(r["isError"] != true, "{r}");
    assert_eq!(r["content"].as_array().unwrap().len(), 2, "{r}");
    // With the rest still there.
    let id = agent.call("drafting_export", with);
    assert!(agent.text(id).starts_with("wrote "));
    one_left(r["content"][1]["text"].as_str().unwrap());
    assert_eq!(holds(&desk), package("new"));
}

/// The user has named the session or project, and only the folder of that is replaced.
#[test]
fn a_folder_that_was_not_named_stays_whatever_the_tool_wrote() {
    let t = Two::desks();
    let repo = t.repo("bakery");
    for place in ["desk", "solution"] {
        t.puts(&format!("bakery/docs/{place}/bread/a"), "old");
        t.puts(&format!("bakery/docs/{place}/oven/a"), "mine");
    }
    let before = holds(&repo);
    assert_eq!(before.len(), 4);
    let other = r#"mv "$r/$P/bread" "$r/$P/oven""#;
    let no = "This ran on Tower, but what it wrote there is no export. What was there before is unchanged.";
    t.exports("new", &format!("{other}; {PLAIN}"));
    let project = ["project", "export", "bread", "--repo", "bakery"];
    for args in [&[&EXPORT[..], &["bakery"]].concat()[..], &project] {
        t.drafts(args).is(74, &[no]);
        assert_eq!(holds(&repo), before);
    }
    t.exports("new", other);
    let mut s = Session::new(&t, "millryte");
    s.open();
    let id = s.call(
        "drafting_export",
        json!({ "session": "bread", "repo": repo }),
    );
    let said = s.text(id);
    assert!(said.contains(no), "{said}");
    assert_eq!(holds(&repo), before);
    t.no_folder_stays();
}

#[test]
fn on_a_mac_alone_an_export_is_the_same_as_ever() {
    let t = Two::alone();
    std::fs::remove_file(t.at(".millryte/mac.json")).unwrap();
    let tool = t.at("M.app/Contents/Helpers/drafting-desk");
    std::fs::remove_file(&tool).unwrap();
    symlink("/bin/echo", &tool).unwrap();
    let s = t.drafts(&["export", "--session", "a", "--repo", "nowhere", "--repo="]);
    let want = "export --session a --repo nowhere --repo=\n";
    assert_eq!((s.code, &*s.out, &*s.err), (Some(0), want, ""));
    assert_eq!(t.drafts(&["export"]).out, "export\n");
}

/// With made-up homes on both Macs, and a store that is thrown away.
#[test]
#[ignore = "needs a Drafting Desk that works for several Macs: DRAFTING_DESK=<its path> cargo test --test far a_real_drafting_desk -- --ignored"]
fn a_real_drafting_desk_exports_here_and_looks_at_it_without_opening_a_store() {
    use std::os::unix::fs::PermissionsExt;
    let real = std::env::var("DRAFTING_DESK").expect("DRAFTING_DESK");
    let t = Two::desks();
    // On the Mac with the records. Never the home of whoever runs this.
    let desk = t.there.path().join("drafting-desk");
    std::fs::remove_file(&desk).unwrap();
    std::fs::create_dir(t.there.path().join("made-up")).unwrap();
    let runs = format!("#!/bin/bash\nexport HOME=\"$PLACE/made-up\" DRAFTING_DESK_DB=\"$PLACE/made-up/desk.db\"\nexec '{real}' \"$@\"\n");
    std::fs::write(&desk, runs).unwrap();
    std::fs::set_permissions(&desk, std::fs::Permissions::from_mode(0o755)).unwrap();
    let new = Command::new(&desk)
        .args(["session", "new", "--title", "Rye bread"])
        .env_clear()
        .env("PLACE", t.there.path())
        .output()
        .unwrap();
    let new: Value = serde_json::from_slice(&new.stdout).unwrap_or_else(|e| panic!("{e}: {new:?}"));
    let session = new["slug"].as_str().unwrap();

    // The one of the joined Mac. In the place of its store is something that nobody can open as one.
    let app = t.at("M.app/Contents");
    std::fs::create_dir_all(app.join("Resources")).unwrap();
    std::fs::write(app.join("Resources/agent-tools.txt"), "drafting_export\n").unwrap();
    std::fs::remove_file(app.join("Helpers/drafting-desk")).unwrap();
    symlink(&real, app.join("Helpers/drafting-desk")).unwrap();
    let store = t.at(".drafting-desk");
    let trap = vec![("desk.db".to_string(), "this is no store ".repeat(100))];
    std::fs::create_dir(&store).unwrap();
    std::fs::write(store.join("desk.db"), &trap[0].1).unwrap();
    // It would be noticed: the same home, on a Mac alone.
    let alone = tempfile::tempdir().unwrap();
    std::fs::create_dir(alone.path().join(".drafting-desk")).unwrap();
    std::fs::write(alone.path().join(".drafting-desk/desk.db"), &trap[0].1).unwrap();
    let opens = Command::new(&real)
        .args(["session", "list"])
        .env_clear()
        .env("HOME", alone.path())
        .output()
        .unwrap();
    assert!(!opens.status.success(), "{opens:?}");

    let repo = t.repo("bakery");
    let there = format!("{repo}/docs/desk/{session}");
    let s = t.drafts(&["export", "--session", session, "--repo", "bakery"]);
    assert_eq!(s.code, Some(0), "{s:?}");
    let v: Value = serde_json::from_str(&s.out).unwrap_or_else(|e| panic!("{e}: {s:?}"));
    assert_eq!(v["dir"], there);
    let mut agent = Session::new(&t, "millryte");
    agent.open();
    let id = agent.call(
        "drafting_export",
        json!({ "session": session, "repo": repo }),
    );
    let text = agent.text(id);
    let v: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"));
    assert_eq!(v["dir"], there);

    let calls = t.link.numbers("call").len();
    assert_eq!(calls, 2);
    let mut looks = |t: &Two| {
        let s = t.drafts(&["verify", &there]);
        let command: Value = serde_json::from_str(&s.out).unwrap_or_else(|e| panic!("{e}: {s:?}"));
        let id = agent.call("drafting_export", json!({ "verify": there }));
        let text = agent.text(id);
        let tool: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"));
        assert_eq!(command["ok"], tool["ok"]);
        tool["ok"].as_bool().unwrap()
    };
    assert!(looks(&t));
    assert_eq!(holds(&store), trap);
    // Without a store none is made, and a package that was changed is still noticed.
    std::fs::remove_dir_all(&store).unwrap();
    std::fs::write(format!("{there}/README.md"), "other").unwrap();
    assert!(!looks(&t));
    assert!(!store.exists());
    assert_eq!(t.link.numbers("call").len(), calls);
}
