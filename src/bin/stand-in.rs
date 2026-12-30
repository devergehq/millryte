//! A small tool that follows docs/tool-agreement.md, to test the app against. It is not part of the bundle.
//!
//! It covers the start line, the two listeners, stopping, the name table, `/health`, `/use`, the `changes` line
//! refusing in safe mode, and the sign-in link, with a made-up token. It leaves out the lock.
//!
//! `STAND_IN` in its environment makes it misbehave: words with a comma between them.
//!
//! | Word | What it does |
//! |---|---|
//! | `exit=78` | Says why on standard error and ends with this code, before it answers anything |
//! | `crash=500` | Ends with code 1 after so many milliseconds |
//! | `once` | With `crash` or `deaf`: only at the first start. Needs `STAND_IN_DB` |
//! | `outside` | With any of these: only outside safe mode, so that a trial does not find it |
//! | `deaf` | Accepts connections and never answers |
//! | `half` | Answers on `127.0.0.1` only |
//! | `failing` | Says `failing` in `/health` |
//! | `opening=500` | Says `failing` for so many milliseconds, and then is well |
//! | `stubborn` | Ignores the end of its input, and SIGTERM |
//!
//! | `store=2` | Knows this version of the store, and upgrades an older one. Without it, 1 |
//! | `loses` | Drops a row of its store at each start |
//! | `forgets` | Leaves the number of notes out of `/health` |
//! | `lies` | Reports a version of its store that is not so |
//! | `slow=500` | Takes so many milliseconds before it does anything |
//! | `tells` | Prints its address and a link, and ends with code 1 |
//! | `real` | Says in `/health` that it is not in safe mode |
//! | `rows-of=<id>` | Says in `/health` that rows without a Mac belong to this one, if the start line names a Mac |
//! | `writes` | Adds a row to its store at each start, also in safe mode |
//! | `spoils=<path>` | Writes to this file at each start, which is not its own |
//!
//! `STAND_IN_APP` is the identifier of the app that may have its sign-in link. Without it, it sends none. A real tool
//! has the app's name built in, and never takes it from its environment. For the link there are more words:
//!
//! | Word | What it does |
//! |---|---|
//! | `elsewhere` | Sends a link to another tool's page |
//! | `two-links` | Sends two links for one ticket |
//!
//! With `STAND_IN_LINKS=<folder>` it brings the link to `links.sock` there instead, where `headless` listens. The file `how` in that folder
//! says what it does at each click: nothing for one good link, `none`, `wrong` for one that is no sign-in of the Floor, `plain` for one
//! without any, or `late=500`. It counts the clicks in `asked`, a line each. Such a link can be traded once at `/sign-in` for a cookie,
//! and `/close` needs that.
//!
//! `STAND_IN_DB` names its store: SQLite, in WAL mode, with one table of notes. It stays open while the tool runs.
//! Without it, `STAND_IN_DEFAULT_DB` does, which begins with `~/`, as a real tool has a store of its own there.

use millryte::http::{self, Message};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Not the app's own, so that the two cannot be mixed up.
/// scripts/show-update.sh builds two, so that a tool changes its version.
const VERSION: &str = match option_env!("STAND_IN_VERSION") {
    Some(v) => v,
    None => "0.0.1",
};

struct Tool {
    name: String,
    address: String,
    host: String,
    hostname: Option<String>,
    db: Option<String>,
    store: Option<Mutex<rusqlite::Connection>>,
    words: Vec<String>,
    /// The start line names a Mac.
    has_mac: bool,
    changes: AtomicBool,
    /// Until then it says that it is failing.
    opening: Instant,
    busy: AtomicUsize,
    stopping: AtomicBool,
    used: Mutex<(Option<String>, bool)>,
    /// Those that were given out, and not used.
    tokens: Mutex<Vec<String>>,
    cookies: Mutex<Vec<String>>,
    links: AtomicUsize,
}

