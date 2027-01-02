//! Old's half of a move: it copies the records, gives them away, or goes back. See `steps`.
//!
//! **One hold from the copy to the line `given`**: no tool runs and no command, so what New has checked is what Old gives. A stop anywhere before
//! that line leads back, and after it only on.

use super::keep::Mac;
use super::moves::{new_id, Kind, Line, Peer};
use super::steps::{Giving, Mover};
use super::streams::News;
use super::taking::is_as_listed as is_whole;
use super::{words, Inner, Mode, State};
use crate::fetching::{List, Stop};
use crate::move_lines::{Answer, Given, Line as Said, Other, What, Whole};
use crate::moving::{self, Copied, Sent};
use crate::old_records::{self as old, MadeOn, Moved, Place};
use crate::update::lock::Alone;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long New may take to say that it still has the copy. It hashes all of it.
const YES: Duration = Duration::from_secs(60);
/// Without a sign of New for so long, Old goes back. Its tools are down all the time.
const SILENT: Duration = Duration::from_secs(300);

/// How far Old is before the line `given`. In memory only: a stop leads back.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) enum Phase {
    /// New is asked to listen. Nothing is held yet.
    #[default]
    Opening,
    /// The tools are asked, or the copy is being made.
    Copying,
    /// New may fetch it.
    Offered,
    /// New has found nothing wrong with it, and neither has Old.
    Agreed,
    /// The folders are in the archive. New is asked whether it still has the copy.
    Asking,
    /// It has.
    Yes,
    /// Why it goes back.
    Ends(String),
}

/// Where Old keeps the copies that it sends.
fn outgoing(home: &Path) -> PathBuf {
    home.join("outgoing")
}

pub(super) fn copy_at(home: &Path, copy: &str) -> PathBuf {
    outgoing(home).join(copy)
}

pub(super) fn list_at(home: &Path, copy: &str) -> PathBuf {
    copy_at(home, copy).join("list.json")
}

impl State {
    /// Old's move, if it is still this one.
    fn giving(&mut self, id: &str) -> Option<&mut Giving> {
        self.steps.gives.as_mut().filter(|g| g.id == id)
    }

    pub(super) fn phase(&mut self, id: &str, to: Phase) {
        if let Some(g) = self.giving(id) {
            // The first reason counts, and nothing goes on after it.
            if !matches!(g.phase, Phase::Ends(_)) {
                g.phase = to;
            }
        }
    }

    /// Before the first line, nobody is on New's side yet: whatever the user does here ends the move.
    fn still_gives(&self, to: &str) -> Result<Mac, String> {
        let b = self.book().ok_or(words::MOVE_NO_LIST)?;
        let mac = b.macs.iter().find(|m| m.id == to);
        mac.cloned().ok_or_else(|| words::MOVE_NO_LIST.into())
    }

    /// The line `gives`, if New is still on the list and will be able to read what Old says after it.
    pub(super) fn first_line(
        &self,
        to: &str,
        (id, copy): (&str, &str),
        sha256: &str,
        archive: String,
    ) -> Result<Line, String> {
        let other = self.still_gives(to)?;
        let b = self.book().ok_or(words::MOVE_NO_LIST)?;
        let given = Given {
            copy: copy.into(),
            macs: b.macs.clone(),
        };
        if !given.arrives(id) {
            return Err(words::MOVE_LIST_TOO_LONG.into());
        }
        Ok(Line {
            mac: b.id.clone(),
            kind: Kind::Gives,
            id: id.into(),
            other: Peer {
                id: other.id,
                name: other.name,
                host: self.steps.host.clone().unwrap_or_default(),
            },
            copy: Some(given.copy),
            sha256: Some(sha256.into()),
            macs: Some(given.macs),
            archive: Some(archive),
            fits: false,
        })
    }
}

impl State {
    /// For the user, after a move that did not go on. **"This Mac uses them as before" only once it does**: until then whoever goes on with it
    /// says it again, whenever that has come further.
    pub(super) fn says_how_it_ended(&mut self) {
        let Some(why) = self.steps.went_wrong.clone() else {
            return;
        };
        let last = self.moves.last().map(|l| l.kind);
        let wait = [words::MOVE_UNSURE, words::MOVE_NOT_BACK].map(|w| format!("{w}."));
        let [unsure, not_back] = wait.clone();
        self.wrong = match last {
            _ if self.steps.unsure.is_some() => Some(unsure),
            Some(Kind::Gives) => Some(not_back),
            // It goes on after all.
            Some(Kind::Given | Kind::Done) => {
                self.steps.went_wrong = None;
                self.wrong.take().filter(|w| !wait.contains(w))
            }
            // The line is there, and `mac.json` does not say it yet.
            _ if self.is_joined() => Some(not_back),
            _ => {
                self.steps.went_wrong = None;
                Some(words::move_ended(&why))
            }
        };
    }

