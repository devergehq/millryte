//! The Mac with the records gets a page from its tool for another Mac, and passes it on while it comes: part 1, "Pages".
//!
//! **Each request has a connection of its own**, and one answer is read from it. So whatever a request holds, it cannot leave anything behind
//! that would count as part of the next one.
//!
//! An answer may take as long as it likes. One that is cut off never looks whole: its stream is then not finished.

use super::check::{Approved, Check, Code, Refused, PAGE};
use super::link::Stream;
use super::list::Lists;
use super::request::{is_ours, line, read_head, Header};
use super::serve::{Records, Share};
use super::sign_in::Secret;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Result as Io, Write};
use std::net::{Ipv4Addr, Shutdown, TcpStream};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

/// How many pages one Mac may read at once. Of its streams, the others stay for its agents.
const AT_ONCE: usize = 96;
/// How much is read ahead, in pieces. The rulebook answers one after the other, and a slow link must not hold it up.
const PIECE: usize = 64 << 10;
const AHEAD: usize = 16;
/// Until a tool has taken a request. That is no wait for its answer. **No test sees this limit or the next one:** a tool on the same Mac
/// takes a request at once, and macOS loses such an end only now and then.
const TAKES: Duration = Duration::from_secs(30);
/// Between two looks whether the tool has closed a connection. macOS does not always wake one that waits for that.
const LOOK: Duration = Duration::from_secs(5);
/// Between two looks whether the other Mac still wants a page, if nobody says so. The link does, and a socket in a test does not.
const AGAIN: Duration = Duration::from_secs(1);
/// Until a tool has answered a change. After that nobody knows, and an update need not wait any longer.
const ANSWERS: Duration = Duration::from_secs(120);
/// Until all of what a page sends with a change is there. 4 MB at 0.6 Mbit/s take about one minute. **It is not what ends one that stands
/// still:** the link gives up on a read after 30 seconds. It is for one that sends a byte now and then, and holds room here.
const BODIES: Duration = Duration::from_secs(120);

/// Where a tool answers.
pub struct At {
    /// As its own page names it: `floor.localhost:4777`.
    pub host: String,
    pub port: u16,
}

/// The tools' pages on this Mac.
pub trait Site: Send + Sync {
    /// Or why there is none. **Only while the port is really this tool's:** what is sent there can hold a sign-in.
    fn at(&self, tool: &str) -> Result<At, Refused>;
    /// A new sign-in from this tool, for that Mac. `None`: its page needs none. It waits for the tool, and looks at no right.
    fn sign_in(&self, _mac: &str, _tool: &str) -> Result<Option<Secret>, Refused> {
        let why = "There are no sign-ins on that Mac";
        Err(Refused::new(Code::Unavailable, why))
    }
}

/// Connections to tools, by the connection to the other Mac that they are for, and a number of their own.
#[derive(Default)]
struct Open {
    last: u64,
    all: BTreeMap<(u64, u64), Arc<TcpStream>>,
}

pub(super) struct Pages {
    pub(super) site: Option<Arc<dyn Site>>,
    /// How many each Mac reads now.
    places: Mutex<BTreeMap<String, usize>>,
    open: Mutex<Open>,
    /// Shorter in tests.
    pub(super) answers: Duration,
    pub(super) bodies: Duration,
}

impl Default for Pages {
    fn default() -> Pages {
        Pages {
            site: None,
            places: Mutex::default(),
            open: Mutex::default(),
            answers: ANSWERS,
            bodies: BODIES,
        }
    }
}

impl Pages {
    /// A connection to this tool, on which nothing was said yet.
    pub(super) fn connect(&self, name: &str) -> Result<(Arc<TcpStream>, At), Refused> {
        let unavailable = |why: &str| Refused::new(Code::Unavailable, why);
        let site = self.site.as_ref();
        let at = site
            .ok_or_else(|| unavailable("There are no pages on that Mac"))?
            .at(name)?;
        let tool = || {
            let to = (Ipv4Addr::LOCALHOST, at.port).into();
            let tool = TcpStream::connect_timeout(&to, TAKES)?;
            tool.set_write_timeout(Some(TAKES))?;
            tool.set_read_timeout(Some(LOOK))?;
            Io::Ok(tool)
        };
        let silent = |_| unavailable(&format!("{name} did not answer there"));
        Ok((Arc::new(tool().map_err(silent)?), at))
    }

    /// Nobody reads these any more. A tool that is still thinking would otherwise keep a thread here.
    pub(super) fn broke(&self, connection: u64) {
        let mut open = self.open.lock().unwrap();
        open.all.retain(|(of, _), tool| {
            if *of == connection {
                let _ = tool.shutdown(Shutdown::Both);
            }
            *of != connection
        });
    }