fn end(code: i32, why: &str) -> ! {
    if !why.is_empty() {
        millryte::tell!("{why}");
    }
    std::process::exit(code)
}

/// Part 1, the tool's four steps.
fn take(fd: i32, port: u16) -> TcpListener {
    unsafe {
        if libc::listen(fd, 128) != 0 {
            end(64, &format!("stand-in: {fd} is not a listening socket"));
        }
        let l = TcpListener::from_raw_fd(fd);
        if !l
            .local_addr()
            .is_ok_and(|a: SocketAddr| a.ip().is_loopback() && a.port() == port)
        {
            end(64, &format!("stand-in: {fd} is not my address"));
        }
        libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        let _ = l.set_nonblocking(false);
        l
    }
}

/// The last one is for a table that already has the four real tools in it.
const TOOLS: [&str; 5] = ["drafting-desk", "review-desk", "floor", "rulebook", "fifth"];

/// "Which address a tool accepts" in part 1. A real tool has one name of its own. This one plays any of them,
/// so it cannot refuse the names of the others.
fn accepts(name: &str, safe: bool, changes: bool, hostname: bool) -> bool {
    let label = (1..=63).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    match (TOOLS.contains(&name), safe) {
        (true, false) => true,
        // A trial, which takes no changes.
        (true, true) => !changes && !hostname,
        (false, true) => label && !hostname,
        (false, false) => false,
    }
}

/// Refuses a store that is newer than it knows, before anything is written, and upgrades an older one.
fn open(at: &str, knows: i64, loses: bool, writes: bool) -> Result<rusqlite::Connection, String> {
    let bad = |e: rusqlite::Error| format!("the store cannot be opened: {e}");
    let c = rusqlite::Connection::open(at).map_err(bad)?;
    let found: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(bad)?;
    if found > knows {
        return Err(format!(
            "this store is version {found}, and I read up to {knows}. Nothing was changed."
        ));
    }
    if found < knows {
        c.execute_batch(&format!(
            "PRAGMA journal_mode=WAL;
             BEGIN IMMEDIATE;
             CREATE TABLE IF NOT EXISTS notes(text TEXT);
             INSERT INTO notes SELECT 'made by version {knows}' WHERE {found} = 0;
             PRAGMA user_version={knows};
             COMMIT;"
        ))
        .map_err(bad)?;
    }
    if writes {
        c.execute("INSERT INTO notes VALUES ('written')", [])
            .map_err(bad)?;
    }
    if loses {
        c.execute(
            "DELETE FROM notes WHERE rowid = (SELECT max(rowid) FROM notes)",
            [],
        )
        .map_err(bad)?;
    }
    Ok(c)
}

