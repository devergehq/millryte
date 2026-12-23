//! Putting the changed stores back, the last part of going back. The helper does this, and the app in its place when there
//! can be no helper. Everything in it can be cut off and done again.
//!
//! **The journal says `going_back` and belongs to the helper until the end**, also when the app does it. A journal of the app
//! means that nothing real has changed: the app would clear it when it starts or quits, and a tool would open a store that
//! has just been emptied.

use super::journal::{Change, Owner, Pen, State};
use super::lock::{self, Alone, Lock};
use super::look::{Looker, Named, NotQuiet, Quiet, LIMIT};
use super::store::{self, Problem};
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What it is waiting for, for the menu and the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Waits {
    /// A command, or another one who does the same.
    Lock,
    /// Somebody has a store open, or macOS does not say.
    Open(NotQuiet),
    /// A store could not be written, for lack of room most likely.
    Store { tool: String, why: Problem },
}

#[derive(Debug, PartialEq, Eq)]
pub enum End {
    Done,
    /// The backups of these tools cannot be used, and why the first one cannot. The journal still says `going_back`; the user can
    /// give them up.
    NoBackup {
        tools: Vec<String>,
        why: Problem,
    },
}

pub trait Hears {
    /// What is waited for, each time that changes.
    fn waits(&self, w: &Waits);
    /// Where a store was kept that held something new.
    fn kept(&self, tool: &str, at: &Path);
    /// Before `done` is written. An app that waits for it starts at once, so what it reads then has to be there.
    fn before_done(&self) {}
}

pub struct Return<'a> {
    pub home: &'a Path,
    /// Every tool that the journal can name, with its store.
    pub stores: &'a [(String, PathBuf)],
    pub looker: &'a Looker,
    /// Between two tries of something that failed.
    pub again: Duration,
    pub waits: &'a dyn Hears,
    pub step: super::Step<'a>,
}

impl Return<'_> {
    /// Put back every store that the journal names, but not one that only may have changed and has not. Then write `done`. The lock comes first: whoever does not get it writes
    /// nothing. It is let go of once `done` is safely on the disk.
    pub fn run(&self) -> Result<End> {
        self.alone(|id, stores, lock, may| {
            let mut quiet = self.quiet(lock, stores);
            (self.step)("nobody has them open");
            // The other tools get theirs all the same.
            let mut bad = End::Done;
            for (tool, store) in stores {
                let at = may.iter().find(|c| c.tool == *tool).map(|c| c.from);
                if at.is_some_and(|v| store::is_still(store, v, &quiet).unwrap_or(false)) {
                    (self.step)("not changed");
                    continue;
                }
                let backup = match store::backup_of(self.home, id) {
                    Ok(f) => f.join(format!("{tool}.db")),
                    Err(why) => {
                        bad = no_backup(bad, tool, why);
                        continue;
                    }
                };
                let mut said = None;
                loop {
                    let put = store::keep(&backup, store, &quiet).and_then(|kept| {
                        if let Some(at) = &kept.at {
                            self.waits.kept(tool, at);
                        }
                        (self.step)("kept");
                        store::put_back(&backup, store, &quiet, &kept)
                    });
                    match put {
                        Ok(()) => break,
                        Err(why @ Problem::NoBackup(_)) => {
                            bad = no_backup(bad, tool, why);
                            break;
                        }
                        Err(why) => self.say(
                            &mut said,
                            Waits::Store {
                                tool: tool.clone(),
                                why,
                            },
                        ),
                    }
                    std::thread::sleep(self.again);
                    // Somebody can have opened one meanwhile.
                    quiet = self.quiet(lock, stores);
                }
                (self.step)("put back");
            }
            bad
        })
    }

    /// The user gives up on a backup that cannot be used. Stores that were emptied get their contents again, so that their
    /// tool refuses them and makes no new one. If nothing is left of one, it waits until `may_begin_empty` says that the
    /// user agrees to that for this tool.
    pub fn give_up(&self, may_begin_empty: &dyn Fn(&str) -> bool) -> Result<End> {
        self.alone(|id, stores, lock, _| {
            let mut quiet = self.quiet(lock, stores);
            for (tool, store) in stores {
                let mut said = None;
                while let Err(why) = store::put_kept_back(self.home, id, tool, store, &quiet) {
                    if why == Problem::NothingLeft && may_begin_empty(tool) {
                        break;
                    }
                    let tool = tool.clone();
                    self.say(&mut said, Waits::Store { tool, why });
                    std::thread::sleep(self.again);
                    quiet = self.quiet(lock, stores);
                }
                (self.step)("contents back");
            }
            End::Done
        })
    }

    fn say(&self, said: &mut Option<Waits>, what: Waits) {
        if said.as_ref() != Some(&what) {
            self.waits.waits(&what);
            *said = Some(what);
        }
    }

    /// `f` also gets those that the update may have changed, and nobody knew before.
    fn alone(
        &self,
        f: impl FnOnce(&str, &[(String, PathBuf)], &Alone, &[Change]) -> End,
    ) -> Result<End> {
        let lock = self.lock()?;
        (self.step)("locked");
        // Read under the lock: another one may have finished meanwhile.
        let pen = Pen::take(self.home, Owner::Helper)?;
        let j = pen.read()?;
        let wrong = |s: &str| Error::new(ErrorKind::InvalidData, s.to_owned());
        if j.state != State::GoingBack {
            return Err(wrong(
                "the journal does not say that an update is going back",
            ));
        }
        let id = j
            .update
            .ok_or_else(|| wrong("the journal names no update"))?;
        let mut stores = vec![];
        for c in &j.stores {
            let known = self.stores.iter().find(|(t, _)| *t == c.tool);
            stores.push(
                known
                    .cloned()
                    .ok_or_else(|| wrong("the journal names an unknown tool"))?,
            );
        }
        let end = if stores.is_empty() {
            End::Done
        } else {
            let may: Vec<_> = j
                .stores
                .iter()
                .filter(|c| c.from == c.to)
                .cloned()
                .collect();
            f(&id, &stores, &lock, &may)
        };
        if end == End::Done {
            self.waits.before_done();
            pen.insist(|p| p.write(State::Done))?;
            (self.step)("done");
        }
        lock.unlock();
        Ok(end)
    }

    fn lock(&self) -> Result<Alone> {
        let mut lock = Lock::open(self.home)?;
        let (began, mut said) = (Instant::now(), None);
        loop {
            match lock.try_alone() {
                Ok(a) => return Ok(a),
                Err(l) => lock = l,
            }
            if began.elapsed() > self.again {
                self.say(&mut said, Waits::Lock);
            }
            std::thread::sleep(lock::TRY);
        }
    }

    fn quiet<'l>(&self, lock: &'l Alone, stores: &[(String, PathBuf)]) -> Quiet<'l> {
        let paths: Vec<PathBuf> = stores.iter().map(|(_, p)| p.clone()).collect();
        let (mut said, mut named) = (None, Named::default());
        loop {
            match self.looker.look(lock, &paths, LIMIT) {
                Ok(q) => return q,
                Err(e) => {
                    if let Some(e) = named.of(&e) {
                        self.say(&mut said, Waits::Open(e));
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

fn no_backup(before: End, tool: &str, why: Problem) -> End {
    let (mut tools, why) = match before {
        End::Done => (vec![], why),
        End::NoBackup { tools, why } => (tools, why),
    };
    tools.push(tool.into());
    End::NoBackup { tools, why }
}
