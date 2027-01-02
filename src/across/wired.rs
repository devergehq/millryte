//! Puts the link and [`Side`] together. The app gives one of these to its link.

use super::allele;
use super::check::{Code, Refused};
use super::link::{Answers, Calls, Tells};
use super::pages::{At, Site};
use super::pass;
use super::run::Tool;
use super::side::{Is, Side};
use super::sign_in::Secret;
use super::waker::Waker;
use crate::config::Config;
use crate::link::keep::{self, Role};
use crate::link::Handle;
use crate::status::{State, ToolStatus};
use crate::supervisor::Supervisor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// Until it is tried again to answer at `calls.sock`, after a full disk for example.
const AGAIN: Duration = Duration::from_secs(1);

pub struct Wired {
    home: PathBuf,
    side: Side,
    tools: Weak<Supervisor>,
    waker: Arc<Waker>,
    /// This Mac's agents are answered at `calls.sock`. That stays once it has begun: after this Mac has left the other one, no launcher
    /// asks there, and whoever does hears that it has not joined one.
    passes: Arc<Mutex<bool>>,
}

/// The page servers of this app.
struct Pages(Weak<Supervisor>);

impl Site for Pages {
    fn at(&self, tool: &str) -> Result<At, Refused> {
        let t = self.0.upgrade().and_then(|s| s.tool(tool));
        let why = || format!("{tool} is not in Millryte there");
        where_is(&t.ok_or_else(|| Refused::new(Code::Unavailable, why()))?)
    }
    fn sign_in(&self, mac: &str, tool: &str) -> Result<Option<Secret>, Refused> {
        let links = self.0.upgrade().and_then(|s| s.links());
        let got = links
            .ok_or("Millryte is still starting")
            .and_then(|l| l.for_mac(mac, tool));
        let no = |why| format!("There is no sign-in there: {why}");
        got.map_err(|why| Refused::new(Code::Unavailable, no(why)))
    }
}

/// While a tool runs, the app has its port. At any other time that could be somebody else's.
fn where_is(t: &ToolStatus) -> Result<At, Refused> {
    let no = |why| Refused::new(Code::Unavailable, format!("{} {why}", t.title));
    if t.state != State::Running {
        return Err(no("does not run there at the moment"));
    }
    let host = t.address.strip_prefix("http://");
    let at = host.and_then(|host| {
        Some(At {
            port: host.rsplit_once(':')?.1.parse().ok()?,
            host: host.into(),
        })
    });
    at.ok_or_else(|| no("has no address there"))
}

impl Wired {
    /// Makes nothing yet.
    pub(crate) fn of(config: &Config, tools: &Arc<Supervisor>) -> Wired {
        let tool = |t: &crate::config::ToolConfig| {
            let (program, env) = (t.program.clone(), t.env.clone());
            (t.name.clone(), Tool { program, env })
        };
        let home = config.home.clone();
        let role = move || {
            Ok(match keep::role(&home)? {
                None => Is::Alone,
                Some((Role::Records, me)) => Is::Records(me),
                Some((Role::Joined, _)) if keep::is_moving(&home)? => Is::Moving,
                Some((Role::Joined, _)) => Is::Joined,
            })
        };
        Wired {
            home: config.home.clone(),
            side: Side::new(
                config.home.clone(),
                config.tools.iter().map(tool).collect(),
                role,
                Some(Arc::new(Pages(Arc::downgrade(tools)))),
            ),
            tools: Arc::downgrade(tools),
            waker: Arc::new(Waker::new(config.home.clone(), allele::socket(config))),
            passes: Arc::default(),
        }
    }

    fn pass_on(&self, link: &Handle) {
        if std::mem::replace(&mut *self.passes.lock().unwrap(), true) {
            return;
        }
        let begin = |home: &PathBuf, link: &Handle| {
            pass::serve(home, Arc::new(pass::hello), Arc::new(link.clone()))
        };
        let Err(e) = begin(&self.home, link) else {
            return;
        };
        crate::tell!("millryte: calls.sock cannot be made yet, trying again: {e}");
        let (home, link, passes) = (self.home.clone(), link.clone(), self.passes.clone());
        let tries = move || {
            while link.joined() {
                std::thread::sleep(AGAIN);
                if begin(&home, &link).is_ok() {
                    return;
                }
            }
            *passes.lock().unwrap() = false;
        };
        if std::thread::Builder::new().spawn(tries).is_err() {
            *self.passes.lock().unwrap() = false;
        }
    }
}