    pub(super) fn opened(&self, connection: u64, tool: &Arc<TcpStream>) -> Opened<'_> {
        let mut open = self.open.lock().unwrap();
        open.last += 1;
        let key = (connection, open.last);
        open.all.insert(key, tool.clone());
        Opened { pages: self, key }
    }
}

/// Closed and forgotten when it is dropped.
pub(super) struct Opened<'a> {
    pages: &'a Pages,
    key: (u64, u64),
}

impl Drop for Opened<'_> {
    fn drop(&mut self) {
        let tool = self.pages.open.lock().unwrap().all.remove(&self.key);
        if let Some(tool) = tool {
            let _ = tool.shutdown(Shutdown::Both);
        }
    }
}

/// Reads until something is there or the other side has closed, however long that takes, or until this moment.
struct Patient {
    tool: Arc<TcpStream>,
    until: Option<Instant>,
}

impl Read for Patient {
    fn read(&mut self, to: &mut [u8]) -> Io<usize> {
        loop {
            if self.until.is_some_and(|until| Instant::now() >= until) {
                return Err(ErrorKind::TimedOut.into());
            }
            match (&*self.tool).read(to) {
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                other => return other,
            }
        }
    }
}

/// An answer of a tool, of which all but the body was read.
pub(super) struct Page {
    pub(super) tool: Arc<TcpStream>,
    from: BufReader<Patient>,
    pub(super) status: u16,
    headers: Vec<Header>,
    body: Body,
    /// To `HEAD`: how long the page would be, if the tool says so.
    length: Option<u64>,
}

impl Page {
    /// What the tool says on this connection to a request with this method.
    pub(super) fn of(tool: Arc<TcpStream>, method: &str, until: Option<Instant>) -> Io<Page> {
        let reads = Patient {
            tool: tool.clone(),
            until,
        };
        let mut from = BufReader::with_capacity(PIECE, reads);
        let (status, headers, body, length) = answer(&mut from, method)?;
        from.get_mut().until = None;
        Ok(Page {
            tool,
            from,
            status,
            headers,
            body,
            length,
        })
    }

    /// Passes it on while it comes. `said` is what else the line of the answer has. After an error nothing was written. `reads`: it was only
    /// asked for to be read, so the tool is let go of as soon as nobody waits for it. A change is the tool's to finish.
    pub(super) fn pass_on(self, mut said: Value, to: &mut dyn Stream, reads: bool) -> Io<()> {
        said["status"] = json!(self.status);
        said["headers"] = json!(self.headers);
        said["stdout"] = json!(self.body.size());
        if let Some(n) = self.length {
            said["length"] = json!(n);
        }
        let head = format!("{}\n", json!({ "answer": said }));
        // Wakes whoever reads from it, wherever that waits.
        let wake = || drop(self.tool.shutdown(Shutdown::Both));
        pass_on(self.from, self.body, &head, (to, reads), wake)
    }
}

impl<A: Approved + Sync> Records<A> {
    /// Answers one `page`. A refusal comes in place of the answer, and never after a part of it.
    pub(super) fn page(&self, mac: &str, connection: u64, line: Vec<u8>, to: &mut dyn Stream) {
        if let Err(why) = self.read_page(mac, connection, line, to) {
            let said = to.write_all(format!("{}\n", why.line()).as_bytes());
            let _ = said.and_then(|()| to.finish());
        }
    }

    fn read_page(
        &self,
        mac: &str,
        connection: u64,
        line: Vec<u8>,
        to: &mut dyn Stream,
    ) -> Result<(), Refused> {
        let check = Check {
            lists: Lists::built_in(),
            me: &self.me,
            macs: &self.macs,
        };
        if line.len() > PAGE {
            // A Mac that is not approved hears that, and nothing else.
            self.macs
                .while_approved(mac, |_| ())
                .ok_or_else(super::check::not_approved)?;
            let why = "The request for this page is too large";
            return Err(Refused::new(Code::TooLarge, why));
        }
        let reading = check.page(mac, &line)?;
        drop(line);
        let unavailable = |why: &str| Refused::new(Code::Unavailable, why);
        let _place = Share::of(&self.pages.places, mac, 1, AT_ONCE)
            .ok_or_else(|| unavailable("This Mac reads too many pages there at once"))?;
        let name = reading.tool();
        let (tool, at) = self.pages.connect(name)?;
        let head = reading.asked().head(&at.host, reading.caller(), None);
        let silent = |_| unavailable(&format!("{name} did not answer there"));
        (&*tool).write_all(head.as_bytes()).map_err(silent)?;
        let _open = self.pages.opened(connection, &tool);
        // It can have broken just before that, and nobody would say so again.
        if !self.is_there(connection) {
            return Err(unavailable("The connection broke"));
        }
        let no_thread = |_| unavailable("Millryte has no thread for this page there");
        // The tool can think for as long as it likes, and the other Mac can have given the page up long before that.
        let page = thread::scope(|s| {
            let (say, hear) = says(1);
            let (asks, method) = (tool.clone(), reading.asked().method());
            let reads = move || drop(say.send(Page::of(asks, method, None)));
            thread::Builder::new()
                .spawn_scoped(s, reads)
                .map_err(no_thread)?;
            let page = hears(&hear, to);
            if page.is_err() {
                // Wakes the one that still waits for the tool.
                let _ = tool.shutdown(Shutdown::Both);
            }
            page.map_err(|_| unavailable("Nobody waits for this page any more"))
        })?;
        let page =
            page.map_err(|_| unavailable(&format!("The answer of {name} cannot be read there")))?;
        page.pass_on(json!({}), to, true).map_err(no_thread)
    }
}

