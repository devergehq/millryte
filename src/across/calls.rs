//! The numbers of the calls that other Macs made, and what became of each: part 5. In `~/.millryte/calls.db`, for this user only.
//!
//! **A number that is known never runs again.** Each step is on the disk before the next one begins, so after a crash the store says at
//! most too much: a call can be `unknown` although it never began, but never `never` although it did.
//!
//! **Times are from one clock that goes on while the Mac sleeps**, and that nobody can set. The usual one is asked only once, when the
//! store is opened. Set back or forward later, it cannot make an old number look like a new one.

use super::check::{Allowed, Change, Code, Refused};
use super::left::Process;
use super::list::READS;
use crate::update::store::{room, Problem};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

const VERSION: i64 = 1;

const SECOND: i64 = 1000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
/// How long a result is kept, and a number.
const RESULT: i64 = 24 * HOUR;
const NUMBER: i64 = 30 * 24 * HOUR;
/// Until a call counts as lost whose answer nobody said they got.
const GOT: i64 = 2 * MINUTE;

/// So many numbers that never had a call are noted for one Mac. More would only come from a fault there, and could fill the disk.
const NOTED: i64 = 10_000;

/// How many bytes of answers are kept, for one Mac and for all. Beyond that those that were got go, the oldest first. One that nobody has got
/// stays for its [`RESULT`], and if there are too many of them, no more calls are taken: see [`Calls::half_full`]. In a week of real use all answers of one Mac
/// together were 18 MB, and the largest one 1.6 MB.
const KEPT: (i64, i64) = (512 << 20, 2 << 30);
/// An answer is kept, and given out, in pieces of so many bytes. So one that is asked for many times at once is never here as a whole, and
/// of one that is still being said only the last piece is.
pub(super) const PIECE: usize = 64 << 10;
/// The largest answer, both outputs together, part 1.
pub(super) const ANSWER: i64 = 64 << 20;

/// The app writes down once a minute that it runs. After a longer pause nobody knows what is missing.
const PAUSE: i64 = 5 * MINUTE;

/// What came of a call that has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub exit: i32,
    /// How long standard output and standard error were, also when they are not there any more.
    pub sizes: (i64, i64),
    pub output: Output,
}

/// What became of what a call said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// It can be read with [`Calls::piece`].
    Kept,
    /// It was, for as long as answers are.
    Gone,
    /// More than can be sent.
    TooLarge,
    /// This Mac had no room for it when it was said.
    NoRoom,
}

/// What became of a number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Became {
    /// It waits for its start, or runs.
    Running,
    Ended(Ended),
    /// The tool has answered a change on a page, with this status. Nothing else is kept of what it said.
    Answered(u16),
    /// It never arrived, and will not be run any more.
    Never,
    /// It may have been done.
    Unknown,
    /// It waited, and Millryte ended it, for this reason.
    Stopped(String),
    TooOld,
}

/// Why a call that has passed the check is not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum No {
    Refused(Refused),
    /// The number was there already, and what became of it.
    Known(String, Became),
}

impl From<Refused> for No {
    fn from(r: Refused) -> No {
        No::Refused(r)
    }
}

/// Milliseconds.
type Clock = Box<dyn Fn() -> i64 + Send + Sync>;

pub struct Calls {
    all: Mutex<Inner>,
    /// A call has ended.
    news: Condvar,
    clock: Clock,
}

/// What a call that runs has said so far, as far as that is in the store.
#[derive(Default)]
struct Says {
    /// All of them are full.
    pieces: i64,
    /// Why no more of it is kept.
    lost: Option<Output>,
    /// Its call has ended. This is still here because its pieces are.
    over: bool,
}

impl Says {
    fn bytes(&self) -> i64 {
        self.pieces * PIECE as i64
    }
}

/// See [`Calls::about`].
type About = (Option<String>, Option<String>, Option<String>);

/// A Mac, and the number of a call.
type Key = (String, String);

struct Inner {
    db: Connection,
    /// From when on every number is there.
    whole: i64,
    /// Ends that could not be written down, and when they were. That is tried again: see [`Inner::write_ends`]. Also calls of which it is
    /// not known whether they are on the disk.
    not_written: BTreeMap<Key, (Became, i64)>,
    /// Each call from its start until its end is written down. **A piece goes in only while its call is here**: a program that a command left
    /// behind can go on after it.
    says: BTreeMap<Key, Says>,
    /// Something that was kept is not any more, and its pieces are still there: see [`Calls::sweep`].
    sweep: bool,
    kept: (i64, i64),
    /// Whether the disk has too little left for another piece.
    full: Box<dyn Fn() -> bool + Send>,
}

pub(super) fn file(home: &Path) -> PathBuf {
    home.join("calls.db")
}

/// Goes on while the Mac sleeps, which `Instant` does not.
pub(super) fn steady() -> i64 {
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec * SECOND + t.tv_nsec / 1_000_000
}

fn unix() -> i64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |d| d.as_millis() as i64)
}

impl Calls {
    /// An error means that every call has to be refused. The store is never replaced by an empty one, which would know nothing of the
    /// calls that were already made.
    ///
    /// What is not kept any more is still in it: the first [`Calls::tick`] takes that out. It can take a while.
    pub fn open(home: &Path) -> Result<Calls, String> {
        let ahead = unix() - steady();
        Calls::with(home, Box::new(move || steady() + ahead))
    }