    /// The line `gives`, if Old may go back from it now. **As long as it is not known whether `given` is there, it counts as there**: New can hear
    /// it a moment later.
    fn goes_back(&self) -> Result<Option<Line>, String> {
        if self.steps.unsure.is_some() {
            return Err(words::MOVE_UNSURE.into());
        }
        let last = self.moves.last();
        Ok(last.filter(|l| l.kind == Kind::Gives).cloned())
    }

    /// The same once more, after something that takes its time.
    fn still_goes_back(&self, from: &Line) -> Result<(), String> {
        match self.goes_back()? {
            Some(l) if l.id == from.id => Ok(()),
            _ => Err(words::MOVE_NOT_NOW.into()),
        }
    }
}

impl Mover {
    /// Begins to give this Mac's records to `to`, which is on its list. Returns at once.
    ///
    /// **Nothing that a user, a command or an agent can reach calls this.** Before anything may, both questions to the user have to be there: the
    /// one that begins a move, and the one before a Mac is taken off the list that has not heard the end of it, which the menu can do already.
    /// And there has to be a way out of a lost `moves.json`: see part 11 of docs/mac-agreement.md.
    pub fn give_to(self: &Arc<Self>, to: &str) -> Result<(), String> {
        let i = self.inner()?;
        let mut s = i.lock();
        let s = &mut *s;
        if let Some(why) = s.in_the_way() {
            return Err(why.into());
        }
        let has = matches!(&s.mode, Mode::Known(b, _) if b.role == super::Role::Records);
        if !has || s.joining.is_some() || i.quits.load(SeqCst) {
            return Err(words::MOVE_NOT_NOW.into());
        }
        s.still_gives(to)?;
        let id = new_id();
        s.steps.gives = Some(Giving {
            id: id.clone(),
            to: to.into(),
            copy: None,
            phase: Phase::Opening,
        });
        s.steps.host = None;
        s.steps.why = None;
        (s.steps.offered, s.steps.offers, s.steps.ended) = (None, 0, false);
        s.steps.heard = super::now();
        s.stop_letting();
        i.settle(s);
        let (m, link, to) = (self.clone(), i.clone(), to.to_owned());
        std::thread::spawn(move || m.gives(&link, &id, &to));
        Ok(())
    }

    fn gives(self: &Arc<Self>, i: &Arc<Inner>, id: &str, to: &str) {
        // Whoever still deletes the copies of an earlier move would take this one, too.
        let one = self.working.lock().unwrap();
        let done = self.give(i, id, to);
        drop(one);
        let mut s = i.lock();
        s.steps.gives = None;
        if let Err(why) = &done {
            crate::tell!("millryte: the records stay on this Mac: {why}");
            s.steps.went_wrong = Some(why.clone());
            s.says_how_it_ended();
        }
        i.settle(&mut s);
        drop(s);
        // Whatever became of it: the calls were closed for it.
        i.news(News::Role);
        i.news(News::Records);
        self.again(to);
        // If it could not go back all the way, this goes on with it.
        self.starts();
    }

    fn give(&self, i: &Arc<Inner>, id: &str, to: &str) -> Result<(), String> {
        let hands = &*self.hands;
        self.again(to);
        let until = Some(Instant::now() + super::steps::OPENS);
        let opened = self.wait(i, id, until, &|p| *p == Phase::Copying);
        // What New has said last, if it never said yes.
        let said = i.lock().steps.why.take();
        opened.map_err(|why| said.unwrap_or(why))?;
        // From the running tools. During the hold there is none, and what they say then would be nobody's.
        let says = hands.says()?;
        if let Some(calls) = &i.with.calls {
            calls.before_joining()?;
        }
        let mut given = false;
        let held = hands.held(&mut |lock| {
            let done = self.under_hold(i, (id, to), &says, lock);
            // An error can also come after the line: then it goes on, and not back.
            given = i.lock().moves.of(id).is_some_and(|l| l.kind == Kind::Given);
            match done {
                Err(why) if !given => {
                    // Whoever goes on with it does it again.
                    if let Err(e) = self.back(i, lock) {
                        crate::tell!("millryte: the records are not back yet: {e}");
                    }
                    Err(why)
                }
                _ => Ok(()),
            }
        });
        match given {
            true => Ok(()),
            false => held.and_then(|()| Err(words::MOVE_NOT_NOW.into())),
        }
    }

