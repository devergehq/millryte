//! A sign-in for a click in the menu of a joined Mac: part 1, "Signing in from the menu".
//!
//! The Mac with the records gets a link from its tool, as for a click of its own, and gives away only what stands after the `#`. The joined one
//! puts that behind its own address. **Both look at it by the same list here**, and neither relies on the other.
//!
//! **It signs whoever has it in**, so it is in memory only: not in a file, a log, a status or an error. A panic prints its message, so
//! nothing here cuts a text by its bytes: Rust would quote the text.

use super::check::{self, object, Code, Line};
use super::link::{Road, Stream};
use crate::link::keep;
use serde::{Deserialize, Deserializer};
use serde_json::json;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

/// What each tool calls it.
const WORDS: [(&str, &str); 4] = [
    ("drafting-desk", "auth"),
    ("review-desk", "sign-in"),
    ("floor", "sign-in"),
    ("rulebook", SETUP),
];
/// The right to set the passphrase that decisions are signed with. So it is only for a Mac that may sign off.
const SETUP: &str = "setup";
/// The longest that is taken. The tools make 64.
const LONGEST: usize = 128;
/// The longest answer.
const ANSWER: usize = 4 << 10;

fn word(tool: &str) -> Option<&'static str> {
    WORDS.iter().find(|(t, _)| *t == tool).map(|(_, w)| *w)
}

/// This tool has nothing to give to a Mac that may not sign off. **Then it is not even asked:** the rulebook has one set-up link at a time,
/// and a new one ends the one that somebody has just opened there.
pub fn only_to_sign_off(tool: &str) -> bool {
    word(tool) == Some(SETUP)
}

/// What stands after the `#`. It has no `Display` and no `Serialize`, so that it cannot get into a text by mistake.
#[derive(PartialEq, Eq)]
pub struct Secret {
    word: &'static str,
    token: String,
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("…")
    }
}

impl Secret {
    /// `None` if this tool has no such sign-in.
    pub fn of(tool: &str, fragment: &str) -> Option<Secret> {
        let of_a_token = |b: u8| b.is_ascii_alphanumeric() || b"_-".contains(&b);
        let word = word(tool)?;
        let (name, token) = fragment.split_once('=')?;
        let good =
            name == word && (1..=LONGEST).contains(&token.len()) && token.bytes().all(of_a_token);
        good.then(|| Secret {
            word,
            token: token.into(),
        })
    }

    pub fn only_to_sign_off(&self) -> bool {
        self.word == SETUP
    }

    /// The address to open. For the browser and nothing else.
    pub fn behind(&self, address: &str) -> String {
        format!("{address}/#{}={}", self.word, self.token)
    }
}

/// The answer to the other Mac. `None`: there is nothing to sign in with, and its page needs nothing either.
pub(super) fn line(secret: Option<&Secret>) -> String {
    let fragment = secret.map(|s| format!("{}={}", s.word, s.token));
    format!("{}\n", json!({ "sign_in": { "fragment": fragment } }))
}

/// Why a joined Mac got no sign-in.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum No {
    /// It has left the other Mac since the click, or joined another one. The click says nothing about that one.
    Changed,
    Why(&'static str),
}

/// Asks the Mac that this one is joined to, **and only while it is the same joining as at the click**.
pub(crate) fn fetch(
    road: &dyn Road,
    home: &Path,
    joining: &str,
    tool: &str,
    left: impl Fn() -> Duration,
) -> Result<Option<Secret>, No> {
    let away = match keep::away(home) {
        Ok(Some(a)) if a.joining == joining => a,
        _ => return Err(No::Changed),
    };
    let far = road
        .open_to(Some(&away.between))
        .map_err(|r| match r.code {
            Code::OtherMac => No::Changed,
            _ => No::Why("there is no connection to the other Mac"),
        })?;
    // It can have left that Mac and joined it again: the ids are the same then.
    if !keep::still(home, joining) {
        return Err(No::Changed);
    }
    asks(far, tool, left).map_err(No::Why)
}

