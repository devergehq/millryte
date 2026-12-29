//! A change on a tool's page, asked for by another Mac: a call of kind `page`, parts 1, 3 and 5.
//!
//! The tool runs already, and one request to its page server is the change. Everything else is as for any call: its number is noted before,
//! it waits for the update lock, `started` is on the disk before the first byte goes to the tool, and **a number that is known is never said
//! to a tool again**.
//!
//! **What the page sends and what it is answered is in memory only**, never in a file, a log or a message. It can hold a sign-in or a
//! passphrase, and every agent on this Mac could read a file. `calls.db` has the line of the list and the status.

use super::calls::{steady, Became, No};
use super::check::{not_approved, Allowed, Approved, Change, Check, Code, Refused, What};
use super::list::Lists;
use super::pages::Page;
use super::serve::{Reader, Records, Share, HELD};
use serde_json::json;
use std::io::{ErrorKind, Read, Result as Io, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Instant;

/// What a status says about a change whose answer got lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Came {
    Done,
    /// Refused, and nothing was done.
    Refused,
    Unknown,
}

/// **Only these four are a refusal for sure.** All four tools say them before they touch the record. Any other status, `400` and `409` too, can
/// also come from a store that has written something by then.
pub fn came(status: u16) -> Came {
    match status {
        200..=299 => Came::Done,
        401 | 403 | 413 | 415 => Came::Refused,
        _ => Came::Unknown,
    }
}

/// What a change came to.
enum Made {
    /// The tool has answered. The body of that is still to come.
    Answered(String, Page),
    /// Nothing more is known than this, or it was made before.
    Known(String, Became),
    /// It was cut off on its way, and nobody reads an answer.
    Cut,
}

/// For tests.
fn step(at: &str) {
    crate::kill_here("page", at, || {});
}

impl<A: Approved + Sync> Records<A> {
    /// Answers one change. **It is made to its end whatever becomes of the stream.**
    pub(super) fn change(
        &self,
        mac: &str,
        line: Vec<u8>,
        (came, connection): (i64, u64),
        stream: &mut Reader,
    ) {
        let known = |number: &str, became| self.answer(mac, number, became);
        // One that is known can have been made, whatever is wrong with its line now.
        let change = match self.check().change(mac, &line) {
            Ok(change) => change,
            Err(r) => return self.refuse(mac, &line, stream, r),
        };
        let weight = line.len();
        drop(line);
        let answer = match self.make(mac, change, weight, came, stream) {
            Ok(Made::Cut) => return,
            Ok(Made::Known(number, became)) => known(&number, became),
            Ok(Made::Answered(number, page)) => {
                let status = page.status;
                let _open = self.pages.opened(connection, &page.tool);
                if !self.is_there(connection) {
                    return;
                }
                let said = json!({ "number": number, "state": "ended" });
                match page.pass_on(said, &mut **stream.get_mut(), false) {
                    Ok(()) => return,
                    // It was made, so this is no refusal.
                    Err(_) => known(&number, Became::Answered(status)),
                }
            }
            Err(r) => (json!({ "refused": r }), None),
        };
        self.send(mac, stream, answer);
    }

    /// A refusal means that the tool has got nothing.
    fn make(
        &self,
        mac: &str,
        change: Change,
        weight: usize,
        came: i64,
        stream: &mut Reader,
    ) -> Result<Made, Refused> {
        let number = change.number().to_string();
        // **Before anything else can refuse it.** It can have been made, and a refusal says that nothing was done.
        if let Err(no) = self.runner.calls.known_change(mac, &change) {
            return known(no);
        }
        let again = change.clone();
        let (call, _held) = match self.arrives(mac, change, weight, stream) {
            Ok(Some(it)) => it,
            Ok(None) => return Ok(Made::Cut),
            Err(No::Refused(r)) => {
                // While the body arrived, this Mac can have been removed, and the same number can have come over another stream.
                if self.macs.while_approved(mac, |_| ()).is_none() {
                    return Err(not_approved());
                }
                let now = self.runner.calls.known_change(mac, &again);
                return now.map_or_else(known, |()| Err(r));
            }
            Err(no) => return known(no),
        };
        step("arrived");
        // As for a command with files: it has its time to start from when they are there.
        let ready = if again.size() > 0 { steady() } else { came };
        let page = self
            .runner
            .change(&call, ready, |begins| self.ask_tool(&call, begins))?;
        Ok(match page {
            Some(page) => Made::Answered(number, page),
            None => Made::Known(number, Became::Unknown),
        })
    }