fn main() {
    millryte::signals::block();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["--version"] {
        millryte::answer!("stand-in {VERSION}");
        return;
    }
    if args != ["serve", "--from-app"] {
        end(64, "usage: stand-in serve --from-app");
    }
    let mut input = std::io::BufReader::new(std::io::stdin());
    let mut line = String::new();
    if input.read_line(&mut line).unwrap_or(0) == 0 {
        end(0, "");
    }
    let start: Value = serde_json::from_str(&line).unwrap_or_default();
    if start["agreement"] != 1 {
        end(64, "stand-in: I do not know this version of the agreement");
    }
    let text = |k: &str| start[k].as_str().map(str::to_owned);
    // For tests, in the log beside the one for errors: each start line, which has no secret.
    millryte::answer!("{}", line.trim());
    let address = text("address").unwrap_or_default();
    let host = address
        .strip_prefix("http://")
        .unwrap_or_default()
        .to_owned();
    let (name, port) = match host.split_once(".localhost:") {
        Some((n, p)) if p.parse::<u16>().is_ok() => (n.to_owned(), p.parse().unwrap_or(0)),
        _ => end(64, "stand-in: the address is wrong"),
    };
    let fd = |i: usize| start["ports"][i].as_i64().unwrap_or(-1) as i32;
    let both = [take(fd(0), port), take(fd(1), port)];

    let set = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let db = set("STAND_IN_DB");
    let safe = set("MILLRYTE_SAFE_MODE").is_some_and(|v| v != "0");
    // Without a clear `false`, changes count as accepted.
    let changes = start["changes"] != false;
    if !accepts(&name, safe, changes, !start["hostname"].is_null()) {
        end(
            64,
            &format!("stand-in: {address} is not an address for this tool"),
        );
    }
    if safe && db.is_none() {
        end(78, "stand-in: safe mode: name a store with STAND_IN_DB");
    }
    let db = db.or_else(|| {
        let at = set("STAND_IN_DEFAULT_DB")?;
        let rest = at.strip_prefix("~/")?;
        Some(format!("{}/{rest}", std::env::var("HOME").ok()?))
    });
    let mut words: Vec<String> = set("STAND_IN")
        .unwrap_or_default()
        .split(',')
        .map(str::to_owned)
        .collect();
    let number = |w: &str| {
        words
            .iter()
            .find_map(|x| x.strip_prefix(w)?.parse::<u64>().ok())
    };
    if let Some(ms) = number("slow=") {
        std::thread::sleep(Duration::from_millis(ms));
    }
    let knows = number("store=").unwrap_or(1) as i64;
    let loses = words.iter().any(|w| w == "loses");
    let writes = words.iter().any(|w| w == "writes");
    if let Some(at) = words.iter().find_map(|w| w.strip_prefix("spoils=")) {
        std::fs::write(at, "spoilt").expect("a file to spoil");
    }
    let again = db
        .as_ref()
        .is_some_and(|d| std::path::Path::new(d).exists());
    let store = db.as_ref().map(|d| match open(d, knows, loses, writes) {
        Ok(c) => Mutex::new(c),
        Err(e) => end(78, &format!("stand-in: {e}")),
    });
    let hidden = safe && words.iter().any(|w| w == "outside");
    if hidden || again && words.iter().any(|w| w == "once") {
        words.clear();
    }
    let number = |w: &str| {
        words
            .iter()
            .find_map(|x| x.strip_prefix(w)?.parse::<u64>().ok())
    };
    if words.iter().any(|w| w == "tells") {
        end(1, &format!("stand-in: open {address}/#ticket=secret"));
    }
    if let Some(code) = number("exit=") {
        end(
            code as i32,
            "stand-in: this store is version 10, and I read up to 9. Nothing was changed.",
        );
    }
    if let Some(ms) = number("crash=") {
        let crash = move || {
            std::thread::sleep(Duration::from_millis(ms));
            end(1, "stand-in: crashing, as I was told to")
        };
        // At once means before it answers anything. On a busy Mac another thread would come too late for that.
        if ms == 0 {
            crash()
        }
        std::thread::spawn(crash);
    }

    let t = Arc::new(Tool {
        name,
        host,
        address,
        hostname: text("hostname"),
        db,
        store,
        changes: AtomicBool::new(changes),
        opening: Instant::now() + Duration::from_millis(number("opening=").unwrap_or(0)),
        busy: AtomicUsize::new(0),
        stopping: AtomicBool::new(false),
        used: Mutex::new((None, false)),
        tokens: Mutex::default(),
        cookies: Mutex::default(),
        links: AtomicUsize::new(0),
        words,
        has_mac: start["mac"]["id"].is_string(),
    });
    if !t.is("stubborn") {
        let s = t.clone();
        millryte::signals::on_stop(move || stop(&s));
    }
    for l in both {
        if t.is("half") && l.local_addr().is_ok_and(|a| a.is_ipv6()) {
            std::mem::forget(l);
            continue;
        }
        let t = t.clone();
        std::thread::spawn(move || loop {
            let Ok(c) = millryte::ports::accept(&l) else {
                continue;
            };
            if t.stopping.load(SeqCst) {
                return;
            }
            t.busy.fetch_add(1, SeqCst);
            let t = t.clone();
            std::thread::spawn(move || {
                one(&t, c);
                t.busy.fetch_sub(1, SeqCst);
            });
        });
    }
    loop {
        line.clear();
        if input.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let v: Value = serde_json::from_str(&line).unwrap_or_default();
        if let Some(c) = v["changes"].as_bool() {
            // A trial never takes changes, whatever it is told later.
            t.changes
                .store(c && !(safe && TOOLS.contains(&t.name.as_str())), SeqCst);
        }
        if let Some(ticket) = v["open"].as_str() {
            match std::env::var_os("STAND_IN_LINKS") {
                Some(d) => bring_link(&t, ticket, d.into()),
                None => send_link(&t, ticket),
            }
        }
    }
    if !t.is("stubborn") {
        stop(&t);
    }
    loop {
        std::thread::park();
    }
}

