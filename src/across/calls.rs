//! The numbers of the calls that other Macs made, and what became of each: part 5. In `~/.millryte/calls.db`, for this user only.
//!
//! **A number that is known never runs again.** Each step is on the disk before the next one begins, so after a crash the store says at
//! most too much: a call can be `unknown` although it never began, but never `never` although it did.
//!
//! **Times are from one clock that goes on while the Mac sleeps**, and that nobody can set. The usual one is asked only once, when the
//! store is opened. Set back or forward later, it cannot make an old number look like a new one.

use super::check::{Allowed, Code, Refused};
use super::left::Process;
use super::list::READS;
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
/// stays for its [`RESULT`], and if there are too many of them, no more calls are taken. In a week of real use all answers of one Mac
/// together were 18 MB, and the largest one 1.6 MB.
const KEPT: (i64, i64) = (512 << 20, 2 << 30);
/// An answer is kept, and given out, in pieces of so many bytes. So one that is asked for many times at once is never here as a whole.
const PIECE: usize = 64 << 10;

/// The app writes down once a minute that it runs. After a longer pause nobody knows what is missing.
const PAUSE: i64 = 5 * MINUTE;

/// What came of a call that has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub exit: i32,
    /// How long standard output and standard error were, also when they are not there any more.
    pub sizes: (i64, i64),
    /// Both can be read with [`Calls::piece`]. Not once they are too old to be kept, and not if they were too large.
    pub kept: bool,
    pub too_large: bool,
}

/// What became of a number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Became {
    /// It waits for its start, or runs.
    Running,
    Ended(Ended),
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

