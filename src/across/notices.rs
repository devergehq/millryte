//! What this Mac remembers of its own sessions, part 9: which notices were given to its Allele, and which sessions that has listed. In
//! `~/.millryte/notices.db`, for this user only. It belongs to this Mac, and does not move with the records.
//!
//! **The id of a notice is on the disk before Allele is asked.** So after a crash the store says at most too much: that a notice may have
//! been typed although it was not, but never the other way round.

use super::calls::{steady, unix};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

const VERSION: i64 = 1;
const HOUR: i64 = 60 * 60 * 1000;
/// How long an id is kept, and a session that is not listed any more.
pub(super) const KEPT: i64 = 30 * 24 * HOUR;

/// Milliseconds since 1970, from a clock that nobody can set while the app runs.
type Clock = Box<dyn Fn() -> i64 + Send + Sync>;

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
    clock: Clock,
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
    /// Sessions that have ended and are still on the disk.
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
        let ahead = unix() - steady();
        Notices::with(home, Box::new(move || steady() + ahead))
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
        let now = clock();
        let (db, sessions) = open(&at).map_err(|e| bad(&e))?;
        let all = Inner {
            db,
            sessions,
            over: BTreeSet::new(),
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
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.all.lock().unwrap()
    }

    pub fn before(&self, id: &str) -> Result<Before, String> {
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
        s.save();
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
    fn save(&mut self) {
        let due = |x: &Session| x.saved.is_none_or(|at| x.listed - at >= HOUR);
        let new: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, x)| due(x))
            .map(|(id, _)| id.clone())
            .collect();
        if new.is_empty() && self.over.is_empty() {
            return;
        }
        match self.write(&new) {
            Ok(()) => {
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

    fn write(&mut self, new: &[String]) -> rusqlite::Result<()> {
        let t = self.db.transaction()?;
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

type Opened = (Connection, BTreeMap<String, Session>);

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
    Ok((db, sessions.into_iter().map(session).collect()))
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
        now.fetch_add(KEPT - 1, SeqCst);
        let n = at(dir.path(), &now);
        assert_eq!(n.before("floor:1"), Ok(Before::Answered(yes)));
        now.fetch_add(1, SeqCst);
        assert_eq!(at(dir.path(), &now).before("floor:1"), Ok(Before::New));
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

    /// As on a full disk: SQLite refuses every write.
    #[test]
    fn what_cannot_be_written_down_is_right_until_the_app_ends() {
        let dir = tempfile::tempdir().unwrap();
        let now = clock();
        let n = at(dir.path(), &now);
        let yes = json!({"result": "prompted"});
        n.note("floor:1").unwrap();
        n.note("floor:2").unwrap();
        let full = |on: &str| {
            let sql = format!("PRAGMA query_only = {on}");
            n.lock().db.execute_batch(&sql).unwrap();
        };
        full("ON");
        n.became("floor:1", Some(&yes));
        n.became("floor:2", None);
        assert!(n.note("floor:3").is_err());
        assert_eq!(n.before("floor:1"), Ok(Before::Answered(yes)));
        assert_eq!(n.before("floor:2"), Ok(Before::New));
        // Never the other way round: after a restart both may have been typed.
        let again = at(dir.path(), &now);
        assert_eq!(again.before("floor:1"), Ok(Before::Unanswered));
        assert_eq!(again.before("floor:2"), Ok(Before::Unanswered));
        full("OFF");
        n.note("floor:2").unwrap();
        assert_eq!(n.before("floor:2"), Ok(Before::Unanswered));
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
            now.fetch_add(24 * HOUR, SeqCst);
            at(dir.path(), &now).listed(vec![one("a")], &[]);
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
        n.listed(one("y"), &[]);
        assert_eq!(changes(), before + 1);
        now.fetch_add(HOUR, SeqCst);
        n.listed(one("y"), &[]);
        assert_eq!(changes(), before + 2);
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
