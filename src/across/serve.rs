//! The Mac with the records answers a stream of another Mac: parts 1, 5 and 8.
//!
//! The link calls [`Records::serve`] on a thread of its own for each stream, with the key that the connection has proved.

use super::calls::{steady, Became, No};
use super::check::{is_number, Approved, Check, Code, Refused, LINE};
use super::link::Stream;
use super::list::Lists;
use super::run::Runner;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::sync::Mutex;
use std::time::Duration;

/// So long may a Mac be away before its commands that wait are ended, in milliseconds.
const AWAY: i64 = 120_000;
/// Until the end of a call, whenever that is.
const TO_THE_END: Duration = Duration::from_secs(365 * 24 * 3600);

pub struct Records<A> {
    pub runner: Runner,
    pub macs: A,
    /// The id of this Mac, from `mac.json`.
    pub me: String,
    /// The Macs that are not connected, and since when, by [`steady`].
    away: Mutex<BTreeMap<String, i64>>,
}

#[derive(Deserialize)]
struct Ask {
    number: String,
    age: Option<u64>,
    #[serde(default)]
    wait: bool,
}

#[derive(Deserialize)]
struct Of {
    number: String,
}

/// A line, and what follows it.
type Answer = (Value, Vec<Vec<u8>>);

impl<A: Approved + Sync> Records<A> {
    pub fn new(runner: Runner, macs: A, me: String) -> Records<A> {
        Records {
            runner,
            macs,
            me,
            away: Mutex::default(),
        }
    }

    /// Answers one stream, of which nothing was read yet. **A call runs to its end whatever becomes of the stream.**
    pub fn serve(&self, mac: &str, mut stream: Box<dyn Stream>) {
        let came = steady();
        let mut line = vec![];
        // One more than it may be, to see that it is longer.
        let most = LINE as u64 + 2;
        let read = BufReader::new(&mut stream)
            .take(most)
            .read_until(b'\n', &mut line);
        if read.is_err() || line.is_empty() {
            return;
        }
        let whole = line.pop_if(|b| *b == b'\n').is_some();
        let mut send = |(line, rest): Answer| {
            let mut write = || {
                stream.write_all(format!("{line}\n").as_bytes())?;
                rest.iter().try_for_each(|r| stream.write_all(r))?;
                stream.finish()
            };
            // The other Mac asks again by the number.
            let _ = write();
        };
        if !whole && line.len() <= LINE {
            // Cut off on its way. Nobody reads an answer.
            return;
        }
        // Only its kind is looked at here. The check reads a call itself.
        let kind = serde_json::from_slice::<BTreeMap<String, Value>>(&line).ok();
        let kind = kind
            .filter(|k| k.len() == 1)
            .and_then(|mut k| k.pop_first());
        match kind {
            Some((kind, with)) if kind != "call" => {
                let said = self.other(mac, &kind, with);
                send(said.unwrap_or_else(|r| (json!({ "refused": r }), vec![])));
            }
            _ => self.call(mac, &line, came, send),
        }
    }

    fn call(&self, mac: &str, line: &[u8], came: i64, mut send: impl FnMut(Answer)) {
        let check = Check {
            lists: Lists::built_in(),
            me: &self.me,
            macs: &self.macs,
        };
        let refused = |r: Refused| (json!({ "refused": r }), vec![]);
        let call = match check.call(mac, line, |a| self.runner.note(a)) {
            Ok(call) => call,
            Err(No::Refused(r)) => return send(refused(r)),
            // As if it had asked.
            Err(No::Known(number, became)) => return send(answer(&number, became)),
        };
        std::thread::scope(|s| {
            let runs = s.spawn(|| self.runner.run(&call, came));
            // An agent tool has answered before its server has ended.
            let calls = &self.runner.calls;
            let became = calls.became(mac, call.number(), None, TO_THE_END);
            if became == Became::Never {
                if let Ok(Err(r)) = runs.join() {
                    return send(refused(r));
                }
            }
            send(answer(call.number(), became));
        });
    }

