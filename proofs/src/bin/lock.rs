//! Proof: one lock for every command, with an update that waits for them and never cuts one off.
//!
//! `cargo run --bin lock` plays the updater, on a folder of its own. It starts itself again as the
//! launcher, as commands, as an app that hands over, and as a helper. See docs/tool-agreement.md, part 4.
// Some children are left running on purpose: what happens to them is what is being checked.
#![allow(clippy::zombie_processes)]

use millryte_proofs::{alive, close_on_exec, soon, Checks};
use serde_json::{json, Value};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const FD: &str = "MILLRYTE_LOCK_FD";
const SWAPS: &str = "MILLRYTE_SWAPS";
const MS: Duration = Duration::from_millis(1);

fn home() -> PathBuf {
    std::env::var_os("PROOF_HOME").expect("PROOF_HOME").into()
}

fn open_lock() -> File {
    // Created if missing, never replaced: a new file in its place would be a second lock.
    let o = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(home().join("lock"));
    o.unwrap()
}

fn flock(f: &File, how: i32) -> bool {
    unsafe { libc::flock(f.as_raw_fd(), how | libc::LOCK_NB) == 0 }
}

// ---------------------------------------------------------------- the journal

fn write_journal(state: &str, swaps: i64, store_changes: bool) {
    let stores = if store_changes {
        json!([{ "tool": "floor", "from": 4, "to": 5 }])
    } else {
        json!([])
    };
    let text = json!({ "format": 1, "state": state, "swaps": swaps, "stores": stores }).to_string();
    let (new, real) = (home().join("journal.new"), home().join("journal.json"));
    let mut f = File::create(&new).unwrap();
    f.write_all(text.as_bytes()).unwrap();
    f.sync_all().unwrap(); // F_FULLFSYNC on macOS
    std::fs::rename(&new, &real).unwrap();
    File::open(home()).unwrap().sync_all().unwrap();
}

/// Whether commands must wait, and how many times the app in place has changed.
fn journal() -> (bool, i64) {
    let Ok(text) = std::fs::read_to_string(home().join("journal.json")) else {
        return (false, 0);
    };
    let v: Value = serde_json::from_str(&text).unwrap_or_default();
    let swaps = v["swaps"].as_i64().unwrap_or(0);
    let wait = match v["state"].as_str() {
        _ if v["format"] != 1 => true,
        Some("none" | "trying" | "done") => false,
        Some("holding" | "backing_up" | "ready" | "swapped" | "going_back") => {
            v["stores"] != json!([])
        }
        _ => true, // not understood: wait, never write
    };
    (wait, swaps)
}

// ---------------------------------------------------------------- the launcher

/// The lock file this process was handed by a command that holds the lock. The variable only says where to
/// look. A later program that still carries the variable no longer has the file open there.
fn handed_on() -> bool {
    let Some(fd) = std::env::var(FD).ok().and_then(|v| v.parse::<i32>().ok()) else {
        return false;
    };
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // Asked before any file is opened, which could land on a stale number and match.
    let open = fd > 2 && unsafe { libc::fstat(fd, &mut st) } == 0;
    let Ok(mine) = std::fs::metadata(home().join("lock")) else {
        return false;
    };
    open && (st.st_dev as u64, st.st_ino) == (mine.dev(), mine.ino())
}

fn launch(args: &[String]) -> ! {
    let limit = std::env::var("PROOF_PATIENCE").map_or(60_000, |v| v.parse().unwrap());
    let start = Instant::now();
    let passed = handed_on();
    // Always a lock of its own, also when one was handed on. The two are then let go separately.
    let lock = open_lock();
    let swaps = loop {
        if flock(&lock, libc::LOCK_SH) {
            // Read after taking the lock. Before it, the answer could be out of date by now.
            let (hold, swaps) = journal();
            if passed || !hold {
                break swaps;
            }
            flock(&lock, libc::LOCK_UN);
        }
        if start.elapsed() > limit * MS {
            eprintln!("an update is running, try again in a minute");
            std::process::exit(75);
        }
        std::thread::sleep(20 * MS);
    };
    let fd = lock.into_raw_fd();
    close_on_exec(fd, false);
    let e = Command::new(std::env::current_exe().unwrap())
        .arg("tool")
        .args(args)
        .env(FD, fd.to_string())
        .env(SWAPS, swaps.to_string())
        .exec();
    panic!("{e}")
}

