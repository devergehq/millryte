//! What the app holds of all this, and what happens to it when the role of this Mac changes or the app ends.
//!
//! **On a Mac without `mac.json` it makes nothing:** no file, no socket and no thread.
//!
//! A Mac with records that joins another one goes through three steps, and only the second decides:
//!
//! 1. `before_joining`: no call runs any more. Nothing is removed.
//! 2. `mac.json` is written with the new role.
//! 3. `role_changed`: the kept answers are removed, because nobody fetches them any more. **Again at each start on a joined Mac, until it
//!    has worked.**
//!
//! So whenever the app is killed, the next one finds a Mac with records and all its answers, or a joined one that removes them. The numbers
//! of the calls stay in both, and none runs twice.

use super::calls::{self, Calls};
use super::check::{Approved, Code, Refused};
use super::folder::Folders;
use super::pages::Site;
use super::run::{Runner, Tool};
use super::serve::Records;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Result as Io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

/// For calls that do not wait, before the app ends or this Mac joins another one.
const TO_END: Duration = Duration::from_secs(5);
/// How often it looks for commands that nobody listens to any more.
const LOOK: Duration = Duration::from_secs(5);
/// After so many looks it notes that the app runs, which the store wants to know once a minute.
const TICK: u32 = 12;
/// Until it is tried again to remove the answers.
const AGAIN: Duration = Duration::from_secs(60);

/// What `mac.json` says now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Is {
    /// There is none.
    Alone,
    /// With the id of this Mac.
    Records(String),
    Joined,
    /// Joined, and the records are being moved from or to this Mac. No call is run and no answer given out, as when it has joined. **But nothing is
    /// removed**: the answers move with the records, or this Mac gets them back.
    Moving,
}

type Role = dyn Fn() -> Io<Is> + Send + Sync;

pub struct Side(Arc<Inner>);

struct Inner {
    home: PathBuf,
    tools: Mutex<Option<BTreeMap<String, Tool>>>,
    role: Box<Role>,
    again: Duration,
    /// The tools' pages on this Mac.
    site: Option<Arc<dyn Site>>,
    /// Held while the runner is made, and while answers are removed. That can take seconds.
    making: Mutex<()>,
    now: Mutex<Now>,
}

#[derive(Default)]
struct Now {
    /// One for as long as the app runs, whatever the role does: two would not know of each other's calls.
    runner: Option<Arc<Runner>>,
    /// Why it runs no call at present, and what those that waited are told.
    closed: Option<(Refused, &'static str)>,
    /// The app ends, and nothing is opened again.
    ending: bool,
    /// This Mac has joined another one. A runner that is only made after that gives out no answers either.
    silent: bool,
    /// Something tries to remove the answers already.
    removing: bool,
    /// They have to be removed since its last try began.
    wanted: bool,
}

fn joins() -> (Refused, &'static str) {
    let why = "The records there are being moved";
    let stopped = "The records are being moved, so this was ended. Start it again";
    (Refused::new(Code::Moving, why), stopped)
}

fn ends() -> (Refused, &'static str) {
    let why = "Millryte is ending there";
    let stopped = "Millryte ended there, so this was ended. Start it again when it is back";
    (Refused::new(Code::Unavailable, why), stopped)
}

/// For tests.
fn step(at: &str) {
    crate::kill_here("side", at, || {});
}

impl Side {
    /// `role` reads `mac.json` anew each time.
    pub fn new(
        home: PathBuf,
        tools: BTreeMap<String, Tool>,
        role: impl Fn() -> Io<Is> + Send + Sync + 'static,
        site: Option<Arc<dyn Site>>,
    ) -> Side {
        Side(Arc::new(Inner {
            home,
            tools: Mutex::new(Some(tools)),
            role: Box::new(role),
            again: AGAIN,
            site,
            making: Mutex::default(),
            now: Mutex::default(),
        }))
    }

    /// What answers the streams of the other Macs. Made anew after each change of the role. **It can take five seconds**, because it first
    /// ends what an app before this one has left waiting.
    pub fn answers<A: Approved + Send + Sync + 'static>(
        &self,
        macs: A,
    ) -> Result<Arc<Records<A>>, String> {
        let _one = self.0.making.lock().unwrap();
        let me = match (self.0.role)() {
            Ok(Is::Records(me)) => me,
            Ok(_) => return Err("This Mac does not keep the records".into()),
            Err(e) => return Err(format!("mac.json cannot be read there: {e}")),
        };
        let runner = self.0.runner()?;
        let records = Arc::new(Records::new(runner, macs, me).showing(self.0.site.clone()));
        beat(&records);
        Ok(records)
    }