/// Part 7. In safe mode no link leaves a tool.
fn send_link(t: &Tool, ticket: &str) {
    let safe = std::env::var("MILLRYTE_SAFE_MODE").is_ok_and(|v| !v.is_empty() && v != "0");
    let app = match std::env::var("STAND_IN_APP") {
        Ok(a) if !safe => a,
        _ => return millryte::tell!("stand-in: no link was sent"),
    };
    let own = match &t.hostname {
        Some(h) => format!("https://{h}"),
        None => t.address.clone(),
    };
    let base = if t.is("elsewhere") {
        "http://elsewhere.localhost:1"
    } else {
        &own
    };
    for n in 0..if t.is("two-links") { 2 } else { 1 } {
        let link = format!("{base}/#sign-in=MADE-UP-{n}");
        millryte::offer::offer(&app, ticket, &t.name, &link, |why| {
            millryte::tell!("stand-in: no link was sent: {why}")
        });
    }
}

fn bring_link(t: &Arc<Tool>, ticket: &str, dir: std::path::PathBuf) {
    let n = t.links.fetch_add(1, SeqCst);
    let asked = std::fs::File::options()
        .append(true)
        .create(true)
        .open(dir.join("asked"));
    let _ = asked.and_then(|mut f| f.write_all(b"x\n"));
    let how = std::fs::read_to_string(dir.join("how")).unwrap_or_default();
    let token = format!("SECRET-WORD-{}-{n}", std::process::id());
    let own = match &t.hostname {
        Some(h) => format!("https://{h}"),
        None => t.address.clone(),
    };
    let link = match &*how {
        "none" => return,
        "wrong" => format!("{own}/#auth={token}"),
        "plain" => format!("{own}/"),
        _ => format!("{own}/#sign-in={token}"),
    };
    let late = how.strip_prefix("late=").and_then(|ms| ms.parse().ok());
    let (t, ticket) = (t.clone(), ticket.to_owned());
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(late.unwrap_or(0)));
        t.tokens.lock().unwrap().push(token);
        if let Ok(mut c) = UnixStream::connect(dir.join("links.sock")) {
            let _ = c.write_all(format!("{ticket}\n{}\n{link}\n", t.name).as_bytes());
        }
    });
}

/// Part 2: take nothing new, finish what is being answered for up to 3 seconds, end with 0.
fn stop(t: &Tool) {
    if t.stopping.swap(true, SeqCst) {
        return;
    }
    let until = Instant::now() + Duration::from_secs(3);
    while t.busy.load(SeqCst) > 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::process::exit(0);
}

impl Tool {
    fn is(&self, word: &str) -> bool {
        self.words.iter().any(|w| w == word)
    }
}