// ---------------------------------------------------------------- commands

fn say(s: &str) {
    println!("{s}");
    std::io::stdout().flush().unwrap();
}

fn tool(args: &[String]) {
    let fd: i32 = std::env::var(FD).unwrap().parse().unwrap();
    // First thing: nothing this tool starts keeps the lock, unless it is one of the four tools.
    if args[0] != "leaky" {
        close_on_exec(fd, true);
    }
    let mut line = String::new();
    match args[0].as_str() {
        "quick" => say("ran"),
        "hold" => {
            say("in");
            let _ = std::io::stdin().read_line(&mut line);
        }
        // The rulebook calling the Floor.
        "calls" => {
            say("in");
            let _ = std::io::stdin().read_line(&mut line);
            close_on_exec(fd, false);
            let out = launcher(&["quick"])
                .env(FD, fd.to_string())
                .output()
                .unwrap();
            say(String::from_utf8_lossy(&out.stdout).trim());
        }
        // `git` leaving something running behind it.
        "tidy" | "leaky" => {
            let c = Command::new("/bin/sleep")
                .arg("1")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            say(&c.id().to_string());
        }
        // `inbox --wait`: holds the lock and the store only while it looks.
        "wait" => {
            let lock = unsafe { File::from_raw_fd(fd) };
            // From the launcher, read before it chose the version to run.
            let began: i64 = std::env::var(SWAPS).unwrap().parse().unwrap();
            say("waiting");
            loop {
                let store = File::open(home().join("store.db")).unwrap();
                let found =
                    std::fs::read_to_string(home().join("store.db")).unwrap() == "something new";
                drop(store);
                flock(&lock, libc::LOCK_UN);
                if found {
                    return say("found");
                }
                loop {
                    std::thread::sleep(20 * MS);
                    if flock(&lock, libc::LOCK_SH) {
                        let (hold, swaps) = journal();
                        if hold {
                            flock(&lock, libc::LOCK_UN);
                            continue;
                        }
                        if swaps != began {
                            return say("updated, start me again");
                        }
                        break;
                    }
                }
            }
        }
        // An idle MCP server, with the process in front of it: no lock, the store open, the journal read every second.
        "idle" => {
            unsafe { libc::close(fd) };
            let _store = File::open(home().join("store.db")).unwrap();
            say("idle");
            while !journal().0 {
                std::thread::sleep(1000 * MS);
            }
        }
        other => panic!("{other}"),
    }
}

