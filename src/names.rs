//! The local names, such as `https://app.floor.local`: on only while no other device can reach the proxy (D-63).
//!
//! Two signs have to say so, because each can be wrong alone: what Docker says about the proxy's ports, and what
//! answers at this Mac's own addresses. The app only looks. It never changes the proxy.

use crate::http::{self, Message};
use crate::status::{State, Status};
use crate::supervisor::Supervisor;
use std::ffi::CStr;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

const HTTP: u16 = 80;
const HTTPS: u16 = 443;
/// For what is done around the questions themselves.
const SPARE: Duration = Duration::from_secs(1);
const DAY: i64 = 24 * 60 * 60;
/// More containers than anybody runs.
const LONGEST: u64 = 8 * 1024 * 1024;

const CLOSE_IT: &str = "To close it, publish all its ports on 127.0.0.1 only";
/// What "no route" to an address of this Mac itself most likely means. macOS does not say so.
const BLOCKED: &str = "macOS may not let Millryte look at the network";
const NO_WAY: &str = "the proxy does not lead to";
const ELSEWHERE: &str = "other devices could answer to";
const NOT_FOUND: &str = "this Mac does not find";
/// Finding a `.local` name needs the same permission as looking at the network.
const ALLOW_IT: &str = "Check System Settings > Privacy & Security > Local Network";
const WAITING: &str = "Local names come on once no page was used for ten minutes";