    fn with(home: &Path, clock: Clock) -> Result<Calls, String> {
        let at = file(home);
        let bad = |e: &dyn std::fmt::Display| format!("{} cannot be opened: {e}", at.display());
        // Before SQLite makes it. The files beside it get the same rights from SQLite.
        let made = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(&at)
            .and_then(|f| f.set_permissions(std::fs::Permissions::from_mode(0o600)));
        made.map_err(|e| bad(&e))?;
        let now = clock();
        let (mut db, whole) = open(&at, now).map_err(|e| bad(&e))?;
        // Before anybody asks: the app can have been away for days.
        clean(&mut db, now).map_err(|e| bad(&e))?;
        // A full disk can have no room for this, and that is no reason to refuse every call. `tick` tries it again.
        let _ = forget(&db);
        let home = home.to_owned();
        let full = move || matches!(room(&home, 0), Err(Problem::NoSpace { .. }));
        Ok(Calls {
            all: Mutex::new(Inner {
                db,
                whole,
                not_written: BTreeMap::new(),
                says: BTreeMap::new(),
                sweep: false,
                kept: KEPT,
                full: Box::new(full),
            }),
            news: Condvar::new(),
            clock,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.all.lock().unwrap()
    }

    /// Only for a Mac that has joined another one, once no call runs any more. Nobody can ask it for an answer then, and nobody would
    /// take one out after its time. The numbers stay, so that none runs twice if the records come back.
    ///
    /// **Not when the records move to another Mac.** Numbers and answers go along then, and the agents ask for them there.
    ///
    /// With `Ok` they are in no file any more. With an error they may still be, and it has to be called again.
    pub fn take_out_all_answers(&self) -> rusqlite::Result<()> {
        {
            let mut all = self.lock();
            let none = |db: &Connection| db.execute("UPDATE calls SET kept = 0 WHERE kept", []);
            none(&all.db).or_else(|_| {
                forget(&all.db)?;
                none(&all.db)
            })?;
            for says in all.says.values_mut() {
                says.lost = Some(Output::NoRoom);
            }
        }
        // Also what belongs to no kept answer: the end of a call can have failed to be written down.
        self.sweep(true)?;
        if forget(&self.lock().db)? {
            return Ok(());
        }
        let why =
            "Another program has calls.db open, so the answers are still in the file beside it";
        let busy = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY);
        Err(rusqlite::Error::SqliteFailure(busy, Some(why.into())))
    }

    /// Takes in the numbers and answers of the Mac that had the records before, from the copy `from`, when they move to this one. All of it or
    /// nothing, and it can be done again after a stop. The copy is only read.
    ///
    /// Where both have a number, the row that says more stays: see `says_more`. So `never` never replaces one that says that something ran.
    /// Nothing of that Mac runs here, and its processes and folders are not here either.
    ///
    /// **From now on the numbers count as whole, and not from before**: an old one that is in neither store may have run there.
    pub fn take_in(&self, from: &Path) -> Result<(), String> {
        let bad = |e: &dyn std::fmt::Display| format!("{} cannot be taken in: {e}", from.display());
        // It would be left out without a word, because the copy is opened as a file that nobody writes to.
        for part in ["-wal", "-journal"] {
            let at = crate::old_records::beside(from, part);
            match crate::old_records::there(&at) {
                Ok(None) => {}
                Ok(Some(_)) => return Err(bad(&format!("there is {} beside it", at.display()))),
                Err(e) => return Err(bad(&e)),
            }
        }
        let mut all = self.lock();
        all.write_ends();
        let now = (self.clock)();
        all.db
            .execute("ATTACH ?1 AS theirs", [read_only(from)?])
            .map_err(|e| bad(&e))?;
        let done = take_in(&mut all.db, now);
        let let_go = all.db.execute_batch("DETACH theirs");
        done.map_err(|e| bad(&e))?;
        all.whole = now;
        // The rows are in. Left attached, the next try would fail.
        let_go.map_err(|e| bad(&e))
    }

    /// Once a minute. Also takes out what is too old.
    pub fn tick(&self) -> rusqlite::Result<()> {
        // First: on a full disk this makes the room for the rest.
        let swept = self.sweep(false);
        {
            let mut all = self.lock();
            let now = (self.clock)();
            all.write_ends();
            all.db.execute("UPDATE whole SET alive = ?1", [now])?;
            clean(&mut all.db, now)?;
            // Every time: the last app can have been killed just before this, or it did not work then.
            forget(&all.db)?;
        }
        swept.and(self.sweep(false))
    }

    /// Takes out the pieces that belong to no kept answer and to no call that runs, or `all` there are.
    ///
    /// **This and `let_go` are the only ways out.** Whoever ends the keeping of an answer only says so in its row, which is one small step. What was said is
    /// never given out from then on, and goes in many small steps: in one, the log would need as much room as all that goes, which a
    /// full disk does not have, and every other call would wait meanwhile. After a crash in between, the next one goes on with it.
    fn sweep(&self, all: bool) -> rusqlite::Result<()> {
        let left = {
            let mut inner = self.lock();
            inner.sweep = false;
            inner.leftovers(all)?
        };
        if left.is_empty() {
            return Ok(());
        }
        let mut done = Ok(());
        for key in &left {
            done = done.and(self.let_go(key));
        }
        // If not now, then within a minute.
        let _ = forget(&self.lock().db);
        done
    }

    /// For the check, in its last step. After this the number can never be run again, and only the caller of the check may run it now.
    ///
    /// Gives the calls whose messages never reached this agent, if this one asks for an inbox. The tool gives those messages out again.
    pub fn note(&self, call: &Allowed) -> Result<Vec<String>, No> {
        let mut all = self.lock();
        let now = (self.clock)();
        // Messages of a lost one among them may be what this call is about to ask for.
        all.write_ends();
        let key = (call.mac(), call.number());
        let in_doubt = all.not_written.contains_key(&(key.0.into(), key.1.into()));
        let t = all.db.transaction().map_err(cannot)?;
        if let Some(known) = had(&t, key).map_err(cannot)? {
            drop(t);
            return Err(all.known_call(call, known));
        }
        if in_doubt {
            drop(t);
            return Err(all.known_call(call, None));
        }
        let reads = READS
            .iter()
            .find(|r| (r.0, r.1) == (call.tool(), call.name()));
        let lost = match call.agent().filter(|_| reads.is_some_and(|r| r.2)) {
            Some(agent) => lost(&t, call.mac(), agent, call.tool(), now).map_err(cannot)?,
            None => vec![],
        };
        t.execute(
            "INSERT INTO calls (mac, number, tool, command, sum, at, state, agent, reads, waits, folder)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'arrived', ?7, ?8, ?9, ?10)",
            params![
                key.0,
                key.1,
                call.tool(),
                call.name(),
                call.sum(),
                now,
                call.agent(),
                reads.is_some(),
                call.waits(),
                call.folder_name()
            ],
        )
        .map_err(cannot)?;
        for number in &lost {
            t.execute(
                "INSERT INTO carried (mac, number, lost) VALUES (?1, ?2, ?3)",
                (key.0, key.1, number),
            )
            .map_err(cannot)?;
        }
        if let Err(e) = t.commit() {
            // It can be there all the same. It is not run, and nobody may wait for its end.
            let key = (key.0.into(), key.1.into());
            all.not_written.insert(key, (Became::Unknown, now));
            return Err(cannot(e));
        }
        Ok(lost)
    }

    /// What `note` says to a call whose number is known. It writes nothing.
    pub fn known(&self, call: &Allowed) -> Result<Option<No>, No> {
        let all = self.lock();
        let known = had(&all.db, (call.mac(), call.number())).map_err(cannot)?;
        Ok(known.map(|known| all.known_call(call, known)))
    }

    /// The same for a change on a page of which only the line is here. `Ok` if nobody knows its number.
    pub(super) fn known_change(&self, mac: &str, change: &Change) -> Result<(), No> {
        let all = self.lock();
        let key = (mac, change.number());
        let known = had(&all.db, key).map_err(cannot)?;
        let in_doubt = all.not_written.contains_key(&(key.0.into(), key.1.into()));
        if known.is_none() && !in_doubt {
            return Ok(());
        }
        let this = (change.tool().into(), change.name(), None);
        Err(all.known_as(key, this, known.flatten()))
    }

    /// A change on a page is about to be said to its tool, with the update lock held. **After an error not a byte of it may be.** The tool runs
    /// already, and does not belong to the call.
    pub(super) fn begins(&self, call: &Allowed) -> Result<(), Refused> {
        self.starts(call, None)
    }

    /// What became of this number, if it is there. Nothing is noted.
    pub fn knows(&self, mac: &str, number: &str) -> Option<Became> {
        let known = self.lock().known(mac, number);
        // If it cannot be read, nobody knows.
        known.unwrap_or(Some(Became::Unknown))
    }

    /// Its tool is there and has not begun, with the update lock held. **After an error it must not begin.**
    pub fn started(&self, call: &Allowed, p: &Process) -> Result<(), Refused> {
        self.starts(call, Some(p))
    }

    fn starts(&self, call: &Allowed, p: Option<&Process>) -> Result<(), Refused> {
        let mut all = self.lock();
        let changed = all.db.execute(
            "UPDATE calls SET state = 'started', pid = ?3, began = ?4, program = ?5 WHERE mac = ?1 AND number = ?2 AND state = 'arrived'",
            params![call.mac(), call.number(), p.map(|p| p.pid), p.map(|p| p.began), p.map(|p| &p.program)],
        );
        let why = match changed {
            Ok(1) => {
                // What a page is answered is kept nowhere.
                if p.is_some() {
                    let key = (call.mac().into(), call.number().into());
                    all.says.insert(key, Says::default());
                }
                return Ok(());
            }
            Ok(_) => "The call is not one that waits for its start".into(),
            Err(e) => format!("The start of the call cannot be written down there: {e}"),
        };
        Err(Refused::new(Code::Unavailable, why))
    }

    /// It was noted and will not be started: its time was up, or the tool is not there.
    pub fn given_up(&self, call: &Allowed) {
        self.end(call, Became::Never, [&[], &[]]);
    }

    /// The next full piece of what a call says while it runs: `out` is 0 for standard output and 1 for standard error, and each counts its
    /// own from 0. If it cannot be kept, all that the call has said is let go, and it runs on.
    pub(super) fn says(&self, (mac, number): (&str, &str), out: i64, n: i64, piece: &[u8]) {
        let key = (mac.to_string(), number.to_string());
        let mut all = self.lock();
        let taken = all.take(&key, out, n, piece);
        let sweep = all.sweep;
        if let (Err(why), Some(says)) = (taken, all.says.get_mut(&key)) {
            says.lost = Some(why);
        }
        drop(all);
        if taken.is_err() {
            self.let_go_now(&key);
        }
        if sweep {
            self.tell(&key, self.sweep(false));
        }
    }

    /// What was said so far was not the answer. The next piece is the first one again.
    pub(super) fn unsay(&self, (mac, number): (&str, &str)) {
        let key = (mac.to_string(), number.to_string());
        self.let_go_now(&key);
        if let Some(says) = self.lock().says.get_mut(&key) {
            says.lost = None;
        }
    }

    /// Takes out the pieces of one call, one after the other, so that nobody waits long meanwhile. The log still has them.
    fn let_go(&self, key: &Key) -> rusqlite::Result<()> {
        loop {
            let mut all = self.lock();
            let gone = all.one_less((&key.0, &key.1))?;
            let Some(says) = all.says.get_mut(key) else {
                if gone == 0 {
                    return Ok(());
                }
                continue;
            };
            says.pieces -= gone as i64;
            if gone == 0 {
                if says.over {
                    all.says.remove(key);
                }
                return Ok(());
            }
        }
    }

    /// The same, and out of the log.
    fn let_go_now(&self, key: &Key) {
        self.tell(key, self.let_go(key));
        // If not now, then within a minute.
        let _ = forget(&self.lock().db);
    }

    fn tell(&self, key: &Key, done: rusqlite::Result<()>) {
        if let Err(e) = done {
            crate::tell!(
                "millryte: What calls have said cannot be taken out yet, after call {}: {e}",
                key.1
            );
        }
    }

    /// `sizes` are all that both outputs had, and `last` is what is behind the full pieces of each. **That much is kept even if there is no
    /// room left**: a command that says little never loses it to one that says a lot, and it can be messages that are marked as read.
    pub(super) fn ended(&self, call: &Allowed, exit: i32, sizes: (i64, i64), last: [&[u8]; 2]) {
        let key = (call.mac().to_string(), call.number().to_string());
        let output = if sizes.0 + sizes.1 > ANSWER {
            Output::TooLarge
        } else {
            Output::Kept
        };
        let ended = Ended {
            exit,
            sizes,
            output,
        };
        self.end(call, Became::Ended(ended), last);
        let made = self.lock().make_room(None).map(|_| ());
        let sweep = self.lock().sweep;
        self.tell(&key, made);
        if sweep {
            self.tell(&key, self.sweep(false));
        }
    }

    /// The tool has answered a change on a page. **Only the status is written down:** all else could hold a sign-in.
    pub(super) fn answered(&self, call: &Allowed, status: u16) {
        self.end(call, Became::Answered(status), [&[], &[]]);
    }

    /// The piece `n` of one output of a kept answer. `None` behind the last one, and also if it was taken out meanwhile: whoever gives it out
    /// has to count.
    pub(super) fn piece(
        &self,
        mac: &str,
        number: &str,
        out: i64,
        n: i64,
    ) -> rusqlite::Result<Option<Vec<u8>>> {
        self.lock()
            .db
            .prepare_cached(
                "SELECT bytes FROM said WHERE out = ?3 AND n = ?4 AND call = (SELECT id FROM calls WHERE mac = ?1 AND number = ?2 AND kept)",
            )?
            .query_row(params![mac, number, out, n], |r| r.get(0))
            .optional()
    }

    /// Whether this Mac has so many answers that nobody has got that no more can be kept for it. If it is the sum of all Macs that is too
    /// large, that is so only for those with more than their share.
    pub fn full(&self, mac: &str) -> rusqlite::Result<bool> {
        let all = self.lock();
        let (its, of_all, macs) = all.nobody_got(mac)?;
        let (one, every) = all.kept;
        Ok(its >= one || (of_all >= every && its >= every / macs))
    }

    /// Whether half of that room is taken, for this Mac or for all. From then on each answer asks to be confirmed, however small it is.
    /// Otherwise a command that is repeated all day could fill the room with answers that did arrive. **Whatever the share of this Mac is**:
    /// a share gets smaller with each Mac that comes, and many small ones could fill the room together.
    pub fn half_full(&self, mac: &str) -> rusqlite::Result<bool> {
        let all = self.lock();
        let (its, of_all, _) = all.nobody_got(mac)?;
        Ok(its >= all.kept.0 / 2 || of_all >= all.kept.1 / 2)
    }

    /// The tools that an app before this one had started, as far as nobody has seen that they are gone, and whether each waits.
    pub fn left(&self) -> rusqlite::Result<Vec<(Process, bool)>> {
        let all = self.lock();
        let mut q = all
            .db
            .prepare("SELECT pid, began, program, waits FROM calls WHERE pid IS NOT NULL")?;
        let one = |r: &rusqlite::Row| {
            let (pid, began, program) = (r.get(0)?, r.get(1)?, r.get(2)?);
            Ok((
                Process {
                    pid,
                    began,
                    program,
                },
                r.get(3)?,
            ))
        };
        let found = q.query_map([], one)?.collect();
        found
    }

    /// The folder of a call, by its name. Its answer can have paths in it. And the tool, with the words of the command or the name of the
    /// agent tool.
    pub fn about(&self, mac: &str, number: &str) -> rusqlite::Result<About> {
        let all = self.lock();
        let about = "SELECT folder, tool, command FROM calls WHERE mac = ?1 AND number = ?2";
        let mut q = all.db.prepare_cached(about)?;
        let one = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?, r.get(2)?));
        Ok(q.query_row((mac, number), one)
            .optional()?
            .unwrap_or_default())
    }

    /// The folders of the tools in [`Calls::left`], by their names.
    pub fn folders_left(&self) -> rusqlite::Result<Vec<(Process, String)>> {
        let all = self.lock();
        let left = "SELECT pid, began, program, folder FROM calls WHERE pid IS NOT NULL AND folder IS NOT NULL";
        let mut q = all.db.prepare_cached(left)?;
        let one = |r: &rusqlite::Row| {
            let (pid, began, program) = (r.get(0)?, r.get(1)?, r.get(2)?);
            let tool = Process {
                pid,
                began,
                program,
            };
            Ok((tool, r.get(3)?))
        };
        let found = q.query_map([], one)?.collect();
        found
    }

    pub fn gone(&self, p: &Process) -> rusqlite::Result<()> {
        self.lock()
            .db
            .execute(
                "UPDATE calls SET pid = NULL WHERE pid = ?1 AND began = ?2",
                (p.pid, p.began),
            )
            .map(|_| ())
    }

    /// It was started, and nobody can say what came of it.
    pub fn lost_sight(&self, call: &Allowed) {
        self.end(call, Became::Unknown, [&[], &[]]);
    }

    /// Part 8.
    pub fn stopped(&self, call: &Allowed, why: &str) {
        self.end(call, Became::Stopped(why.into()), [&[], &[]]);
    }

    /// `last` is for an answer that is kept. Whether it can be is seen here, in one step with writing it down.
    fn end(&self, call: &Allowed, mut became: Became, last: [&[u8]; 2]) {
        let key = (call.mac().to_string(), call.number().to_string());
        let mut all = self.lock();
        let now = (self.clock)();
        let lost = all.says.get(&key).and_then(|s| s.lost);
        if let (Became::Ended(e), Some(why)) = (&mut became, lost) {
            if e.output == Output::Kept {
                e.output = why;
            }
        }
        let mut written = all.write_end(&key, &became, now, last).or_else(|_| {
            // On a full disk, the room that the log takes may be all there is.
            forget(&all.db)?;
            all.write_end(&key, &became, now, last)
        });
        // Without room for what it said, that it has ended is still worth something.
        if let (Err(_), Became::Ended(e)) = (&written, &mut became) {
            if e.output == Output::Kept {
                e.output = Output::NoRoom;
            }
            let room = || -> rusqlite::Result<()> {
                while all.one_less((&key.0, &key.1))? > 0 {}
                forget(&all.db).map(|_| ())
            };
            written = room().and_then(|()| all.write_end(&key, &became, now, last));
        }
        let done = written == Ok(1);
        let kept = done && matches!(&became, Became::Ended(e) if e.output == Output::Kept);
        if !done {
            crate::tell!(
                "millryte: The end of call {} cannot be written down yet: {written:?}",
                call.number()
            );
            // Whoever asks hears of it all the same, and does not wait for an end that has been. But after a crash the store would not say
            // that nothing was done, so nor does this.
            let became = match became {
                Became::Never => Became::Unknown,
                Became::Ended(e) if e.output == Output::Kept => Became::Ended(Ended {
                    output: Output::NoRoom,
                    ..e
                }),
                b => b,
            };
            all.not_written.insert(key.clone(), (became, now));
        }
        let pieces = all.says.get(&key).map_or(0, |s| s.pieces);
        if kept || pieces == 0 {
            all.says.remove(&key);
        } else if let Some(says) = all.says.get_mut(&key) {
            // They still count, for as long as they are there.
            (says.over, says.lost) = (true, Some(Output::NoRoom));
        }
        self.news.notify_all();
        drop(all);
        if !kept && pieces > 0 {
            self.let_go_now(&key);
        }
    }

    /// The agent was given the answer to this call. If the call ended well and carried lost ones, their messages were in that answer.
    ///
    /// Not `whole` if whoever read it stopped before its end. **Then a call that marks messages as read is not got**, and that is decided
    /// here: the other Mac can be older than such a command, and take it for any other.
    pub fn got(&self, mac: &str, number: &str, whole: bool) -> rusqlite::Result<()> {
        let mut all = self.lock();
        if !whole {
            let other = "UPDATE calls SET got = 1 WHERE mac = ?1 AND number = ?2 AND NOT reads";
            return all.db.execute(other, (mac, number)).map(|_| ());
        }
        let t = all.db.transaction()?;
        t.execute(
            "UPDATE calls SET got = 1 WHERE mac = ?1 AND number = ?2",
            (mac, number),
        )?;
        t.execute(
            "UPDATE calls SET got = 1 WHERE mac = ?1 AND number IN (SELECT lost FROM carried WHERE mac = ?1 AND number = ?2)
             AND EXISTS (SELECT 1 FROM calls WHERE mac = ?1 AND number = ?2 AND state = 'ended' AND exit = 0)",
            (mac, number),
        )?;
        t.commit()
    }

    /// Nobody waits for the answer any more. So it is lost at once, and not after a while.
    pub fn unwanted(&self, mac: &str, number: &str) -> rusqlite::Result<()> {
        self.lock()
            .db
            .execute(
                "UPDATE calls SET unwanted = 1 WHERE mac = ?1 AND number = ?2",
                (mac, number),
            )
            .map(|_| ())
    }

    /// The answer to an `ask`. `age` is how many seconds ago the number was made, by a clock that goes on during sleep. With `wait`, a call
    /// that runs is waited for, for that long.
    pub fn became(&self, mac: &str, number: &str, age: Option<u64>, wait: Duration) -> Became {
        self.became_while(mac, number, age, wait, || true)
    }

    /// The same, and it waits only while somebody `listens`. That is asked at each `look_again`, with the lock of the store held.
    pub fn became_while(
        &self,
        mac: &str,
        number: &str,
        age: Option<u64>,
        wait: Duration,
        listens: impl Fn() -> bool,
    ) -> Became {
        let until = Instant::now() + wait;
        let mut all = self.lock();
        loop {
            let became = all.ask(mac, number, age, (self.clock)());
            let left = until.saturating_duration_since(Instant::now());
            if became != Became::Running || left.is_zero() || !listens() {
                return became;
            }
            all = self.news.wait_timeout(all, left).unwrap().0;
        }
    }

    /// Those that wait see whether anybody still listens. The lock is taken, so that none misses it between its look and its wait.
    pub fn look_again(&self) {
        drop(self.lock());
        self.news.notify_all();
    }
}