fn launcher(args: &[&str]) -> Command {
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.arg("launch")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

struct Run(Child, BufReader<std::process::ChildStdout>);

impl Run {
    fn new(mut c: Command) -> Self {
        let mut c = c.spawn().unwrap();
        let out = BufReader::new(c.stdout.take().unwrap());
        Run(c, out)
    }
    fn line(&mut self) -> String {
        let mut s = String::new();
        self.1.read_line(&mut s).unwrap();
        s.trim().to_string()
    }
    fn go(&mut self) {
        let _ = self.0.stdin.take().unwrap().write_all(b"\n");
    }
    fn ended(&mut self) -> bool {
        self.0.try_wait().unwrap().is_some()
    }
}

// ---------------------------------------------------------------- handing the lock from the app to the helper

fn send_fd(s: &UnixStream, fd: i32) {
    unsafe {
        let mut byte = [1u8];
        let mut iov = libc::iovec {
            iov_base: byte.as_mut_ptr().cast(),
            iov_len: 1,
        };
        let mut space = [0u64; 4];
        let mut m: libc::msghdr = std::mem::zeroed();
        m.msg_iov = &mut iov;
        m.msg_iovlen = 1;
        m.msg_control = space.as_mut_ptr().cast();
        m.msg_controllen = libc::CMSG_SPACE(4) as _;
        let h = libc::CMSG_FIRSTHDR(&m);
        (*h).cmsg_level = libc::SOL_SOCKET;
        (*h).cmsg_type = libc::SCM_RIGHTS;
        (*h).cmsg_len = libc::CMSG_LEN(4) as _;
        libc::CMSG_DATA(h).cast::<i32>().write_unaligned(fd);
        assert_eq!(
            libc::sendmsg(s.as_raw_fd(), &m, 0),
            1,
            "{}",
            std::io::Error::last_os_error()
        );
    }
}

fn receive_fd(s: &UnixStream) -> OwnedFd {
    unsafe {
        let mut byte = [0u8];
        let mut iov = libc::iovec {
            iov_base: byte.as_mut_ptr().cast(),
            iov_len: 1,
        };
        let mut space = [0u64; 4];
        let mut m: libc::msghdr = std::mem::zeroed();
        m.msg_iov = &mut iov;
        m.msg_iovlen = 1;
        m.msg_control = space.as_mut_ptr().cast();
        m.msg_controllen = std::mem::size_of_val(&space) as _;
        assert_eq!(libc::recvmsg(s.as_raw_fd(), &mut m, 0), 1);
        let h = libc::CMSG_FIRSTHDR(&m);
        assert!(!h.is_null() && (*h).cmsg_type == libc::SCM_RIGHTS);
        let fd = OwnedFd::from_raw_fd(libc::CMSG_DATA(h).cast::<i32>().read_unaligned());
        close_on_exec(fd.as_raw_fd(), true);
        fd
    }
}

/// Takes the lock, hands it to the helper, waits for "I have it", and quits for the swap.
fn app() {
    let lock = open_lock();
    assert!(flock(&lock, libc::LOCK_EX));
    let mut s = UnixStream::connect(home().join("helper.sock")).unwrap();
    send_fd(&s, lock.as_raw_fd());
    s.read_exact(&mut [0u8]).unwrap();
}

/// Not the app's child: in the real thing macOS starts it.
fn helper() {
    let l = UnixListener::bind(home().join("helper.sock")).unwrap();
    say("ready");
    let (mut s, _) = l.accept().unwrap();
    let _lock = receive_fd(&s);
    s.write_all(&[1]).unwrap();
    say("have it");
    let _ = std::io::stdin().read_line(&mut String::new());
}

/// The programs that have the store, its `-wal` or its `-shm` open, by asking macOS and not the programs. No answer
/// within `limit` is an error, with the program that was being asked about.
///
/// The question goes through a program of its own: one about a program that is stuck in the kernel gets the one who asks
/// stuck too. It does not get the lock file: Rust opens every file close-on-exec. With no answer, the caller ends it with
/// SIGKILL.
fn who_has_open(asker: Command, limit: Duration) -> (Result<Vec<i32>, Option<i32>>, Child) {
    let Run(child, out) = Run::new(asker);
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in out.lines().map_while(Result::ok) {
            let _ = tell.send(line);
        }
    });
    let (until, mut asking, mut open) = (Instant::now() + limit, None, vec![]);
    loop {
        let left = until.saturating_duration_since(Instant::now());
        // Out of time, or it ended without having asked about them all.
        let Ok(line) = told.recv_timeout(left) else {
            return (Err(asking), child);
        };
        match line.split_once(' ') {
            Some(("ask", pid)) => asking = pid.parse().ok(),
            Some(("open", pid)) => open.push(pid.parse().unwrap()),
            _ => return (Ok(open), child),
        }
    }
}