    /// Before `mac.json` is written with the role `joined`. **With an error the role must not change.** After it, `role_changed` has to come,
    /// also if nothing came of the change.
    pub fn before_joining(&self) -> Result<(), String> {
        let runner = {
            let mut now = self.0.now();
            if now.ending {
                return Err("Millryte is ending".into());
            }
            // Also for a runner that is being made at this moment.
            now.closed = Some(joins());
            now.runner.clone()
        };
        let (why, stopped) = joins();
        let over = runner.is_none_or(|r| r.close(why, stopped, TO_END));
        let ready = if over {
            self.0.nothing_is_left()
        } else {
            Err("A command from another Mac is still running. Try again in a minute".into())
        };
        match ready {
            Ok(()) => step("closed"),
            // Not on one that has joined a Mac before, and wants to join again.
            Err(_) => match (self.0.role)() {
                Ok(Is::Joined | Is::Moving) => self.0.shut(),
                _ => self.0.open(),
            },
        }
        ready
    }

    /// Look again: the role has changed, or a change was given up, or the app starts on a joined Mac.
    pub fn role_changed(&self) {
        self.0.look();
    }

    /// See `link::Calls::take_in`. Into the one store that is open here, or that is opened for it: a second one would not know of the first's
    /// calls. **Only while a move is open**: a Mac with its own records in use never takes in those of another one.
    pub fn take_in(&self, from: &Path) -> Result<(), String> {
        let _one = self.0.making.lock().unwrap();
        match (self.0.role)() {
            Ok(Is::Moving) => {}
            Ok(_) => return Err("No records are being moved to this Mac".into()),
            Err(e) => return Err(format!("mac.json cannot be read: {e}")),
        }
        self.0.runner()?.calls.take_in(from)
    }

    #[cfg(test)]
    pub(super) fn is_ending(&self) -> bool {
        self.0.now().ending
    }

    /// The app ends. Returns within `TO_END`, and at once if no call runs.
    pub fn ending(&self) {
        let (why, stopped) = ends();
        let runner = {
            let mut now = self.0.now();
            now.ending = true;
            now.closed = Some((why.clone(), stopped));
            now.runner.clone()
        };
        if let Some(r) = runner {
            r.close(why, stopped, TO_END);
        }
    }
}

