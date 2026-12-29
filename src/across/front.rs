//! On a joined Mac, the tools' pages at their usual addresses: part 1, "Pages". It answers the browser, and gets what it says from the Mac with
//! the records.
//!
//! **What the browser is given is decided here**, by the lists in this file, and not by the other Mac: which headers, which cookies, and where
//! a page may lead. And so is who may ask. Any website that is open in the browser can send something to these ports.
//!
//! Each connection has one request and a thread of its own, and nothing is kept between two of them. So a page that was left open, or a Mac
//! that slept, needs nothing here to go on: the next request goes over whatever link there is by then.
//!
//! **Each change has a number of its own, made for it here, and is sent once.** After a break the other Mac is only asked what became of it.
//!
//! **Cookies of the other Mac have a name of their own here** ([`Names::cookies`]), because the address is the same one that this Mac's own
//! tool has when it has not joined. So a sign-in from before never goes to the other Mac, and after leaving no tool here takes that Mac's for
//! its own.

use super::asks::{shown, LINE};
use super::calls::steady;
use super::change::{came, Came};
use super::check::{Code, Refused, BODY, PAGE};
use super::link::{Road, Stream};
use super::request::{good_header, read_head, Asked, Header, CHANGES, READS};
use crate::link::speaks::Between;
use crate::links::new_ticket;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Result as Io, Write};
use std::net::{Shutdown, TcpStream};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Requests over the link at once, of all pages here together, and of one tool. A browser has six connections to each address at most. So
/// four of them fit for each tool, and two tools with all their pages open leave room for the others.
const AT_ONCE: usize = 64;
const OF_ONE: usize = 24;
/// Connections to one port, also those that say nothing. Browsers open some in advance.
const CONNECTIONS: usize = 64;
const PIECE: usize = 64 << 10;
/// The longest answer to a change. It is read whole before the browser gets any of it, so that a break in it can still be told in words.
const ANSWER: usize = 16 << 20;
/// How much a browser may send behind its request before it counts as broken.
const BEHIND: usize = 64 << 10;

/// The waits, in one place, so that a test can shorten them.
#[derive(Debug, Clone, Copy)]
pub struct Waits {
    /// For the first line and the headers.
    pub head: Duration,
    /// For the next byte of a body, and for the browser or the link to take one.
    pub byte: Duration,
    pub body: Duration,
    /// Between two looks whether the browser still waits.
    pub look: Duration,
    /// How long the other Mac is asked what became of a change.
    pub asks: Duration,
}

impl Default for Waits {
    fn default() -> Waits {
        let s = Duration::from_secs;
        Waits {
            head: s(10),
            byte: s(30),
            body: s(120),
            look: Duration::from_millis(500),
            asks: s(60),
        }
    }
}

/// A tool as this Mac knows it.
pub struct Names {
    pub tool: String,
    pub title: String,
    pub port: u16,
    /// The custom host name here. The other Mac never hears of it.
    pub hostname: Option<String>,
    /// What the Mac with the records is called.
    pub mac: String,
    /// The link leads to no other Mac than this.
    pub between: Between,
    /// How the name of each cookie of that Mac begins here, for as long as this Mac is joined to it: see `keep::Away`.
    pub cookies: String,
    /// Whether `mac.json` says at this moment that this Mac is joined, and still by the same joining.
    pub still: Box<dyn Fn() -> bool + Send + Sync>,
}

/// One for the whole app.
#[derive(Default)]
pub struct Front {
    road: OnceLock<Arc<dyn Road>>,
    /// Requests over the link now, by tool.
    places: Mutex<BTreeMap<String, usize>>,
    /// Changes that the browser has given up, while the other Mac is told. If it does not listen, that takes minutes.
    telling: AtomicUsize,
    waits: Waits,
}

/// What the browser is told in place of an answer.
#[derive(Debug, PartialEq)]
struct No {
    status: u16,
    /// For the page's own script, in `Millryte-Says`.
    says: Option<&'static str>,
    text: String,
}

impl No {
    fn new(status: u16, says: Option<&'static str>, text: impl Into<String>) -> No {
        let text = text.into();
        No { status, says, text }
    }
}

/// A request that may be passed on.
#[derive(Debug)]
struct Request {
    method: String,
    path: String,
    headers: Vec<Header>,
    /// The address that the browser asked, without a path.
    base: String,
    size: usize,
    /// HTTP/1.0 has no chunks. Some proxies speak it.
    old: bool,
    /// It can show a page in place of the answer.
    shows: bool,
}

impl Request {
    fn reads(&self) -> bool {
        READS.contains(&&*self.method)
    }
}

/// Why nothing more is read of an answer.
#[derive(Debug, PartialEq)]
enum End {
    /// Nobody waits for it any more.
    Gone,
    /// The link broke.
    Cut,
}

/// A change that the browser has given up: its number, and when that was made.
type GivenUp = (String, i64);

#[derive(Deserialize)]
struct Answer {
    status: Option<u16>,
    headers: Option<Vec<Header>>,
    stdout: Option<u64>,
    length: Option<u64>,
    state: Option<String>,
}

#[derive(Deserialize)]
struct Refusal {
    code: String,
    text: String,
}

#[derive(Deserialize)]
struct Said {
    answer: Option<Answer>,
    refused: Option<Refusal>,
}

struct Place<'a>(&'a Front, &'a str);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        if let Some(n) = self.0.places.lock().unwrap().get_mut(self.1) {
            *n -= 1;
        }
    }
}

/// Reads until a moment, however slowly the bytes come, and no longer than `each` for the next one.
struct Until<'a> {
    c: &'a TcpStream,
    end: Instant,
    each: Duration,
}

impl Read for Until<'_> {
    fn read(&mut self, to: &mut [u8]) -> Io<usize> {
        let left = self.end.saturating_duration_since(Instant::now());
        let wait = left.min(self.each).as_millis() as i32;
        let mut p = libc::pollfd {
            fd: self.c.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // Not a time limit on the socket: macOS refuses to set one once the other side has closed.
        match unsafe { libc::poll(&mut p, 1, wait) } {
            0 => Err(ErrorKind::TimedOut.into()),
            n if n < 0 => Err(Error::last_os_error()),
            _ => self.c.read(to),
        }
    }
}

/// The way to the Mac that a request went to, and to no other one that this Mac has joined since.
struct Same<'a>(&'a Front, &'a Names);

impl Road for Same<'_> {
    /// For which Mac it is, a [`Names`] says itself.
    fn open_to(&self, _: Option<&Between>) -> Result<Box<dyn Stream>, Refused> {
        self.0.opens(self.1)
    }
}

impl Front {
    /// The way to the other Mac. Until it is there, every request hears that Millryte is starting.
    pub fn leads(&self, road: Arc<dyn Road>) {
        let _ = self.road.set(road);
    }

