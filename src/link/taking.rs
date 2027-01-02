//! New's half of a move: it says that it still has the copy, takes the records, and puts them in their places. See `steps`.
//!
//! **From its yes to `still` on it is bound**, and from the line `takes` on it goes only forward, also without Old.

use super::keep::{Mac, Promised};
use super::moves::{Kind, Line, Peer};
use super::steps::{Copy, Mover};
use super::{words, Inner, Mode, Role, State};
use crate::across::check::{Code, Refused};
use crate::fetching::{self, List};
use crate::move_lines::{Answer, At, Given, May, Standing, Whole};
use crate::moving;
use crate::old_records::{self as old, Place};
use crate::update::lock::Alone;
use serde_json::Map;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::Duration;

/// How long Old waits at most for the tools here to be held and the line to be written.
pub(super) const TAKES: Duration = Duration::from_secs(150);

pub(super) fn incoming(home: &Path, copy: &str) -> PathBuf {
    home.join("incoming").join(copy)
}

fn later(why: &str) -> May {
    May::No(Refused::new(Code::Unavailable, why))
}

/// The whole and checked copy of this move, **never that of a trial**. An error: nobody can tell just now.
pub(super) fn whole(home: &Path, id: &str, tools: &[&str]) -> Result<Option<Whole>, String> {
    let all = match std::fs::read_dir(home.join("incoming")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        other => other.map_err(|e| e.to_string())?,
    };
    for e in all {
        let at = e.map_err(|e| e.to_string())?.path();
        let offered = fetching::offered(&at).map_err(|e| e.to_string())?;
        let Some(o) = offered.filter(|o| o.id == id && !o.trial) else {
            continue;
        };
        // A damaged list, or one that cannot be read: it comes again with the next offer.
        let Ok(list) = o.list(&at, tools) else {
            continue;
        };
        if moving::ready(&at, list.sent()).is_ok_and(|r| r.is_some()) {
            let (copy, sha256) = (o.copy, o.sha256);
            return Ok(Some(Whole { copy, sha256 }));
        }
    }
    Ok(None)
}

/// A copy that decides and has been offered here, whole or not. After a start only the disk knows it.
pub(super) fn offered_here(home: &Path) -> Vec<Copy> {
    let all = std::fs::read_dir(home.join("incoming"));
    let all = all.into_iter().flatten().flatten();
    let of = |e: std::fs::DirEntry| {
        let o = fetching::offered(&e.path()).ok()??;
        (!o.trial).then_some(Copy {
            id: o.id,
            copy: o.copy,
        })
    };
    all.filter_map(of).collect()
}

/// Whether each file of the list is there and has its SHA-256. It reads all of them.
pub(super) fn is_as_listed(at: &Path, list: &List) -> Result<bool, String> {
    let sent = list.sent();
    let all = sent.records.iter().chain([&sent.calls]);
    let names: Vec<_> = all.map(|r| r.tool.as_str()).collect();
    Ok(not_as_listed(at, list, &names)?.is_empty())
}

/// The ones of these folders that lack a file of the list, or have another one in its place.
fn not_as_listed(at: &Path, list: &List, folders: &[&str]) -> Result<Vec<String>, String> {
    let sent = list.sent();
    let all = sent.records.iter().chain([&sent.calls]);
    let text = |e: std::io::Error| e.to_string();
    let mut bad = vec![];
    'folders: for r in all.filter(|r| folders.contains(&r.tool.as_str())) {
        for (name, seen) in &r.files {
            let file = at.join(&r.tool).join(name);
            let there = old::there(&file).map_err(text)?.is_some();
            if !there || crate::update::release::sha256(&file).map_err(text)? != seen.sha256 {
                bad.push(r.tool.clone());
                continue 'folders;
            }
        }
    }
    Ok(bad)
}

/// Whether this copy decides and is whole, or nobody can tell. **No question of whether it may be taken**: for that it has to be known, see
/// `whole`. A copy that has come and was not checked yet has all its files, too.
fn can_be_whole(at: &Path, o: &fetching::Offered, tools: &[&str]) -> bool {
    if o.trial {
        return false;
    }
    let Ok(list) = o.list(at, tools) else {
        return true;
    };
    match moving::ready(at, list.sent()) {
        Ok(None) => is_as_listed(at, &list).unwrap_or(true),
        Ok(Some(_)) | Err(_) => true,
    }
}

