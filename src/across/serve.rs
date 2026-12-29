//! The Mac with the records answers a stream of another Mac: parts 1, 5 and 8.
//!
//! The link calls [`Records::serve`] on a thread of its own for each stream, with the key that the connection has proved.

use super::calls::{steady, Became, No, Output};
use super::check::{
    self, is_number, not_approved, Allowed, Approved, Check, Code, Incoming, Line, Refused, LINE,
};
use super::link::{Answers, Stream};
use super::list::Lists;
use super::out::{self, Went, Wrong};
use super::pages::{Pages, Site};
use super::run::Runner;
use super::sign_in::{self, Secret};
use serde::Deserialize;
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A command that waits is ended when nobody has asked for it for so long after a break, in milliseconds.
const ALONE: i64 = 120_000;
/// So much of a line any stream may bring. Nearly every line ends before that.
const SHORT: usize = 64 << 10;
/// How many streams of one Mac may bring more at once. Otherwise all that it can have would hold half a gigabyte here.
const LARGE: usize = 8;
/// What one call may take here once it is read, and all calls of one Mac that run. A line of small parts takes a hundred times its size.
const READ: usize = 4 * LINE;
pub(super) const HELD: usize = 32 * LINE;
/// Until the end of a call, whenever that is.
const TO_THE_END: Duration = Duration::from_secs(365 * 24 * 3600);

pub struct Records<A> {
    pub runner: Arc<Runner>,
    pub macs: A,
    /// The id of this Mac, from `mac.json`.
    pub me: String,
    listeners: Mutex<Listeners>,
    /// Streams with a long line, by their Mac.
    large: Mutex<BTreeMap<String, usize>>,
    /// Bytes that calls take, by their Mac.
    pub(super) held: Mutex<BTreeMap<String, usize>>,
    pub(super) pages: Pages,
}

/// All files of a command have to be there after so long: a quarter of an hour, in which 64 MB arrive at 0.6 Mbit/s. **It is not what ends one
/// that stands still:** the link gives up on a read after 30 seconds. It is for a Mac that sends one byte now and then, and holds room here.
const FILES: Duration = Duration::from_secs(15 * 60);

/// How long one read or write may take on the link.
const LINK: Duration = Duration::from_secs(30);

/// Reads no longer than until then. The limit of the link starts anew with each read, and an agent would be gone before this Mac says no.
struct InTime<'a> {
    from: &'a mut Reader,
    until: i64,
}

impl Read for InTime<'_> {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        if self.from.buffer().is_empty() {
            let left = (self.until - steady()).max(1) as u64;
            let left = Duration::from_millis(left).min(LINK);
            let _ = self.from.get_mut().limit(Some(left));
        }
        self.from.read(to)
    }
}

impl Drop for InTime<'_> {
    fn drop(&mut self) {
        let _ = self.from.get_mut().limit(Some(LINK));
    }
}

fn too_slow_for_an_agent() -> Refused {
    let why = "The pictures took too long to arrive, so the tool was not started. In the shell, `drafting-desk figure add --png=<file>` has more time for each";
    Refused::new(Code::Updating, why)
}

/// A stream, with what was read from it and not looked at yet: files, or the body of a page, come right behind the line. So **nobody reads
/// the stream itself any more**. What is written goes to it.
pub(super) type Reader = BufReader<Box<dyn Stream>>;

/// So much of what one Mac may have here at once: places for a long line, or bytes. Given back when it is dropped, at the end of the call.
pub(super) struct Share<'a> {
    of_all: &'a Mutex<BTreeMap<String, usize>>,
    mac: &'a str,
    n: usize,
}

impl<'a> Share<'a> {
    pub(super) fn of(
        of_all: &'a Mutex<BTreeMap<String, usize>>,
        mac: &'a str,
        n: usize,
        most: usize,
    ) -> Option<Share<'a>> {
        let mut now = of_all.lock().unwrap();
        let has = now.get(mac).copied().unwrap_or_default();
        (has + n <= most).then(|| {
            now.insert(mac.into(), has + n);
            Share { of_all, mac, n }
        })
    }
}

impl Drop for Share<'_> {
    fn drop(&mut self) {
        let mut now = self.of_all.lock().unwrap();
        if let Some(has) = now.get_mut(self.mac) {
            *has -= self.n;
            if *has == 0 {
                now.remove(self.mac);
            }
        }
    }
}

/// Who still hears the end of a call. A stream does until its connection breaks, and nothing says so to the thread that waits here. So the
/// link says which connections there are. After a break only a new `ask` counts as somebody listening again: the other Mac can be back
/// without the agent's program.
#[derive(Default)]
struct Listeners {
    connections: BTreeSet<u64>,
    /// The calls that run, and those that somebody asks for.
    calls: BTreeMap<(String, String), Heard>,
}

#[derive(Default)]
struct Heard {
    /// The connections with a stream that listens.
    by: BTreeSet<u64>,
    /// Since when there is none, by [`steady`].
    alone: Option<i64>,
    /// The call itself is here, and takes this out at its end.
    runs: bool,
}

impl Listeners {
    fn listens(&mut self, call: &(String, String), connection: u64) {
        let there = self.connections.contains(&connection);
        // Also before the call itself is here: an `ask` can come between its number and that.
        let heard = self.calls.entry(call.clone()).or_default();
        if there {
            heard.by.insert(connection);
            heard.alone = None;
        } else if heard.by.is_empty() {
            heard.alone.get_or_insert_with(steady);
        }
    }

    fn runs(&mut self, call: &(String, String), connection: u64) {
        self.listens(call, connection);
        self.calls.entry(call.clone()).or_default().runs = true;
    }

    /// An `ask` has its answer, and the call is not running.
    fn asked(&mut self, call: &(String, String)) {
        if self.calls.get(call).is_some_and(|heard| !heard.runs) {
            self.calls.remove(call);
        }
    }

    fn broke(&mut self, connection: u64) {
        self.connections.remove(&connection);
        for heard in self.calls.values_mut() {
            if heard.by.remove(&connection) && heard.by.is_empty() {
                heard.alone = Some(steady());
            }
        }
    }
}

#[derive(Deserialize)]
struct Ask {
    number: String,
    age: Option<u64>,
    #[serde(default)]
    wait: bool,
}

#[derive(Deserialize)]
struct Got {
    number: String,
    /// `false` if whoever read it stopped before its end.
    #[serde(default = "whole")]
    all: bool,
}

fn whole() -> bool {
    true
}

/// A line, and what follows it: both outputs of the kept answer to this number, of so many bytes.
type Answer = (Value, Option<(String, (i64, i64))>);

impl<A: Approved + Sync> Records<A> {
    pub fn new(runner: impl Into<Arc<Runner>>, macs: A, me: String) -> Records<A> {
        Records {
            runner: runner.into(),
            macs,
            me,
            listeners: Mutex::default(),
            large: Mutex::default(),
            held: Mutex::default(),
            pages: Pages::default(),
        }
    }

    /// With the pages of these tools. Without them, every `page` is refused.
    pub fn showing(mut self, site: Option<Arc<dyn Site>>) -> Records<A> {
        self.pages.site = site;
        self
    }

    /// This connection has not ended yet.
    pub(super) fn is_there(&self, connection: u64) -> bool {
        self.listeners().connections.contains(&connection)
    }