    /// What answers each connection to a tool's port. **Once it is dropped, nothing more is passed on**, also of what came before.
    pub fn serves(self: &Arc<Self>, names: Names) -> impl Fn(TcpStream) + Send + 'static {
        let (front, names) = (self.clone(), Arc::new(names));
        let (open, alive) = (Arc::new(()), Arc::new(()));
        move |c| {
            if Arc::strong_count(&open) > CONNECTIONS {
                // Not read first: that could take a while, and nobody else is answered meanwhile.
                let _ = tells(&c, None, &names, &too_many(&names));
                return;
            }
            let (front, names) = (front.clone(), names.clone());
            let (one, alive) = (open.clone(), Arc::downgrade(&alive));
            // Without a thread the connection is closed, and the browser says so.
            let _ = std::thread::Builder::new().spawn(move || {
                let given_up = front.one(&names, &c, || alive.strong_count() > 0);
                drop((c, one));
                if let Some((number, made)) = given_up {
                    let road = Same(&front, &names);
                    super::pass::tell(&road, &number, || Some(age(made)));
                    front.telling.fetch_sub(1, SeqCst);
                }
            });
        }
    }

    fn one(&self, names: &Names, c: &TcpStream, alive: impl Fn() -> bool) -> Option<GivenUp> {
        c.set_nonblocking(false).ok()?;
        c.set_write_timeout(Some(self.waits.byte)).ok()?;
        let mut from = BufReader::new(Until {
            c,
            end: Instant::now() + self.waits.head,
            each: self.waits.head,
        });
        let request = match read_head(&mut from) {
            Ok((first, headers)) => request(names, &first, headers),
            Err(e) if e.kind() == ErrorKind::InvalidData => Err(cannot(names)),
            // It has closed, or says nothing.
            Err(_) => return None,
        };
        let refused = |r: Option<&Request>, no: No| {
            if tells(c, r, names, &no).is_ok() {
                self.lets_go(c);
            }
        };
        let r = match request {
            Ok(Ok(r)) => r,
            Ok(Err(to)) => {
                let head = format!("HTTP/1.1 307 \r\nLocation: {to}\r\nContent-Length: 0\r\n");
                let _ = says(c, &head, b"");
                return None;
            }
            Err(no) => {
                refused(None, no);
                return None;
            }
        };
        if !alive() {
            return None;
        }
        // Not sent at all, rather than given up later without a word to the other Mac.
        if !r.reads() && self.telling.load(SeqCst) >= AT_ONCE {
            refused(Some(&r), too_many(names));
            return None;
        }
        // Before the body, which takes room.
        let Some(place) = self.place(&names.tool) else {
            refused(Some(&r), too_many(names));
            return None;
        };
        let done = if r.reads() {
            self.page(names, &r, c).map(|()| None)
        } else {
            let until = from.get_mut();
            until.end = Instant::now() + self.waits.body;
            until.each = self.waits.byte;
            let mut body = vec![0; r.size];
            // Cut off, or too slow. Nothing was sent.
            from.read_exact(&mut body).ok()?;
            if !alive() {
                return None;
            }
            self.change(names, &r, &body, c)
        };
        if matches!(done, Ok(Some(_))) {
            self.telling.fetch_add(1, SeqCst);
        }
        drop(place);
        done.unwrap_or_else(|no| {
            refused(Some(&r), no);
            None
        })
    }

    fn place<'a>(&'a self, tool: &'a str) -> Option<Place<'a>> {
        let mut all = self.places.lock().unwrap();
        let sum: usize = all.values().sum();
        let mine = all.entry(tool.into()).or_default();
        if sum >= AT_ONCE || *mine >= OF_ONE {
            return None;
        }
        *mine += 1;
        Some(Place(self, tool))
    }

    fn opens(&self, names: &Names) -> Result<Box<dyn Stream>, Refused> {
        let starting = || {
            let why = "Millryte is still starting. Try again in a moment";
            Refused::new(Code::Unavailable, why)
        };
        let road = self.road.get().ok_or_else(starting)?;
        let mut far = road
            .open_to(Some(&names.between))
            .map_err(|r| match r.code {
                Code::OtherMac => starting(),
                _ => r,
            })?;
        // Asked once there is a stream, and before a byte goes over it. The link has looked for another Mac, and this is also for the same one
        // that was left and joined again: its cookies have other names since.
        if !(names.still)() {
            return Err(starting());
        }
        let _ = far.limit(Some(self.waits.byte));
        Ok(far)
    }

    /// From here on each read of it ends soon, so that the browser can be looked at.
    fn answers(&self, mut far: Box<dyn Stream>) -> BufReader<Box<dyn Stream>> {
        // It can fail once the other side has ended. Then no read waits, either.
        let _ = far.limit(Some(self.waits.look));
        BufReader::with_capacity(PIECE, far)
    }

    /// `Ok` also if nobody waits for it any more: its stream is let go of then, and the other Mac hears that.
    fn page(&self, names: &Names, r: &Request, c: &TcpStream) -> Result<(), No> {
        let line = json!({ "page": { "tool": names.tool, "method": r.method, "path": r.path, "headers": r.headers } });
        let line = fits(names, line)?;
        let unreachable = |why: Refused| No::new(503, Some("unreachable"), reading(&why.text));
        let mut far = self.opens(names).map_err(unreachable)?;
        // Also after an error: a refusal can have come before all of this was sent.
        let _ = far.write_all(&line).and_then(|()| far.finish());
        let mut from = self.answers(far);
        let said = match hears(&mut from, c) {
            Ok(said) => said,
            Err(End::Gone) => return Ok(()),
            Err(End::Cut) => {
                let why = crate::link::words::just_lost(&names.mac);
                return Err(No::new(503, Some("unreachable"), format!("{why}.")));
            }
        };
        if let Some(why) = said.refused {
            return Err(refusal(names, &why, true));
        }
        let of = |a: Answer| Some((a.status?, a.headers?, a.stdout, a.length));
        let answer = said.answer.and_then(of);
        let shown = answer.and_then(|(status, headers, stdout, length)| {
            let body = match (&*r.method, status) {
                (_, 204 | 304) => Size::None(None),
                ("HEAD", _) => Size::None(length),
                _ => stdout.map_or(Size::Unknown, Size::Of),
            };
            Some((head(names, r, status, &headers, body)?, body))
        });
        let (head, body) = shown.ok_or_else(|| {
            let (title, mac) = (&names.title, &names.mac);
            let why = format!("{mac} gave an answer for {title} that cannot be shown here. Try again. If that does not help, update Millryte on both Macs.");
            No::new(502, Some("unreachable"), why)
        })?;
        if says(c, &head, b"").is_ok() && passes(&mut from, c, body, r.old) == Err(End::Cut) {
            cuts(c);
        }
        Ok(())
    }

    /// Gives back the number if the browser has given it up.
    fn change(
        &self,
        names: &Names,
        r: &Request,
        body: &[u8],
        c: &TcpStream,
    ) -> Result<Option<GivenUp>, No> {
        let made = steady();
        // **For this request only.** The other Mac takes a second change with a number that it knows for the first one.
        let number = new_ticket().map_err(|e| {
            let why = format!("This Mac could not begin: {e}. Nothing was done.");
            No::new(503, Some("not_done"), why)
        })?;
        let mut files = vec![];
        if !body.is_empty() {
            files.push(json!({ "name": "body", "size": body.len(), "modified": 0 }));
        }
        let line = json!({ "call": { "number": number, "kind": "page", "tool": names.tool, "method": r.method, "path": r.path,
            "headers": r.headers, "start_within": 60, "files": files } });
        let line = fits(names, line)?;
        let not_sent = |why: Refused| No::new(503, Some("not_done"), why.text);
        let mut far = self.opens(names).map_err(not_sent)?;
        let mut takes = far.write_all(&line).is_ok();
        for piece in body.chunks(PIECE) {
            if is_gone(c) {
                return Ok(Some((number, made)));
            }
            takes = takes && far.write_all(piece).is_ok();
        }
        if takes {
            let _ = far.finish();
        }
        let mut from = self.answers(far);
        let said = match hears(&mut from, c) {
            Ok(said) => said,
            Err(End::Gone) => return Ok(Some((number, made))),
            Err(End::Cut) => {
                drop(from);
                return match self.asks(names, &number, made, c) {
                    Some(no) => Err(no(names)),
                    None => Ok(Some((number, made))),
                };
            }
        };
        if let Some(why) = said.refused {
            return Err(refusal(names, &why, false));
        }
        let Some(answer) = said.answer else {
            return Err(unknown(names));
        };
        let (Some(status), Some(headers)) = (answer.status, &answer.headers) else {
            return Err(became(&answer)(names));
        };
        // It is over, whatever becomes of the rest.
        let body = match whole(&mut from, c, answer.stdout) {
            Ok(body) => body,
            Err(End::Gone) => return Ok(None),
            Err(End::Cut) => return Err(lost(status)(names)),
        };
        let size = match status {
            204 | 304 => Size::None(None),
            _ => Size::Of(body.len() as u64),
        };
        let head = head(names, r, status, headers, size).ok_or_else(|| lost(status)(names))?;
        let _ = says(c, &head, &body);
        Ok(None)
    }

    /// What became of a change whose answer got lost. `None` if nobody waits for that any more.
    fn asks(
        &self,
        names: &Names,
        number: &str,
        made: i64,
        c: &TcpStream,
    ) -> Option<fn(&Names) -> No> {
        let end = Instant::now() + self.waits.asks;
        loop {
            if let Ok(mut far) = self.opens(names) {
                let ask = json!({ "ask": { "number": number, "age": age(made), "wait": true } });
                let _ = far
                    .write_all(format!("{ask}\n").as_bytes())
                    .and_then(|()| far.finish());
                match hears(&mut self.answers(far), c) {
                    Ok(Said {
                        answer: Some(a), ..
                    }) => return Some(became(&a)),
                    Ok(Said {
                        refused: Some(why), ..
                    }) if why.code == "unavailable" => {}
                    Ok(_) => return Some(unknown),
                    Err(End::Gone) => return None,
                    Err(End::Cut) => {}
                }
            }
            if is_gone(c) {
                return None;
            }
            // Nobody else knows the number, and one that says so would not say what became of the change.
            if Instant::now() >= end || !(names.still)() {
                return Some(unknown);
            }
            std::thread::sleep(self.waits.look);
        }
    }

    /// Closed with something unread, the browser could lose the answer.
    fn lets_go(&self, c: &TcpStream) {
        if c.shutdown(Shutdown::Write).is_err() {
            return;
        }
        let rest = Until {
            c,
            end: Instant::now() + self.waits.head,
            each: self.waits.head,
        };
        let _ = std::io::copy(&mut rest.take(4 * BODY), &mut std::io::sink());
    }
}

/// In seconds, and never too small: then a change could count as never made although nobody knows.
fn age(made: i64) -> u64 {
    (steady() - made) as u64 / 1000 + 1
}

// ---------------------------------------------------------------- what may be asked

/// These are passed on, and no others. Of `Cookie` only what [`theirs_only`] leaves.
const PASSED: [&str; 5] = [
    "accept",
    "accept-language",
    "content-type",
    "origin",
    "x-rulebook-unlock",
];

/// By the table in part 1 of the tool agreement. The other `Ok` is the address to go to instead.
fn request(
    names: &Names,
    first: &str,
    headers: Vec<Header>,
) -> Result<Result<Request, String>, No> {
    let all = |name: &str| -> Vec<&str> {
        let same = headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name));
        same.map(|(_, v)| v.as_str()).collect()
    };
    let words: Vec<&str> = first.split(' ').collect();
    let &[method, path, version] = &words[..] else {
        return Err(cannot(names));
    };
    if !["HTTP/1.1", "HTTP/1.0"].contains(&version) {
        return Err(cannot(names));
    }
    let reads = READS.contains(&method);
    let methods: Vec<&'static str> = READS.into_iter().chain(CHANGES).collect();
    let own = format!("{}.localhost:{}", names.tool, names.port);
    let elsewhere = || {
        let text = format!("{} is at http://{own} on this Mac.", names.title);
        Err(No::new(403, None, text))
    };
    let host = match all("host")[..] {
        [host] => host.to_ascii_lowercase(),
        _ => return elsewhere(),
    };
    let custom = names.hostname.as_ref();
    let base = if host == own {
        format!("http://{own}")
    } else if custom.is_some_and(|h| h.eq_ignore_ascii_case(&host)) {
        format!("https://{host}")
    } else {
        let local = ["127.0.0.1", "localhost", "[::1]"];
        let here = local.iter().any(|h| host == format!("{h}:{}", names.port));
        let good = Asked::of(&READS, method, path.into(), vec![]).is_ok();
        if here && good {
            return Ok(Err(format!("http://{own}{path}")));
        }
        return elsewhere();
    };
    // **Before anything else of it counts:** another website may neither read nor change anything here.
    let origin = all("origin");
    let theirs = || {
        let text = format!("Only {}'s own page can do that.", names.title);
        Err(No::new(403, None, text))
    };
    if origin.iter().any(|o| *o != base) || !reads && origin.len() != 1 {
        return theirs();
    }
    // A link to a page, on whatever website it is. No frame and no picture. A browser that says none of these is judged by the two above.
    let leads = method == "GET"
        && all("sec-fetch-mode") == ["navigate"]
        && all("sec-fetch-dest") == ["document"];
    let site = all("sec-fetch-site");
    if !matches!(site[..], [] | ["same-origin"] | ["none"]) && !(leads && site.len() == 1) {
        return theirs();
    }
    // It would stay in the browser at this address, also after this Mac has left the other one.
    if all("sec-fetch-dest").contains(&"serviceworker") {
        return Err(cannot(names));
    }
    if !methods.contains(&method) {
        let mut no = cannot(names);
        no.status = 405;
        return Err(no);
    }
    if Asked::of(&methods, method, path.into(), vec![]).is_err() {
        return Err(cannot(names));
    }
    let size = match (&all("transfer-encoding")[..], &all("content-length")[..]) {
        ([], []) => 0,
        ([], [n]) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
            n.parse().unwrap_or(u64::MAX)
        }
        _ => return Err(cannot(names)),
    };
    if reads && size > 0 {
        return Err(cannot(names));
    }
    if size > BODY {
        return Err(too_large(names));
    }
    let shows = method == "GET" && all("accept").iter().any(|a| a.contains("text/html"));
    let passes = |(name, value): &Header| {
        if name.eq_ignore_ascii_case("cookie") {
            return Some((name.clone(), theirs_only(names, value)?));
        }
        let good = PASSED.iter().any(|p| name.eq_ignore_ascii_case(p));
        good.then(|| (name.clone(), value.clone()))
    };
    let passed = headers.iter().filter_map(passes).collect();
    let (method, path) = (method.into(), path.into());
    Ok(Ok(Request {
        method,
        path,
        base,
        size: size as usize,
        old: version == "HTTP/1.0",
        shows,
        headers: passed,
    }))
}

