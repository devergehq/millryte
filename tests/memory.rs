//! How much of this Mac's memory one approved Mac can take with its calls. **One test and nothing beside it:** it asks for what the whole
//! process holds.

use millryte::across::calls::Calls;
use millryte::across::check::{Approved, Mac};
use millryte::across::link::Socket;
use millryte::across::run::{Runner, Tool};
use millryte::across::serve::Records;
use serde_json::{json, Value};
use std::alloc::{GlobalAlloc, Layout, System};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

const LAPTOP: &str = "3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a";
const TOWER: &str = "c01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01d";
const MB: usize = 1 << 20;

struct All;
impl Approved for All {
    fn while_approved<T>(&self, _: &str, f: impl FnOnce(&Mac) -> T) -> Option<T> {
        let (name, sign_off) = ("Laptop".into(), false);
        Some(f(&Mac { name, sign_off }))
    }
}

/// Bytes that this process has asked for and not given back. Not what `ps` shows: that keeps what was given back for a while.
fn in_use() -> usize {
    #[repr(C)]
    #[derive(Default)]
    struct Stats {
        blocks: u32,
        in_use: usize,
        most: usize,
        taken: usize,
    }
    extern "C" {
        fn malloc_zone_statistics(zone: *const std::ffi::c_void, to: *mut Stats);
    }
    let mut s = Stats::default();
    // Of all zones together.
    unsafe { malloc_zone_statistics(std::ptr::null(), &mut s) };
    s.in_use
}

/// Counts what Rust asks for, to know the most that was there at one time. What is given back at once does not show in `in_use`.
struct Counts;
static NOW: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);

fn more(n: usize) {
    MOST.fetch_max(NOW.fetch_add(n, SeqCst) + n, SeqCst);
}

unsafe impl GlobalAlloc for Counts {
    unsafe fn alloc(&self, of: Layout) -> *mut u8 {
        more(of.size());
        System.alloc(of)
    }
    unsafe fn dealloc(&self, at: *mut u8, of: Layout) {
        NOW.fetch_sub(of.size(), SeqCst);
        System.dealloc(at, of)
    }
    unsafe fn realloc(&self, at: *mut u8, of: Layout, size: usize) -> *mut u8 {
        more(size);
        NOW.fetch_sub(of.size(), SeqCst);
        System.realloc(at, of, size)
    }
}

#[global_allocator]
static ALL: Counts = Counts;

/// The most that was there at one time while `f` ran, beyond what was there before.
fn most(f: impl FnOnce()) -> usize {
    let before = NOW.load(SeqCst);
    MOST.store(before, SeqCst);
    f();
    MOST.load(SeqCst).saturating_sub(before)
}

struct Place {
    dir: tempfile::TempDir,
    records: Arc<Records<All>>,
}

impl Place {
    fn new() -> Place {
        let dir = tempfile::tempdir().unwrap();
        let (home, program) = (dir.path().join("home"), dir.path().join("floor"));
        std::fs::create_dir(&home).unwrap();
        let tool = concat!(env!("CARGO_MANIFEST_DIR"), "/src/across/stand-in.sh");
        std::os::unix::fs::symlink(tool, &program).unwrap();
        let place = dir.path().to_str().unwrap().to_owned();
        let env = [("PLACE".into(), place)].into();
        let tools = [("floor".into(), Tool { program, env })].into();
        let calls = Arc::new(Calls::open(&home).unwrap());
        let records = Records::new(Runner::new(home, tools, calls), All, TOWER.into());
        records.connected(1);
        let records = Arc::new(records);
        Place { dir, records }
    }

    /// One stream, on which this was said.
    fn says(&self, line: &str) -> UnixStream {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        let records = self.records.clone();
        std::thread::spawn(move || records.serve(LAPTOP, 1, Box::new(Socket(theirs))));
        ours.write_all(line.as_bytes()).unwrap();
        ours.write_all(b"\n").unwrap();
        ours
    }

