//! Proof: the app holds a tool's port on both loopback addresses and hands it over.
//!
//! `cargo run --bin ports` plays the app. It starts itself again as `ports app` (an app that will be
//! killed) and `ports tool` (a tool). See docs/tool-agreement.md, parts 1 and 2.
// Some children are left running on purpose: what happens to them is what is being checked.
#![allow(clippy::zombie_processes)]

use millryte_proofs::{accept, alive, close_on_exec, soon, Checks};
use std::io::{BufRead, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const SEC: Duration = Duration::from_secs(1);

// ---------------------------------------------------------------- the app's half

/// One port, on both addresses, or neither.
fn hold(port: u16) -> std::io::Result<[TcpListener; 2]> {
    let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let port = v4.local_addr()?.port();
    let v6 = TcpListener::bind((Ipv6Addr::LOCALHOST, port))?;
    Ok([v4, v6])
}

/// Start the tool: the listeners become its 3 and 4, and its standard input is the pipe to the app.
fn start(l: &[TcpListener; 2], extra: &[&str]) -> Child {
    let port = l[0].local_addr().unwrap().port();
    let line = start_line(&format!("http://floor.localhost:{port}"), None, true);
    start_at(l, extra, &line, false)
}

fn start_line(address: &str, hostname: Option<&str>, changes: bool) -> String {
    let line = serde_json::json!({
        "agreement": 1, "ports": [3, 4], "address": address, "hostname": hostname, "changes": changes
    });
    format!("{line}\n")
}

fn start_at(l: &[TcpListener; 2], extra: &[&str], line: &str, safe: bool) -> Child {
    let fds = [l[0].as_raw_fd(), l[1].as_raw_fd()];
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.arg("tool").args(extra).stdin(Stdio::piped());
    c.env_remove("MILLRYTE_SAFE_MODE");
    if safe {
        c.env("MILLRYTE_SAFE_MODE", "1");
    }
    unsafe {
        c.pre_exec(move || {
            // Copies first, well out of the way, so that neither can land on the other's number.
            let a = libc::fcntl(fds[0], libc::F_DUPFD, 100);
            let b = libc::fcntl(fds[1], libc::F_DUPFD, 100);
            // dup2 also clears close-on-exec on the new number. The copies must not reach the tool.
            for (from, to) in [(a, 3), (b, 4)] {
                if from < 0 || libc::dup2(from, to) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                libc::close(from);
            }
            Ok(())
        });
    }
    let mut child = c.spawn().unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(line.as_bytes())
        .unwrap();
    child
}

/// This stand-in is the Floor. A copy may have a name of its own, but never another real tool's: browsers do not
/// keep cookies apart by port, so it would overwrite that tool's sign-in.
fn accepts(address: &str, port: u16, safe: bool, changes: bool) -> bool {
    const TOOLS: [&str; 4] = ["drafting-desk", "review-desk", "floor", "rulebook"];
    let end = format!(".localhost:{port}");
    let Some(name) = address
        .strip_prefix("http://")
        .and_then(|a| a.strip_suffix(end.as_str()))
    else {
        return false;
    };
    let label = (1..=63).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    match name {
        // In safe mode only a trial has the tool's own name, and a trial never takes changes.
        "floor" => !safe || !changes,
        _ => safe && label && !TOOLS.contains(&name),
    }
}

/// What the app answers while the tool is stopped, for as long as `during` runs.
fn not_running<T>(l: &[TcpListener; 2], during: impl FnOnce() -> T) -> T {
    let stop = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        for l in l {
            // Set each time the app takes over: the flag belongs to the socket, and the tool may have changed it.
            l.set_nonblocking(true).unwrap();
            let stop = &stop;
            s.spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    match accept(l) {
                        Ok(c) => answer(c, "503 Service Unavailable", "not running"),
                        Err(_) => std::thread::sleep(Duration::from_millis(10)),
                    }
                }
            });
        }
        let r = during();
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        r
    })
}

// ---------------------------------------------------------------- the tool's half