/// The cookies that the other Mac has set, by the names that it gave them. `None` if there are none.
fn theirs_only(names: &Names, all: &str) -> Option<String> {
    let named = |c: &&str| c.find('=').is_some_and(|at| at > 0);
    let all: Vec<_> = all
        .split(';')
        .filter_map(|c| c.trim().strip_prefix(&*names.cookies))
        .filter(named)
        .collect();
    (!all.is_empty()).then(|| all.join("; "))
}

/// The line, if the other Mac would read it.
fn fits(names: &Names, line: Value) -> Result<Vec<u8>, No> {
    let line = format!("{line}\n").into_bytes();
    if line.len() > PAGE {
        return Err(cannot(names));
    }
    Ok(line)
}

// ---------------------------------------------------------------- what the browser is given

/// These may come from the other Mac, as they are. `Location` and `Set-Cookie` are looked at, and `Cache-Control` is always our own: after
/// leaving, or with another Mac, no page of this one may come back out of the browser's memory.
const GIVEN: [&str; 6] = [
    "content-type",
    "content-security-policy",
    "x-content-type-options",
    "x-frame-options",
    "referrer-policy",
    "retry-after",
];

/// How long a body is.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Size {
    /// There is none. With what is said about the page all the same.
    None(Option<u64>),
    Of(u64),
    /// Only its end shows it.
    Unknown,
}

/// `None` if this answer breaks a rule. Nothing of it is shown then.
fn head(names: &Names, r: &Request, status: u16, headers: &[Header], body: Size) -> Option<String> {
    if !(200..600).contains(&status) || !headers.iter().all(good_header) {
        return None;
    }
    let mut all = format!("HTTP/1.1 {status} \r\n");
    for (name, value) in headers {
        let name = name.to_ascii_lowercase();
        if GIVEN.contains(&&*name) {
            all += &format!("{name}: {value}\r\n");
        } else if name == "set-cookie" {
            // Left out if it breaks a rule. The answer is shown all the same.
            if is_plain_cookie(value) {
                let value = for_now(value);
                all += &format!("{name}: {}{value}\r\n", names.cookies);
            }
        } else if name == "location" {
            all += &format!("location: {}\r\n", leads_to(names, &r.base, value)?);
        }
    }
    match body {
        Size::Of(n) | Size::None(Some(n)) => all += &format!("Content-Length: {n}\r\n"),
        Size::Unknown if !r.old => all += "Transfer-Encoding: chunked\r\n",
        _ => {}
    }
    Some(all)
}

/// A page of the same tool, at the address that the browser asked. Never anywhere else.
fn leads_to(names: &Names, base: &str, to: &str) -> Option<String> {
    let own = format!("http://{}.localhost:", names.tool);
    let path = match to.strip_prefix(&own) {
        // Its port there is the other Mac's business.
        Some(rest) => {
            let (port, _) = rest.split_once('/')?;
            let good = !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
            good.then(|| &rest[port.len()..])?
        }
        None => to,
    };
    Asked::of(&READS, "GET", path.into(), vec![]).ok()?;
    Some(format!("{base}{path}"))
}

/// What a cookie may say about itself.
const SAID: [&str; 6] = [
    "expires", "httponly", "max-age", "path", "samesite", "secure",
];

/// Only for this address, not for scripts, and never sent along from another website.
fn is_plain_cookie(value: &str) -> bool {
    let mut parts = value.split(';').map(str::trim);
    let of_a_name = |b: u8| b.is_ascii_alphanumeric() || b"_-.".contains(&b);
    let named = parts
        .next()
        .and_then(|p| p.split_once('='))
        .is_some_and(|(name, _)| !name.is_empty() && name.bytes().all(of_a_name));
    let all: Vec<String> = parts.map(str::to_ascii_lowercase).collect();
    let key = |p: &str| p.split('=').next().unwrap_or_default().trim().to_owned();
    // The last of two would count.
    let one = |name: &str, whole: &str| {
        let same: Vec<_> = all.iter().filter(|p| key(p) == name).collect();
        same.len() == 1 && same[0] == whole
    };
    named
        && one("httponly", "httponly")
        && one("samesite", "samesite=strict")
        && one("path", "path=/")
        && all.iter().all(|p| SAID.contains(&&*key(p)))
}

/// Of `Thu, 01 Jan 1970 00:00:00 GMT`, however the rest of it is written.
fn year_in(date: &str) -> Option<i32> {
    let numbers = date.split(|c: char| !c.is_ascii_digit());
    numbers
        .filter(|n| n.len() == 4)
        .find_map(|n| n.parse().ok())
}

fn this_year() -> i32 {
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::gmtime_r(&libc::time(std::ptr::null_mut()), &mut parts) };
    parts.tm_year + 1900
}

/// Without a life of its own, so that it ends with the browser. One that takes a cookie away still does.
fn for_now(cookie: &str) -> String {
    let (mut kept, mut age, mut date) = (vec![], None, None);
    for part in cookie.split(';').map(str::trim) {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        match &*key.trim().to_ascii_lowercase() {
            // The name of the cookie itself comes first.
            "max-age" if !kept.is_empty() => age = Some(value.trim()),
            "expires" if !kept.is_empty() => date = Some(value),
            _ => kept.push(part),
        }
    }
    let over = match age {
        Some(age) => {
            let zero = !age.is_empty() && age.bytes().all(|b| b == b'0');
            zero || age.starts_with('-')
        }
        // The usual way to say it with a date is 1970. One of this year is not looked at more closely.
        None => date
            .and_then(year_in)
            .is_some_and(|year| year < this_year()),
    };
    if over {
        kept.push("Max-Age=0");
    }
    kept.join("; ")
}

/// `head` without its end, and what holds for every answer here.
fn says(mut c: &TcpStream, head: &str, body: &[u8]) -> Io<()> {
    // The second one is for a browser that does not say where a request comes from: no other website gets anything of this.
    let head = format!(
        "{head}Cache-Control: no-store\r\nCross-Origin-Resource-Policy: same-origin\r\nConnection: close\r\n\r\n"
    );
    c.write_all(head.as_bytes())?;
    c.write_all(body)
}

fn tells(c: &TcpStream, r: Option<&Request>, names: &Names, no: &No) -> Io<()> {
    let (title, mac) = (&names.title, &names.mac);
    // One that comes back by itself. Anything else has to be read.
    let waits = no.status == 503 && r.is_some_and(|r| r.shows);
    let (kind, body) = if waits {
        let below = format!("{title} uses the records on {mac}. This page looks again every few seconds and opens by itself.");
        let page = include_str!("front/wait.html")
            .replace("{below}", &safe(&below))
            .replace("{title}", &safe(&format!("{title} on {mac}")))
            .replace("{text}", &safe(&no.text));
        let rules = "Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n";
        (format!("text/html; charset=utf-8\r\n{rules}"), page)
    } else {
        (
            "text/plain; charset=utf-8\r\n".into(),
            format!("{}\n", no.text),
        )
    };
    let word = no.says.map(|w| format!("Millryte-Says: {w}\r\n"));
    let head = format!(
        "HTTP/1.1 {} \r\nContent-Type: {kind}{}X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nContent-Length: {}\r\n",
        no.status,
        word.unwrap_or_default(),
        body.len()
    );
    let body = match r {
        Some(r) if r.method == "HEAD" => "",
        _ => &*body,
    };
    says(c, &head, body.as_bytes())
}

/// The name of a Mac and a sentence of the other one are only text.
fn safe(text: &str) -> String {
    let mut all = String::new();
    for c in text.chars() {
        match c {
            '&' => all += "&amp;",
            '<' => all += "&lt;",
            '>' => all += "&gt;",
            '"' => all += "&quot;",
            '\'' => all += "&#39;",
            c => all.push(c),
        }
    }
    all
}

/// Closes it so that the browser sees an error, also where only the end of the connection would show the end of a body.
fn cuts(c: &TcpStream) {
    let now = libc::linger {
        l_onoff: 1,
        l_linger: 0,
    };
    let size = std::mem::size_of::<libc::linger>() as u32;
    unsafe {
        let to = (&raw const now).cast();
        libc::setsockopt(c.as_raw_fd(), libc::SOL_SOCKET, libc::SO_LINGER, to, size);
    }
}

// ---------------------------------------------------------------- what the other Mac says

/// Nothing yet. That is no end.
fn not_yet(e: &Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
}

/// The browser has closed the connection. It never closes only its own direction.
fn is_gone(c: &TcpStream) -> bool {
    let mut some = [0u8; 4096];
    let mut left = BEHIND;
    loop {
        let to = some.as_mut_ptr().cast();
        let n = unsafe { libc::recv(c.as_raw_fd(), to, some.len(), libc::MSG_DONTWAIT) };
        if n < 0 {
            return !not_yet(&Error::last_os_error());
        }
        left = left.saturating_sub(n as usize);
        if n == 0 || left == 0 {
            return true;
        }
    }
}