    /// Until each of these calls has written its line. If not, it says what they were answered instead.
    fn all_run(&self, file: &str, calls: &[UnixStream]) {
        let end = Instant::now() + Duration::from_secs(20);
        let there = || lines(&self.dir.path().join(file));
        while there() != calls.len() {
            if Instant::now() > end {
                let said = calls.iter().map(|s| {
                    s.set_nonblocking(true).unwrap();
                    let (mut s, mut some) = (s, [0; 300]);
                    let n = s.read(&mut some).unwrap_or_default();
                    String::from_utf8_lossy(&some[..n]).into_owned()
                });
                let said: Vec<_> = said.collect();
                panic!("{} of {} run: {said:?}", there(), calls.len());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn call(n: usize, more: Value) -> Value {
    let from = json!({ "project": "bakery", "session": "a" });
    let mut call =
        json!({ "number": format!("{n:032x}"), "tool": "floor", "start_within": 41, "from": from });
    let all = more.as_object().unwrap().clone();
    call.as_object_mut().unwrap().extend(all);
    json!({ "call": call })
}

fn lines(at: &Path) -> usize {
    std::fs::read_to_string(at).map_or(0, |s| s.lines().count())
}

/// The first line of what it is answered.
fn line(s: &UnixStream) -> String {
    let (mut s, mut all, mut one) = (Socket(s), vec![], [0]);
    while s.read(&mut one).unwrap() == 1 && one[0] != b'\n' {
        all.push(one[0]);
    }
    String::from_utf8(all).unwrap()
}

#[test]
fn one_mac_can_only_take_so_much_memory() {
    let p = Place::new();
    let loops = "while [ ! -e go ] && kill -0 $PPID; do sleep 0.1; done";
    let small = || vec![json!({ "": 0 }); 140_000];

    // As many long lines as it may have there, each nearly all a field that nobody knows.
    let does = format!("echo x >> held; {loops}");
    let of = json!({ "kind": "command", "command": "say", "args": [["", does]], "more": small() });
    let all: Vec<String> = (0..8).map(|n| call(n, of.clone()).to_string()).collect();
    let size: usize = all.iter().map(String::len).sum();
    assert!(size > 7 * MB && size < 8 * MB, "{size}");
    drop(of);
    let before = in_use();
    let waits: Vec<_> = all.iter().map(|l| p.says(l)).collect();
    p.all_run("held", &waits);
    let unknown = in_use().saturating_sub(before);
    std::fs::write(p.dir.path().join("go"), "").unwrap();
    waits
        .iter()
        .for_each(|s| assert!(line(s).contains("ended")));
    drop((waits, all));
    std::fs::remove_file(p.dir.path().join("go")).unwrap();

    // And with as much in what an agent gives its tool as is allowed.
    let script = format!(
        "echo x >> called; {loops}; echo '{{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{{}}}}'; exit"
    );
    std::fs::write(p.dir.path().join("call"), script).unwrap();
    let of = |n| {
        let body = json!({ "follow": vec![0; 58_000] });
        let of = json!({ "kind": "tool", "command": "floor_join", "arguments": body });
        call(n, of).to_string()
    };
    let all: Vec<String> = (10..18).map(of).collect();
    let before = in_use();
    let waits: Vec<_> = all.iter().map(|l| p.says(l)).collect();
    p.all_run("called", &waits);
    let known = in_use().saturating_sub(before);
    std::fs::write(p.dir.path().join("go"), "").unwrap();
    waits.iter().for_each(|s| assert!(!line(s).is_empty()));
    drop((waits, all));

    // Whatever is in a line, not much is made of it before it is weighed.
    let parts = Value::from(small()).to_string();
    let read = [("args", format!("[{parts}]")), ("arguments", parts)].map(|(of, parts)| {
        let line = format!(r#"{{"call":{{"number":"1","{of}":{parts},"{of}":[]}}}}"#);
        assert!(
            line.len() > MB * 9 / 10 && line.len() < MB,
            "{}",
            line.len()
        );
        most(|| assert!(self::line(&p.says(&line)).contains("malformed")))
    });

    // Many ask for one large answer, and none reads more of it than its first line.
    const LARGE: usize = 16 * MB;
    let of = json!({ "kind": "command", "command": "say", "args": [["", format!("head -c {LARGE} /dev/zero")]] });
    let mut s = p.says(&call(20, of).to_string());
    std::io::copy(&mut Socket(&mut s), &mut std::io::sink()).unwrap();
    let ask = json!({ "ask": { "number": format!("{:032x}", 20), "age": 1 } }).to_string();
    let before = in_use();
    let slow: Vec<_> = (0..40).map(|_| p.says(&ask)).collect();
    slow.iter()
        .for_each(|s| assert!(line(s).contains(&LARGE.to_string())));
    std::thread::sleep(Duration::from_millis(500));
    let answers = in_use().saturating_sub(before);

    drop(slow);

    // Many commands that have said a lot, and still run.
    const SPEAK: usize = 40;
    let _ = std::fs::remove_file(p.dir.path().join("go"));
    let does = format!("head -c {} /dev/zero; echo x >> spoke; {loops}", 2 * MB);
    let of = json!({ "kind": "command", "command": "say", "args": [["", does]] });
    let all: Vec<String> = (30..30 + SPEAK)
        .map(|n| call(n, of.clone()).to_string())
        .collect();
    let mut waits = vec![];
    let speak = most(|| {
        waits = all.iter().map(|l| p.says(l)).collect();
        p.all_run("spoke", &waits);
    });
    std::fs::write(p.dir.path().join("go"), "").unwrap();
    waits
        .iter()
        .for_each(|s| assert!(line(s).contains(&(2 * MB).to_string())));

    println!(
        "The most while {SPEAK} commands say 2 MB each: {} KB",
        speak / 1024
    );
    println!("8 calls with 1 MB that nobody knows: {} KB", unknown / 1024);
    println!(
        "8 calls with as many small parts as they may have: {} KB",
        known / 1024
    );
    println!(
        "40 that read an answer of 16 MB slowly: {} KB",
        answers / 1024
    );
    println!(
        "The most while a line of 1 MB is read: {} KB",
        read[0].max(read[1]) / 1024
    );
    assert!(read.iter().all(|n| *n < 8 * MB), "{read:?}");
    assert!(unknown < 2 * MB, "{unknown}");
    assert!(known < 32 * MB, "{known}");
    assert!(answers < 8 * MB, "{answers}");
    assert!(speak < 16 * MB, "{speak}");
}