    fn check(&self) -> Check<'_, A> {
        Check {
            lists: Lists::built_in(),
            me: &self.me,
            macs: &self.macs,
        }
    }

    /// Reads the body and notes the number. `None` if the body was cut off.
    #[allow(clippy::type_complexity)]
    fn arrives<'a>(
        &'a self,
        mac: &'a str,
        change: Change,
        weight: usize,
        stream: &mut Reader,
    ) -> Result<Option<(Allowed, Share<'a>)>, No> {
        let refused = |code, why: &str| No::Refused(Refused::new(code, why));
        let check = self.check();
        check.may_come(mac, &change)?;
        // Before there is room for the body.
        let held = Share::of(&self.held, mac, weight + change.size(), HELD).ok_or_else(|| {
            let why =
                "The calls of this Mac that run there are too large together. Try again later";
            refused(Code::Unavailable, why)
        })?;
        let until = Instant::now() + self.pages.bodies;
        let mut body = vec![0; change.size()];
        let mut has = 0;
        while has < body.len() {
            match stream.read(&mut body[has..]) {
                Ok(n) if n > 0 => has += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                _ => return Ok(None),
            }
            // With each piece, or one that sends a byte now and then would hold its room for hours.
            if Instant::now() >= until {
                let why = "What this page sends took too long to arrive";
                return Err(refused(Code::Unavailable, why));
            }
        }
        let call = check.changed(mac, change, body, |a| self.runner.note(a))?;
        Ok(Some((call, held)))
    }

    /// `None` if it may have been done, and nobody knows. What came of it is written down before anybody hears of it.
    fn ask_tool(
        &self,
        call: &Allowed,
        begins: &dyn Fn() -> Result<(), Refused>,
    ) -> Result<Option<Page>, Refused> {
        let What::Page(asked, body, _) = call.what() else {
            return Err(Refused::new(Code::Malformed, "This is no change on a page"));
        };
        let (tool, at) = self.pages.connect(call.tool())?;
        let caller = self.check().still(call, begins)?;
        let head = asked.head(&at.host, &caller, Some(body.bytes().len()));
        // From here on it may have been done, whatever goes wrong.
        step("started");
        let until = Instant::now() + self.pages.answers;
        match say(tool, asked.method(), (head.as_bytes(), body.bytes()), until) {
            Ok(page) => {
                step("answered");
                self.runner.calls.answered(call, page.status);
                Ok(Some(page))
            }
            Err(_) => {
                self.runner.calls.lost_sight(call);
                Ok(None)
            }
        }
    }
}

/// As if it had asked.
fn known(no: No) -> Result<Made, Refused> {
    match no {
        No::Refused(r) => Err(r),
        No::Known(number, became) => Ok(Made::Known(number, became)),
    }
}

fn say(
    tool: Arc<TcpStream>,
    method: &str,
    (head, body): (&[u8], &[u8]),
    until: Instant,
) -> Io<Page> {
    // A tool can refuse it by its head, and close before it has taken the body. Then this fails, and
    // the answer can be there all the same. If there is none, nobody knows.
    let mut to = &*tool;
    let _ = to.write_all(head).and_then(|()| to.write_all(body));
    step("sent");
    Page::of(tool, method, Some(until))
}

#[cfg(test)]
mod tests {
    use super::super::check::Mac;
    use super::super::link::{Socket, Stream};
    use super::super::pages::{At, Site};
    use super::super::run::tests::{in_time, runner_in};
    use super::super::serve::tests::{number_of, say as command, LAPTOP, TOWER};
    use super::*;
    use crate::update::lock::Lock;
    use serde_json::Value;
    use std::io::{BufRead, BufReader};
    use std::net::{Ipv4Addr, TcpListener};
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    use std::sync::mpsc::{channel, Receiver};

    use std::time::Duration;

    const LONG: Duration = Duration::from_secs(20);
    const DONE: &str =
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\n\r\nhello";