struct Inner {
    db: Connection,
    /// From when on every number is there.
    whole: i64,
    /// Calls of which it is not known what is on the disk.
    not_written: BTreeSet<(String, String)>,
    kept: (i64, i64),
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
        Ok(Calls {
            all: Mutex::new(Inner {
                db,
                whole,
                not_written: BTreeSet::new(),
                kept: KEPT,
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
        let all = self.lock();
        all.db.execute("UPDATE calls SET kept = 0 WHERE kept", [])?;
        if forget(&all.db)? {
            return Ok(());
        }
        let why =
            "Another program has calls.db open, so the answers are still in the file beside it";
        let busy = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY);
        Err(rusqlite::Error::SqliteFailure(busy, Some(why.into())))
    }

    /// Once a minute. Also takes out what is too old.
    pub fn tick(&self) -> rusqlite::Result<()> {
        let mut all = self.lock();
        let now = (self.clock)();
        all.db.execute("UPDATE whole SET alive = ?1", [now])?;
        clean(&mut all.db, now)
    }

    /// For the check, in its last step. After this the number can never be run again, and only the caller of the check may run it now.
    ///
    /// Gives the calls whose messages never reached this agent, if this one asks for an inbox. The tool gives those messages out again.
    pub fn note(&self, call: &Allowed) -> Result<Vec<String>, No> {
        let mut all = self.lock();
        let now = (self.clock)();
        let key = (call.mac(), call.number());
        let t = all.db.transaction().map_err(cannot)?;
        if let Some(known) = sum_of(&t, key).map_err(cannot)? {
            drop(t);
            return Err(all.known_call(call, known));
        }
        let reads = READS
            .iter()
            .find(|r| (r.0, r.1) == (call.tool(), call.name()));
        let lost = match call.agent().filter(|_| reads.is_some_and(|r| r.2)) {
            Some(agent) => lost(&t, call.mac(), agent, call.tool(), now).map_err(cannot)?,
            None => vec![],
        };
        t.execute(
            "INSERT INTO calls (mac, number, tool, command, sum, at, state, agent, reads, waits)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'arrived', ?7, ?8, ?9)",
            params![
                key.0,
                key.1,
                call.tool(),
                call.name(),
                call.sum(),
                now,
                call.agent(),
                reads.is_some(),
                call.waits()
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
            all.not_written.insert((key.0.into(), key.1.into()));
            return Err(cannot(e));
        }
        Ok(lost)
    }

    /// What `note` says to a call whose number is known. It writes nothing.
    pub fn known(&self, call: &Allowed) -> Result<Option<No>, No> {
        let all = self.lock();
        let sum = sum_of(&all.db, (call.mac(), call.number())).map_err(cannot)?;
        Ok(sum.map(|sum| all.known_call(call, sum)))
    }

    /// Its tool is there and has not begun, with the update lock held. **After an error it must not begin.**
    pub fn started(&self, call: &Allowed, p: &Process) -> Result<(), Refused> {
        let all = self.lock();
        let changed = all.db.execute(
            "UPDATE calls SET state = 'started', pid = ?3, began = ?4, program = ?5 WHERE mac = ?1 AND number = ?2 AND state = 'arrived'",
            params![call.mac(), call.number(), p.pid, p.began, p.program],
        );
        let why = match changed {
            Ok(1) => return Ok(()),
            Ok(_) => "The call is not one that waits for its start".into(),
            Err(e) => format!("The start of the call cannot be written down there: {e}"),
        };
        Err(Refused::new(Code::Unavailable, why))
    }

    /// It was noted and will not be started: its time was up, or the tool is not there.
    pub fn given_up(&self, call: &Allowed) {
        self.end(call, |db, key, now| {
            db.execute(
                "UPDATE calls SET state = 'never', ended = ?3, pid = NULL WHERE mac = ?1 AND number = ?2 AND state IN ('arrived', 'started')",
                params![key.0, key.1, now],
            )
        });
    }

    /// `said` is both outputs, and is noted only if they are to be `kept`.
    pub fn ended(&self, call: &Allowed, e: &Ended, said: [&[u8]; 2]) {
        self.end(call, |db, key, now| {
            let end = |kept: bool| {
                let t = db.unchecked_transaction()?;
                let n = t.execute(
                    "UPDATE calls SET state = 'ended', ended = ?3, exit = ?4, large = ?5, kept = ?6, out_size = ?7, err_size = ?8, pid = NULL
                     WHERE mac = ?1 AND number = ?2 AND state = 'started'",
                    params![key.0, key.1, now, e.exit, e.too_large, kept, e.sizes.0, e.sizes.1],
                )?;
                if kept && n == 1 {
                    let id = "SELECT id FROM calls WHERE mac = ?1 AND number = ?2";
                    let id: i64 = t.query_row(id, key, |r| r.get(0))?;
                    let mut put = t.prepare_cached("INSERT INTO said VALUES (?1, ?2, ?3)")?;
                    let pieces = said.iter().flat_map(|s| s.chunks(PIECE));
                    for (n, piece) in pieces.enumerate() {
                        put.execute(params![id, n as i64, piece])?;
                    }
                }
                t.commit()?;
                Ok(n)
            };
            // Without room for what it said, that it has ended is still worth something.
            end(e.kept).or_else(|_: rusqlite::Error| end(false))
        });
        self.make_room();
    }

    /// The next piece of a kept answer, standard output first. `None` behind the last one, and also if it was taken out meanwhile: whoever
    /// gives it out has to count.
    pub fn piece(&self, mac: &str, number: &str, n: i64) -> rusqlite::Result<Option<Vec<u8>>> {
        self.lock()
            .db
            .prepare_cached(
                "SELECT bytes FROM said WHERE n = ?3 AND call = (SELECT id FROM calls WHERE mac = ?1 AND number = ?2)",
            )?
            .query_row(params![mac, number, n], |r| r.get(0))
            .optional()
    }

    /// Whether this Mac has so many answers that nobody has got that no more can be kept for it. If it is the sum of all Macs that is too
    /// large, that is so only for those with more than their share.
    pub fn full(&self, mac: &str) -> rusqlite::Result<bool> {
        let all = self.lock();
        let (of_one, of_all) = all.kept;
        let mut q = all.db.prepare_cached(
                "WITH s AS (SELECT mac, sum(out_size + err_size) AS n FROM calls WHERE kept AND NOT got GROUP BY mac)
                 SELECT EXISTS (SELECT 1 FROM s WHERE mac = ?1 AND (n >= ?2
                   OR (SELECT sum(n) FROM s) >= ?3 AND n >= ?3 / (SELECT count(*) FROM s)))",
            )?;
        q.query_row((mac, of_one, of_all), |r| r.get(0))
    }

    /// Takes out the oldest answers that were got when there are too many.
    fn make_room(&self) {
        let mut all = self.lock();
        let (of_one, of_all) = all.kept;
        let make = |db: &mut Connection| -> rusqlite::Result<()> {
            let sums = "SELECT mac, sum(out_size + err_size) FROM calls WHERE kept GROUP BY mac";
            let mut of: BTreeMap<String, i64> = db
                .prepare_cached(sums)?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let too_many = |of: &BTreeMap<String, i64>, n: i64| {
                n > of_one || of.values().sum::<i64>() > of_all
            };
            if !of.values().any(|n| too_many(&of, *n)) {
                return Ok(());
            }
            // Those that may go, for each Mac. The last is the oldest.
            let mut got: BTreeMap<String, Vec<(i64, i64)>> = BTreeMap::new();
            let mut q = db.prepare(
                "SELECT mac, id, out_size + err_size FROM calls WHERE got AND kept ORDER BY ended DESC, id DESC",
            )?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                got.entry(r.get(0)?)
                    .or_default()
                    .push((r.get(1)?, r.get(2)?));
            }
            drop(rows);
            drop(q);
            // In one step. One for each answer would hold up every other Mac for a minute, if there are thousands.
            let t = db.transaction()?;
            loop {
                let can = of.iter().filter(|(mac, n)| {
                    got.get(*mac).is_some_and(|g| !g.is_empty()) && too_many(&of, **n)
                });
                let Some(mac) = can.max_by_key(|(_, n)| **n).map(|(mac, _)| mac.clone()) else {
                    break;
                };
                let Some((id, size)) = got.get_mut(&mac).and_then(Vec::pop) else {
                    break;
                };
                t.prepare_cached("UPDATE calls SET kept = 0 WHERE id = ?1")?
                    .execute([id])?;
                of.entry(mac).and_modify(|n| *n -= size);
            }
            t.commit()?;
            forget(db).map(|_| ())
        };
        if let Err(e) = make(&mut all.db) {
            crate::tell!("Old answers of calls cannot be taken out: {e}");
        }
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
        self.end(call, |db, key, now| {
            db.execute(
                "UPDATE calls SET state = 'unknown', ended = ?3, pid = NULL WHERE mac = ?1 AND number = ?2 AND state = 'started'",
                params![key.0, key.1, now],
            )
        });
    }

    /// Part 8.
    pub fn stopped(&self, call: &Allowed, why: &str) {
        self.end(call, |db, key, now| {
            db.execute(
                "UPDATE calls SET state = 'stopped', ended = ?3, why = ?4, pid = NULL WHERE mac = ?1 AND number = ?2 AND state = 'started'",
                params![key.0, key.1, now, why],
            )
        });
    }

    fn end(
        &self,
        call: &Allowed,
        write: impl FnOnce(&Connection, (&str, &str), i64) -> rusqlite::Result<usize>,
    ) {
        let mut all = self.lock();
        let written = write(&all.db, (call.mac(), call.number()), (self.clock)());
        if written != Ok(1) {
            // Otherwise whoever asks would wait for an end that has been.
            crate::tell!(
                "The end of call {} cannot be written down: {written:?}",
                call.number()
            );
            let key = (call.mac().into(), call.number().into());
            all.not_written.insert(key);
        }
        self.news.notify_all();
    }

    /// The agent was given the answer to this call. If the call ended well and carried lost ones, their messages were in that answer.
    pub fn got(&self, mac: &str, number: &str) -> rusqlite::Result<()> {
        let mut all = self.lock();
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
        let piece = |n| self.piece(mac, number, n).unwrap();
        (0..).map_while(piece).flatten().collect()
    }
    pub(super) fn keep_at_most(&self, bytes: i64) {
        self.lock().kept = (bytes, bytes);
    }
    /// As if the app had been running for so long.
    pub(super) fn whole_for_an_hour(&self) {
        self.lock().whole -= 60 * MINUTE;
    }
}

fn cannot(e: rusqlite::Error) -> No {
    let why = format!("The call cannot be written down there: {e}");
    No::Refused(Refused::new(Code::Unavailable, why))
}

/// The sum of a number that is known. `Some(None)` if it never had a call.
fn sum_of(db: &Connection, key: (&str, &str)) -> rusqlite::Result<Option<Option<String>>> {
    db.query_row(
        "SELECT sum FROM calls WHERE mac = ?1 AND number = ?2",
        key,
        |r| r.get(0),
    )
    .optional()
}

/// Takes out what is too old.
fn clean(db: &mut Connection, now: i64) -> rusqlite::Result<()> {
    let t = db.transaction()?;
    t.execute(
        "UPDATE calls SET kept = 0 WHERE kept AND ended <= ?1",
        [now - RESULT],
    )?;
    t.execute(
        // Not one whose tool may still run: see `left`.
        "DELETE FROM calls WHERE at <= ?1 AND state NOT IN ('arrived', 'started') AND pid IS NULL",
        [now - NUMBER],
    )?;
    t.execute(
        "DELETE FROM carried WHERE NOT EXISTS (SELECT 1 FROM calls c WHERE c.mac = carried.mac AND c.number = carried.number)",
        [],
    )?;
    t.commit()?;
    // Every time: the last app can have been killed just before this, or it did not work then. So it does not matter if it does not work now.
    forget(db).map(|_| ())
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
                sum TEXT,               -- SHA-256 of what is run. Never the arguments themselves
                at INTEGER NOT NULL, ended INTEGER,
                state TEXT NOT NULL CHECK (state IN ('arrived', 'started', 'ended', 'never', 'unknown', 'stopped')),
                why TEXT, agent TEXT,
                waits INTEGER NOT NULL DEFAULT 0,
                pid INTEGER, began INTEGER, program TEXT,       -- its tool, until that is gone
                reads INTEGER NOT NULL DEFAULT 0,       -- it marks messages as read
                unwanted INTEGER NOT NULL DEFAULT 0, got INTEGER NOT NULL DEFAULT 0, exit INTEGER, out_size INTEGER, err_size INTEGER, large INTEGER,
                kept INTEGER NOT NULL DEFAULT 0,        -- `said` has what it said
                UNIQUE (mac, number));
             -- Both outputs, one behind the other, in pieces.
             CREATE TABLE said (call INTEGER NOT NULL, n INTEGER NOT NULL, bytes BLOB NOT NULL, PRIMARY KEY (call, n));
             CREATE TRIGGER not_kept AFTER UPDATE OF kept ON calls WHEN NOT new.kept BEGIN DELETE FROM said WHERE call = new.id; END;
             CREATE TRIGGER forgotten AFTER DELETE ON calls BEGIN DELETE FROM said WHERE call = old.id; END;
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
    /// The answer to a call whose number was there before.
    fn known_call(&self, call: &Allowed, sum: Option<String>) -> No {
        if sum.is_some_and(|s| s != call.sum()) {
            let why = "This number belongs to another call";
            return No::Refused(Refused::new(Code::Malformed, why));
        }
        No::Known(call.number().into(), self.became(call.mac(), call.number()))
    }

    /// A number that is there. If it cannot be read, nobody knows.
    fn became(&self, mac: &str, number: &str) -> Became {
        self.known(mac, number)
            .ok()
            .flatten()
            .unwrap_or(Became::Unknown)
    }

    fn known(&self, mac: &str, number: &str) -> rusqlite::Result<Option<Became>> {
        if self.not_written.contains(&(mac.into(), number.into())) {
            return Ok(Some(Became::Unknown));
        }
        self.db
            .query_row(
                "SELECT state, exit, large, kept, why, out_size, err_size FROM calls WHERE mac = ?1 AND number = ?2",
                (mac, number),
                |r| {
                    Ok(match r.get::<_, String>(0)?.as_str() {
                        "arrived" | "started" => Became::Running,
                        "never" => Became::Never,
                        "stopped" => Became::Stopped(r.get(4)?),
                        "ended" => Became::Ended(Ended {
                            exit: r.get(1)?,
                            too_large: r.get(2)?,
                            kept: r.get(3)?,
                            sizes: (r.get(5)?, r.get(6)?),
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
        check.call(mac, line.to_string().as_bytes(), |a| c.note(a))
    }

    fn ask(c: &Calls, n: u32, age: u64) -> Became {
        c.became(LAPTOP, &number(n), Some(age), NONE)
    }

    fn end(said: &str) -> Ended {
        Ended {
            exit: 3,
            sizes: (said.len() as i64, 1),
            kept: true,
            too_large: false,
        }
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
        c.ended(&a, &end("done"), [b"done", b"!"]);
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
        c.ended(&a, &end("done"), [b"done", b"!"]);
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
        c.ended(&a, &end("done"), [b"done", b"!"]);
        let runs = send(&c, LAPTOP, 2, "a").unwrap();
        c.started(&runs, &no_tool()).unwrap();
        p.run(&c, RESULT - MINUTE);
        assert_eq!(ask(&c, 1, 0), Became::Ended(end("done")));
        assert_eq!(c.said(LAPTOP, &number(1)), b"done!");
        p.run(&c, MINUTE);
        let without = Ended {
            kept: false,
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
        let e = Ended {
            sizes: (out.len() as i64, err.len() as i64),
            ..end("")
        };
        c.ended(&a, &e, [&out, &err]);
        let piece = |mac, n| c.piece(mac, &number(1), n).unwrap().map(|p| p.len());
        assert_eq!(
            [0, 1, 2, 3].map(|n| piece(LAPTOP, n)),
            [Some(PIECE), Some(7), Some(3), None]
        );
        assert_eq!(piece(DESK, 0), None);
        assert_eq!(c.said(LAPTOP, &number(1)), [&out[..], &err].concat());
        // The number goes before its answer if the command ran for weeks.
        c.lock().db.execute("DELETE FROM calls", []).unwrap();
        assert_eq!(pieces(&c), 0);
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
            c.ended(&a, &end("done"), [b"done", b"!"]);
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
            c.ended(&a, &end("Kuchen"), [b"Kuchen", b"!"]);
            if got {
                c.got(LAPTOP, &number(n)).unwrap();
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

    #[test]
    fn answers_that_another_program_keeps_on_the_disk_are_not_called_gone() {
        let p = Place::new();
        let c = p.open();
        let a = send(&c, LAPTOP, 1, "a").unwrap();
        c.started(&a, &no_tool()).unwrap();
        c.ended(&a, &end("Kuchen"), [b"Kuchen", b"!"]);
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
            c.ended(
                &a,
                &Ended {
                    exit: 0,
                    ..end(&text)
                },
                [text.as_bytes(), b"!"],
            );
        }
        let there = || ["Kuchen", "BrotBrot"].map(|t| has(&on_the_disk(&p), t.as_bytes()));
        assert_eq!(there(), [true, true]);
        p.run(&c, RESULT);
        assert_eq!(there(), [false, false]);
        assert!(matches!(ask(&c, 1, 0), Became::Ended(e) if !e.kept));
        drop(c);
        assert_eq!(there(), [false, false]);
    }

    #[test]
    fn an_app_that_was_away_for_long_takes_out_what_is_old_at_its_start() {
        let p = Place::new();
        let c = p.open();
        let a = send(&c, LAPTOP, 1, "a").unwrap();
        c.started(&a, &no_tool()).unwrap();
        c.ended(&a, &end("Kuchen"), [b"Kuchen", b"!"]);
        drop(c);
        p.pass(RESULT);
        let _c = p.open();
        assert!(!has(&on_the_disk(&p), b"Kuchen"));
    }

    /// 40 bytes for this Mac, and later than the one before.
    fn answered(p: &Place, c: &Calls, mac: &str, n: u32, got: bool) {
        let a = send(c, mac, n, "a").unwrap();
        c.started(&a, &no_tool()).unwrap();
        let said = Ended {
            sizes: (40, 0),
            ..end(&"x".repeat(40))
        };
        c.ended(&a, &said, [&[b'x'; 40], b""]);
        if got {
            c.got(mac, &number(n)).unwrap();
        }
        p.pass(1);
    }

    fn kept<const N: usize>(c: &Calls, mac: &str, all: [u32; N]) -> [bool; N] {
        all.map(|n| match c.became(mac, &number(n), None, NONE) {
            Became::Ended(e) => e.kept,
            other => panic!("{other:?}"),
        })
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
        c.got(LAPTOP, &number(1)).unwrap();
        assert_eq!(full(), [false, false]);
        // Two halves of what all may have.
        answered(&p, &c, DESK, 2, false);
        assert_eq!(full(), [true, true]);
        // After a day there is room again.
        p.run(&c, RESULT);
        assert_eq!(full(), [false, false]);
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
            .call(mac, line.to_string().as_bytes(), |a| c.note(a))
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
            let e = Ended {
                exit: 0,
                ..end("messages")
            };
            c.ended(&a, &e, [b"messages", b"!"]);
            lost_in(&a)
        };
        assert_eq!(run(1, "inbox", me()), NOTHING);
        // The answer can still be on its way.
        assert_eq!(run(2, "inbox", me()), NOTHING);
        c.got(LAPTOP, &number(2)).unwrap();
        c.unwanted(LAPTOP, &number(1)).unwrap();
        // `read` marks messages as read, and does not ask for an inbox.
        assert_eq!(run(3, "read", me()), NOTHING);
        assert_eq!(run(4, "inbox", me()), [1]);
        // 4 is lost, and 3 as well. After `/clear` it is the same agent.
        p.run(&c, GOT);
        let later = json!({ "workspace": "9f2c1a7b", "session": "b" });
        assert_eq!(run(5, "inbox", later), [1, 3, 4]);
        c.got(LAPTOP, &number(5)).unwrap();
        assert_eq!(run(6, "inbox", me()), NOTHING);
        c.got(LAPTOP, &number(6)).unwrap();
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
        c.ended(&third, &end("no"), [b"no", b"!"]);
        c.got(LAPTOP, &number(3)).unwrap();
        let fourth = inbox(&c, LAPTOP, 4, "floor", "inbox", me());
        assert_eq!(lost_in(&fourth), [1]);
        // Another Mac cannot say it.
        c.got(DESK, &number(1)).unwrap();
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
        c.ended(&a, &end("Kuchen"), [b"Kuchen", b"!"]);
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
        let _c = q.open();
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
        c.make_room();
        assert_eq!(kept(&c, LAPTOP, [1, 2, 3, 4]), [true; 4]);
        c.lock().db.execute_batch("DROP TRIGGER t").unwrap();
        c.make_room();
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
        // Nobody waits for an end that has been.
        c.ended(&runs, &end("done"), [b"done", b"!"]);
        assert_eq!(
            c.became(LAPTOP, &number(2), Some(5), Duration::from_secs(9)),
            Became::Unknown
        );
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