    fn under_hold(
        &self,
        i: &Arc<Inner>,
        (id, to): (&str, &str),
        says: &[(String, crate::update::trial::Says)],
        lock: &Alone,
    ) -> Result<(), String> {
        let (home, hands) = (&i.with.home, &*self.hands);
        let places = hands.places()?;
        let stores: Vec<_> = places.iter().map(Place::store).collect();
        let quiet = hands.quiet(lock, &stores)?;
        super::moves::has_room(home).map_err(|e| e.to_string())?;
        let copy = new_id();
        let at = copy_at(home, &copy);
        let text = |e: std::io::Error| e.to_string();
        crate::update::store::folder(&outgoing(home)).map_err(text)?;
        let copied = moving::copy(home, &places, &at, &quiet, &|_| {})?;
        let calls = moving::copy_calls(home, &at)?;
        let sent = Sent {
            id: id.into(),
            copy: copy.clone(),
            records: copied.iter().map(|c| c.records.clone()).collect(),
            calls,
            says: says.to_vec(),
        };
        let tools: Vec<&str> = places.iter().map(|p| p.tool.as_str()).collect();
        let list = Arc::new(List::new(sent, &tools)?);
        let sha256 = list.sha256().map_err(text)?;
        super::keep::write(&list_at(home, &copy), list.text()).map_err(text)?;
        crate::kill_here("move", "copied", || {});
        self.remember(&list);
        {
            let mut s = i.lock();
            if let Some(g) = s.giving(id) {
                g.copy = Some(copy.clone());
            }
            s.steps.heard = super::now();
            s.phase(id, Phase::Offered);
        }
        self.again(to);
        self.wait(i, id, None, &|p| *p == Phase::Agreed)?;

        let name = old::prepare(home, &places, Some(crate::version()), &quiet)?;
        let archive = old::folder(home, &name)?;
        {
            let mut s = i.lock();
            let s = &mut *s;
            // Under the same lock as the line: the user can have taken New off the list, or changed it, until now.
            let line = s.first_line(to, (id, &copy), &sha256, name)?;
            let mark = Moved {
                mac: line.mac.clone(),
                id: id.into(),
                to: line.other.name.clone(),
                made_on: super::keep::made_on(&line.mac).map(MadeOn),
            };
            i.line(s, line).map_err(text)?;
            crate::kill_here("move", "gives", || {});
            let calls = at.join(moving::CALLS).join("calls.db");
            old::mark(&archive, &list_at(home, &copy), &calls, mark).map_err(text)?;
            crate::kill_here("move", "marked", || {});
            // Nobody may come in by a question that is still on the screen.
            s.stop_letting();
            s.asking.clear();
            i.follow(s).map_err(text)?;
            i.settle(s);
        }
        crate::kill_here("move", "joined", || {});

        let quiet = hands.quiet(lock, &old::stores(&places, &archive))?;
        old::put_aside(home, &places, &archive, &quiet)?;
        crate::kill_here("move", "aside", || {});
        unchanged(&copied, &places, &archive)?;
        i.lock().phase(id, Phase::Asking);
        self.again(to);
        self.wait(i, id, Some(Instant::now() + YES), &|p| *p == Phase::Yes)?;

        let mut s = i.lock();
        let s = &mut *s;
        let gives = s.moves.of(id).cloned();
        let gives = gives.ok_or(words::MOVE_NOT_NOW)?;
        let given = Line {
            kind: Kind::Given,
            archive: None,
            ..gives
        };
        i.line(s, given).map_err(text)?;
        crate::kill_here("move", "given", || {});
        // If this fails, the line counts all the same, and `given` is not said before the file has followed.
        i.follow(s).map_err(text)
    }