    /// Not at the first look: a program that another test starts at this moment has a copy of the open file for an instant.
    fn gets(mut lock: Lock) -> bool {
        let end = Instant::now() + Duration::from_secs(5);
        while let Err(l) = lock.try_alone() {
            if Instant::now() > end {
                return false;
            }
            lock = l;
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    /// Whether it may sign off, and whether it was removed.
    struct Laptop(AtomicBool, AtomicBool);

    impl Approved for Laptop {
        fn while_approved<T>(&self, id: &str, f: impl FnOnce(&Mac) -> T) -> Option<T> {
            let mac = Mac {
                name: "Laptop".into(),
                sign_off: self.0.load(SeqCst),
            };
            (id == LAPTOP && !self.1.load(SeqCst)).then(|| f(&mac))
        }
    }

    /// The port of the tool. 0 if it does not run.
    struct Tool(u16);

    impl Site for Tool {
        fn at(&self, tool: &str) -> Result<At, Refused> {
            let no = || Refused::new(Code::Unavailable, format!("{tool} does not run there"));
            Ok(At {
                host: "floor.localhost:4777".into(),
                port: Some(self.0).filter(|p| *p != 0).ok_or_else(no)?,
            })
        }
    }

    /// A tool that makes each change that has arrived whole, and then does this. **What it has made comes out of the channel**, head and body.
    fn tool(says: impl Fn(&mut TcpStream) + Send + 'static) -> (u16, Receiver<(String, String)>) {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let (made, all) = channel();
        std::thread::spawn(move || {
            for c in l.incoming() {
                let mut c = c.unwrap();
                c.set_read_timeout(Some(LONG)).unwrap();
                let mut from = BufReader::new(c.try_clone().unwrap());
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") && from.read_line(&mut head).unwrap_or(0) > 0 {}
                let size = |l: &str| l.strip_prefix("Content-Length: ")?.parse().ok();
                let Some(size) = head.lines().find_map(size) else {
                    continue;
                };
                let mut body = vec![0; size];
                if from.read_exact(&mut body).is_err() {
                    continue;
                }
                // Not every test wants to know.
                let _ = made.send((head, String::from_utf8(body).unwrap()));
                says(&mut c);
            }
        });
        (port, all)
    }

    fn answers(text: &str) -> (u16, Receiver<(String, String)>) {
        let text = text.to_owned();
        tool(move |c| {
            let _ = c.write_all(text.as_bytes());
        })
    }

    fn records(dir: &Path, port: u16) -> Records<Laptop> {
        let site: Arc<dyn Site> = Arc::new(Tool(port));
        let laptop = Laptop(AtomicBool::new(false), AtomicBool::new(false));
        let all = Records::new(runner_in(dir), laptop, TOWER.into()).showing(Some(site));
        all.connected(1);
        all
    }

    struct Place {
        dir: tempfile::TempDir,
        records: Arc<Records<Laptop>>,
        _in_time: Arc<()>,
    }

    impl Place {
        fn new(port: u16) -> Place {
            let dir = tempfile::tempdir().unwrap();
            Place {
                records: Arc::new(records(dir.path(), port)),
                dir,
                _in_time: in_time(),
            }
        }

        fn open(&self) -> UnixStream {
            let (ours, theirs) = UnixStream::pair().unwrap();
            ours.set_read_timeout(Some(LONG)).unwrap();
            let records = self.records.clone();
            std::thread::spawn(move || records.serve(LAPTOP, 1, Box::new(Socket(theirs))));
            ours
        }

        /// What it answers to this line and what follows it.
        fn say(&self, line: &Value, body: &str) -> (Value, String) {
            answer_on(self.open(), line, body)
        }

        fn asks(&self, n: u32) -> Value {
            let ask = json!({ "ask": { "number": number_of(n), "age": 1, "wait": true } });
            self.say(&ask, "").0["answer"].clone()
        }

        fn noted(&self, n: u32) -> bool {
            let db = rusqlite::Connection::open(self.dir.path().join("home/calls.db")).unwrap();
            let one = "SELECT count(*) FROM calls WHERE number = ?1";
            let get = |r: &rusqlite::Row| r.get::<_, i64>(0);
            db.query_row(one, [number_of(n)], get).unwrap() == 1
        }

        fn until_noted(&self, n: u32) {
            until(|| self.noted(n));
        }

        fn removed(&self, yes: bool) {
            self.records.macs.1.store(yes, SeqCst);
        }

        fn refused(&self, line: &Value, body: &str) -> String {
            let (said, _) = self.say(line, body);
            let code = said["refused"]["code"].as_str();
            code.unwrap_or_else(|| panic!("{said}")).into()
        }
    }

    fn until(so: impl Fn() -> bool) {
        let start = Instant::now();
        while !so() {
            assert!(start.elapsed() < LONG);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn line_of(s: UnixStream) -> Value {
        let mut said = String::new();
        BufReader::new(Socket(s)).read_line(&mut said).unwrap();
        serde_json::from_str(&said).unwrap()
    }

    fn answer_on(mut s: UnixStream, line: &Value, body: &str) -> (Value, String) {
        // The other end can have refused it before it was all there.
        let _ = s.write_all(format!("{line}\n{body}").as_bytes());
        let mut from = BufReader::new(Socket(s));
        let mut line = String::new();
        from.read_line(&mut line).unwrap();
        let mut rest = String::new();
        from.read_to_string(&mut rest).unwrap();
        (serde_json::from_str(&line).unwrap_or_default(), rest)
    }

    fn change(n: u32, tool: &str, path: &str, body: &str) -> Value {
        json!({ "call": { "number": number_of(n), "kind": "page", "tool": tool, "method": "POST", "path": path,
            "headers": [["content-type", "application/json"], ["origin", "http://x"]], "start_within": 20,
            "files": [{ "name": "body", "size": body.len(), "modified": 0 }] } })
    }

    fn close(n: u32) -> Value {
        change(n, "floor", "/close", "{\"id\":7}")
    }
    const CLOSE: &str = "{\"id\":7}";

    /// A row of `calls.db`.
    fn row(dir: &Path, n: u32) -> (String, Option<String>, String, Option<i64>) {
        let db = rusqlite::Connection::open(dir.join("home/calls.db")).unwrap();
        let one = "SELECT command, sum, state, exit FROM calls WHERE number = ?1";
        let get = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?));
        db.query_row(one, [number_of(n)], get).unwrap()
    }

    #[test]
    fn a_change_is_made_once_however_often_it_comes() {
        let (port, made) = answers(DONE);
        let p = Place::new(port);
        let (said, body) = p.say(&close(1), CLOSE);
        assert_eq!(
            said,
            json!({ "answer": { "number": number_of(1), "state": "ended", "status": 200, "headers": [["Content-Type", "text/plain"]],
                "stdout": 5 } })
        );
        assert_eq!(body, "hello");
        let (head, body) = made.recv_timeout(LONG).unwrap();
        let begins = "POST /close HTTP/1.1\r\nHost: floor.localhost:4777\r\nOrigin: http://floor.localhost:4777\r\n\
             content-type: application/json\r\nContent-Length: 8\r\nMillryte-Caller: {";
        assert!(head.starts_with(begins), "{head}");
        let caller = head
            .lines()
            .find_map(|l| l.strip_prefix("Millryte-Caller: "));
        let caller: Value = serde_json::from_str(caller.unwrap()).unwrap();
        assert_eq!(
            (&caller["mac"], &caller["call"]),
            (&json!(LAPTOP), &json!(number_of(1)))
        );
        assert_eq!(body, CLOSE);

        // Again, and the question for it. Only that it was done is known by now.
        let known = json!({ "number": number_of(1), "state": "ended", "status": 200 });
        assert_eq!(
            p.say(&close(1), CLOSE),
            (json!({ "answer": known }), String::new())
        );
        assert_eq!(p.asks(1), known);
        assert_eq!(
            row(p.dir.path(), 1),
            ("POST /close".into(), None, "ended".into(), Some(200))
        );
        // Under its number nothing else was made.
        let other = change(1, "floor", "/reopen", CLOSE);
        assert_eq!(p.refused(&other, CLOSE), "malformed");
        assert_eq!(p.refused(&command(1, "echo a"), ""), "malformed");
        p.say(&command(2, "echo a"), "");
        assert_eq!(p.refused(&close(2), CLOSE), "malformed");
        assert!(made.try_recv().is_err(), "it was made again");
    }

    #[test]
    fn without_a_body_the_tool_hears_that_there_is_none() {
        let (port, made) = answers("HTTP/1.1 204 No Content\r\n\r\n");
        let p = Place::new(port);
        for (n, files) in [
            (1, json!([])),
            (2, json!([{ "name": "", "size": 0, "modified": 0 }])),
        ] {
            let mut line = close(n);
            line["call"]["files"] = files;
            assert_eq!(p.say(&line, "").0["answer"]["status"], 204);
            let (head, body) = made.recv_timeout(LONG).unwrap();
            assert!(
                head.contains("\r\nContent-Length: 0\r\n") && body.is_empty(),
                "{head}"
            );
        }
    }

    /// What a page sends can be the passphrase, and every agent on this Mac could read a file.
    #[test]
    fn nothing_of_what_was_said_is_in_a_file() {
        let (port, made) = answers(
            "HTTP/1.1 200 OK\r\nSet-Cookie: a=marked-word\r\nContent-Length: 11\r\n\r\nmarked-word",
        );
        let p = Place::new(port);
        let body = "{\"token\":\"marked-word\"}";
        let mut line = change(1, "floor", "/sign-in?a=marked-word", body);
        line["call"]["headers"] = json!([["cookie", "marked-word"], ["x-marked-word", "a"]]);
        let (said, rest) = p.say(&line, body);
        assert!(said.to_string().contains("a=marked-word") && rest == "marked-word");
        assert!(made.recv_timeout(LONG).unwrap().0.contains("marked-word"));
        // One of which nobody knows the end, and one that is refused.
        let (port, _made) = answers("marked-word");
        let q = Place::new(port);
        assert_eq!(q.say(&line, body).0["answer"]["state"], "unknown");
        line["call"]["path"] = json!("/marked-word");
        let (said, _) = q.say(&line, body);
        assert!(!said.to_string().contains("marked-word"), "{said}");

        fn files(at: &Path, all: &mut Vec<PathBuf>) {
            for f in std::fs::read_dir(at).unwrap() {
                let f = f.unwrap();
                match f.file_type().unwrap() {
                    t if t.is_dir() => files(&f.path(), all),
                    t if t.is_file() => all.push(f.path()),
                    _ => {}
                }
            }
        }
        for place in [&p, &q] {
            let mut all = vec![];
            files(place.dir.path(), &mut all);
            assert!(all.iter().any(|f| f.ends_with("calls.db")), "{all:?}");
            // A short passphrase could be guessed from a hash, and a folder is for the files of a command.
            let db = rusqlite::Connection::open(place.dir.path().join("home/calls.db")).unwrap();
            let kept = "SELECT count(*), count(sum), count(folder) FROM calls";
            let get = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?, r.get(2)?));
            assert_eq!(db.query_row(kept, [], get), Ok((1, 0, 0)));
            let folders = std::fs::read_dir(place.dir.path().join("home/calls"));
            assert_eq!(folders.map_or(0, |all| all.count()), 0);
            for f in all {
                let has = std::fs::read(&f).unwrap();
                let found = has.windows(11).any(|w| w == b"marked-word");
                assert!(!found, "{}", f.display());
            }
        }
    }

