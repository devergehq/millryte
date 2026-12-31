//! What this Mac remembers of its own sessions, part 9: which notices were given to its Allele, and which sessions that has listed. In
//! `~/.millryte/notices.db`, for this user only. It belongs to this Mac, and does not move with the records.
//!
//! **The id of a notice is on the disk before Allele is asked.** So after a crash the store says at most too much: that a notice may have
//! been typed although it was not, but never the other way round.

use super::calls::steady;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

const VERSION: i64 = 1;
const HOUR: i64 = 60 * 60 * 1000;
/// How long an id is kept, and a session that is not listed any more.
///
/// **Only time that passes while this app runs counts**, and not what the clock of the Mac says. If that is wrong once, at a start, every id
/// would be too old, and a notice whose answer was lost would be typed again.
pub(super) const KEPT: i64 = 30 * 24 * HOUR;

/// Milliseconds, from any beginning.
type Clock = Box<dyn Fn() -> i64 + Send + Sync>;

/// Begins to look after a store that has stopped working. `false`: it could not, and is asked again.
type Fails = Box<dyn Fn() -> bool + Send + Sync>;

/// What is known of a notice.
#[derive(Debug, PartialEq)]
pub enum Before {
    /// Nothing was typed for it.
    New,
    /// It was typed, or may have been, and this was the answer.
    Answered(Value),
    /// Allele was asked, and what came of it was never written down.
    Unanswered,
}

pub struct Notices {
    all: Mutex<Inner>,
    /// How long this app has run with this store, over all its starts.
    clock: Clock,
    /// A notice could not be looked up or written down, and since then the store was not seen to work.
    fails: AtomicBool,
    told: OnceLock<Fails>,
}

/// A session that Allele has listed.
struct Session {
    /// What does not change from one list to the next.
    about: Value,
    listed: i64,
    /// `listed` as it is on the disk, if this is there as it is here.
    saved: Option<i64>,
    /// Goes up each time it is given out as missing, so that each gets its turn.
    turn: u64,
}

struct Inner {
    db: Connection,
    sessions: BTreeMap<String, Session>,
    /// What `clock` said, as it is on the disk.
    ran: i64,
    /// Sessions that have ended, or are not of this Mac, and are still on the disk.
    over: BTreeSet<String>,
    /// What could not be written down of a notice: its answer, or that nothing was typed.
    owed: BTreeMap<String, Option<Value>>,
    turn: u64,
    cleaned: i64,
    /// That the sessions cannot be saved was said.
    said: bool,
}

pub(super) fn file(home: &Path) -> PathBuf {
    home.join("notices.db")
}

impl Notices {
    /// An error means that no notice can be given to Allele. The store is never replaced by an empty one, which would know of none that was.
    pub fn open(home: &Path) -> Result<Notices, String> {
        Notices::with(home, Box::new(steady))
    }