/// Says something to one thread and wakes it, also with its own end.
struct Says<T>(Option<SyncSender<T>>, Thread);

/// What is said is for the thread that calls this.
fn says<T>(ahead: usize) -> (Says<T>, Receiver<T>) {
    let (say, hear) = sync_channel(ahead);
    (Says(Some(say), thread::current()), hear)
}

impl<T> Says<T> {
    fn send(&self, what: T) -> Io<()> {
        let say = self.0.as_ref().expect("it is there until the end");
        say.send(what).map_err(|_| ErrorKind::BrokenPipe)?;
        self.1.unpark();
        Ok(())
    }
}

impl<T> Drop for Says<T> {
    fn drop(&mut self) {
        // In this order, or the other thread would look too early and sleep on.
        self.0 = None;
        self.1.unpark();
    }
}

/// The next thing that is said here. An error if nothing more comes, or if the other Mac has given up what it is for.
fn hears<T>(hear: &Receiver<T>, to: &mut dyn Stream) -> Io<T> {
    loop {
        match hear.try_recv() {
            Ok(what) => return Ok(what),
            Err(TryRecvError::Disconnected) => return Err(ErrorKind::UnexpectedEof.into()),
            Err(TryRecvError::Empty) if to.gone() => return Err(ErrorKind::BrokenPipe.into()),
            Err(TryRecvError::Empty) => thread::park_timeout(AGAIN),
        }
    }
}

/// Reads ahead on a thread of its own, so that a slow link does not hold up the tool. An error only if there is no such thread, and then
/// nothing was written. If something is missing at the end, `to` is not finished, and the other Mac sees that. Only for one that `reads` it is
/// looked whether the other Mac still wants it.
fn pass_on(
    mut from: impl BufRead + Send,
    body: Body,
    head: &str,
    (to, reads): (&mut dyn Stream, bool),
    wake: impl Fn(),
) -> Io<()> {
    let (say, hear) = says::<Option<Vec<u8>>>(AHEAD);
    thread::scope(|s| {
        // `None` once all of it is there. Cut off, it just ends.
        let ahead = move || {
            let whole = body.pass(&mut from, |b| say.send(Some(b.to_vec())));
            if whole.is_ok() {
                let _ = say.send(None);
            }
        };
        thread::Builder::new().spawn_scoped(s, ahead)?;
        let mut write = || -> Io<()> {
            to.write_all(head.as_bytes())?;
            let next = |to: &mut dyn Stream| match reads {
                true => hears(&hear, to),
                false => hear.recv().map_err(|_| ErrorKind::UnexpectedEof.into()),
            };
            while let Some(piece) = next(to)? {
                to.write_all(&piece)?;
            }
            to.finish()
        };
        let _ = write();
        wake();
        drop(hear);
        Ok(())
    })
}

/// How the end of a body is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Body {
    Of(u64),
    Chunked,
}