    /// Until New has said what is waited for. It ends at once with the app, and when the move is given up here.
    fn wait(
        &self,
        i: &Inner,
        id: &str,
        until: Option<Instant>,
        is: &dyn Fn(&Phase) -> bool,
    ) -> Result<(), String> {
        loop {
            {
                let mut s = i.lock();
                let silent = super::now().saturating_sub(s.steps.heard) > SILENT;
                match s.giving(id).map(|g| g.phase.clone()) {
                    Some(p) if is(&p) => return Ok(()),
                    Some(Phase::Ends(why)) => return Err(why),
                    None => return Err(words::MOVE_NOT_NOW.into()),
                    Some(_) => {}
                }
                if i.quits.load(SeqCst) {
                    return Err("Millryte is ending".into());
                }
                if silent || until.is_some_and(|u| Instant::now() >= u) {
                    return Err(words::MOVE_NO_ANSWER.into());
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Everything as it was, from wherever a stop has left it. **Never after the line `given`, nor while nobody knows whether it is there.** The folders first, and the line last: until then the
    /// next start does the same again.
    pub(super) fn back(&self, i: &Arc<Inner>, lock: &Alone) -> Result<(), String> {
        let (home, hands) = (&i.with.home, &*self.hands);
        let gives = i.lock().goes_back()?;
        if let Some(gives) = gives {
            let places = hands.places()?;
            let name = gives.archive.clone().unwrap_or_default();
            let archive = old::folder(home, &name)?;
            let mut fits = false;
            // Without the folder nothing was moved: it is there before the line, and it is never deleted before `undone`.
            if old::there(&archive).map_err(|e| e.to_string())?.is_some() {
                let quiet = hands.quiet(lock, &old::stores(&places, &archive))?;
                // Before anything is moved: afterwards a tool could use them. **It never keeps the records away**, whatever comes of it.
                fits = self
                    .is_as_sent(i, &gives, &places, &archive)
                    .unwrap_or_else(|e| {
                        crate::tell!("millryte: the records that come back could not be compared with the copy: {e}");
                        false
                    });
                i.lock().still_goes_back(&gives)?;
                old::put_back(&places, &archive, &quiet)?;
                crate::kill_here("move", "back", || {});
                // What calls have said goes before the line, so that a stop leaves none of it. **A file that cannot be deleted keeps nobody
                // from the records**: they come back all the same, and it is tried again, also by the next start.
                if let Err(e) = old::unmark(&archive) {
                    crate::tell!("millryte: what a move needed stays in the archive: {e}");
                }
            }
            let undone = Line {
                kind: Kind::Undone,
                copy: None,
                sha256: None,
                macs: None,
                archive: None,
                fits,
                ..gives.clone()
            };
            if !fits {
                crate::tell!("millryte: the records are back, and they are not known to be those of the copy that was sent");
            }
            let mut s = i.lock();
            let s = &mut *s;
            s.still_goes_back(&gives)?;
            i.line(s, undone).map_err(|e| e.to_string())?;
            crate::kill_here("move", "undone", || {});
            i.follow(s).map_err(|e| e.to_string())?;
            i.settle(s);
        }
        self.clear(i);
        Ok(())
    }

    /// Whether the records here are still those of the copy, wherever a stop has left each folder. Without the list nobody knows.
    fn is_as_sent(
        &self,
        i: &Inner,
        gives: &Line,
        places: &[Place],
        archive: &Path,
    ) -> Result<bool, String> {
        let home = &i.with.home;
        let (copy, sha256) = (gives.copy.as_deref(), gives.sha256.as_deref());
        let (copy, sha256) = (copy.unwrap_or_default(), sha256.unwrap_or_default());
        let tools = self.tool_names(i);
        // The one in the archive goes before the line `undone`, and the other one after it.
        let at = [old::list_of(archive), list_at(home, copy)];
        let read = |at: &PathBuf| List::read(at, (&gives.id, copy), sha256, &tools).ok();
        let list = at.iter().find_map(read).ok_or("the list is gone")?;
        let out = outgoing(home);
        crate::update::store::folder(&out).map_err(|e| e.to_string())?;
        let now = old::now_in(places, archive)?;
        moving::is_still(&now, list.sent(), &out.join("compared"))
    }

    /// The copies that nobody needs any more. **Last of all**, so a start that finds one does the rest again.
    ///
    /// **One is kept if the records that came back are not known to be the same**: it can be the only good set on this Mac. It goes to a folder of
    /// its own, where nothing deletes it, so it stays also when no line names it any more. Only what calls have said goes from it, because this
    /// Mac has that itself.
    pub(super) fn clear(&self, i: &Inner) {
        let unlike: Vec<_> = {
            let s = i.lock();
            let last = s.moves.last().map(|l| l.kind);
            if matches!(last, Some(Kind::Gives | Kind::Given)) {
                return;
            }
            let all = s.moves.unlike();
            all.into_iter().map(str::to_owned).collect()
        };
        let home = &i.with.home;
        let all = || -> std::io::Result<()> {
            for copy in &unlike {
                let at = copy_at(home, copy);
                if at.is_dir() {
                    let kept = home.join("kept-copies");
                    old::remove(&at.join(moving::CALLS))?;
                    crate::update::store::folder(&kept)?;
                    std::fs::rename(&at, kept.join(copy))?;
                    std::fs::File::open(&kept)?.sync_all()?;
                }
            }
            // Not after an error above: the copy is still in there.
            old::remove(&outgoing(home))
        };
        if let Err(e) = all() {
            crate::tell!("millryte: the copy that was sent stays: {e}");
        }
    }

    /// New has the records and has said so: the line, then the answers of calls out of the archive, then the copy.
    pub(super) fn done(&self, i: &Arc<Inner>, id: &str) -> Result<(), String> {
        let mut s = i.lock();
        let s = &mut *s;
        let Some(given) = s.moves.last().filter(|l| l.id == id).cloned() else {
            return Ok(());
        };
        if given.kind == Kind::Given {
            let done = Line {
                kind: Kind::Done,
                copy: None,
                sha256: None,
                macs: None,
                archive: None,
                ..given
            };
            i.line(s, done).map_err(|e| e.to_string())?;
            crate::kill_here("move", "done", || {});
            i.follow(s).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Whether the copy that was given is there for New. If it is not, it is made again from the archive, under the same name. `false`: it is not
    /// the one that was given, and never will be. **The archive is only read.**
    pub(super) fn has_copy(&self, i: &Inner, l: &Line) -> Result<bool, String> {
        let home = &i.with.home;
        let (copy, sha256) = (l.copy.as_deref(), l.sha256.as_deref());
        let (copy, sha256) = (copy.unwrap_or_default(), sha256.unwrap_or_default());
        let at = copy_at(home, copy);
        let tools = self.tool_names(i);
        let text = |e: std::io::Error| e.to_string();
        if let Ok(list) = List::read(&list_at(home, copy), (&l.id, copy), sha256, &tools) {
            if is_whole(&at, &list)? {
                return Ok(true);
            }
        }
        let name = i.lock().moves.archive_of(&l.id).map(str::to_owned);
        let archive = old::folder(home, &name.unwrap_or_default())?;
        let list = match List::read(&old::list_of(&archive), (&l.id, copy), sha256, &tools) {
            Ok(list) => list,
            Err(Stop::Refused { .. }) => return Ok(false),
            Err(e) => return Err(format!("{e:?}")),
        };
        crate::update::store::folder(&outgoing(home)).map_err(text)?;
        let places = self.hands.places()?;
        // An archive that lacks something makes another copy, or none, and never the right one.
        for p in &places {
            if old::there(&archive.join(&p.tool)).map_err(text)?.is_none() {
                return Ok(false);
            }
        }
        let calls = old::calls_of(&archive);
        if old::there(&calls).map_err(text)?.is_none() {
            return Ok(false);
        }
        moving::copy_again(&places, &archive, &calls, &at)?;
        if !is_whole(&at, &list)? {
            return Ok(false);
        }
        super::keep::write(&list_at(home, copy), list.text()).map_err(text)?;
        self.remember(&Arc::new(list));
        Ok(true)
    }

    /// Asks New whether it still has the copy. Not with the lock held: New hashes all of it.
    pub(super) fn still(
        &self,
        i: &Inner,
        (id, copy): (&str, &str),
        sha256: &str,
        other: &dyn Other,
    ) {
        let asks = What::Still(Whole {
            copy: copy.into(),
            sha256: sha256.into(),
        });
        let line = Said {
            id: id.into(),
            what: asks,
        };
        let heard = other.ask(&line, YES);
        let mut s = i.lock();
        match heard {
            Some(Answer::Still(true)) => {
                // Only for this question: the minute can be over, and the move on its way back.
                if s.giving(id).is_some_and(|g| g.phase == Phase::Asking) {
                    s.phase(id, Phase::Yes);
                }
            }
            Some(Answer::Still(false)) => {
                s.phase(id, Phase::Ends(words::MOVE_NO_COPY.into()));
            }
            // It can be asked again, until the minute is over.
            _ => {}
        }
    }
}

/// Whether what went into the archive is what was copied. All four places have to have the placeholder: a program can have made a new store in
/// one that was not exchanged yet.
fn unchanged(copied: &[Copied], places: &[Place], archive: &Path) -> Result<(), String> {
    let about = old::about(archive)?;
    if !old::is_finished(&about, places, archive) {
        return Err(words::MOVE_CHANGED.into());
    }
    for c in copied {
        let p = places.iter().find(|p| p.tool == c.records.tool);
        let p = p.ok_or(words::MOVE_CHANGED)?;
        let store = archive.join(&p.tool).join(&p.store);
        match moving::written_since(c, &store) {
            Ok(false) => {}
            Ok(true) => return Err(words::MOVE_CHANGED.into()),
            Err(e) => return Err(format!("{}: {e}", p.title)),
        }
    }
    Ok(())
}