#[cfg(test)]
impl Calls {
    /// Nothing is written down while this is held.
    pub(super) fn hold(&self) -> impl Sized + '_ {
        self.lock()
    }
    /// All that is kept of this answer.
    pub(super) fn said(&self, mac: &str, number: &str) -> Vec<u8> {
        let of = |out| (0..).map_while(move |n| self.piece(mac, number, out, n).unwrap());
        of(0).chain(of(1)).flatten().collect()
    }
    pub(super) fn keep_at_most(&self, bytes: i64) {
        self.lock().kept = (bytes, bytes);
    }
    /// As if the app had been running for so long.
    pub(super) fn whole_for_an_hour(&self) {
        self.lock().whole -= 60 * MINUTE;
    }
}

/// Writes something that is no loss if the power goes: the next start takes out what belongs to no end. A forced write of its own for each
/// piece would hold up every other call. The one for the end of the call covers the log before it, and so its pieces, too.
fn not_forced<T>(
    db: &Connection,
    write: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    db.pragma_update(None, "synchronous", "NORMAL")?;
    let done = write(db);
    db.pragma_update(None, "synchronous", "FULL")?;
    done
}

/// How the store has it. One that is gone was kept once.
fn word(o: Output) -> Option<&'static str> {
    match o {
        Output::Kept | Output::Gone => None,
        Output::TooLarge => Some("large"),
        Output::NoRoom => Some("room"),
    }
}

fn cannot(e: rusqlite::Error) -> No {
    let why = format!("The call cannot be written down there: {e}");
    No::Refused(Refused::new(Code::Unavailable, why))
}

/// What a call is known by: its tool, its name as in the list, and its sum. A change on a page has no sum.
type Known = (String, String, Option<String>);

/// The call of a number that is known. `Some(None)` if it never had one.
fn had(db: &Connection, key: (&str, &str)) -> rusqlite::Result<Option<Option<Known>>> {
    let one = "SELECT tool, command, sum FROM calls WHERE mac = ?1 AND number = ?2";
    db.query_row(one, key, |r| {
        let tool: Option<String> = r.get(0)?;
        tool.map(|tool| Ok((tool, r.get(1)?, r.get(2)?)))
            .transpose()
    })
    .optional()
}

/// Takes out what is too old. The log still has it: see [`forget`].
fn clean(db: &mut Connection, now: i64) -> rusqlite::Result<()> {
    let t = db.transaction()?;
    t.execute(
        "UPDATE calls SET kept = 0 WHERE kept AND ended <= ?1",
        [now - RESULT],
    )?;
    t.execute(
        // Not one whose tool may still run: see `left`. Nor one that still has pieces: see `sweep`.
        "DELETE FROM calls WHERE at <= ?1 AND state NOT IN ('arrived', 'started') AND pid IS NULL
         AND NOT kept AND NOT EXISTS (SELECT 1 FROM said WHERE call = id)",
        [now - NUMBER],
    )?;
    t.execute(
        "DELETE FROM carried WHERE NOT EXISTS (SELECT 1 FROM calls c WHERE c.mac = carried.mac AND c.number = carried.number)",
        [],
    )?;
    t.commit()
}

/// For SQLite: a file that nobody writes to. Without that it would make files beside it.
fn read_only(at: &Path) -> Result<String, String> {
    let path = at.to_str().ok_or("a path that cannot be read")?;
    let mut uri = String::from("file:");
    for b in path.bytes() {
        match b {
            b'/' | b'-' | b'_' | b'.' | b'~' => uri.push(b.into()),
            _ if b.is_ascii_alphanumeric() => uri.push(b.into()),
            _ => uri.push_str(&format!("%{b:02X}")),
        }
    }
    Ok(uri + "?immutable=1")
}

/// How much a row of `table` says about its call, for [`Calls::take_in`]. One that still runs here is never replaced, and what had not ended on
/// the other Mac is `unknown` or `never`, as after a crash.
fn says_more(table: &str, here: bool) -> String {
    let runs = if here {
        "9"
    } else {
        "CASE state WHEN 'started' THEN 1 ELSE 0 END"
    };
    format!(
        "(SELECT CASE WHEN kept THEN 3 WHEN state IN ('ended', 'stopped') THEN 2 WHEN state = 'unknown' THEN 1
             WHEN state = 'never' THEN 0 ELSE {runs} END FROM {table} x WHERE x.mac = c.mac AND x.number = c.number)"
    )
}

fn take_in(db: &mut Connection, now: i64) -> Result<(), Box<dyn std::error::Error>> {
    let t = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let version: i64 = t.query_row("PRAGMA theirs.user_version", [], |r| r.get(0))?;
    if version != VERSION {
        return Err(format!("it is from another version of Millryte ({version})").into());
    }
    let (ours, theirs) = (
        says_more("main.calls", true),
        says_more("theirs.calls", false),
    );
    t.execute_batch(&format!(
        "CREATE TEMP TABLE comes AS SELECT id, mac, number FROM theirs.calls c WHERE {theirs} > ifnull({ours}, -1);
         DELETE FROM main.said WHERE call IN (SELECT o.id FROM main.calls o JOIN temp.comes USING (mac, number));
         DELETE FROM main.calls WHERE id IN (SELECT o.id FROM main.calls o JOIN temp.comes USING (mac, number));"
    ))?;
    t.execute(
        "INSERT INTO main.calls (mac, number, tool, command, sum, at, ended, state, why, agent, waits, reads, unwanted, got, exit,
             out_size, err_size, lost, kept)
         SELECT mac, number, tool, command, sum, at, CASE WHEN state IN ('arrived', 'started') THEN ?1 ELSE ended END,
             CASE state WHEN 'arrived' THEN 'never' WHEN 'started' THEN 'unknown' ELSE state END,
             why, agent, waits, reads, unwanted, got, exit, out_size, err_size, lost, kept
         FROM theirs.calls WHERE id IN (SELECT id FROM temp.comes)",
        [now],
    )?;
    t.execute_batch(
        "INSERT INTO main.said (call, out, n, bytes)
             SELECT o.id, s.out, s.n, s.bytes FROM temp.comes c JOIN main.calls o USING (mac, number)
             JOIN theirs.said s ON s.call = c.id WHERE o.kept;
         INSERT OR IGNORE INTO main.carried SELECT mac, number, lost FROM theirs.carried;
         DROP TABLE temp.comes;",
    )?;
    t.execute("UPDATE main.whole SET since = ?1, alive = ?1", [now])?;
    t.commit()?;
    Ok(())
}

/// What was taken out is overwritten in the store, by `secure_delete`. The log beside it still has it, until it is emptied.
/// `false` if it was not, because another program reads the store. SQLite does not call that an error.
fn forget(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        Ok(r.get::<_, i64>(0)? == 0)
    })
}

/// The store, and from when on it is whole.
fn open(at: &Path, now: i64) -> Result<(Connection, i64), Box<dyn std::error::Error>> {
    let mut db = Connection::open(at)?;
    db.busy_timeout(Duration::from_secs(5))?;
    // Really on the disk: macOS keeps a plain sync in the drive's own memory, where it is lost with the power.
    db.execute_batch(
        "PRAGMA auto_vacuum = FULL; PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA fullfsync = ON;
         PRAGMA secure_delete = ON;",
    )?;
    let t = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let version: i64 = t.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    match version {
        0 => t.execute_batch(
            "CREATE TABLE calls (
                id INTEGER PRIMARY KEY,
                mac TEXT NOT NULL, number TEXT NOT NULL,
                tool TEXT, command TEXT,
                sum TEXT,               -- SHA-256 of what is run. Never the arguments themselves. NULL for a change on a page
                at INTEGER NOT NULL, ended INTEGER,
                state TEXT NOT NULL CHECK (state IN ('arrived', 'started', 'ended', 'never', 'unknown', 'stopped')),
                why TEXT, agent TEXT,
                waits INTEGER NOT NULL DEFAULT 0,
                pid INTEGER, began INTEGER, program TEXT,       -- its tool, until that is gone
                folder TEXT,            -- the name of its folder, also when that is deleted
                reads INTEGER NOT NULL DEFAULT 0,       -- it marks messages as read
                -- `exit` is the status for a change on a page
                unwanted INTEGER NOT NULL DEFAULT 0, got INTEGER NOT NULL DEFAULT 0, exit INTEGER, out_size INTEGER, err_size INTEGER,
                lost TEXT CHECK (lost IN ('large', 'room')),    -- why what it said was never kept
                kept INTEGER NOT NULL DEFAULT 0,        -- `said` has what it said
                UNIQUE (mac, number));
             -- Standard output (0) and standard error (1) in pieces, of a call that is kept, or that runs. Any others are on their way out.
             CREATE TABLE said (call INTEGER NOT NULL, out INTEGER NOT NULL, n INTEGER NOT NULL, bytes BLOB NOT NULL, PRIMARY KEY (call, out, n));
             CREATE INDEX lost ON calls (mac, agent, tool) WHERE reads AND NOT got;
             CREATE INDEX kept ON calls (mac, got, ended, out_size, err_size) WHERE kept;
             CREATE INDEX tools ON calls (pid) WHERE pid IS NOT NULL;
             CREATE INDEX noted ON calls (mac) WHERE tool IS NULL;
             -- Which lost calls a call for an inbox was given.
             CREATE TABLE carried (mac TEXT NOT NULL, number TEXT NOT NULL, lost TEXT NOT NULL,
                PRIMARY KEY (mac, number, lost)) WITHOUT ROWID;
             CREATE TABLE whole (since INTEGER NOT NULL, alive INTEGER NOT NULL);
             PRAGMA user_version = 1;",
        )?,
        VERSION => {}
        _ => {
            return Err(format!("it is from another version of Millryte ({version})").into())
        }
    }
    let known: Option<(i64, i64)> = t
        .query_row("SELECT since, alive FROM whole", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let whole = match known {
        Some((since, alive)) if alive <= now && now - alive <= PAUSE => since,
        // New, from a copy, after a pause, or the clock was wrong.
        _ => now,
    };
    t.execute("DELETE FROM whole", [])?;
    t.execute("INSERT INTO whole VALUES (?1, ?2)", (whole, now))?;
    // Nothing runs that this app has not started. No tool was started for what had only arrived.
    t.execute(
        "UPDATE calls SET ended = ?1, state = CASE state WHEN 'started' THEN 'unknown' ELSE 'never' END
         WHERE state IN ('arrived', 'started')",
        [now],
    )?;
    t.commit()?;
    Ok((db, whole))
}

/// The calls of this agent to this tool that marked messages as read, and whose answer it never got.
fn lost(
    db: &Connection,
    mac: &str,
    agent: &str,
    tool: &str,
    now: i64,
) -> rusqlite::Result<Vec<String>> {
    db.prepare_cached(
        "SELECT number FROM calls WHERE mac = ?1 AND agent = ?2 AND tool = ?3 AND reads AND NOT got
         AND state IN ('ended', 'stopped', 'unknown') AND (unwanted OR ended <= ?4) AND ended > ?5 ORDER BY at, number",
    )?
    .query_map(params![mac, agent, tool, now - GOT, now - RESULT], |r| r.get(0))?
    .collect()
}