fn answer(mut c: TcpStream, code: &str, body: &str) {
    // On macOS an accepted connection copies the listener's non-blocking flag. Always set it.
    let _ = c.set_nonblocking(false);
    let _ = c.set_read_timeout(Some(SEC));
    let _ = c.read(&mut [0u8; 4096]);
    let _ = write!(
        c,
        "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// Take a listener that was handed over, or say why it is not one.
fn take(fd: i32) -> Result<TcpListener, String> {
    unsafe {
        // macOS cannot be asked whether a socket is listening (SO_ACCEPTCONN gives ENOPROTOOPT). Listening again
        // is harmless on one that is, and fails on anything else.
        if libc::listen(fd, 128) != 0 {
            return Err(format!("{fd} is not a listening socket"));
        }
        let l = TcpListener::from_raw_fd(fd);
        match l.local_addr() {
            Ok(a) if a.ip().is_loopback() => {}
            other => {
                let _ = l.into_raw_fd();
                return Err(format!("{fd} does not listen on this Mac only: {other:?}"));
            }
        }
        // Before anything is started, or `gh` and the like would keep the port after the tool has gone.
        close_on_exec(fd, true);
        l.set_nonblocking(false).map_err(|e| e.to_string())?;
        Ok(l)
    }
}

fn tool(args: &[String]) {
    let mut first = String::new();
    let mut input = std::io::BufReader::new(std::io::stdin());
    if input.read_line(&mut first).unwrap_or(0) == 0 {
        std::process::exit(0); // The app went before it said anything.
    }
    if !first.contains("\"agreement\":1") {
        eprintln!("tool: no start line I know");
        std::process::exit(64);
    }
    let both = [take(3), take(4)].map(|l| match l {
        Ok(l) => l,
        Err(e) => {
            eprintln!("tool: {e}");
            std::process::exit(64);
        }
    });
    let line: serde_json::Value = serde_json::from_str(&first).unwrap_or_default();
    let address = line["address"].as_str().unwrap_or_default();
    let safe = std::env::var("MILLRYTE_SAFE_MODE").is_ok_and(|v| !v.is_empty() && v != "0");
    let ports = [&both[0], &both[1]].map(|l| l.local_addr().unwrap().port());
    // Without a clear `false`, changes count as accepted.
    let changes = line["changes"] != false;
    let named = !line["hostname"].is_null();
    if ports[0] != ports[1] || (safe && named) || !accepts(address, ports[0], safe, changes) {
        eprintln!(
            "tool: {address} is not an address for this tool, or it has a name it may not have"
        );
        std::process::exit(64);
    }
    // The app is gone when standard input ends. Nothing is ever sent to say so.
    std::thread::spawn(move || {
        let mut line = String::new();
        while input.read_line(&mut line).is_ok_and(|n| n > 0) {
            line.clear();
        }
        std::process::exit(0);
    });
    let mut helper = None;
    if args.iter().any(|a| a == "with-child") {
        // Stands in for `gh`: outlives the tool, and must hold neither the port nor the pipe.
        let c = Command::new("/bin/sleep")
            .arg("4")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        helper = Some(c.id());
    }
    // One thread per address, one place that answers: how a single-threaded tool takes both.
    let (tx, rx) = mpsc::channel();
    for l in both {
        let tx = tx.clone();
        std::thread::spawn(move || {
            loop {
                match accept(&l) {
                    Ok(c) => drop(tx.send(c)),
                    // Such as too many open files. Trying again at once would only keep the Mac busy.
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        });
    }
    let me = format!("tool {} helper {}", std::process::id(), helper.unwrap_or(0));
    for c in rx {
        answer(c, "200 OK", &me);
    }
}

// ---------------------------------------------------------------- the checks

fn get(a: SocketAddr) -> String {
    let Ok(mut c) = TcpStream::connect_timeout(&a, SEC) else {
        return "refused".into();
    };
    let _ = c.set_read_timeout(Some(3 * SEC));
    let _ = c.write_all(b"GET / HTTP/1.1\r\nHost: floor.localhost\r\n\r\n");
    let mut s = String::new();
    let _ = c.read_to_string(&mut s);
    s.split_once("\r\n\r\n")
        .map_or(s.clone(), |p| p.1.to_string())
}

/// Try to take the address the way a program that wants it would, with every reuse option set.
fn steal(a: SocketAddr) -> bool {
    let s = claim(a);
    if let Some(s) = s {
        unsafe { libc::close(s) };
    }
    s.is_some()
}

fn claim(a: SocketAddr) -> Option<i32> {
    unsafe {
        let v6 = a.is_ipv6();
        let s = libc::socket(
            if v6 { libc::AF_INET6 } else { libc::AF_INET },
            libc::SOCK_STREAM,
            0,
        );
        let one: libc::c_int = 1;
        for o in [libc::SO_REUSEADDR, libc::SO_REUSEPORT] {
            libc::setsockopt(s, libc::SOL_SOCKET, o, (&raw const one).cast(), 4);
        }
        let r = if v6 {
            let mut n: libc::sockaddr_in6 = std::mem::zeroed();
            n.sin6_family = libc::AF_INET6 as u8;
            n.sin6_port = a.port().to_be();
            if let SocketAddr::V6(a) = a {
                n.sin6_addr.s6_addr = a.ip().octets();
            }
            libc::bind(s, (&raw const n).cast(), std::mem::size_of_val(&n) as u32)
        } else {
            let mut n: libc::sockaddr_in = std::mem::zeroed();
            n.sin_family = libc::AF_INET as u8;
            n.sin_port = a.port().to_be();
            if let SocketAddr::V4(a) = a {
                n.sin_addr.s_addr = u32::from_ne_bytes(a.ip().octets());
            }
            libc::bind(s, (&raw const n).cast(), std::mem::size_of_val(&n) as u32)
        };
        if r == 0 && libc::listen(s, 16) == 0 {
            return Some(s);
        }
        libc::close(s);
        None
    }
}

/// An app that starts two tools and waits to be killed.
fn doomed_app() {
    let (a, b) = (hold(0).unwrap(), hold(0).unwrap());
    let (x, y) = (start(&a, &[]), start(&b, &[]));
    println!("{} {}", x.id(), y.id());
    std::io::stdout().flush().unwrap();
    std::thread::sleep(60 * SEC);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("tool") => return tool(&args[1..]),
        Some("app") => return doomed_app(),
        _ => {}
    }
    let c = Checks::default();
    let l = hold(0).unwrap();
    let at = [l[0].local_addr().unwrap(), l[1].local_addr().unwrap()];
    println!("port {} on 127.0.0.1 and ::1\n", at[0].port());

    let r = not_running(&l, || at.map(get));
    c.that(
        "before the tool starts, the app answers \"not running\" on both addresses",
        r.iter().all(|r| r == "not running"),
    );

    let mut t = start(&l, &["with-child"]);
    let mine = format!("tool {} ", t.id());
    c.that(
        "the tool answers on 127.0.0.1",
        get(at[0]).starts_with(&mine),
    );
    c.that("the tool answers on ::1", get(at[1]).starts_with(&mine));
    c.that(
        "nothing else can take either address, even with every reuse option",
        !steal(at[0]) && !steal(at[1]),
    );
    let free = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    c.that(
        "(control: the same attempt works on a free port)",
        steal(free),
    );
    // A development server that listens on every address does not collide, and does not get the tool's visitors.
    let every = [
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, at[0].port())),
        SocketAddr::from((Ipv6Addr::UNSPECIFIED, at[0].port())),
    ];
    let wide: Vec<i32> = every.into_iter().filter_map(claim).collect();
    c.that(
        "a server on every address gets none of the tool's visitors",
        !wide.is_empty() && at.iter().all(|a| get(*a).starts_with(&mine)),
    );
    for s in wide {
        unsafe { libc::close(s) };
    }
    let taken = hold(at[0].port());
    c.that(
        "a second app finds the port taken",
        taken.is_err_and(|e| e.kind() == std::io::ErrorKind::AddrInUse),
    );

    let helper: i32 = get(at[0]).rsplit(' ').next().unwrap().parse().unwrap();
    let open = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-a", "-iTCP", "-p", &helper.to_string()])
        .output()
        .unwrap();
    c.that(
        "a program the tool started has neither listener",
        alive(helper) && open.stdout.is_empty(),
    );

    t.kill().unwrap(); // SIGKILL: the crash
    t.wait().unwrap();
    c.that(
        "after a crash, the port was never free",
        !steal(at[0]) && !steal(at[1]),
    );
    let r = not_running(&l, || at.map(get));
    c.that(
        "after a crash, the app answers again on both",
        r.iter().all(|r| r == "not running"),
    );
    let mut t = start(&l, &[]);
    c.that(
        "the restarted tool answers on both",
        at.iter()
            .all(|a| get(*a).starts_with(&format!("tool {} ", t.id()))),
    );

    drop(t.stdin.take());
    c.that(
        "a tool whose pipe is closed ends by itself, with 0",
        soon(2 * SEC, || t.try_wait().unwrap().is_some()) && t.wait().unwrap().code() == Some(0),
    );

    // The write end of one tool's pipe must not leak into the next tool, or neither would notice.
    let mut app = Command::new(std::env::current_exe().unwrap())
        .arg("app")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(app.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let tools: Vec<i32> = line
        .split_whitespace()
        .map(|p| p.parse().unwrap())
        .collect();
    let both_up = tools.iter().all(|p| alive(*p));
    app.kill().unwrap();
    app.wait().unwrap();
    c.that(
        "when the app is killed, both of its tools end",
        both_up && soon(2 * SEC, || !tools.iter().any(|p| alive(*p))),
    );

    let mut bad = Command::new(std::env::current_exe().unwrap())
        .arg("tool")
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    bad.stdin
        .as_mut()
        .unwrap()
        .write_all(b"{\"agreement\":1,\"ports\":[3,4]}\n")
        .unwrap();
    c.that(
        "a tool given no listeners refuses to start, with 64",
        bad.wait().unwrap().code() == Some(64),
    );
    let start = |line: &str| {
        let mut t = Command::new(std::env::current_exe().unwrap())
            .arg("tool")
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _ = t.stdin.take().unwrap().write_all(line.as_bytes());
        t.wait().unwrap().code()
    };
    c.that(
        "one whose input ends before a start line ends with 0",
        start("") == Some(0),
    );
    c.that(
        "one that does not know the agreement refuses, with 64",
        start("{\"agreement\":2}\n") == Some(64),
    );

    // All with working listeners. Without them every case would end with 64 and show nothing.
    let port = at[0].port();
    let full = |name: &str, port: u16, safe: bool, hostname: Option<&str>, changes: bool| {
        let address = format!("http://{name}:{port}");
        let line = start_line(&address, hostname, changes);
        let mut t = start_at(&l, &[], &line, safe);
        // Asked only once it has had time to refuse: a connection to a tool that has ended waits in the queue.
        let ended = soon(SEC / 2, || t.try_wait().unwrap().is_some());
        let answers = !ended && get(at[0]).starts_with(&format!("tool {} ", t.id()));
        drop(t.stdin.take());
        let code = t.wait().unwrap().code();
        assert!(answers || code == Some(64), "{address}: {code:?}");
        answers
    };
    let runs = |name: &str, port: u16, safe: bool| full(name, port, safe, None, true);
    let own = "floor.localhost";
    let copy = "floor-1644.localhost";
    let other = "rulebook.localhost";
    let two = "a.floor.localhost";
    c.that("a tool accepts its own name", runs(own, port, false));
    c.that(
        "also in safe mode, for a trial, which takes no changes",
        full(own, port, true, None, false),
    );
    c.that(
        "a copy that takes changes may not have the tool's own name",
        !runs(own, port, true),
    );
    c.that(
        "a tool accepts a hostname",
        full(own, port, false, Some("floor.example.test"), true),
    );
    c.that(
        "a copy may not have one, whatever its address",
        !full(
            "floor-1644.localhost",
            port,
            true,
            Some("floor.example.test"),
            true,
        ),
    );
    c.that(
        "in safe mode, a copy's name is accepted",
        runs(copy, port, true),
    );
    c.that(
        "without safe mode it is refused, with 64",
        !runs(copy, port, false),
    );
    c.that("another tool's name is refused", !runs(other, port, false));
    c.that(
        "also in safe mode, with or without changes",
        !runs(other, port, true) && !full(other, port, true, None, false),
    );
    c.that(
        "a name of two labels is refused in safe mode",
        !runs(two, port, true),
    );
    c.that(
        "a name with - at the end, or of 64 letters, is refused in safe mode",
        !runs("dd-.localhost", port, true)
            && !runs(&format!("{}.localhost", "a".repeat(64)), port, true),
    );
    c.that(
        "(control: one of 63 letters is accepted)",
        runs(&format!("{}.localhost", "a".repeat(63)), port, true),
    );
    c.that(
        "a name outside .localhost is refused in safe mode",
        !runs("floor.local", port, true),
    );
    c.that(
        "a port that is not the listeners' is refused, for both names",
        !runs(own, port ^ 1, false) && !runs(copy, port ^ 1, true),
    );
    c.finish()
}