    /// Answers one stream of this connection, of which nothing was read yet. **A call runs to its end whatever becomes of the stream.**
    pub fn serve(&self, mac: &str, connection: u64, stream: Box<dyn Stream>) {
        let came = steady();
        let mut line = vec![];
        let mut stream: Reader = BufReader::new(stream);
        let mut some = |most: usize| {
            let mut some = stream.by_ref().take(most as u64);
            some.read_until(b'\n', &mut line)?;
            Ok::<_, std::io::Error>(line.len() == SHORT && !line.ends_with(b"\n"))
        };
        let Ok(long) = some(SHORT) else { return };
        let place = if long {
            Share::of(&self.large, mac, 1, LARGE)
        } else {
            None
        };
        // One more than it may be, to see that it is longer.
        if place.is_some() && some(LINE + 2 - SHORT).is_err() || line.is_empty() {
            return;
        }
        let whole = line.pop_if(|b| *b == b'\n').is_some();
        let refused = |r: Refused| (json!({ "refused": r }), None);
        if long && place.is_none() {
            // Its number was not read, so nobody knows here if it ran before.
            let text = "Too many long calls of this Mac are there at the moment, so this one was not taken now. If it was sent before, `millryte call <number>` says what became of it. If not, try again later.";
            let no = Refused {
                code: Code::Unavailable,
                text: text.into(),
            };
            return self.send(mac, &mut stream, refused(no));
        }
        if !whole && line.len() <= LINE {
            // Cut off on its way. Nobody reads an answer.
            return;
        }
        if !self.runner.gives_answers() {
            // Also over a connection from before. What is left in the store is on its way out.
            let why = "That Mac does not keep the records any more";
            let no = refused(Refused::new(Code::NotApproved, why));
            return self.send(mac, &mut stream, no);
        }
        // Only its kind is looked at here. The check reads a call itself.
        let said = match check::kind(&line) {
            Some(kind) if kind == "page" => {
                return self.page(mac, connection, line, stream.get_mut().as_mut())
            }
            // Its answer signs in whoever has it, so it goes a way of its own.
            Some(kind) if kind == "sign_in" => return self.sign_in(mac, line, &mut stream),
            Some(kind) if kind != "call" => self.other(mac, &kind, line, connection),
            // Before anything else sees it: what it says and what follows it can hold a sign-in, and is written into no file.
            _ if check::changes_a_page(&line) => {
                return self.change(mac, line, (came, connection), &mut stream)
            }
            _ => return self.call(mac, line, (came, connection), &mut stream),
        };
        self.send(mac, &mut stream, said.unwrap_or_else(refused));
    }

    pub(super) fn send(&self, mac: &str, stream: &mut Reader, answer: Answer) {
        self.send_with(mac, stream, answer, &[]);
    }

    /// With the files of an export behind the outputs. **If they do not all arrive, they are gone**, and whoever asks hears that.
    fn send_with(&self, mac: &str, stream: &mut Reader, (line, rest): Answer, files: &[Went]) {
        let to = stream.get_mut();
        let mut write = || {
            to.write_all(format!("{line}\n").as_bytes())?;
            if let Some((number, sizes)) = &rest {
                self.pass_on(mac, number, *sizes, to)?;
            }
            out::send(files, to)?;
            to.finish()
        };
        // The other Mac asks again by the number if this does not arrive.
        let _ = write();
    }

    /// Piece by piece from the store, so that many who ask for one large answer and read it slowly take little room here. An error if it is
    /// not all there any more. Then the stream is not finished, and the other Mac sees that something is missing and asks again.
    fn pass_on(
        &self,
        mac: &str,
        number: &str,
        sizes: (i64, i64),
        to: &mut impl Write,
    ) -> std::io::Result<()> {
        for (out, mut bytes) in [sizes.0, sizes.1].into_iter().enumerate() {
            let mut n = 0;
            while bytes > 0 {
                let piece = self.runner.calls.piece(mac, number, out as i64, n);
                let piece = piece.map_err(std::io::Error::other)?;
                // This Mac can join another one meanwhile.
                let piece = piece.filter(|_| self.runner.gives_answers());
                let piece = piece.ok_or(std::io::ErrorKind::NotFound)?;
                to.write_all(&piece)?;
                (n, bytes) = (n + 1, bytes - piece.len() as i64);
            }
        }
        Ok(())
    }

    /// With `confirm` if the other Mac is to say that this one has arrived, however small it is. It always does so for some: part 8.
    pub(super) fn answer(&self, mac: &str, number: &str, became: Became) -> Answer {
        let done = matches!(&became, Became::Ended(e) if e.exit == 0);
        let (mut line, rest) = answer(number, became);
        let about = self.runner.calls.about(mac, number);
        let (folder, tool, name) = about.unwrap_or_default();
        if rest.is_some() {
            // Paths in it are of this Mac. The joined one puts its own in their place.
            let at = folder.map(|name| self.runner.folders.path(&name));
            line["answer"]["folder"] = json!(at);
        }
        let exports = |tool: String, name: String| Lists::built_in().exports(&tool, &name);
        if done && tool.zip(name).is_some_and(|(t, n)| exports(t, n)) {
            // They are not kept. Only the call itself gets them.
            line["answer"]["files_gone"] = json!(true);
        }
        // If the store cannot say, one exchange too many does no harm.
        if rest.is_some() && self.runner.calls.half_full(mac).unwrap_or(true) {
            line["answer"]["confirm"] = json!(true);
        }
        (line, rest)
    }

    /// Announces what an export has written, in its own answer. Nobody else ever gets it.
    fn with_files(&self, call: &Allowed, (line, rest): &mut Answer) -> Vec<Went> {
        let said = &mut line["answer"];
        let Some((at, which)) = call.out().filter(|_| said["files_gone"] == true) else {
            return vec![];
        };
        // Without its outputs nobody could say what this is.
        if rest.is_none() {
            return vec![];
        }
        match out::collect(at, which) {
            Ok(all) => {
                let files: Vec<_> = all.iter().map(|(_, f)| f).collect();
                said["files"] = json!(files);
                said["confirm"] = json!(true);
                if let Some(said) = said.as_object_mut() {
                    said.remove("files_gone");
                }
                return all;
            }
            Err(Wrong::TooLarge(bytes)) => said["files_bytes"] = json!(bytes),
            Err(Wrong::NoExport) => said["no_export"] = json!(true),
        }
        vec![]
    }