    /// The tool here has made the change before it answers, whatever it says then.
    #[test]
    fn a_tool_that_refuses_after_it_has_written_is_not_taken_at_its_word() {
        for (status, want) in [
            (200, Came::Done),
            (204, Came::Done),
            (400, Came::Unknown),
            (404, Came::Unknown),
            (408, Came::Unknown),
            (409, Came::Unknown),
            (422, Came::Unknown),
            (429, Came::Unknown),
            (307, Came::Unknown),
            (500, Came::Unknown),
            (503, Came::Unknown),
        ] {
            let (port, made) =
                answers(&format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\n\r\n"));
            let p = Place::new(port);
            // The page itself gets what the tool says.
            assert_eq!(p.say(&close(1), CLOSE).0["answer"]["status"], status);
            made.recv_timeout(LONG).expect("it was made");
            let asked = p.asks(1);
            assert_eq!(asked["status"], status);
            assert_eq!(
                came(asked["status"].as_u64().unwrap() as u16),
                want,
                "{status}"
            );
            p.say(&close(1), CLOSE);
            assert!(made.try_recv().is_err(), "{status}: it was made again");
        }
        // Said by all four tools before they touch the record.
        for status in [401, 403, 413, 415] {
            assert_eq!(came(status), Came::Refused, "{status}");
        }
    }

    #[test]
    fn a_change_that_did_not_arrive_whole_is_not_made_later_either() {
        let (port, made) = answers(DONE);
        let p = Place::new(port);
        p.records.runner.calls.whole_for_an_hour();
        let mut s = p.open();
        s.write_all(format!("{}\n{}", close(1), &CLOSE[..7]).as_bytes())
            .unwrap();
        s.shutdown(std::net::Shutdown::Write).unwrap();
        let mut all = vec![];
        Socket(s).read_to_end(&mut all).unwrap();
        assert_eq!(all, b"", "nobody reads an answer");
        assert_eq!(p.asks(1)["state"], "never");
        // It arrives all the same, after the question.
        assert_eq!(p.say(&close(1), CLOSE).0["answer"]["state"], "never");
        assert!(made.try_recv().is_err());
    }

    #[test]
    fn a_change_goes_on_when_the_connection_breaks_and_can_be_asked_for() {
        let (go, wait) = channel::<()>();
        let (port, made) = tool(move |c| {
            let _ = wait.recv_timeout(LONG);
            let _ = c.write_all(DONE.as_bytes());
        });
        let p = Place::new(port);
        let mut s = p.open();
        s.write_all(format!("{}\n{CLOSE}", close(1)).as_bytes())
            .unwrap();
        made.recv_timeout(LONG).unwrap();
        // No update begins while the tool has it.
        let lock = Lock::open(&p.records.runner.home).unwrap();
        let Err(lock) = lock.try_alone() else {
            panic!("an update can begin")
        };
        // And nothing of it is below `calls`, where the files of a command are.
        let folders = std::fs::read_dir(p.dir.path().join("home/calls"));
        assert_eq!(folders.map_or(0, |all| all.count()), 0);
        // The same one a second time, while the first is with the tool.
        assert_eq!(p.say(&close(1), CLOSE).0["answer"]["state"], "running");
        let stop = json!({ "stop": { "number": number_of(1), "age": 1 } });
        assert_eq!(p.say(&stop, "").0, json!({ "stopped": false }));
        drop(s);
        p.records.broke(1);
        p.records.connected(1);
        go.send(()).unwrap();
        let known = json!({ "number": number_of(1), "state": "ended", "status": 200 });
        assert_eq!(p.asks(1), known);
        assert!(made.try_recv().is_err());
        assert!(gets(lock));
    }

    /// Of those that run, one Mac may have 50.
    #[test]
    fn a_change_that_is_over_takes_no_place() {
        let (port, _made) = answers(DONE);
        let p = Place::new(port);
        for n in 1..=60 {
            assert_eq!(p.say(&close(n), CLOSE).1, "hello", "{n}");
        }
    }

    #[test]
    fn an_answer_that_cannot_be_read_means_that_nobody_knows() {
        for bad in [
            "",
            "hello",
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nA: b\nC: d\r\n\r\n",
            // Without a length, and with two.
            "HTTP/1.1 200 OK\r\n\r\nhello",
            "HTTP/1.1 403 Forbidden\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        ] {
            let (port, made) = answers(bad);
            let p = Place::new(port);
            let known = json!({ "answer": { "number": number_of(1), "state": "unknown" } });
            for _ in 0..2 {
                assert_eq!(
                    p.say(&close(1), CLOSE),
                    (known.clone(), String::new()),
                    "{bad:?}"
                );
            }
            assert_eq!(p.asks(1)["state"], "unknown");
            made.recv_timeout(LONG).unwrap();
            assert!(made.try_recv().is_err(), "{bad:?}: it was made again");
        }
    }

    #[test]
    fn a_tool_that_does_not_run_gets_nothing_later_either() {
        let p = Place::new(0);
        let (said, _) = p.say(&close(1), CLOSE);
        let why = "floor does not run there. Nothing was done.";
        assert_eq!(
            said,
            json!({ "refused": { "code": "unavailable", "text": why } })
        );
        assert_eq!(p.asks(1)["state"], "never");
        // Nobody is at its port.
        let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let p = Place::new(port);
        assert_eq!(p.refused(&close(1), CLOSE), "unavailable");
        assert_eq!(p.asks(1)["state"], "never");
    }

    /// The other Mac checks nothing here. So it is this one that refuses.
    #[test]
    fn a_decision_needs_a_mac_that_may_sign_off() {
        let (port, made) = answers(DONE);
        let p = Place::new(port);
        let confirm = |n| change(n, "drafting-desk", "/api/sessions/a/confirm", "{}");
        let (said, _) = p.say(&confirm(1), "{}");
        let why = "Laptop may not sign off. You can allow that in Millryte on the Mac with the records. Nothing was done.";
        assert_eq!(
            said,
            json!({ "refused": { "code": "sign_off", "text": why } })
        );
        let message = |n, body: &str| change(n, "drafting-desk", "/api/sessions/a/messages", body);
        let stands = "{\"stands\":true}";
        assert_eq!(p.refused(&message(2, stands), stands), "sign_off");
        assert_eq!(
            p.refused(&change(3, "floor", "/new", ""), ""),
            "not_allowed"
        );
        assert!(made.try_recv().is_err(), "the tool has heard something");
        assert_eq!(p.say(&message(4, "{}"), "{}").1, "hello");
        made.recv_timeout(LONG).unwrap();

        p.records.macs.0.store(true, SeqCst);
        assert_eq!(p.say(&confirm(5), "{}").1, "hello");
        assert!(made
            .recv_timeout(LONG)
            .unwrap()
            .0
            .contains("\"sign_off\":true"));
        assert_eq!(p.say(&message(6, stands), stands).1, "hello");
        made.recv_timeout(LONG).unwrap();
        // Switched off while the page is open: the next click.
        p.records.macs.0.store(false, SeqCst);
        assert_eq!(p.refused(&confirm(7), "{}"), "sign_off");
        // Before its body is here.
        assert_eq!(p.refused(&confirm(8), ""), "sign_off");
        assert!(made.try_recv().is_err());
    }

    /// "Nothing was done" would not be true.
    #[test]
    fn a_number_that_is_known_gets_its_answer_before_anything_can_refuse_it() {
        let (port, made) = answers(DONE);
        let p = Place::new(port);
        let confirm = |n| change(n, "drafting-desk", "/api/sessions/a/confirm", "{}");
        let known =
            |n| json!({ "answer": { "number": number_of(n), "state": "ended", "status": 200 } });
        p.records.macs.0.store(true, SeqCst);
        // Its line is here. Its body comes when it was made over another stream already.
        let mut late = p.open();
        writeln!(late, "{}", confirm(1)).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(p.say(&confirm(1), "{}").1, "hello");
        made.recv_timeout(LONG).unwrap();
        // Nobody waits for the body of one that is known.
        assert_eq!(p.say(&confirm(1), "").0, known(1));

        p.records.macs.0.store(false, SeqCst);
        assert_eq!(p.say(&confirm(1), "{}").0, known(1));
        late.write_all(b"{}").unwrap();
        assert_eq!(line_of(late), known(1));

        // Whatever is wrong with its line.
        let mut wrong = vec![change(1, "floor", "/new", ""), confirm(1), confirm(1)];
        wrong[1]["call"]["files"][0]["size"] = json!((4 << 20) + 1);
        wrong[2]["call"]["path"] = json!("x".repeat(100_000));
        for line in wrong {
            assert_eq!(p.say(&line, "").0, known(1));
        }

        until(|| p.records.held.lock().unwrap().get(LAPTOP).is_none());
        let _all = Share::of(&p.records.held, LAPTOP, HELD, HELD).unwrap();
        assert_eq!(p.say(&confirm(1), "{}").0, known(1));
        assert_eq!(p.refused(&close(2), CLOSE), "unavailable");
        assert!(made.try_recv().is_err());
    }

    /// Its body took too long, and the same number was made over another stream meanwhile.
    #[test]
    fn a_mac_that_is_removed_while_a_body_arrives_hears_nothing_of_the_change() {
        let (port, made) = answers(DONE);
        let mut p = Place::new(port);
        let pages = &mut Arc::get_mut(&mut p.records).unwrap().pages;
        pages.bodies = Duration::from_secs(2);
        for (n, removed) in [(1, false), (2, true)] {
            let mut late = p.open();
            write!(late, "{}\n{{", close(n)).unwrap();
            until(|| p.records.held.lock().unwrap().contains_key(LAPTOP));
            assert_eq!(p.say(&close(n), CLOSE).1, "hello");
            made.recv_timeout(LONG).unwrap();
            std::thread::sleep(Duration::from_millis(2100));
            p.removed(removed);
            late.write_all(b"\"").unwrap();
            let said = line_of(late);
            if removed {
                assert_eq!(said["refused"]["code"], "not_approved", "{said}");
            } else {
                assert_eq!(said["answer"]["status"], 200, "{said}");
            }
        }
        assert!(made.try_recv().is_err());
    }

    #[test]
    fn a_right_that_goes_while_a_sign_off_waits_stops_it() {
        let (port, made) = answers(DONE);
        let p = Place::new(port);
        p.records.macs.0.store(true, SeqCst);
        let lock = Lock::open(&p.records.runner.home).unwrap();
        let alone = lock.try_alone().unwrap();
        let waits = p.open();
        std::thread::scope(|s| {
            let confirm = change(1, "drafting-desk", "/api/sessions/a/confirm", "{}");
            let answer = s.spawn(move || answer_on(waits, &confirm, "{}"));
            p.until_noted(1);
            p.records.macs.0.store(false, SeqCst);
            // One that comes now does not even wait.
            let stands = "{\"stands\":true}";
            let path = "/api/sessions/a/messages";
            let mut late = change(2, "drafting-desk", path, stands);
            late["call"]["start_within"] = json!(0);
            assert_eq!(p.refused(&late, stands), "sign_off");
            drop(alone);
            let said = answer.join().unwrap().0;
            assert_eq!(said["refused"]["code"], "sign_off", "{said}");
        });
        assert_eq!(p.asks(1)["state"], "never");
        assert!(made.try_recv().is_err(), "the tool has heard something");
    }

    /// A message is free, and it is no approval. The tool keeps with it whether its Mac may sign off.
    #[test]
    fn a_message_that_waits_has_the_right_of_the_moment_when_it_begins() {
        let (port, made) = answers(DONE);
        let p = Place::new(port);
        p.records.macs.0.store(true, SeqCst);
        let lock = Lock::open(&p.records.runner.home).unwrap();
        let alone = lock.try_alone().unwrap();
        let waits = p.open();
        std::thread::scope(|s| {
            let message = change(1, "drafting-desk", "/api/sessions/a/messages", "{}");
            let answer = s.spawn(move || answer_on(waits, &message, "{}"));
            p.until_noted(1);
            p.records.macs.0.store(false, SeqCst);
            drop(alone);
            assert_eq!(answer.join().unwrap().1, "hello");
        });
        let head = made.recv_timeout(LONG).unwrap().0;
        assert!(head.contains("\"sign_off\":false"), "{head}");
        assert!(!head.contains("\"sign_off\":true"), "{head}");
    }

    /// The same for a command: it was noted before the right went, and starts after that.
    #[test]
    fn a_command_that_waits_has_the_right_of_the_moment_when_it_starts() {
        let p = Place::new(0);
        p.records.macs.0.store(true, SeqCst);
        let lock = Lock::open(&p.records.runner.home).unwrap();
        let alone = lock.try_alone().unwrap();
        let waits = p.open();
        std::thread::scope(|s| {
            let says = command(1, "echo $MILLRYTE_CALLER");
            let answer = s.spawn(move || answer_on(waits, &says, ""));
            p.until_noted(1);
            p.records.macs.0.store(false, SeqCst);
            drop(alone);
            let (line, out) = answer.join().unwrap();
            let caller: Value =
                serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {line} {out}"));
            assert_eq!(caller["sign_off"], false);
            // And nothing else has changed.
            let named = (&caller["session"], &caller["call"], &caller["mac"]);
            assert_eq!(named, (&json!("a"), &json!(number_of(1)), &json!(LAPTOP)));
        });
    }

    /// At each of the three looks: with its line, once its body is here, and when it begins.
    #[test]
    fn a_mac_that_was_removed_changes_nothing() {
        let (port, made) = answers(DONE);
        let p = Place::new(port);
        assert_eq!(p.say(&close(1), CLOSE).1, "hello");
        made.recv_timeout(LONG).unwrap();
        // It does not even hear what became of its own, and nobody waits for the body.
        p.removed(true);
        for n in [1, 2] {
            assert_eq!(p.refused(&close(n), ""), "not_approved");
        }
        p.removed(false);

        let mut s = p.open();
        writeln!(s, "{}", close(3)).unwrap();
        until(|| p.records.held.lock().unwrap().contains_key(LAPTOP));
        p.removed(true);
        s.write_all(CLOSE.as_bytes()).unwrap();
        assert_eq!(line_of(s)["refused"]["code"], "not_approved");
        assert!(!p.noted(3));
        p.removed(false);

        let lock = Lock::open(&p.records.runner.home).unwrap();
        let alone = lock.try_alone().unwrap();
        let mut s = p.open();
        write!(s, "{}\n{CLOSE}", close(4)).unwrap();
        p.until_noted(4);
        p.removed(true);
        drop(alone);
        assert_eq!(line_of(s)["refused"]["code"], "not_approved");
        p.removed(false);
        assert_eq!(p.asks(4)["state"], "never");
        assert!(made.try_recv().is_err(), "the tool has heard something");
    }

    #[test]
    fn a_connection_that_breaks_gets_no_more_of_the_answer() {
        let (go, wait) = channel::<()>();
        let (port, made) = tool(move |c| {
            let _ = wait.recv_timeout(LONG);
            let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhe");
            // The rest never comes.
            let _ = wait.recv_timeout(LONG * 2);
        });
        let p = Place::new(port);
        let begins = |n| {
            let mut s = p.open();
            write!(s, "{}\n{CLOSE}", close(n)).unwrap();
            made.recv_timeout(LONG).unwrap();
            s
        };
        // Before the tool has answered.
        let mut s = begins(1);
        p.records.broke(1);
        go.send(()).unwrap();
        let mut said = String::new();
        s.read_to_string(&mut said).unwrap();
        assert_eq!(said, "");
        go.send(()).unwrap();
        p.records.connected(1);

        // And in the middle of it. If the tool were still waited for, this would take too long.
        let mut s = begins(2);
        go.send(()).unwrap();
        let mut some = vec![];
        while !some.ends_with(b"\nhe") {
            let mut one = [0];
            s.read_exact(&mut one).unwrap();
            some.push(one[0]);
        }
        p.records.broke(1);
        s.read_to_string(&mut said).unwrap();
        assert_eq!(said, "");
        p.records.connected(1);
        for n in [1, 2] {
            assert_eq!(p.asks(n)["status"], 200);
        }
        drop(go);
    }

    /// It can still be at work on the change.
    #[test]
    fn a_tool_finishes_its_answer_to_a_change_although_the_browser_has_left() {
        let (left, wait) = channel::<()>();
        let (tell, finished) = channel();
        let (port, _made) = tool(move |c| {
            let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhe");
            let _ = wait.recv_timeout(LONG);
            // Closed, this would end at once. For a page that is only read, it is within a second.
            c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let open = c
                .read(&mut [0])
                .is_err_and(|e| e.kind() == ErrorKind::WouldBlock);
            let _ = tell.send(open && c.write_all(b"llo").is_ok());
        });
        let p = Place::new(port);
        let mut s = p.open();
        write!(s, "{}\n{CLOSE}", close(1)).unwrap();
        let mut some = vec![];
        while !some.ends_with(b"\nhe") {
            let mut one = [0];
            s.read_exact(&mut one).unwrap();
            some.push(one[0]);
        }
        drop(s);
        left.send(()).unwrap();
        assert!(finished.recv_timeout(LONG).unwrap(), "it was closed");
        assert_eq!(p.asks(1)["status"], 200);
    }

    #[test]
    fn a_body_has_a_time_of_its_own_and_not_more() {
        let (port, made) = answers(DONE);
        let mut p = Place::new(port);
        let pages = &mut Arc::get_mut(&mut p.records).unwrap().pages;
        assert_eq!(pages.bodies, Duration::from_secs(120));
        pages.bodies = Duration::from_secs(3);
        // Its time to start counts from when the body is there.
        let mut line = close(1);
        line["call"]["start_within"] = json!(1);
        let mut s = p.open();
        writeln!(s, "{line}").unwrap();
        std::thread::sleep(Duration::from_millis(1200));
        s.write_all(CLOSE.as_bytes()).unwrap();
        assert_eq!(line_of(s)["answer"]["status"], 200);
        made.recv_timeout(LONG).unwrap();

        // Byte by byte, and nobody waits for all of them.
        let why = "What this page sends took too long to arrive. Nothing was done.";
        let late = json!({ "refused": { "code": "unavailable", "text": why } });
        let line = change(2, "floor", "/close", &"x".repeat(200));
        let mut s = p.open();
        writeln!(s, "{line}").unwrap();
        let mut slow = s.try_clone().unwrap();
        std::thread::spawn(move || {
            for _ in 0..100 {
                std::thread::sleep(Duration::from_millis(100));
                if slow.write_all(b"x").is_err() {
                    return;
                }
            }
            let _ = slow.shutdown(std::net::Shutdown::Write);
        });
        assert_eq!(line_of(s), late);
        assert!(made.try_recv().is_err());
    }

    #[test]
    fn a_tool_that_stays_silent_is_not_waited_for_without_end() {
        let (go, wait) = channel::<()>();
        let (port, made) = tool(move |_| {
            let _ = wait.recv_timeout(LONG * 2);
        });
        let mut p = Place::new(port);
        let pages = &mut Arc::get_mut(&mut p.records).unwrap().pages;
        assert_eq!(pages.answers, Duration::from_secs(120));
        pages.answers = Duration::from_millis(100);
        let known = json!({ "answer": { "number": number_of(1), "state": "unknown" } });
        assert_eq!(p.say(&close(1), CLOSE).0, known);
        made.recv_timeout(LONG).unwrap();
        // And an update does not wait for it.
        let lock = Lock::open(&p.records.runner.home).unwrap();
        assert!(gets(lock));
        assert_eq!(p.say(&close(1), CLOSE).0, known);
        drop(go);
        assert!(made.try_recv().is_err());
    }

    #[test]
    fn a_change_waits_for_an_update_and_not_after_a_stop() {
        let (port, made) = answers(DONE);
        let p = Place::new(port);
        let lock = Lock::open(&p.records.runner.home).unwrap();
        let alone = lock.try_alone().unwrap();
        let mut short = close(1);
        short["call"]["start_within"] = json!(0);
        assert_eq!(p.refused(&short, CLOSE), "updating");

        let waits = p.open();
        std::thread::scope(|s| {
            let answer = s.spawn(|| answer_on(waits, &close(2), CLOSE));
            let ask = json!({ "ask": { "number": number_of(2), "age": null } });
            // Asked for too early, its number would be noted, and it would never be made.
            p.until_noted(2);
            assert_eq!(p.say(&ask, "").0["answer"]["state"], "running");
            let stop = json!({ "stop": { "number": number_of(2), "age": null } });
            p.say(&stop, "");
            assert_eq!(answer.join().unwrap().0["refused"]["code"], "unavailable");
        });
        assert_eq!(p.asks(2)["state"], "never");
        drop(alone);
        assert!(made.try_recv().is_err());
        assert_eq!(p.say(&close(3), CLOSE).1, "hello");
    }

    #[test]
    fn a_stop_just_before_the_first_byte_is_heard() {
        let p = Place::new(0);
        let all = &p.records;
        let check = Check {
            lists: Lists::built_in(),
            me: TOWER,
            macs: &all.macs,
        };
        let change = check
            .change(LAPTOP, close(1).to_string().as_bytes())
            .unwrap();
        let noted = check.changed(LAPTOP, change, CLOSE.into(), |a| all.runner.note(a));
        let call = noted.unwrap_or_else(|_: No| panic!("it was not noted"));
        let begun = all.runner.change(&call, steady(), |begins| {
            all.runner.stop(LAPTOP, call.number(), "");
            begins()
        });
        assert_eq!(begun.unwrap_err().code, Code::Unavailable);
        assert_eq!(p.asks(1)["state"], "never");
    }

    #[test]
    fn a_body_has_its_limits_before_there_is_room_for_it() {
        let (port, made) = answers(DONE);
        let p = Place::new(port);
        let of = |n, size: u64| {
            let mut line = close(n);
            line["call"]["files"][0]["size"] = json!(size);
            line
        };
        for size in [(4 << 20) + 1, u64::MAX] {
            assert_eq!(p.refused(&of(1, size), ""), "too_large");
        }
        let held = &p.records.held;
        let others = Share::of(held, LAPTOP, HELD - 1000, HELD).unwrap();
        assert_eq!(p.refused(&of(1, 2000), ""), "unavailable");
        drop(others);
        assert!(made.try_recv().is_err());
        let body = " ".repeat(4 << 20);
        assert_eq!(p.say(&of(1, 4 << 20), &body).1, "hello");
        assert_eq!(made.recv_timeout(LONG).unwrap().1.len(), 4 << 20);
    }

    /// Not a test by itself: the next one starts it, and it kills itself.
    #[test]
    #[ignore = "started by another test"]
    fn the_app() {
        let (Some(dir), Ok(port)) = (
            std::env::var_os("MILLRYTE_TEST_PLACE"),
            std::env::var("MILLRYTE_TEST_PORT"),
        ) else {
            return;
        };
        let all = records(Path::new(&dir), port.parse().unwrap());
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        write!(ours, "{}\n{CLOSE}", close(1)).unwrap();
        all.serve(LAPTOP, 1, Box::new(Socket(theirs)) as Box<dyn Stream>);
    }

    #[test]
    fn killed_at_any_step_a_change_is_made_once_at_most_and_never_again() {
        let _in_time = in_time();
        for (step, times, state) in [
            ("arrived", 0, "never"),
            ("started", 0, "unknown"),
            ("sent", 1, "unknown"),
            ("answered", 1, "unknown"),
        ] {
            let (port, made) = answers(DONE);
            let dir = tempfile::tempdir().unwrap();
            let ended = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "across::change::tests::the_app"])
                .env("MILLRYTE_TEST_PLACE", dir.path())
                .env("MILLRYTE_TEST_PORT", port.to_string())
                .env("MILLRYTE_TEST_KILL", format!("page:{step}"))
                .env("MILLRYTE_TEST_KILLED", dir.path().join("killed"))
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(
                !ended.success() && dir.path().join("killed").exists(),
                "{step}"
            );
            if times == 1 {
                made.recv_timeout(LONG).expect(step);
            }
            let p = Place {
                records: Arc::new(records(dir.path(), port)),
                dir,
                _in_time: in_time(),
            };
            assert_eq!(p.asks(1)["state"], state, "{step}");
            assert_eq!(
                p.say(&close(1), CLOSE).0["answer"]["state"],
                state,
                "{step}"
            );
            assert!(made.try_recv().is_err(), "{step}: it was made again");
        }
    }
}