/// `offer.json` last: what is left after a stop still says which move it belongs to. With the lock on the copy.
fn deletes(at: &Path) {
    let all = || -> std::io::Result<()> {
        for e in std::fs::read_dir(at)? {
            let e = e?;
            if e.file_name() != fetching::OFFERED {
                match e.file_type()?.is_dir() {
                    true => old::remove(&e.path())?,
                    false => std::fs::remove_file(e.path())?,
                }
                crate::kill_here("move", "deletes", || {});
            }
        }
        old::remove(at)
    };
    if let Err(e) = all() {
        crate::tell!("millryte: the copy that came with the records stays: {e}");
    }
}

impl State {
    /// Whether this Mac may take records from the one that it has joined: no other move is open, and the user is not on the way elsewhere.
    pub(super) fn is_free_for(&self, id: &str) -> bool {
        let Some(b) = self.book() else { return false };
        let last = self.moves.last().map(|l| l.kind);
        let other = |c: &Copy| c.id != id;
        let promised = b.promised();
        let bound = match &promised {
            Ok(p) => p.as_ref().is_some_and(|p| p.id != id) && self.moves.binds(b),
            Err(_) => true,
        };
        !self.leaving
            && self.joining.is_none()
            && matches!(
                last,
                None | Some(Kind::Done | Kind::Joined | Kind::Undone | Kind::Records)
            )
            && self.steps.gives.is_none()
            && !self.steps.comes.as_ref().is_some_and(other)
            && !bound
    }
}

impl Mover {
    /// Todo::HashAnew. **The yes is on the disk before it is said**: Old writes `given` after it, and this Mac may hear nothing more.
    pub(super) fn still_has(&self, i: &Arc<Inner>, from: &str, id: &str, w: &Whole) -> May {
        let at = incoming(&i.with.home, &w.copy);
        let Ok(_held) = fetching::hold(&at) else {
            return later("This Mac cannot look at the copy now");
        };
        let list = List::read(
            &at.join("list.json"),
            (id, &w.copy),
            &w.sha256,
            &self.tool_names(i),
        );
        match list
            .map_err(|_| String::new())
            .and_then(|l| is_as_listed(&at, &l))
        {
            Ok(true) => {}
            Ok(false) => {
                // It is not the copy that was checked any more, and does not say so any longer.
                let _ = moving::not_ready(&at);
                return May::Say(Answer::Still(false));
            }
            Err(_) => return later("This Mac cannot read the copy now"),
        }
        let mut s = i.lock();
        let s = &mut *s;
        // Again, in one step with what is written: the user can have begun to leave.
        let free = matches!(
            self.standing(i, s, id, from),
            Standing::Of {
                at: At::NewJoined { .. },
                ..
            }
        );
        if !free {
            return later("This Mac cannot take records now");
        }
        let p = Promised {
            id: id.into(),
            copy: w.copy.clone(),
            other: from.into(),
        };
        match s.keep(i, |b| b.set_promised(&p)) {
            Ok(()) => {
                s.steps.comes = Some(Copy {
                    id: id.into(),
                    copy: w.copy.clone(),
                });
                crate::kill_here("move", "promised", || {});
                May::Say(Answer::Still(true))
            }
            Err(_) => later("This Mac could not write down that it has the copy"),
        }
    }

    /// Todo::WriteTaking. Answers as soon as the line is on the disk. The rest goes on under the same hold.
    pub(super) fn takes(self: &Arc<Self>, i: &Arc<Inner>, from: &str, id: &str, g: &Given) -> May {
        let (tell, told) = channel();
        let (m, link) = (self.clone(), i.clone());
        let (from, id, g) = (from.to_owned(), id.to_owned(), g.clone());
        std::thread::spawn(move || {
            let Ok(one) = m.working.try_lock() else {
                return;
            };
            let mut said = Some(tell);
            let done = m.hands.held(&mut |lock| {
                m.write_takes(&link, &from, &id, &g)?;
                if let Some(tell) = said.take() {
                    let _ = tell.send(());
                }
                m.finish(&link, lock)
            });
            m.came_to(&link, done);
            drop(one);
            m.starts();
        });
        match told.recv_timeout(TAKES) {
            Ok(()) => May::Say(Answer::Given(true)),
            // Whether it was written or not: Old asks again.
            Err(_) => later("This Mac cannot take the records now"),
        }
    }