/// Somewhere that the proxy would answer other devices, if it were open.
#[derive(Debug, Clone, Copy)]
pub struct Place {
    pub at: SocketAddr,
    /// Whether to ask with a secure handshake.
    pub secure: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Here {
    /// On this Mac, and nowhere else.
    Only,
    Elsewhere,
    NotFound,
}

/// Where to look, and how long. A test plays all of it.
pub struct Look {
    /// Where a Docker may listen. One that is not there, or not running, publishes nothing.
    pub docker: Vec<PathBuf>,
    pub places: Box<dyn Fn() -> Result<Vec<Place>> + Send>,
    /// The proxy as this Mac's browser reaches it, without the secure handshake.
    pub proxy: SocketAddr,
    /// Where the browser would find this name.
    pub here: Box<dyn Fn(&str) -> Here + Send>,
    /// From one look to the next. With two tries and a tool that is slow to stop, this stays under the minute that
    /// R-27 gives.
    pub every: Duration,
    /// Before the second try, when the first was not clear.
    pub pause: Duration,
    /// How long a connection may take, and how long an answer.
    pub connect: Duration,
    pub silence: Duration,
    /// How long nobody may have used a page before the names come on (D-61).
    pub quiet: Duration,
}

impl Default for Look {
    fn default() -> Self {
        let s = Duration::from_secs;
        let home = crate::env::home();
        Look {
            docker: vec![
                home.join(".orbstack/run/docker.sock"),
                home.join(".docker/run/docker.sock"),
                "/var/run/docker.sock".into(),
            ],
            places: Box::new(places),
            proxy: (Ipv4Addr::LOCALHOST, HTTP).into(),
            here: Box::new(here),
            every: s(30),
            pause: s(1),
            connect: s(3),
            silence: s(5),
            quiet: s(600),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Sign {
    Closed,
    /// Other devices can reach it. Lines for the menu.
    Open(Vec<String>),
    /// It could not be told, and why.
    Unclear(String),
}

fn open(what: String) -> Sign {
    let off = "Local names are off: other devices can reach the proxy";
    Sign::Open(vec![off.into(), what, CLOSE_IT.into()])
}

impl Look {
    /// Both signs, asked at the same time. The first that says open is enough.
    /// Every address is asked for every name: a proxy may answer for one and drop the others. All at the same time.
    fn proxy_is(&self, names: &[String]) -> Sign {
        let places = match (self.places)() {
            Ok(p) => p,
            Err(e) => {
                return Sign::Unclear(format!("this Mac's addresses cannot be read: {e}"));
            }
        };
        let (tx, rx) = channel();
        let (docker, to, limit) = (self.docker.clone(), tx.clone(), self.connect + self.silence);
        std::thread::spawn(move || {
            let _ = to.send(docker_says(&docker, limit));
        });
        let all = places.len() * names.len() + 1;
        for (p, name) in places
            .iter()
            .flat_map(|p| names.iter().map(move |n| (*p, n)))
        {
            let (to, name) = (tx.clone(), name.clone());
            let (connect, silence) = (self.connect, self.silence);
            std::thread::spawn(move || {
                let _ = to.send(knock(&p, &name, connect, silence));
            });
        }
        both(&rx, all, limit + SPARE)
    }

    /// Whether the proxy sends the browser on to this name's secure page. Another proxy, or one without this name,
    /// would show an error page in place of the tool's.
    fn why_not(&self, name: &str) -> Option<&'static str> {
        let to = format!("https://{name}/");
        let leads = http::get(self.proxy, name, "/", self.connect).is_ok_and(|m| {
            m.code().is_some_and(|c| (300..400).contains(&c)) && m.header("location") == Some(&to)
        });
        if !leads {
            return Some(NO_WAY);
        }
        match (self.here)(name) {
            Here::Only => None,
            Here::Elsewhere => Some(ELSEWHERE),
            Here::NotFound => Some(NOT_FOUND),
        }
    }

    /// Which of the names may be on, or lines that say why none may.
    fn once(&self, names: &[String]) -> std::result::Result<Vec<Option<&'static str>>, Sign> {
        match self.proxy_is(names) {
            Sign::Closed => Ok(names.iter().map(|n| self.why_not(n)).collect()),
            other => Err(other),
        }
    }
}

// ---------------------------------------------------------------- what Docker says

/// Closed only when all of them say so. One that gets stuck must not keep the names on.
fn both(rx: &Receiver<Sign>, all: usize, limit: Duration) -> Sign {
    let until = Instant::now() + limit;
    let mut unclear = None;
    for _ in 0..all {
        let left = until.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(Sign::Closed) => {}
            Ok(Sign::Unclear(why)) => unclear = unclear.or(Some(why)),
            Ok(open) => return open,
            Err(_) => {
                unclear = unclear.or(Some("the proxy could not be checked in time".into()));
                break;
            }
        }
    }
    unclear.map_or(Sign::Closed, Sign::Unclear)
}

fn docker_says(sockets: &[PathBuf], limit: Duration) -> Sign {
    let mut asked = Vec::new();
    let (mut clear, mut unread) = (false, None);
    for s in sockets {
        let Ok(real) = s.canonicalize() else { continue };
        if asked.contains(&real) {
            continue;
        }
        asked.push(real);
        match containers(s, limit) {
            // It is not running, and so it publishes nothing.
            Err(e) if matches!(e.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound) => {
                asked.pop();
            }
            Err(e) => unread = Some(format!("Docker cannot be read: {e}")),
            Ok(all) => match published(&all) {
                Sign::Closed => clear = true,
                Sign::Unclear(_) => {}
                open => return open,
            },
        }
    }
    match unread {
        Some(why) => Sign::Unclear(why),
        None if clear => Sign::Closed,
        None if asked.is_empty() => Sign::Unclear("Docker is not running".into()),
        None => Sign::Unclear("Docker shows no proxy on ports 80 and 443".into()),
    }
}

/// The proxy is whatever publishes port 80 or 443. All its ports count: one more may lead to the same pages.
fn published(containers: &serde_json::Value) -> Sign {
    let none = Vec::new();
    let mut found = Vec::new();
    for c in containers.as_array().unwrap_or(&none) {
        let ports: Vec<_> = c["Ports"]
            .as_array()
            .unwrap_or(&none)
            .iter()
            .filter_map(|p| Some((p["PublicPort"].as_u64()?, p["IP"].as_str().unwrap_or(""))))
            .collect();
        let ours = |p: u64| p == u64::from(HTTP) || p == u64::from(HTTPS);
        if !ports.iter().any(|(p, _)| ours(*p)) {
            continue;
        }
        for (port, at) in ports {
            if !at.parse::<IpAddr>().is_ok_and(|a| a.is_loopback()) {
                let at = if at.is_empty() { "every address" } else { at };
                return open(format!("Docker publishes its port {port} on {at}"));
            }
            found.push(port);
        }
    }
    if found.contains(&HTTP.into()) && found.contains(&HTTPS.into()) {
        Sign::Closed
    } else {
        Sign::Unclear("not found".into())
    }
}

/// Setting a time limit fails on macOS once the other side is gone. Nothing blocks then, so it does not matter.
fn limited(set: Result<()>) -> Result<()> {
    match set {
        Err(e) if e.raw_os_error() == Some(libc::EINVAL) => Ok(()),
        other => other,
    }
}

/// The running containers. Read here and not with `http::read`: the list is long, and it comes in chunks.
fn containers(socket: &PathBuf, limit: Duration) -> Result<serde_json::Value> {
    let bad = |what: &str| Error::new(ErrorKind::InvalidData, what.to_string());
    let until = Instant::now() + limit;
    let mut c = UnixStream::connect(socket)?;
    limited(c.set_write_timeout(Some(limit)))?;
    c.write_all(b"GET /containers/json HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n\r\n")?;
    let mut all = Vec::new();
    let mut some = [0u8; 16 * 1024];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || all.len() as u64 > LONGEST {
            return Err(ErrorKind::TimedOut.into());
        }
        limited(c.set_read_timeout(Some(left)))?;
        match c.read(&mut some) {
            Ok(0) => break,
            Ok(n) => all.extend_from_slice(&some[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock => return Err(ErrorKind::TimedOut.into()),
            Err(e) => return Err(e),
        }
    }
    let end = all.windows(4).position(|w| w == b"\r\n\r\n");
    let end = end.ok_or_else(|| bad("no answer"))?;
    let head: Message = http::parse(&String::from_utf8_lossy(&all[..end]));
    if head.code() != Some(200) {
        return Err(bad(&head.first));
    }
    let body = &all[end + 4..];
    let whole = match head.header("transfer-encoding") {
        Some(_) => join(body).ok_or_else(|| bad("the answer was cut short"))?,
        None => body.to_vec(),
    };
    let list: serde_json::Value = serde_json::from_slice(&whole)?;
    if list.is_array() {
        Ok(list)
    } else {
        Err(bad("not a list of containers"))
    }
}

/// Put a body that came in chunks together. `None` when the end is missing.
fn join(mut rest: &[u8]) -> Option<Vec<u8>> {
    let mut whole = Vec::new();
    loop {
        let line = rest.windows(2).position(|w| w == b"\r\n")?;
        let size = std::str::from_utf8(&rest[..line]).ok()?;
        let size = usize::from_str_radix(size.split(';').next()?.trim(), 16).ok()?;
        rest = &rest[line + 2..];
        if size == 0 {
            return Some(whole);
        }
        whole.extend_from_slice(rest.get(..size)?);
        rest = rest.get(size.checked_add(2)?..)?;
    }
}

// ---------------------------------------------------------------- what answers at this Mac's addresses

/// Ask for a page there. Any byte that comes back means that the proxy answers there: an error page and a refused
/// handshake do too. A connection alone means nothing, because OrbStack takes every one and drops it.
fn knock(p: &Place, name: &str, connect: Duration, silence: Duration) -> Sign {
    let none = |e: &Error| {
        matches!(
            e.kind(),
            ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe
        )
    };
    let unclear = |e: &dyn std::fmt::Display| Sign::Unclear(format!("no clear answer: {e}"));
    let mut c = match TcpStream::connect_timeout(&p.at, connect) {
        Ok(c) => c,
        // A VPN's address may never connect.
        Err(e) if none(&e) || e.kind() == ErrorKind::TimedOut => return Sign::Closed,
        // An address that has just gone, or macOS that keeps the app from looking. The next look tells them apart.
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::HostUnreachable | ErrorKind::PermissionDenied
            ) =>
        {
            return Sign::Unclear(BLOCKED.into());
        }
        Err(e) => return unclear(&e),
    };
    let ask = if p.secure {
        hello(name)
    } else {
        format!("GET / HTTP/1.1\r\nHost: {name}\r\nConnection: close\r\n\r\n").into_bytes()
    };
    let until = Instant::now() + silence;
    let sent = limited(c.set_write_timeout(Some(silence))).and_then(|()| c.write_all(&ask));
    if let Err(e) = sent {
        return if none(&e) { Sign::Closed } else { unclear(&e) };
    }
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return unclear(&"it took the connection and said nothing");
        }
        if let Err(e) = limited(c.set_read_timeout(Some(left))) {
            return unclear(&e);
        }
        match c.read(&mut [0]) {
            Ok(0) => return Sign::Closed,
            Ok(_) => {
                let (at, port) = (p.at.ip(), p.at.port());
                return open(format!("It answers at {at}, port {port}"));
            }
            Err(e) if none(&e) => return Sign::Closed,
            Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => {}
            Err(e) => return unclear(&e),
        }
    }
}