    pub(super) fn with(home: &Path, clock: Clock) -> Result<Notices, String> {
        let at = file(home);
        let bad = |e: &dyn std::fmt::Display| format!("{} cannot be opened: {e}", at.display());
        // Before SQLite makes it. The files beside it get the same rights from SQLite.
        std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(&at)
            .and_then(|f| f.set_permissions(std::fs::Permissions::from_mode(0o600)))
            .map_err(|e| bad(&e))?;
        let (db, sessions, over, ran) = open(&at).map_err(|e| bad(&e))?;
        let start = clock();
        let clock: Clock = Box::new(move || ran + clock() - start);
        let now = ran;
        let all = Inner {
            db,
            sessions,
            ran,
            over,
            owed: BTreeMap::new(),
            turn: 0,
            cleaned: now,
            said: false,
        };
        // A full disk is no reason to refuse every notice. It is tried again with a later one.
        let _ = all.clean(now);
        Ok(Notices {
            all: Mutex::new(all),
            clock,
            fails: AtomicBool::new(false),
            told: OnceLock::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.all.lock().unwrap()
    }

    /// Who hears, once each time, that no notice can be given any more. Only the first one counts.
    pub(super) fn on_failure(&self, told: impl Fn() -> bool + Send + Sync + 'static) {
        let _ = self.told.set(Box::new(told));
    }

    /// Not with the lock held: whoever hears it looks at the store.
    fn heeds<T>(&self, done: Result<T, String>) -> Result<T, String> {
        if done.is_err() && !self.fails.swap(true, SeqCst) {
            // With nobody there to hear it, it stays, and `works` finds it.
            if self.told.get().is_some_and(|told| !told()) {
                self.fails.store(false, SeqCst);
            }
        }
        done
    }

    /// Whether notices can be given to Allele. After a failure it tries what each of them needs, and before one it asks nothing.
    pub(super) fn works(&self) -> Result<(), String> {
        // First, so that a failure from now on is heard again.
        if !self.fails.swap(false, SeqCst) {
            return Ok(());
        }
        let tried = self.tries().map_err(|e| e.to_string());
        if tried.is_err() {
            self.fails.store(true, SeqCst);
        }
        tried
    }

    fn tries(&self) -> rusqlite::Result<()> {
        // No notice has a space in its id. Both in one step, so it is never left there, and it is really written all the same.
        const TRY: &str = "a try";
        let mut s = self.lock();
        let t = s.db.transaction()?;
        t.query_row(
            "SELECT count(answer) FROM notices WHERE id = ?1",
            [TRY],
            |_| Ok(()),
        )?;
        t.execute("INSERT INTO notices (id, at) VALUES (?1, 0)", [TRY])?;
        t.execute("DELETE FROM notices WHERE id = ?1", [TRY])?;
        t.commit()
    }

    /// Nobody could begin to look after it, so the next failure is told again.
    pub(super) fn unheeded(&self) {
        self.fails.store(false, SeqCst);
    }

    pub fn before(&self, id: &str) -> Result<Before, String> {
        self.heeds(self.look_up(id))
    }

    fn look_up(&self, id: &str) -> Result<Before, String> {
        let s = self.lock();
        if let Some(owed) = s.owed.get(id) {
            return Ok(owed.clone().map_or(Before::New, Before::Answered));
        }
        let row: Option<Option<String>> =
            s.db.query_row("SELECT answer FROM notices WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(match row {
            None => Before::New,
            // An answer that cannot be read is one that is not known.
            Some(a) => a
                .and_then(|a| serde_json::from_str(&a).ok())
                .map_or(Before::Unanswered, Before::Answered),
        })
    }

    /// Before Allele is asked. After an error it must not be.
    pub fn note(&self, id: &str) -> Result<(), String> {
        self.heeds(self.write_down(id))
    }

    fn write_down(&self, id: &str) -> Result<(), String> {
        let now = (self.clock)();
        let mut s = self.lock();
        if now - s.cleaned >= 24 * HOUR && s.clean(now).is_ok() {
            s.cleaned = now;
        }
        s.db.execute(
            "INSERT OR REPLACE INTO notices (id, at, answer) VALUES (?1, ?2, NULL)",
            params![id, now],
        )
        .map_err(|e| e.to_string())?;
        s.owed.remove(id);
        Ok(())
    }

    /// What came of it. `None` is that nothing was typed, and the same id may be tried again.
    pub fn became(&self, id: &str, answer: Option<&Value>) {
        let mut s = self.lock();
        let done = match answer {
            Some(a) => s.db.execute(
                "UPDATE notices SET answer = ?2 WHERE id = ?1",
                params![id, a.to_string()],
            ),
            None => s.db.execute("DELETE FROM notices WHERE id = ?1", [id]),
        };
        if let Err(e) = done {
            crate::tell!("millryte: what became of a notice is not saved: {e}");
            // Right as long as this app runs. After that it counts as one that may have been typed.
            s.owed.insert(id.into(), answer.cloned());
        }
    }

    /// These were listed just now, and these have ended.
    pub fn listed(&self, there: Vec<(String, Value)>, ended: &[String]) {
        let now = (self.clock)();
        let mut s = self.lock();
        for (id, about) in there {
            s.over.remove(&id);
            let old = s.sessions.get(&id);
            let saved = old.filter(|o| o.about == about).and_then(|o| o.saved);
            let turn = old.map_or(0, |o| o.turn);
            let new = Session {
                about,
                listed: now,
                saved,
                turn,
            };
            s.sessions.insert(id, new);
        }
        for id in ended {
            s.ends(id);
        }
        s.save(now);
    }

    /// What is remembered of a session that Allele does not know now.
    pub fn session(&self, id: &str) -> Option<Value> {
        let now = (self.clock)();
        let s = self.lock();
        let one = s.sessions.get(id)?;
        (now - one.listed < KEPT).then(|| one.about.clone())
    }

    /// Those that are remembered and not among these. The one that was given out longest ago comes first.
    pub fn missing(&self, there: &BTreeSet<String>) -> Vec<(String, Value)> {
        let now = (self.clock)();
        let mut s = self.lock();
        let old = s.sessions.iter().filter(|(_, x)| now - x.listed >= KEPT);
        for id in old.map(|(id, _)| id.clone()).collect::<Vec<_>>() {
            s.ends(&id);
        }
        let mut all: Vec<_> = s
            .sessions
            .iter()
            .filter(|(id, _)| !there.contains(*id))
            .map(|(id, x)| (x.turn, id.clone(), x.about.clone()))
            .collect();
        all.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        all.into_iter().map(|(_, id, about)| (id, about)).collect()
    }

    /// Allele was asked about this one, so the others come first next time.
    pub fn asked(&self, id: &str) {
        let mut s = self.lock();
        s.turn += 1;
        let turn = s.turn;
        if let Some(x) = s.sessions.get_mut(id) {
            x.turn = turn;
        }
    }
}

#[cfg(test)]
impl Notices {
    /// As on a full disk: SQLite refuses every write.
    pub(super) fn full(&self, on: bool) {
        self.sql(&format!("PRAGMA query_only = {on}"));
    }