    fn write_takes(&self, i: &Arc<Inner>, from: &str, id: &str, g: &Given) -> Result<(), String> {
        let at = incoming(&i.with.home, &g.copy);
        // From the look at `ready.json` until the line is there.
        let _held = fetching::hold(&at).map_err(|_| words::MOVE_NOT_NOW)?;
        let mut s = i.lock();
        let s = &mut *s;
        let whole = match self.standing(i, s, id, from) {
            Standing::Of {
                at:
                    At::NewJoined {
                        whole: Some(w),
                        own_aside: true,
                    },
                ..
            } if w.copy == g.copy => w,
            _ => return Err(words::MOVE_NOT_NOW.into()),
        };
        let b = s.book().ok_or(words::MOVE_NOT_NOW)?;
        let to = b.records.as_ref().ok_or(words::MOVE_NOT_NOW)?;
        let archive = b.archive().ok_or(words::MOVE_NOT_NOW)?;
        // Each Mac that Old had, and Old itself, which joins this one now. Its right to sign off is for the user to give.
        let mut macs = g.macs.clone();
        macs.retain(|m| m.id != b.id && m.id != from);
        macs.push(Mac {
            id: from.into(),
            name: to.name.clone(),
            sign_off: false,
            more: Map::new(),
        });
        let line = Line {
            mac: b.id.clone(),
            kind: Kind::Takes,
            id: id.into(),
            other: Peer {
                id: from.into(),
                name: to.name.clone(),
                host: to.host.clone(),
            },
            copy: Some(whole.copy),
            sha256: Some(whole.sha256),
            macs: Some(macs),
            archive: Some(archive.into()),
            fits: false,
        };
        i.line(s, line).map_err(|e| e.to_string())?;
        s.steps.comes = None;
        crate::kill_here("move", "takes", || {});
        Ok(())
    }

    /// Steps 7b to 9, as far as they are missing. Also after a start.
    pub(super) fn finish(&self, i: &Arc<Inner>, lock: &Alone) -> Result<(), String> {
        let (home, hands) = (&i.with.home, &*self.hands);
        let text = |e: std::io::Error| e.to_string();
        let line = {
            let mut s = i.lock();
            // First of all: from here on a lost `moves.json` is noticed, and nobody takes the moved folders for this Mac's own.
            i.follow(&mut s).map_err(text)?;
            let last = s.moves.last().filter(|l| l.kind == Kind::Takes);
            match (last, s.role()) {
                (Some(l), Role::Joined) => l.clone(),
                _ => return Ok(()),
            }
        };
        crate::kill_here("move", "named", || {});
        let copy = line.copy.clone().unwrap_or_default();
        let at = incoming(home, &copy);
        let places = hands.places()?;
        let mut stores: Vec<_> = places.iter().map(Place::store).collect();
        stores.extend(places.iter().map(|p| at.join(&p.tool).join(&p.store)));
        hands.quiet(lock, &stores)?;

        let ways: Vec<_> = places
            .iter()
            .map(|p| old::arrives(p, &at.join(&p.tool)))
            .collect::<Result<_, _>>()?;
        // All of them in their places prove that the calls are in, too.
        if ways.iter().any(|w| *w != old::Arrives::Is) {
            let sha256 = line.sha256.clone().unwrap_or_default();
            let names: Vec<_> = places.iter().map(|p| p.tool.as_str()).collect();
            let list = List::read(&at.join("list.json"), (&line.id, &copy), &sha256, &names);
            let list = list.map_err(|_| words::MOVE_LIST_GONE)?;
            let any_placed = ways.contains(&old::Arrives::Is);
            let calls = at.join(moving::CALLS).join("calls.db");
            // Once a folder is in its place, the calls are in, and their copy is of no use any more.
            let mut needs = if any_placed {
                vec![]
            } else {
                vec![moving::CALLS]
            };
            let still = places.iter().zip(&ways);
            let still = still.filter(|(_, way)| **way != old::Arrives::Is);
            needs.extend(still.map(|(p, _)| p.tool.as_str()));
            // Whole, and not only there: a stop can have cut off the fetching of a folder.
            let missing = not_as_listed(&at, &list, &needs)?;
            if !missing.is_empty() {
                i.lock().steps.missing = missing;
                self.again(&line.other.id);
                return Err(words::MOVE_COPY_GONE.into());
            }
            i.lock().steps.missing.clear();
            if !any_placed {
                let into = i.with.calls.as_ref().ok_or(words::MOVE_NOT_NOW)?;
                into.take_in(&calls)?;
            }
            crate::kill_here("move", "calls", || {});
            for (p, way) in places.iter().zip(&ways) {
                old::bring(p, &at.join(&p.tool), *way)?;
                crate::kill_here("move", &p.tool, || {});
            }
        }

        let mut s = i.lock();
        let s = &mut *s;
        let Mode::Known(b, _) = &s.mode else {
            return Err(words::MOVE_NOT_NOW.into());
        };
        let mut new = (**b).clone();
        new.has_records(line.macs.clone().unwrap_or_default());
        new.set_line(&line.named());
        i.becomes(s, new).map_err(text)?;
        crate::kill_here("move", "records", || {});
        i.settle(s);
        Ok(())
    }