/// What the tool says, up to its body, and for `HEAD` how long that would be. **By the same rules as a request.** An answer that breaks one is
/// an error as a whole.
fn answer(from: &mut impl BufRead, method: &str) -> Io<(u16, Vec<Header>, Body, Option<u64>)> {
    let wrong = || Error::from(ErrorKind::InvalidData);
    let (first, headers) = read_head(from)?;
    let code = first
        .strip_prefix("HTTP/1.1 ")
        .or_else(|| first.strip_prefix("HTTP/1.0 "))
        .map(|rest| rest.split(' ').next().unwrap_or_default())
        .filter(|code| code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(wrong)?;
    // One below 200 is not the last word, and nobody has asked for such a thing.
    let status = code.parse().ok().filter(|c| (200..600).contains(c));
    let status = status.ok_or_else(wrong)?;
    let all = |name: &str| -> Vec<&str> {
        let same = headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name));
        same.map(|(_, v)| v.as_str()).collect()
    };
    let none = method == "HEAD" || status == 204 || status == 304;
    let body = match (&all("transfer-encoding")[..], &all("content-length")[..]) {
        ([], []) if none => Body::Of(0),
        ([], [n]) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
            Body::Of(n.parse().map_err(|_| wrong())?)
        }
        ([how], []) if how.eq_ignore_ascii_case("chunked") => Body::Chunked,
        // Two that contradict each other, or one that is not known. Or none: where such a body ends, only the end of the connection would
        // show, and that is the same if the tool has crashed in the middle. The four tools always say it.
        _ => return Err(wrong()),
    };
    // Only here: `204` never has a length, and that of a `304` is of a page that the browser has already.
    let says = method == "HEAD" && !matches!(status, 204 | 304);
    let length = body
        .size()
        .filter(|_| says && !all("content-length").is_empty());
    let headers = headers.into_iter().filter(|(n, _)| !is_ours(n)).collect();
    let body = if none { Body::Of(0) } else { body };
    Ok((status, headers, body, length))
}

impl Body {
    /// `None` if it comes in chunks: then only its end shows it.
    fn size(self) -> Option<u64> {
        match self {
            Body::Of(n) => Some(n),
            _ => None,
        }
    }

    /// Each piece as soon as it is there. An error if it ends too early.
    fn pass(self, from: &mut impl BufRead, mut to: impl FnMut(&[u8]) -> Io<()>) -> Io<()> {
        match self {
            Body::Of(n) => pieces(from, n, &mut to),
            Body::Chunked => loop {
                let wrong = || Error::from(ErrorKind::InvalidData);
                let size = line(from, &mut 1024)?;
                let size = size.split(';').next().unwrap_or_default().trim_end();
                let plain = !size.is_empty() && size.bytes().all(|b| b.is_ascii_hexdigit());
                let size = u64::from_str_radix(size, 16)
                    .ok()
                    .filter(|_| plain)
                    .ok_or_else(wrong)?;
                if size == 0 {
                    // Headers can follow. Nobody has asked for them.
                    let mut left = super::request::HEAD;
                    while !line(from, &mut left)?.is_empty() {}
                    return Ok(());
                }
                pieces(from, size, &mut to)?;
                if !line(from, &mut 2)?.is_empty() {
                    return Err(wrong());
                }
            },
        }
    }
}