    pub(super) fn sql(&self, what: &str) {
        self.lock().db.execute_batch(what).unwrap();
    }
}

impl Inner {
    fn clean(&self, now: i64) -> rusqlite::Result<()> {
        self.db
            .execute("DELETE FROM notices WHERE at <= ?1", [now - KEPT])
            .map(|_| ())
    }

    fn ends(&mut self, id: &str) {
        if self.sessions.remove(id).is_some() {
            self.over.insert(id.into());
        }
    }

    /// Writes only what has changed. When a session was listed changes every few seconds, and counts in days, so once an hour is enough.
    fn save(&mut self, now: i64) {
        let due = |x: &Session| x.saved.is_none_or(|at| x.listed - at >= HOUR);
        let new: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, x)| due(x))
            .map(|(id, _)| id.clone())
            .collect();
        // Also when nothing is listed, or the time of a Mac whose workspaces are all closed would stand still over its starts.
        if new.is_empty() && self.over.is_empty() && now - self.ran < HOUR {
            return;
        }
        match self.write(&new, now) {
            Ok(()) => {
                self.ran = now;
                for id in &new {
                    if let Some(x) = self.sessions.get_mut(id) {
                        x.saved = Some(x.listed);
                    }
                }
                self.over.clear();
                self.said = false;
            }
            // It is tried again with the next list.
            Err(e) if !self.said => {
                crate::tell!("millryte: the sessions of this Mac are not saved: {e}");
                self.said = true;
            }
            Err(_) => {}
        }
    }

    fn write(&mut self, new: &[String], now: i64) -> rusqlite::Result<()> {
        let t = self.db.transaction()?;
        t.execute("UPDATE ran SET ms = ?1", [now])?;
        for id in new {
            let x = &self.sessions[id];
            t.execute(
                "INSERT OR REPLACE INTO sessions (id, listed, about) VALUES (?1, ?2, ?3)",
                params![id, x.listed, x.about.to_string()],
            )?;
        }
        for id in &self.over {
            t.execute("DELETE FROM sessions WHERE id = ?1", [id])?;
        }
        t.commit()
    }
}

/// The sessions, and the ids of those that are not of this Mac.
type Opened = (Connection, BTreeMap<String, Session>, BTreeSet<String>, i64);