/// The line of an answer. One that cannot be read says nothing.
fn hears(from: &mut impl BufRead, c: &TcpStream) -> Result<Said, End> {
    let mut line = vec![];
    loop {
        let left = (LINE + 1).saturating_sub(line.len()) as u64;
        // What has come before an error stays in `line`.
        match from.by_ref().take(left).read_until(b'\n', &mut line) {
            Ok(_) if line.ends_with(b"\n") => {
                let none = Said {
                    answer: None,
                    refused: None,
                };
                return Ok(serde_json::from_slice(&line).unwrap_or(none));
            }
            Err(e) if not_yet(&e) => {
                if is_gone(c) {
                    return Err(End::Gone);
                }
            }
            _ => return Err(End::Cut),
        }
    }
}

/// Each piece as it comes, up to the end that the other Mac has said. `size` is what it has announced.
fn pieces(
    from: &mut impl BufRead,
    c: &TcpStream,
    size: Option<u64>,
    mut to: impl FnMut(&[u8]) -> Result<(), End>,
) -> Result<(), End> {
    let mut has = 0;
    loop {
        match from.fill_buf() {
            Ok([]) if size.is_none_or(|n| n == has) => return Ok(()),
            Ok([]) => return Err(End::Cut),
            Ok(piece) => {
                let n = piece.len();
                has += n as u64;
                if size.is_some_and(|size| has > size) {
                    return Err(End::Cut);
                }
                to(piece)?;
                from.consume(n);
            }
            Err(e) if not_yet(&e) => {
                if is_gone(c) {
                    return Err(End::Gone);
                }
            }
            Err(_) => return Err(End::Cut),
        }
    }
}

fn passes(from: &mut impl BufRead, mut c: &TcpStream, body: Size, old: bool) -> Result<(), End> {
    let gone = |_| End::Gone;
    let browser = c;
    match body {
        Size::None(_) => Ok(()),
        Size::Of(n) => pieces(from, browser, Some(n), |b| c.write_all(b).map_err(gone)),
        Size::Unknown if old => pieces(from, browser, None, |b| c.write_all(b).map_err(gone)),
        Size::Unknown => {
            pieces(from, browser, None, |b| {
                let begins = format!("{:x}\r\n", b.len());
                let all = [begins.as_bytes(), b, b"\r\n"].concat();
                c.write_all(&all).map_err(gone)
            })?;
            c.write_all(b"0\r\n\r\n").map_err(gone)
        }
    }
}

fn whole(from: &mut impl BufRead, c: &TcpStream, size: Option<u64>) -> Result<Vec<u8>, End> {
    let mut all = vec![];
    pieces(from, c, size, |b| {
        if all.len() + b.len() > ANSWER {
            return Err(End::Cut);
        }
        all.extend_from_slice(b);
        Ok(())
    })?;
    Ok(all)
}

// ---------------------------------------------------------------- the words

/// Of a change without its answer, by what is known of it.
fn became(a: &Answer) -> fn(&Names) -> No {
    match (a.state.as_deref(), a.status) {
        (Some("ended"), Some(status)) => lost(status),
        (Some("never"), _) => |n| {
            let text = format!(
                "The link to {} broke before this arrived. Nothing was done.",
                n.mac
            );
            No::new(502, Some("not_done"), text)
        },
        _ => unknown,
    }
}

fn lost(status: u16) -> fn(&Names) -> No {
    match came(status) {
        Came::Done => |_| No::new(502, Some("done"), "This was done. Load the page again."),
        Came::Refused => |n| {
            let text = format!(
                "{} refused this, and nothing was done. Load the page again.",
                n.title
            );
            No::new(502, Some("not_done"), text)
        },
        Came::Unknown => unknown,
    }
}

fn unknown(_: &Names) -> No {
    let text = "It is not known whether this was done. Load the page again and look.";
    No::new(502, Some("unknown"), text)
}

fn too_many(n: &Names) -> No {
    let text = format!(
        "Too many pages are being loaded from {} at once. Try again in a moment.",
        n.mac
    );
    No::new(503, Some("not_done"), text)
}

fn too_large(n: &Names) -> No {
    let text = format!(
        "This is too large to send to {}: at most 4 MB. Nothing was done.",
        n.mac
    );
    No::new(413, Some("not_done"), text)
}

fn cannot(n: &Names) -> No {
    let text = format!("This request cannot be passed on to {}.", n.mac);
    No::new(400, Some("not_done"), text)
}

/// To read a page does nothing, so nobody needs to hear that nothing was done.
fn reading(text: &str) -> String {
    let short = text.strip_suffix(" Nothing was done.");
    short.unwrap_or(text).into()
}

