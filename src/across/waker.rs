//! Has `sessions.sock` there as long as this Mac has the records, part 9, and what a joined Mac needs to answer for its own sessions.
//!
//! **Without `notices.db` there is neither.** It says what was typed already, and without it a notice could be typed twice. It is never
//! deleted or replaced here. It is tried again, and the tools keep their notices meanwhile. If that lasts, the user is told.
//!
//! **One that stops working after it was opened** stops only the notices to the sessions of this Mac. So `sessions.sock` stays. The first
//! notice that fails begins the same tries, and the user is told in the same way.

use super::allele::{self, Allele};
use super::link::Tells;
use super::notices::Notices;
use super::sessions::{self, Named, Others, Serving, Sessions};
use crate::link::keep::{self, Role};
use crate::link::words;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
struct Pace {
    /// Until the first new try. Each wait is twice the one before.
    first: Duration,
    most: Duration,
    /// Until the user is told.
    tells: Duration,
}

const PACE: Pace = Pace {
    first: Duration::from_secs(1),
    most: Duration::from_secs(30),
    tells: Duration::from_secs(60),
};

/// Shows a sentence with the other Macs for as long as it is so, or takes it away.
pub type Shows = Arc<dyn Fn(Option<String>) + Send + Sync>;

pub struct Waker {
    home: PathBuf,
    /// Allele's socket, or a test copy's stand-in for it.
    at: PathBuf,
    pace: Pace,
    allele: Mutex<Option<Arc<Allele>>>,
    now: Mutex<Now>,
}

#[derive(Default)]
struct Now {
    serving: Option<Serving>,
    /// A thread tries again.
    tries: bool,
    /// The app ends, and nothing begins any more.
    ends: bool,
}