/// The first message of a secure handshake (TLS 1.2, RFC 5246), which is all that is ever sent.
fn hello(name: &str) -> Vec<u8> {
    fn sized(wide: usize, inside: &[u8]) -> Vec<u8> {
        let n = (inside.len() as u32).to_be_bytes();
        [&n[4 - wide..], inside].concat()
    }
    let extension = |kind: u8, inside: &[u8]| [&[0, kind][..], &sized(2, inside)].concat();
    let server = sized(2, &[&[0][..], &sized(2, name.as_bytes())].concat());
    let extensions = [
        extension(0, &server),
        // Curves: x25519, P-256, P-384.
        extension(10, &sized(2, &[0, 29, 0, 23, 0, 24])),
        extension(11, &sized(1, &[0])),
        // Signatures: ECDSA and RSA with SHA-256 and SHA-384.
        extension(13, &sized(2, &[4, 3, 8, 4, 4, 1, 5, 3, 8, 5, 5, 1])),
    ]
    .concat();
    // ECDHE with AES-GCM or ChaCha20, for either kind of certificate.
    let ciphers = [
        0xc0, 0x2b, 0xc0, 0x2f, 0xc0, 0x2c, 0xc0, 0x30, 0xcc, 0xa9, 0xcc, 0xa8,
    ];
    let body = [
        &[3, 3][..],
        // Meant to be random. Nothing is ever protected with it.
        &[7; 32],
        &[0],
        &sized(2, &ciphers),
        &[1, 0],
        &sized(2, &extensions),
    ]
    .concat();
    let message = [&[1][..], &sized(3, &body)].concat();
    [&[22, 3, 1][..], &sized(2, &message)].concat()
}