/// The other Mac has refused it, so nothing was done.
fn refusal(n: &Names, why: &Refusal, reads: bool) -> No {
    let mac = &n.mac;
    let word = if reads { "unreachable" } else { "not_done" };
    match &*why.code {
        "sign_off" => {
            let text = format!("This Mac may not sign off. You can allow that in Millryte on {mac}. Nothing was done.");
            No::new(403, Some("no_right"), text)
        }
        "updating" => {
            let text = format!(
                "Millryte is being updated on {mac}. Nothing was done. Try again in a moment."
            );
            No::new(503, Some(word), text)
        }
        "unknown_kind" => {
            let text = format!(
                "Millryte on {mac} cannot show its pages here yet. Update Millryte on {mac}."
            );
            No::new(503, Some(word), text)
        }
        "too_large" => too_large(n),
        "malformed" | "not_allowed" => cannot(n),
        _ => {
            let text = shown(&why.text);
            let text = if reads { reading(&text) } else { text };
            let text: String = text.chars().take(500).collect();
            No::new(503, Some(word), format!("{mac} says: {text}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::pass;
    use super::super::socket::Socket;
    use super::*;
    use crate::ports::{tests::hold_again, Placeholder};
    use std::net::{Ipv4Addr, TcpListener};
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};

    const LONG: Duration = Duration::from_secs(20);
    /// Long enough to see that nothing comes.
    const SHORT: Duration = Duration::from_millis(300);
    const OURS: &str = "millryte-0123456789abcdef-";

    /// The link. The test itself answers at the other end.
    struct Link {
        streams: Mutex<Sender<UnixStream>>,
        down: Arc<AtomicBool>,
        /// It leads to another Mac now.
        other: Arc<AtomicBool>,
    }

    fn between() -> Between {
        Between {
            this: "this one".into(),
            records: "Tower's".into(),
        }
    }

    impl Road for Link {
        fn open_to(&self, only: Option<&Between>) -> Result<Box<dyn Stream>, Refused> {
            assert_eq!(only, Some(&between()), "it is for one Mac only");
            if self.other.load(SeqCst) {
                return Err(Refused {
                    code: Code::OtherMac,
                    text: "another one".into(),
                });
            }
            if self.down.load(SeqCst) {
                let why = "Cannot reach <b>Tower</b>. Check that it is on";
                return Err(Refused::new(Code::Unavailable, why));
            }
            let (ours, theirs) = UnixStream::pair().unwrap();
            theirs.set_read_timeout(Some(LONG)).unwrap();
            self.streams.lock().unwrap().send(theirs).unwrap();
            Ok(Box::new(Socket(ours)))
        }
    }

    /// A joined Mac, with one tool.
    struct Here {
        front: Arc<Front>,
        port: u16,
        stand: Option<Placeholder>,
        streams: Receiver<UnixStream>,
        down: Arc<AtomicBool>,
        other: Arc<AtomicBool>,
        still: Arc<AtomicBool>,
    }

    fn names(tool: &str, port: u16, still: &Arc<AtomicBool>) -> Names {
        let still = still.clone();
        Names {
            tool: tool.into(),
            title: "Floor".into(),
            port,
            hostname: Some("wall.example.test".into()),
            mac: "Tower".into(),
            between: between(),
            cookies: OURS.into(),
            still: Box::new(move || still.load(SeqCst)),
        }
    }

    fn free() -> u16 {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        l.local_addr().unwrap().port()
    }

    fn stands(front: &Arc<Front>, tool: &str, still: &Arc<AtomicBool>) -> (u16, Placeholder) {
        let port = free();
        let serves = front.serves(names(tool, port, still));
        (port, Placeholder::with(&hold_again(port), serves).unwrap())
    }

    impl Here {
        fn new() -> Here {
            let look = Duration::from_millis(20);
            Here::waiting(Waits {
                look,
                asks: SHORT,
                ..Waits::default()
            })
        }

        fn waiting(waits: Waits) -> Here {
            let front = Arc::new(Front {
                waits,
                ..Front::default()
            });
            let (tell, streams) = channel();
            let down = Arc::<AtomicBool>::default();
            let other = Arc::new(AtomicBool::new(false));
            front.leads(Arc::new(Link {
                streams: Mutex::new(tell),
                down: down.clone(),
                other: other.clone(),
            }));
            let still = Arc::new(AtomicBool::new(true));
            let (port, stand) = stands(&front, "floor", &still);
            Here {
                front,
                port,
                stand: Some(stand),
                streams,
                down,
                other,
                still,
            }
        }

        fn says(&self, text: &str) -> TcpStream {
            says_at(self.port, text)
        }

        /// A request of the page itself. `more`: whole lines.
        fn asks(&self, first: &str, more: &str, body: &str) -> TcpStream {
            let host = format!("floor.localhost:{}", self.port);
            self.says(&format!(
                "{first} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\n{more}\r\n{body}"
            ))
        }

        fn posts(&self, body: &str) -> TcpStream {
            let size = format!("Content-Length: {}\r\n", body.len());
            self.asks("POST /close", &size, body)
        }

        #[track_caller]
        fn far(&self) -> Far {
            let stream = self.streams.recv_timeout(LONG).expect("nothing was sent");
            Far::of(stream)
        }

        #[track_caller]
        fn sends_nothing(&self) {
            let got = self.streams.recv_timeout(SHORT);
            assert!(matches!(got, Err(RecvTimeoutError::Timeout)));
        }
    }

    /// One stream, at the end of the Mac with the records, with all that was sent.
    struct Far {
        line: Value,
        body: String,
        stream: UnixStream,
    }

    impl Far {
        fn of(stream: UnixStream) -> Far {
            let mut all = String::new();
            Socket(&stream).read_to_string(&mut all).unwrap();
            let (line, body) = all.split_once('\n').unwrap();
            Far {
                line: serde_json::from_str(line).unwrap(),
                body: body.into(),
                stream,
            }
        }

        fn answers(mut self, line: Value, body: &str) {
            write!(self.stream, "{line}\n{body}").unwrap();
        }

        /// To a page.
        fn page(self, status: u16, headers: Value, body: &str) {
            let line =
                json!({ "answer": { "status": status, "headers": headers, "stdout": body.len() } });
            self.answers(line, body);
        }
    }

    fn says_at(port: u16, text: &str) -> TcpStream {
        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        c.set_read_timeout(Some(LONG)).unwrap();
        c.write_all(text.as_bytes()).unwrap();
        c
    }

    fn rest(mut c: TcpStream) -> String {
        let mut all = String::new();
        c.read_to_string(&mut all).unwrap();
        all
    }

    fn status(answer: &str) -> &str {
        answer.split(' ').nth(1).unwrap_or(answer)
    }

    fn body(answer: &str) -> &str {
        answer.split_once("\r\n\r\n").unwrap().1
    }

    /// All values of a header.
    fn of<'a>(answer: &'a str, name: &str) -> Vec<&'a str> {
        let head = answer.split_once("\r\n\r\n").unwrap().0;
        let lines = head.split("\r\n").filter_map(|l| l.split_once(": "));
        let same = lines.filter(|(n, _)| n.eq_ignore_ascii_case(name));
        same.map(|(_, v)| v).collect()
    }

    // ------------------------------------------------------------ who may ask

    #[test]
    fn only_the_names_of_the_tool_on_this_mac_are_answered() {
        let h = Here::new();
        let own = format!("floor.localhost:{}", h.port);
        let ask = |method: &str, host: &str, more: &str| {
            h.says(&format!("{method} /wall?a=1 HTTP/1.1\r\n{host}{more}\r\n"))
        };
        let host = |name: &str| format!("Host: {name}\r\n");
        let from = |origin: &str| format!("Origin: {origin}\r\n");
        let passed = |c: TcpStream| {
            h.far().page(200, json!([]), "there");
            assert_eq!(body(&rest(c)), "there");
        };
        passed(ask("GET", &host(&own), ""));
        passed(ask("GET", &host(&own.to_uppercase()), ""));
        passed(ask("GET", &host("wall.example.test"), ""));
        passed(ask("POST", &host(&own), &from(&format!("http://{own}"))));
        let named = from("https://wall.example.test");
        passed(ask("POST", &host("wall.example.test"), &named));

        for local in ["127.0.0.1", "localhost", "[::1]"] {
            let at = host(&format!("{local}:{}", h.port));
            for method in ["GET", "HEAD"] {
                let said = rest(ask(method, &at, ""));
                assert_eq!(status(&said), "307", "{local}");
                assert_eq!(of(&said, "location"), [format!("http://{own}/wall?a=1")]);
                assert_eq!(of(&said, "cache-control"), ["no-store"]);
            }
            let post = ask("POST", &at, &from(&format!("http://{local}:{}", h.port)));
            assert_eq!(status(&rest(post)), "403", "{local}");
        }
        let port = h.port;
        for bad in [
            String::new(),
            host(""),
            host("floor.localhost"),
            host(&format!("evil.example:{port}")),
            host(&format!("rulebook.localhost:{port}")),
            host(&format!("{own}.evil.example")),
            host("wall.example.test:443"),
            host(&own) + &host(&own),
            host(&own) + &host("evil.example"),
        ] {
            let said = rest(ask("GET", &bad, ""));
            assert_eq!(status(&said), "403", "{bad}");
            let text = format!("Floor is at http://{own} on this Mac.\n");
            assert_eq!(body(&said), text, "{bad}");
        }
        h.sends_nothing();
    }

    #[test]
    fn another_website_can_neither_read_nor_change_anything() {
        let h = Here::new();
        let own = format!("floor.localhost:{}", h.port);
        let ask = |method: &str, more: &str| {
            h.says(&format!("{method} / HTTP/1.1\r\nHost: {own}\r\n{more}\r\n"))
        };
        let fetch = |site: &str, mode: &str, dest: &str| {
            format!(
                "Sec-Fetch-Site: {site}\r\nSec-Fetch-Mode: {mode}\r\nSec-Fetch-Dest: {dest}\r\n"
            )
        };
        let mine = format!("Origin: http://{own}\r\n");
        for (method, more) in [
            ("GET", String::new()),
            ("GET", fetch("same-origin", "cors", "empty")),
            ("GET", fetch("none", "navigate", "document")),
            // A link to a page.
            ("GET", fetch("cross-site", "navigate", "document")),
            ("GET", fetch("same-site", "navigate", "document")),
            (
                "POST",
                mine.clone() + &fetch("same-origin", "cors", "empty"),
            ),
            // A browser that says less.
            ("POST", mine.clone()),
        ] {
            let c = ask(method, &more);
            h.far().page(200, json!([]), "there");
            assert_eq!(body(&rest(c)), "there", "{method} {more}");
        }
        for (method, more) in [
            ("GET", "Origin: https://evil.example\r\n".into()),
            ("GET", "Origin: null\r\n".into()),
            ("GET", fetch("cross-site", "no-cors", "image")),
            ("GET", fetch("cross-site", "no-cors", "script")),
            ("GET", fetch("cross-site", "cors", "empty")),
            ("GET", fetch("same-site", "cors", "empty")),
            ("GET", fetch("cross-site", "navigate", "iframe")),
            ("GET", fetch("cross-site", "navigate", "object")),
            ("GET", "Sec-Fetch-Site: cross-site\r\n".into()),
            ("GET", "Sec-Fetch-Site: something-new\r\n".into()),
            (
                "GET",
                "Sec-Fetch-Site: none\r\nSec-Fetch-Site: cross-site\r\n".into(),
            ),
            ("HEAD", fetch("cross-site", "navigate", "document")),
            ("POST", String::new()),
            ("POST", "Origin: null\r\n".into()),
            ("POST", format!("Origin: https://{own}\r\n")),
            ("POST", "Origin: https://wall.example.test\r\n".into()),
            ("POST", mine.clone() + &mine),
            (
                "POST",
                mine.clone() + &fetch("cross-site", "navigate", "document"),
            ),
            ("POST", mine.clone() + &fetch("same-site", "cors", "empty")),
            (
                "OPTIONS",
                "Origin: https://evil.example\r\nAccess-Control-Request-Method: POST\r\n".into(),
            ),
        ] {
            let said = rest(ask(method, &more));
            assert_eq!(status(&said), "403", "{method} {more}");
            assert_eq!(body(&said), "Only Floor's own page can do that.\n");
            assert!(!said.to_lowercase().contains("access-control"), "{said}");
        }
        h.sends_nothing();
    }

    #[test]
    fn a_request_that_breaks_a_rule_is_not_sent() {
        let h = Here::new();
        let long = "a".repeat(super::super::request::HEAD);
        let big = format!("Content-Length: {}\r\n", BODY + 1);
        for (first, more, want) in [
            ("GET /a%2fb", "", "400"),
            ("GET //a", "", "400"),
            ("GET /a b", "", "400"),
            ("GET http://x/", "", "400"),
            ("OPTIONS /", "", "405"),
            ("TRACE /", "", "405"),
            ("get /", "", "405"),
            ("GET /", "Content-Length: 1\r\n", "400"),
            (
                "GET /sw.js",
                "Sec-Fetch-Site: same-origin\r\nSec-Fetch-Mode: same-origin\r\nSec-Fetch-Dest: serviceworker\r\n",
                "400",
            ),
            ("GET /", "Transfer-Encoding: chunked\r\n", "400"),
            ("POST /", "Transfer-Encoding: chunked\r\n", "400"),
            ("POST /", "Content-Length: +1\r\n", "400"),
            (
                "POST /",
                "Content-Length: 1\r\nContent-Length: 1\r\n",
                "400",
            ),
            ("GET /", "no name\r\n", "400"),
            ("GET /", "a: b\nc: d\r\n", "400"),
            ("GET /", &*format!("a: {long}\r\n"), "400"),
            // Short enough for a browser, and too long for the link, where each of these takes two characters.
            (
                "GET /",
                &*format!("Accept: {}\r\n", "\"".repeat(40_000)),
                "400",
            ),
            ("POST /", &*big, "413"),
        ] {
            let said = rest(h.asks(first, more, ""));
            assert_eq!(status(&said), want, "{first} {more:.60}");
            let refused = [
                "This request cannot be passed on to Tower.\n",
                "This is too large to send to Tower: at most 4 MB. Nothing was done.\n",
            ];
            assert!(refused.contains(&body(&said)), "{said}");
            assert_eq!(of(&said, "millryte-says"), ["not_done"]);
        }
        h.sends_nothing();
    }

    // ------------------------------------------------------------ what goes over the link

    #[test]
    fn only_the_headers_on_the_list_are_sent_and_only_the_cookies_of_the_other_mac() {
        let h = Here::new();
        let more = format!(
            "aCCept: text/plain\r\nAccept-Language: en\r\nContent-Type: text/a\r\nX-Rulebook-Unlock: u\r\n\
             Cookie: floor_sign_in=own; {OURS}floor_sign_in=theirs; millryte-ffff-floor_sign_in=before;{OURS}b=2; {OURS}=x; {OURS}\r\n\
             Cookie: floor_sign_in=own\r\nUser-Agent: a\r\nReferer: b\r\nAuthorization: c\r\nX-Forwarded-For: d\r\n\
             Millryte-Caller: e\r\nMillryte-Says: f\r\nIf-None-Match: g\r\nRange: h\r\nUpgrade: websocket\r\nContent-Length: 4\r\n"
        );
        let c = h.asks("POST /close?a=1", &more, "body");
        let far = h.far();
        let origin = format!("http://floor.localhost:{}", h.port);
        let call = &far.line["call"];
        assert_eq!(
            call["headers"],
            json!([
                ["Origin", origin],
                ["aCCept", "text/plain"],
                ["Accept-Language", "en"],
                ["Content-Type", "text/a"],
                ["X-Rulebook-Unlock", "u"],
                ["Cookie", "floor_sign_in=theirs; b=2"]
            ])
        );
        assert_eq!(
            (&call["kind"], &call["tool"], &call["method"], &call["path"]),
            (
                &json!("page"),
                &json!("floor"),
                &json!("POST"),
                &json!("/close?a=1")
            )
        );
        assert_eq!((&call["files"][0]["size"], &*far.body), (&json!(4), "body"));
        far.page(200, json!([]), "");
        rest(c);
    }

    #[test]
    fn each_click_has_a_number_of_its_own_and_a_page_to_read_has_none() {
        let h = Here::new();
        let number = || {
            let c = h.posts("{}");
            let far = h.far();
            let n = far.line["call"]["number"].as_str().unwrap().to_owned();
            far.page(200, json!([]), "ok");
            assert_eq!(body(&rest(c)), "ok");
            n
        };
        let (a, b) = (number(), number());
        assert_eq!((a.len(), b.len()), (32, 32));
        assert_ne!(a, b);
        let c = h.asks("GET /", "", "");
        let far = h.far();
        assert_eq!(far.line.as_object().unwrap().len(), 1);
        assert!(far.line["page"].get("number").is_none(), "{}", far.line);
        far.page(200, json!([]), "");
        rest(c);
        h.sends_nothing();
    }

    // ------------------------------------------------------------ what the browser is given

    #[test]
    fn only_the_headers_on_the_list_are_given_and_nothing_is_kept_by_the_browser() {
        let h = Here::new();
        let c = h.asks("GET /", "", "");
        const FLAGS: &str = "HttpOnly; SameSite=Strict; Path=/";
        let good = "a=1; HttpOnly; SameSite=Strict; Path=/";
        h.far().page(
            200,
            json!([
                ["Content-Type", "text/html"],
                ["Content-Security-Policy", "default-src 'self'"],
                ["X-Content-Type-Options", "nosniff"],
                ["X-Frame-Options", "DENY"],
                ["Referrer-Policy", "no-referrer"],
                ["Retry-After", "5"],
                ["Cache-Control", "max-age=999"],
                ["Set-Cookie", good],
                [
                    "set-cookie",
                    "b=2; path=/; samesite=strict; httponly; Max-Age=0"
                ],
                [
                    "Set-Cookie",
                    format!("c=3; Max-Age=99; {FLAGS}; Expires=Fri, 01 Jan 2100 00:00:00 GMT")
                ],
                [
                    "Set-Cookie",
                    format!("expires=4; {FLAGS}; Expires=Thu, 01 Jan 1970 00:00:00 GMT")
                ],
                ["Set-Cookie", format!("zeros=5; {FLAGS}; Max-Age=00")],
                [
                    "Set-Cookie",
                    format!("year=6; {FLAGS}; Expires=Wed, 31-Dec-2025 23:59:59 GMT")
                ],
                ["Set-Cookie", format!("life=7; {FLAGS}; Max-Age=010")],
                [
                    "Set-Cookie",
                    format!("later=8; {FLAGS}; Expires=Fri, 01 Jan 2100 00:00:00 GMT")
                ],
                ["Set-Cookie", format!("{good}; Domain=localhost")],
                ["Set-Cookie", format!("{good}; Path=/a")],
                ["Set-Cookie", format!("{good}; SameSite=None")],
                ["Set-Cookie", format!("{good}; Something-New")],
                ["Set-Cookie", "a=1; SameSite=Strict; Path=/"],
                ["Set-Cookie", "a=1; HttpOnly; Path=/"],
                ["Set-Cookie", "a=1; HttpOnly; SameSite=Lax; Path=/"],
                ["Set-Cookie", "a=1; HttpOnly; SameSite=Strict"],
                ["Set-Cookie", "=1; HttpOnly; SameSite=Strict; Path=/"],
                ["Set-Cookie", "a; HttpOnly; SameSite=Strict; Path=/"],
                ["Access-Control-Allow-Origin", "*"],
                ["Clear-Site-Data", "*"],
                ["Strict-Transport-Security", "max-age=1"],
                ["Refresh", "0; url=https://evil.example"],
                ["Link", "<https://evil.example>; rel=preload"],
                ["Millryte-Says", "done"],
                ["Content-Length", "999"],
                ["ETag", "a"]
            ]),
            "hello",
        );
        let said = rest(c);
        let (head, body) = said.split_once("\r\n\r\n").unwrap();
        assert_eq!(body, "hello");
        let lines: Vec<_> = head.split("\r\n").collect();
        let first = format!("set-cookie: {OURS}{good}");
        let second = format!("set-cookie: {OURS}b=2; path=/; samesite=strict; httponly; Max-Age=0");
        // Each ends with the browser at the latest.
        let third = format!("set-cookie: {OURS}c=3; {FLAGS}");
        let fourth = format!("set-cookie: {OURS}expires=4; {FLAGS}; Max-Age=0");
        let fifth = format!("set-cookie: {OURS}zeros=5; {FLAGS}; Max-Age=0");
        let sixth = format!("set-cookie: {OURS}year=6; {FLAGS}; Max-Age=0");
        let seventh = format!("set-cookie: {OURS}life=7; {FLAGS}");
        let eighth = format!("set-cookie: {OURS}later=8; {FLAGS}");
        assert_eq!(
            lines,
            [
                "HTTP/1.1 200 ",
                "content-type: text/html",
                "content-security-policy: default-src 'self'",
                "x-content-type-options: nosniff",
                "x-frame-options: DENY",
                "referrer-policy: no-referrer",
                "retry-after: 5",
                &*first,
                &*second,
                &*third,
                &*fourth,
                &*fifth,
                &*sixth,
                &*seventh,
                &*eighth,
                "Content-Length: 5",
                "Cache-Control: no-store",
                "Cross-Origin-Resource-Policy: same-origin",
                "Connection: close",
            ]
        );
    }

    #[test]
    fn a_page_leads_only_to_the_same_tool_at_the_address_that_was_asked() {
        let h = Here::new();
        let own = format!("floor.localhost:{}", h.port);
        for (host, base) in [
            (own.clone(), format!("http://{own}")),
            (
                "wall.example.test".into(),
                "https://wall.example.test".into(),
            ),
        ] {
            let leads = |to: &str| {
                let c = h.says(&format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n"));
                h.far().page(303, json!([["Location", to]]), "");
                rest(c)
            };
            for (to, path) in [
                ("/wall?a=1", "/wall?a=1"),
                ("http://floor.localhost:4777/a", "/a"),
            ] {
                let said = leads(to);
                assert_eq!(status(&said), "303");
                assert_eq!(of(&said, "location"), [format!("{base}{path}")]);
            }
            for to in [
                "https://evil.example/",
                "//evil.example/",
                "/\\evil.example",
                "javascript:alert(1)",
                "wall",
                "",
                "http://floor.localhost:4777",
                "http://floor.localhost:/a",
                "http://floor.localhost:4777@evil.example/",
                "http://floor.localhost:4777.evil.example/",
                "http://rulebook.localhost:4778/",
            ] {
                let said = leads(to);
                assert_eq!(status(&said), "502", "{to}");
                assert_eq!(of(&said, "location"), [""; 0], "{to}");
            }
        }
    }

    #[test]
    fn an_answer_that_cannot_be_shown_says_what_to_do() {
        let h = Here::new();
        for line in [
            json!({ "answer": { "status": 100, "headers": [], "stdout": 0 } }),
            json!({ "answer": { "status": 999, "headers": [], "stdout": 0 } }),
            json!({ "answer": { "status": 200, "headers": [["a", "b\r\nSet-Cookie: c"]], "stdout": 0 } }),
            json!({ "answer": { "status": 200, "headers": [["a\r\nb", ""]], "stdout": 0 } }),
            json!({ "answer": { "status": 200 } }),
            json!({ "something": "new" }),
            json!([]),
        ] {
            let c = h.asks("GET /", "Accept: text/html\r\n", "");
            h.far().answers(line.clone(), "");
            let said = rest(c);
            assert_eq!(status(&said), "502", "{line}");
            assert_eq!(of(&said, "millryte-says"), ["unreachable"], "{line}");
            assert_eq!(
                body(&said),
                "Tower gave an answer for Floor that cannot be shown here. Try again. If that does not help, update Millryte on both Macs.\n"
            );
        }
    }

    /// The other Mac may have made it, so never `unreachable`: a page takes that for "nothing has happened, ask again".
    #[test]
    fn a_change_whose_answer_cannot_be_shown_says_what_became_of_it() {
        let h = Here::new();
        let bad = json!([["a", "b\r\nSet-Cookie: c"]]);
        let away = json!([["location", "https://example.com/"]]);
        let answer = |status: u16, headers: &serde_json::Value| json!({ "answer": { "status": status, "headers": headers, "stdout": 0 } });
        for (line, word) in [
            (answer(200, &bad), "done"),
            (answer(204, &bad), "done"),
            (answer(403, &bad), "not_done"),
            (answer(303, &away), "unknown"),
            (answer(500, &bad), "unknown"),
            (answer(999, &json!([])), "unknown"),
            (json!({ "answer": { "status": 200 } }), "unknown"),
            (json!({ "something": "new" }), "unknown"),
            (json!([]), "unknown"),
        ] {
            let c = h.posts("{}");
            h.far().answers(line.clone(), "");
            let said = rest(c);
            assert_eq!(status(&said), "502", "{line}");
            assert_eq!(of(&said, "millryte-says"), [word], "{line}");
        }
        h.sends_nothing();
    }

    #[test]
    fn how_long_a_page_is_is_said_as_the_tool_says_it() {
        let h = Here::new();
        for (method, line, want, came) in [
            (
                "GET",
                json!({ "status": 200, "stdout": 2 }),
                vec!["2"],
                "ab",
            ),
            (
                "GET",
                json!({ "status": 200, "stdout": null }),
                vec![],
                "2\r\nab\r\n0\r\n\r\n",
            ),
            ("GET", json!({ "status": 204, "stdout": 0 }), vec![], ""),
            ("GET", json!({ "status": 304, "stdout": 0 }), vec![], ""),
            (
                "HEAD",
                json!({ "status": 200, "stdout": 0, "length": 412 }),
                vec!["412"],
                "",
            ),
            (
                "HEAD",
                json!({ "status": 200, "stdout": 0, "length": 0 }),
                vec!["0"],
                "",
            ),
            ("HEAD", json!({ "status": 200, "stdout": 0 }), vec![], ""),
        ] {
            let c = h.asks(&format!("{method} /"), "", "");
            let mut answer = line.clone();
            answer["headers"] = json!([]);
            let has = if came.is_empty() { "" } else { "ab" };
            h.far().answers(json!({ "answer": answer }), has);
            let said = rest(c);
            assert_eq!(of(&said, "content-length"), want, "{method} {line}");
            assert_eq!(body(&said), came, "{method} {line}");
        }
        // Also what Millryte says itself.
        h.down.store(true, SeqCst);
        let said = rest(h.asks("HEAD /", "", ""));
        assert_ne!(of(&said, "content-length"), ["0"]);
        assert_eq!((status(&said), body(&said)), ("503", ""));
    }

    #[test]
    fn a_page_comes_while_it_is_made_and_one_that_is_cut_off_does_not_look_whole() {
        let h = Here::new();
        for (size, version, piece, end) in [
            (json!(null), "1.1", "5\r\nfirst\r\n", Some("0\r\n\r\n")),
            (json!(null), "1.0", "first", Some("")),
            (json!(5), "1.1", "first", Some("")),
            (json!(99), "1.1", "first", None),
            (json!(99), "1.0", "first", None),
        ] {
            let mut c = h.says(&format!(
                "GET / HTTP/{version}\r\nHost: floor.localhost:{}\r\n\r\n",
                h.port
            ));
            let mut far = h.far();
            let line = json!({ "answer": { "status": 200, "headers": [], "stdout": size } });
            write!(far.stream, "{line}\nfirst").unwrap();
            let mut seen = String::new();
            while !seen.ends_with(piece) {
                let mut some = [0; 512];
                let n = c.read(&mut some).unwrap();
                assert!(n > 0, "{seen}");
                seen += std::str::from_utf8(&some[..n]).unwrap();
            }
            drop(far);
            let mut more = String::new();
            let read = c.read_to_string(&mut more);
            let whole = read.is_ok().then_some(&*more);
            assert_eq!(whole, end, "{size} {version}");
        }
        // More than was said.
        let mut c = h.asks("GET /", "", "");
        let line = json!({ "answer": { "status": 200, "headers": [], "stdout": 2 } });
        h.far().answers(line, "first");
        let mut said = vec![];
        assert!(c.read_to_end(&mut said).is_err(), "{said:?}");
    }

    // ------------------------------------------------------------ giving up

    /// Until nobody at the other end reads any more.
    #[track_caller]
    fn is_let_go(stream: &UnixStream) {
        let end = Instant::now() + LONG;
        while !pass::is_gone(stream, 0) {
            assert!(Instant::now() < end, "it is still held");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_page_that_the_browser_gives_up_is_let_go_of_and_a_change_is_stopped() {
        let h = Here::new();
        let c = h.asks("GET /", "", "");
        let far = h.far();
        std::thread::sleep(SHORT);
        assert!(!pass::is_gone(&far.stream, 0), "the browser still waits");
        drop(c);
        is_let_go(&far.stream);
        h.sends_nothing();

        let c = h.posts("{}");
        let far = h.far();
        drop(c);
        is_let_go(&far.stream);
        let stop = h.far();
        let (said, number) = (&stop.line["stop"], &far.line["call"]["number"]);
        assert_eq!(&said["number"], number);
        assert!(said["age"].as_u64().unwrap() > 0, "{said}");
        stop.answers(json!({ "answer": {} }), "");
        // Once is enough, and the change is not sent again.
        h.sends_nothing();
        // All places are free again.
        let end = Instant::now() + LONG;
        while h.front.places.lock().unwrap().values().any(|n| *n > 0) {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    // ------------------------------------------------------------ after a break

    #[test]
    fn a_change_whose_answer_got_lost_is_asked_for_and_never_sent_again() {
        let done = "This was done. Load the page again.";
        let refused = "Floor refused this, and nothing was done. Load the page again.";
        let never = "The link to Tower broke before this arrived. Nothing was done.";
        let unknown = "It is not known whether this was done. Load the page again and look.";
        let ended = |status: u16| json!({ "answer": { "state": "ended", "status": status } });
        let state = |state: &str| json!({ "answer": { "state": state } });
        for (says, word, text) in [
            (ended(200), "done", done),
            (ended(204), "done", done),
            (ended(401), "not_done", refused),
            (ended(403), "not_done", refused),
            (ended(400), "unknown", unknown),
            (ended(409), "unknown", unknown),
            (ended(500), "unknown", unknown),
            (state("ended"), "unknown", unknown),
            (state("never"), "not_done", never),
            (state("unknown"), "unknown", unknown),
            (state("something new"), "unknown", unknown),
            (
                json!({ "refused": { "code": "not_approved", "text": "No." } }),
                "unknown",
                unknown,
            ),
            (json!({}), "unknown", unknown),
        ] {
            let h = Here::new();
            let c = h.posts("{}");
            let far = h.far();
            let number = far.line["call"]["number"].clone();
            drop(far);
            // It cannot say at first.
            let busy = json!({ "refused": { "code": "unavailable", "text": "Not now." } });
            h.far().answers(busy, "");
            let ask = h.far();
            assert_eq!(ask.line["ask"]["number"], number, "{}", ask.line);
            assert_eq!(ask.line["ask"]["wait"], true);
            assert!(ask.line["ask"]["age"].as_u64().unwrap() > 0);
            ask.answers(says.clone(), "");
            let said = rest(c);
            assert_eq!(status(&said), "502", "{says}");
            assert_eq!(of(&said, "millryte-says"), [word], "{says}");
            assert_eq!(body(&said), format!("{text}\n"), "{says}");
            h.sends_nothing();
        }
        // Nobody says anything any more.
        let h = Here::new();
        let c = h.posts("{}");
        let far = h.far();
        h.down.store(true, SeqCst);
        drop(far);
        let said = rest(c);
        assert_eq!(body(&said), format!("{unknown}\n"));
    }

    #[test]
    fn a_change_whose_answer_breaks_in_the_middle_is_told_by_its_status() {
        let h = Here::new();
        for (status_there, word) in [(200, "done"), (403, "not_done"), (400, "unknown")] {
            let c = h.posts("{}");
            let line = json!({ "answer": { "status": status_there, "headers": [], "stdout": 99 } });
            h.far().answers(line, "half");
            let said = rest(c);
            assert_eq!(
                (status(&said), &*of(&said, "millryte-says")),
                ("502", &[word][..])
            );
            assert!(!said.contains("half"));
        }
        h.sends_nothing();
    }

    #[test]
    fn a_link_that_is_down_is_said_and_the_page_comes_back_by_itself() {
        let h = Here::new();
        h.down.store(true, SeqCst);
        let page = || h.asks("GET /", "Accept: text/html,*/*\r\n", "");
        let said = rest(page());
        assert_eq!(status(&said), "503");
        assert_eq!(of(&said, "content-type"), ["text/html; charset=utf-8"]);
        assert_eq!(of(&said, "millryte-says"), ["unreachable"]);
        assert_eq!(of(&said, "cache-control"), ["no-store"]);
        for has in [
            "http-equiv=\"refresh\"",
            "<title>Floor on Tower</title>",
            "Floor uses the records on Tower. This page looks again every few seconds and opens by itself.",
            // What comes from there is text.
            "Cannot reach &lt;b&gt;Tower&lt;/b&gt;. Check that it is on.",
        ] {
            assert!(said.contains(has), "{has}: {said}");
        }
        assert!(
            !said.contains("<b>") && !said.contains("Nothing was done"),
            "{said}"
        );
        assert!(!said.contains("{t"), "a place is not filled: {said}");
        assert_eq!(of(&said, "x-frame-options"), ["DENY"]);
        // For the script of a page that is open.
        let said = rest(h.asks("GET /", "Accept: application/json\r\n", ""));
        assert_eq!(of(&said, "content-type"), ["text/plain; charset=utf-8"]);
        assert_eq!(of(&said, "x-frame-options"), ["DENY"]);
        let said = rest(h.posts("{}"));
        assert_eq!(of(&said, "millryte-says"), ["not_done"]);
        let text = "Cannot reach <b>Tower</b>. Check that it is on. Nothing was done.\n";
        assert_eq!(body(&said), text);
        h.sends_nothing();
        h.down.store(false, SeqCst);
        let c = page();
        h.far().page(200, json!([]), "there");
        assert_eq!(body(&rest(c)), "there");
        // It breaks while the page is asked for.
        let c = page();
        drop(h.far());
        let said = rest(c);
        let lost = "The connection to Tower was just lost. Millryte connects again by itself.";
        assert!(status(&said) == "503" && said.contains(lost), "{said}");
    }

    #[test]
    fn a_refusal_of_the_other_mac_is_said_in_words_of_this_one_where_it_has_some() {
        let h = Here::new();
        let refuses = |c: TcpStream, code: &str, text: &str| {
            let line = json!({ "refused": { "code": code, "text": text } });
            h.far().answers(line, "");
            let said = rest(c);
            let word = of(&said, "millryte-says").concat();
            (status(&said).to_owned(), word, body(&said).to_owned())
        };
        for (code, status, word, text) in [
            ("sign_off", "403", "no_right", "This Mac may not sign off. You can allow that in Millryte on Tower. Nothing was done."),
            ("updating", "503", "not_done", "Millryte is being updated on Tower. Nothing was done. Try again in a moment."),
            ("unknown_kind", "503", "not_done", "Millryte on Tower cannot show its pages here yet. Update Millryte on Tower."),
            ("too_large", "413", "not_done", "This is too large to send to Tower: at most 4 MB. Nothing was done."),
            ("malformed", "400", "not_done", "This request cannot be passed on to Tower."),
            ("not_allowed", "400", "not_done", "This request cannot be passed on to Tower."),
            ("unavailable", "503", "not_done", "Tower says: <i>No</i> room. Nothing was done."),
            ("something_new", "503", "not_done", "Tower says: <i>No</i> room. Nothing was done."),
        ] {
            let there = "<i>No</i>\u{1b}\u{202e}\nroom. Nothing was done.";
            let said = refuses(h.posts("{}"), code, there);
            assert_eq!(said, (status.into(), word.into(), format!("{text}\n")));
        }
        let there = "<i>No</i>\u{1b} room. Nothing was done.";
        let said = refuses(h.asks("GET /", "", ""), "unavailable", there);
        let text = "Tower says: <i>No</i> room.\n".to_owned();
        assert_eq!(said, ("503".into(), "unreachable".into(), text));
        // On a page it is text, too, and it does not go on for ever.
        let c = h.asks("GET /", "Accept: text/html\r\n", "");
        let there = format!("<i>No</i> {}", "a".repeat(5000));
        let (_, _, page) = refuses(c, "unavailable", &there);
        assert!(page.contains("Tower says: &lt;i&gt;No&lt;/i&gt; aaa") && !page.contains("<i>"));
        assert!(!page.contains(&"a".repeat(500)), "{page}");
    }

    // ------------------------------------------------------------ the role of this Mac

    #[test]
    fn nothing_is_said_to_a_mac_that_this_one_is_not_joined_to_any_more() {
        let h = Here::new();
        h.still.store(false, SeqCst);
        for c in [h.asks("GET /", "", ""), h.posts("{}")] {
            let mut said = String::new();
            let mut there = h.streams.recv_timeout(LONG).unwrap();
            assert_eq!(Socket(&there).read_to_string(&mut said).unwrap(), 0);
            let _ = there.write_all(b"{}\n");
            let said = rest(c);
            assert_eq!(status(&said), "503");
            let text = "Millryte is still starting. Try again in a moment.";
            assert!(body(&said).starts_with(text), "{said}");
        }
    }

    /// Also while `mac.json` does not say so yet, or not any more.
    #[test]
    fn a_page_for_another_mac_than_the_one_at_the_link_gets_no_stream() {
        let h = Here::new();
        h.other.store(true, SeqCst);
        for c in [h.asks("GET /", "", ""), h.posts("{}")] {
            let said = rest(c);
            assert_eq!(status(&said), "503");
            let text = "Millryte is still starting. Try again in a moment.";
            assert!(body(&said).starts_with(text), "{said}");
        }
        assert!(h.streams.try_recv().is_err(), "a stream was opened");
    }

    /// This Mac has joined another one while a change was under way. That one knows nothing of the change, and would say that it never came.
    #[test]
    fn a_change_that_went_to_the_mac_before_is_not_said_to_the_next_one() {
        // Longer than anybody waits here: it is said at once.
        let h = Here::waiting(Waits {
            look: Duration::from_millis(20),
            ..Waits::default()
        });
        let hears_nothing = |mut there: UnixStream| {
            let _ = there.write_all(b"{\"answer\":{\"state\":\"never\"}}\n");
            let mut said = String::new();
            assert_eq!(Socket(&there).read_to_string(&mut said).unwrap(), 0);
        };
        let c = h.posts("{}");
        let far = h.far();
        h.still.store(false, SeqCst);
        drop(far);
        let said = rest(c);
        assert_eq!(of(&said, "millryte-says"), ["unknown"], "{said}");
        h.streams.try_iter().for_each(hears_nothing);

        // Nor that nobody waits for it any more.
        h.still.store(true, SeqCst);
        let c = h.posts("{}");
        let far = h.far();
        h.still.store(false, SeqCst);
        drop(c);
        is_let_go(&far.stream);
        hears_nothing(h.streams.recv_timeout(LONG).unwrap());
    }

    #[test]
    fn before_there_is_a_link_a_page_waits_for_millryte() {
        let front = Arc::<Front>::default();
        let still = Arc::new(AtomicBool::new(true));
        let (port, _stand) = stands(&front, "floor", &still);
        let host = format!("floor.localhost:{port}");
        let c = says_at(
            port,
            &format!("GET / HTTP/1.1\r\nHost: {host}\r\nAccept: text/html\r\n\r\n"),
        );
        let said = rest(c);
        assert_eq!(status(&said), "503");
        assert!(said.contains("<p>Millryte is still starting. Try again in a moment.</p>"));
    }

    #[test]
    fn after_the_port_was_given_back_nothing_more_is_passed_on() {
        let mut h = Here::new();
        let mut c = h.says(&format!(
            "GET / HTTP/1.1\r\nHost: floor.localhost:{}\r\n",
            h.port
        ));
        // Until it is read.
        std::thread::sleep(SHORT);
        drop(h.stand.take());
        c.write_all(b"\r\n").unwrap();
        assert_eq!(rest(c), "");
        h.sends_nothing();
    }

    // ------------------------------------------------------------ room

    /// Two ends of one connection.
    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (c, l.accept().unwrap().0)
    }

    #[test]
    fn nothing_that_comes_is_kept_without_a_limit() {
        let (mut browser, c) = pair();
        // The line of the other Mac, with its end.
        let line = |n: usize| [vec![b' '; n - 1], b"\n".to_vec()].concat();
        assert!(hears(&mut &*line(LINE + 1), &c).is_ok());
        assert_eq!(hears(&mut &*line(LINE + 2), &c).err(), Some(End::Cut));
        // Its answer to a change.
        let answer = vec![0; ANSWER + 1];
        assert!(whole(&mut &answer[1..], &c, None).is_ok());
        assert_eq!(whole(&mut &*answer, &c, None), Err(End::Cut));
        // What the browser sends behind its request.
        let mut there = vec![0; BEHIND];
        browser.write_all(&there[1..]).unwrap();
        while c.peek(&mut there).unwrap() < BEHIND - 1 {}
        assert!(!is_gone(&c));
        browser.write_all(&there).unwrap();
        while c.peek(&mut there).unwrap() < BEHIND {}
        assert!(is_gone(&c));
    }

    #[test]
    fn a_change_is_not_sent_while_too_many_given_up_ones_are_still_being_told() {
        let h = Here::new();
        let telling = |n: usize| {
            let end = Instant::now() + LONG;
            while h.front.telling.load(SeqCst) != n {
                assert!(Instant::now() < end, "not {n}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let c = h.posts("{}");
        let far = h.far();
        drop(c);
        is_let_go(&far.stream);
        // The other Mac does not answer yet.
        let stop = h.far();
        telling(1);
        h.front.telling.fetch_add(AT_ONCE - 1, SeqCst);
        let said = rest(h.posts("{}"));
        assert_eq!(status(&said), "503");
        assert_eq!(of(&said, "millryte-says"), ["not_done"]);
        h.sends_nothing();
        // A page can still be read.
        let c = h.asks("GET /", "", "");
        h.far().page(200, json!([]), "there");
        assert_eq!(body(&rest(c)), "there");
        // One has been told.
        stop.answers(json!({ "answer": {} }), "");
        telling(AT_ONCE - 1);
        let c = h.posts("{}");
        h.far().page(200, json!([]), "done");
        assert_eq!(body(&rest(c)), "done");
    }

    #[test]
    fn pages_of_one_tool_leave_room_for_the_others_and_all_together_have_a_limit() {
        let h = Here::new();
        let others = ["rulebook", "review-desk", "drafting-desk"];
        let others: Vec<_> = others.map(|t| (t, stands(&h.front, t, &h.still))).into();
        let mut held = vec![];
        let get = |tool: &str, port: u16| {
            says_at(
                port,
                &format!("GET / HTTP/1.1\r\nHost: {tool}.localhost:{port}\r\n\r\n"),
            )
        };
        let mut fill = |tool: &str, port: u16, n: usize| {
            for _ in 0..n {
                held.push((get(tool, port), h.far()));
            }
        };
        let full = |tool: &str, port: u16| {
            let said = rest(get(tool, port));
            let text =
                "Too many pages are being loaded from Tower at once. Try again in a moment.\n";
            assert_eq!((status(&said), body(&said)), ("503", text), "{tool}");
        };
        // A browser has six connections to an address.
        for (tool, port) in [("floor", h.port)]
            .into_iter()
            .chain(others.iter().map(|(t, s)| (*t, s.0)))
        {
            fill(tool, port, 6);
        }
        fill("floor", h.port, OF_ONE - 6);
        full("floor", h.port);
        fill("rulebook", others[0].1 .0, OF_ONE - 6);
        full("rulebook", others[0].1 .0);
        fill("review-desk", others[1].1 .0, AT_ONCE - 2 * OF_ONE - 12);
        full("review-desk", others[1].1 .0);
        full("drafting-desk", others[2].1 .0);
        h.sends_nothing();
        // One is given up, and there is room.
        held.pop();
        let end = Instant::now() + LONG;
        while h.front.places.lock().unwrap().values().sum::<usize>() == AT_ONCE {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
        let c = get("drafting-desk", others[2].1 .0);
        h.far().page(200, json!([]), "there");
        assert_eq!(body(&rest(c)), "there");
    }

    #[test]
    fn a_program_that_opens_connections_and_says_nothing_stops_nobody_else() {
        let h = Here::new();
        let (port, _stand) = stands(&h.front, "rulebook", &h.still);
        let silent: Vec<_> = (0..CONNECTIONS).map(|_| h.says("")).collect();
        let said = rest(h.says(""));
        assert_eq!(status(&said), "503", "it is told at once");
        let c = says_at(
            port,
            &format!("GET / HTTP/1.1\r\nHost: rulebook.localhost:{port}\r\n\r\n"),
        );
        h.far().page(200, json!([]), "there");
        assert_eq!(body(&rest(c)), "there");
        drop(silent);
    }

    #[test]
    fn whoever_sends_too_slowly_is_let_go_of_and_nothing_of_it_is_sent() {
        let h = Here::waiting(Waits {
            head: SHORT,
            byte: SHORT,
            body: 3 * SHORT,
            ..Waits::default()
        });
        assert_eq!(rest(h.says("GET / HT")), "");
        // A byte now and then does not help.
        let drips = |mut c: TcpStream| {
            let start = Instant::now();
            while c.write_all(b"a").is_ok() {
                assert!(start.elapsed() < LONG);
                std::thread::sleep(SHORT / 5);
            }
        };
        drips(h.says("GET / HTTP/1.1\r\nA: "));
        drips(h.asks("POST /", "Content-Length: 4000000\r\n", ""));
        assert_eq!(rest(h.asks("POST /", "Content-Length: 5\r\n", "half")), "");
        h.sends_nothing();
    }
}