    /// The folders that were missing are fetched: whoever finishes the move looks at once. False if some still are not there.
    pub(super) fn has_come(&self, i: &Inner, line: &Line, missing: &[String]) -> bool {
        let copy = line.copy.as_deref().unwrap_or_default();
        let Some(list) = self.list_of(&line.id, copy) else {
            return false;
        };
        let missing: Vec<_> = missing.iter().map(String::as_str).collect();
        let bad = not_as_listed(&incoming(&i.with.home, copy), &list, &missing);
        let has = bad.is_ok_and(|b| b.is_empty());
        if has {
            i.lock().steps.missing.clear();
            self.now.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        has
    }

    /// Takes the copy away once its records are in their places. With the lock on it.
    pub(super) fn forget_copy(&self, i: &Inner, copy: &str) {
        let at = incoming(&i.with.home, copy);
        let Ok(_held) = fetching::hold(&at) else {
            return;
        };
        deletes(&at);
    }

    /// The copies of a move that Old does not have any more. **One that can be the newest there is goes only if Old says that it is not**: see
    /// `can_be_whole`. And none goes once this Mac takes them.
    pub(super) fn forget_copies(&self, i: &Inner, id: &str, undone: bool) {
        let all = std::fs::read_dir(i.with.home.join("incoming"));
        for e in all.into_iter().flatten().flatten() {
            let at = e.path();
            // Whoever takes the records holds it as well, until the line is written.
            let Ok(_held) = fetching::hold(&at) else {
                continue;
            };
            // Nobody knows which move one without `offer.json` belongs to. It stays, whatever Old says.
            let Ok(Some(o)) = fetching::offered(&at) else {
                continue;
            };
            if o.id != id || !undone && can_be_whole(&at, &o, &self.tool_names(i)) {
                continue;
            }
            let takes = |l: &Line| l.kind == Kind::Takes;
            if !i.lock().moves.of(id).is_some_and(takes) {
                deletes(&at);
            }
        }
    }

    pub(super) fn came_to(&self, i: &Arc<Inner>, done: Result<(), String>) {
        let mut s = i.lock();
        let takes = s.moves.last().filter(|l| l.kind == Kind::Takes).cloned();
        match done {
            Ok(()) => s.steps.says_why(None),
            Err(why) => {
                crate::tell!("millryte: a move of the records is not finished: {why}");
                s.steps.says_why(Some(why));
            }
        }
        drop(s);
        if let Some(line) = takes {
            self.again(&line.other.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The disk decides in which order it names what is in a folder. It names `offer.json` after each tool of today, and before some of these.
    #[test]
    fn what_says_which_move_a_copy_belongs_to_is_deleted_last() {
        let flags = |how: &str, at: &Path| {
            let mut c = std::process::Command::new("/usr/bin/chflags");
            assert!(c.arg(how).arg(at).status().unwrap().success());
        };
        for tool in ["a", "b", "c", "d", "e", "f", "g", "h"] {
            let dir = tempfile::tempdir().unwrap();
            let at = dir.path().join("copy");
            let file = at.join(tool).join("store.db");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "x").unwrap();
            std::fs::write(at.join(fetching::OFFERED), "{}").unwrap();
            flags("uchg", &file);
            deletes(&at);
            let says = at.join(fetching::OFFERED).exists();
            flags("nouchg", &file);
            assert!(says, "{tool}");
            deletes(&at);
            assert!(!at.exists(), "{tool}");
        }
    }
}