/// Both ports at every address of this Mac but its own loopback.
fn places() -> Result<Vec<Place>> {
    let mut all = Vec::new();
    let mut first: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut first) } != 0 {
        return Err(Error::last_os_error());
    }
    let mut next = first;
    while let Some(i) = unsafe { next.as_ref() } {
        next = i.ifa_next;
        let Some(a) = (unsafe { i.ifa_addr.as_ref() }) else {
            continue;
        };
        for (port, secure) in [(HTTP, false), (HTTPS, true)] {
            let at: SocketAddr = match a.sa_family as i32 {
                libc::AF_INET => {
                    let a = unsafe { &*i.ifa_addr.cast::<libc::sockaddr_in>() };
                    (Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr)), port).into()
                }
                libc::AF_INET6 => {
                    let a = unsafe { &*i.ifa_addr.cast::<libc::sockaddr_in6>() };
                    let ip = Ipv6Addr::from(a.sin6_addr.s6_addr);
                    let scope = match a.sin6_scope_id {
                        0 if ip.is_unicast_link_local() => unsafe {
                            libc::if_nametoindex(CStr::from_ptr(i.ifa_name).as_ptr())
                        },
                        s => s,
                    };
                    SocketAddrV6::new(ip, port, 0, scope).into()
                }
                _ => continue,
            };
            if !at.ip().is_loopback() {
                all.push(Place { at, secure });
            }
        }
    }
    unsafe { libc::freeifaddrs(first) };
    Ok(all)
}

fn found(all: &[SocketAddr]) -> Here {
    match all {
        [] => Here::NotFound,
        _ if all.iter().all(|a| a.ip().is_loopback()) => Here::Only,
        _ => Here::Elsewhere,
    }
}

/// Asked in a thread: without its resolver this takes long.
fn here(name: &str) -> Here {
    let (tx, rx) = channel();
    let name = name.to_string();
    std::thread::spawn(move || {
        let all: Vec<_> = (name.as_str(), HTTPS)
            .to_socket_addrs()
            .map_or(vec![], Iterator::collect);
        let _ = tx.send(found(&all));
    });
    rx.recv_timeout(Duration::from_secs(3))
        .unwrap_or(Here::NotFound)
}