/// Which file is in the way, and why.
struct Wrong(&'static str, String);

/// Whether that stops the notices to the sessions of all Macs.
type All = bool;

impl Waker {
    /// Makes nothing yet.
    pub fn new(home: PathBuf, at: PathBuf) -> Waker {
        Waker {
            home,
            at,
            pace: PACE,
            allele: Mutex::default(),
            now: Mutex::default(),
        }
    }

    /// The one of this Mac. Both roles use the same, because there may be only one that knows what is with Allele now.
    pub(super) fn allele(&self) -> Result<Arc<Allele>, String> {
        let mut has = self.allele.lock().unwrap();
        if let Some(a) = &*has {
            return Ok(a.clone());
        }
        let known = Notices::open(&self.home)?;
        let a = Arc::new(Allele::new(Some(self.at.clone()), known, allele::PACE));
        *has = Some(a.clone());
        Ok(a)
    }

    /// On a joined Mac: answers one question of the Mac with the records.
    pub fn tells(&self) -> Result<Tells, String> {
        let a = self.allele()?;
        Ok(Arc::new(move |stream| sessions::answer(&a, stream)))
    }

    fn begin(&self, others: &Arc<dyn Others>) -> Result<Serving, Wrong> {
        let here = self.allele().map_err(|e| Wrong("notices.db", e))?;
        let home = self.home.clone();
        let me = move || match keep::me(&home) {
            Ok(Some((Role::Records, id, name))) => Ok(Named { id, name }),
            Ok(_) => Err("The records are on another Mac now".into()),
            Err(e) => Err(format!("mac.json cannot be read there: {e}")),
        };
        let all = Sessions::new(Box::new(me), here, others.clone(), sessions::PACE);
        let bad = |e: std::io::Error| Wrong("sessions.sock", format!("it cannot be made: {e}"));
        sessions::serve(&self.home, Arc::new(all)).map_err(bad)
    }

    /// What `mac.json` says now is so afterwards, or an error says what is in the way.
    fn follow(
        self: &Arc<Self>,
        now: &mut Now,
        others: &Arc<dyn Others>,
        shows: &Shows,
    ) -> Result<(), (Wrong, All)> {
        if now.ends {
            return Ok(());
        }
        let role = keep::me(&self.home).map_err(|e| (Wrong("mac.json", e.to_string()), true))?;
        match role.map(|(role, ..)| role) {
            Some(Role::Records) => {
                if now.serving.is_none() {
                    now.serving = Some(self.begin(others).map_err(|w| (w, true))?);
                }
            }
            is => {
                now.serving = None;
                // From an app that was killed while it had the records. A tool uses it whenever it exists.
                let _ = std::fs::remove_file(sessions::file(&self.home));
                if is.is_none() {
                    return Ok(());
                }
            }
        }
        let bad = |e| (Wrong("notices.db", e), false);
        let allele = self.allele().map_err(bad)?;
        self.hears(&allele, others, shows);
        allele.known.works().map_err(bad)
    }

    /// From now on it looks by itself when the store stops working.
    fn hears(self: &Arc<Self>, allele: &Allele, others: &Arc<dyn Others>, shows: &Shows) {
        let (me, others, shows) = (Arc::downgrade(self), others.clone(), shows.clone());
        allele.known.on_failure(move || {
            let (me, others, shows) = (me.clone(), others.clone(), shows.clone());
            let looks = move || {
                if let Some(me) = me.upgrade() {
                    me.look(others, shows)
                }
            };
            // The notice that has failed does not wait for it.
            std::thread::Builder::new().spawn(looks).is_ok()
        });
    }

    /// The role has changed, the app starts, or the store has stopped working. It can wait for the disk.
    pub fn look(self: &Arc<Self>, others: Arc<dyn Others>, shows: Shows) {
        let mut now = self.now.lock().unwrap();
        let Err((Wrong(file, why), _)) = self.follow(&mut now, &others, &shows) else {
            return;
        };
        if std::mem::replace(&mut now.tries, true) {
            return;
        }
        crate::tell!("millryte: agents are not told of new posts and questions yet, trying again: {file}: {why}");
        let (me, pace) = (Arc::downgrade(self), self.pace);
        let tries = move || {
            let (began, mut wait) = (Instant::now(), pace.first);
            loop {
                std::thread::sleep(wait);
                wait = (wait * 2).min(pace.most);
                let Some(me) = me.upgrade() else { return };
                let mut now = me.now.lock().unwrap();
                match me.follow(&mut now, &others, &shows) {
                    Ok(()) => {
                        now.tries = false;
                        if !now.ends {
                            shows(None);
                            crate::tell!(
                                "millryte: agents are told of new posts and questions again"
                            );
                        }
                        return;
                    }
                    Err((Wrong(file, _), all)) if began.elapsed() >= pace.tells => {
                        shows(Some(words::not_told(file, all)))
                    }
                    Err(_) => {}
                }
            }
        };
        if std::thread::Builder::new().spawn(tries).is_err() {
            // With the next change of the role, or the next notice that fails.
            now.tries = false;
            if let Some(a) = &*self.allele.lock().unwrap() {
                a.known.unheeded();
            }
        }
    }

    /// Whether it goes on trying, and whether it waits for the disk just now.
    #[cfg(test)]
    pub(super) fn tries(&self) -> (bool, bool) {
        match self.now.try_lock() {
            Ok(now) => (now.tries, false),
            Err(_) => (true, true),
        }
    }

    /// The app ends. It waits for a try that has begun. That one can wait behind notices, each for five seconds if another program has the store.
    pub fn ending(&self) {
        let mut now = self.now.lock().unwrap();
        now.ends = true;
        now.serving = None;
    }
}

#[cfg(test)]
mod tests {
    use super::super::link::Stream;
    use super::super::sessions::NoWay;
    use super::*;
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::path::Path;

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

    struct Home {
        dir: tempfile::TempDir,
        waker: Arc<Waker>,
        shown: Arc<Mutex<Vec<Option<String>>>>,
    }

    impl Home {
        fn new() -> Home {
            let dir = tempfile::tempdir().unwrap();
            let quick = Pace {
                first: Duration::from_millis(20),
                most: Duration::from_millis(50),
                tells: Duration::from_millis(200),
            };
            let waker = Waker {
                pace: quick,
                ..Waker::new(dir.path().into(), dir.path().join("a.sock"))
            };
            Home {
                dir,
                waker: Arc::new(waker),
                shown: Arc::default(),
            }
        }
        fn at(&self) -> &Path {
            self.dir.path()
        }
        fn has_records(&self) {
            let (b, _) = keep::begin(self.at(), "Tower").unwrap();
            keep::save(self.at(), &b).unwrap();
        }
        fn look(&self) {
            let shown = self.shown.clone();
            let shows = move |s| shown.lock().unwrap().push(s);
            self.waker.look(Arc::new(Nobody), Arc::new(shows));
        }
        fn is_there(&self) -> bool {
            self.at().join("sessions.sock").exists()
        }
        fn list(&self) -> Value {
            let mut c = UnixStream::connect(self.at().join("sessions.sock")).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
            c.write_all(b"{\"op\":\"sessions_list\"}\n").unwrap();
            let mut said = String::new();
            BufReader::new(c).read_line(&mut said).unwrap();
            serde_json::from_str(&said).unwrap()
        }
        fn until(&self, what: &str, f: impl Fn() -> bool) {
            let t = Instant::now();
            while !f() {
                assert!(t.elapsed() < Duration::from_secs(20), "{what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn the_socket_comes_and_goes_with_the_records_and_without_a_new_start() {
        let h = Home::new();
        assert_eq!(std::fs::read_dir(h.at()).unwrap().count(), 0);
        for _ in 0..2 {
            h.has_records();
            h.look();
            assert!(h.is_there());
            // Also with no other Mac. This one is in it, and its Allele does not run.
            let macs = h.list()["macs"].clone();
            assert_eq!(macs.as_array().unwrap().len(), 1);
            assert_eq!(
                (&macs[0]["name"], &macs[0]["reached"]),
                (&json!("Tower"), &json!(false))
            );
            std::fs::remove_file(h.at().join("mac.json")).unwrap();
            h.look();
            assert!(!h.is_there());
        }
        // One from an app that was killed.
        drop(std::os::unix::net::UnixListener::bind(h.at().join("sessions.sock")).unwrap());
        h.look();
        assert!(!h.is_there());
        h.has_records();
        h.look();
        h.waker.ending();
        assert!(!h.is_there());
        h.look();
        assert!(!h.is_there(), "the app ends");
    }

    #[test]
    fn without_its_store_nothing_is_there_and_the_user_is_told_until_it_is_well_again() {
        let h = Home::new();
        h.has_records();
        let store = h.at().join("notices.db");
        let bad = "no store at all ".repeat(512);
        std::fs::write(&store, &bad).unwrap();
        let began = Instant::now();
        h.look();
        // A second look begins no second thread.
        h.look();
        assert!(!h.is_there() && h.waker.tells().is_err());
        h.until("the user is not told", || {
            !h.shown.lock().unwrap().is_empty()
        });
        // A short trouble is not worth a word.
        assert!(began.elapsed() >= h.waker.pace.tells, "at once");
        assert_eq!(PACE.tells, Duration::from_secs(60));
        let said = h.shown.lock().unwrap()[0].clone().unwrap();
        assert!(said.contains("notices.db"), "{said}");
        assert_eq!(std::fs::read_to_string(&store).unwrap(), bad);
        std::fs::remove_file(&store).unwrap();
        h.until("it does not come back", || h.is_there());
        h.until("the sentence stays", || {
            h.shown.lock().unwrap().last() == Some(&None)
        });
        let ends = |s: &Option<String>| s.is_none();
        assert_eq!(
            h.shown.lock().unwrap().iter().filter(|s| ends(s)).count(),
            1
        );
        assert!(h.waker.tells().is_ok());
    }

    /// As on a full disk. The other Macs have a store of their own, so their agents are still told.
    #[test]
    fn a_store_that_stops_working_is_said_until_it_works_again() {
        let h = Home::new();
        h.has_records();
        h.look();
        let a = h.waker.allele().unwrap();
        // It can happen more than once.
        for n in 1..=2 {
            a.known.full(true);
            let began = Instant::now();
            assert!(a.known.note("floor:1").is_err());
            h.until("the user is not told", || {
                h.shown.lock().unwrap().last().is_some_and(Option::is_some)
            });
            assert!(began.elapsed() >= h.waker.pace.tells, "at once");
            let said = h.shown.lock().unwrap().last().cloned().unwrap();
            assert_eq!(said, Some(words::not_told("notices.db", false)));
            assert!(h.is_there(), "the other Macs need it");
            a.known.full(false);
            // Also if no notice comes any more.
            h.until("the sentence stays", || {
                h.shown.lock().unwrap().last() == Some(&None)
            });
            let ends = h
                .shown
                .lock()
                .unwrap()
                .iter()
                .filter(|s| s.is_none())
                .count();
            assert_eq!(ends, n);
        }
        assert_eq!(a.known.note("floor:1"), Ok(()));
    }

    /// Its own sessions only. The Mac with the records still tells all others.
    #[test]
    fn a_joined_mac_without_its_store_says_that_its_own_agents_are_not_told() {
        let h = Home::new();
        let (mut b, _) = keep::begin(h.at(), "Laptop").unwrap();
        b.role = Role::Joined;
        b.records = Some(keep::Records {
            id: "ab".repeat(32),
            name: "Tower".into(),
            host: "tower.local".into(),
            last: None,
            removed: false,
            more: serde_json::Map::new(),
        });
        keep::save(h.at(), &b).unwrap();
        let store = h.at().join("notices.db");
        std::fs::write(&store, "no store at all ".repeat(512)).unwrap();
        h.look();
        h.until("the user is not told", || {
            !h.shown.lock().unwrap().is_empty()
        });
        let said = h.shown.lock().unwrap()[0].clone();
        assert_eq!(said, Some(words::not_told("notices.db", false)));
        assert!(!h.is_there() && h.waker.tells().is_err());
        std::fs::remove_file(&store).unwrap();
        h.until("the sentence stays", || {
            h.shown.lock().unwrap().last() == Some(&None)
        });
        assert!(!h.is_there() && h.waker.tells().is_ok());
    }
}