/// `asker <store>`: says which program it is about to ask about, before it does.
fn asker(store: &str) {
    let mut files = vec![];
    for end in ["", "-wal", "-shm"] {
        match std::fs::metadata(format!("{store}{end}")) {
            Ok(f) => files.push((f.dev() as u32, f.ino())),
            // Nobody has it open. After a clean close the last two are gone.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => panic!("{store}{end}: {e}"),
        }
    }
    let mut pids = vec![0i32; 1 << 16];
    let room = std::mem::size_of_val(&pids[..]) as i32;
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), room) };
    assert!(n > 0, "no list of programs");
    let stuck = std::env::var("PROOF_STUCK_AT").ok();
    for pid in &pids[..n as usize] {
        say(&format!("ask {pid}"));
        if stuck.as_deref() == Some(&pid.to_string()) {
            std::thread::sleep(3600 * 1000 * MS);
        }
        if has_open(*pid, &files) {
            say(&format!("open {pid}"));
        }
    }
    say("end");
}

/// What macOS answers, or 0 for an error that means "go on to the next one". Any other error is no answer, so it ends the
/// one who asks.
fn answered(pid: i32, go_on: &[i32], ask: impl FnOnce() -> i32) -> i32 {
    // macOS answers 0 both for an error and for a program with no files.
    unsafe { *libc::__error() = 0 };
    let n = ask();
    let e = std::io::Error::last_os_error();
    let error = e.raw_os_error().filter(|e| n <= 0 && *e != 0);
    assert!(
        error.is_none_or(|e| go_on.contains(&e)),
        "program {pid}: {e}"
    );
    n.max(0)
}

/// Whether a program has one of these files open, by device and inode.
fn has_open(pid: i32, files: &[(u32, u64)]) -> bool {
    // `struct vnode_fdinfo` of <sys/proc_info.h>, which the libc crate does not have.
    #[repr(C)]
    struct Found {
        file: [u64; 3],
        vnode: libc::vnode_info,
    }
    const PROC_PIDFDVNODEINFO: i32 = 1;

    let none = libc::proc_fdinfo {
        proc_fd: 0,
        proc_fdtype: 0,
    };
    let mut fds = vec![none; 1024];
    let n = loop {
        let room = std::mem::size_of_val(&fds[..]) as i32;
        let to = fds.as_mut_ptr().cast();
        let n = answered(pid, &[libc::ESRCH, libc::EPERM], || unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, to, room)
        });
        // Full: there may be more.
        if n < room {
            break n;
        }
        fds.resize(fds.len() * 4, none);
    };
    fds[..n as usize / std::mem::size_of_val(&none)]
        .iter()
        .filter(|f| f.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32)
        .any(|f| {
            let mut found: Found = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of::<Found>() as i32;
            let to = (&raw mut found).cast();
            // Closed meanwhile, or a file this program may not see. That is not the store: it has just read the store's
            // own device and inode.
            let gone = [
                libc::EBADF,
                libc::ENOENT,
                libc::ENOTSUP,
                libc::ESRCH,
                libc::EPERM,
            ];
            let n = answered(pid, &gone, || unsafe {
                libc::proc_pidfdinfo(pid, f.proc_fd, PROC_PIDFDVNODEINFO, to, size)
            });
            assert!(n == 0 || n == size, "program {pid}: {n} bytes");
            let stat = &found.vnode.vi_stat;
            n == size && files.contains(&(stat.vst_dev, stat.vst_ino))
        })
}