// ---------------------------------------------------------------- when

/// Whether the tools can be restarted without anybody noticing (D-61).
fn quiet(s: &Status, now: i64, still: Duration) -> bool {
    s.tools.iter().all(|t| {
        let busy = matches!(
            t.state,
            State::Starting | State::Stopping | State::Restarting
        );
        // A time that cannot be read counts as now.
        let since = t.last_use.as_ref().map(|u| now - seconds(u).unwrap_or(now));
        let used = since.is_some_and(|s| s < still.as_secs() as i64);
        let unsent = t.unsent && since.is_none_or(|s| s < DAY);
        !busy && !used && !unsent
    })
}

/// `2026-12-22T09:35:21Z` as seconds since 1970.
fn seconds(t: &str) -> Option<i64> {
    let (date, time) = t.strip_suffix('Z')?.split_once('T')?;
    let three = |s: &str, by| -> Option<[i64; 3]> {
        let all: Vec<i64> = s.split(by).map(|n| n.parse().ok()).collect::<Option<_>>()?;
        all.try_into().ok()
    };
    let [y, m, d] = three(date, '-')?;
    let [hour, min, sec] = three(time.split('.').next()?, ':')?;
    if !(1970..10_000).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Years that begin in March, so that the leap day comes last.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468;
    Some(days * DAY + hour * 3600 + min * 60 + sec)
}

/// The lines for the names that lead nowhere, one for each reason when it is the same for all.
fn off(names: &[String], not: &[Option<&str>]) -> Vec<String> {
    let mut lines = vec![];
    if let Some(Some(why)) = not.first().filter(|w| not.iter().all(|o| o == *w)) {
        lines.push(format!("Local names are off: {why} them"));
    } else {
        for (name, why) in names.iter().zip(not) {
            lines.extend(why.map(|why| format!("Off: {why} {name}")));
        }
    }
    if let Some(i) = lines.iter().position(|l| l.contains(NOT_FOUND)) {
        lines.insert(i + 1, ALLOW_IT.into());
    }
    lines
}

