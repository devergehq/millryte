//! The steps by which the records move from one Mac to another (DEV-2006, part 11 of docs/mac-agreement.md). "Old" gives them, "New" gets them.
//!
//! **Every step is a line of `moves.json` first, and then what follows from it**: `mac.json`, the folders, and what the other Mac hears. Here is
//! the one way to write such a line, what is so and not on the disk yet, and how a user ends a move that cannot go on.

use super::keep;
use super::moves::{Kind, Line, NotAdded, Peer};
use super::{words, Inner, Link, Mode, State};
use std::sync::Arc;
use std::time::Duration;

/// How long Old has to be silent before New's user may give a move up.
const SILENT: Duration = Duration::from_secs(600);

/// What is so about a move and does not stand in a line. It ends with the app.
#[derive(Debug)]
pub(super) struct Now {
    /// Old, from its first step on, when there is no line yet.
    pub gives: Option<Giving>,
    /// New has said yes to a copy that decides. **Never for the one of a trial.**
    pub comes: Option<Copy>,
    /// Old cannot make this copy again, so New can never have it.
    pub lost: Option<Copy>,
    /// A line may or may not be on the disk. Nothing is given out, and nothing is said, until that is known.
    pub unsure: Option<Line>,
    /// When Old was last heard, or when the app began.
    pub heard: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Giving {
    pub id: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Copy {
    pub id: String,
    pub copy: String,
}

impl Now {
    /// At the start of the app.
    pub fn begin() -> Now {
        Now {
            gives: None,
            comes: None,
            lost: None,
            unsure: None,
            heard: super::now(),
        }
    }

    /// Beside what the lines say: see `State::in_the_way`.
    pub fn is_open(&self) -> bool {
        self.gives.is_some() || self.comes.is_some() || self.unsure.is_some()
    }
}

impl Inner {
    /// **The one way to write a line of a move.** The line, then `mac.json` as it follows from it, both under the lock on the state.
    ///
    /// After an error nothing was written and all is as before, unless `Now::unsure` is set: then it is written again every second, and until
    /// it is known this Mac says only that it cannot tell.
    pub(super) fn step(self: &Arc<Self>, s: &mut State, line: Line) -> std::io::Result<()> {
        let home = &self.with.home;
        let known = s.moves.clone();
        match self.on_disk(s, || keep::writing().add(home, &known, &line)) {
            Ok(now) => s.moves = now,
            Err(NotAdded::No(e)) => return Err(e),
            Err(NotAdded::Unsure(e)) => {
                s.steps.unsure = Some(line);
                return Err(e);
            }
        }
        self.follow(s)
    }

    /// `mac.json` after the last line. An error leaves the line: it counts, and the file follows a second later or at the next start.
    pub(super) fn follow(self: &Arc<Self>, s: &mut State) -> std::io::Result<()> {
        let new = match &s.mode {
            Mode::Known(b, _) => s.moves.follows(b),
            _ => return Err(keep::bad("this Mac's settings cannot be used")),
        };
        let Some(new) = new else { return Ok(()) };
        self.on_disk(s, || {
            let files = keep::writing();
            let saved = files.save(&self.with.home, &new);
            saved.or_else(|e| match files.is_saved(&self.with.home, &new) {
                true => Ok(()),
                false => Err(e),
            })
        })?;
        if let Mode::Known(b, _) = &mut s.mode {
            **b = new;
        }
        Ok(())
    }

    /// Every second: a line that may not be there, and a `mac.json` that did not follow. True if it is known now what the files say.
    pub(super) fn make_sure(self: &Arc<Self>, s: &mut State) -> bool {
        if let Some(line) = s.steps.unsure.clone() {
            let (home, known) = (&self.with.home, s.moves.clone());
            match self.on_disk(s, || keep::writing().make_sure(home, &known, &line)) {
                Ok(Some(now)) => s.moves = now,
                Ok(None) => {}
                Err(_) => return false,
            }
            s.steps.unsure = None;
        }
        s.moves.last().is_none() || self.follow(s).is_ok()
    }
}

impl State {
    /// The copy that New could still take: one it said yes to, or the one of its promise.
    fn could_take(&self) -> Option<Copy> {
        let promised = self.book().and_then(|b| b.promised().ok().flatten());
        let promised = promised.map(|p| Copy {
            id: p.id,
            copy: p.copy,
        });
        promised.or_else(|| self.steps.comes.clone())
    }

    /// Whether New's user may give this move up now, and the copy. `None`: there is none, or Old is there and can still go on.
    fn may_give_up(&self, now: Duration) -> Option<Copy> {
        let c = self.could_take().filter(|_| self.is_joined())?;
        let takes = |l: &Line| matches!(l.kind, Kind::Takes | Kind::GaveUp);
        if self.steps.unsure.is_some() || self.moves.of(&c.id).is_some_and(takes) {
            return None;
        }
        let silent = now.saturating_sub(self.steps.heard) >= SILENT;
        (silent || self.steps.lost.as_ref() == Some(&c)).then_some(c)
    }
}

impl Link {
    /// Whether New's user can give up the move that is open here. **Nothing offers it yet:** the question for the user comes with the menu of a
    /// move.
    pub fn can_give_up(&self) -> bool {
        self.0.lock().may_give_up(super::now()).is_some()
    }

    /// New will never take these records. After it this Mac may leave or join another one, and Old hears `false`. **Not once it takes them.**
    pub fn give_up(&self) -> Result<(), String> {
        let i = &self.0;
        let mut s = i.lock();
        let s = &mut *s;
        let c = s.may_give_up(super::now());
        let c = c.ok_or(words::NOT_WHILE_MOVING)?;
        let b = s.book().ok_or(words::NOT_WHILE_MOVING)?;
        let to = b.records.as_ref().ok_or(words::NOT_WHILE_MOVING)?;
        let line = Line {
            mac: b.id.clone(),
            kind: Kind::GaveUp,
            id: c.id,
            other: Peer {
                id: to.id.clone(),
                name: to.name.clone(),
                host: to.host.clone(),
            },
            copy: Some(c.copy),
            sha256: None,
            macs: None,
            archive: None,
        };
        let id = line.id.clone();
        let done = i.step(s, line);
        // The line counts, also if something after it went wrong.
        if !s.moves.of(&id).is_some_and(|l| l.kind == Kind::GaveUp) {
            return done.map_err(|e| e.to_string());
        }
        s.steps.comes = None;
        s.steps.lost = None;
        // The line alone ends the promise. If this is not saved, the old one binds nobody.
        let _ = s.keep(i, |b| b.no_promise());
        i.settle(s);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::keep::{Promised, Role};
    use super::super::moves;
    use super::super::tests::{moved, quiet_link};
    use super::*;

    fn copy(id: &str) -> Copy {
        Copy {
            id: id.repeat(32),
            copy: "0c".repeat(16),
        }
    }

    /// A Mac that is joined, and that a copy which decides has been offered to.
    fn coming(home: &std::path::Path) -> Link {
        let link = moved(home, &["joined"]);
        link.0.lock().steps.comes = Some(copy("d"));
        link
    }

    fn silent(link: &Link) {
        let mut s = link.0.lock();
        s.steps.heard = super::super::now().saturating_sub(SILENT);
    }

    fn promises(link: &Link) {
        let mut s = link.0.lock();
        let other = s.book().unwrap().records.as_ref().unwrap().id.clone();
        let p = Promised {
            id: "d".repeat(32),
            copy: "0c".repeat(16),
            other,
        };
        s.keep(&link.0, |b| b.set_promised(&p)).unwrap();
    }

    fn last_kind(link: &Link) -> Option<Kind> {
        link.0.lock().moves.of(&"d".repeat(32)).map(|l| l.kind)
    }

    #[test]
    fn new_gives_up_only_after_ten_minutes_of_silence_or_when_the_copy_is_lost_for_good() {
        let dir = tempfile::tempdir().unwrap();
        let link = coming(dir.path());
        assert!(!link.can_give_up(), "the app has just begun");
        assert!(link.give_up().is_err());
        assert!(link.leave().is_err(), "a move is open");
        assert_eq!(last_kind(&link), None);
        link.0.lock().steps.lost = Some(copy("e"));
        assert!(!link.can_give_up(), "that is another copy");
        link.0.lock().steps.lost = Some(copy("d"));
        assert!(link.can_give_up());
        link.0.lock().steps.lost = None;
        silent(&link);
        link.give_up().unwrap();
        assert_eq!(last_kind(&link), Some(Kind::GaveUp));
        assert!(link.give_up().is_err(), "once");
        link.leave().unwrap();
        assert_eq!(link.0.lock().role(), Role::Records);
        link.shut_down();
    }

    /// After its yes only the file knows it.
    #[test]
    fn a_promise_keeps_new_here_after_a_start_until_it_gives_up() {
        let dir = tempfile::tempdir().unwrap();
        let link = coming(dir.path());
        promises(&link);
        link.shut_down();
        let link = quiet_link(dir.path());
        assert!(link.leave().is_err());
        assert!(!link.can_give_up());
        silent(&link);
        link.give_up().unwrap();
        assert!(!text(dir.path()).contains("promised"));
        link.shut_down();
        let link = quiet_link(dir.path());
        link.leave().unwrap();
        // Old still has to hear it, although this Mac has left.
        let s = link.0.lock();
        assert_eq!(s.moves.to_tell(s.book().unwrap()).len(), 1);
        drop(s);
        link.shut_down();
    }

    fn text(home: &std::path::Path) -> String {
        std::fs::read_to_string(keep::file(home)).unwrap()
    }

    #[test]
    fn nobody_gives_up_what_is_not_on_its_way_or_is_taken_already() {
        for kinds in [
            &["joined"][..],
            &["takes"],
            &["gives", "given"],
            &["undone"],
        ] {
            let dir = tempfile::tempdir().unwrap();
            let link = moved(dir.path(), kinds);
            silent(&link);
            assert!(link.give_up().is_err(), "{kinds:?}");
            link.shut_down();
        }
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["takes"]);
        let id = link.0.lock().moves.last().unwrap().id.clone();
        link.0.lock().steps.comes = Some(Copy {
            id,
            copy: "0c".repeat(16),
        });
        silent(&link);
        assert!(link.give_up().is_err(), "from the line on it goes on");
        link.shut_down();
    }

    /// The line is written, and what comes after it is not.
    #[test]
    fn a_line_that_may_not_be_there_holds_everything_until_it_is_known() {
        let dir = tempfile::tempdir().unwrap();
        let link = coming(dir.path());
        silent(&link);
        keep::fails::ONLY.set(Some(1));
        assert!(link.give_up().is_err());
        assert_eq!(last_kind(&link), None, "nothing was written");
        assert!(link.0.lock().steps.unsure.is_none());
        assert!(link.leave().is_err());
        // After the rename nobody knows whether it stays.
        keep::fails::NEXT.set(true);
        assert!(link.give_up().is_err());
        assert!(link.0.lock().steps.unsure.is_some());
        assert!(link.leave().is_err());
        assert!(!link.can_give_up(), "not twice");
        let mut s = link.0.lock();
        assert!(link.0.make_sure(&mut s));
        assert!(s.steps.unsure.is_none());
        drop(s);
        assert_eq!(last_kind(&link), Some(Kind::GaveUp));
        assert!(moves::is_there(dir.path()).unwrap());
        link.shut_down();
    }

    #[test]
    fn a_mac_json_that_did_not_follow_does_so_a_second_later() {
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["gives"]);
        let mut s = link.0.lock();
        let mut line = s.moves.last().unwrap().clone();
        line.kind = Kind::Given;
        keep::fails::ONLY.set(Some(2));
        assert!(link.0.step(&mut s, line).is_err());
        assert_eq!(s.moves.last().unwrap().kind, Kind::Given);
        assert!(!text(dir.path()).contains("\"given\""));
        assert!(link.0.make_sure(&mut s));
        assert!(text(dir.path()).contains("\"given\""));
        drop(s);
        link.shut_down();
    }
}