fn open(at: &Path) -> Result<Opened, Box<dyn std::error::Error>> {
    let mut db = Connection::open(at)?;
    db.busy_timeout(Duration::from_secs(5))?;
    // Really on the disk: macOS keeps a plain sync in the drive's own memory, where it is lost with the power.
    db.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA fullfsync = ON; PRAGMA secure_delete = ON;",
    )?;
    let t = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    match t.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? {
        0 => t.execute_batch(
            "CREATE TABLE notices (
                id TEXT PRIMARY KEY,
                at INTEGER NOT NULL,
                answer TEXT             -- Allele's, if it was typed or may have been. Never the text of the notice
             );
             CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                listed INTEGER NOT NULL,        -- when Allele listed it last, to the hour
                about TEXT NOT NULL             -- its entry, without what changes all the time
             );
             CREATE TABLE ran (ms INTEGER NOT NULL);     -- how long Millryte has run with this store. `at` and `listed` are times of it
             INSERT INTO ran VALUES (0);
             PRAGMA user_version = 1;",
        )?,
        VERSION => {}
        v => return Err(format!("it is from another version of Millryte ({v})").into()),
    }
    let sessions = t
        .prepare("SELECT id, listed, about FROM sessions")?
        .query_map([], |r| {
            Ok((r.get(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
        })?
        .collect::<rusqlite::Result<Vec<(String, i64, String)>>>()?;
    // A notice writes its own time and not this one, so it can be ahead.
    let ran = t.query_row(
        "SELECT max(ms, (SELECT ifnull(max(at), 0) FROM notices)) FROM ran",
        [],
        |r| r.get(0),
    )?;
    t.commit()?;
    let session = |(id, listed, about): (String, i64, String)| {
        let one = Session {
            // One that cannot be read still says that there is such a session.
            about: serde_json::from_str(&about).unwrap_or_default(),
            listed,
            saved: Some(listed),
            turn: 0,
        };
        (id, one)
    };
    let mut sessions: BTreeMap<_, _> = sessions.into_iter().map(session).collect();
    // Up to 0.19.1, Millryte also took down the sessions of Macs that are paired with Allele. Of those Allele does not know when they began,
    // and gives 0. Of its own it always knows. One that it has just started there has a time for a minute, and may stay as a suspended one.
    let elsewhere = sessions.iter().filter(|(_, x)| x.about["started_at"] == 0);
    let elsewhere: BTreeSet<String> = elsewhere.map(|(id, _)| id.clone()).collect();
    sessions.retain(|id, _| !elsewhere.contains(id));
    Ok((db, sessions, elsewhere, ran))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicI64, Ordering::SeqCst};
    use std::sync::Arc;

    fn at(dir: &Path, now: &Arc<AtomicI64>) -> Notices {
        let now = now.clone();
        Notices::with(dir, Box::new(move || now.load(SeqCst))).unwrap()
    }

    fn clock() -> Arc<AtomicI64> {
        Arc::new(AtomicI64::new(1_000 * HOUR))
    }

    #[test]
    fn an_id_is_kept_for_thirty_days_also_over_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let now = clock();
        let n = at(dir.path(), &now);
        let yes = json!({"result": "prompted"});
        assert_eq!(n.before("floor:1"), Ok(Before::New));
        n.note("floor:1").unwrap();
        n.note("floor:2").unwrap();
        n.note("floor:3").unwrap();
        n.became("floor:1", Some(&yes));
        n.became("floor:3", None);
        for n in [n, at(dir.path(), &now)] {
            assert_eq!(n.before("floor:1"), Ok(Before::Answered(yes.clone())));
            assert_eq!(n.before("floor:2"), Ok(Before::Unanswered));
            assert_eq!(n.before("floor:3"), Ok(Before::New));
        }
        let runs = |ms: i64| {
            let n = at(dir.path(), &now);
            now.fetch_add(ms, SeqCst);
            n.listed(vec![], &[]);
        };
        runs(KEPT - HOUR);
        let n = at(dir.path(), &now);
        assert_eq!(n.before("floor:1"), Ok(Before::Answered(yes)));
        runs(HOUR);
        assert_eq!(at(dir.path(), &now).before("floor:1"), Ok(Before::New));
    }

    /// The app ends after a notice, and before it has saved again how long it has run.
    #[test]
    fn the_time_until_the_last_notice_counts_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let now = clock();
        let n = at(dir.path(), &now);
        now.fetch_add(KEPT / 2, SeqCst);
        n.note("floor:1").unwrap();
        drop(n);
        let n = at(dir.path(), &now);
        now.fetch_add(KEPT, SeqCst);
        n.listed(vec![], &[]);
        drop(n);
        // Counted from the last save, it would be kept for half as long again.
        assert_eq!(at(dir.path(), &now).before("floor:1"), Ok(Before::New));
    }

    /// The Mac was off meanwhile, or its clock is wrong.
    #[test]
    fn a_clock_that_says_something_else_at_a_start_costs_neither_an_id_nor_a_session() {
        let dir = tempfile::tempdir().unwrap();
        let now = clock();
        let n = at(dir.path(), &now);
        n.note("floor:1").unwrap();
        n.listed(vec![("a".into(), json!({"project": "p"}))], &[]);
        drop(n);
        for ms in [100 * KEPT, -200 * KEPT] {
            now.fetch_add(ms, SeqCst);
            let n = at(dir.path(), &now);
            n.listed(vec![], &[]);
            assert_eq!(n.before("floor:1"), Ok(Before::Unanswered), "{ms}");
            assert_eq!(n.missing(&BTreeSet::new()).len(), 1, "{ms}");
            assert!(n.session("a").is_some(), "{ms}");
        }
    }

    #[test]
    fn an_app_that_runs_for_long_lets_go_of_old_ids_too() {
        let dir = tempfile::tempdir().unwrap();
        let now = clock();
        let n = at(dir.path(), &now);
        n.note("floor:1").unwrap();
        now.fetch_add(KEPT, SeqCst);
        n.note("floor:2").unwrap();
        assert_eq!(n.before("floor:1"), Ok(Before::New));
        assert_eq!(n.before("floor:2"), Ok(Before::Unanswered));
    }

    #[test]
    fn what_cannot_be_written_down_is_right_until_the_app_ends() {
        let dir = tempfile::tempdir().unwrap();
        let now = clock();
        let n = at(dir.path(), &now);
        let yes = json!({"result": "prompted"});
        n.note("floor:1").unwrap();
        n.note("floor:2").unwrap();
        n.full(true);
        n.became("floor:1", Some(&yes));
        n.became("floor:2", None);
        assert!(n.note("floor:3").is_err());
        assert_eq!(n.before("floor:1"), Ok(Before::Answered(yes)));
        assert_eq!(n.before("floor:2"), Ok(Before::New));
        // Never the other way round: after a restart both may have been typed.
        let again = at(dir.path(), &now);
        assert_eq!(again.before("floor:1"), Ok(Before::Unanswered));
        assert_eq!(again.before("floor:2"), Ok(Before::Unanswered));
        n.full(false);
        n.note("floor:2").unwrap();
        assert_eq!(n.before("floor:2"), Ok(Before::Unanswered));
    }

    #[test]
    fn a_failure_is_told_once_until_the_store_was_seen_to_work() {
        let dir = tempfile::tempdir().unwrap();
        let n = at(dir.path(), &clock());
        let told = Arc::new(AtomicI64::new(0));
        let hears = told.clone();
        // The first time nobody can look after it.
        n.on_failure(move || hears.fetch_add(1, SeqCst) > 0);
        assert_eq!(n.works(), Ok(()));
        n.full(true);
        for want in [1, 2, 2] {
            assert!(n.note("floor:1").is_err());
            assert_eq!(told.load(SeqCst), want);
        }
        assert!(n.works().is_err() && n.works().is_err());
        n.full(false);
        assert_eq!(n.works(), Ok(()));
        n.sql("ALTER TABLE notices RENAME TO away");
        assert!(n.before("floor:1").is_err() && n.works().is_err());
        assert_eq!(told.load(SeqCst), 3);
        n.sql("ALTER TABLE away RENAME TO notices");
        assert_eq!(n.works(), Ok(()));
        n.full(true);
        assert!(n.note("floor:1").is_err());
        n.unheeded();
        assert!(n.note("floor:1").is_err());
        assert_eq!(told.load(SeqCst), 5);
        n.full(false);
        assert_eq!(n.works(), Ok(()));
        // The try leaves nothing behind.
        n.sql("CREATE TABLE one (n INTEGER CHECK (n = 0)); INSERT INTO one SELECT count(*) FROM notices");
    }

    #[test]
    fn a_session_is_remembered_over_a_restart_until_it_ends_or_thirty_days_have_passed() {
        let dir = tempfile::tempdir().unwrap();
        let now = clock();
        let n = at(dir.path(), &now);
        let one = |id: &str| (id.to_owned(), json!({"session_id": id, "project": "p"}));
        n.listed(vec![one("a"), one("b"), one("c")], &[]);
        n.listed(vec![one("a")], &["b".into()]);
        let there = BTreeSet::from(["a".to_owned()]);
        for n in [n, at(dir.path(), &now)] {
            assert_eq!(n.missing(&there), [one("c")]);
            assert_eq!(n.session("a"), Some(one("a").1));
            assert_eq!(n.session("b"), None);
        }
        // `a` is listed all the time, and that has to be on the disk as well.
        for _ in 0..30 {
            let n = at(dir.path(), &now);
            now.fetch_add(24 * HOUR, SeqCst);
            n.listed(vec![one("a")], &[]);
        }
        let n = at(dir.path(), &now);
        assert_eq!(n.session("c"), None);
        assert_eq!(n.missing(&BTreeSet::new()), [one("a")]);
        n.listed(vec![], &[]);
        assert_eq!(at(dir.path(), &now).lock().sessions.len(), 1);
    }

    #[test]
    fn a_list_that_says_nothing_new_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let now = clock();
        let n = at(dir.path(), &now);
        let one = |name: &str| vec![("a".to_owned(), json!({"name": name}))];
        let changes = || n.lock().db.total_changes();
        n.listed(one("x"), &[]);
        let before = changes();
        now.fetch_add(HOUR - 1, SeqCst);
        n.listed(one("x"), &[]);
        assert_eq!(changes(), before);
        // The session, and how long the app has run.
        n.listed(one("y"), &[]);
        assert_eq!(changes(), before + 2);
        now.fetch_add(HOUR, SeqCst);
        n.listed(one("y"), &[]);
        assert_eq!(changes(), before + 4);
    }

    #[test]
    fn a_store_that_cannot_be_read_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(file(dir.path()), "no store at all ".repeat(512)).unwrap();
        assert!(Notices::open(dir.path()).is_err());
        let still = std::fs::read(file(dir.path())).unwrap();
        assert!(still.starts_with(b"no store at all"));
    }

    #[test]
    fn a_store_of_a_newer_version_is_refused_and_stays_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let n = at(dir.path(), &clock());
        n.note("floor:1").unwrap();
        n.sql("PRAGMA user_version = 2");
        drop(n);
        let why = Notices::open(dir.path()).err().unwrap();
        assert!(why.contains("another version of Millryte (2)"), "{why}");
        let db = Connection::open(file(dir.path())).unwrap();
        let one = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(one("PRAGMA user_version"), 2);
        assert_eq!(one("SELECT count(*) FROM notices"), 1);
    }

    #[test]
    fn what_is_written_down_is_on_the_disk_and_not_in_the_memory_of_the_drive() {
        let dir = tempfile::tempdir().unwrap();
        let n = at(dir.path(), &clock());
        let s = n.lock();
        let is = |what: &str| {
            let sql = format!("PRAGMA {what}");
            s.db.query_row(&sql, [], |r| r.get::<_, i64>(0)).unwrap()
        };
        assert_eq!((is("synchronous"), is("fullfsync")), (2, 1));
    }

    #[test]
    fn an_answer_that_cannot_be_read_is_not_taken_for_a_new_notice() {
        let dir = tempfile::tempdir().unwrap();
        let n = at(dir.path(), &clock());
        n.note("floor:1").unwrap();
        n.sql("UPDATE notices SET answer = '{'");
        assert_eq!(n.before("floor:1"), Ok(Before::Unanswered));
        // No text at all.
        n.sql("UPDATE notices SET answer = x'00'");
        assert!(n.before("floor:1").is_err());
    }

    #[test]
    fn only_this_user_can_read_it() {
        let dir = tempfile::tempdir().unwrap();
        let n = at(dir.path(), &clock());
        n.note("floor:1").unwrap();
        for f in std::fs::read_dir(dir.path()).unwrap() {
            let f = f.unwrap();
            let mode = f.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{:?}", f.path());
        }
    }
}