    fn other(&self, mac: &str, kind: &str, with: Value) -> Result<Answer, Refused> {
        self.macs
            .while_approved(mac, |_| ())
            .ok_or_else(super::check::not_approved)?;
        let calls = &self.runner.calls;
        let cannot = |e| {
            let why = format!("This cannot be written down there: {e}");
            Refused::new(Code::Unavailable, why)
        };
        let line = match kind {
            "ask" => {
                let ask: Ask = read(with)?;
                number(&ask.number)?;
                let wait = if ask.wait { TO_THE_END } else { Duration::ZERO };
                let became = calls.became(mac, &ask.number, ask.age, wait);
                return Ok(answer(&ask.number, became));
            }
            "stop" => {
                let of: Of = read(with)?;
                number(&of.number)?;
                // It can overtake its call, which has a stream of its own. This notes a number that is not known, so that it never runs.
                calls.became(mac, &of.number, None, Duration::ZERO);
                calls.unwanted(mac, &of.number).map_err(cannot)?;
                let why = "The command was ended on its own Mac";
                json!({ "stopped": self.runner.stop(mac, &of.number, why) })
            }
            "got" => {
                let of: Of = read(with)?;
                number(&of.number)?;
                calls.got(mac, &of.number).map_err(cannot)?;
                json!({ "got": true })
            }
            "list" => {
                let (commands, pages) = Lists::texts();
                let agents = self.runner.offers(Lists::built_in());
                json!({ "list": { "commands": commands, "pages": pages, "agents": agents } })
            }
            // To read a page and to sign in: DEV-1998. Also whatever a newer Millryte has.
            _ => {
                let why = "This kind of exchange is not known there";
                return Err(Refused::new(Code::UnknownKind, why));
            }
        };
        Ok((line, vec![]))
    }

    /// Said by the link, at each change.
    pub fn connected(&self, mac: &str, yes: bool) {
        let mut away = self.away.lock().unwrap();
        if yes {
            away.remove(mac);
        } else {
            away.entry(mac.into()).or_insert_with(steady);
        }
    }

    /// Said by the link, once this Mac is not approved any more.
    pub fn removed(&self, mac: &str) {
        self.away.lock().unwrap().remove(mac);
        let why = "This Mac is not approved there any more";
        self.runner.stop_all_of(mac, why);
    }

    /// Every few seconds: ends what waits for a Mac that has been away for too long.
    pub fn look(&self) {
        self.look_at(steady());
    }

    fn gone(&self, now: i64) -> Vec<String> {
        let away = self.away.lock().unwrap();
        let long = away.iter().filter(|(_, since)| now - **since >= AWAY);
        long.map(|(mac, _)| mac.clone()).collect()
    }

    fn look_at(&self, now: i64) {
        for mac in self.gone(now) {
            let why = "This Mac was not connected for two minutes, so the command was ended. Start it again";
            self.runner.stop_all_of(&mac, why);
        }
    }
}