/// Look now and again for as long as the app runs, and turn the names on and off.
pub fn watch(look: Look, tools: &Arc<Supervisor>) {
    let all: Vec<_> = tools.status().tools.into_iter().map(|t| t.name).collect();
    let names: Vec<_> = all.iter().map(|t| format!("app.{t}.local")).collect();
    let tools = Arc::downgrade(tools);
    std::thread::spawn(move || {
        let mut on = vec![false; all.len()];
        loop {
            let next = Instant::now() + look.every;
            let mut seen = look.once(&names);
            let again = match &seen {
                Ok(not) => on.iter().zip(not).any(|(on, not)| *on && not.is_some()),
                Err(s) => matches!(s, Sign::Unclear(_)),
            };
            if again {
                std::thread::sleep(look.pause);
                seen = look.once(&names);
            }
            let Some(t) = tools.upgrade() else { return };
            let (good, mut say) = match seen {
                Ok(not) => (not.iter().map(Option::is_none).collect(), off(&names, &not)),
                Err(Sign::Open(lines)) => (vec![false; all.len()], lines),
                Err(Sign::Unclear(why)) => {
                    let mut lines = vec![format!("Local names are off: {why}")];
                    if why == BLOCKED {
                        lines.push(ALLOW_IT.into());
                    }
                    (vec![false; all.len()], lines)
                }
                Err(Sign::Closed) => unreachable!("that is not an error"),
            };
            for i in 0..all.len() {
                if on[i] && !good[i] {
                    on[i] = false;
                    t.name(&all[i], None);
                }
            }
            if on != good {
                let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
                if quiet(
                    &t.status(),
                    now.map_or(0, |n| n.as_secs() as i64),
                    look.quiet,
                ) {
                    for i in 0..all.len() {
                        if !on[i] && good[i] {
                            on[i] = true;
                            t.name(&all[i], Some(names[i].clone()));
                        }
                    }
                } else {
                    say.push(WAITING.into());
                }
            }
            t.names(say);
            drop(t);
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::ToolStatus;
    use serde_json::json;

    #[test]
    fn a_time_is_read_as_the_tools_write_it() {
        assert_eq!(seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds("2000-02-29T12:00:01Z"), Some(951_825_601));
        assert_eq!(seconds("2026-12-22T09:35:21Z"), Some(1_797_932_121));
        assert_eq!(seconds("2026-12-22T09:35:21.5Z"), Some(1_797_932_121));
        for bad in [
            "",
            "now",
            "2026-12-22",
            "2026-13-01T00:00:00Z",
            "2026-12-22T09:35:21+10:00",
        ] {
            assert_eq!(seconds(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_quiet_moment_is_ten_minutes_without_use_on_any_page() {
        const NOW: i64 = 1_797_932_121; // 2026-12-22T09:35:21Z
        let tool = |state, last_use: Option<&str>, unsent| ToolStatus {
            name: "floor".into(),
            title: "Floor".into(),
            address: "http://floor.localhost:1".into(),
            hostname: None,
            state,
            summary: "".into(),
            reason: None,
            note: None,
            needs_attention: false,
            pid: None,
            version: None,
            last_use: last_use.map(Into::into),
            unsent,
            stand_in: false,
            log: "".into(),
        };
        let is = |t| {
            let tools = vec![tool(State::Running, None, false), t];
            let s = Status {
                version: "".into(),
                test_copy: false,
                notice: None,
                commands: vec![],
                names: vec![],
                update: None,
                notifications_off: false,
                look: None,
                offer: None,
                tools,
            };
            quiet(&s, NOW, Duration::from_secs(600))
        };
        let up = State::Running;
        assert!(is(tool(up, None, false)));
        assert!(is(tool(State::Stopped, None, false)));
        assert!(is(tool(up, Some("2026-12-22T09:25:21Z"), false)));
        assert!(!is(tool(up, Some("2026-12-22T09:25:22Z"), false)));
        assert!(!is(tool(up, Some("a while ago"), false)));
        // Text that was not sent counts for a day.
        assert!(!is(tool(up, Some("2026-12-21T09:35:22Z"), true)));
        assert!(is(tool(up, Some("2026-12-21T09:35:21Z"), true)));
        assert!(!is(tool(up, None, true)));
        for s in [State::Starting, State::Stopping, State::Restarting] {
            assert!(!is(tool(s, None, false)), "{s:?}");
        }
    }

    #[test]
    fn docker_says_closed_only_when_every_port_of_the_proxy_is_on_loopback() {
        let on = |ports: &[(&str, u16)]| {
            let ports: Vec<_> = ports
                .iter()
                .map(|(ip, p)| json!({ "IP": ip, "PrivatePort": 1, "PublicPort": p }))
                .collect();
            published(&json!([
                { "Ports": [{ "IP": "0.0.0.0", "PublicPort": 5432 }, { "PrivatePort": 6379 }] },
                { "Ports": ports },
            ]))
        };
        let is_open = |s| matches!(s, Sign::Open(_));
        let local = "127.0.0.1";
        assert_eq!(on(&[(local, 80), (local, 443)]), Sign::Closed);
        assert_eq!(on(&[(local, 80), ("::1", 443)]), Sign::Closed);
        for at in ["0.0.0.0", "::", "192.168.1.5", "", "what"] {
            assert!(is_open(on(&[(local, 80), (at, 443)])), "{at}");
            assert!(is_open(on(&[(at, 80), (local, 443)])), "{at}");
        }
        let more = on(&[(local, 80), (local, 443), ("0.0.0.0", 8443)]);
        assert!(is_open(more), "another way to the same pages");
        for few in [&[][..], &[(local, 443)], &[(local, 80)]] {
            assert!(matches!(on(few), Sign::Unclear(_)));
        }
    }

    #[test]
    fn a_body_in_chunks_is_whole_or_nothing() {
        let all = b"4\r\n[1,2\r\n2;x=y\r\n,3\r\n1\r\n]\r\n0\r\n\r\n";
        assert_eq!(join(all).unwrap(), b"[1,2,3]");
        for cut in 0..all.len() - 4 {
            assert_eq!(join(&all[..cut]), None, "{cut}");
        }
        assert_eq!(join(b"ffffffffffffffff\r\nx"), None);
    }

    #[test]
    fn one_that_is_gone_before_it_is_asked_is_a_dropped_connection() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let p = Place {
            at: l.local_addr().unwrap(),
            secure: true,
        };
        std::thread::spawn(move || {
            for c in l.incoming() {
                // With a reset, as OrbStack does.
                let on = libc::linger {
                    l_onoff: 1,
                    l_linger: 0,
                };
                let c = c.unwrap();
                let fd = std::os::fd::AsRawFd::as_raw_fd(&c);
                let size = std::mem::size_of_val(&on) as u32;
                let at = (&raw const on).cast();
                unsafe { libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_LINGER, at, size) };
            }
        });
        let s = Duration::from_secs(5);
        for _ in 0..500 {
            assert_eq!(knock(&p, "app.floor.local", s, s), Sign::Closed);
        }
    }

    #[test]
    fn every_address_of_this_mac_is_asked_but_its_loopback() {
        let all = places().unwrap();
        assert!(all.iter().all(|p| !p.at.ip().is_loopback()));
        assert!(all.iter().all(|p| p.secure == (p.at.port() == 443)));
        // The address that packets to elsewhere would leave from. Nothing is sent.
        let s = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        if s.connect("192.0.2.1:9").is_ok() {
            let mine = s.local_addr().unwrap().ip();
            assert_eq!(all.iter().filter(|p| p.at.ip() == mine).count(), 2);
        }
    }

    /// `ifconfig` is macOS's own list, IPv6 and VPN included.
    #[test]
    fn no_address_that_ifconfig_shows_is_left_out() {
        let shown = std::process::Command::new("/sbin/ifconfig")
            .arg("-a")
            .output();
        let shown = String::from_utf8(shown.unwrap().stdout).unwrap();
        let words = |l: &str| l.split_whitespace().map(String::from).collect::<Vec<_>>();
        let want: std::collections::BTreeSet<IpAddr> = shown
            .lines()
            .map(words)
            .filter(|w| w.len() > 1 && ["inet", "inet6"].contains(&w[0].as_str()))
            .map(|w| w[1].split('%').next().unwrap().parse().unwrap())
            .filter(|a: &IpAddr| !a.is_loopback())
            .collect();
        for port in [HTTP, HTTPS] {
            let all = places().unwrap().into_iter().map(|p| p.at);
            let asked = all.filter(|a| a.port() == port).map(|a| a.ip()).collect();
            assert_eq!(want, asked, "port {port}");
        }
        // The bare address of a link cannot be reached without its network.
        for p in places().unwrap() {
            if let SocketAddr::V6(a) = p.at {
                assert!(!a.ip().is_unicast_link_local() || a.scope_id() != 0, "{a}");
            }
        }
    }

    #[test]
    fn a_name_counts_as_here_only_when_all_its_addresses_are_loopback() {
        let at = |a: &str| SocketAddr::new(a.parse().unwrap(), HTTPS);
        assert_eq!(found(&[]), Here::NotFound);
        assert_eq!(found(&[at("127.0.0.1"), at("::1")]), Here::Only);
        for other in ["192.168.1.5", "0.0.0.0", "fe80::1"] {
            assert_eq!(found(&[at(other)]), Here::Elsewhere, "{other}");
            assert_eq!(found(&[at("127.0.0.1"), at(other)]), Here::Elsewhere);
        }
        // Through the resolver of this Mac. An address needs no network to be found.
        assert_eq!(here("localhost"), Here::Only);
        assert_eq!(here("192.0.2.1"), Here::Elsewhere);
    }

    #[test]
    fn a_check_that_gets_stuck_does_not_count_as_closed() {
        let ms = Duration::from_millis;
        let (tx, rx) = channel();
        tx.send(Sign::Closed).unwrap();
        tx.send(Sign::Closed).unwrap();
        assert_eq!(both(&rx, 2, ms(50)), Sign::Closed);
        tx.send(Sign::Closed).unwrap();
        let late = "the proxy could not be checked in time";
        assert_eq!(both(&rx, 2, ms(50)), Sign::Unclear(late.into()));
    }

    #[test]
    fn a_proxy_that_answers_for_one_name_only_is_open() {
        use std::os::unix::net::UnixListener;
        let d = tempfile::tempdir_in("/tmp").unwrap();
        let socket = d.path().join("d.sock");
        let docker = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            for c in docker.incoming() {
                let mut c = c.unwrap();
                let _ = c.read(&mut [0; 1024]);
                let list = json!([{ "Ports": [{ "IP": "127.0.0.1", "PublicPort": 80 }, { "IP": "::1", "PublicPort": 443 }] }]);
                let _ = write!(c, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{list}");
            }
        });
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let place = Place {
            at: l.local_addr().unwrap(),
            secure: true,
        };
        std::thread::spawn(move || {
            for c in l.incoming() {
                let mut c = c.unwrap();
                let mut asked = [0; 1024];
                let n = c.read(&mut asked).unwrap_or(0);
                if String::from_utf8_lossy(&asked[..n]).contains("app.floor.local") {
                    let _ = c.write_all(&[22]);
                }
            }
        });
        let look = Look {
            docker: vec![socket],
            places: Box::new(move || Ok(vec![place])),
            ..Look::default()
        };
        let is = |names: &[&str]| {
            let names: Vec<_> = names.iter().map(|n| format!("app.{n}.local")).collect();
            look.proxy_is(&names)
        };
        assert_eq!(is(&["drafting-desk", "rulebook"]), Sign::Closed);
        assert!(matches!(is(&["drafting-desk", "floor"]), Sign::Open(_)));
        assert!(matches!(is(&["floor", "drafting-desk"]), Sign::Open(_)));
    }

    #[test]
    fn names_are_off_within_a_minute_of_the_proxy_being_opened() {
        let (l, t) = (Look::default(), crate::config::Timing::default());
        let try_once = l.connect + l.silence + SPARE;
        // Opened just after it was asked. Then two tries that take as long as they may, and a tool that is killed.
        let worst = l.every + try_once * 2 + l.pause + t.stop_term + t.stop_kill;
        assert!(worst < Duration::from_secs(60), "{worst:?}");
    }

    #[test]
    fn the_menu_says_which_names_are_off_and_why() {
        let names = ["app.floor.local", "app.rulebook.local"].map(String::from);
        let say = |a, b| off(&names, &[a, b]).join(" | ");
        assert_eq!(say(None, None), "");
        assert_eq!(
            say(Some(NO_WAY), Some(NO_WAY)),
            "Local names are off: the proxy does not lead to them"
        );
        assert_eq!(
            say(None, Some(ELSEWHERE)),
            "Off: other devices could answer to app.rulebook.local"
        );
        assert_eq!(
            say(Some(NOT_FOUND), Some(NO_WAY)),
            format!("Off: this Mac does not find app.floor.local | {ALLOW_IT} | Off: the proxy does not lead to app.rulebook.local")
        );
    }

    #[test]
    fn a_line_fits_the_menu() {
        let v6 = "fe80::1234:5678:9abc:def0%24";
        for l in [
            CLOSE_IT.to_string(),
            WAITING.into(),
            ALLOW_IT.into(),
            format!("Local names are off: {BLOCKED}"),
            format!("Off: {ELSEWHERE} app.drafting-desk.local"),
            format!("It answers at {v6}, port 443"),
        ] {
            assert!(l.chars().count() <= 70, "{l}");
        }
    }

    /// `cargo test --lib names -- --ignored --nocapture`. It only looks, and changes nothing.
    #[test]
    #[ignore = "it shows what this Mac's own proxy is"]
    fn what_this_mac_says() {
        let look = Look::default();
        let names = ["drafting-desk", "review-desk", "floor", "rulebook", "none"];
        let names = names.map(|n| format!("app.{n}.local"));
        let began = Instant::now();
        println!("Docker: {:?}", docker_says(&look.docker, look.silence));
        for p in places().unwrap() {
            println!(
                "{p:?}: {:?}",
                knock(&p, &names[0], look.connect, look.silence)
            );
        }
        let handshake = Place {
            at: (Ipv4Addr::LOCALHOST, HTTPS).into(),
            secure: true,
        };
        let s = knock(&handshake, &names[0], look.connect, look.silence);
        println!("a handshake at loopback, which has to be answered: {s:?}");
        println!("one after the other: {:?}", began.elapsed());
        let began = Instant::now();
        println!("{:?} in {:?}", look.once(&names), began.elapsed());
    }
}