    fn listeners(&self) -> std::sync::MutexGuard<'_, Listeners> {
        self.listeners.lock().unwrap()
    }

    /// **A number that is known gets its own answer, whatever is wrong with this call:** it can have run before, and then nobody may hear that
    /// nothing was done. Files can take long to arrive, so a Mac that is not approved any more hears that, and nothing else.
    pub(super) fn refuse(&self, mac: &str, line: &[u8], stream: &mut Reader, r: Refused) {
        if self.macs.while_approved(mac, |_| ()).is_none() {
            return self.send(mac, stream, (json!({ "refused": not_approved() }), None));
        }
        let known =
            check::number_in(line).and_then(|n| Some((self.runner.calls.knows(mac, &n)?, n)));
        let said = match known {
            Some((became, number)) => self.answer(mac, &number, became),
            None => (json!({ "refused": r }), None),
        };
        self.send(mac, stream, said);
    }

    fn call(&self, mac: &str, line: Vec<u8>, (came, connection): (i64, u64), stream: &mut Reader) {
        let refused = |r: Refused| (json!({ "refused": r }), None);
        // The check looks again, and as one step with noting the call. A Mac that is not approved hears nothing else.
        if self.macs.while_approved(mac, |_| ()).is_none() {
            return self.send(mac, stream, refused(not_approved()));
        }
        // Before anything is made of it. Without a weight it goes no further.
        let takes = match check::weight(&line) {
            Ok(takes) => takes,
            Err(r) => return self.refuse(mac, &line, stream, r),
        };
        if takes > READ {
            let why = "The call has too many small parts, and is too large with them";
            return self.refuse(mac, &line, stream, Refused::new(Code::TooLarge, why));
        }
        let Some(_held) = Share::of(&self.held, mac, takes, HELD) else {
            let why =
                "The calls of this Mac that run there are too large together. Try again later";
            return self.refuse(mac, &line, stream, Refused::new(Code::Unavailable, why));
        };
        let check = Check {
            lists: Lists::built_in(),
            me: &self.me,
            macs: &self.macs,
        };
        // A command with files has its time to start from when they are there. Whoever started it waits for as long as they need.
        // An agent does not wait for its tool so long.
        let ready = Cell::new(came);
        let bring = |all: &Incoming| {
            let folders = &self.runner.folders;
            let agent = all.for_an_agent && !all.files.is_empty();
            let folder = if agent {
                let until = came + all.start_within as i64 * 1000;
                let mut from = InTime {
                    from: stream,
                    until,
                };
                let folder = folders.bring(mac, all, &mut from, until);
                folder.map_err(|r| match r.code {
                    Code::Updating => too_slow_for_an_agent(),
                    _ => r,
                })
            } else {
                let until = steady() + FILES.as_millis() as i64;
                folders.bring(mac, all, stream, until)
            };
            let folder = folder?;
            if !agent && !all.files.is_empty() {
                ready.set(steady());
            }
            Ok(folder)
        };
        // Where it is noted, its number is looked up by itself.
        let looked = Cell::new(false);
        let call = check.call(mac, &line, bring, |a| {
            looked.set(true);
            self.runner.note(a)
        });
        let call = match call {
            Ok(call) => call,
            Err(No::Refused(r)) if looked.get() => return self.send(mac, stream, refused(r)),
            Err(No::Refused(r)) => return self.refuse(mac, &line, stream, r),
            // As if it had asked.
            Err(No::Known(number, became)) => {
                return self.send(mac, stream, self.answer(mac, &number, became))
            }
        };
        // It can run for hours.
        drop(line);
        let key = (mac.to_string(), call.number().to_string());
        self.listeners().runs(&key, connection);
        let ready = ready.get();
        std::thread::scope(|s| {
            let run = || self.runner.run(&call, ready, || check.caller_now(&call));
            let Ok(runs) = std::thread::Builder::new().spawn_scoped(s, run) else {
                self.runner.give_up(&call);
                self.listeners().calls.remove(&key);
                let why = "Millryte has no thread for this call there";
                return self.send(mac, stream, refused(Refused::new(Code::Unavailable, why)));
            };
            // An agent tool has answered before its server has ended.
            let calls = &self.runner.calls;
            let became = calls.became(mac, call.number(), None, TO_THE_END);
            self.listeners().calls.remove(&key);
            if became == Became::Never {
                if let Ok(Err(r)) = runs.join() {
                    return self.send(mac, stream, refused(r));
                }
            }
            let mut answer = self.answer(mac, call.number(), became);
            let files = self.with_files(&call, &mut answer);
            self.send_with(mac, stream, answer, &files);
        });
    }

    /// Part 1, "Signing in from the menu". **Nothing of the answer is noted here, or said in a log.**
    fn sign_in(&self, mac: &str, line: Vec<u8>, stream: &mut Reader) {
        let refused = |r: Refused| (json!({ "refused": r }), None);
        let check = Check {
            lists: Lists::built_in(),
            me: &self.me,
            macs: &self.macs,
        };
        let got = check.sign_in(mac, &line).and_then(|(tool, may)| {
            if sign_in::only_to_sign_off(tool) && !may {
                return Ok(None);
            }
            let why = "There are no pages on that Mac";
            let site = self.pages.site.as_ref();
            site.ok_or_else(|| Refused::new(Code::Unavailable, why))?
                .sign_in(mac, tool)
        });
        let secret = match got {
            Ok(secret) => secret,
            Err(r) => return self.send(mac, stream, refused(r)),
        };
        // The tool can have taken seconds. The right to sign off is that of now, and so is everything else.
        let said = self.macs.while_approved(mac, |now| {
            let may = |s: &&Secret| now.sign_off || !s.only_to_sign_off();
            let given = secret.as_ref().filter(may);
            let ours = self.runner.gives_answers();
            ours.then(|| sign_in::line(given))
        });
        let Some(said) = said.flatten() else {
            return self.send(mac, stream, refused(not_approved()));
        };
        let to = stream.get_mut();
        // If it does not arrive, nobody has it, and the tool forgets it after a minute.
        let _ = to.write_all(said.as_bytes()).and_then(|()| to.finish());
    }

    fn other(
        &self,
        mac: &str,
        kind: &str,
        line: Vec<u8>,
        connection: u64,
    ) -> Result<Answer, Refused> {
        self.macs
            .while_approved(mac, |_| ())
            .ok_or_else(not_approved)?;
        let calls = &self.runner.calls;
        let cannot = |e| {
            let why = format!("This cannot be written down there: {e}");
            Refused::new(Code::Unavailable, why)
        };
        let said = match kind {
            "ask" => {
                let ask: Ask = read(&line)?;
                // It can wait for hours.
                drop(line);
                number(&ask.number)?;
                let wait = if ask.wait { TO_THE_END } else { Duration::ZERO };
                let call = (mac.into(), ask.number.clone());
                if ask.wait {
                    self.listeners().listens(&call, connection);
                }
                // After a break the program asks again, on a new connection. Going on here, each break would leave one more thread behind
                // for every command that waits.
                let listens = || self.listeners().connections.contains(&connection);
                let became = calls.became_while(mac, &ask.number, ask.age, wait, listens);
                if ask.wait && became != Became::Running {
                    self.listeners().asked(&call);
                }
                return Ok(self.answer(mac, &ask.number, became));
            }
            "stop" => {
                let of: Ask = read(&line)?;
                number(&of.number)?;
                // It can overtake its call, which has a stream of its own. This notes a number that is not known, so that it never runs.
                calls.became(mac, &of.number, of.age, Duration::ZERO);
                calls.unwanted(mac, &of.number).map_err(cannot)?;
                let why = "The command was ended on its own Mac";
                json!({ "stopped": self.runner.stop(mac, &of.number, why) })
            }
            "got" => {
                let of: Got = read(&line)?;
                number(&of.number)?;
                calls.got(mac, &of.number, of.all).map_err(cannot)?;
                json!({ "got": true })
            }
            "list" => {
                let (commands, pages) = Lists::texts();
                let agents = self.runner.offers(Lists::built_in());
                json!({ "list": { "commands": commands, "pages": pages, "agents": agents } })
            }
            // Whatever a newer Millryte has.
            _ => {
                let why = "This kind of exchange is not known there";
                return Err(Refused::new(Code::UnknownKind, why));
            }
        };
        Ok((said, None))
    }

    /// Said by the link before the first stream of a connection. Each has a number of its own, and a Mac can have more than one: the new
    /// one can be there before anybody notices that the old one is not.
    pub fn connected(&self, connection: u64) {
        self.listeners().connections.insert(connection);
    }

    /// Said by the link. Its streams have nobody at the other end any more.
    pub fn broke(&self, connection: u64) {
        // First, so that a page that begins now sees it: it is noted before it looks. No test can hit that moment.
        self.listeners().broke(connection);
        self.pages.broke(connection);
        self.runner.calls.look_again();
    }

    /// Said by the link, once this Mac is not approved any more.
    pub fn removed(&self, mac: &str) {
        let why = "This Mac is not approved there any more";
        self.runner.stop_all_of(mac, why);
    }

    /// Every few seconds: ends what waits and has had no listener for too long.
    pub fn look(&self) {
        self.look_at(steady());
    }

    fn alone(&self, now: i64) -> Vec<(String, String)> {
        let all = self.listeners();
        let long = |since: &Option<i64>| since.is_some_and(|s| now - s >= ALONE);
        let calls = all.calls.iter().filter(|(_, heard)| long(&heard.alone));
        calls.map(|(call, _)| call.clone()).collect()
    }

    fn look_at(&self, now: i64) {
        for (mac, number) in self.alone(now) {
            let why = "The connection broke and nobody asked for this command for two minutes, so it was ended. Start it again";
            self.runner.stop(&mac, &number, why);
        }
    }
}

impl<A: Approved + Send + Sync> Answers for Records<A> {
    fn connected(&self, connection: u64) {
        Records::connected(self, connection)
    }
    fn serve(&self, mac: &str, connection: u64, stream: Box<dyn Stream>) {
        Records::serve(self, mac, connection, stream)
    }
    fn broke(&self, connection: u64) {
        Records::broke(self, connection)
    }
    fn removed(&self, mac: &str) {
        Records::removed(self, mac)
    }
}

