//! Holding everything still for an update that changes a store: the tools stop, commands wait, the lock is held alone,
//! and nobody has one of these stores open.

use super::journal::{Change, Pen};
use super::lock::{self, Alone, Lock};
use super::look::{Looker, Named, NotQuiet, LIMIT};
use super::store;
use super::trial::Tried;
use super::{CalledOff, Patience, Step};
use crate::supervisor::Supervisor;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Between two looks.
const AGAIN: Duration = Duration::from_millis(200);

/// Everything is still. The app hands this over to the helper, or lets it go.
#[must_use]
pub struct Held<'a> {
    /// Only if a store changes version. Otherwise nobody but the tools has to stop.
    pub lock: Option<Alone>,
    pub pen: Pen,
    pub id: String,
    pub changes: Vec<Change>,
    pub stores: Vec<(String, PathBuf)>,
    tools: &'a Supervisor,
}

impl Held<'_> {
    /// Call the update off: commands go on, and the tools start again.
    pub fn let_go(self) {
        let_go(&self.pen, self.lock, self.tools);
    }
}

fn let_go(pen: &Pen, lock: Option<Alone>, tools: &Supervisor) {
    let cleared = pen.clear();
    drop(lock.map(Alone::unlock));
    tools.release();
    if let Err(e) = cleared {
        // A full disk, most likely. The tools are of use meanwhile; the commands wait.
        eprintln!("millryte: the journal could not be cleared, trying again: {e}");
        super::clear(pen);
    }
}

pub fn hold<'a>(
    tried: Tried,
    home: &Path,
    tools: &'a Supervisor,
    looker: &Looker,
    patience: &Patience,
    step: Step,
) -> Result<Held<'a>, CalledOff> {
    let Tried {
        pen,
        id,
        changes,
        stores,
        unchecked: _,
    } = tried;
    let paths: Vec<PathBuf> = stores.iter().map(|(_, p)| p.clone()).collect();
    let ready = || -> Result<Lock, CalledOff> {
        // Known before anybody has to wait.
        let mut bytes = 0;
        for p in &paths {
            bytes += store::about(p)
                .map_err(|e| CalledOff::Later(e.to_string()))?
                .1;
        }
        store::room(home, bytes).map_err(|e| CalledOff::Later(format!("For a backup, {e}")))?;
        let later =
            |e: std::io::Error| CalledOff::Later(format!("The update could not start: {e}"));
        let lock = Lock::open(home).map_err(later)?;
        // Before the lock is asked for, or new commands would keep it out.
        pen.hold(&changes).map_err(later)?;
        Ok(lock)
    };
    let lock = match ready() {
        Ok(l) => l,
        Err(e) => {
            super::clear(&pen);
            return Err(e);
        }
    };
    step("holding");
    if !tools.hold(patience.stop) {
        let_go(&pen, None, tools);
        return Err(CalledOff::Later("A tool could not be stopped".into()));
    }
    step("tools stopped");
    if changes.is_empty() {
        return Ok(Held {
            lock: None,
            pen,
            id,
            changes,
            stores,
            tools,
        });
    }
    let until = Instant::now() + patience.hold;
    match still(lock, &paths, looker, until, step) {
        Ok(lock) => Ok(Held {
            lock: Some(lock),
            pen,
            id,
            changes,
            stores,
            tools,
        }),
        Err((lock, why)) => {
            let_go(&pen, lock, tools);
            Err(why)
        }
    }
}

fn still(
    mut lock: Lock,
    stores: &[PathBuf],
    looker: &Looker,
    until: Instant,
    step: Step,
) -> Result<Alone, (Option<Alone>, CalledOff)> {
    let left = || until.saturating_duration_since(Instant::now());
    let alone = loop {
        match lock.try_alone() {
            Ok(a) => break a,
            Err(l) => lock = l,
        }
        if left().is_zero() {
            let why = "A command was still running after 30 seconds".into();
            return Err((None, CalledOff::Later(why)));
        }
        std::thread::sleep(lock::TRY);
    };
    step("locked");
    // The last answer to a look that had its full time.
    let mut last = None;
    let mut named = Named::default();
    loop {
        let limit = LIMIT.min(left());
        let answer = looker.look(&alone, stores, limit).map(|_| ());
        let cut_short = limit < LIMIT && matches!(answer, Err(NotQuiet::NoAnswer(_)));
        match answer {
            Ok(()) => {
                step("nobody has them open");
                return Ok(alone);
            }
            Err(e) if !cut_short || last.is_none() => last = named.of(&e).or(Some(e)),
            Err(_) => {}
        }
        if left() <= AGAIN {
            let why = last.map_or_else(|| CalledOff::NoAnswer(None), CalledOff::from);
            return Err((Some(alone), why));
        }
        std::thread::sleep(AGAIN);
    }
}