impl Inner {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap()
    }

    /// Only with `making` held.
    fn runner(&self) -> Result<Arc<Runner>, String> {
        {
            let now = self.now();
            if now.ending {
                return Err("Millryte is ending there".into());
            }
            if let Some(r) = &now.runner {
                return Ok(r.clone());
            }
        }
        let calls = Arc::new(Calls::open(&self.home)?);
        // They go into the only runner there will be.
        let tools = self.tools.lock().unwrap().take().unwrap_or_default();
        let r = Arc::new(Runner::new(self.home.clone(), tools, calls));
        let mut now = self.now();
        now.runner = Some(r.clone());
        r.give_answers(!now.silent);
        // Said meanwhile. It has no calls yet, so this waits for none.
        if let Some((why, stopped)) = now.closed.clone() {
            r.close(why, stopped, Duration::ZERO);
        }
        Ok(r)
    }

    /// An app before this one can have been killed, and its commands went on. They would write into the records here after these have
    /// been given up. Without knowing, this Mac does not join.
    fn nothing_is_left(&self) -> Result<(), String> {
        let _one = self.making.lock().unwrap();
        let runner = self.now().runner.clone();
        let left = match runner {
            Some(r) => r.calls.left(),
            None => match calls::file(&self.home).try_exists() {
                Ok(true) => Calls::open(&self.home)?.left(),
                Ok(false) => return Ok(()),
                Err(e) => return Err(format!("calls.db cannot be read: {e}")),
            },
        };
        let left = left.map_err(|e| format!("calls.db cannot be read: {e}"))?;
        // Not only by its number, which can be another program's by now.
        if left.iter().any(|(tool, _)| tool.runs()) {
            let why = "A command from another Mac is still running, from before Millryte was started again. Try again in a minute";
            return Err(why.into());
        }
        Ok(())
    }

    fn open(&self) {
        let mut now = self.now();
        if now.ending {
            return;
        }
        now.closed = None;
        now.silent = false;
        if let Some(r) = &now.runner {
            r.give_answers(true);
            r.open();
        }
    }

    fn look(self: &Arc<Self>) {
        match (self.role)() {
            Ok(Is::Joined) => {
                self.shut();
                step("written");
                self.remove_answers();
                step("removed");
            }
            Ok(Is::Moving) => self.shut(),
            Ok(Is::Alone | Is::Records(_)) => self.open(),
            // Not taken for anything. What was closed stays so.
            Err(e) => crate::tell!("millryte: mac.json cannot be read: {e}"),
        }
    }

    /// No call is run, and no answer given out.
    fn shut(&self) {
        let mut now = self.now();
        now.silent = true;
        if !now.ending {
            now.closed = Some(joins());
        }
        if let Some(r) = &now.runner {
            // First, or one could still be given out while they are being removed.
            r.give_answers(false);
            let (why, stopped) = joins();
            r.close(why, stopped, Duration::ZERO);
        }
    }

    /// Now, and if that does not work, again each minute until it has.
    fn remove_answers(self: &Arc<Self>) {
        let Err(e) = self.try_to_remove() else { return };
        crate::tell!("millryte: answers to other Macs are still in calls.db, trying again: {e}");
        {
            let mut now = self.now();
            now.wanted = true;
            if std::mem::replace(&mut now.removing, true) {
                return;
            }
        }
        let (weak, again) = (Arc::downgrade(self), self.again);
        let tries = move || loop {
            std::thread::sleep(again);
            let Some(s) = weak.upgrade() else { return };
            s.now().wanted = false;
            let done = s.try_to_remove().is_ok();
            if s.no_more_tries(done) {
                return;
            }
        };
        if std::thread::Builder::new().spawn(tries).is_err() {
            // The next start tries it again.
            self.now().removing = false;
        }
    }

    /// Not if this Mac has joined another one again since that try began: whoever saw that has left it to these.
    fn no_more_tries(&self, done: bool) -> bool {
        let mut now = self.now();
        let over = done && !now.wanted;
        now.removing = !over;
        over
    }

    fn try_to_remove(&self) -> Result<(), String> {
        let _one = self.making.lock().unwrap();
        // It can keep the records again by now, and its answers are wanted then.
        match (self.role)() {
            Ok(Is::Joined) => {}
            Ok(_) => return Ok(()),
            Err(e) => return Err(e.to_string()),
        }
        let runner = self.now().runner.clone();
        let done = match runner {
            Some(r) => {
                r.tidy();
                r.calls.take_out_all_answers()
            }
            // Not made here: a Mac that never kept records has none.
            None if !calls::file(&self.home).exists() => return Ok(()),
            None => {
                // No tool of a call runs any more, or this Mac could not have joined.
                Folders::new(&self.home).tidy(&BTreeSet::new());
                Calls::open(&self.home)?.take_out_all_answers()
            }
        };
        done.map_err(|e| e.to_string())
    }
}