impl Calls for Wired {
    fn answers(&self, link: &Handle) -> Result<Arc<dyn Answers>, String> {
        Ok(self.side.answers(link.clone())?)
    }
    fn role_changed(&self, link: &Handle) {
        if let Some(t) = self.tools.upgrade() {
            t.role_changed();
        }
        // Agents wait for this, and removing the answers can take a while.
        if link.joined() {
            self.pass_on(link);
        }
        self.records(link);
        self.side.role_changed();
    }
    fn records(&self, link: &Handle) {
        let shows = link.clone();
        let shows = move |what| shows.shows(what);
        self.waker.look(Arc::new(link.clone()), Arc::new(shows));
    }
    fn sessions(&self) -> Result<Tells, String> {
        self.waker.tells()
    }
    fn before_joining(&self) -> Result<(), String> {
        self.side.before_joining()
    }
    fn take_in(&self, from: &Path) -> Result<(), String> {
        self.side.take_in(from)
    }
    fn ending(&self) {
        // The last answers to other Macs first: all of this has six seconds. A `sessions.sock` that stays goes at the next start.
        self.side.ending();
        self.waker.ending();
    }
}

#[cfg(test)]
mod tests {
    use super::super::link::Stream;
    use super::super::sessions::{Named, NoWay, Others};
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    struct Nobody;

    impl Others for Nobody {
        fn all(&self) -> Vec<Named> {
            vec![]
        }
        fn open(&self, _: &str) -> Result<Box<dyn Stream>, NoWay> {
            Err(NoWay::NotApproved)
        }
        fn may_sign_off(&self, _: &str) -> Option<bool> {
            None
        }
    }

    fn within_20_s(f: impl Fn() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(20);
        while !f() {
            if Instant::now() > end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    /// Otherwise calls that still run would have no time left, and their answers would not go out.
    #[test]
    fn at_the_end_the_answers_do_not_wait_for_a_store_that_another_program_has() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_owned();
        let (book, _) = keep::begin(&home, "Tower").unwrap();
        keep::save(&home, &book).unwrap();
        let w = Wired {
            side: Side::new(home.clone(), Default::default(), || Ok(Is::Alone), None),
            tools: Weak::new(),
            waker: Arc::new(Waker::new(home.clone(), home.join("a.sock"))),
            passes: Arc::default(),
            home: home.clone(),
        };
        w.waker.look(Arc::new(Nobody), Arc::new(|_| {}));
        let other = rusqlite::Connection::open(home.join("notices.db")).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        // One notice fails, and from then on the store is tried.
        let a = w.waker.allele().unwrap();
        a.known.full(true);
        assert!(a.known.note("floor:1").is_err());
        assert!(within_20_s(|| w.waker.tries().0), "it is not tried");
        // Longer than this test: only the end of the other program lets a try go on.
        a.known.sql("PRAGMA busy_timeout = 120000");
        a.known.full(false);
        // The next one waits for the other program, and a try waits behind it.
        let waits = {
            let a = a.clone();
            std::thread::spawn(move || a.known.note("floor:2"))
        };
        // A try that was refused at once can still hold it for a moment.
        assert!(
            within_20_s(|| {
                std::thread::sleep(Duration::from_millis(100));
                (0..20).all(|_| {
                    std::thread::sleep(Duration::from_millis(5));
                    w.waker.tries().1
                })
            }),
            "no try waits"
        );
        let first = std::thread::scope(|s| {
            s.spawn(|| w.ending());
            let first = within_20_s(|| w.side.is_ending());
            // Before anything can fail, or this would wait for the two minutes.
            other.execute_batch("ROLLBACK").unwrap();
            first
        });
        assert!(first, "the answers wait for the store");
        assert_eq!(waits.join().unwrap(), Ok(()));
        assert!(!home.join("sessions.sock").exists());
    }

    #[test]
    fn a_tool_is_asked_for_a_page_only_while_it_runs() {
        let tool = |state: &str| -> ToolStatus {
            serde_json::from_value(json!({ "name": "floor", "title": "Floor", "address": "http://floor.localhost:4777",
                "state": state, "summary": "", "reason": null, "note": null, "needs_attention": false, "pid": null,
                "version": null, "last_use": null, "unsent": false, "stand_in": false, "log": "" }))
            .unwrap()
        };
        let at = where_is(&tool("running")).unwrap();
        assert_eq!((&*at.host, at.port), ("floor.localhost:4777", 4777));
        for state in [
            "starting",
            "stopping",
            "stopped",
            "restarting",
            "gave_up",
            "refused",
            "port_taken",
            "missing",
            "elsewhere",
        ] {
            let said = where_is(&tool(state)).err().expect(state);
            let why = "Floor does not run there at the moment. Nothing was done.";
            assert_eq!((said.code, &*said.text), (Code::Unavailable, why));
        }
    }
}