fn one(t: &Tool, mut c: TcpStream) {
    let _ = c.set_nonblocking(false);
    if t.is("deaf") {
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    let Ok(m) = http::read(&mut c, Instant::now() + Duration::from_secs(5), false) else {
        return;
    };
    let (code, headers, body) = route(t, &m);
    let _ = http::answer(&mut c, code, &headers, &body);
}

/// The name table of part 1, then the few pages there are.
fn route(t: &Tool, m: &Message) -> (&'static str, String, String) {
    let plain = |code, s: &str| (code, String::new(), format!("{s}\n"));
    let mut words = m.first.split(' ');
    let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or("/"));
    let host = m.header("host").unwrap_or("").to_ascii_lowercase();
    let port = t.host.rsplit(':').next().unwrap_or("");
    let origin = if host == t.host {
        t.address.clone()
    } else if t.hostname.as_ref().is_some_and(|h| *h == host) {
        format!("https://{host}")
    } else if ["127.0.0.1", "localhost", "[::1]"]
        .iter()
        .any(|h| host == format!("{h}:{port}"))
    {
        if method != "GET" {
            return plain("403 Forbidden", "use my own address");
        }
        let to = format!(
            "Location: {}{path}\r\nCache-Control: no-store\r\n",
            t.address
        );
        return ("307 Temporary Redirect", to, String::new());
    } else {
        return plain("403 Forbidden", "I do not know that name");
    };
    let json = |code, v: Value| {
        (
            code,
            "Content-Type: application/json\r\n".into(),
            v.to_string(),
        )
    };

    if method != "GET" {
        if m.header("origin") != Some(&origin) {
            return plain("403 Forbidden", "not from my page");
        }
        if path == "/use" && method == "POST" {
            let v: Value = serde_json::from_slice(&m.body).unwrap_or_default();
            let Some(unsent) = v["unsent"].as_bool() else {
                return plain("400 Bad Request", "unsent is missing");
            };
            *t.used.lock().unwrap() = (Some("2026-01-01T00:00:00Z".into()), unsent);
            // Done, and the answer takes so many milliseconds.
            std::thread::sleep(Duration::from_millis(v["slow"].as_u64().unwrap_or(0)));
            return ("204 No Content", String::new(), String::new());
        }
        if !t.changes.load(SeqCst) {
            let wait = "Retry-After: 5\r\n".into();
            return (
                "503 Service Unavailable",
                wait,
                "updating, try again in a moment\n".into(),
            );
        }
        // For tests/across.rs: a decision as on Review Desk, noted by the number of its call. It asks for no sign-in.
        if let Some(place) = std::env::var_os("PLACE").filter(|_| path.starts_with("/api/v1/")) {
            let from = m.header("millryte-caller").unwrap_or_default();
            let from: Value = serde_json::from_str(from).unwrap_or_default();
            let line = format!("{}\n", from["call"].as_str().unwrap_or("none"));
            let at = std::path::Path::new(&place).join("decided");
            let f = std::fs::File::options().append(true).create(true).open(at);
            f.and_then(|mut f| f.write_all(line.as_bytes())).unwrap();
            return ("204 No Content", String::new(), String::new());
        }
        if path == "/sign-in" && method == "POST" {
            let v: Value = serde_json::from_slice(&m.body).unwrap_or_default();
            let mut tokens = t.tokens.lock().unwrap();
            let Some(at) = tokens.iter().position(|k| v["token"] == **k) else {
                return plain("403 Forbidden", "used already, or too old");
            };
            let cookie = tokens.remove(at).replace("SECRET", "COOKIE");
            t.cookies.lock().unwrap().push(cookie.clone());
            let set = format!("Set-Cookie: signed={cookie}; HttpOnly; SameSite=Strict; Path=/\r\n");
            return ("200 OK", set, String::new());
        }
        let sent = m.header("cookie").unwrap_or_default();
        let all = t.cookies.lock().unwrap();
        let signed = sent
            .split("; ")
            .filter_map(|c| c.strip_prefix("signed="))
            .any(|c| all.iter().any(|k| k == c));
        if path == "/close" && method == "POST" && signed {
            return ("204 No Content", String::new(), String::new());
        }
        return plain(
            "401 Unauthorized",
            "every change needs the sign-in, and I have none",
        );
    }
    match path {
        "/health" => {
            let store = t.store.as_ref().map(|c| {
                let c = c.lock().unwrap();
                let one = |q| c.query_row(q, [], |r| r.get::<_, i64>(0)).ok();
                Some((
                    one("PRAGMA user_version")? + i64::from(t.is("lies")),
                    one("SELECT count(*) FROM notes")?,
                ))
            });
            let (last_use, unsent) = t.used.lock().unwrap().clone();
            let failing = t.is("failing") || Instant::now() < t.opening || store == Some(None);
            let mut v = json!({
                "agreement": 1, "tool": t.name, "version": VERSION, "stand_in": true, "pid": std::process::id(),
                "status": if failing { "failing" } else { "ok" },
                "store": { "path": t.db, "version": null, "counts": {} },
                "safe_mode": false, "changes": t.changes.load(SeqCst),
                "last_use": last_use, "unsent": unsent,
            });
            v["safe_mode"] = std::env::var("MILLRYTE_SAFE_MODE")
                .is_ok_and(|v| !v.is_empty() && v != "0" && !t.is("real"))
                .into();
            if t.has_mac {
                let of = t.words.iter().find_map(|w| w.strip_prefix("rows-of="));
                v["old_rows_mac"] = of.into();
            }
            match store {
                Some(Some((version, notes))) => {
                    v["store"]["version"] = version.into();
                    if !t.is("forgets") {
                        v["store"]["counts"]["notes"] = notes.into();
                    }
                }
                // It has no store.
                None => v["store"]["version"] = 0.into(),
                Some(None) => {}
            }
            if failing {
                v["error"] = "the store cannot be read".into();
                return json("503 Service Unavailable", v);
            }
            json("200 OK", v)
        }
        // For the app's tests: what this process was given.
        "/given" => {
            let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
            let finds = |p: &str| {
                let all = std::env::var("PATH").unwrap_or_default();
                all.split(':')
                    .any(|d| std::path::Path::new(d).join(p).is_file())
            };
            json(
                "200 OK",
                json!({
                    "env": env, "pid": std::process::id(), "group": unsafe { libc::getpgrp() },
                    "folder": std::env::current_dir().ok(),
                    "finds": { "gh": finds("gh"), "floor": finds("floor") },
                }),
            )
        }
        // Which cookies came, and one of its own.
        "/cookies" => (
            "200 OK",
            format!(
                "Set-Cookie: who={}; HttpOnly; SameSite=Strict; Path=/\r\n",
                std::process::id()
            ),
            m.header("cookie").unwrap_or("none").into(),
        ),
        // Takes a second, to see whether a stop waits for it.
        "/slow" => {
            std::thread::sleep(Duration::from_secs(1));
            plain("200 OK", "whole")
        }
        _ => {
            // For a check by hand: which browser the app opened.
            millryte::answer!("showed {path} to {}", m.header("user-agent").unwrap_or("-"));
            let says = format!(
                "This is a test page of Millryte, in place of {}. You can close it.",
                t.name
            );
            plain("200 OK", &says)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::accepts;

    #[test]
    fn the_table_of_addresses() {
        // name, safe mode, changes, hostname
        assert!(accepts("floor", false, true, true));
        assert!(accepts("floor", true, false, false), "a trial");
        assert!(!accepts("floor", true, true, false));
        assert!(!accepts("fl-1646", false, true, false));
        assert!(accepts("fl-1646", true, true, false), "a development copy");
        assert!(!accepts("fl-1646", true, true, true));
        for bad in ["", "-a", "a-", "A", "a.b", &"a".repeat(64)] {
            assert!(!accepts(bad, true, true, false), "{bad}");
        }
    }
}