/// Goes on for as long as somebody has these.
fn beat<A: Approved + Send + Sync + 'static>(records: &Arc<Records<A>>) {
    let weak: Weak<Records<A>> = Arc::downgrade(records);
    let beats = move || {
        for n in 0u32.. {
            if n > 0 {
                std::thread::sleep(LOOK);
            }
            let Some(r) = weak.upgrade() else { return };
            r.look();
            // At once, too: an app before this one can have left a lot behind.
            if n % TICK == 0 {
                r.runner.tidy();
                if let Err(e) = r.runner.calls.tick() {
                    crate::tell!("millryte: calls.db cannot be written: {e}");
                }
            }
        }
    };
    if let Err(e) = std::thread::Builder::new().spawn(beats) {
        crate::tell!("millryte: commands that nobody listens to are not ended: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::super::calls::Became;
    use super::super::link::Socket;
    use super::super::run::tests::{in_time, tools_in};
    use super::super::serve::tests::{command, number_of, say, Macs, LAPTOP, TOWER};
    use super::*;
    use rusqlite::{Connection, OpenFlags};
    use serde_json::{json, Value};
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Instant;

    const LONG: Duration = Duration::from_secs(20);

    struct Mac {
        dir: tempfile::TempDir,
        role: Arc<Mutex<Is>>,
        _in_time: Arc<()>,
    }

    impl Mac {
        fn new(is: Is) -> Mac {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir(dir.path().join("home")).unwrap();
            Mac {
                dir,
                role: Arc::new(Mutex::new(is)),
                _in_time: in_time(),
            }
        }
        fn home(&self) -> PathBuf {
            self.dir.path().join("home")
        }
        fn becomes(&self, is: Is) {
            *self.role.lock().unwrap() = is;
        }
        /// A start of the app. The one before is gone once it is dropped, as if it had been killed there.
        fn app(&self) -> Side {
            let role = self.role.clone();
            let tools = tools_in(self.dir.path());
            let mut side = Side::new(
                self.home(),
                tools,
                move || Ok(role.lock().unwrap().clone()),
                None,
            );
            Arc::get_mut(&mut side.0).unwrap().again = Duration::from_millis(50);
            side
        }
        /// In the store, or still in a file of it. The files alone do not say that it is gone: when an app before this one closes the store,
        /// SQLite moves everything from one to the other, and whoever reads them one after the other can miss it in both.
        fn has_answers(&self) -> bool {
            let has = |f: &str| match std::fs::read(self.home().join(f)) {
                Ok(all) => all.windows(6).any(|w| w == b"Kuchen"),
                Err(e) if e.kind() == ErrorKind::NotFound => false,
                Err(e) => panic!("{f}: {e}"),
            };
            self.gives_cake() || has("calls.db") || has("calls.db-wal")
        }
        /// What SQLite says. It changes nothing.
        fn gives_cake(&self) -> bool {
            let db = self.home().join("calls.db");
            let db = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            db.busy_timeout(LONG).unwrap();
            let cake =
                "SELECT EXISTS (SELECT 1 FROM said WHERE instr(bytes, CAST('Kuchen' AS BLOB)))";
            db.query_row(cake, [], |r| r.get(0)).unwrap()
        }
        fn starts(&self) -> usize {
            let all = std::fs::read_to_string(self.dir.path().join("began"));
            all.unwrap_or_default().lines().count()
        }
        fn until(&self, what: impl Fn() -> bool) {
            let start = Instant::now();
            while !what() {
                // Longer than `LONG`: every program that a test starts waits for the disk, and that can be busy.
                assert!(start.elapsed() < 3 * LONG);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn records() -> Is {
        Is::Records(TOWER.into())
    }
    fn macs() -> Macs {
        Macs(Mutex::new(vec![LAPTOP]))
    }

    fn says(r: &Arc<Records<Macs>>, line: Value) -> (Value, String) {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        r.connected(1);
        let r = r.clone();
        std::thread::spawn(move || r.serve(LAPTOP, 1, Box::new(Socket(theirs))));
        ours.write_all(format!("{line}\n").as_bytes()).unwrap();
        // It can have answered and closed by now, and macOS refuses this then.
        let _ = ours.shutdown(std::net::Shutdown::Write);
        let mut all = String::new();
        Socket(ours).read_to_string(&mut all).unwrap();
        let (line, rest) = all.split_once('\n').expect("a line");
        (serde_json::from_str(line).unwrap(), rest.into())
    }
    fn cake() -> Value {
        say(1, "echo x >> began; echo Kuchen")
    }
    fn ask() -> Value {
        json!({ "ask": { "number": number_of(1), "age": 1 } })
    }

    #[test]
    fn a_mac_alone_gets_no_file() {
        let mac = Mac::new(Is::Alone);
        let app = mac.app();
        // Also when it wants to join another one and nothing comes of it.
        app.before_joining().unwrap();
        app.role_changed();
        assert!(app.answers(macs()).is_err());
        app.ending();
        assert_eq!(std::fs::read_dir(mac.home()).unwrap().count(), 0);
        // Nor does one that joins and never kept records.
        mac.becomes(Is::Joined);
        let app = mac.app();
        app.before_joining().unwrap();
        app.role_changed();
        assert_eq!(std::fs::read_dir(mac.home()).unwrap().count(), 0);
    }

    /// Dropped at each step, as if the app had been killed there.
    #[test]
    fn a_stop_at_any_step_of_joining_leaves_all_answers_or_none() {
        for stop in ["before", "closed", "written", "removed", "given up"] {
            let mac = Mac::new(records());
            let app = mac.app();
            let r = app.answers(macs()).unwrap();
            assert_eq!(says(&r, cake()).1, "Kuchen\n", "{stop}");
            if stop != "before" {
                app.before_joining().unwrap();
                assert!(mac.has_answers(), "{stop}: nothing is removed yet");
            }
            if stop == "written" || stop == "removed" {
                mac.becomes(Is::Joined);
            }
            if stop == "removed" || stop == "given up" {
                app.role_changed();
            }
            let joined = *mac.role.lock().unwrap() == Is::Joined;
            assert_eq!(mac.has_answers(), stop != "removed", "{stop}");
            if stop == "given up" {
                let other = say(2, "echo Brot");
                assert_eq!(says(&r, other).1, "Brot\n", "calls run again");
            }
            drop((app, r));

            let app = mac.app();
            app.role_changed();
            assert_eq!(mac.has_answers(), !joined, "{stop}");
            if joined {
                assert!(app.answers(macs()).is_err(), "{stop}");
                // It leaves the other Mac again.
                mac.becomes(records());
                app.role_changed();
            }
            let r = app.answers(macs()).unwrap();
            let (line, out) = says(&r, ask());
            assert_eq!(line["answer"]["state"], "ended", "{stop}: {line}");
            assert_eq!(out, if joined { "" } else { "Kuchen\n" }, "{stop}");
            assert_eq!(line["answer"]["gone"] == true, joined, "{stop}: {line}");
            // The same call once more.
            says(&r, cake());
            assert_eq!(mac.starts(), 1, "{stop}: it ran twice");
        }
    }

    /// The next `tick` comes a minute later, and nobody waits here for so long.
    #[test]
    fn what_a_killed_app_has_left_goes_right_after_the_next_start() {
        let mac = Mac::new(records());
        let app = mac.app();
        let r = app.answers(macs()).unwrap();
        says(&r, cake());
        drop((app, r));
        // It had said so and no more, as if it had been killed there.
        let db = Connection::open(mac.home().join("calls.db")).unwrap();
        db.busy_timeout(LONG).unwrap();
        db.execute("UPDATE calls SET kept = 0", []).unwrap();
        drop(db);
        assert!(mac.gives_cake());
        let app = mac.app();
        let _r = app.answers(macs()).unwrap();
        mac.until(|| !mac.gives_cake());
    }

    /// Another program can have the file open for as long as it likes.
    #[test]
    fn a_joined_mac_gives_out_no_answer_and_tries_until_they_are_gone() {
        let mac = Mac::new(records());
        let app = mac.app();
        let r = app.answers(macs()).unwrap();
        says(&r, cake());
        let other = Connection::open(mac.home().join("calls.db")).unwrap();
        other.execute_batch("BEGIN").unwrap();
        let count = "SELECT count(*) FROM calls";
        assert_eq!(other.query_row(count, [], |r| r.get(0)), Ok(1));
        app.before_joining().unwrap();
        let left = mac.home().join("calls").join("a".repeat(32));
        std::fs::create_dir_all(&left).unwrap();
        mac.becomes(Is::Joined);
        app.role_changed();
        assert!(mac.has_answers());
        // Over a connection from before, although that Mac is still on the list here.
        for line in [ask(), cake()] {
            let (said, rest) = says(&r, line);
            assert_eq!(said["refused"]["code"], "not_approved", "{said}");
            assert_eq!(rest, "");
        }
        other.execute_batch("COMMIT").unwrap();
        mac.until(|| !mac.has_answers());
        mac.until(|| !app.0.now().removing);
        assert!(!left.exists(), "files of the other Mac are left");
        assert_eq!(mac.starts(), 1);
    }

    #[test]
    fn a_call_that_goes_on_keeps_the_role_from_changing() {
        let mac = Mac::new(records());
        let app = mac.app();
        let r = app.answers(macs()).unwrap();
        let slow = say(
            1,
            "echo x >> began; while [ ! -e go ] && kill -0 $PPID; do sleep 0.02; done; echo Kuchen",
        );
        std::thread::scope(|s| {
            let runs = s.spawn(|| says(&r, slow));
            mac.until(|| mac.starts() == 1);
            let start = Instant::now();
            let (said, took) = (app.before_joining(), start.elapsed());
            let other = says(&r, say(2, "echo Brot"));
            // Before anything can fail here, or this would wait for it without end.
            std::fs::write(mac.dir.path().join("go"), "").unwrap();
            assert!(said.is_err() && took < Duration::from_secs(8), "{took:?}");
            assert_eq!(other.1, "Brot\n", "others run again");
            assert_eq!(runs.join().unwrap().1, "Kuchen\n");
        });
        app.before_joining().unwrap();
    }

    /// Dropped, and not killed. Its command goes on as it would then.
    #[test]
    fn a_command_of_an_app_before_this_one_keeps_the_role_from_changing() {
        let mac = Mac::new(records());
        let old = mac.app().answers(macs()).unwrap();
        let slow = say(
            1,
            "echo x >> began; while [ ! -e go ] && kill -0 $PPID; do sleep 0.02; done",
        );
        std::thread::scope(|s| {
            let runs = s.spawn(|| says(&old, slow));
            mac.until(|| mac.starts() == 1);
            // One that nobody has asked for answers, and one that has given some.
            let (app, other) = (mac.app(), mac.app());
            let r = other.answers(macs()).unwrap();
            let said = [app.before_joining(), other.before_joining()];
            let brot = says(&r, say(2, "echo Brot"));
            // Before anything can fail here, or this would wait for it without end.
            std::fs::write(mac.dir.path().join("go"), "").unwrap();
            for said in said {
                assert!(said.unwrap_err().contains("started again"));
            }
            assert_eq!(brot.1, "Brot\n", "others run again");
            runs.join().unwrap();
            mac.until(|| app.before_joining().is_ok() && other.before_joining().is_ok());
        });
    }

    #[test]
    fn a_joined_mac_that_may_not_join_again_still_runs_nothing() {
        let mac = Mac::new(records());
        let app = mac.app();
        let r = app.answers(macs()).unwrap();
        let slow = say(
            1,
            "echo x >> began; while [ ! -e go ] && kill -0 $PPID; do sleep 0.02; done",
        );
        let old = mac.app().answers(macs()).unwrap();
        std::thread::scope(|s| {
            let runs = s.spawn(|| says(&old, slow));
            mac.until(|| mac.starts() == 1);
            mac.becomes(Is::Joined);
            app.role_changed();
            let no = app.before_joining();
            let (said, _) = says(&r, say(2, "echo x >> began"));
            std::fs::write(mac.dir.path().join("go"), "").unwrap();
            assert!(no.is_err());
            assert_eq!(said["refused"]["code"], "not_approved", "{said}");
            runs.join().unwrap();
            assert_eq!(mac.starts(), 1);
        });
    }

    #[test]
    fn a_mac_that_cannot_read_what_was_left_does_not_join() {
        let mac = Mac::new(records());
        std::fs::write(mac.home().join("calls.db"), "this is no store").unwrap();
        assert!(mac.app().before_joining().is_err());
    }

    /// The other Macs were asked for just before this one joined.
    #[test]
    fn answers_that_are_only_made_after_the_join_are_not_given_out() {
        let mac = Mac::new(records());
        says(&mac.app().answers(macs()).unwrap(), cake());
        let app = mac.app();
        mac.becomes(Is::Joined);
        app.0.shut();
        mac.becomes(records());
        let r = app.answers(macs()).unwrap();
        assert_eq!(says(&r, ask()).0["refused"]["code"], "not_approved");
        app.role_changed();
        assert_eq!(says(&r, ask()).1, "Kuchen\n");
    }

    #[test]
    fn whoever_joins_during_the_last_try_to_remove_the_answers_gets_another_one() {
        let mac = Mac::new(records());
        let app = mac.app();
        says(&app.answers(macs()).unwrap(), cake());
        // The last try goes on, for a Mac that keeps the records again.
        app.0.now().removing = true;
        let other = Connection::open(mac.home().join("calls.db")).unwrap();
        other.execute_batch("BEGIN").unwrap();
        let count = "SELECT count(*) FROM calls";
        assert_eq!(other.query_row(count, [], |r| r.get(0)), Ok(1));
        mac.becomes(Is::Joined);
        app.role_changed();
        assert!(!app.0.no_more_tries(true), "they are still there");
        app.0.now().wanted = false;
        assert!(!app.0.no_more_tries(false));
        assert!(app.0.no_more_tries(true));
    }

    #[test]
    fn at_the_end_what_waits_is_ended_and_a_short_call_gets_its_answer() {
        let mac = Mac::new(records());
        let app = mac.app();
        let r = app.answers(macs()).unwrap();
        let at = |f: &str| mac.dir.path().join(f);
        std::fs::write(at("inbox"), "echo x > waits; exec sleep 8").unwrap();
        let waits = command(1, "inbox", json!([["--wait"]]));
        let short = say(2, "echo x >> began; sleep 1; echo Brot");
        std::thread::scope(|s| {
            let waits = s.spawn(|| says(&r, waits));
            let short = s.spawn(|| says(&r, short));
            mac.until(|| at("waits").exists() && mac.starts() == 1);
            let start = Instant::now();
            app.ending();
            assert!(start.elapsed() < Duration::from_secs(4));
            let said = waits.join().unwrap().0;
            assert_eq!(said["answer"]["state"], "stopped", "{said}");
            assert!(said["answer"]["text"].as_str().unwrap().contains("ended"));
            assert_eq!(short.join().unwrap().1, "Brot\n");
        });
    }

    #[test]
    fn after_the_end_nothing_is_run_or_opened_again() {
        let mac = Mac::new(records());
        let app = mac.app();
        let r = app.answers(macs()).unwrap();
        app.ending();
        app.role_changed();
        let (said, _) = says(&r, cake());
        assert_eq!(said["refused"]["code"], "unavailable", "{said}");
        assert!(app.answers(macs()).is_err());
        assert!(app.before_joining().is_err());
        assert_eq!(mac.starts(), 0);
        let became = r
            .runner
            .calls
            .became(LAPTOP, &number_of(1), Some(1), Duration::ZERO);
        assert_ne!(became, Became::Running);
    }

    /// The answers move with the records, or this Mac gets them back.
    #[test]
    fn while_the_records_move_no_call_runs_and_no_answer_is_removed() {
        let mac = Mac::new(records());
        let app = mac.app();
        let r = app.answers(macs()).unwrap();
        assert_eq!(says(&r, cake()).1, "Kuchen\n");
        app.before_joining().unwrap();
        mac.becomes(Is::Moving);
        app.role_changed();
        let ran = mac.starts();
        assert!(!says(&r, say(2, "echo x >> began")).0["refused"].is_null());
        assert_eq!((mac.starts(), mac.has_answers()), (ran, true));
        drop((app, r));
        // Also after another start.
        let app = mac.app();
        app.role_changed();
        assert!(app.answers(macs()).is_err() && mac.has_answers());
        // They have moved, and this Mac has only joined the other one.
        mac.becomes(Is::Joined);
        app.role_changed();
        assert!(!mac.has_answers());
    }

    /// A copy of the `calls.db` of a Mac that has answered `cake`, as it comes with the records.
    fn copy_of_cake(old: &Mac) -> PathBuf {
        says(&old.app().answers(macs()).unwrap(), cake());
        let copy = old.dir.path().join("copy.db");
        crate::update::store::copy(&old.home().join("calls.db"), &copy).unwrap();
        copy
    }

    #[test]
    fn answers_that_move_here_are_taken_in_and_given_out_once_this_mac_has_the_records() {
        let old = Mac::new(records());
        let copy = copy_of_cake(&old);
        let mac = Mac::new(Is::Moving);
        // Killed after it, and once more in the next app, which has opened the store already the second time.
        mac.app().take_in(&copy).unwrap();
        let app = mac.app();
        app.role_changed();
        for _ in 0..2 {
            app.take_in(&copy).unwrap();
        }
        assert!(app.answers(macs()).is_err());
        app.role_changed();
        assert!(mac.gives_cake(), "nothing is removed while they move");
        mac.becomes(records());
        app.role_changed();
        let r = app.answers(macs()).unwrap();
        assert_eq!(says(&r, ask()).1, "Kuchen\n");
        // The same call once more.
        says(&r, cake());
        assert_eq!(mac.starts(), 0, "it has run on the other Mac");
    }

    #[test]
    fn nothing_is_taken_in_without_a_move_or_while_the_app_ends() {
        let old = Mac::new(records());
        let copy = copy_of_cake(&old);
        for is in [Is::Alone, records(), Is::Joined] {
            let mac = Mac::new(is.clone());
            assert!(mac.app().take_in(&copy).is_err(), "{is:?}");
            assert!(!mac.home().join("calls.db").exists(), "{is:?}");
        }
        let mac = Mac::new(Is::Moving);
        let app = mac.app();
        app.ending();
        assert!(app.take_in(&copy).unwrap_err().contains("ending"));
    }
}