impl Inner {
    /// The bytes of answers that nobody has got, of this Mac and of all, and how many Macs have some, or 1.
    fn nobody_got(&self, mac: &str) -> rusqlite::Result<(i64, i64, i64)> {
        let sums = "SELECT coalesce(sum(n) FILTER (WHERE mac = ?1), 0), coalesce(sum(n), 0), max(count(*), 1)
             FROM (SELECT mac, sum(out_size + err_size) AS n FROM calls WHERE kept AND NOT got GROUP BY mac)";
        let mut q = self.db.prepare_cached(sums)?;
        q.query_row([mac], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
    }

    /// Takes in a piece of a call that runs. An error says why it cannot be kept.
    fn take(&mut self, key: &Key, out: i64, n: i64, piece: &[u8]) -> Result<(), Output> {
        let Some(says) = self.says.get(key).filter(|s| s.lost.is_none()) else {
            // It is over, or was lost before. Nobody will read this.
            return Ok(());
        };
        if says.bytes() + piece.len() as i64 > ANSWER {
            return Err(Output::TooLarge);
        }
        // **Before the disk is full**: to take pieces out, the log needs room, and to empty the log, the store does. With none left for
        // either, all of it would stay until somebody makes room by hand.
        if (self.full)() {
            return Err(Output::NoRoom);
        }
        let put = |all: &mut Inner| {
            if !all.make_room(Some((&key.0, piece.len() as i64)))? {
                return Ok(false);
            }
            not_forced(&all.db, |db| {
                db.prepare_cached(
                    "INSERT INTO said SELECT id, ?3, ?4, ?5 FROM calls WHERE mac = ?1 AND number = ?2",
                )?
                .execute(params![key.0, key.1, out, n, piece])
            })
            .map(|n| n == 1)
        };
        match put(self) {
            Ok(true) => {}
            Ok(false) => return Err(Output::NoRoom),
            Err(e) => {
                let e: rusqlite::Error = e;
                crate::tell!("millryte: What call {} says cannot be kept: {e}", key.1);
                return Err(Output::NoRoom);
            }
        }
        if let Some(says) = self.says.get_mut(key) {
            says.pieces += 1;
        }
        Ok(())
    }

    /// Takes out the last piece of a call. 0 if there was none.
    fn one_less(&self, key: (&str, &str)) -> rusqlite::Result<usize> {
        let last = "DELETE FROM said WHERE rowid =
            (SELECT max(rowid) FROM said WHERE call = (SELECT id FROM calls WHERE mac = ?1 AND number = ?2))";
        let go = || not_forced(&self.db, |db| db.prepare_cached(last)?.execute(key));
        // On a full disk, the room that the log takes may be all there is.
        go().or_else(|_| {
            forget(&self.db)?;
            go()
        })
    }

    /// Takes out the oldest answers that were got when there are too many. What calls that run have said counts, too, and also what this Mac
    /// is about to get `more`. `false` if there is not enough room for that all the same.
    fn make_room(&mut self, more: Option<(&str, i64)>) -> rusqlite::Result<bool> {
        let (of_one, of_all) = self.kept;
        let sums = "SELECT mac, sum(out_size + err_size) FROM calls WHERE kept GROUP BY mac";
        let mut of: BTreeMap<String, i64> = self
            .db
            .prepare_cached(sums)?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let runs = self
            .says
            .iter()
            .map(|((mac, _), says)| (&**mac, says.bytes()));
        for (mac, n) in runs.chain(more) {
            *of.entry(mac.into()).or_default() += n;
        }
        let too_many =
            |of: &BTreeMap<String, i64>, n: i64| n > of_one || of.values().sum::<i64>() > of_all;
        let enough = |of: &BTreeMap<String, i64>| !of.values().any(|n| too_many(of, *n));
        if enough(&of) {
            return Ok(true);
        }
        // By the index, one after the other: there can be hundreds of thousands, and nearly always only a few have to go.
        let oldest = "SELECT id, out_size + err_size FROM calls WHERE mac = ?1 AND got = 1 AND kept ORDER BY ended LIMIT 1";
        // Macs that have none left.
        let mut none = BTreeSet::new();
        // In one step. One for each answer would hold up every other Mac for a minute, if there are thousands.
        let t = self.db.transaction()?;
        let mut removed = false;
        loop {
            let can = of
                .iter()
                .filter(|(mac, n)| !none.contains(*mac) && too_many(&of, **n));
            let Some(mac) = can.max_by_key(|(_, n)| **n).map(|(mac, _)| mac.clone()) else {
                break;
            };
            let found = t
                .prepare_cached(oldest)?
                .query_row([&mac], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
                .optional()?;
            let Some((id, size)) = found else {
                none.insert(mac);
                continue;
            };
            t.prepare_cached("UPDATE calls SET kept = 0 WHERE id = ?1")?
                .execute([id])?;
            of.entry(mac).and_modify(|n| *n -= size);
            removed = true;
        }
        t.commit()?;
        self.sweep |= removed;
        // Another Mac that has too much is no reason to refuse this one.
        Ok(more.is_none_or(|(mac, _)| !too_many(&of, of[mac])))
    }

    /// The calls whose pieces nobody needs any more, or `all` that have some.
    fn leftovers(&self, all: bool) -> rusqlite::Result<Vec<Key>> {
        let mut q = self.db.prepare_cached(
            "SELECT mac, number FROM (SELECT DISTINCT call FROM said) JOIN calls ON id = call
             WHERE ?1 OR (NOT kept AND state <> 'started')",
        )?;
        let found = q.query_map([all], |r| Ok((r.get(0)?, r.get(1)?)))?;
        // The end of one can have failed to be written down, and its row says that it runs.
        let over = self.says.iter().filter(|(_, s)| s.over);
        found.chain(over.map(|(key, _)| Ok(key.clone()))).collect()
    }

    /// 1 if it is written down. `last` as in [`Calls::ended`].
    fn write_end(
        &self,
        (mac, number): &Key,
        became: &Became,
        now: i64,
        last: [&[u8]; 2],
    ) -> rusqlite::Result<usize> {
        let (state, why, ended) = match became {
            Became::Ended(e) => ("ended", None, Some(e)),
            Became::Answered(_) => ("ended", None, None),
            Became::Stopped(why) => ("stopped", Some(why), None),
            Became::Never => ("never", None, None),
            _ => ("unknown", None, None),
        };
        let exit = match became {
            Became::Answered(status) => Some(i32::from(*status)),
            _ => ended.map(|e| e.exit),
        };
        let kept = ended.filter(|e| e.output == Output::Kept);
        let t = self.db.unchecked_transaction()?;
        let n = t.execute(
            "UPDATE calls SET state = ?3, ended = ?4, pid = NULL, why = ?5, exit = ?6, lost = ?7, kept = ?8, out_size = ?9, err_size = ?10
             WHERE mac = ?1 AND number = ?2 AND (state = 'started' OR (state = 'arrived' AND ?3 IN ('never', 'unknown')))",
            params![
                mac,
                number,
                state,
                now,
                why,
                exit,
                ended.and_then(|e| word(e.output)),
                kept.is_some(),
                ended.map(|e| e.sizes.0),
                ended.map(|e| e.sizes.1)
            ],
        )?;
        if let Some(e) = kept.filter(|_| n == 1) {
            let id = "SELECT id FROM calls WHERE mac = ?1 AND number = ?2";
            let id: i64 = t.query_row(id, (mac, number), |r| r.get(0))?;
            for (out, (size, last)) in [e.sizes.0, e.sizes.1].into_iter().zip(last).enumerate() {
                if !last.is_empty() {
                    t.prepare_cached("INSERT INTO said VALUES (?1, ?2, ?3, ?4)")?
                        .execute(params![id, out as i64, size / PIECE as i64, last])?;
                }
            }
        }
        t.commit()?;
        Ok(n)
    }

    /// Tries again to write down the ends that could not be.
    ///
    /// **None may stay here once its row is not one that waits for it.** A call whose number could not be noted has no row, and nothing of
    /// it ran. If its number came again, the old end would hit the new call while that runs.
    fn write_ends(&mut self) {
        for (key, (became, at)) in std::mem::take(&mut self.not_written) {
            let waits = "SELECT EXISTS (SELECT 1 FROM calls WHERE mac = ?1 AND number = ?2 AND state IN ('arrived', 'started'))";
            let done = self.write_end(&key, &became, at, [&[], &[]]).and_then(|n| {
                Ok(n == 1
                    || !self
                        .db
                        .query_row(waits, (&key.0, &key.1), |r| r.get::<_, bool>(0))?)
            });
            if done != Ok(true) {
                self.not_written.insert(key, (became, at));
            }
        }
    }

    /// The answer to a call whose number was there before.
    fn known_call(&self, call: &Allowed, known: Option<Known>) -> No {
        let sum = call.sum().map(Into::into);
        let this = (call.tool().into(), call.name().into(), sum);
        self.known_as((call.mac(), call.number()), this, known)
    }

    fn known_as(&self, (mac, number): (&str, &str), this: Known, known: Option<Known>) -> No {
        if known.is_some_and(|known| known != this) {
            let why = "This number belongs to another call";
            return No::Refused(Refused::new(Code::Malformed, why));
        }
        No::Known(number.into(), self.became(mac, number))
    }

    /// A number that is there. If it cannot be read, nobody knows.
    fn became(&self, mac: &str, number: &str) -> Became {
        self.known(mac, number)
            .ok()
            .flatten()
            .unwrap_or(Became::Unknown)
    }

    fn known(&self, mac: &str, number: &str) -> rusqlite::Result<Option<Became>> {
        if let Some((became, _)) = self.not_written.get(&(mac.into(), number.into())) {
            return Ok(Some(became.clone()));
        }
        self.db
            .query_row(
                "SELECT state, exit, lost, kept, why, out_size, err_size, sum IS NULL FROM calls WHERE mac = ?1 AND number = ?2",
                (mac, number),
                |r| {
                    Ok(match r.get::<_, String>(0)?.as_str() {
                        "arrived" | "started" => Became::Running,
                        "never" => Became::Never,
                        "stopped" => Became::Stopped(r.get(4)?),
                        // Of what it is, only a change on a page has no sum.
                        "ended" if r.get(7)? => Became::Answered(r.get(1)?),
                        "ended" => Became::Ended(Ended {
                            exit: r.get(1)?,
                            sizes: (r.get(5)?, r.get(6)?),
                            output: match (r.get(3)?, r.get::<_, Option<String>>(2)?.as_deref()) {
                                (true, _) => Output::Kept,
                                (_, None) => Output::Gone,
                                (_, Some("large")) => Output::TooLarge,
                                (_, Some(_)) => Output::NoRoom,
                            },
                        }),
                        _ => Became::Unknown,
                    })
                },
            )
            .optional()
    }

    fn ask(&self, mac: &str, number: &str, age: Option<u64>, now: i64) -> Became {
        match self.known(mac, number) {
            Ok(None) => {}
            Ok(Some(b)) => return b,
            Err(_) => return Became::Unknown,
        }
        let age = age.map(|s| i64::try_from(s).unwrap_or(i64::MAX).saturating_mul(SECOND));
        if age.is_some_and(|a| a >= NUMBER) {
            return Became::TooOld;
        }
        // A second more, because it was counted in whole ones.
        let never = age.is_some_and(|a| now - a - SECOND >= self.whole);
        let state = if never { "never" } else { "unknown" };
        // So that it is not run if it still arrives. If that cannot be made sure of, it is not said that nothing was done.
        let noted = self.db.execute(
            "INSERT INTO calls (mac, number, at, ended, state) SELECT ?1, ?2, ?3, ?3, ?4
             WHERE (SELECT count(*) FROM calls WHERE mac = ?1 AND tool IS NULL) < ?5",
            params![mac, number, now, state, NOTED],
        );
        if never && noted == Ok(1) {
            Became::Never
        } else {
            Became::Unknown
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::check::{Approved, Check, Mac};
    use super::super::folder::Folder;
    use super::super::list::Lists;
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering::SeqCst};
    use std::sync::Arc;

    const LAPTOP: &str = "3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a";
    const TOWER: &str = "c01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01d";
    const DESK: &str = "d35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35cd35c";
    const NONE: Duration = Duration::ZERO;

    struct All;
    impl Approved for All {
        fn while_approved<T>(&self, _: &str, f: impl FnOnce(&Mac) -> T) -> Option<T> {
            Some(f(&Mac {
                name: "Laptop".into(),
                sign_off: false,
            }))
        }
    }

    struct Place {
        home: tempfile::TempDir,
        now: Arc<AtomicI64>,
    }

    impl Place {
        fn new() -> Place {
            Place {
                home: tempfile::tempdir().unwrap(),
                now: Arc::new(AtomicI64::new(1_800_000_000_000)),
            }
        }
        fn open(&self) -> Calls {
            self.try_open().unwrap()
        }
        fn try_open(&self) -> Result<Calls, String> {
            let now = self.now.clone();
            Calls::with(self.home.path(), Box::new(move || now.load(SeqCst)))
        }
        fn pass(&self, ms: i64) {
            self.now.fetch_add(ms, SeqCst);
        }
        /// As if the app had run all the time.
        fn run(&self, c: &Calls, ms: i64) {
            for _ in 0..ms / MINUTE {
                self.pass(MINUTE);
            }
            c.tick().unwrap();
        }
    }

    fn number(n: u32) -> String {
        format!("{n:032x}")
    }

    fn send(c: &Calls, mac: &str, n: u32, text: &str) -> Result<Allowed, No> {
        let check = Check {
            lists: Lists::built_in(),
            me: TOWER,
            macs: &All,
        };
        let line = json!({ "call": { "number": number(n), "kind": "command", "tool": "floor", "command": "say",
            "args": [["", text]], "stdin": null, "start_within": 41, "from": {} } });
        check.call(
            mac,
            line.to_string().as_bytes(),
            |_| Ok(Folder::none()),
            |a| c.note(a),
        )
    }

    fn ask(c: &Calls, n: u32, age: u64) -> Became {
        c.became(LAPTOP, &number(n), Some(age), NONE)
    }

    fn end(said: &str) -> Ended {
        Ended {
            exit: 3,
            sizes: (said.len() as i64, 1),
            output: Output::Kept,
        }
    }

    /// As a tool does it: full pieces while it runs, and the rest with its end.
    fn ends(c: &Calls, a: &Allowed, exit: i32, out: &[u8], err: &[u8]) {
        let last = [out, err].map(|said| said.as_chunks::<PIECE>().1);
        for (o, said) in [out, err].into_iter().enumerate() {
            for (n, piece) in said.as_chunks::<PIECE>().0.iter().enumerate() {
                c.says((a.mac(), a.number()), o as i64, n as i64, piece);
            }
        }
        c.ended(a, exit, (out.len() as i64, err.len() as i64), last);
    }

    /// One that runs, and has said so many full pieces of this.
    fn runs(c: &Calls, mac: &str, n: u32, pieces: i64, of: &str) -> Allowed {
        let a = send(c, mac, n, "a").unwrap();
        c.started(&a, &no_tool()).unwrap();
        for i in 0..pieces {
            says(c, &a, i, of);
        }
        a
    }

    fn says(c: &Calls, a: &Allowed, n: i64, of: &str) {
        let piece = of.repeat(PIECE / of.len() + 1);
        c.says((a.mac(), a.number()), 0, n, &piece.as_bytes()[..PIECE]);
    }

    fn output(c: &Calls, mac: &str, n: u32) -> Output {
        match c.became(mac, &number(n), None, NONE) {
            Became::Ended(e) => e.output,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_call_that_was_given_up_and_cannot_be_written_down_is_unknown() {
        let p = Place::new();
        let c = p.open();
        p.pass(MINUTE);
        let a = send(&c, LAPTOP, 1, "a").unwrap();
        c.lock().db.execute_batch("PRAGMA query_only = ON").unwrap();
        c.given_up(&a);
        assert_eq!(ask(&c, 1, 0), Became::Unknown);
        c.lock()
            .db
            .execute_batch("PRAGMA query_only = OFF")
            .unwrap();
        c.tick().unwrap();
        assert_eq!(ask(&c, 1, 0), Became::Unknown);
    }

    #[test]
    fn more_than_an_answer_may_have_goes_while_the_command_runs() {
        let p = Place::new();
        let c = p.open();
        let a = runs(&c, LAPTOP, 1, ANSWER / PAGE, "Kuchen");
        assert_eq!(pieces(&c), ANSWER / PAGE);
        says(&c, &a, ANSWER / PAGE, "Kuchen");
        assert_eq!(pieces(&c), 0);
        c.ended(&a, 0, (ANSWER + PAGE, 0), [b"", b""]);
        assert_eq!(output(&c, LAPTOP, 1), Output::TooLarge);
    }

    #[test]
    fn a_number_that_is_known_never_runs_again() {
        let p = Place::new();
        let c = p.open();
        let known = |c: &Calls| match send(c, LAPTOP, 1, "a") {
            Err(No::Known(_, b)) => b,
            other => panic!("{other:?}"),
        };
        let a = send(&c, LAPTOP, 1, "a").unwrap();
        assert_eq!(known(&c), Became::Running);
        c.started(&a, &no_tool()).unwrap();
        assert_eq!(known(&c), Became::Running);
        assert!(c.started(&a, &no_tool()).is_err(), "a second start");
        ends(&c, &a, 3, b"done", b"!");
        assert_eq!(known(&c), Became::Ended(end("done")));
        assert!(c.started(&a, &no_tool()).is_err());
        // Another call under the same number.
        assert!(
            matches!(send(&c, LAPTOP, 1, "b"), Err(No::Refused(r)) if r.code == Code::Malformed)
        );
        drop(c);
        assert_eq!(known(&p.open()), Became::Ended(end("done")));
        // Another Mac's numbers are its own.
        let c = p.open();
        assert_eq!(c.became(DESK, &number(1), Some(0), NONE), Became::Unknown);
        assert!(send(&c, DESK, 2, "a").is_ok());
    }

    /// The app is gone at each step, and is opened again.
    #[test]
    fn after_a_crash_nothing_is_called_undone_that_may_have_been_done() {
        let p = Place::new();
        let c = p.open();
        send(&c, LAPTOP, 1, "a").unwrap();
        let started = send(&c, LAPTOP, 2, "a").unwrap();
        c.started(&started, &no_tool()).unwrap();
        let stopped = send(&c, LAPTOP, 3, "a").unwrap();
        c.started(&stopped, &no_tool()).unwrap();
        c.stopped(&stopped, "The app was closed");
        let late = send(&c, LAPTOP, 4, "a").unwrap();
        c.given_up(&late);
        drop(c);
        p.pass(MINUTE);
        let c = p.open();
        assert_eq!(ask(&c, 1, 61), Became::Never);
        assert_eq!(ask(&c, 2, 61), Became::Unknown);
        assert_eq!(ask(&c, 3, 61), Became::Stopped("The app was closed".into()));
        assert_eq!(ask(&c, 4, 61), Became::Never);
    }

    #[test]
    fn what_never_arrived_is_not_run_when_it_arrives_after_all() {
        let p = Place::new();
        let c = p.open();
        p.pass(MINUTE);
        assert_eq!(ask(&c, 1, 10), Became::Never);
        assert_eq!(
            send(&c, LAPTOP, 1, "a").unwrap_err(),
            No::Known(number(1), Became::Never)
        );
        // Not whole since then, or nobody knows since when.
        assert_eq!(ask(&c, 2, 100), Became::Unknown);
        assert_eq!(c.became(LAPTOP, &number(3), None, NONE), Became::Unknown);
        for n in [2, 3] {
            assert_eq!(
                send(&c, LAPTOP, n, "a").unwrap_err(),
                No::Known(number(n), Became::Unknown)
            );
        }
        // Made in the second before it was whole.
        assert_eq!(ask(&c, 4, 60), Became::Unknown);
        assert_eq!(ask(&c, 5, 59), Became::Never);
        assert_eq!(ask(&c, 6, u64::MAX), Became::TooOld);
    }

    #[test]
    fn numbers_are_whole_only_if_the_app_was_never_away_for_long() {
        // How long the app was away, and whether it still knows about a number from before.
        for (away, whole) in [(0, true), (PAUSE, true), (PAUSE + 1, false), (-1, false)] {
            let p = Place::new();
            let c = p.open();
            p.run(&c, 10 * MINUTE);
            drop(c);
            p.pass(away);
            let c = p.open();
            let age = (away.max(0) / SECOND) as u64 + 5;
            let want = if whole {
                Became::Never
            } else {
                Became::Unknown
            };
            assert_eq!(ask(&c, 1, age), want, "{away}");
            p.run(&c, MINUTE);
            assert_eq!(ask(&c, 2, 5), Became::Never, "{away}");
        }
    }

    #[test]
    fn an_older_store_that_is_put_back_does_not_say_never() {
        let p = Place::new();
        let c = p.open();
        drop(c);
        let copy = std::fs::read(file(p.home.path())).unwrap();
        p.pass(10 * MINUTE);
        let c = p.open();
        let a = send(&c, LAPTOP, 1, "a").unwrap();
        c.started(&a, &no_tool()).unwrap();
        ends(&c, &a, 3, b"done", b"!");
        drop(c);
        std::fs::write(file(p.home.path()), copy).unwrap();
        assert_eq!(ask(&p.open(), 1, 1), Became::Unknown);
    }

    #[test]
    fn results_go_after_a_day_and_numbers_after_thirty() {
        let p = Place::new();
        let c = p.open();
        let a = send(&c, LAPTOP, 1, "a").unwrap();
        c.started(&a, &no_tool()).unwrap();
        ends(&c, &a, 3, b"done", b"!");
        let runs = send(&c, LAPTOP, 2, "a").unwrap();
        c.started(&runs, &no_tool()).unwrap();
        p.run(&c, RESULT - MINUTE);
        assert_eq!(ask(&c, 1, 0), Became::Ended(end("done")));
        assert_eq!(c.said(LAPTOP, &number(1)), b"done!");
        p.run(&c, MINUTE);
        let without = Ended {
            output: Output::Gone,
            ..end("done")
        };
        assert_eq!(ask(&c, 1, 0), Became::Ended(without.clone()));
        assert_eq!(c.said(LAPTOP, &number(1)), b"");
        assert_eq!(pieces(&c), 0);
        p.run(&c, NUMBER - RESULT - MINUTE);
        assert_eq!(ask(&c, 1, 0), Became::Ended(without));
        p.run(&c, MINUTE);
        let age = (NUMBER / SECOND) as u64;
        assert_eq!(ask(&c, 1, age), Became::TooOld);
        // One that still runs is not forgotten.
        assert_eq!(ask(&c, 2, age), Became::Running);
    }

    fn pieces(c: &Calls) -> i64 {
        let n = "SELECT count(*) FROM said";
        c.lock().db.query_row(n, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn an_answer_is_kept_and_given_out_in_pieces() {
        let p = Place::new();
        let c = p.open();
        let (out, err) = ([1; PIECE + 7], [2; 3]);
        let a = send(&c, LAPTOP, 1, "a").unwrap();
        c.started(&a, &no_tool()).unwrap();
        ends(&c, &a, 3, &out, &err);
        let piece = |mac, (out, n)| c.piece(mac, &number(1), out, n).unwrap().map(|p| p.len());
        assert_eq!(
            [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1)].map(|p| piece(LAPTOP, p)),
            [Some(PIECE), Some(7), None, Some(3), None]
        );
        assert_eq!(piece(DESK, (0, 0)), None);
        assert_eq!(c.said(LAPTOP, &number(1)), [&out[..], &err].concat());
    }

    /// Its number is too old when it ends. The answer is there for as long as any other.
    #[test]
    fn the_answer_of_a_command_that_ran_for_weeks_is_kept_like_any_other() {
        let p = Place::new();
        let c = p.open();
        for (n, said) in [(1, "done"), (2, "")] {
            let a = send(&c, LAPTOP, n, "a").unwrap();
            c.started(&a, &no_tool()).unwrap();
            c.lock().db.execute("UPDATE calls SET at = 0", []).unwrap();
            ends(&c, &a, 0, said.as_bytes(), b"");
        }
        let numbers = || {
            let n = "SELECT count(*) FROM calls";
            c.lock().db.query_row(n, [], |r| r.get::<_, i64>(0))
        };
        c.tick().unwrap();
        assert_eq!(kept(&c, LAPTOP, [1, 2]), [true, true]);
        assert_eq!(c.said(LAPTOP, &number(1)), b"done");
        p.run(&c, RESULT);
        assert_eq!(pieces(&c), 0);
        // What was said goes first, and the number a minute later.
        p.run(&c, MINUTE);
        assert_eq!(numbers(), Ok(0));
    }

    const PAGE: i64 = PIECE as i64;

    #[test]
    fn a_piece_goes_in_only_while_its_call_runs() {
        let _in_time = crate::across::run::tests::in_time();
        let p = Place::new();
        let c = p.open();
        type Ends = fn(&Calls, &Allowed);
        let all: [(Ends, i64); 4] = [
            (|c, a| c.stopped(a, "gone"), 0),
            (|c, a| c.lost_sight(a), 0),
            (|c, a| c.given_up(a), 0),
            (|c, a| c.ended(a, 0, (2 * PAGE, 0), [b"", b""]), 2),
        ];
        for (n, (end, left)) in all.into_iter().enumerate() {
            let a = runs(&c, LAPTOP, n as u32, 2, "Kuchen");
            assert_eq!(pieces(&c), 2, "{n}");
            // Nobody gets it before the end.
            let first = c.piece(LAPTOP, &number(n as u32), 0, 0).unwrap();
            assert!(first.is_none());
            end(&c, &a);
            // A program that the command left behind goes on.
            says(&c, &a, 2, "Brot");
            assert_eq!(pieces(&c), left, "{n}");
            assert!(c.lock().says.is_empty());
        }
    }

    #[test]
    fn what_a_command_had_said_before_a_crash_is_in_no_file_after_it() {
        let p = Place::new();
        let c = p.open();
        runs(&c, LAPTOP, 1, 3, "Kuchen");
        assert!(has(&on_the_disk(&p), b"Kuchen"));
        drop(c);
        // The store can be used before all that is gone, and nobody gets any of it.
        let c = p.open();
        assert_eq!((ask(&c, 1, 0), pieces(&c)), (Became::Unknown, 3));
        assert!(c.said(LAPTOP, &number(1)).is_empty());
        c.tick().unwrap();
        assert_eq!(pieces(&c), 0);
        assert!(!has(&on_the_disk(&p), b"Kuchen"));
    }

    /// Its number is as old as numbers get, too. It goes only after what was said, or nothing would lead to that any more.
    #[test]
    fn what_was_left_behind_goes_also_after_a_very_long_time() {
        let p = Place::new();
        let c = p.open();
        let a = runs(&c, LAPTOP, 1, 3, "Kuchen");
        c.gone(&no_tool()).unwrap();
        drop((c, a));
        p.pass(NUMBER + MINUTE);
        let c = p.open();
        assert_eq!(pieces(&c), 3);
        c.tick().unwrap();
        assert_eq!(pieces(&c), 0);
        let numbers = "SELECT count(*) FROM calls";
        let numbers = c.lock().db.query_row(numbers, [], |r| r.get(0));
        assert_eq!(numbers, Ok(0));
    }

    /// In one step, the log would need as much room as all that goes.
    #[test]
    fn what_goes_never_takes_much_room_in_the_log() {
        let p = Place::new();
        let c = p.open();
        let log = || {
            std::fs::metadata(p.home.path().join("calls.db-wal"))
                .unwrap()
                .len()
        };
        let a = runs(&c, LAPTOP, 1, 160, "Kuchen");
        c.ended(&a, 0, (160 * PAGE, 0), [b"", b""]);
        forget(&c.lock().db).unwrap();
        // The log keeps its size until it is emptied.
        c.lock()
            .db
            .execute("UPDATE calls SET kept = 0", [])
            .unwrap();
        let key = (LAPTOP.to_string(), number(1));
        c.let_go(&key).unwrap();
        assert_eq!(pieces(&c), 0);
        assert!(log() < 6 << 20, "{}", log());
    }

    #[test]
    fn what_is_let_go_while_the_app_runs_is_in_no_file_a_minute_later() {
        let p = Place::new();
        let c = p.open();
        let a = runs(&c, LAPTOP, 1, 3, "Kuchen");
        c.stopped(&a, "gone");
        p.run(&c, MINUTE);
        assert!(!has(&on_the_disk(&p), b"Kuchen"));
    }

    #[test]
    fn a_mac_that_joins_another_one_keeps_nothing_that_was_said() {
        let p = Place::new();
        let c = p.open();
        let a = runs(&c, LAPTOP, 1, 2, "Kuchen");
        c.take_out_all_answers().unwrap();
        assert!(!has(&on_the_disk(&p), b"Kuchen"));
        says(&c, &a, 2, "Kuchen");
        assert_eq!(pieces(&c), 0);
        c.ended(&a, 0, (3 * PAGE, 0), [b"", b""]);
        assert_eq!(output(&c, LAPTOP, 1), Output::NoRoom);
    }

    #[test]
    fn a_command_that_goes_over_the_limit_loses_its_output_and_no_other_does() {
        let p = Place::new();
        let c = p.open();
        c.lock().kept = (4 * PAGE, 6 * PAGE);
        // Answers that were got make room first, also for one that still runs.
        let old = runs(&c, LAPTOP, 1, 2, "a");
        c.ended(&old, 0, (2 * PAGE, 0), [b"", b""]);
        c.got(LAPTOP, &number(1), true).unwrap();
        let large = runs(&c, LAPTOP, 2, 3, "Kuchen");
        assert_eq!(output(&c, LAPTOP, 1), Output::Gone);
        // Others that run at the same time, one with little and one with a piece of its own.
        let small = runs(&c, LAPTOP, 3, 0, "");
        let other = runs(&c, LAPTOP, 4, 1, "Brot");
        assert_eq!(pieces(&c), 4);
        says(&c, &large, 3, "Kuchen");
        assert_eq!(pieces(&c), 1, "its room is free at once");
        assert!(!has(&on_the_disk(&p), b"Kuchen"));
        // It stays lost, although there is room again.
        says(&c, &large, 4, "Kuchen");
        assert_eq!(pieces(&c), 1);
        says(&c, &other, 1, "Brot");
        c.lock().kept = (1, 1);
        c.ended(&large, 7, (5 * PAGE + 1, 0), [b"x", b""]);
        c.ended(&small, 0, (8, 1), [b"messages", b"!"]);
        assert_eq!(c.said(LAPTOP, &number(3)), b"messages!");
        c.lock().kept = (4 * PAGE, 6 * PAGE);
        c.ended(&other, 0, (2 * PAGE, 0), [b"", b""]);
        assert_eq!(c.said(LAPTOP, &number(4)).len(), 2 * PIECE);
        let lost = Ended {
            exit: 7,
            sizes: (5 * PAGE + 1, 0),
            output: Output::NoRoom,
        };
        assert_eq!(ask(&c, 2, 0), Became::Ended(lost.clone()));
        drop(c);
        assert_eq!(ask(&p.open(), 2, 0), Became::Ended(lost));
    }

    #[test]
    fn what_all_macs_say_together_has_a_limit_too() {
        let p = Place::new();
        let c = p.open();
        c.lock().kept = (4 * PAGE, 6 * PAGE);
        runs(&c, LAPTOP, 1, 4, "a");
        let desk = runs(&c, DESK, 1, 2, "b");
        assert_eq!(pieces(&c), 6);
        says(&c, &desk, 2, "b");
        assert_eq!(pieces(&c), 4);
    }

    #[test]
    fn what_was_not_the_answer_makes_way_for_it() {
        let p = Place::new();
        let c = p.open();
        c.lock().kept = (2 * PAGE, 2 * PAGE);
        // Too much for the room, and still nothing that the answer has to pay for.
        let a = runs(&c, LAPTOP, 1, 3, "Kuchen");
        assert_eq!(pieces(&c), 0);
        c.unsay((LAPTOP, &number(1)));
        says(&c, &a, 0, "Brot");
        c.unsay((LAPTOP, &number(1)));
        assert_eq!(pieces(&c), 0);
        says(&c, &a, 0, "Torte");
        c.ended(&a, 0, (PAGE + 1, 0), [b"!", b""]);
        assert!(c.said(LAPTOP, &number(1)).starts_with(b"TorteTorte"));
    }

    /// As on a full disk: tests/full.rs has a real one.
    #[test]
    fn an_output_that_cannot_be_written_is_said_to_be_lost() {
        let p = Place::new();
        let c = p.open();
        let a = runs(&c, LAPTOP, 1, 1, "Kuchen");
        let no = "CREATE TEMP TRIGGER t BEFORE INSERT ON said BEGIN SELECT RAISE(ABORT, 'no'); END";
        c.lock().db.execute_batch(no).unwrap();
        says(&c, &a, 1, "Kuchen");
        assert_eq!(pieces(&c), 0);
        ends(&c, &runs(&c, LAPTOP, 2, 0, ""), 5, b"a", b"");
        c.lock().db.execute_batch("DROP TRIGGER t").unwrap();
        c.ended(&a, 4, (2 * PAGE, 0), [b"", b""]);
        for (n, exit) in [(1, 4), (2, 5)] {
            let Became::Ended(e) = ask(&c, n, 0) else {
                panic!("{n}")
            };
            assert_eq!((e.exit, e.output), (exit, Output::NoRoom), "{n}");
        }
    }

    /// What is left is needed to take out what was said so far. The small end of an output is kept all the same.
    #[test]
    fn a_large_output_stops_before_the_disk_is_full() {
        let p = Place::new();
        let c = p.open();
        let a = runs(&c, LAPTOP, 1, 2, "Kuchen");
        c.lock().full = Box::new(|| true);
        says(&c, &a, 2, "Kuchen");
        assert_eq!(pieces(&c), 0);
        c.ended(&a, 0, (3 * PAGE, 0), [b"", b""]);
        assert_eq!(output(&c, LAPTOP, 1), Output::NoRoom);
        ends(&c, &runs(&c, LAPTOP, 2, 0, ""), 0, b"a", b"");
        assert_eq!(c.said(LAPTOP, &number(2)), b"a");
    }

    /// The disk is full just when it ends: there is room to take out one piece after the other, but not all of them in one step.
    #[test]
    fn a_large_output_whose_end_finds_no_room_is_said_to_have_run() {
        let p = Place::new();
        let c = p.open();
        let a = runs(&c, LAPTOP, 1, 3, "Kuchen");
        let no = "CREATE TEMP TRIGGER t BEFORE INSERT ON said BEGIN SELECT RAISE(ABORT, 'no'); END;
            CREATE TEMP TRIGGER u BEFORE UPDATE OF state ON calls WHEN (SELECT count(*) FROM said WHERE call = old.id) > 1
                BEGIN SELECT RAISE(ABORT, 'no'); END";
        c.lock().db.execute_batch(no).unwrap();
        c.ended(&a, 5, (3 * PAGE + 1, 0), [b"!", b""]);
        assert_eq!((output(&c, LAPTOP, 1), pieces(&c)), (Output::NoRoom, 0));
        assert!(
            c.lock().not_written.is_empty(),
            "it is written down at once"
        );
        assert!(!has(&on_the_disk(&p), b"Kuchen"));
    }

    /// The end of a call is really on the disk, whatever was written before it.
    #[test]
    fn only_a_piece_is_written_without_waiting_for_the_disk() {
        let p = Place::new();
        let c = p.open();
        let how = |db: &Connection| {
            db.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        assert_eq!(not_forced(&c.lock().db, |db| Ok(how(db))), Ok(1));
        assert_eq!(how(&c.lock().db), 2);
        let failed: rusqlite::Result<()> =
            not_forced(&c.lock().db, |_| Err(rusqlite::Error::InvalidQuery));
        assert!(failed.is_err());
        assert_eq!(how(&c.lock().db), 2);
    }

    #[test]
    fn whoever_asks_with_wait_hears_of_the_end() {
        let _in_time = crate::across::run::tests::in_time();
        let p = Place::new();
        let c = p.open();
        let a = send(&c, LAPTOP, 1, "a").unwrap();
        c.started(&a, &no_tool()).unwrap();
        let long = Duration::from_secs(20);
        std::thread::scope(|s| {
            let start = Instant::now();
            let waits = s.spawn(|| c.became(LAPTOP, &number(1), Some(0), long));
            std::thread::sleep(Duration::from_millis(50));
            assert!(!waits.is_finished());
            ends(&c, &a, 3, b"done", b"!");
            assert_eq!(waits.join().unwrap(), Became::Ended(end("done")));
            assert!(start.elapsed() < long / 2);
        });
        let b = send(&c, LAPTOP, 2, "a").unwrap();
        c.started(&b, &no_tool()).unwrap();
        let short = Duration::from_millis(30);
        assert_eq!(
            c.became(LAPTOP, &number(2), Some(0), short),
            Became::Running
        );
    }

    /// Of no program that runs.
    fn no_tool() -> Process {
        Process {
            pid: 99_999_999,
            began: 1,
            program: "floor".into(),
        }
    }

    const NOTHING: [u32; 0] = [];

    /// All that is in the files of the store.
    fn on_the_disk(p: &Place) -> Vec<u8> {
        let all = ["calls.db", "calls.db-wal"].map(|n| p.home.path().join(n));
        all.iter()
            .flat_map(|f| std::fs::read(f).unwrap_or_default())
            .collect()
    }

    fn has(all: &[u8], text: &[u8]) -> bool {
        all.windows(text.len()).any(|w| w == text)
    }

    #[test]
    fn a_mac_that_gives_up_the_records_keeps_the_numbers_and_no_answer() {
        let p = Place::new();
        let c = p.open();
        // The last one was never fetched.
        for (n, got) in [(1, true), (2, false)] {
            let a = send(&c, LAPTOP, n, "a").unwrap();
            c.started(&a, &no_tool()).unwrap();
            ends(&c, &a, 3, b"Kuchen", b"!");
            if got {
                c.got(LAPTOP, &number(n), true).unwrap();
            }
        }
        assert!(has(&on_the_disk(&p), b"Kuchen"));
        c.take_out_all_answers().unwrap();
        assert!(!has(&on_the_disk(&p), b"Kuchen"));
        drop(c);
        let c = p.open();
        for n in [1, 2] {
            assert!(
                matches!(send(&c, LAPTOP, n, "a"), Err(No::Known(..))),
                "{n}"
            );
        }
        assert_eq!(kept(&c, LAPTOP, [1, 2]), [false, false]);
    }

    /// The copy as it arrives: one file, and nothing beside it.
    fn copy_of(p: &Place) -> PathBuf {
        let to = p.home.path().join("a copy, 100%?#.db");
        let _ = std::fs::remove_file(&to);
        crate::update::store::copy(&p.home.path().join("calls.db"), &to).unwrap();
        to
    }

    #[test]
    fn the_calls_of_the_mac_before_are_taken_in_and_the_row_that_says_more_stays() {
        let (old, new) = (Place::new(), Place::new());
        let (o, n) = (old.open(), new.open());
        let ended = |c: &Calls, i: u32, said: &[u8]| {
            let a = send(c, LAPTOP, i, "a").unwrap();
            c.started(&a, &no_tool()).unwrap();
            ends(c, &a, 3, said, b"!");
        };
        // Only there: an answer longer than a piece, one that had arrived, and one that ran.
        let long = b"Kuchen".repeat(PIECE / 3);
        ended(&o, 1, &long);
        send(&o, LAPTOP, 2, "a").unwrap();
        let a = send(&o, LAPTOP, 3, "a").unwrap();
        o.started(&a, &no_tool()).unwrap();
        // On both. 4 and 5: only one of the two has run it. 6: only this Mac still has the answer.
        ended(&o, 4, b"there");
        assert_eq!(n.became(LAPTOP, &number(4), Some(0), NONE), Became::Unknown);
        ended(&n, 5, b"here");
        assert_eq!(o.became(LAPTOP, &number(5), Some(0), NONE), Became::Unknown);
        ended(&o, 6, b"there");
        o.take_out_all_answers().unwrap();
        ended(&o, 1 + 6, b"there");
        ended(&n, 6, b"here");
        // Only here, and it still runs.
        let runs = send(&n, LAPTOP, 8, "a").unwrap();
        n.started(&runs, &no_tool()).unwrap();
        send(&o, LAPTOP, 8, "a").unwrap();
        ended(&o, 9, &long);

        let copy = copy_of(&old);
        let before = std::fs::read(&copy).unwrap();
        let first = |c: &Calls, i: u32| c.piece(LAPTOP, &number(i), 0, 0).unwrap();
        for again in [false, true] {
            n.take_in(&copy).unwrap();
            assert_eq!(output(&n, LAPTOP, 1), Output::Gone);
            assert_eq!(ask(&n, 2, 0), Became::Never, "again: {again}");
            assert_eq!(ask(&n, 3, 0), Became::Unknown);
            assert!(matches!(ask(&n, 4, 0), Became::Ended(_)));
            assert_eq!(first(&n, 5).as_deref(), Some(&b"here"[..]));
            assert_eq!(first(&n, 6).as_deref(), Some(&b"here"[..]));
            assert_eq!(first(&n, 7).as_deref(), Some(&b"there"[..]));
            assert_eq!(ask(&n, 8, 0), Became::Running);
            assert_eq!(first(&n, 9).as_deref(), Some(&long[..PIECE]));
            // None of them runs a second time.
            for i in 1..=9 {
                assert!(
                    matches!(send(&n, LAPTOP, i, "a"), Err(No::Known(..))),
                    "{i}"
                );
            }
            // Nothing of the other Mac's processes.
            assert_eq!(n.left().unwrap().len(), 1);
        }
        assert_eq!(std::fs::read(&copy).unwrap(), before);
        let beside = |part| crate::old_records::beside(&copy, part).exists();
        assert!(!beside("-wal") && !beside("-shm"));
    }

    /// The other Mac may have run it before the move, and its number was not noted or is gone.
    #[test]
    fn an_old_number_that_neither_mac_knows_is_never_called_undone_after_a_move() {
        let (old, new) = (Place::new(), Place::new());
        let (o, n) = (old.open(), new.open());
        new.run(&n, 10 * MINUTE);
        assert_eq!(ask(&n, 1, 60), Became::Never);
        drop(o);
        n.take_in(&copy_of(&old)).unwrap();
        assert_eq!(ask(&n, 2, 60), Became::Unknown);
        drop(n);
        let n = new.open();
        assert_eq!(ask(&n, 3, 60), Became::Unknown, "after a restart");
    }

    #[test]
    fn a_copy_that_is_not_whole_is_not_taken_in_and_can_be_later() {
        let (old, new) = (Place::new(), Place::new());
        let (o, n) = (old.open(), new.open());
        send(&o, LAPTOP, 1, "a").unwrap();
        let copy = copy_of(&old);
        let log = crate::old_records::beside(&copy, "-wal");
        std::fs::write(&log, "x").unwrap();
        assert!(n.take_in(&copy).unwrap_err().contains("beside it"));
        std::fs::remove_file(&log).unwrap();
        let other = Connection::open(&copy).unwrap();
        other
            .execute_batch("PRAGMA journal_mode = DELETE; PRAGMA user_version = 2")
            .unwrap();
        assert!(n.take_in(&copy).unwrap_err().contains("another version"));
        assert_eq!(n.knows(LAPTOP, &number(1)), None);
        other.execute_batch("PRAGMA user_version = 1").unwrap();
        drop(other);
        n.take_in(&copy).unwrap();
        assert_eq!(ask(&n, 1, 0), Became::Never);
    }

    #[test]
    fn answers_that_another_program_keeps_on_the_disk_are_not_called_gone() {
        let p = Place::new();
        let c = p.open();
        let a = send(&c, LAPTOP, 1, "a").unwrap();
        c.started(&a, &no_tool()).unwrap();
        ends(&c, &a, 3, b"Kuchen", b"!");
        let other = Connection::open(p.home.path().join("calls.db")).unwrap();
        other.execute_batch("BEGIN").unwrap();
        let count = "SELECT count(*) FROM calls";
        assert_eq!(other.query_row(count, [], |r| r.get(0)), Ok(1));
        let e = c.take_out_all_answers().unwrap_err();
        assert!(e.to_string().contains("Another program"), "{e}");
        assert!(has(&on_the_disk(&p), b"Kuchen"));
        // No row changes this time.
        other.execute_batch("COMMIT").unwrap();
        c.take_out_all_answers().unwrap();
        assert!(!has(&on_the_disk(&p), b"Kuchen"));
    }

    #[test]
    fn an_answer_that_is_too_old_is_in_no_file() {
        let p = Place::new();
        let c = p.open();
        // The second one takes more than a page.
        for (n, text) in [(1, "Kuchen".to_string()), (2, "Brot".repeat(20_000))] {
            let a = send(&c, LAPTOP, n, "a").unwrap();
            c.started(&a, &no_tool()).unwrap();
            ends(&c, &a, 0, text.as_bytes(), b"!");
        }
        let there = || ["Kuchen", "BrotBrot"].map(|t| has(&on_the_disk(&p), t.as_bytes()));
        assert_eq!(there(), [true, true]);
        p.run(&c, RESULT);
        assert_eq!(there(), [false, false]);
        assert!(matches!(ask(&c, 1, 0), Became::Ended(e) if e.output == Output::Gone));
        drop(c);
        assert_eq!(there(), [false, false]);
    }

    #[test]
    fn an_app_that_was_away_for_long_takes_out_what_is_old_at_its_start() {
        let p = Place::new();
        let c = p.open();
        let a = send(&c, LAPTOP, 1, "a").unwrap();
        c.started(&a, &no_tool()).unwrap();
        ends(&c, &a, 3, b"Kuchen", b"!");
        drop(c);
        p.pass(RESULT);
        let c = p.open();
        c.tick().unwrap();
        assert!(!has(&on_the_disk(&p), b"Kuchen"));
    }

    /// 40 bytes for this Mac, and later than the one before.
    fn answered(p: &Place, c: &Calls, mac: &str, n: u32, got: bool) {
        let a = send(c, mac, n, "a").unwrap();
        c.started(&a, &no_tool()).unwrap();
        ends(c, &a, 3, &[b'x'; 40], b"");
        if got {
            c.got(mac, &number(n), true).unwrap();
        }
        p.pass(1);
    }

    fn kept<const N: usize>(c: &Calls, mac: &str, all: [u32; N]) -> [bool; N] {
        all.map(|n| output(c, mac, n) == Output::Kept)
    }

    #[test]
    fn of_too_many_answers_the_oldest_go_that_were_got() {
        let p = Place::new();
        let c = p.open();
        c.lock().kept = (100, 150);
        // Too much for one Mac. Its oldest was not got.
        for (n, got) in [(1, false), (2, true), (3, true), (4, false)] {
            answered(&p, &c, LAPTOP, n, got);
        }
        assert_eq!(kept(&c, LAPTOP, [1, 2, 3, 4]), [true, false, false, true]);
        // Too much for all. The Mac with the most has none that was got, and keeps them.
        answered(&p, &c, DESK, 1, true);
        answered(&p, &c, DESK, 2, false);
        assert_eq!(kept(&c, DESK, [1, 2]), [false, true]);
        assert_eq!(kept(&c, LAPTOP, [1, 4]), [true, true]);
    }

    #[test]
    fn with_too_many_in_all_the_mac_with_the_most_gives_way() {
        let p = Place::new();
        let c = p.open();
        c.lock().kept = (1000, 130);
        // The oldest of all is the other Mac's.
        answered(&p, &c, DESK, 1, true);
        for (n, got) in [(1, true), (2, true), (3, false)] {
            answered(&p, &c, LAPTOP, n, got);
        }
        assert_eq!(kept(&c, LAPTOP, [1, 2, 3]), [false, true, true]);
        assert_eq!(kept(&c, DESK, [1]), [true]);
    }

    #[test]
    fn a_mac_with_the_most_and_nothing_to_give_does_not_keep_the_next_one_from_making_room() {
        let p = Place::new();
        let c = p.open();
        c.lock().kept = (1000, 130);
        for n in [1, 2, 3] {
            answered(&p, &c, LAPTOP, n, false);
        }
        answered(&p, &c, DESK, 1, true);
        answered(&p, &c, DESK, 2, false);
        assert_eq!(kept(&c, LAPTOP, [1, 2, 3]), [true; 3]);
        assert_eq!(kept(&c, DESK, [1, 2]), [false, true]);
    }

    #[test]
    fn with_too_many_answers_that_nobody_got_no_more_calls_are_taken() {
        let p = Place::new();
        let c = p.open();
        c.lock().kept = (100, 150);
        let full = || [LAPTOP, DESK].map(|m| c.full(m).unwrap());
        for n in [1, 2] {
            answered(&p, &c, LAPTOP, n, false);
        }
        assert_eq!(full(), [false, false]);
        answered(&p, &c, LAPTOP, 3, false);
        assert_eq!(full(), [true, false]);
        // None went, not even the oldest.
        assert_eq!(kept(&c, LAPTOP, [1, 2, 3]), [true; 3]);
        // All together have too much now, and this one has less than its share.
        answered(&p, &c, DESK, 1, false);
        assert_eq!(full(), [true, false]);
        c.got(LAPTOP, &number(1), true).unwrap();
        assert_eq!(full(), [false, false]);
        // Two halves of what all may have.
        answered(&p, &c, DESK, 2, false);
        assert_eq!(full(), [true, true]);
        // After a day there is room again.
        p.run(&c, RESULT);
        assert_eq!(full(), [false, false]);
    }

    #[test]
    fn from_half_of_the_room_on_every_answer_is_to_be_confirmed() {
        let p = Place::new();
        let c = p.open();
        c.lock().kept = (100, 200);
        let half = || [LAPTOP, DESK].map(|m| c.half_full(m).unwrap());
        answered(&p, &c, LAPTOP, 1, false);
        assert_eq!(half(), [false, false]);
        answered(&p, &c, LAPTOP, 2, false);
        assert_eq!(half(), [true, false]);
        // Half of what all may have. This one has less than its share.
        answered(&p, &c, DESK, 1, false);
        assert_eq!(half(), [true, true]);
        for n in [1, 2] {
            c.got(LAPTOP, &number(n), true).unwrap();
        }
        assert_eq!(half(), [false, false]);
    }

    #[test]
    fn a_call_that_may_not_be_written_down_is_not_said_to_be_undone() {
        let p = Place::new();
        let c = p.open();
        c.whole_for_an_hour();
        // The end of the step fails, and not a part of it.
        let fails = "PRAGMA foreign_keys = ON; CREATE TABLE a (x PRIMARY KEY);
            CREATE TABLE b (x REFERENCES a DEFERRABLE INITIALLY DEFERRED);
            CREATE TRIGGER t AFTER INSERT ON calls BEGIN INSERT INTO b VALUES (1); END;";
        c.lock().db.execute_batch(fails).unwrap();
        let no = send(&c, LAPTOP, 1, "a").unwrap_err();
        assert!(matches!(no, No::Refused(r) if r.code == Code::Unavailable));
        c.lock().db.execute_batch("DROP TRIGGER t").unwrap();
        assert_eq!(ask(&c, 1, 0), Became::Unknown);
    }

    #[test]
    fn a_mac_cannot_fill_the_store_with_numbers_that_had_no_call() {
        let p = Place::new();
        let c = p.open();
        let ask = |mac, n| c.became(mac, &number(n), Some(0), NONE);
        p.run(&c, MINUTE);
        c.lock()
            .db
            .execute(
                "WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?3)
                 INSERT INTO calls (mac, number, at, ended, state) SELECT ?1, 'x' || i, ?2, ?2, 'never' FROM n",
                params![LAPTOP, (c.clock)(), NOTED - 1],
            )
            .unwrap();
        assert_eq!(ask(LAPTOP, 1), Became::Never);
        // Not noted, so it could still arrive, and that is what it says.
        assert_eq!(ask(LAPTOP, 2), Became::Unknown);
        assert_eq!(ask(DESK, 2), Became::Never);
        inbox(&c, LAPTOP, 3, "floor", "inbox", json!({}));
        p.run(&c, NUMBER);
        assert_eq!(ask(LAPTOP, 4), Became::Never);
    }

    fn inbox(
        c: &Calls,
        mac: &str,
        n: u32,
        tool: &str,
        words: &str,
        from: serde_json::Value,
    ) -> Allowed {
        let check = Check {
            lists: Lists::built_in(),
            me: TOWER,
            macs: &All,
        };
        let args = if words == "read" {
            json!([["", "7"]])
        } else {
            json!([])
        };
        let line = if words.contains('_') {
            json!({ "call": { "number": number(n), "kind": "tool", "tool": tool, "command": words,
                "arguments": {}, "start_within": 41, "from": from } })
        } else {
            json!({ "call": { "number": number(n), "kind": "command", "tool": tool, "command": words,
                "args": args, "stdin": null, "start_within": 41, "from": from } })
        };
        let a = check
            .call(
                mac,
                line.to_string().as_bytes(),
                |_| Ok(Folder::none()),
                |a| c.note(a),
            )
            .unwrap();
        c.started(&a, &no_tool()).unwrap();
        a
    }

    fn lost_in(a: &Allowed) -> Vec<u32> {
        let caller: serde_json::Value = serde_json::from_str(a.caller()).unwrap();
        let all = caller["lost"].as_array().unwrap().iter();
        all.map(|n| u32::from_str_radix(n.as_str().unwrap(), 16).unwrap())
            .collect()
    }

    /// As in part 8: the answer is lost, then another command, then an answer that is lost too, then one that arrives.
    #[test]
    fn messages_that_never_arrived_are_asked_for_until_they_have() {
        let p = Place::new();
        let c = p.open();
        let me = || json!({ "workspace": "9f2c1a7b", "session": "a" });
        let run = |n, words, from| {
            let a = inbox(&c, LAPTOP, n, "floor", words, from);
            ends(&c, &a, 0, b"messages", b"!");
            lost_in(&a)
        };
        assert_eq!(run(1, "inbox", me()), NOTHING);
        // The answer can still be on its way.
        assert_eq!(run(2, "inbox", me()), NOTHING);
        c.got(LAPTOP, &number(2), true).unwrap();
        c.unwanted(LAPTOP, &number(1)).unwrap();
        // `read` marks messages as read, and does not ask for an inbox.
        assert_eq!(run(3, "read", me()), NOTHING);
        assert_eq!(run(4, "inbox", me()), [1]);
        // 4 is lost, and 3 as well. After `/clear` it is the same agent.
        p.run(&c, GOT);
        let later = json!({ "workspace": "9f2c1a7b", "session": "b" });
        assert_eq!(run(5, "inbox", later), [1, 3, 4]);
        c.got(LAPTOP, &number(5), true).unwrap();
        assert_eq!(run(6, "inbox", me()), NOTHING);
        c.got(LAPTOP, &number(6), true).unwrap();
        p.run(&c, GOT);
        assert_eq!(run(7, "inbox", me()), NOTHING);
    }

    #[test]
    fn a_lost_call_belongs_to_one_agent_one_tool_and_one_mac() {
        let p = Place::new();
        let c = p.open();
        let me = json!({ "session": "a" });
        for (n, from) in [(1, me.clone()), (2, json!({}))] {
            let a = inbox(&c, LAPTOP, n, "floor", "inbox", from);
            c.stopped(&a, "gone");
            c.unwanted(LAPTOP, &number(n)).unwrap();
        }
        // Not known who it is, another agent, one in Allele with that name, another tool, another Mac.
        for (n, mac, tool, from) in [
            (3, LAPTOP, "floor", json!({})),
            (4, LAPTOP, "floor", json!({ "session": "b" })),
            (
                5,
                LAPTOP,
                "floor",
                json!({ "session": "a", "workspace": "9f2c1a7b" }),
            ),
            (6, LAPTOP, "drafting-desk", me.clone()),
            (7, DESK, "floor", me.clone()),
        ] {
            assert_eq!(
                lost_in(&inbox(&c, mac, n, tool, "inbox", from)),
                NOTHING,
                "{n}"
            );
        }
        assert_eq!(lost_in(&inbox(&c, LAPTOP, 8, "floor", "inbox", me)), [1]);
    }

    /// The command and the agent tool take from the same inbox.
    #[test]
    fn what_a_lost_agent_tool_took_is_asked_for_again() {
        for (tool, name) in [
            ("floor", "floor_inbox"),
            ("drafting-desk", "drafting_inbox"),
        ] {
            let p = Place::new();
            let c = p.open();
            let me = || json!({ "session": "a" });
            c.lost_sight(&inbox(&c, LAPTOP, 1, tool, name, me()));
            c.unwanted(LAPTOP, &number(1)).unwrap();
            assert_eq!(
                lost_in(&inbox(&c, LAPTOP, 2, tool, "inbox", me())),
                [1],
                "{name}"
            );
            assert_eq!(
                lost_in(&inbox(&c, LAPTOP, 3, tool, name, me())),
                [1],
                "{name}"
            );
        }
    }

    #[test]
    fn a_number_stays_lost_until_an_inbox_ended_well_or_for_a_day() {
        let p = Place::new();
        let c = p.open();
        let me = || json!({ "session": "a" });
        let first = inbox(&c, LAPTOP, 1, "floor", "inbox", me());
        // While it runs, nothing is lost.
        c.unwanted(LAPTOP, &number(1)).unwrap();
        let second = inbox(&c, LAPTOP, 2, "floor", "inbox", me());
        assert_eq!(lost_in(&second), NOTHING);
        c.lost_sight(&first);
        let third = inbox(&c, LAPTOP, 3, "floor", "inbox", me());
        assert_eq!(lost_in(&third), [1]);
        // It was got, and had failed: `end` is one with 3.
        ends(&c, &third, 3, b"no", b"!");
        c.got(LAPTOP, &number(3), true).unwrap();
        let fourth = inbox(&c, LAPTOP, 4, "floor", "inbox", me());
        assert_eq!(lost_in(&fourth), [1]);
        // Another Mac cannot say it.
        c.got(DESK, &number(1), true).unwrap();
        drop(c);
        // Also over a restart. Those that ran are unknown by then, and lost after a while.
        let c = p.open();
        p.run(&c, GOT);
        assert_eq!(
            lost_in(&inbox(&c, LAPTOP, 5, "floor", "inbox", me())),
            [1, 2, 4]
        );
        p.run(&c, RESULT);
        assert_eq!(
            lost_in(&inbox(&c, LAPTOP, 6, "floor", "inbox", me())),
            NOTHING
        );
    }

    #[test]
    fn a_tool_that_may_still_run_is_known_for_longer_than_its_number() {
        let p = Place::new();
        let c = p.open();
        let a = send(&c, LAPTOP, 1, "a").unwrap();
        c.started(&a, &no_tool()).unwrap();
        drop(c);
        p.pass(NUMBER + MINUTE);
        let c = p.open();
        assert_eq!(c.left().unwrap(), [(no_tool(), false)]);
        c.gone(&no_tool()).unwrap();
        c.tick().unwrap();
        let n = "SELECT count(*) FROM calls";
        assert_eq!(c.lock().db.query_row(n, [], |r| r.get::<_, i64>(0)), Ok(0));
    }

    /// The app was killed after the answer was taken out, and before the log was emptied.
    #[test]
    fn a_log_that_was_not_emptied_is_at_the_next_start() {
        let p = Place::new();
        let c = p.open();
        let a = send(&c, LAPTOP, 1, "a").unwrap();
        c.started(&a, &no_tool()).unwrap();
        ends(&c, &a, 3, b"Kuchen", b"!");
        c.lock()
            .db
            .execute("UPDATE calls SET kept = 0", [])
            .unwrap();
        let q = Place {
            now: p.now.clone(),
            ..Place::new()
        };
        for f in ["calls.db", "calls.db-wal"] {
            std::fs::copy(p.home.path().join(f), q.home.path().join(f)).unwrap();
        }
        assert!(has(&on_the_disk(&q), b"Kuchen"));
        q.open().tick().unwrap();
        assert!(!has(&on_the_disk(&q), b"Kuchen"));
    }

    /// One step for each would hold up every other Mac for a minute, if there are thousands.
    #[test]
    fn old_answers_go_all_in_one_step() {
        let p = Place::new();
        let c = p.open();
        for n in 1..=4 {
            answered(&p, &c, LAPTOP, n, true);
        }
        let third = format!(
            "CREATE TEMP TRIGGER t BEFORE UPDATE ON calls WHEN old.number = '{}' AND NOT new.kept BEGIN SELECT RAISE(ABORT, 'no'); END",
            number(3)
        );
        c.lock().db.execute_batch(&third).unwrap();
        c.lock().kept = (40, 40);
        assert!(c.lock().make_room(None).is_err());
        assert_eq!(kept(&c, LAPTOP, [1, 2, 3, 4]), [true; 4]);
        c.lock().db.execute_batch("DROP TRIGGER t").unwrap();
        assert!(c.lock().make_room(None).unwrap());
        assert_eq!(kept(&c, LAPTOP, [1, 2, 3, 4]), [false, false, false, true]);
    }

    /// Eight connections bring the same call at the same moment, and eight others ask for it.
    #[test]
    fn the_same_call_from_many_sides_is_run_once() {
        let _in_time = crate::across::run::tests::in_time();
        let p = Place::new();
        let c = p.open();
        p.pass(MINUTE);
        for n in 0..20 {
            let (runs, nevers) = (AtomicUsize::new(0), AtomicUsize::new(0));
            std::thread::scope(|s| {
                for _ in 0..8 {
                    s.spawn(|| {
                        if let Ok(a) = send(&c, LAPTOP, n, "a") {
                            c.started(&a, &no_tool()).unwrap();
                            runs.fetch_add(1, SeqCst);
                        }
                    });
                    s.spawn(|| {
                        if ask(&c, n, 0) == Became::Never {
                            nevers.fetch_add(1, SeqCst);
                        }
                    });
                }
            });
            let (runs, nevers) = (runs.into_inner(), nevers.into_inner());
            assert!(
                (runs, nevers) == (1, 0) || (runs, nevers) == (0, 8),
                "{runs} {nevers}"
            );
        }
    }

    #[test]
    fn a_store_that_cannot_be_used_is_left_as_it_is() {
        let p = Place::new();
        let at = file(p.home.path());
        std::fs::write(
            &at,
            "not a database, and long enough to be looked at as one",
        )
        .unwrap();
        let before = std::fs::read(&at).unwrap();
        assert!(p.try_open().is_err());
        assert_eq!(std::fs::read(&at).unwrap(), before);
        let p = Place::new();
        p.open()
            .lock()
            .db
            .execute_batch("PRAGMA user_version = 2")
            .unwrap();
        assert!(p.try_open().err().unwrap().contains("another version"));
    }

    #[test]
    fn without_a_place_to_write_no_call_is_run_and_nothing_is_called_undone() {
        let p = Place::new();
        let c = p.open();
        p.pass(MINUTE);
        let arrived = send(&c, LAPTOP, 1, "a").unwrap();
        let runs = send(&c, LAPTOP, 2, "a").unwrap();
        c.started(&runs, &no_tool()).unwrap();
        c.lock().db.execute_batch("PRAGMA query_only = ON").unwrap();
        assert!(
            matches!(send(&c, LAPTOP, 3, "a"), Err(No::Refused(r)) if r.code == Code::Unavailable)
        );
        assert_eq!(
            c.started(&arrived, &no_tool()).unwrap_err().code,
            Code::Unavailable
        );
        assert_eq!(ask(&c, 4, 5), Became::Unknown);
        // Nobody waits for an end that has been, and what is known of it is said.
        ends(&c, &runs, 3, b"done", b"!");
        let lost = Ended {
            output: Output::NoRoom,
            ..end("done")
        };
        assert_eq!(
            c.became(LAPTOP, &number(2), Some(5), Duration::from_secs(9)),
            Became::Ended(lost.clone())
        );
        // It is written down as soon as that works, and not only at the next start.
        c.lock()
            .db
            .execute_batch("PRAGMA query_only = OFF")
            .unwrap();
        c.tick().unwrap();
        assert!(c.lock().not_written.is_empty());
        drop(c);
        assert_eq!(ask(&p.open(), 2, 0), Became::Ended(lost));
    }

    /// Its old end must not hit the call that runs now.
    #[test]
    fn a_number_that_could_not_be_noted_can_come_again() {
        let p = Place::new();
        let c = p.open();
        let key = (LAPTOP.to_string(), number(1));
        // As `note` leaves it if the commit fails.
        let end = (Became::Unknown, p.now.load(SeqCst));
        c.lock().not_written.insert(key, end);
        // The same for a change on a page of which only the line is here.
        let page = json!({ "call": { "number": number(1), "kind": "page", "tool": "floor", "method": "POST",
            "path": "/close", "headers": [], "start_within": 41 } });
        let check = Check {
            lists: Lists::built_in(),
            me: TOWER,
            macs: &All,
        };
        let page = check.change(LAPTOP, page.to_string().as_bytes()).unwrap();
        assert!(matches!(
            c.known_change(LAPTOP, &page),
            Err(No::Known(_, Became::Unknown))
        ));
        // While nothing can be written, nobody knows, and it does not run.
        c.lock().db.execute_batch("PRAGMA query_only = ON").unwrap();
        assert!(matches!(
            send(&c, LAPTOP, 1, "a"),
            Err(No::Known(_, Became::Unknown))
        ));
        c.lock()
            .db
            .execute_batch("PRAGMA query_only = OFF")
            .unwrap();
        let a = runs(&c, LAPTOP, 1, 2, "Kuchen");
        assert_eq!(ask(&c, 1, 0), Became::Running);
        send(&c, LAPTOP, 2, "a").unwrap();
        p.run(&c, MINUTE);
        assert_eq!(pieces(&c), 2);
        assert_eq!(c.left().unwrap().len(), 1, "the next app has to find it");
        c.ended(&a, 0, (2 * PAGE, 0), [b"", b""]);
        assert_eq!(output(&c, LAPTOP, 1), Output::Kept);
    }

    /// The messages that it marked as read are given out again, without a new start of the app.
    #[test]
    fn an_inbox_whose_end_could_not_be_written_is_lost_like_any_other() {
        let p = Place::new();
        let c = p.open();
        let me = json!({ "session": "a" });
        let a = inbox(&c, LAPTOP, 1, "floor", "inbox", me.clone());
        c.lock().db.execute_batch("PRAGMA query_only = ON").unwrap();
        ends(&c, &a, 0, b"messages", b"!");
        c.lock()
            .db
            .execute_batch("PRAGMA query_only = OFF")
            .unwrap();
        p.pass(GOT + SECOND);
        assert_eq!(lost_in(&inbox(&c, LAPTOP, 2, "floor", "inbox", me)), [1]);
    }

    #[test]
    fn only_this_user_can_read_it_and_the_arguments_are_not_in_it() {
        let p = Place::new();
        let c = p.open();
        send(&c, LAPTOP, 1, "a very secret thing").unwrap();
        let mut files = 0;
        for f in std::fs::read_dir(p.home.path()).unwrap() {
            let f = f.unwrap().path();
            files += 1;
            assert_eq!(
                f.metadata().unwrap().permissions().mode() & 0o777,
                0o600,
                "{f:?}"
            );
            let text = std::fs::read(&f).unwrap();
            assert!(!text.windows(11).any(|w| w == b"very secret"), "{f:?}");
        }
        assert!(files > 1, "what is new is in a file beside it");
    }
}