fn read<T: serde::de::DeserializeOwned>(with: Value) -> Result<T, Refused> {
    serde_json::from_value(with)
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
    let mut rest = vec![];
    let state = match became {
        Became::Running => "running",
        Became::Never => "never",
        Became::Unknown => "unknown",
        Became::TooOld => "too_old",
        Became::Stopped(why) => {
            line["text"] = json!(why);
            "stopped"
        }
        Became::Ended(e) => {
            line["exit"] = json!(e.exit);
            line["files"] = json!([]);
            (line["stdout"], line["stderr"]) = (json!(e.sizes.0), json!(e.sizes.1));
            match e.said {
                Some((out, err)) => rest = vec![out, err],
                None if e.too_large => line["too_large"] = json!(true),
                // Too old to be kept. The sizes alone would announce bytes that do not come.
                None => line["gone"] = json!(true),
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
    use super::super::run::tests::{in_time, runner};
    use super::*;
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;
    use std::time::Instant;

    pub(in crate::across) const LAPTOP: &str =
        "3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a";
    const DESK: &str = "d35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35c";
    const TOWER: &str = "c01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01d";

    pub(in crate::across) struct Macs(Mutex<Vec<&'static str>>);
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
            let (dir, r) = runner();
            let macs = Macs(Mutex::new(vec![LAPTOP, DESK]));
            Place {
                dir,
                records: Arc::new(Records::new(r, macs, TOWER.into())),
                _in_time: in_time(),
            }
        }

        /// The stand-in for the link: the end of the other Mac.
        fn open(&self, mac: &'static str) -> UnixStream {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let records = self.records.clone();
            std::thread::spawn(move || records.serve(mac, Box::new(theirs)));
            ours
        }

        fn raw(&self, mac: &'static str, text: &[u8]) -> Vec<u8> {
            let mut s = self.open(mac);
            // The other end may have refused it before it was all there.
            let _ = s.write_all(text);
            let _ = s.shutdown(std::net::Shutdown::Write);
            let mut all = vec![];
            let _ = s.read_to_end(&mut all);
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
        let want = json!({ "answer": { "number": number_of(1), "state": "ended", "exit": 3, "stdout": 4, "stderr": 2,
            "files": [] } });
        let call = say(1, "echo out; echo e >&2; exit 3");
        assert_eq!(p.ask(call.clone()), (want.clone(), "out\ne\n".into()));
        // The same call again, and the question for it.
        assert_eq!(p.ask(call), (want.clone(), "out\ne\n".into()));
        let ask = json!({ "ask": { "number": number_of(1), "age": null } });
        assert_eq!(p.ask(ask.clone()), (want, "out\ne\n".into()));
        assert_eq!(p.starts(), 1);
        // It is not another Mac's.
        assert_eq!(p.ask_as(DESK, ask).0["answer"]["state"], "unknown");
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
        for (line, code) in [
            (command(1, "serve", json!([])), "not_allowed"),
            (json!({ "page": {} }), "unknown_kind"),
            (json!({ "sing": {} }), "unknown_kind"),
            (json!({ "ask": {} }), "malformed"),
            (json!({ "ask": { "number": "x", "age": 1 } }), "malformed"),
            (json!({ "stop": { "number": 7 } }), "malformed"),
            (json!({ "got": null }), "malformed"),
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

        // Its Mac is away.
        let _second = wait(2);
        p.records.connected(LAPTOP, false);
        p.records.look_at(steady() + AWAY);
        let said = became(2);
        assert_eq!(said["answer"]["state"], "stopped");
        assert!(said["answer"]["text"]
            .as_str()
            .unwrap()
            .contains("two minutes"));

        // Its Mac was removed. Another one's goes on.
        let _third = wait(3);
        p.records.removed(DESK);
        p.records.removed(LAPTOP);
        assert_eq!(became(3)["answer"]["state"], "stopped");
        drop(first);
    }

    #[test]
    fn a_stop_that_overtakes_its_call_keeps_it_from_running() {
        let p = Place::new();
        let stop = json!({ "stop": { "number": number_of(1) } });
        assert_eq!(p.ask(stop).0, json!({ "stopped": false }));
        p.write("inbox", "exec sleep 60");
        let said = p.ask(command(1, "inbox", json!([["--wait"]]))).0;
        assert_eq!(
            (&said["answer"]["state"], p.starts()),
            (&json!("unknown"), 0)
        );
    }

    #[test]
    fn a_mac_is_gone_after_two_minutes_and_not_after_a_short_break() {
        let p = Place::new();
        let r = &p.records;
        let start = steady();
        r.connected(LAPTOP, false);
        assert_eq!(r.gone(start + AWAY - 1), [""; 0]);
        std::thread::sleep(Duration::from_millis(20));
        // Said twice, it counts from the first time.
        let first = steady();
        r.connected(LAPTOP, false);
        assert_eq!(r.gone(first + AWAY - 1), [LAPTOP]);
        r.connected(LAPTOP, true);
        assert_eq!(r.gone(first + AWAY * 2), [""; 0]);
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
        let ended = |too_large| {
            Became::Ended(super::super::calls::Ended {
                exit: 0,
                sizes: (7, 1),
                said: None,
                too_large,
            })
        };
        let (line, rest) = answer("1", ended(true));
        assert_eq!(
            (&line["answer"]["too_large"], rest.len()),
            (&json!(true), 0)
        );
        let (line, rest) = answer("1", ended(false));
        assert_eq!((&line["answer"]["gone"], rest.len()), (&json!(true), 0));
        assert_eq!(answer("1", Became::TooOld).0["answer"]["state"], "too_old");
    }
}