/// Asks the other Mac over this stream, which nothing was said on yet. `left` is how long the click still waits. An error is in our own
/// words only: **nothing that the other one says gets into a text.**
fn asks(
    mut far: Box<dyn Stream>,
    tool: &str,
    left: impl Fn() -> Duration,
) -> Result<Option<Secret>, &'static str> {
    let _ = far.limit(Some(left().max(Duration::from_millis(1))));
    let ask = format!("{}\n", json!({ "sign_in": { "tool": tool } }));
    // Also after an error: a refusal can have come before all of this was sent.
    let _ = far.write_all(ask.as_bytes()).and_then(|()| far.finish());
    let said = whole(&mut *far, left).ok_or("no whole answer came in time")?;
    read(tool, &said)
}

/// One line and nothing behind it, from a stream that was finished.
fn whole(far: &mut dyn Stream, left: impl Fn() -> Duration) -> Option<Vec<u8>> {
    let (mut all, mut piece) = (vec![], [0; 512]);
    loop {
        let left = left();
        if left.is_zero() {
            return None;
        }
        let _ = far.limit(Some(left));
        match far.read(&mut piece) {
            Ok(0) => break,
            Ok(n) => all.extend(piece.iter().take(n)),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
        if all.len() > ANSWER {
            return None;
        }
    }
    all.pop_if(|b| *b == b'\n')?;
    (!all.contains(&b'\n')).then_some(all)
}

fn read(tool: &str, said: &[u8]) -> Result<Option<Secret>, &'static str> {
    #[derive(Deserialize)]
    struct Given {
        // One that is missing is not one that says there is none.
        #[serde(deserialize_with = "there")]
        fragment: Option<String>,
    }
    fn there<'de, D: Deserializer<'de>>(from: D) -> Result<Option<String>, D::Error> {
        Option::deserialize(from)
    }
    #[derive(Deserialize)]
    struct No {
        code: String,
    }
    #[derive(Deserialize)]
    struct Named<T: for<'a> Deserialize<'a>>(#[serde(deserialize_with = "object")] T);

    let unreadable = "the answer cannot be read";
    match check::kind(said).as_deref() {
        Some("sign_in") => {
            let given = serde_json::from_slice::<Line<Named<Given>>>(said);
            let Line(_, Named(given)) = given.map_err(|_| unreadable)?;
            let Some(fragment) = given.fragment else {
                return Ok(None);
            };
            let secret = Secret::of(tool, &fragment);
            secret.map(Some).ok_or("what came is no sign-in")
        }
        Some("refused") => {
            let no = serde_json::from_slice::<Line<Named<No>>>(said);
            let Line(_, Named(no)) = no.map_err(|_| unreadable)?;
            Err(match &*no.code {
                "unknown_kind" => "the Millryte there does not know this yet",
                "not_approved" => "this Mac is not approved there",
                "unavailable" => "there is none at the moment",
                _ => "it was refused there",
            })
        }
        _ => Err(unreadable),
    }
}

#[cfg(test)]
mod tests {
    use super::super::check::Refused;
    use super::super::check::{Approved, Mac};
    use super::super::link::Socket;
    use super::super::list::tool_named;
    use super::super::pages::{At, Site};
    use super::super::run::tests::runner;
    use super::super::serve::tests::{LAPTOP, TOWER};
    use super::super::serve::Records;
    use super::*;
    use crate::link::speaks::Between;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    use std::sync::Arc;
    use std::time::Instant;

    const LONG: Duration = Duration::from_secs(20);

    #[test]
    fn only_what_a_tool_calls_its_sign_in_is_one() {
        for (tool, _) in WORDS {
            assert!(tool_named(tool).is_some(), "{tool}");
        }
        let long = |n| format!("sign-in={}", "a".repeat(n));
        for (tool, good) in [
            ("drafting-desk", "auth=0aZ_-"),
            ("review-desk", "sign-in=a"),
            ("floor", &long(128)),
            ("rulebook", "setup=a"),
        ] {
            let s = Secret::of(tool, good).expect(good);
            let at = "http://x.localhost:1";
            assert_eq!(s.behind(at), format!("{at}/#{good}"));
            assert_eq!(format!("{s:?}"), "…");
        }
        for bad in [
            "",
            "sign-in",
            "sign-in=",
            "=a",
            "auth=a",
            "setup=a",
            "sign-in=a=b",
            "sign-in=a&b=c",
            "sign-in=a#b",
            "sign-in=a b",
            "sign-in=a%20",
            "sign-in=é",
            "sign-in=a\n",
            "#sign-in=a",
            "http://floor.localhost:4777/#sign-in=a",
            &long(129),
        ] {
            assert_eq!(Secret::of("floor", bad), None, "{bad:?}");
        }
        assert_eq!(Secret::of("fifth", "sign-in=a"), None);
    }

    #[test]
    fn only_the_rulebooks_is_for_a_mac_that_may_sign_off() {
        let such = WORDS.iter().filter(|(t, _)| only_to_sign_off(t));
        assert_eq!(such.map(|(t, _)| *t).collect::<Vec<_>>(), ["rulebook"]);
        let of = |tool, f| Secret::of(tool, f).unwrap().only_to_sign_off();
        assert!(of("rulebook", "setup=a") && !of("floor", "sign-in=a"));
    }

    /// What comes of an answer. `ends`: the other side finishes the stream.
    ///
    /// Whoever asks stops at an answer that is too long, and then the rest cannot be written. Here that is certain: the rest is only written
    /// once nobody reads any more.
    fn answered(
        said: &str,
        ends: bool,
        patience: Duration,
    ) -> Result<Option<Secret>, &'static str> {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let start = Instant::now();
        let left = move || patience.saturating_sub(start.elapsed());
        std::thread::scope(|s| {
            let asks = s.spawn(move || asks(Box::new(Socket(ours)), "floor", left));
            let mut ask = String::new();
            (&theirs).read_to_string(&mut ask).unwrap();
            assert_eq!(ask, "{\"sign_in\":{\"tool\":\"floor\"}}\n");
            let (first, rest) = said.as_bytes().split_at(said.len().min(ANSWER + 1));
            let mut wrote = (&theirs).write_all(first);
            if rest.is_empty() && ends {
                wrote = wrote.and_then(|()| theirs.shutdown(std::net::Shutdown::Write));
            }
            let answer = asks.join().unwrap();
            if !rest.is_empty() {
                assert!(start.elapsed() < LONG / 2, "it did not stop by itself");
                wrote = wrote.and_then(|()| (&theirs).write_all(rest));
                assert!(wrote.is_err(), "somebody still reads");
            }
            if let Err(e) = wrote {
                // macOS says the second if the other end closes at that moment.
                let gone = [ErrorKind::BrokenPipe, ErrorKind::NotConnected].contains(&e.kind());
                assert!(gone && answer.is_err(), "{e:?}, {answer:?}");
            }
            answer
        })
    }

    #[test]
    fn an_answer_is_taken_only_whole_and_as_agreed() {
        let secret = Secret::of("floor", "sign-in=THE-SECRET");
        for s in [&secret, &None] {
            let said = line(s.as_ref());
            assert_eq!(&answered(&said, true, LONG).unwrap(), s);
            // Cut off, and with something behind it.
            let cut = said.trim_end();
            assert!(answered(cut, true, LONG).is_err());
            assert!(answered(&format!("{said}x"), true, LONG).is_err());
            assert!(answered(&format!("{said}\n"), true, LONG).is_err());
        }
        for bad in [
            "",
            "{}",
            r#"{"sign_in":{}}"#,
            r#"{"sign_in":[null]}"#,
            r#"{"sign_in":{"fragment":7}}"#,
            r#"{"sign_in":{"fragment":""}}"#,
            r#"{"sign_in":{"fragment":"auth=THE-SECRET"}}"#,
            r#"{"sign_in":{"fragment":null},"more":1}"#,
            r#"{"answer":{"fragment":null}}"#,
            r#"{"refused":{"code":"unknown_kind","text":"THE-SECRET"}}"#,
            r#"{"refused":{"code":"THE-SECRET","text":""}}"#,
        ] {
            let why = answered(&format!("{bad}\n"), true, LONG).expect_err(bad);
            assert!(!why.contains("SECRET"), "{why}");
        }
        let long = format!("{{\"sign_in\":{{\"x\":\"{}\"}}}}\n", "a".repeat(ANSWER));
        assert!(answered(&long, true, LONG).is_err());
    }

    /// Counts how often it is asked, and then does something. It leads to a Mac that says there is nothing to sign in with.
    struct Way<'a>(&'a (dyn Fn(Option<&Between>) + Send + Sync), Option<Code>);

    impl Road for Way<'_> {
        fn open_to(&self, only: Option<&Between>) -> Result<Box<dyn Stream>, Refused> {
            (self.0)(only);
            if let Some(code) = self.1 {
                return Err(Refused::new(code, "THE-SECRET"));
            }
            let (ours, theirs) = UnixStream::pair().unwrap();
            std::thread::spawn(move || {
                let mut ask = String::new();
                (&theirs).read_to_string(&mut ask).unwrap();
                let _ = (&theirs).write_all(line(None).as_bytes());
            });
            Ok(Box::new(Socket(ours)))
        }
    }

    #[test]
    fn only_the_mac_of_the_click_is_asked() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        let joining = || keep::away(home).unwrap().unwrap().joining;
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let counts = |only: Option<&Between>| {
            let away = keep::away(home).unwrap().unwrap();
            assert_eq!(only, Some(&away.between));
            asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        };
        let ask = |way: &Way, joining: &str| fetch(way, home, joining, "floor", || LONG);
        let way = Way(&counts, None);
        assert_eq!(ask(&way, "x"), Err(No::Changed), "it has joined none");
        keep::has_joined(home, "one");
        let one = joining();
        assert_eq!(ask(&way, &one), Ok(None));
        for (code, no) in [
            (Code::OtherMac, No::Changed),
            (
                Code::Unavailable,
                No::Why("there is no connection to the other Mac"),
            ),
        ] {
            assert_eq!(ask(&Way(&counts, Some(code)), &one), Err(no));
        }
        // While the stream is opened, it leaves and joins the same Mac again.
        let again = |_: Option<&Between>| keep::has_joined(home, "two");
        assert_eq!(ask(&Way(&again, None), &one), Err(No::Changed));
        let before = asked.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(ask(&way, &one), Err(No::Changed));
        let now = asked.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(now, before, "not even asked");
    }

    /// Whether Laptop may sign off, and whether it is approved.
    struct Laptop(Arc<(AtomicBool, AtomicBool)>);

    impl Approved for Laptop {
        fn while_approved<T>(&self, id: &str, f: impl FnOnce(&Mac) -> T) -> Option<T> {
            let mac = Mac {
                name: "Laptop".into(),
                sign_off: self.0 .0.load(SeqCst),
            };
            (id == LAPTOP && self.0 .1.load(SeqCst)).then(|| f(&mac))
        }
    }

    type Makes = dyn Fn(&str, &str) -> Result<Option<Secret>, Refused> + Send + Sync;

    /// Tools that make a sign-in like this.
    struct Tools(Box<Makes>);

    impl Site for Tools {
        fn at(&self, _: &str) -> Result<At, Refused> {
            unreachable!()
        }
        fn sign_in(&self, mac: &str, tool: &str) -> Result<Option<Secret>, Refused> {
            (self.0)(mac, tool)
        }
    }

    /// The line with which Tower answers Laptop.
    fn tower_says(
        laptop: &Arc<(AtomicBool, AtomicBool)>,
        tool: &str,
        makes: impl Fn(&str, &str) -> Result<Option<Secret>, Refused> + Send + Sync + 'static,
    ) -> String {
        let (_dir, r) = runner();
        let records = Records::new(r, Laptop(laptop.clone()), TOWER.into());
        let records = records.showing(Some(Arc::new(Tools(Box::new(makes)))));
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        let ask = json!({ "sign_in": { "tool": tool } });
        ours.write_all(format!("{ask}\n").as_bytes()).unwrap();
        ours.shutdown(std::net::Shutdown::Write).unwrap();
        records.serve(LAPTOP, 1, Box::new(Socket(theirs)));
        let mut said = String::new();
        ours.read_to_string(&mut said).unwrap();
        said
    }

    #[test]
    fn the_mac_with_the_records_gives_one_only_to_a_mac_that_may_have_it_at_the_end_too() {
        let laptop =
            |signs, approved| Arc::new((AtomicBool::new(signs), AtomicBool::new(approved)));
        let floor = |_: &str, tool: &str| Ok(Secret::of(tool, "sign-in=THE-SECRET"));
        let rulebook = |_: &str, tool: &str| Ok(Secret::of(tool, "setup=THE-SECRET"));
        let gives = |f: &str| format!("{{\"sign_in\":{{\"fragment\":\"{f}\"}}}}\n");
        let none = "{\"sign_in\":{\"fragment\":null}}\n";
        let refused = |said: String, code: &str| {
            let named = said.contains(&format!("\"code\":\"{code}\""));
            assert!(named && !said.contains("SECRET"), "{said}");
        };
        let as_laptop = |mac: &str, tool: &str| {
            assert_eq!((mac, tool), (LAPTOP, "floor"));
            Ok(None)
        };
        assert_eq!(tower_says(&laptop(false, true), "floor", as_laptop), none);
        let said = tower_says(&laptop(false, true), "floor", floor);
        assert_eq!(said, gives("sign-in=THE-SECRET"));
        let said = tower_says(&laptop(true, true), "rulebook", rulebook);
        assert_eq!(said, gives("setup=THE-SECRET"));

        // Not even asked: a new set-up link would end the one before.
        let never = |_: &str, _: &str| panic!("the tool is asked");
        let said = tower_says(&laptop(false, true), "rulebook", never);
        assert_eq!(said, none);
        let said = tower_says(&laptop(true, false), "floor", never);
        refused(said, "not_approved");

        // While the tool makes one, the right to sign off is taken away, or all of it.
        let l = laptop(true, true);
        let of = l.clone();
        let said = tower_says(&l, "rulebook", move |mac, tool| {
            of.0.store(false, SeqCst);
            rulebook(mac, tool)
        });
        assert_eq!(said, none);
        let l = laptop(true, true);
        let of = l.clone();
        let said = tower_says(&l, "floor", move |mac, tool| {
            of.1.store(false, SeqCst);
            floor(mac, tool)
        });
        refused(said, "not_approved");
        let silent = |_: &str, _: &str| Err(Refused::new(Code::Unavailable, "none"));
        refused(
            tower_says(&laptop(true, true), "floor", silent),
            "unavailable",
        );
    }

    /// Before an update, for one. What a tool has made by then goes nowhere.
    #[test]
    fn a_mac_that_stops_answering_while_the_tool_makes_one_gives_none() {
        let (_dir, r) = runner();
        let r = Arc::new(r);
        let laptop = Laptop(Arc::new((AtomicBool::new(true), AtomicBool::new(true))));
        let its = r.clone();
        let site = Tools(Box::new(move |_, tool| {
            its.give_answers(false);
            Ok(Secret::of(tool, "sign-in=THE-SECRET"))
        }));
        let records = Records::new(r, laptop, TOWER.into()).showing(Some(Arc::new(site)));
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        ours.write_all(b"{\"sign_in\":{\"tool\":\"floor\"}}\n")
            .unwrap();
        ours.shutdown(std::net::Shutdown::Write).unwrap();
        records.serve(LAPTOP, 1, Box::new(Socket(theirs)));
        let mut said = String::new();
        ours.read_to_string(&mut said).unwrap();
        assert!(said.starts_with("{\"refused\":"), "{said}");
        assert!(!said.contains("SECRET"), "{said}");
    }

    #[test]
    fn nobody_waits_longer_than_the_click() {
        let start = Instant::now();
        let said = line(None);
        assert!(answered(&said, false, Duration::from_millis(200)).is_err());
        assert!(start.elapsed() < LONG / 2);
    }
}