fn read<T: serde::de::DeserializeOwned>(line: &[u8]) -> Result<T, Refused> {
    #[derive(Deserialize)]
    #[serde(bound(deserialize = "T: Deserialize<'de>"))]
    struct Named<T>(#[serde(deserialize_with = "check::object")] T);
    serde_json::from_slice::<Line<Named<T>>>(line)
        .map(|Line(_, Named(with))| with)
        .map_err(|_| Refused::new(Code::Malformed, "The question cannot be read"))
}

fn number(n: &str) -> Result<(), Refused> {
    let why = "The number of the call cannot be read";
    is_number(n)
        .then_some(())
        .ok_or_else(|| Refused::new(Code::Malformed, why))
}

/// Part 1, and the states of part 5.
fn answer(number: &str, became: Became) -> Answer {
    let mut line = json!({ "number": number });
    let mut rest = None;
    let state = match became {
        Became::Running => "running",
        Became::Never => "never",
        Became::Unknown => "unknown",
        Became::TooOld => "too_old",
        // It has no `exit`, or somebody could take it for a command.
        Became::Answered(status) => {
            line["status"] = json!(status);
            "ended"
        }
        Became::Stopped(why) => {
            line["text"] = json!(why);
            "stopped"
        }
        Became::Ended(e) => {
            line["exit"] = json!(e.exit);
            line["files"] = json!([]);
            (line["stdout"], line["stderr"]) = (json!(e.sizes.0), json!(e.sizes.1));
            match e.output {
                Output::Kept => rest = Some((number.into(), e.sizes)),
                Output::TooLarge => line["too_large"] = json!(true),
                // The sizes alone would announce bytes that do not come.
                Output::Gone => line["gone"] = json!(true),
                Output::NoRoom => {
                    // For a reader that does not know the second word, the first is true as well.
                    (line["gone"], line["no_room"]) = (json!(true), json!(true));
                }
            }
            "ended"
        }
    };
    line["state"] = json!(state);
    (json!({ "answer": line }), rest)
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::check::Mac;
    use super::super::link::Socket;
    use super::super::run::tests::{in_time, runner, runner_with_a_desk};
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::time::Instant;

    pub(in crate::across) const LAPTOP: &str =
        "3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a";
    const DESK: &str = "d35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35c";
    pub(in crate::across) const TOWER: &str =
        "c01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01d";

    pub(in crate::across) struct Macs(pub(in crate::across) Mutex<Vec<&'static str>>);
    impl Approved for Macs {
        fn while_approved<T>(&self, id: &str, f: impl FnOnce(&Mac) -> T) -> Option<T> {
            let all = self.0.lock().unwrap();
            let mac = Mac {
                name: "Laptop".into(),
                sign_off: false,
            };
            all.contains(&id).then(|| f(&mac))
        }
    }

    pub(in crate::across) struct Place {
        pub(in crate::across) dir: tempfile::TempDir,
        pub(in crate::across) records: Arc<Records<Macs>>,
        /// The one that each Mac uses now.
        connections: Mutex<BTreeMap<&'static str, u64>>,
        _in_time: Arc<()>,
    }

    pub(in crate::across) fn number_of(n: u32) -> String {
        format!("{n:032x}")
    }

    pub(in crate::across) fn command(n: u32, words: &str, args: Value) -> Value {
        json!({ "call": { "number": number_of(n), "kind": "command", "tool": "floor", "command": words, "args": args,
            "stdin": null, "start_within": 20, "from": { "session": "a" } } })
    }

    pub(in crate::across) fn say(n: u32, does: &str) -> Value {
        command(n, "say", json!([["", does]]))
    }

    impl Place {
        pub(in crate::across) fn new() -> Place {
            Place::of(runner(), None)
        }

        fn with_a_desk() -> Place {
            Place::of(runner_with_a_desk(), None)
        }

        pub(in crate::across) fn showing(site: impl Site + 'static) -> Place {
            Place::of(runner(), Some(Arc::new(site)))
        }

        fn of((dir, r): (tempfile::TempDir, Runner), site: Option<Arc<dyn Site>>) -> Place {
            let macs = Macs(Mutex::new(vec![LAPTOP, DESK]));
            Place {
                dir,
                records: {
                    let records = Records::new(r, macs, TOWER.into()).showing(site);
                    records.connected(1);
                    records.connected(2);
                    Arc::new(records)
                },
                connections: Mutex::new([(LAPTOP, 1), (DESK, 2)].into()),
                _in_time: in_time(),
            }
        }

        /// It has a new connection. Gives the number of the old one, which is still there.
        fn connect(&self, mac: &'static str) -> u64 {
            let mut all = self.connections.lock().unwrap();
            let new = all.values().max().unwrap() + 1;
            self.records.connected(new);
            all.insert(mac, new).unwrap()
        }
        /// The connection breaks, and there is a new one.
        fn again(&self, mac: &'static str) {
            let old = self.connect(mac);
            self.records.broke(old);
        }

        /// The stand-in for the link: the end of the other Mac.
        pub(in crate::across) fn open(&self, mac: &'static str) -> UnixStream {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let records = self.records.clone();
            let connection = self.connections.lock().unwrap()[mac];
            std::thread::spawn(move || records.serve(mac, connection, Box::new(Socket(theirs))));
            ours
        }

        fn raw(&self, mac: &'static str, text: &[u8]) -> Vec<u8> {
            let mut s = self.open(mac);
            // The other end may have refused it before it was all there.
            let _ = s.write_all(text);
            let _ = s.shutdown(std::net::Shutdown::Write);
            let mut all = vec![];
            let _ = Socket(s).read_to_end(&mut all);
            all
        }

        /// The line and the bytes behind it.
        fn ask_as(&self, mac: &'static str, line: Value) -> (Value, String) {
            let all = self.raw(mac, format!("{line}\n").as_bytes());
            let at = all.iter().position(|b| *b == b'\n').expect("a line");
            let rest = String::from_utf8(all[at + 1..].to_vec()).unwrap();
            (serde_json::from_slice(&all[..at]).unwrap(), rest)
        }

        pub(in crate::across) fn ask(&self, line: Value) -> (Value, String) {
            self.ask_as(LAPTOP, line)
        }

        fn refused(&self, line: Value) -> String {
            let (said, rest) = self.ask(line);
            assert_eq!(rest, "");
            said["refused"]["code"].as_str().expect("a refusal").into()
        }

        pub(in crate::across) fn until(&self, file: &str) {
            let start = Instant::now();
            while !self.dir.path().join(file).exists() {
                assert!(start.elapsed() < Duration::from_secs(20), "{file}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        fn wait(&self, what: impl Fn() -> bool) {
            let start = Instant::now();
            while !what() {
                assert!(start.elapsed() < Duration::from_secs(20));
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        pub(in crate::across) fn removes_all(&self) {
            self.records.macs.0.lock().unwrap().clear();
        }
        pub(in crate::across) fn write(&self, name: &str, text: &str) {
            std::fs::write(self.dir.path().join(name), text).unwrap();
        }
        pub(in crate::across) fn starts(&self) -> usize {
            let all = std::fs::read_to_string(self.dir.path().join("starts"));
            all.unwrap_or_default().lines().count()
        }
    }

    #[test]
    fn a_call_is_answered_with_what_it_said_and_only_once_run() {
        let p = Place::new();
        let mut want = json!({ "answer": { "number": number_of(1), "state": "ended", "exit": 3, "stdout": 4, "stderr": 2,
            "files": [] } });
        let call = say(1, "echo out; echo e >&2; exit 3");
        let folder = p.ask(call.clone()).0["answer"]["folder"].take();
        let calls = p.dir.path().join("home/calls").canonicalize().unwrap();
        assert!(folder
            .as_str()
            .unwrap()
            .starts_with(calls.to_str().unwrap()));
        want["answer"]["folder"] = folder;
        assert_eq!(p.ask(call.clone()), (want.clone(), "out\ne\n".into()));
        // The same call again, and the question for it.
        assert_eq!(p.ask(call), (want.clone(), "out\ne\n".into()));
        let ask = json!({ "ask": { "number": number_of(1), "age": null } });
        assert_eq!(p.ask(ask.clone()), (want, "out\ne\n".into()));
        assert_eq!(p.starts(), 1);
        // It is not another Mac's.
        assert_eq!(p.ask_as(DESK, ask).0["answer"]["state"], "unknown");
    }

    /// On a slow link they take longer than a command may take to start.
    #[test]
    fn files_that_come_slowly_arrive_and_the_command_still_has_its_time() {
        let p = Place::with_a_desk();
        let mut s = p.open(LAPTOP);
        let mut call = command(
            1,
            "brief put",
            json!([["--review", "7"], ["--file", { "file": 0 }]]),
        );
        call["call"]["tool"] = json!("review-desk");
        call["call"]["start_within"] = json!(1);
        call["call"]["files"] = json!([{ "name": "a.md", "size": 4, "modified": 1 }]);
        s.write_all(format!("{call}\n").as_bytes()).unwrap();
        for b in b"slow" {
            std::thread::sleep(Duration::from_millis(500));
            s.write_all(&[*b]).unwrap();
        }
        let mut said = String::new();
        Socket(&s).read_to_string(&mut said).unwrap();
        assert!(said.contains(r#""state":"ended""#), "{said}");
        assert_eq!(p.starts(), 1);
    }

    /// An agent gives up after the time that its call names, so its tool may not start later than that, and it has to hear so by then.
    #[test]
    fn pictures_that_come_too_slowly_for_an_agent_start_nothing() {
        let p = Place::new();
        // One byte now and then, and one that stands still.
        for (n, comes) in [(1, &b"slow"[..]), (2, &b"s"[..])] {
            let mut s = p.open(LAPTOP);
            let call = json!({ "call": { "number": number_of(n), "kind": "tool", "tool": "drafting-desk", "command": "drafting_add",
                "arguments": { "session": "a", "figures": [{ "png": { "file": 0 } }] }, "stdin": null, "start_within": 1,
                "from": { "session": "a" }, "files": [{ "name": "a.png", "size": 4, "modified": 1 }] } });
            s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
            let start = std::time::Instant::now();
            s.write_all(format!("{call}\n").as_bytes()).unwrap();
            for b in comes {
                std::thread::sleep(Duration::from_millis(500));
                // It can have been refused already.
                let _ = s.write_all(&[*b]);
            }
            let mut said = String::new();
            BufReader::new(&s).read_line(&mut said).unwrap();
            let said: Value = serde_json::from_str(&said).unwrap();
            assert_eq!(said["refused"]["code"], "updating", "{said}");
            let text = said["refused"]["text"].as_str().unwrap();
            assert!(text.contains("drafting-desk figure add"), "{text}");
            assert!(text.ends_with("Nothing was done."), "{text}");
            assert!(start.elapsed() < LINK / 2, "{:?}", start.elapsed());
        }
        assert_eq!(p.starts(), 0);
    }

    /// Its time counts from when its call arrived, also after the pictures are there.
    #[test]
    fn a_tool_with_pictures_starts_only_while_the_agent_waits() {
        let p = Place::with_a_desk();
        // As while an update goes on.
        p.write("home/journal.json", "not to be read");
        let mut s = p.open(LAPTOP);
        let call = json!({ "call": { "number": number_of(1), "kind": "tool", "tool": "drafting-desk", "command": "drafting_add",
            "arguments": { "session": "a", "figures": [{ "png": { "file": 0 } }] }, "stdin": null, "start_within": 4,
            "from": { "session": "a" }, "files": [{ "name": "a.png", "size": 4, "modified": 1 }] } });
        let start = Instant::now();
        s.write_all(format!("{call}\n").as_bytes()).unwrap();
        std::thread::sleep(Duration::from_secs(3));
        s.write_all(b"four").unwrap();
        let mut said = String::new();
        BufReader::new(&s).read_line(&mut said).unwrap();
        let said: Value = serde_json::from_str(&said).unwrap();
        assert_eq!(said["refused"]["code"], "updating", "{said}");
        let text = said["refused"]["text"].as_str().unwrap();
        assert!(!text.contains("figure add"), "they were there: {text}");
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(p.starts(), 0);
    }

    /// Or the answer would have only what was left for the pictures.
    #[test]
    fn after_the_pictures_the_link_has_its_usual_time() {
        struct Limits(&'static [u8], Arc<Mutex<Vec<Duration>>>);
        impl Read for Limits {
            fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
                self.0.read(to)
            }
        }
        impl Write for Limits {
            fn write(&mut self, all: &[u8]) -> std::io::Result<usize> {
                Ok(all.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl Stream for Limits {
            fn finish(&mut self) -> std::io::Result<()> {
                Ok(())
            }
            fn limit(&mut self, limit: Option<Duration>) -> std::io::Result<()> {
                self.1.lock().unwrap().push(limit.unwrap());
                Ok(())
            }
            fn gone(&mut self) -> bool {
                false
            }
        }
        let limits = Arc::default();
        let mut from: Reader = BufReader::new(Box::new(Limits(b"four", Arc::clone(&limits))));
        let mut in_time = InTime {
            from: &mut from,
            until: steady() + 2000,
        };
        let mut all = [0; 4];
        in_time.read_exact(&mut all).unwrap();
        drop(in_time);
        let limits = limits.lock().unwrap();
        assert!(limits[0] <= Duration::from_secs(2), "{limits:?}");
        assert_eq!(limits.last(), Some(&LINK));
    }

    #[test]
    fn a_mac_that_is_removed_while_its_files_arrive_hears_nothing_of_earlier_calls() {
        let p = Place::with_a_desk();
        let mut call = command(
            1,
            "brief put",
            json!([["--review", "7"], ["--file", { "file": 0 }]]),
        );
        call["call"]["tool"] = json!("review-desk");
        call["call"]["files"] = json!([{ "name": "a.md", "size": 4, "modified": 1 }]);
        let all = p.raw(LAPTOP, format!("{call}\ntext").as_bytes());
        assert!(all.starts_with(b"{\"answer\""));
        let folders = || {
            std::fs::read_dir(p.dir.path().join("home/calls"))
                .unwrap()
                .count()
        };
        p.wait(|| folders() == 0);
        let mut s = p.open(LAPTOP);
        s.write_all(format!("{call}\nte").as_bytes()).unwrap();
        p.wait(|| folders() == 1);
        p.removes_all();
        s.shutdown(std::net::Shutdown::Write).unwrap();
        let mut said = String::new();
        BufReader::new(&s).read_line(&mut said).unwrap();
        let said: Value = serde_json::from_str(&said).unwrap();
        assert_eq!(said["refused"]["code"], "not_approved", "{said}");
    }

    /// Whatever is in the way of its files the second time.
    #[test]
    fn a_call_that_ran_and_comes_again_never_hears_that_nothing_was_done() {
        let p = Place::with_a_desk();
        let line = |n| {
            let mut call = command(
                n,
                "brief put",
                json!([["--review", "7"], ["--file", { "file": 0 }]]),
            );
            call["call"]["tool"] = json!("review-desk");
            call["call"]["files"] = json!([{ "name": "a.md", "size": 4, "modified": 1 }]);
            format!("{call}\n")
        };
        let said = |n, bytes: &str| {
            let all = p.raw(LAPTOP, format!("{}{bytes}", line(n)).as_bytes());
            let end = all.iter().position(|b| *b == b'\n').unwrap();
            serde_json::from_slice::<Value>(&all[..end]).unwrap()
        };
        assert_eq!(said(1, "text")["answer"]["state"], "ended");
        // This time not all of it arrives.
        assert_eq!(said(1, "te")["answer"]["state"], "ended");
        // One that never ran does hear so, and it is not known after that.
        let no = said(2, "te");
        let text = no["refused"]["text"].as_str().unwrap();
        assert!(text.ends_with("Nothing was done."), "{no}");
        assert_eq!(said(2, "text")["answer"]["state"], "ended");
        // Nor with any other refusal: one that is not on the list, one that cannot be read, or while there is no room for it.
        let mut call = command(1, "nowhere", json!([]));
        assert_eq!(p.ask(call.clone()).0["answer"]["state"], "ended");
        call["call"]["kind"] = json!("nothing");
        assert_eq!(p.ask(call).0["answer"]["state"], "ended");
        // The one before gives its room back only after its answer.
        p.wait(|| p.records.held.lock().unwrap().get(LAPTOP).is_none());
        let full = Share::of(&p.records.held, LAPTOP, HELD, HELD).unwrap();
        assert_eq!(said(1, "text")["answer"]["state"], "ended");
        assert_eq!(said(3, "text")["refused"]["code"], "unavailable");
        drop(full);
        // It is another Mac's number.
        assert_eq!(
            p.ask_as(DESK, command(1, "nowhere", json!([]))).0["refused"]["code"],
            "not_allowed"
        );
        // With other contents it is another call.
        assert_eq!(said(1, "TEXT")["refused"]["code"], "malformed");
        assert_eq!(p.starts(), 2);
    }

    /// Neither gets as far as the check.
    #[test]
    fn a_known_number_is_answered_when_its_line_has_no_weight_or_too_much() {
        let p = Place::new();
        assert_eq!(p.ask(say(1, "echo first")).1, "first\n");
        let said = |line: String| {
            let all = p.raw(LAPTOP, format!("{line}\n").as_bytes());
            let end = all.iter().position(|b| *b == b'\n').unwrap();
            serde_json::from_slice::<Value>(&all[..end]).unwrap()
        };
        let twice = |n| {
            let number = number_of(n);
            format!(r#"{{"call":{{"number":"{number}","kind":"command","args":[1],"args":[]}}}}"#)
        };
        let small_parts = |n| command(n, "say", json!(vec![json!([]); 300_000])).to_string();
        assert_eq!(said(twice(1))["answer"]["state"], "ended");
        assert_eq!(said(small_parts(1))["answer"]["state"], "ended");
        assert_eq!(said(twice(2))["refused"]["code"], "malformed");
        assert_eq!(said(small_parts(2))["refused"]["code"], "too_large");
        assert_eq!(p.starts(), 1);
    }

    #[test]
    fn a_call_whose_stream_broke_runs_on_and_can_be_asked_for() {
        let p = Place::new();
        let mut s = p.open(LAPTOP);
        let call = say(
            1,
            "echo x > runs; while [ ! -e go ] && kill -0 $PPID; do sleep 0.02; done; echo done",
        );
        s.write_all(format!("{call}\n").as_bytes()).unwrap();
        p.until("runs");
        drop(s);
        let ask =
            |wait| p.ask(json!({ "ask": { "number": number_of(1), "age": 1, "wait": wait } }));
        assert_eq!(
            ask(false).0,
            json!({ "answer": { "number": number_of(1), "state": "running" } })
        );
        std::thread::scope(|s| {
            let waits = s.spawn(|| ask(true));
            std::thread::sleep(Duration::from_millis(100));
            assert!(!waits.is_finished());
            p.write("go", "");
            assert_eq!(waits.join().unwrap().1, "done\n");
        });
        assert_eq!(p.starts(), 1);
    }

    #[test]
    fn half_a_line_is_not_run_and_one_that_is_too_long_is_refused() {
        let p = Place::new();
        let line = say(1, "echo a").to_string();
        // Whole, but for the end of the line: more could have been on its way.
        assert_eq!(p.raw(LAPTOP, line.as_bytes()), b"");
        assert_eq!(p.raw(LAPTOP, &line.as_bytes()[..40]), b"");
        assert_eq!(p.raw(LAPTOP, b""), b"");
        assert_eq!(p.refused(say(1, &"a".repeat(LINE))), "too_large");
        assert_eq!(p.starts(), 0);
        assert_eq!(p.ask(say(1, "echo a")).1, "a\n");
    }

    #[test]
    fn what_is_not_known_or_not_allowed_is_refused() {
        let p = Place::new();
        let from = |from: Value| {
            let mut call = say(1, "echo a");
            call["call"]["from"] = from;
            call
        };
        for (line, code) in [
            (command(1, "serve", json!([])), "not_allowed"),
            (json!({ "page": {} }), "malformed"),
            (json!({ "sign_in": { "tool": "fifth" } }), "not_allowed"),
            (json!({ "sign_in": { "tool": 1 } }), "malformed"),
            (json!({ "sign_in": ["floor"] }), "malformed"),
            (
                json!({ "sign_in": { "tool": "floor" }, "x": 1 }),
                "malformed",
            ),
            (
                json!({ "sign_in": { "tool": "floor", "x": "a".repeat(5000) } }),
                "malformed",
            ),
            (json!({ "sign_in": { "tool": "floor" } }), "unavailable"),
            (json!({ "sing": {} }), "unknown_kind"),
            (json!({ "ask": {} }), "malformed"),
            (json!({ "ask": { "number": "x", "age": 1 } }), "malformed"),
            (json!({ "stop": { "number": 7 } }), "malformed"),
            (json!({ "got": null }), "malformed"),
            // The values in the order of the fields. Nobody agreed on that.
            (json!({ "ask": [number_of(1), 1, false] }), "malformed"),
            (json!({ "stop": [number_of(1), 1, false] }), "malformed"),
            (json!({ "got": [number_of(1)] }), "malformed"),
            (from(json!(["bakery", null, "a", {}])), "malformed"),
            (
                from(json!({ "session": "a", "agent": ["x", "y"] })),
                "malformed",
            ),
            (json!({ "ask": {}, "got": {} }), "malformed"),
            (json!([]), "malformed"),
        ] {
            assert_eq!(p.refused(line.clone()), code, "{line}");
        }
        p.records.macs.0.lock().unwrap().clear();
        for line in [
            say(1, "echo a"),
            json!({ "ask": { "number": number_of(1), "age": 1 } }),
            json!({ "stop": { "number": number_of(1) } }),
            json!({ "got": { "number": number_of(1) } }),
            json!({ "list": {} }),
            json!({ "sing": {} }),
        ] {
            assert_eq!(p.refused(line.clone()), "not_approved", "{line}");
        }
        assert_eq!(p.starts(), 0);
    }

    #[test]
    fn a_refusal_of_the_start_reaches_the_other_mac() {
        let p = Place::new();
        std::fs::remove_file(p.dir.path().join("floor")).unwrap();
        assert_eq!(p.refused(say(1, "echo a")), "unavailable");
        let ask = json!({ "ask": { "number": number_of(1), "age": 1 } });
        assert_eq!(p.ask(ask).0["answer"]["state"], "never");
        assert!(p.records.listeners().calls.is_empty());
    }

    #[test]
    fn a_command_that_waits_is_ended_when_nobody_listens() {
        let p = Place::new();
        let wait = |n: u32| {
            p.write("inbox", &format!("echo x > waits{n}; exec sleep 60"));
            let mut s = p.open(LAPTOP);
            let call = command(n, "inbox", json!([["--wait"]]));
            s.write_all(format!("{call}\n").as_bytes()).unwrap();
            p.until(&format!("waits{n}"));
            s
        };
        let became = |n: u32| {
            p.ask(json!({ "ask": { "number": number_of(n), "age": 1, "wait": true } }))
                .0
        };

        // Its agent has ended it.
        let first = wait(1);
        let stop = |n: u32| p.ask(json!({ "stop": { "number": number_of(n) } })).0;
        assert_eq!(stop(1), json!({ "stopped": true }));
        assert_eq!(became(1)["answer"]["state"], "stopped");
        assert_eq!(stop(1), json!({ "stopped": false }));

        // Its Mac is away. It is no help that the Mac is back, if the program is not.
        let _second = wait(2);
        p.again(LAPTOP);
        p.records.look_at(steady() + ALONE);
        let said = became(2);
        assert_eq!(said["answer"]["state"], "stopped");
        assert!(said["answer"]["text"]
            .as_str()
            .unwrap()
            .contains("two minutes"));

        // Its Mac was removed. Another one's goes on.
        let _third = wait(3);
        p.records.removed(DESK);
        std::thread::sleep(Duration::from_millis(300));
        let ask = json!({ "ask": { "number": number_of(3), "age": 1 } });
        assert_eq!(p.ask(ask).0["answer"]["state"], "running");
        p.records.removed(LAPTOP);
        assert_eq!(became(3)["answer"]["state"], "stopped");
        drop(first);
    }

    #[test]
    fn only_a_few_long_lines_of_a_mac_are_held_at_once() {
        let p = Place::new();
        let long = |n| say(n, &format!("echo ok # {}", "a".repeat(SHORT * 2)));
        assert_eq!(p.ask(long(3)).1, "ok\n");
        p.wait(|| p.records.large.lock().unwrap().get(LAPTOP).is_none());
        let held: Vec<_> = (0..LARGE)
            .map(|_| {
                let mut s = p.open(LAPTOP);
                s.write_all(&vec![b' '; SHORT + 1]).unwrap();
                s
            })
            .collect();
        let taken = || p.records.large.lock().unwrap().get(LAPTOP).copied();
        p.wait(|| taken() == Some(LARGE));
        assert_eq!(p.refused(long(1)), "unavailable");
        // Also for one that ran before, and so it does not say that nothing was done.
        let no = p.ask(long(3)).0;
        let text = no["refused"]["text"].as_str().unwrap();
        assert!(text.contains("was not taken now"), "{text}");
        assert!(text.contains("`millryte call <number>`"), "{text}");
        assert!(!text.contains("Nothing was done"), "{text}");
        assert_eq!(taken(), Some(LARGE), "a refused one takes no place");
        assert_eq!(p.starts(), 1);
        assert_eq!(p.ask(say(2, "echo short")).1, "short\n");
        assert_eq!(p.ask_as(DESK, long(1)).1, "ok\n", "each Mac has its own");
        drop(held);
        p.wait(|| taken().is_none());
        assert_eq!(p.ask(long(1)).1, "ok\n");
        p.wait(|| taken().is_none());
    }

    /// Read into values it takes about a hundred times as much. Said before anything of it is made or run.
    #[test]
    fn a_short_line_of_many_small_parts_is_too_large() {
        let p = Place::new();
        let parts = vec![json!({ "": 0 }); 6000];
        for of in ["args", "arguments"] {
            let mut call = say(1, "echo a");
            call["call"][of] = json!(parts);
            assert!(call.to_string().len() < SHORT);
            assert_eq!(p.refused(call), "too_large", "{of}");
        }
        // What nobody reads weighs nothing.
        let mut call = say(1, "echo a");
        call["call"]["more"] = json!(parts);
        assert_eq!(p.ask(call).1, "a\n");
        assert_eq!(p.starts(), 1);
    }

    #[test]
    fn the_calls_of_one_mac_take_only_so_much_together() {
        let p = Place::new();
        let held = || p.records.held.lock().unwrap().get(LAPTOP).copied();
        let mut s = p.open(LAPTOP);
        let call = say(
            1,
            "echo x > runs; while [ ! -e go ] && kill -0 $PPID; do sleep 0.02; done",
        );
        s.write_all(format!("{call}\n").as_bytes()).unwrap();
        p.until("runs");
        let one = held().expect("it is counted while it runs");
        assert!(one > call.to_string().len());
        let others = Share::of(&p.records.held, LAPTOP, HELD - one - 10, HELD).unwrap();
        assert_eq!(p.refused(say(2, "echo a")), "unavailable");
        assert_eq!(p.starts(), 1);
        assert_eq!(
            p.ask_as(DESK, say(2, "echo a")).1,
            "a\n",
            "each Mac has its own"
        );
        drop(others);
        assert_eq!(p.ask(say(2, "echo a")).1, "a\n");
        p.write("go", "");
        p.wait(|| held().is_none());
    }

    #[test]
    fn an_answer_of_many_pieces_arrives_as_it_was() {
        let p = Place::new();
        let (_, all) = p.ask(say(1, "head -c 200000 /dev/zero | tr '\\0' a; echo b >&2"));
        assert!(all == "a".repeat(200_000) + "b\n", "{}", all.len());
    }

    /// The stream is not finished then, and the other Mac asks again.
    #[test]
    fn an_answer_that_goes_while_it_is_given_out_does_not_pass_for_a_whole_one() {
        let p = Place::new();
        p.ask(say(1, "echo a"));
        let gives = |bytes| {
            let mut all = vec![];
            let done = p
                .records
                .pass_on(LAPTOP, &number_of(1), (bytes, 0), &mut all);
            (done.is_ok(), all)
        };
        assert_eq!(gives(2), (true, b"a\n".to_vec()));
        assert_eq!(gives(3), (false, b"a\n".to_vec()));
        p.records.runner.give_answers(false);
        assert_eq!(gives(2), (false, vec![]));
    }

    /// With a thread left behind at each break, a few of them would fill the link, and nobody could ask any more.
    #[test]
    fn an_ask_ends_with_its_connection_and_its_command_does_not() {
        let p = Place::new();
        let mut s = p.open(LAPTOP);
        let call = say(
            1,
            "echo x > runs; while [ ! -e go ] && kill -0 $PPID; do sleep 0.02; done; echo done",
        );
        s.write_all(format!("{call}\n").as_bytes()).unwrap();
        p.until("runs");
        let ask = json!({ "ask": { "number": number_of(1), "age": 1, "wait": true } });
        let key = (LAPTOP.to_string(), number_of(1));
        for _ in 0..3 {
            let old = p.connect(LAPTOP);
            let new = p.connections.lock().unwrap()[LAPTOP];
            let mut waits = p.open(LAPTOP);
            waits.write_all(format!("{ask}\n").as_bytes()).unwrap();
            p.wait(|| p.records.listeners().calls[&key].by.contains(&new));
            // The end of another connection is nothing to it.
            p.records.broke(old);
            waits
                .set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            assert!(Socket(&waits).read(&mut [0; 1]).is_err(), "it still waits");
            // Before the break: macOS refuses it for a socket whose other side has said everything and is gone.
            waits
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            p.records.broke(new);
            let mut said = String::new();
            Socket(&waits).read_to_string(&mut said).unwrap();
            assert!(said.contains("running"), "{said}");
        }
        p.connect(LAPTOP);
        p.write("go", "");
        assert_eq!(p.ask(ask).1, "done\n");
        assert_eq!(p.starts(), 1);
    }

    #[test]
    fn a_command_that_does_not_wait_runs_to_its_end_without_its_mac() {
        let p = Place::new();
        let mut s = p.open(LAPTOP);
        let call = say(
            1,
            "echo x > runs; while [ ! -e go ] && kill -0 $PPID; do sleep 0.02; done; echo done",
        );
        s.write_all(format!("{call}\n").as_bytes()).unwrap();
        p.until("runs");
        p.again(LAPTOP);
        drop(s);
        let later = steady() + ALONE;
        assert_eq!(p.records.alone(later).len(), 1);
        p.records.look_at(later);
        // Time for a signal to arrive.
        std::thread::sleep(Duration::from_millis(300));
        let ask = |wait| json!({ "ask": { "number": number_of(1), "age": 1, "wait": wait } });
        assert_eq!(p.ask(ask(false)).0["answer"]["state"], "running");
        p.write("go", "");
        let (line, out) = p.ask(ask(true));
        assert_eq!(
            (&line["answer"]["state"], &*out),
            (&json!("ended"), "done\n")
        );
    }

    #[test]
    fn a_stop_that_overtakes_its_call_keeps_it_from_running() {
        let p = Place::new();
        p.write("inbox", "echo a");
        let stop = |n, age| json!({ "stop": { "number": number_of(n), "age": age } });
        let call = |n| command(n, "inbox", json!([["--wait"]]));
        // The age says that these numbers are whole. So it is sure that nothing was done.
        p.records.runner.calls.whole_for_an_hour();
        assert_eq!(p.ask(stop(1, json!(1))).0, json!({ "stopped": false }));
        assert_eq!(p.ask(call(1)).0["answer"]["state"], "never");
        p.ask(stop(2, json!(null)));
        assert_eq!(p.ask(call(2)).0["answer"]["state"], "unknown");
        assert_eq!(p.starts(), 0);
        // It says nothing about the number of another Mac.
        p.ask_as(DESK, stop(3, json!(1)));
        assert_eq!(p.ask(call(3)).1, "a\n");
    }

    #[test]
    fn an_ask_is_heard_before_the_call_itself_is_here() {
        let mut all = Listeners::default();
        let call = (LAPTOP.to_string(), number_of(1));
        // The connection of the call has broken since its number was noted, and this is the next one.
        all.connections.insert(2);
        all.listens(&call, 2);
        all.runs(&call, 1);
        assert_eq!(all.calls[&call].alone, None);
        // An answer to an earlier `ask` does not take out a call that runs.
        all.asked(&call);
        assert!(all.calls.contains_key(&call));
        all.broke(2);
        assert!(all.calls[&call].alone.is_some());

        let p = Place::new();
        p.ask(json!({ "ask": { "number": number_of(1), "age": 1, "wait": true } }));
        assert!(p.records.listeners().calls.is_empty());
    }

    #[test]
    fn a_command_is_alone_after_a_break_until_somebody_asks_for_it() {
        let p = Place::new();
        p.write("inbox", "echo x > waits; exec sleep 60");
        let r = &p.records;
        let mut s = p.open(LAPTOP);
        let call = command(1, "inbox", json!([["--wait"]]));
        s.write_all(format!("{call}\n").as_bytes()).unwrap();
        p.until("waits");
        let later = || steady() + ALONE;
        let one = [(LAPTOP.to_string(), number_of(1))];
        assert_eq!(r.alone(later()), []);
        p.again(DESK);
        assert_eq!(r.alone(later()), []);
        let before = steady();
        p.again(LAPTOP);
        assert_eq!(r.alone(before + ALONE - 1), []);
        std::thread::sleep(Duration::from_millis(20));
        // At the next break it counts on from the first.
        let first = steady();
        p.again(LAPTOP);
        assert_eq!(r.alone(first + ALONE - 1), one);

        // Only looking is not listening, and neither is another Mac.
        let ask = |wait| json!({ "ask": { "number": number_of(1), "age": 1, "wait": wait } });
        p.ask(ask(false));
        p.ask_as(DESK, ask(true));
        assert_eq!(r.alone(later()), one);
        let mut s = p.open(LAPTOP);
        s.write_all(format!("{}\n", ask(true)).as_bytes()).unwrap();
        p.wait(|| r.alone(later()).is_empty());
        // As long as that stream is open, somebody listens. The two minutes count from its end, and not from when it began.
        assert_eq!(r.alone(steady() + 60 * ALONE), []);
        let broken = steady();
        p.again(LAPTOP);
        assert_eq!(r.alone(broken + ALONE - 1), []);
        assert_eq!(r.alone(later()), one);
        // The Mac is back and asks. Only then is it noticed that the connection before that is gone.
        let listens = |mac| {
            let mut s = p.open(mac);
            s.write_all(format!("{}\n", ask(true)).as_bytes()).unwrap();
            s
        };
        let _first = listens(LAPTOP);
        p.wait(|| r.alone(later()).is_empty());
        let old = p.connect(LAPTOP);
        let _second = listens(LAPTOP);
        p.wait(|| r.listeners().calls.values().all(|h| h.by.len() == 2));
        r.broke(old);
        assert_eq!(r.alone(later()), []);
        // A stream of the connection that broke, which is only read now.
        r.listeners().listens(&one[0], old);
        p.again(LAPTOP);
        assert_eq!(r.alone(later()), one);
        r.removed(LAPTOP);
        p.wait(|| r.listeners().calls.is_empty());
    }

    /// An answer that nobody got, and the messages in it.
    #[test]
    fn a_lost_inbox_is_told_to_the_next_one_until_that_was_got() {
        let p = Place::new();
        p.write("inbox", "echo $MILLRYTE_CALLER");
        let lost = |n: u32| {
            let (_, out) = p.ask(command(n, "inbox", json!([])));
            serde_json::from_str::<Value>(&out).unwrap()["lost"].clone()
        };
        let of = |kind: &str, n: u32| p.ask(json!({ kind: { "number": number_of(n) } })).0;
        assert_eq!(lost(1), json!([]));
        assert_eq!(of("stop", 1), json!({ "stopped": false }));
        assert_eq!(lost(2), json!([number_of(1)]));
        assert_eq!(of("got", 2), json!({ "got": true }));
        assert_eq!(lost(3), json!([]));
    }

    /// The launcher can be older than a command that marks messages as read, and take it for any other.
    #[test]
    fn an_inbox_that_was_not_read_to_its_end_stays_lost_whatever_the_other_mac_takes_it_for() {
        let p = Place::new();
        p.write("inbox", "echo $MILLRYTE_CALLER");
        let lost = |n: u32| {
            let (_, out) = p.ask(command(n, "inbox", json!([])));
            serde_json::from_str::<Value>(&out).unwrap()["lost"].clone()
        };
        let got = |n: u32, all: bool| {
            let line = json!({ "got": { "number": number_of(n), "all": all } });
            assert_eq!(p.ask(line).0, json!({ "got": true }));
        };
        assert_eq!(lost(1), json!([]));
        p.ask(json!({ "stop": { "number": number_of(1) } }));
        got(1, false);
        assert_eq!(lost(2), json!([number_of(1)]));
        // This one carried the first, and was not read to its end either.
        got(2, false);
        assert_eq!(lost(3), json!([number_of(1)]));
        got(3, true);
        assert_eq!(lost(4), json!([]));
        // Any other answer is got all the same, and never fills the room.
        got(2, true);
        got(4, true);
        let calls = &p.records.runner.calls;
        calls.keep_at_most(100);
        for n in 10..20 {
            assert_eq!(p.ask(say(n, "printf %030d 0")).1.len(), 30);
            got(n, false);
        }
    }

    #[test]
    fn an_answer_asks_to_be_confirmed_once_half_of_the_room_is_taken() {
        let p = Place::new();
        p.records.runner.calls.keep_at_most(100);
        let asks = |line: Value| {
            let (said, rest) = p.ask(line);
            assert_eq!(rest.len(), 30, "{said}");
            said["answer"].get("confirm").cloned()
        };
        let thirty = |n| say(n, "printf %030d 0");
        let again = json!({ "ask": { "number": number_of(1), "age": 1 } });
        assert_eq!(asks(thirty(1)), None);
        assert_eq!(asks(again.clone()), None);
        assert_eq!(asks(thirty(2)), Some(json!(true)));
        // The same call again, and the question for it.
        assert_eq!(asks(thirty(1)), Some(json!(true)));
        assert_eq!(asks(again), Some(json!(true)));
        // Nothing is asked of an answer without its output.
        let (said, _) = p.ask(say(3, "head -c 70000 /dev/zero"));
        assert_eq!(said["answer"]["no_room"], true, "{said}");
        assert_eq!(said["answer"].get("confirm"), None, "{said}");
        // Whoever confirms goes on for as long as they like.
        for n in 4..20 {
            assert_eq!(asks(thirty(n)), Some(json!(true)));
            p.ask(json!({ "got": { "number": number_of(n) } }));
        }
        // An older launcher does not know the word, and has the whole room, as before.
        for n in 20..22 {
            assert_eq!(asks(thirty(n)), Some(json!(true)));
        }
        assert_eq!(p.refused(thirty(22)), "unavailable");
    }

    #[test]
    fn the_list_has_all_that_the_other_mac_needs() {
        let p = Place::new();
        let list = json!({ "id": "list", "result": { "tools": [{ "name": "floor_say" }] } });
        p.write("list", &format!("{list}\n"));
        let said = p.ask(json!({ "list": {} })).0;
        let commands = said["list"]["commands"].as_str().unwrap();
        assert!(commands.lines().any(|l| l.starts_with("read floor who ")));
        assert!(said["list"]["pages"]
            .as_str()
            .unwrap()
            .contains("rulebook POST /decide"));
        assert_eq!(
            said["list"]["agents"]["floor"]["tools"][0]["name"],
            "floor_say"
        );
    }

    #[test]
    fn an_answer_says_what_does_not_follow() {
        let ended = |output| {
            let (exit, sizes) = (0, (7, 1));
            let e = super::super::calls::Ended {
                exit,
                sizes,
                output,
            };
            let (line, rest) = answer("1", Became::Ended(e));
            let has = |name: &str| line["answer"][name] == true;
            (["too_large", "gone", "no_room"].map(has), rest.is_some())
        };
        assert_eq!(ended(Output::Kept), ([false, false, false], true));
        assert_eq!(ended(Output::TooLarge), ([true, false, false], false));
        assert_eq!(ended(Output::Gone), ([false, true, false], false));
        assert_eq!(ended(Output::NoRoom), ([false, true, true], false));
        assert_eq!(answer("1", Became::TooOld).0["answer"]["state"], "too_old");
    }
}