// ---------------------------------------------------------------- the checks

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("launch") => launch(&args[1..]),
        Some("tool") => return tool(&args[1..]),
        Some("app") => return app(),
        Some("helper") => return helper(),
        Some("asker") => return asker(&args[1]),
        _ => {}
    }
    let dir = std::fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!("millryte-proof-lock-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::env::set_var("PROOF_HOME", &dir);
    std::env::remove_var(FD);
    std::fs::write(dir.join("store.db"), "nothing yet").unwrap();
    let c = Checks::default();
    let updater = open_lock();
    let take = |limit: u32| soon(limit * MS, || flock(&updater, libc::LOCK_EX));
    let give = || assert!(flock(&updater, libc::LOCK_UN));
    let me = |role: &str| {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.arg(role).stdin(Stdio::piped()).stdout(Stdio::piped());
        c
    };

    let (mut a, mut b) = (Run::new(launcher(&["hold"])), Run::new(launcher(&["hold"])));
    c.that(
        "two commands run at once",
        a.line() == "in" && b.line() == "in",
    );
    c.that("an update cannot start while they run", !take(200));
    a.go();
    b.go();
    c.that("it can once they have ended", take(2000));
    let mut d = Run::new(launcher(&["quick"]));
    std::thread::sleep(200 * MS);
    let held = !d.ended();
    give();
    c.that(
        "a command started meanwhile waits, then runs",
        held && d.line() == "ran",
    );
    assert!(take(2000));
    let out = launcher(&["quick"])
        .env("PROOF_PATIENCE", "200")
        .output()
        .unwrap();
    c.that(
        "one that waits too long stops with 75 and has not run",
        out.status.code() == Some(75) && out.stdout.is_empty(),
    );
    give();

    // The rulebook is running when an update asks for quiet, and only then calls the Floor.
    let mut r = Run::new(launcher(&["calls"]));
    r.line();
    write_journal("holding", 7, true);
    let mut other = Run::new(launcher(&["quick"]));
    std::thread::sleep(200 * MS);
    let others_wait = !other.ended();
    r.go();
    c.that(
        "a command started by one that holds the lock passes straight through",
        r.line() == "ran",
    );
    c.that(
        "while an unrelated one waits, though the lock itself is free to share",
        others_wait && !other.ended(),
    );
    r.0.wait().unwrap();
    let mut stale = launcher(&["quick"]);
    stale.env("PROOF_PATIENCE", "200");
    let no_file = (3..10).all(|n| {
        let o = stale.env(FD, n.to_string()).output().unwrap();
        o.status.code() == Some(75)
    });
    let not_it = stale.env(FD, "0").output().unwrap().status.code();
    c.that(
        "the variable alone, without the open file, opens nothing",
        no_file && not_it == Some(75),
    );
    write_journal("done", 8, true);
    c.that(
        "the waiting one runs when the journal says done",
        other.line() == "ran",
    );

    write_journal("swapped", 8, false);
    c.that(
        "when no store changes version, no command waits",
        launcher(&["quick"]).output().unwrap().status.success(),
    );
    std::fs::write(dir.join("journal.json"), "{ half").unwrap();
    let code = launcher(&["quick"])
        .env("PROOF_PATIENCE", "200")
        .output()
        .unwrap()
        .status
        .code();
    c.that(
        "a journal that cannot be read makes commands wait, not write",
        code == Some(75),
    );
    write_journal("done", 8, true);

    let mut k = Run::new(launcher(&["hold"]));
    k.line();
    let before = !take(100);
    k.0.kill().unwrap();
    k.0.wait().unwrap();
    c.that("a command killed with SIGKILL lets go", before && take(500));
    give();

    let mut t = Run::new(launcher(&["tidy"]));
    let left: i32 = t.line().parse().unwrap();
    t.0.wait().unwrap();
    c.that(
        "a program left behind by a command does not keep the lock",
        alive(left) && take(300),
    );
    give();
    let mut t = Run::new(launcher(&["leaky"]));
    let left: i32 = t.line().parse().unwrap();
    t.0.wait().unwrap();
    c.that(
        "(control: it does if the tool forgets close-on-exec)",
        alive(left) && !take(300),
    );
    assert!(take(3000));
    give();

    let mut w = Run::new(launcher(&["wait"]));
    w.line();
    std::thread::sleep(100 * MS);
    c.that("a waiting command does not hold up an update", take(1000));
    write_journal("holding", 8, true);
    std::thread::sleep(100 * MS);
    let store = dir.join("store.db");
    let ask = || {
        let mut c = me("asker");
        c.arg(&store);
        c
    };
    let open = || {
        let (answer, mut asker) = who_has_open(ask(), 20 * 1000 * MS);
        asker.wait().unwrap();
        answer.expect("no answer")
    };
    c.that(
        "and has the store closed while it waits",
        !w.ended() && open().is_empty(),
    );
    std::fs::write(dir.join("journal.json"), "{ half").unwrap();
    give();
    std::thread::sleep(200 * MS);
    c.that(
        "it keeps waiting while the journal cannot be read",
        !w.ended(),
    );
    write_journal("done", 8, true);
    std::thread::sleep(200 * MS);
    c.that(
        "it carries on after an update that was called off",
        !w.ended(),
    );
    write_journal("done", 9, true);
    c.that(
        "it ends with \"updated, start me again\" after one that was finished",
        w.line() == "updated, start me again",
    );

    // An update with no store change that is put back. A command begins on the new version, in between.
    write_journal("swapped", 10, false);
    let mut w = Run::new(launcher(&["wait"]));
    w.line();
    write_journal("going_back", 10, false);
    std::thread::sleep(100 * MS);
    let ran_on = !w.ended();
    write_journal("done", 11, false);
    write_journal("none", 11, false);
    c.that(
        "a command that began on a version that was put back ends too",
        ran_on && w.line() == "updated, start me again",
    );

    // An idle MCP server holds no lock, so the lock is free at once and the store is not.
    let mut m = Run::new(launcher(&["idle"]));
    m.line();
    write_journal("holding", 11, true);
    let locked = take(1000);
    c.that(
        "(control: one look finds an idle MCP server's store still open)",
        locked && !open().is_empty(),
    );
    c.that(
        "looking again finds it closed",
        soon(3000 * MS, || open().is_empty()),
    );
    m.0.wait().unwrap();
    give();

    // Something that has the store open and knows nothing of the lock.
    let old = File::open(&store).unwrap();
    c.that(
        "an old program with a store open is found, without its help",
        open() == [std::process::id() as i32],
    );
    drop(old);
    let wal = dir.join("store.db-wal");
    let missing = !wal.exists() && open().is_empty();
    let old = File::create(&wal).unwrap();
    c.that(
        "a missing -wal counts as not open, and one that a program has open is found",
        missing && open() == [std::process::id() as i32],
    );
    drop(old);
    std::fs::remove_file(&wal).unwrap();

    // The one who asks gets stuck. A stand-in: a program cannot be made to get stuck in the kernel.
    let lock = open_lock();
    assert!(soon(3000 * MS, || flock(&lock, libc::LOCK_EX)));
    let mine = std::process::id();
    let mut stuck = ask();
    stuck.env("PROOF_STUCK_AT", mine.to_string());
    let (answer, mut asker) = who_has_open(stuck, 5000 * MS);
    c.that(
        "no answer in time is not taken for \"nobody\", and says which program was asked about",
        answer == Err(Some(mine as i32)),
    );
    // Closed and not unlocked, or it would be free for everyone who has it open.
    drop(lock);
    c.that(
        "the one who asks does not keep the lock while it is stuck",
        asker.try_wait().unwrap().is_none() && take(500),
    );
    give();
    asker.kill().unwrap();
    asker.wait().unwrap();

    // Hand over. The helper is not the app's child, so the open file goes over a socket.
    write_journal("swapped", 9, true);
    let mut h = Run::new(me("helper"));
    h.line();
    let mut app = me("app").spawn().unwrap();
    let mut free = 0;
    while app.try_wait().unwrap().is_none() {
        // Before the app takes it the lock is free, so only count from when the helper has it.
        std::thread::sleep(5 * MS);
    }
    let has = h.line() == "have it";
    for _ in 0..100 {
        if flock(&updater, libc::LOCK_SH) {
            free += 1;
            give();
        }
        std::thread::sleep(MS);
    }
    c.that(
        "the app hands the lock to the helper and quits, and the lock is still held",
        has && free == 0,
    );
    h.0.kill().unwrap();
    h.0.wait().unwrap();
    let freed = take(500);
    give();
    let code = launcher(&["quick"])
        .env("PROOF_PATIENCE", "200")
        .output()
        .unwrap()
        .status
        .code();
    c.that(
        "a helper that is killed lets go, and the journal still keeps commands out",
        freed && code == Some(75),
    );

    std::fs::remove_dir_all(&dir).unwrap();
    c.finish()
}