fn pieces(from: &mut impl BufRead, mut n: u64, to: &mut impl FnMut(&[u8]) -> Io<()>) -> Io<()> {
    while n > 0 {
        let piece = from.fill_buf()?;
        if piece.is_empty() {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        let takes = piece.len().min(usize::try_from(n).unwrap_or(usize::MAX));
        to(&piece[..takes])?;
        from.consume(takes);
        n -= takes as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::serve::tests::{Place, LAPTOP};
    use super::*;
    use serde_json::Value;
    use std::net::TcpListener;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::{channel, Receiver};
    use std::time::Instant;

    const LONG: Duration = Duration::from_secs(20);

    struct Floor(Option<u16>);

    impl Site for Floor {
        fn at(&self, tool: &str) -> Result<At, Refused> {
            let why = || Refused::new(Code::Unavailable, format!("{tool} does not run there"));
            Ok(At {
                host: "floor.localhost:4777".into(),
                port: self.0.ok_or_else(why)?,
            })
        }
    }

    /// A tool that does this on each connection. Gives what it was asked, up to the end of the headers.
    fn tool(says: impl Fn(&mut TcpStream) + Send + 'static) -> (Floor, Receiver<String>) {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let (tell, asked) = channel();
        std::thread::spawn(move || {
            for c in l.incoming() {
                let mut c = c.unwrap();
                c.set_read_timeout(Some(LONG)).unwrap();
                let mut all = vec![];
                let mut some = [0; 1024];
                while !all.windows(4).any(|w| w == b"\r\n\r\n") {
                    match c.read(&mut some) {
                        Ok(n) if n > 0 => all.extend_from_slice(&some[..n]),
                        _ => break,
                    }
                }
                // Not every test wants to know.
                let _ = tell.send(String::from_utf8(all).unwrap());
                says(&mut c);
            }
        });
        (Floor(Some(port)), asked)
    }

    fn says(text: &'static str) -> (Floor, Receiver<String>) {
        tool(move |c| {
            let _ = c.write_all(text.as_bytes());
        })
    }

    fn get(method: &str, path: &str) -> Value {
        json!({ "page": { "tool": "floor", "method": method, "path": path, "headers": [["accept", "text/html"]] } })
    }

    #[test]
    fn a_page_comes_from_the_tool_as_it_says_it() {
        let (floor, asked) = says(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nSet-Cookie: a=1; HttpOnly\r\nset-cookie: b=2\r\n\
             Content-Length: 5\r\nConnection: close\r\nMillryte-Says: done\r\nmillryte-later: a\r\n\r\nhello and more",
        );
        let p = Place::showing(floor);
        let (said, body) = p.ask(get("GET", "/wall?a=1"));
        assert_eq!(
            said,
            json!({ "answer": { "status": 200, "headers": [["Content-Type", "text/html"], ["Set-Cookie", "a=1; HttpOnly"],
                ["set-cookie", "b=2"]], "stdout": 5 } })
        );
        // One answer, and not a byte behind it.
        assert_eq!(body, "hello");
        let head = asked.recv_timeout(LONG).unwrap();
        let begins = "GET /wall?a=1 HTTP/1.1\r\nHost: floor.localhost:4777\r\naccept: text/html\r\nMillryte-Caller: {";
        assert!(head.starts_with(begins), "{head}");
        assert!(head.ends_with("}\r\nConnection: close\r\n\r\n"), "{head}");
        assert!(head.contains(LAPTOP), "{head}");
        assert_eq!(p.starts(), 0);
    }

    #[test]
    fn a_body_is_read_to_its_end_however_that_is_shown() {
        for (method, says_it, size, length, body) in [
            (
                "GET",
                "404 No\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\nA;x=y\r\n0123456789\r\n0\r\nX: y\r\n\r\nmore",
                None,
                None,
                "abc0123456789",
            ),
            ("HEAD", "200 OK\r\nContent-Length: 5\r\n\r\n", Some(0), Some(5), ""),
            ("HEAD", "200 OK\r\nContent-Length: 0\r\n\r\n", Some(0), Some(0), ""),
            // It does not say how long, and nobody may take that for an empty page.
            ("HEAD", "200 OK\r\n\r\n", Some(0), None, ""),
            ("HEAD", "200 OK\r\nTransfer-Encoding: chunked\r\n\r\n", Some(0), None, ""),
            ("HEAD", "304 Not Modified\r\nContent-Length: 5\r\n\r\n", Some(0), None, ""),
            ("GET", "304 Not Modified\r\nETag: \"a\"\r\n\r\n", Some(0), None, ""),
            ("GET", "204 No Content\r\n\r\n", Some(0), None, ""),
            ("HEAD", "204 No Content\r\nContent-Length: 5\r\n\r\n", Some(0), None, ""),
            ("GET", "200\r\nContent-Length: 0\r\n\r\n", Some(0), None, ""),
        ] {
            let p = Place::showing(says(Box::leak(format!("HTTP/1.1 {says_it}").into_boxed_str())).0);
            let (said, came) = p.ask(get(method, "/"));
            assert!(said["answer"].is_object(), "{says_it}: {said}");
            assert_eq!(said["answer"]["stdout"], json!(size), "{says_it}");
            // Not there at all, and not `null`, if it is not known.
            let has = said["answer"].get("length").cloned();
            assert_eq!(has, length.map(|n: u64| json!(n)), "{says_it}");
            let status: u16 = says_it[..3].parse().unwrap();
            assert_eq!(said["answer"]["status"], status, "{says_it}");
            assert_eq!(came, body, "{says_it}");
        }
    }

    #[test]
    fn an_answer_that_is_not_as_agreed_is_refused_as_a_whole() {
        for bad in [
            "",
            "hello",
            // From here to the last two, each says where it ends, so that this is not why it is refused.
            "HTTP/2 200 OK\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 20 OK\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 0200 OK\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 100 Continue\r\nContent-Length: 0\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nA: b\nC: d\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nA: b\r\n folded\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
            "HTTP/1.1 200 OK\r\nContent-Length: +1\r\n\r\na",
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n",
            // Nobody could tell this from one that was cut off.
            "HTTP/1.1 200 OK\r\n\r\nhalf of a pa",
            "HTTP/1.1 200 OK\r\n\r\n",
        ] {
            let (floor, asked) = says(bad);
            let p = Place::showing(floor);
            let (said, body) = p.ask(get("GET", "/"));
            assert!(
                asked.recv_timeout(LONG).is_ok(),
                "{bad:?}: it was not asked"
            );
            let why = "The answer of floor cannot be read there. Nothing was done.";
            assert_eq!(
                said,
                json!({ "refused": { "code": "unavailable", "text": why } }),
                "{bad:?}"
            );
            assert_eq!(body, "", "{bad:?}");
        }
    }

    /// The end of the other Mac, and whether it was told that everything is there.
    struct End(Arc<Mutex<bool>>, UnixStream);

    impl Read for End {
        fn read(&mut self, to: &mut [u8]) -> Io<usize> {
            super::super::socket::Socket(&self.1).read(to)
        }
    }
    impl Write for End {
        fn write(&mut self, all: &[u8]) -> Io<usize> {
            (&self.1).write(all)
        }
        fn flush(&mut self) -> Io<()> {
            Ok(())
        }
    }
    impl Stream for End {
        fn finish(&mut self) -> Io<()> {
            *self.0.lock().unwrap() = true;
            Ok(())
        }
        fn limit(&mut self, _: Option<Duration>) -> Io<()> {
            Ok(())
        }
        fn gone(&mut self) -> bool {
            super::super::pass::is_gone(&self.1, 0)
        }
    }

    #[test]
    fn a_page_that_is_cut_off_does_not_look_whole() {
        for (says_it, whole) in [
            ("Content-Length: 5\r\n\r\nabc", false),
            ("Transfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n", false),
            ("Transfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n", false),
            ("Transfer-Encoding: chunked\r\n\r\n5\r\nabc", false),
            (
                "Transfer-Encoding: chunked\r\n\r\n3\r\nabcd\r\n0\r\n\r\n",
                false,
            ),
            ("Transfer-Encoding: chunked\r\n\r\nx\r\nabc", false),
            (
                "Transfer-Encoding: chunked\r\n\r\n+3\r\nabc\r\n0\r\n\r\n",
                false,
            ),
            ("Content-Length: 3\r\n\r\nabc", true),
            (
                "Transfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
                true,
            ),
        ] {
            let text = format!("HTTP/1.1 200 OK\r\n{says_it}");
            let p = Place::showing(says(Box::leak(text.into_boxed_str())).0);
            let (mut ours, theirs) = UnixStream::pair().unwrap();
            ours.set_read_timeout(Some(LONG)).unwrap();
            let finished = Arc::new(Mutex::new(false));
            writeln!(ours, "{}", get("GET", "/")).unwrap();
            p.records
                .serve(LAPTOP, 1, Box::new(End(finished.clone(), theirs)));
            assert_eq!(*finished.lock().unwrap(), whole, "{says_it}");
        }
    }

    #[test]
    fn a_page_arrives_while_the_tool_still_writes_it() {
        let (go, wait) = channel::<()>();
        let wait = Mutex::new(wait);
        let (floor, _asked) = tool(move |c| {
            let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
            write!(c, "{head}6\r\nfirst\n\r\n").unwrap();
            let _ = wait.lock().unwrap().recv_timeout(LONG);
            let _ = c.write_all(b"7\r\nsecond\n\r\n0\r\n\r\n");
        });
        let p = Place::showing(floor);
        let mut s = p.open(LAPTOP);
        s.set_read_timeout(Some(LONG)).unwrap();
        writeln!(s, "{}", get("GET", "/")).unwrap();
        let mut lines = BufReader::new(s).lines();
        assert!(lines.next().unwrap().unwrap().contains("\"stdout\":null"));
        assert_eq!(lines.next().unwrap().unwrap(), "first");
        go.send(()).unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "second");
        assert!(lines.next().is_none());
    }

    /// Without that a live page would still arrive, but each piece up to a second late.
    #[test]
    fn whoever_waits_for_a_piece_is_woken_by_it_and_by_the_end() {
        // Returns at once if this thread was woken since the last time.
        let woken = || {
            let start = Instant::now();
            thread::park_timeout(LONG);
            start.elapsed() < LONG / 2
        };
        let (say, hear) = super::says(1);
        say.send(1).unwrap();
        assert!(woken(), "by a piece");
        assert_eq!(hear.try_recv(), Ok(1));
        drop(say);
        assert!(woken(), "by the end");
        assert_eq!(hear.try_recv(), Err(TryRecvError::Disconnected));
    }

    #[test]
    fn a_tool_is_let_go_of_when_the_connection_breaks() {
        let (tell, closed) = channel();
        let (floor, asked) = tool(move |c| {
            // It thinks for good.
            let n = c.read(&mut [0; 1]);
            let _ = tell
                .send(matches!(n, Ok(0)) || n.is_err_and(|e| e.kind() != ErrorKind::WouldBlock));
        });
        let p = Place::showing(floor);
        let mut s = p.open(LAPTOP);
        writeln!(s, "{}", get("GET", "/")).unwrap();
        asked.recv_timeout(LONG).unwrap();
        let start = Instant::now();
        p.records.broke(1);
        assert!(closed.recv_timeout(LONG).unwrap());
        assert!(start.elapsed() < LONG / 2);
        // One that still comes over it is let go of at once.
        let (said, _) = p.ask(get("GET", "/"));
        let why = "The connection broke. Nothing was done.";
        assert_eq!(said["refused"]["text"], why);
    }

    #[test]
    fn a_mac_that_reads_many_pages_at_once_leaves_the_rest_for_its_agents() {
        let (floor, asked) = tool({
            let held = Mutex::new(vec![]);
            move |c| held.lock().unwrap().push(c.try_clone().unwrap())
        });
        let p = Place::showing(floor);
        let all: Vec<_> = (0..AT_ONCE)
            .map(|_| {
                let mut s = p.open(LAPTOP);
                writeln!(s, "{}", get("GET", "/")).unwrap();
                asked.recv_timeout(LONG).unwrap();
                s
            })
            .collect();
        let mut one_more = p.open(LAPTOP);
        one_more.set_read_timeout(Some(LONG / 4)).unwrap();
        writeln!(one_more, "{}", get("GET", "/")).unwrap();
        let mut said = String::new();
        let read = BufReader::new(one_more).read_line(&mut said);
        read.expect("it is refused at once");
        let said: Value = serde_json::from_str(&said).unwrap();
        let why = "This Mac reads too many pages there at once. Nothing was done.";
        assert_eq!(said["refused"]["text"], why);
        assert_eq!(p.ask(super::super::serve::tests::say(1, "echo a")).1, "a\n");
        // The places are free again.
        p.records.broke(1);
        p.records.connected(1);
        drop(all);
        let start = Instant::now();
        while !p.records.pages.places.lock().unwrap().is_empty() {
            assert!(start.elapsed() < LONG);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_tool_is_let_go_of_when_nobody_reads_its_page_any_more() {
        let (go, wait) = channel::<()>();
        let (tell, closed) = channel();
        let wait = Mutex::new(wait);
        let (floor, _asked) = tool(move |c| {
            // Not later: macOS refuses it once the other side has closed.
            c.set_read_timeout(Some(LONG / 2)).unwrap();
            let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
            write!(c, "{head}6\r\nfirst\n\r\n").unwrap();
            let _ = wait.lock().unwrap().recv_timeout(LONG);
            // Only this shows that the reader is gone. After it the tool is silent for good.
            let _ = c.write_all(b"7\r\nsecond\n\r\n");
            let n = c.read(&mut [0; 1]);
            let _ = tell
                .send(matches!(n, Ok(0)) || n.is_err_and(|e| e.kind() != ErrorKind::WouldBlock));
        });
        let p = Place::showing(floor);
        let mut s = p.open(LAPTOP);
        s.set_read_timeout(Some(LONG)).unwrap();
        writeln!(s, "{}", get("GET", "/")).unwrap();
        let mut lines = BufReader::new(s).lines();
        lines.next().unwrap().unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "first");
        drop(lines);
        go.send(()).unwrap();
        assert!(closed.recv_timeout(LONG).unwrap(), "it is still held");
    }

    /// Its reader leaves while the tool says nothing, so no write shows that.
    #[test]
    fn a_silent_tool_is_let_go_of_when_nobody_waits_for_its_page_any_more() {
        for begins in [
            "",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nfirst\n\r\n",
        ] {
            let (tell, closed) = channel();
            let (floor, asked) = tool(move |c| {
                c.write_all(begins.as_bytes()).unwrap();
                let n = c.read(&mut [0; 1]);
                let _ = tell.send(
                    matches!(n, Ok(0)) || n.is_err_and(|e| e.kind() != ErrorKind::WouldBlock),
                );
            });
            let p = Place::showing(floor);
            let mut s = p.open(LAPTOP);
            s.set_read_timeout(Some(LONG)).unwrap();
            writeln!(s, "{}", get("GET", "/")).unwrap();
            // It has said everything, as the link does it. That is no reason to let go.
            s.shutdown(Shutdown::Write).unwrap();
            asked.recv_timeout(LONG).unwrap();
            let mut lines = BufReader::new(s).lines();
            if !begins.is_empty() {
                lines.next().unwrap().unwrap();
                assert_eq!(lines.next().unwrap().unwrap(), "first");
            }
            assert!(closed.recv_timeout(AGAIN * 2).is_err(), "{begins:?}");
            drop(lines);
            let start = Instant::now();
            assert!(closed.recv_timeout(LONG).unwrap(), "{begins:?}");
            // Before anybody's patience is over.
            assert!(start.elapsed() < LONG / 2, "{begins:?}");
        }
    }

    #[test]
    fn pages_that_were_given_up_make_room_although_their_tool_is_silent() {
        let (floor, asked) = tool({
            let held = Mutex::new(vec![]);
            move |c| {
                let mut held = held.lock().unwrap();
                if held.len() < AT_ONCE {
                    held.push(c.try_clone().unwrap());
                } else {
                    let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello");
                }
            }
        });
        let p = Place::showing(floor);
        let all: Vec<_> = (0..AT_ONCE)
            .map(|_| {
                let mut s = p.open(LAPTOP);
                writeln!(s, "{}", get("GET", "/")).unwrap();
                asked.recv_timeout(LONG).unwrap();
                s
            })
            .collect();
        let (said, _) = p.ask(get("GET", "/"));
        assert!(said["refused"].is_object(), "there is still room: {said}");
        drop(all);
        let start = Instant::now();
        // The connection is the same one, and nobody has said that it broke.
        while p.ask(get("GET", "/")).1 != "hello" {
            assert!(start.elapsed() < LONG / 2, "they are still held");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// The rulebook answers one after the other, writes all at once and gives up after two seconds. Without a socket, because macOS holds
    /// back some of it by itself, and each time another amount.
    #[test]
    fn a_slow_reader_does_not_hold_up_a_tool() {
        struct Tool(Arc<Mutex<usize>>);
        impl Read for Tool {
            fn read(&mut self, to: &mut [u8]) -> Io<usize> {
                *self.0.lock().unwrap() += to.len();
                to.fill(b'a');
                Ok(to.len())
            }
        }
        /// Takes nothing until it is told to.
        struct Stuck(Receiver<()>);
        impl Read for Stuck {
            fn read(&mut self, _: &mut [u8]) -> Io<usize> {
                Ok(0)
            }
        }
        impl Write for Stuck {
            fn write(&mut self, _: &[u8]) -> Io<usize> {
                let _ = self.0.recv_timeout(LONG * 2);
                Err(ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> Io<()> {
                Ok(())
            }
        }
        impl Stream for Stuck {
            fn finish(&mut self) -> Io<()> {
                Ok(())
            }
            fn limit(&mut self, _: Option<Duration>) -> Io<()> {
                Ok(())
            }
            fn gone(&mut self) -> bool {
                false
            }
        }
        let read = Arc::new(Mutex::new(0));
        let (go, wait) = channel();
        let from = BufReader::with_capacity(PIECE, Tool(read.clone()));
        std::thread::scope(|s| {
            s.spawn(|| {
                pass_on(
                    from,
                    Body::Of(64 << 20),
                    "head\n",
                    (&mut Stuck(wait), true),
                    || {},
                )
            });
            let start = Instant::now();
            while *read.lock().unwrap() < 1 << 20 {
                assert!(start.elapsed() < LONG, "{}", read.lock().unwrap());
                std::thread::sleep(Duration::from_millis(5));
            }
            // And not without an end.
            std::thread::sleep(Duration::from_millis(100));
            assert!(*read.lock().unwrap() < 2 << 20);
            go.send(()).unwrap();
        });
    }

    #[test]
    fn nothing_reaches_a_tool_that_does_not_run_or_may_not_be_asked() {
        let refused = |p: &Place, line: Value| {
            let (said, _) = p.ask(line);
            said["refused"]["code"]
                .as_str()
                .expect("a refusal")
                .to_owned()
        };
        let p = Place::showing(Floor(None));
        assert_eq!(refused(&p, get("GET", "/")), "unavailable");
        assert_eq!(refused(&Place::new(), get("GET", "/")), "unavailable");

        let (floor, asked) = says("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        let p = Place::showing(floor);
        for (line, code) in [
            (get("POST", "/close"), "malformed"),
            (get("GET", "/ HTTP/1.1\r\n\r\nPOST /close"), "malformed"),
            (get("GET\r\n", "/"), "malformed"),
            (get("GET", "/a%2Fb"), "malformed"),
            (get("GET", &format!("/{}", "a".repeat(PAGE))), "too_large"),
            (json!({ "page": {} }), "malformed"),
        ] {
            assert_eq!(refused(&p, line.clone()), code, "{:.80}", line.to_string());
        }
        // This Mac has joined another one, and the records there count now.
        p.records.runner.give_answers(false);
        assert_eq!(refused(&p, get("GET", "/")), "not_approved");
        p.records.runner.give_answers(true);
        p.removes_all();
        assert_eq!(refused(&p, get("GET", "/")), "not_approved");
        let long = get("GET", &"a".repeat(PAGE));
        assert_eq!(refused(&p, long), "not_approved");
        assert!(asked.try_recv().is_err(), "the tool has heard something");
    }
}
