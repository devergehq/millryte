//! The steps by which the records move from one Mac to another (DEV-2006, part 11 of docs/mac-agreement.md). "Old" gives them, "New" gets them.
//!
//! **Every step is a line of `moves.json` first, and then what follows from it**: `mac.json`, the folders, and what the other Mac hears. Here is
//! the one way to write such a line, what is so and not on the disk yet, and how a user ends a move that cannot go on.

use super::giving::{self, Phase};
use super::moves::{Kind, Line, NotAdded, Peer};
use super::streams::News;
use super::wire::{self, why};
use super::{keep, moves, taking, words, Handle, Inner, Link, Mode, Role, State};
use crate::across::check::{Code, Refused};
use crate::fetching::{List, Stop};
use crate::move_lines::{
    self as said, Again, Answer, At, Came, Given, May, Next, Other, Standing, Steps, Todo, Tried,
    What, Word,
};
use crate::moving::Sent;
use crate::old_records::{self as old, Place};
use crate::update::lock::Alone;
use crate::update::look::Quiet;
use crate::update::trial::Says;
use std::path::PathBuf;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex, OnceLock};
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
    /// When the other Mac was last heard, or when the app began.
    pub heard: Duration,
    /// What New is called on the network, once it has said so.
    pub host: Option<String>,
    /// New: the parts of the copy that have to be fetched again, after the line `takes`.
    pub missing: Vec<String>,
    /// New: the copy in `comes` is checked, and Old knows it.
    pub checked: bool,
    /// Old: when New has taken the last offer or asked for a piece, and how many offers there were.
    pub offered: Option<Duration>,
    pub offers: u32,
    /// Old, after `given`: New has asked for something that is not in the copy any more, so it is made again.
    pub incomplete: bool,
    /// Old: New will never take the records, or can never get them. Nothing more is said.
    pub ended: bool,
    /// What the user has to know about a move that goes on.
    pub why: Option<String>,
    /// Old: why a move did not go on, until the user has heard how it ended.
    pub went_wrong: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Giving {
    pub id: String,
    pub to: String,
    pub copy: Option<String>,
    pub phase: Phase,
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
            host: None,
            missing: vec![],
            checked: false,
            offered: None,
            offers: 0,
            incomplete: false,
            ended: false,
            why: None,
            went_wrong: None,
        }
    }

    pub fn says_why(&mut self, why: Option<String>) {
        self.why = why;
    }

    /// Beside what the lines say: see `State::in_the_way`.
    pub fn is_open(&self) -> bool {
        self.gives.is_some() || self.comes.is_some() || self.unsure.is_some()
    }
}

impl Inner {
    /// **The one way to write a line of a move.** Under the lock on the state. After it comes `follow`, and nothing is said before that.
    ///
    /// After an error nothing was written and all is as before, unless `Now::unsure` is set: then it is written again every second, and until
    /// it is known this Mac says only that it cannot tell.
    pub(super) fn line(self: &Arc<Self>, s: &mut State, line: Line) -> std::io::Result<()> {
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
        Ok(())
    }

    /// `mac.json` after the last line. An error leaves the line: it counts, and the file follows a second later or at the next start.
    pub(super) fn follow(self: &Arc<Self>, s: &mut State) -> std::io::Result<()> {
        let new = match &s.mode {
            Mode::Known(b, _) => s.moves.follows(b),
            _ => return Err(keep::bad("this Mac's settings cannot be used")),
        };
        new.map_or(Ok(()), |new| self.becomes(s, new))
    }

    /// Writes `mac.json` for a step of a move. **If the role is another one after it, everybody hears of that, whenever it was that the file could
    /// be written**: the tools, and whoever answers calls.
    pub(super) fn becomes(self: &Arc<Self>, s: &mut State, new: keep::Book) -> std::io::Result<()> {
        self.on_disk(s, || {
            // The other Mac hears of it next.
            keep::writing().save_surely(&self.with.home, &new)
        })?;
        let Mode::Known(b, _) = &mut s.mode else {
            return Err(keep::bad("this Mac's settings cannot be used"));
        };
        let role = new.role;
        let changed = b.role != role;
        **b = new;
        if changed {
            if let Some(c) = s.up.take() {
                // New: the other Mac stays on the list. See `why::MOVED`.
                let takes = s.moves.last().is_some_and(|l| l.kind == Kind::Takes);
                let why = if takes { why::MOVED } else { why::DONE };
                c.close(wire::code(why), b"");
            }
            s.joined_by = None;
            s.old = None;
            self.roles.fetch_add(1, SeqCst);
            self.news(News::Role);
            if role == Role::Records {
                self.news(News::Records);
            }
        }
        Ok(())
    }

    /// Every second: a line that may not be there, and a `mac.json` that did not follow. True if it is known now what the files say.
    pub(super) fn make_sure(self: &Arc<Self>, s: &mut State) -> bool {
        if let Some(line) = s.steps.unsure.clone() {
            let (home, known) = (&self.with.home, s.moves.clone());
            match self.on_disk(s, || keep::writing().make_sure(home, &known, &line)) {
                Ok(Some(now)) => {
                    s.moves = now;
                    // What came after the line when it was written, and was left out: the copy does not come any more.
                    let ends = |c: &Copy| {
                        let l = s.moves.of(&c.id);
                        l.is_some_and(|l| matches!(l.kind, Kind::Takes | Kind::GaveUp))
                    };
                    if s.steps.comes.as_ref().is_some_and(ends) {
                        (s.steps.comes, s.steps.lost) = (None, None);
                    }
                }
                Ok(None) => {}
                Err(_) => return false,
            }
            s.steps.unsure = None;
        }
        // One in `takes` needs its folders in their places first: that is `Mover::finish`, and `follow` leaves the role to it.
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
    /// Whether the last move went back, and the records that came back are not known to be those of the copy. **Then the copy on New stays.** The
    /// menu of a move says so.
    pub fn came_back_unlike_the_copy(&self) -> bool {
        let s = self.0.lock();
        let last = s.moves.last();
        last.is_some_and(|l| l.kind == Kind::Undone && !l.fits)
    }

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
            fits: false,
        };
        let id = line.id.clone();
        let done = i.line(s, line);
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

// ---------------------------------------------------------------- the steps, for the link

/// What the steps need of this Mac's records and tools. `own` has the one of an app.
pub trait Hands: Send + Sync {
    /// Where the tools have their records.
    fn places(&self) -> Result<Vec<Place>, String>;
    /// What each tool says of its records, from the ones that run now.
    fn says(&self) -> Result<Vec<(String, Says)>, String>;
    /// Runs `f` while no tool runs and no command: see `role::held`. An error of `f` is passed on.
    fn held(&self, f: &mut dyn FnMut(&Alone) -> Result<(), String>) -> Result<(), String>;
    fn quiet<'a>(&self, lock: &'a Alone, stores: &[PathBuf]) -> Result<Quiet<'a>, String>;
    /// What became of the start of each tool since the records came, and whether it has what it had in `sent`. `None`: one of them is still being
    /// tried. **One that the user has stopped counts as tried**, and says so. It can take seconds.
    fn tried(&self, sent: Option<&Sent>) -> Option<Vec<Tried>>;
}

/// Where the records are, for the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Whereabouts {
    /// On this Mac.
    Here,
    /// On the Mac with this name.
    There(String),
    /// Between the two, or on the way back: nobody uses them now.
    Moving,
    /// The files do not say it.
    Unknown,
}

impl Link {
    /// Where the records are. **By the last line of `moves.json`, and not by `mac.json`**, which can still say `joined` after `undone` when it could
    /// not be written: the records are on this Mac then.
    pub fn whereabouts(&self) -> Whereabouts {
        self.0.lock().whereabouts()
    }
}

impl State {
    fn whereabouts(&self) -> Whereabouts {
        let s = self;
        let b = match &s.mode {
            Mode::Normal => return Whereabouts::Here,
            Mode::Known(b, _) => b,
            _ => return Whereabouts::Unknown,
        };
        if s.steps.unsure.is_some() {
            return Whereabouts::Unknown;
        }
        let to = || match (b.role, &b.records) {
            (Role::Records, _) => Whereabouts::Here,
            (_, Some(r)) => Whereabouts::There(r.name.clone()),
            _ => Whereabouts::Unknown,
        };
        match s.moves.last() {
            Some(l) => match l.kind {
                Kind::Undone | Kind::Records => Whereabouts::Here,
                Kind::Gives | Kind::Given => Whereabouts::Moving,
                Kind::Takes if s.moves.is_open(b) => Whereabouts::Moving,
                Kind::Takes => Whereabouts::Here,
                Kind::Done | Kind::Joined => Whereabouts::There(l.other.name.clone()),
                Kind::GaveUp => to(),
            },
            None => to(),
        }
    }
}

/// The steps of a move on this Mac, whichever of the two it is.
pub struct Mover {
    link: Handle,
    pub(super) hands: Box<dyn Hands>,
    again: OnceLock<Again>,
    /// The one that counts. It can be large, and is asked for with each piece of a file.
    list: Mutex<Option<Arc<List>>>,
    /// New: what became of the tools with the records that have come. Found out on a thread, because whoever answers another Mac cannot wait.
    tried: Mutex<Option<Vec<Tried>>>,
    /// Held by whoever moves folders or deletes copies. There is one at a time.
    pub(super) working: Mutex<()>,
    /// The files are written through since the start, so another Mac may hear what they say.
    sure: std::sync::atomic::AtomicBool,
    /// Something has come that what is left to do has waited for.
    pub(super) now: std::sync::atomic::AtomicBool,
}

/// Between two tries to finish what a stop or a fault has left.
const RETRY: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });
const ASKS: Duration = Duration::from_secs(30);
/// New listens, and Old tries to reach it. macOS can be asking the user meanwhile.
pub(super) const OPENS: Duration = Duration::from_secs(120);
/// New has asked for nothing for so long: the same copy is offered again if it does not know it.
const QUIET: Duration = Duration::from_secs(60);

impl Mover {
    pub fn new(link: &Handle, hands: Box<dyn Hands>) -> Arc<Mover> {
        Arc::new(Mover {
            link: link.clone(),
            hands,
            again: OnceLock::new(),
            list: Mutex::default(),
            tried: Mutex::default(),
            working: Mutex::default(),
            sure: false.into(),
            now: false.into(),
        })
    }

    pub(super) fn inner(&self) -> Result<Arc<Inner>, String> {
        self.link.inner().ok_or_else(|| "Millryte is ending".into())
    }

    pub(super) fn again(&self, mac: &str) {
        if let Some(again) = self.again.get() {
            again(mac);
        }
    }

    pub(super) fn remember(&self, list: &Arc<List>) {
        *self.list.lock().unwrap() = Some(list.clone());
    }

    pub(super) fn tool_names<'a>(&self, i: &'a Inner) -> Vec<&'a str> {
        let all = i.with.moving.iter().flat_map(|m| &m.tools);
        all.map(String::as_str).collect()
    }

    /// How this move stands here. **Whoever asks holds the lock on the state** until the answer is chosen or written.
    pub(super) fn standing(&self, i: &Inner, s: &State, id: &str, from: &str) -> Standing {
        let Mode::Known(b, _) = &s.mode else {
            return Standing::Unclear;
        };
        if s.steps.unsure.is_some() || !self.sure.load(SeqCst) {
            return Standing::Unclear;
        }
        let of = |other: &str, at| Standing::Of {
            other: other.into(),
            at,
        };
        let named = |l: &Line| b.line().ok().flatten() == Some(l.named());
        if let Some(l) = s.moves.of(id) {
            // Another move came after it, so what this one did here is long over.
            let later = s.moves.last().is_some_and(|last| last.id != l.id);
            let given = |l: &Line| Given {
                copy: l.copy.clone().unwrap_or_default(),
                macs: l.macs.clone().unwrap_or_default(),
            };
            let at = match l.kind {
                Kind::Gives => match s.steps.gives.as_ref().filter(|g| g.id == id) {
                    Some(g) if !matches!(g.phase, Phase::Ends(_)) => At::OldOpen {
                        copy: g.copy.clone(),
                    },
                    _ => At::OldUnsure,
                },
                Kind::Given if named(l) => At::OldGiven(given(l)),
                Kind::Given => At::OldUnsure,
                Kind::Done => {
                    let was = s.moves.given(id);
                    was.map_or(At::OldUnsure, |l| At::OldDone(given(l)))
                }
                Kind::Undone if b.role != Role::Records => At::OldUnsure,
                Kind::Undone => {
                    let other = l.other.id.clone();
                    let fits = l.fits;
                    return Standing::Undone { other, fits };
                }
                Kind::Takes if !later && s.moves.open_with(b).is_some() => At::NewTaking,
                Kind::Takes => {
                    let tried = self.tried.lock().unwrap().clone();
                    // After a start only the tools of the last move are tried.
                    let tried = tried.or_else(|| later.then(Vec::new));
                    let done = tried.map(|tools| said::Done {
                        tools,
                        macs: s.open.keys().cloned().collect(),
                    });
                    let listed = b.macs.iter().any(|m| m.id == l.other.id);
                    match done {
                        Some(_) if !listed && b.role == Role::Records => At::NewWithoutOld,
                        done => At::NewFinished { done },
                    }
                }
                Kind::GaveUp => At::NewGaveUp,
                Kind::Joined | Kind::Records => return Standing::Unclear,
            };
            return of(&l.other.id, at);
        }
        if let Some(g) = s.steps.gives.as_ref().filter(|g| g.id == id) {
            let copy = g.copy.clone();
            return of(&g.to, At::OldOpen { copy });
        }
        let Some(r) = b.records.as_ref().filter(|_| b.role == Role::Joined) else {
            return Standing::NoSuch;
        };
        if r.id != from {
            return of(&r.id, At::NewBusy { whole: None });
        }
        let Ok(whole) = taking::whole(&i.with.home, id, &self.tool_names(i)) else {
            return Standing::Unclear;
        };
        match s.is_free_for(id) {
            false => of(&r.id, At::NewBusy { whole }),
            true => {
                let aside = i.with.own.as_ref().and_then(|o| o.now());
                let own_aside = aside.is_some_and(|(_, done)| done);
                of(&r.id, At::NewJoined { whole, own_aside })
            }
        }
    }

    /// Whatever a stop or a fault has left to do here, again and again until nothing is.
    fn goes_on(self: &Arc<Self>) {
        if let Ok(i) = self.inner() {
            // Old has said it, and the copy was not deleted: a stop, or an error.
            let undone = i.lock().book().map(keep::Book::undone);
            for id in undone.unwrap_or_default() {
                self.forget_copies(&i, &id, true);
            }
        }
        loop {
            let Ok(i) = self.inner() else { return };
            if i.quits.load(SeqCst) {
                return;
            }
            // Before another Mac hears what they say: the last write can be lost with the power.
            let none = i.lock().moves.last().is_none();
            let writes = || keep::writing().once_more(&i.with.home).is_ok();
            let sure = none || self.sure.load(SeqCst) || writes();
            self.sure.store(sure, SeqCst);
            let mut over = sure && self.once(&i);
            {
                let mut s = i.lock();
                if s.steps.gives.is_none() && s.steps.went_wrong.is_some() {
                    s.says_how_it_ended();
                    i.settle(&mut s);
                    // `mac.json` follows a moment later, and then it is said again.
                    over &= s.steps.went_wrong.is_none();
                }
            }
            drop(i);
            if over {
                return;
            }
            let until = std::time::Instant::now() + RETRY;
            let mut unsure = false;
            while std::time::Instant::now() < until && !self.now.swap(false, SeqCst) {
                let Ok(i) = self.inner() else { return };
                if i.quits.load(SeqCst) {
                    return;
                }
                // At once when it is known, because nobody has the records until then.
                let was = std::mem::replace(&mut unsure, i.lock().steps.unsure.is_some());
                if was && !unsure {
                    break;
                }
                drop(i);
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    /// One try. True if there is no more to do.
    fn once(self: &Arc<Self>, i: &Arc<Inner>) -> bool {
        let Ok(_one) = self.working.try_lock() else {
            return false;
        };
        let last = {
            let s = i.lock();
            if s.steps.gives.is_some() {
                return true;
            }
            // Every second somebody looks whether the line is there. What follows from it is done here.
            if s.steps.unsure.is_some() {
                return false;
            }
            s.moves.last().cloned()
        };
        let Some(l) = last else {
            self.clear(i);
            return true;
        };
        match l.kind {
            Kind::Gives => {
                let done = self.hands.held(&mut |lock| self.back(i, lock));
                let over = done.is_ok();
                self.came_to(i, done);
                over
            }
            Kind::Takes => {
                let open = {
                    let s = i.lock();
                    s.book().is_some_and(|b| s.moves.is_open(b))
                };
                if !open {
                    return self.tries(i, &l);
                }
                let done = self.hands.held(&mut |lock| self.finish(i, lock));
                let over = done.is_ok();
                self.came_to(i, done);
                over && self.tries(i, &l)
            }
            Kind::Done => {
                // The role is the same as before the line, so nobody else says it: from here on this Mac is joined and no more, and what calls
                // have said here goes, too.
                i.news(News::Role);
                self.tidy(i, &l)
            }
            Kind::Undone => self.tidy(i, &l),
            Kind::Given => true,
            Kind::Joined | Kind::Records | Kind::GaveUp => {
                self.clear(i);
                true
            }
        }
    }

    /// New has the records. It waits for the tools, notes what became of them, and takes the copy away. False if the app ends before that.
    fn tries(&self, i: &Arc<Inner>, l: &Line) -> bool {
        let copy = l.copy.as_deref().unwrap_or_default();
        // It goes with the copy. Without it nobody knows the numbers any more, and they were compared before.
        let list = self.list_of(&l.id, copy);
        let tried = loop {
            if i.quits.load(SeqCst) {
                return false;
            }
            if let Some(tried) = self.hands.tried(list.as_ref().map(|l| l.sent())) {
                break tried;
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        let wrong = said_wrong(&tried);
        *self.tried.lock().unwrap() = Some(tried);
        i.lock().steps.says_why(wrong);
        self.forget_copy(i, copy);
        self.list.lock().unwrap().take();
        self.again(&l.other.id);
        true
    }

    /// What a move that is over leaves on Old: the answers of calls in the archive, and the copy that was sent.
    pub(super) fn tidy(&self, i: &Inner, last: &Line) -> bool {
        let archive = {
            let s = i.lock();
            s.moves.archive_of(&last.id).map(str::to_owned)
        };
        let archive = archive.and_then(|a| old::folder(&i.with.home, &a).ok());
        let done = archive.map_or(Ok(()), |a| match last.kind {
            Kind::Done => old::forget_answers(&a),
            _ => old::unmark(&a),
        });
        if let Err(e) = &done {
            crate::tell!("millryte: what a move needed stays in the archive: {e}");
            return false;
        }
        self.clear(i);
        true
    }

    fn how(&self, id: &str, other: &dyn Other) -> Option<Word> {
        let line = said::Line {
            id: id.into(),
            what: What::How,
        };
        match other.ask(&line, ASKS) {
            Some(Answer::How(word)) => Some(word),
            _ => None,
        }
    }

    fn heard_from(&self, i: &Inner) {
        i.lock().steps.heard = super::now();
    }

    /// Old, before the line `given`.
    fn gives_next(&self, i: &Arc<Inner>, g: &Giving, other: &dyn Other) -> Next {
        let id = &g.id;
        let (line, now) = (
            |what| said::Line {
                id: id.clone(),
                what,
            },
            super::now(),
        );
        match (&g.phase, &g.copy) {
            (Phase::Opening, _) => {
                let answer = other.ask(&line(What::Open), OPENS);
                let mut s = i.lock();
                match answer {
                    Some(Answer::Open { host }) => {
                        s.steps.heard = super::now();
                        s.steps.host = Some(host);
                        s.phase(id, Phase::Copying);
                    }
                    // Not yet: it has just started, or macOS is asking its user. It is asked again until the time is over.
                    Some(Answer::Refused { code, text }) if code == "unavailable" => {
                        s.steps.why = Some(text);
                    }
                    Some(Answer::Refused { text, .. }) => s.phase(id, Phase::Ends(text)),
                    _ => {}
                }
                Next::Nothing
            }
            (Phase::Offered, Some(copy)) => {
                let (since, offers) = {
                    let s = i.lock();
                    (s.steps.offered, s.steps.offers)
                };
                if since.is_some_and(|t| now.saturating_sub(t) < QUIET) {
                    return Next::Nothing;
                }
                if since.is_some() {
                    match self.how(id, other) {
                        Some(Word::Unknown) if offers < 2 => {}
                        // It says so as well while it checks the copy, and that can take minutes.
                        Some(Word::Unknown)
                            if since.is_some_and(|t| now.saturating_sub(t) < SILENT) =>
                        {
                            return Next::Nothing;
                        }
                        Some(Word::Unknown) => {
                            i.lock()
                                .phase(id, Phase::Ends(words::MOVE_NOT_CHECKED.into()));
                            return Next::Nothing;
                        }
                        Some(_) => {
                            self.heard_from(i);
                            return Next::Nothing;
                        }
                        None => return Next::Nothing,
                    }
                }
                Next::Offer {
                    id: id.clone(),
                    copy: copy.clone(),
                    trial: false,
                }
            }
            (Phase::Asking, Some(copy)) => {
                let sha256 = {
                    let s = i.lock();
                    s.moves.of(id).and_then(|l| l.sha256.clone())
                };
                self.still(i, (id, copy), &sha256.unwrap_or_default(), other);
                Next::Nothing
            }
            _ => Next::Nothing,
        }
    }

    /// Old, from the line `given` until New says that it has the records.
    fn given_next(self: &Arc<Self>, i: &Arc<Inner>, l: &Line, other: &dyn Other) -> Next {
        let copy = l.copy.clone().unwrap_or_default();
        let given = |i: &Inner| {
            let s = i.lock();
            matches!(
                self.standing(i, &s, &l.id, &l.other.id),
                Standing::Of {
                    at: At::OldGiven(_),
                    ..
                }
            ) && !s.steps.ended
        };
        if !given(i) {
            return Next::Nothing;
        }
        let ends = |why: &str| {
            let mut s = i.lock();
            s.steps.ended = true;
            s.steps.why = Some(why.into());
            Next::Nothing
        };
        if i.lock().steps.incomplete {
            match self.has_copy(i, l) {
                Ok(true) => i.lock().steps.incomplete = false,
                Ok(false) => return ends(words::MOVE_LOST),
                Err(e) => {
                    crate::tell!("millryte: the copy cannot be made again yet: {e}");
                    return Next::Nothing;
                }
            }
        }
        match self.how(&l.id, other) {
            Some(Word::Done(there)) => {
                i.lock().steps.why = said_wrong(&there.tools);
                if let Err(e) = self.done(i, &l.id) {
                    crate::tell!("millryte: the end of a move is not written yet: {e}");
                    // It can be there all the same, and is known a second later.
                    self.starts();
                    return Next::Nothing;
                }
                self.starts();
                return Next::Nothing;
            }
            Some(Word::GaveUp) => return ends(words::MOVE_GIVEN_UP),
            Some(Word::Taking) => return Next::Nothing,
            Some(_) => {}
            None => return Next::Nothing,
        }
        let line = said::Line {
            id: l.id.clone(),
            what: What::Given(Given {
                copy: copy.clone(),
                macs: l.macs.clone().unwrap_or_default(),
            }),
        };
        match other.ask(&line, taking::TAKES) {
            Some(Answer::Given(false)) => ends(words::MOVE_GIVEN_UP),
            Some(Answer::Refused { code, .. }) if code == "no_copy" => {
                // Without end from here on: nobody else can have the records.
                match self.has_copy(i, l) {
                    Ok(true) => Next::Offer {
                        id: l.id.clone(),
                        copy,
                        trial: false,
                    },
                    Ok(false) => ends(words::MOVE_LOST),
                    Err(e) => {
                        crate::tell!("millryte: the copy cannot be made again yet: {e}");
                        Next::Nothing
                    }
                }
            }
            _ => Next::Nothing,
        }
    }

    /// On a thread of its own, whatever is left to do.
    pub(super) fn starts(self: &Arc<Self>) {
        let m = self.clone();
        std::thread::spawn(move || m.goes_on());
    }

    /// New, joined to `mac`, with a copy on its way.
    fn comes_next(
        self: &Arc<Self>,
        i: &Arc<Inner>,
        c: &Copy,
        mac: &str,
        other: &dyn Other,
    ) -> Next {
        let (checked, offered) = {
            let s = i.lock();
            (s.steps.checked, s.steps.comes.as_ref() == Some(c))
        };
        match self.how(&c.id, other) {
            Some(Word::Over { undone }) => {
                {
                    let mut s = i.lock();
                    s.steps.checked = false;
                    // Old goes back only without `given`, so nothing holds this Mac any more, also after a start and with a copy that stays. If it
                    // cannot be written, Old is asked again.
                    let over = |b: &mut keep::Book| {
                        b.no_promise();
                        b.add_told(&c.id, keep::Said::Over, undone);
                    };
                    if s.keep(i, over).is_err() {
                        return Next::Nothing;
                    }
                    s.steps.comes = None;
                }
                crate::kill_here("move", "over", || {});
                self.forget_copies(i, &c.id, undone == Some(true));
                return Next::Nothing;
            }
            Some(Word::Given(g)) if checked => {
                // As if it had said the line itself. This Mac can have missed it.
                self.heard_from(i);
                let line = said::Line {
                    id: c.id.clone(),
                    what: What::Given(g.given),
                };
                self.heard(mac, &line);
                return Next::Nothing;
            }
            Some(_) => self.heard_from(i),
            None => return Next::Nothing,
        }
        // Without an offer only the promise is left. Old says `given`, hears that there is no copy, and offers it again.
        match checked || !offered {
            true => Next::Nothing,
            false => Next::Fetch {
                id: c.id.clone(),
                copy: c.copy.clone(),
                tools: None,
            },
        }
    }

    /// New has something to tell a Mac that nothing else connects it to, until that one has confirmed it.
    fn tells_next(&self, i: &Arc<Inner>, id: &str, other: &dyn Other) {
        let word = self.how(id, other);
        let undone = match word {
            Some(Word::Over { undone }) => undone,
            _ => None,
        };
        let mut guard = i.lock();
        let s = &mut *guard;
        let Some(said) = s.book().and_then(|b| s.moves.still_to_say(b, id)) else {
            return;
        };
        let confirmed = match (said, word) {
            (keep::Said::GaveUp, Some(Word::Over { .. })) => true,
            (keep::Said::Done, Some(Word::Given(g))) => g.done,
            _ => false,
        };
        if confirmed && self.was_told(i, s, id, said, undone) && undone == Some(true) {
            drop(guard);
            crate::kill_here("move", "over", || {});
            // Old uses its records again. In the copy is what calls have said there.
            self.forget_copies(i, id, true);
        }
    }

    /// False if it is not on the disk.
    fn was_told(
        &self,
        i: &Arc<Inner>,
        s: &mut State,
        id: &str,
        said: keep::Said,
        undone: Option<bool>,
    ) -> bool {
        let done = s.keep(i, |b| b.add_told(id, said, undone));
        if let Err(e) = &done {
            crate::tell!(
                "millryte: that the other Mac knows the end of a move is not saved yet: {e}"
            );
        }
        i.settle(s);
        done.is_ok()
    }
}

/// For the user, on both Macs. The records are there all the same.
fn said_wrong(tried: &[Tried]) -> Option<String> {
    let one = |t: &Tried| Some(format!("{}: {}", t.tool, t.wrong.as_ref()?));
    let all: Vec<_> = tried.iter().filter_map(one).collect();
    (!all.is_empty()).then(|| words::move_tried(&all.join(". ")))
}

impl Steps for MoverRef {
    fn begin(&self, again: Again) {
        let _ = self.0.again.set(again);
        if let Ok(i) = self.0.inner() {
            // The one of a move that is open: the promise says it, and before that only the disk.
            let all = taking::offered_here(&i.with.home);
            let mut s = i.lock();
            let over = |id: &str| s.book().is_some_and(|b| b.has_told(id, keep::Said::Over));
            let open =
                |c: &Copy| s.is_free_for(&c.id) && s.moves.of(&c.id).is_none() && !over(&c.id);
            let joined = s.is_joined();
            let c = all.into_iter().rfind(open);
            s.steps.comes = c.filter(|_| joined);
        }
        self.0.starts();
    }

    fn connected(&self, mac: &str, other: &dyn Other) -> Next {
        let m = &self.0;
        let Ok(i) = m.inner() else {
            return Next::Nothing;
        };
        let (gives, last, coming, to_tell, missing) = {
            let s = i.lock();
            let Some(b) = s.book() else {
                return Next::Nothing;
            };
            let coming = s.could_take().filter(|c| {
                let to = b.records.as_ref();
                s.is_joined() && to.is_some_and(|r| r.id == mac) && s.moves.of(&c.id).is_none()
            });
            let newest = s.moves.newest_with(mac).map(|l| l.id.clone());
            let to_tell = newest.filter(|id| s.moves.still_to_say(b, id).is_some());
            (
                s.steps.gives.clone().filter(|g| g.to == mac),
                s.moves.last().filter(|l| l.other.id == mac).cloned(),
                coming,
                to_tell,
                s.steps.missing.clone(),
            )
        };
        if let Some(g) = gives {
            return m.gives_next(&i, &g, other);
        }
        if let Some(l) = last.as_ref().filter(|l| l.kind == Kind::Given) {
            return m.given_next(&i, l, other);
        }
        if let Some(l) = last.filter(|l| l.kind == Kind::Takes && !missing.is_empty()) {
            if m.has_come(&i, &l, &missing) {
                return Next::Nothing;
            }
            return Next::Fetch {
                id: l.id,
                copy: l.copy.unwrap_or_default(),
                tools: Some(missing),
            };
        }
        if let Some(id) = to_tell {
            m.tells_next(&i, &id, other);
        }
        coming.map_or(Next::Nothing, |c| m.comes_next(&i, &c, mac, other))
    }

    fn heard(&self, from: &str, line: &said::Line) -> May {
        self.0.heard(from, line)
    }

    fn came(&self, from: &str, id: &str, what: Came) {
        self.0.came(from, id, what);
    }

    fn not_approved(&self, mac: &str) {
        let Ok(i) = self.0.inner() else { return };
        let mut s = i.lock();
        let s = &mut *s;
        let newest = s.moves.newest_with(mac).map(|l| l.id.clone());
        let to_say = |id: &String| s.moves.still_to_say(s.book()?, id);
        let says = newest.as_ref().and_then(to_say);
        // Only a Mac that has its records in use says it. After `takes` that would be two, and this one goes on asking.
        if let (Some(id), Some(keep::Said::GaveUp)) = (newest, says) {
            // It says nothing about the records there, so the copy stays.
            self.0.was_told(&i, s, &id, keep::Said::GaveUp, None);
            return;
        }
        let to = s.book().and_then(|b| b.records.as_ref()).map(|r| &r.id);
        if to.is_some_and(|to| to == mac) {
            // Old does not know the move any more. The user may give it up, and nobody else does.
            s.steps.lost = s.could_take();
        }
    }

    fn list(&self, id: &str, copy: &str) -> Option<Arc<List>> {
        self.0.list_of(id, copy)
    }
}

/// `Steps` for a `Mover` that somebody else holds, too.
pub struct MoverRef(pub Arc<Mover>);

impl Mover {
    fn heard(self: &Arc<Self>, from: &str, line: &said::Line) -> May {
        let unclear = || May::No(Refused::new(Code::Unavailable, "Millryte is ending"));
        let Ok(i) = self.inner() else {
            return unclear();
        };
        let (may, standing) = {
            let mut s = i.lock();
            let standing = self.standing(&i, &s, &line.id, from);
            let may = said::may(line, from, &standing);
            if matches!(&standing, Standing::Of { other, .. } if other == from) {
                s.steps.heard = super::now();
                if matches!(line.what, What::Fetch(_)) {
                    s.steps.offered = Some(super::now());
                }
            }
            (may, standing)
        };
        let whole = match standing {
            Standing::Of {
                at: At::NewJoined { whole, .. },
                ..
            } => whole,
            _ => None,
        };
        match (may, &line.what, whole) {
            // Before the yes: later a line of this move would not fit in.
            (May::Do(Todo::Listen | Todo::TakeOffer), ..)
                if moves::has_room(&i.with.home).is_err() =>
            {
                May::No(Refused::new(
                    Code::Unavailable,
                    "The file with the moves of this Mac is too large, or cannot be read",
                ))
            }
            (May::Do(Todo::HashAnew), _, Some(w)) => self.still_has(&i, from, &line.id, &w),
            (May::Do(Todo::WriteTaking), What::Given(g), _) => self.takes(&i, from, &line.id, g),
            (may, ..) => may,
        }
    }

    fn came(self: &Arc<Self>, from: &str, id: &str, what: Came) {
        let Ok(i) = self.inner() else { return };
        let mut s = i.lock();
        let s = &mut *s;
        let is_old = s
            .steps
            .gives
            .as_ref()
            .is_some_and(|g| g.id == id && g.to == from);
        let this = |s: &State, copy: &str| {
            s.steps
                .gives
                .as_ref()
                .is_some_and(|g| g.copy.as_deref() == Some(copy))
        };
        let coming = |s: &State, copy: &str| {
            let c = s.steps.comes.as_ref();
            c.is_some_and(|c| c.id == id && c.copy == copy)
        };
        match what {
            Came::Accepted { copy } if is_old && this(s, &copy) => {
                s.steps.offered = Some(super::now());
                s.steps.offers += 1;
                s.steps.heard = super::now();
            }
            Came::Compared { copy, wrong } if is_old && this(s, &copy) => {
                // New says it again after a start, and Old can be further by then. It never leads back a phase.
                let waits = s.steps.gives.as_ref();
                let waits = waits.is_some_and(|g| g.phase == Phase::Offered);
                match wrong.is_empty() {
                    true if waits => s.phase(id, Phase::Agreed),
                    true => {}
                    false => s.phase(id, Phase::Ends(wrong.join(". "))),
                }
            }
            Came::NotWhole { copy } if is_old && this(s, &copy) => {
                s.phase(id, Phase::Ends(words::MOVE_NO_COPY.into()));
            }
            Came::Failed {
                copy,
                why: Stop::Refused { text, .. } | Stop::Wrong(text),
            } if is_old && this(s, &copy) => s.phase(id, Phase::Ends(text)),
            Came::NotWhole { .. } => {
                s.steps.incomplete = true;
                // After `given`: it is made again before the next offer, and that takes its time.
                self.list.lock().unwrap().take();
            }
            // After New's yes. The user can have left since, or be on the way.
            Came::Offered { copy, trial: false } => {
                let to = s.book().and_then(|b| b.records.as_ref());
                let joined = s.is_joined() && to.is_some_and(|r| r.id == from);
                if joined && s.is_free_for(id) && s.moves.of(id).is_none() {
                    s.steps.comes = Some(Copy {
                        id: id.into(),
                        copy,
                    });
                    s.steps.checked = false;
                }
            }
            Came::Checked { copy, wrong } if coming(s, &copy) => match wrong.is_empty() {
                true => s.steps.checked = true,
                false => s.steps.comes = None,
            },
            Came::Failed {
                copy,
                why: Stop::Refused { code, .. },
            } if coming(s, &copy) => {
                if code == "no_copy" {
                    s.steps.lost = s.steps.comes.clone();
                } else {
                    s.steps.comes = None;
                }
            }
            Came::Failed {
                copy,
                why: Stop::Wrong(_),
            } if coming(s, &copy) => s.steps.comes = None,
            _ => {}
        }
    }

    /// **Never the state with the lock on `list` held:** `came` takes them the other way round, and both would wait for ever.
    pub(super) fn list_of(&self, id: &str, copy: &str) -> Option<Arc<List>> {
        let is = |l: &Arc<List>| l.sent().id == id && l.sent().copy == copy;
        let has = self.list.lock().unwrap().clone();
        if let Some(l) = has.filter(is) {
            return Some(l);
        }
        let i = self.inner().ok()?;
        let line = i.lock().moves.of(id).cloned()?;
        let at = match line.kind {
            Kind::Given => giving::list_at(&i.with.home, copy),
            Kind::Takes => taking::incoming(&i.with.home, copy).join("list.json"),
            _ => return None,
        };
        let sha256 = line.sha256?;
        let list = List::read(&at, (id, copy), &sha256, &self.tool_names(&i)).ok()?;
        let list = Arc::new(list);
        self.remember(&list);
        Some(list)
    }
}

#[cfg(test)]
mod tests {
    use super::super::clock;
    use super::super::keep::{Promised, Role};
    use super::super::tests::{has_moved, moved, quiet_link, quiet_link_with};
    use super::*;
    use crate::across::link::{Answers, Calls};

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

    fn silent(_: &Link) {
        clock::AHEAD.set(clock::AHEAD.get() + SILENT);
    }

    /// The clock of a Mac begins at 0 when it starts.
    #[test]
    fn the_silence_is_as_long_on_a_mac_that_has_just_started() {
        clock::STARTED.set(Some(Duration::from_secs(5)));
        let dir = tempfile::tempdir().unwrap();
        let link = coming(dir.path());
        assert!(!link.can_give_up());
        silent(&link);
        assert!(link.can_give_up());
        link.shut_down();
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
        link.leave().unwrap();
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
        assert!(link
            .0
            .line(&mut s, line)
            .and_then(|()| link.0.follow(&mut s))
            .is_err());
        assert_eq!(s.moves.last().unwrap().kind, Kind::Given);
        assert!(!text(dir.path()).contains("\"given\""));
        assert!(link.0.make_sure(&mut s));
        assert!(text(dir.path()).contains("\"given\""));
        drop(s);
        link.shut_down();
    }

    /// Notes what it is told.
    struct Ears(Arc<Mutex<Vec<&'static str>>>);

    impl Calls for Ears {
        fn answers(&self, _: &Handle) -> Result<Arc<dyn Answers>, String> {
            Err("not in this test".into())
        }
        fn role_changed(&self, _: &Handle) {
            self.0.lock().unwrap().push("role");
        }
        fn records(&self, _: &Handle) {
            self.0.lock().unwrap().push("records");
        }
        fn before_joining(&self) -> Result<(), String> {
            Ok(())
        }
        fn ending(&self) {}
    }

    fn becomes(what: &str, f: impl Fn() -> bool) {
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while !f() {
            assert!(std::time::Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The folders are back and `undone` is written, but `mac.json` still says `joined`: whoever left or joined now would leave the only records
    /// behind.
    #[test]
    fn after_undone_nobody_leaves_until_mac_json_says_so_and_then_the_tools_hear_it() {
        let dir = tempfile::tempdir().unwrap();
        has_moved(dir.path(), &["gives"]);
        let heard = Arc::new(Mutex::new(vec![]));
        let link = quiet_link_with(dir.path(), Some(Box::new(Ears(heard.clone()))));
        becomes("the start is not told", || {
            !heard.lock().unwrap().is_empty()
        });
        // Nobody else writes while this is held.
        let mut s = link.0.lock();
        let mut line = s.moves.last().unwrap().clone();
        line.kind = Kind::Undone;
        keep::fails::ONLY.set(Some(2));
        let done = link
            .0
            .line(&mut s, line)
            .and_then(|()| link.0.follow(&mut s));
        assert!(done.is_err());
        assert_eq!(s.moves.last().unwrap().kind, Kind::Undone);
        assert_eq!(s.role(), Role::Joined);
        assert!(s.is_moving() && s.in_the_way().is_some());
        assert!(
            !s.connects(),
            "it would connect to New as the Mac it has joined"
        );
        assert_eq!(s.whereabouts(), Whereabouts::Here);
        heard.lock().unwrap().clear();
        drop(s);
        // No new start.
        becomes("mac.json does not follow", || {
            link.0.lock().role() == Role::Records
        });
        becomes("nobody is told", || {
            let heard = heard.lock().unwrap();
            heard.contains(&"role") && heard.contains(&"records")
        });
        assert!(!link.0.lock().is_moving());
        assert_eq!(link.whereabouts(), Whereabouts::Here);
        link.shut_down();
    }

    #[test]
    fn the_last_line_says_where_the_records_are() {
        let there = || Whereabouts::There("Studio".into());
        for (kinds, is) in [
            (&["gives"][..], Whereabouts::Moving),
            (&["gives", "given"], Whereabouts::Moving),
            (&["gives", "given", "done"], there()),
            (&["takes"], Whereabouts::Moving),
            (&["joined"], there()),
            (&["gave_up"], there()),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let link = moved(dir.path(), kinds);
            assert_eq!(link.whereabouts(), is, "{kinds:?}");
            link.shut_down();
        }
        let dir = tempfile::tempdir().unwrap();
        let link = quiet_link(dir.path());
        assert_eq!(
            link.whereabouts(),
            Whereabouts::Here,
            "it never had another Mac"
        );
        link.shut_down();
    }

    // ------------------------------------------------------------ the steps, without another Mac

    /// Nobody holds anything here, so nothing goes on by itself.
    struct NoHands;

    impl Hands for NoHands {
        fn places(&self) -> Result<Vec<Place>, String> {
            Ok(vec![])
        }
        fn says(&self) -> Result<Vec<(String, Says)>, String> {
            Err("not in this test".into())
        }
        fn held(&self, _: &mut dyn FnMut(&Alone) -> Result<(), String>) -> Result<(), String> {
            Err("not in this test".into())
        }
        fn quiet<'a>(&self, _: &'a Alone, _: &[PathBuf]) -> Result<Quiet<'a>, String> {
            Err("not in this test".into())
        }
        fn tried(&self, _: Option<&Sent>) -> Option<Vec<Tried>> {
            None
        }
    }

    fn mover(link: &Link) -> Arc<Mover> {
        let m = Mover::new(&link.handle(), Box::new(NoHands));
        m.sure.store(true, SeqCst);
        m
    }

    /// Another Mac that always gives this answer. It counts how often it is asked.
    struct Always(Option<Answer>, std::sync::atomic::AtomicU32);

    impl Other for Always {
        fn ask(&self, _: &said::Line, _: Duration) -> Option<Answer> {
            self.1.fetch_add(1, SeqCst);
            self.0.clone()
        }
    }

    fn always(a: Answer) -> Always {
        Always(Some(a), 0.into())
    }

    fn studio() -> String {
        "ab".repeat(32)
    }

    fn line(what: What) -> said::Line {
        said::Line {
            id: "1".into(),
            what,
        }
    }

    fn given() -> Given {
        Given {
            copy: "c1".into(),
            macs: vec![],
        }
    }

    #[test]
    fn what_is_written_about_a_move_wins_over_what_the_user_does_meanwhile() {
        for (kinds, says) in [(&["gave_up"][..], false), (&["takes"], true)] {
            for leaving in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let link = moved(dir.path(), kinds);
                let m = mover(&link);
                link.0.lock().leaving = leaving;
                let may = m.heard(&studio(), &line(What::Given(given())));
                assert_eq!(may, May::Say(Answer::Given(says)), "{kinds:?} {leaving}");
                link.0.lock().leaving = false;
                link.shut_down();
            }
        }
    }

    /// Holds this home folder, and nothing else.
    struct Holds(PathBuf);

    impl Hands for Holds {
        fn places(&self) -> Result<Vec<Place>, String> {
            NoHands.places()
        }
        fn says(&self) -> Result<Vec<(String, Says)>, String> {
            NoHands.says()
        }
        fn held(&self, f: &mut dyn FnMut(&Alone) -> Result<(), String>) -> Result<(), String> {
            let lock = crate::update::lock::Lock::open(&self.0).unwrap();
            f(&lock.try_alone().ok().unwrap())
        }
        fn quiet<'a>(&self, lock: &'a Alone, all: &[PathBuf]) -> Result<Quiet<'a>, String> {
            NoHands.quiet(lock, all)
        }
        fn tried(&self, _: Option<&Sent>) -> Option<Vec<Tried>> {
            None
        }
    }

    /// `Holds`, and something happens while the way back looks where the folders are.
    struct Meanwhile(PathBuf, Box<dyn Fn() + Send + Sync>);

    impl Hands for Meanwhile {
        fn places(&self) -> Result<Vec<Place>, String> {
            (self.1)();
            Ok(vec![])
        }
        fn says(&self) -> Result<Vec<(String, Says)>, String> {
            NoHands.says()
        }
        fn held(&self, f: &mut dyn FnMut(&Alone) -> Result<(), String>) -> Result<(), String> {
            Holds(self.0.clone()).held(f)
        }
        fn quiet<'a>(&self, lock: &'a Alone, all: &[PathBuf]) -> Result<Quiet<'a>, String> {
            NoHands.quiet(lock, all)
        }
        fn tried(&self, _: Option<&Sent>) -> Option<Vec<Tried>> {
            None
        }
    }

    fn kinds(link: &Link) -> Vec<String> {
        let text = std::fs::read(moves::file(&link.0.with.home)).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&text).unwrap();
        let all = v["lines"].as_array().unwrap();
        all.iter()
            .map(|l| l["kind"].as_str().unwrap().into())
            .collect()
    }

    /// Writes it as Old does. With `fails` the disk fails just after the new file is in its place, so nobody knows whether it stays.
    fn writes(link: &Link, kind: Kind, fails: bool) {
        let mut s = link.0.lock();
        let mut l = s.moves.last().unwrap().clone();
        l.kind = kind;
        keep::fails::NEXT.set(fails);
        assert_eq!(link.0.line(&mut s, l).is_err(), fails);
        assert_eq!(s.steps.unsure.is_some(), fails);
    }

    /// Both Macs would have the records: New takes them as soon as Old says `given`.
    #[test]
    fn old_does_not_go_back_while_nobody_knows_whether_given_is_there() {
        // It becomes known on the way back, a second later, or by the next start.
        for known in ["meanwhile", "later", "after a start"] {
            let dir = tempfile::tempdir().unwrap();
            let link = moved(dir.path(), &["gives"]);
            let l = link.clone();
            let looks = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let looked = looks.clone();
            let meanwhile = move || {
                looks.store(true, SeqCst);
                if known == "meanwhile" {
                    assert!(l.0.make_sure(&mut l.0.lock()));
                }
            };
            let hands = Meanwhile(dir.path().into(), Box::new(meanwhile));
            let m = Mover::new(&link.handle(), Box::new(hands));
            m.sure.store(true, SeqCst);
            writes(&link, Kind::Given, true);
            let back = |m: &Mover, link: &Link| {
                let mut done = Ok(());
                m.hands
                    .held(&mut |lock| {
                        done = m.back(&link.0, lock);
                        Ok(())
                    })
                    .unwrap();
                done
            };
            // The clock of the link can have been faster, also while it was on its way in.
            let refused = back(&m, &link).is_err();
            let known_by_now = link.0.lock().steps.unsure.is_none();
            assert!(refused || known_by_now, "{known}");
            // The first thing on the way back. After it the folders would be moved, whatever becomes of the line.
            assert!(!looked.load(SeqCst), "{known}: it has begun to go back");
            assert_eq!(kinds(&link), ["gives", "given"], "{known}");
            assert_eq!(link.0.lock().role(), Role::Joined, "{known}");
            if known == "after a start" {
                link.shut_down();
                let link = quiet_link(dir.path());
                let m = Mover::new(&link.handle(), Box::new(Holds(dir.path().into())));
                m.sure.store(true, SeqCst);
                assert!(m.once(&link.0), "there is nothing to do but to say it");
                assert_eq!(kinds(&link), ["gives", "given"]);
                link.shut_down();
                continue;
            }
            becomes("nobody makes it sure", || {
                link.0.lock().steps.unsure.is_none()
            });
            assert!(m.once(&link.0));
            assert_eq!(kinds(&link), ["gives", "given"], "{known}");
            link.shut_down();
        }
    }

    /// It becomes known just before Old goes back, so there is no way back, and New still fetches the records from here.
    #[test]
    fn the_copy_stays_while_new_needs_it() {
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["gives"]);
        let sent = dir.path().join("outgoing/c1/floor");
        std::fs::create_dir_all(&sent).unwrap();
        let m = Mover::new(&link.handle(), Box::new(Holds(dir.path().into())));
        m.clear(&link.0);
        assert!(sent.is_dir(), "gives");
        writes(&link, Kind::Given, true);
        becomes("nobody makes it sure", || {
            link.0.lock().steps.unsure.is_none()
        });
        m.hands.held(&mut |lock| m.back(&link.0, lock)).unwrap();
        assert!(sent.is_dir(), "given");
        assert_eq!(kinds(&link), ["gives", "given"]);
        link.shut_down();
    }

    /// Without a new start of the app. Nobody has the records until then.
    #[test]
    fn somebody_goes_on_with_a_line_that_is_known_only_later() {
        // Old goes back, New has to say that it takes them, and Old deletes what a move leaves.
        for (kinds_before, kind) in [
            (&["gives"][..], Kind::Undone),
            (&["joined"], Kind::Gives),
            (&["gives", "given"], Kind::Done),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let link = moved(dir.path(), kinds_before);
            let sent = dir.path().join("outgoing/another");
            std::fs::create_dir_all(&sent).unwrap();
            let m = Mover::new(&link.handle(), Box::new(Holds(dir.path().into())));
            m.sure.store(true, SeqCst);
            writes(&link, kind, true);
            // What each of them does after an error.
            m.starts();
            becomes("nobody goes on with it", || !sent.exists());
            let last = kinds(&link).pop().unwrap();
            let want = match kind {
                Kind::Done => "done",
                _ => "undone",
            };
            assert_eq!(last, want);
            link.shut_down();
        }
        let dir = tempfile::tempdir().unwrap();
        let link = coming(dir.path());
        let m = Mover::new(&link.handle(), Box::new(Holds(dir.path().into())));
        m.sure.store(true, SeqCst);
        {
            let mut s = link.0.lock();
            let mut l = s.moves.last().unwrap().clone();
            (l.kind, l.id) = (Kind::Takes, "d".repeat(32));
            keep::fails::NEXT.set(true);
            assert!(link.0.line(&mut s, l).is_err());
        }
        m.starts();
        // As far as these hands go.
        becomes("New does not go on to take them", || {
            let s = link.0.lock();
            let named = s
                .book()
                .unwrap()
                .line()
                .unwrap()
                .is_some_and(|l| l.kind == Kind::Takes);
            named && s.steps.why.as_deref() == Some("not in this test")
        });
        assert!(
            link.0.lock().steps.comes.is_none(),
            "it holds this Mac until the next start"
        );
        link.shut_down();
    }

    /// `Side` deletes what calls have said only when it is told to look.
    #[test]
    fn whoever_answers_calls_hears_that_the_records_are_gone() {
        let dir = tempfile::tempdir().unwrap();
        has_moved(dir.path(), &["gives", "given"]);
        let heard = Arc::new(Mutex::new(vec![]));
        let link = quiet_link_with(dir.path(), Some(Box::new(Ears(heard.clone()))));
        becomes("the start is not told", || {
            !heard.lock().unwrap().is_empty()
        });
        let m = mover(&link);
        writes(&link, Kind::Done, false);
        heard.lock().unwrap().clear();
        m.starts();
        becomes("nobody is told", || heard.lock().unwrap().contains(&"role"));
        link.shut_down();
    }

    /// Old was away when New said it, and meanwhile the records have moved on. It would hear `taking` for ever.
    #[test]
    fn old_hears_that_it_is_done_also_after_a_later_move_and_a_start() {
        let dir = tempfile::tempdir().unwrap();
        has_moved(dir.path(), &["takes"]);
        let how = said::Line {
            id: "1".into(),
            what: What::How,
        };
        let says = |link: &Link| match mover(link).heard(&studio(), &how) {
            May::Say(Answer::How(word)) => word,
            may => panic!("{may:?}"),
        };
        let link = quiet_link(dir.path());
        assert_eq!(says(&link), Word::Taking);
        {
            let mut s = link.0.lock();
            let mut b = s.book().unwrap().clone();
            b.has_records(vec![]);
            let named = s.moves.last().unwrap().named();
            b.set_line(&named);
            link.0.becomes(&mut s, b).unwrap();
        }
        assert_eq!(says(&link), Word::Taking, "its tools are being tried");
        {
            let mut s = link.0.lock();
            let mut l = s.moves.last().unwrap().clone();
            (l.kind, l.id) = (Kind::Gives, "e".repeat(32));
            link.0.line(&mut s, l).unwrap();
        }
        assert!(matches!(says(&link), Word::Done(_)));
        link.shut_down();
    }

    #[test]
    fn the_user_hears_that_this_mac_has_the_records_only_once_it_has() {
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["gives"]);
        let m = Mover::new(&link.handle(), Box::new(Holds(dir.path().into())));
        m.sure.store(true, SeqCst);
        let says = |link: &Link| {
            let mut s = link.0.lock();
            s.says_how_it_ended();
            s.wrong.clone().unwrap_or_default()
        };
        link.0.lock().steps.went_wrong = Some("The reason".into());
        assert_eq!(says(&link), format!("{}.", words::MOVE_NOT_BACK));
        {
            let mut s = link.0.lock();
            let l = s.moves.last().unwrap().clone();
            s.steps.unsure = Some(l);
            s.says_how_it_ended();
            let wrong = s.wrong.clone();
            assert_eq!(wrong, Some(format!("{}.", words::MOVE_UNSURE)));
            s.steps.unsure = None;
        }
        m.starts();
        let end = words::move_ended("The reason");
        becomes("it is not said once they are back", || {
            link.0.lock().wrong.as_ref() == Some(&end)
        });
        assert_eq!(link.0.lock().role(), Role::Records);
        link.shut_down();
        // The line is there, and `mac.json` follows a moment later.
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["gives"]);
        let m = Mover::new(&link.handle(), Box::new(Holds(dir.path().into())));
        m.sure.store(true, SeqCst);
        writes(&link, Kind::Undone, false);
        link.0.lock().steps.went_wrong = Some("The reason".into());
        m.starts();
        becomes("nobody says it again", || {
            link.0.lock().wrong.as_ref() == Some(&end)
        });
        link.shut_down();
        // The line is there after all, so the move goes on. What somebody else has said stays.
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["gives", "given"]);
        for (was, is) in [
            (format!("{}.", words::MOVE_UNSURE), ""),
            ("Another thing.".into(), "Another thing."),
        ] {
            let mut s = link.0.lock();
            (s.steps.went_wrong, s.wrong) = (Some("The reason".into()), Some(was));
            drop(s);
            assert_eq!(says(&link), is);
        }
        link.shut_down();
    }

    /// With a new key the lines count for nothing, and both files can be lost. The copy can be the only good set all the same.
    #[test]
    fn a_kept_copy_stays_also_when_no_line_names_it_any_more() {
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["gives", "undone"]);
        let sent = dir.path().join("outgoing/c1");
        for f in ["calls", "floor"] {
            std::fs::create_dir_all(sent.join(f)).unwrap();
            std::fs::write(sent.join(f).join("x"), "1").unwrap();
        }
        std::fs::create_dir_all(dir.path().join("outgoing/another")).unwrap();
        let kept = dir.path().join("kept-copies/c1");
        let is_kept = || {
            assert!(!dir.path().join("outgoing").exists());
            assert_eq!(std::fs::read_to_string(kept.join("floor/x")).unwrap(), "1");
            assert!(!kept.join("calls").exists());
        };
        mover(&link).clear(&link.0);
        is_kept();
        link.shut_down();
        for f in [moves::file(dir.path()), keep::file(dir.path())] {
            std::fs::remove_file(f).unwrap();
        }
        let link = quiet_link(dir.path());
        assert!(link.0.lock().moves.last().is_none());
        std::fs::create_dir_all(&sent).unwrap();
        mover(&link).clear(&link.0);
        is_kept();
        link.shut_down();
    }

    #[test]
    fn nobody_holds_the_list_and_waits_for_the_state() {
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["gives", "given"]);
        let m = mover(&link);
        let s = link.0.lock();
        let (tx, begins) = std::sync::mpsc::channel();
        let asks = {
            let m = m.clone();
            std::thread::spawn(move || {
                tx.send(()).unwrap();
                m.list_of("1", "c1")
            })
        };
        begins.recv().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(m.list.try_lock().is_ok());
        drop(s);
        assert!(asks.join().unwrap().is_none());
        link.shut_down();
    }

    #[test]
    fn old_looks_again_before_it_writes_that_it_is_back() {
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["gives"]);
        let l = link.clone();
        let hands = Meanwhile(
            dir.path().into(),
            Box::new(move || writes(&l, Kind::Given, false)),
        );
        let m = Mover::new(&link.handle(), Box::new(hands));
        assert!(m.hands.held(&mut |lock| m.back(&link.0, lock)).is_err());
        assert_eq!(kinds(&link), ["gives", "given"]);
        link.shut_down();
    }

    /// It has looked, and before the line is written the copy is gone.
    #[test]
    fn new_says_that_it_takes_them_only_once_the_line_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let link = coming(dir.path());
        let m = Mover::new(&link.handle(), Box::new(Holds(dir.path().into())));
        m.sure.store(true, SeqCst);
        let id = "d".repeat(32);
        let may = m.takes(&link.0, &studio(), &id, &given());
        assert!(matches!(may, May::No(r) if r.code == Code::Unavailable));
        assert_eq!(last_kind(&link), None);
        link.shut_down();
    }

    #[test]
    fn a_mac_that_is_not_sure_of_its_files_says_neither_yes_nor_no() {
        for kinds in [&["gave_up"][..], &["takes"]] {
            let dir = tempfile::tempdir().unwrap();
            let link = moved(dir.path(), kinds);
            let m = mover(&link);
            m.sure.store(false, SeqCst);
            let may = m.heard(&studio(), &line(What::Given(given())));
            assert!(matches!(may, May::No(r) if r.code == Code::Unavailable));
            link.shut_down();
        }
    }

    /// Rule 5: from `given` on `mac.json` first.
    #[test]
    fn old_says_given_only_once_mac_json_names_the_line() {
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["gives"]);
        let m = mover(&link);
        let i = &link.0;
        let mut s = i.lock();
        let mut l = s.moves.last().unwrap().clone();
        l.kind = Kind::Given;
        i.line(&mut s, l).unwrap();
        let now = m.standing(i, &s, "1", &studio());
        assert!(
            matches!(
                now,
                Standing::Of {
                    at: At::OldUnsure,
                    ..
                }
            ),
            "{now:?}"
        );
        i.follow(&mut s).unwrap();
        let now = m.standing(i, &s, "1", &studio());
        assert!(
            matches!(
                now,
                Standing::Of {
                    at: At::OldGiven(_),
                    ..
                }
            ),
            "{now:?}"
        );
        drop(s);
        link.shut_down();
    }

    fn told(link: &Link) -> bool {
        let s = link.0.lock();
        s.moves.still_to_say(s.book().unwrap(), "1").is_none()
    }

    /// Puts a copy of the move "dd…" on New's disk, with its one file. `whole`: it was checked, too.
    fn puts_copy(home: &std::path::Path, trial: bool, whole: bool) -> PathBuf {
        use crate::moving::{Ready, Records, Seen, CALLS};
        let (id, copy) = ("d".repeat(32), "0c".repeat(16));
        let seen = Seen {
            bytes: 1,
            sha256: hex_of(b"1"),
        };
        let calls = Records {
            tool: CALLS.into(),
            title: "Calls".into(),
            version: Some(1),
            rows: Default::default(),
            files: [("calls.db".to_owned(), seen)].into(),
        };
        let sent = Sent {
            id: id.clone(),
            copy: copy.clone(),
            records: vec![],
            calls: calls.clone(),
            says: vec![],
        };
        let sum = sent.sum().unwrap();
        let list = List::new(sent, &[]).unwrap();
        crate::fetching::note(home, &list, trial).unwrap();
        let at = taking::incoming(home, &copy);
        if whole {
            std::fs::create_dir(at.join(CALLS)).unwrap();
            std::fs::write(at.join(CALLS).join("calls.db"), b"1").unwrap();
            let ready = Ready {
                format: 1,
                id,
                copy,
                sent: sum,
                records: vec![],
                calls,
                says: vec![],
            };
            std::fs::write(at.join("ready.json"), serde_json::to_vec(&ready).unwrap()).unwrap();
        }
        at
    }

    fn hex_of(text: &[u8]) -> String {
        use sha2::Digest;
        wire::hex(&sha2::Sha256::digest(text))
    }

    fn over(undone: Option<bool>) -> Always {
        always(Answer::How(Word::Over { undone }))
    }

    /// An Old that was restored from a backup from before the move says `over`, too. Then New can have the only copy with the newest rows.
    #[test]
    fn a_whole_copy_goes_only_once_old_says_that_it_uses_its_records_again() {
        for undone in [None, Some(false), Some(true)] {
            for state in ["gave up", "promised", "checked"] {
                let dir = tempfile::tempdir().unwrap();
                let link = coming(dir.path());
                let at = puts_copy(dir.path(), false, true);
                match state {
                    "gave up" => {
                        silent(&link);
                        link.give_up().unwrap();
                        assert!(at.exists(), "Old has not heard it yet");
                    }
                    "promised" => promises(&link),
                    _ => {}
                }
                let says = format!("{state}, {undone:?}");
                let old = over(undone);
                MoverRef(mover(&link)).connected(&studio(), &old);
                assert_eq!(old.1.load(SeqCst), 1, "{says}");
                assert_eq!(at.exists(), undone != Some(true), "{says}");
                assert!(!text(dir.path()).contains("promised"), "{says}");
                // It is kept which one it was.
                let kept = undone.map(|is| format!("\"undone\":{is}"));
                let file: String = text(dir.path()).split_whitespace().collect();
                match kept {
                    Some(kept) => assert!(file.contains(&kept), "{says}: {file}"),
                    None => assert!(!file.contains("undone"), "{says}: {file}"),
                }
                link.shut_down();
                // Nothing tidies it away, and it holds nobody.
                let link = quiet_link(dir.path());
                let steps = MoverRef(mover(&link));
                steps.begin(Arc::new(|_| {}));
                std::thread::sleep(Duration::from_millis(100));
                steps.connected(&studio(), &old);
                assert_eq!(old.1.load(SeqCst), 1, "{says}: it asks again");
                assert_eq!(at.exists(), undone != Some(true), "{says}");
                link.leave().unwrap();
                assert_eq!(at.exists(), undone != Some(true), "{says}");
                link.shut_down();
            }
        }
    }

    /// Whether it may be deleted is another question than whether it may be taken. Who does not know says no to both.
    #[test]
    fn a_copy_that_nobody_can_judge_stays_and_is_never_taken() {
        type Harm = fn(&std::path::Path);
        let kinds: [(&str, bool, bool, Harm, bool); 7] = [
            ("the trial's", true, true, |_| {}, false),
            ("unfinished", false, false, |_| {}, false),
            (
                "without its kind",
                false,
                true,
                |at| {
                    let file = at.join("offer.json");
                    let mut o: serde_json::Value =
                        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                    o.as_object_mut().unwrap().remove("trial").unwrap();
                    std::fs::write(file, o.to_string()).unwrap();
                },
                true,
            ),
            (
                "of no known kind",
                false,
                true,
                |at| std::fs::write(at.join("offer.json"), "{").unwrap(),
                true,
            ),
            (
                "without a list",
                false,
                true,
                |at| std::fs::write(at.join("list.json"), "{").unwrap(),
                true,
            ),
            (
                "with a damaged check",
                false,
                true,
                |at| std::fs::write(at.join("ready.json"), "{").unwrap(),
                true,
            ),
            (
                "come, and not checked",
                false,
                true,
                |at| std::fs::remove_file(at.join("ready.json")).unwrap(),
                true,
            ),
        ];
        for (kind, trial, whole, harm, stays) in kinds {
            let dir = tempfile::tempdir().unwrap();
            let link = coming(dir.path());
            let at = puts_copy(dir.path(), trial, whole);
            harm(&at);
            let has = taking::whole(dir.path(), &"d".repeat(32), &[]);
            assert!(!matches!(has, Ok(Some(_))), "{kind}");
            MoverRef(mover(&link)).connected(&studio(), &over(None));
            assert_eq!(at.exists(), stays, "{kind}");
            link.shut_down();
        }
    }

    #[test]
    fn no_copy_goes_once_new_takes_the_records() {
        let dir = tempfile::tempdir().unwrap();
        let link = coming(dir.path());
        let at = puts_copy(dir.path(), false, true);
        let m = mover(&link);
        let mut s = link.0.lock();
        let b = s.book().unwrap();
        let line = Line {
            mac: b.id.clone(),
            kind: Kind::Takes,
            id: "d".repeat(32),
            other: Peer {
                id: studio(),
                name: "Studio".into(),
                host: "localhost".into(),
            },
            copy: Some("0c".repeat(16)),
            sha256: Some("5".repeat(64)),
            macs: Some(vec![]),
            archive: Some("a".into()),
            fits: false,
        };
        link.0.line(&mut s, line).unwrap();
        drop(s);
        m.forget_copies(&link.0, &"d".repeat(32), true);
        assert!(at.exists());
        link.shut_down();
    }

    /// It cannot be deleted, or the app was stopped before it could.
    #[test]
    fn a_start_finishes_the_deleting() {
        let locks = |at: &std::path::Path, how: &str| {
            let done = std::process::Command::new("/usr/bin/chflags")
                .arg(how)
                .arg(at)
                .status();
            assert!(done.unwrap().success());
        };
        for gives_up in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let link = coming(dir.path());
            let at = puts_copy(dir.path(), false, true);
            if gives_up {
                silent(&link);
                link.give_up().unwrap();
            }
            let file = at.join("calls/calls.db");
            locks(&file, "uchg");
            MoverRef(mover(&link)).connected(&studio(), &over(Some(true)));
            let stays = file.exists() && at.join("offer.json").exists();
            locks(&file, "nouchg");
            assert!(stays);
            link.shut_down();
            let link = quiet_link(dir.path());
            MoverRef(mover(&link)).begin(Arc::new(|_| {}));
            let end = std::time::Instant::now() + Duration::from_secs(10);
            while at.exists() {
                assert!(std::time::Instant::now() < end, "it stays");
                std::thread::sleep(Duration::from_millis(5));
            }
            link.shut_down();
        }
    }

    /// The user can begin to leave while New hashes the copy.
    #[test]
    fn new_promises_nothing_once_its_user_leaves() {
        let dir = tempfile::tempdir().unwrap();
        let link = coming(dir.path());
        puts_copy(dir.path(), false, true);
        let id = "d".repeat(32);
        let w = taking::whole(dir.path(), &id, &[]).unwrap().unwrap();
        link.0.lock().leaving = true;
        assert!(!link.0.lock().is_free_for(&id));
        let may = mover(&link).still_has(&link.0, &studio(), &id, &w);
        assert!(matches!(may, May::No(r) if r.code == Code::Unavailable));
        assert!(!text(dir.path()).contains("promised"));
        link.0.lock().leaving = false;
        assert!(link.0.lock().is_free_for(&id));
        link.shut_down();
    }

    #[test]
    fn old_writes_the_first_line_only_for_a_mac_on_its_list_that_can_read_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let link = has_records(dir.path());
        let id = "d".repeat(32);
        let first = |s: &State| s.first_line(&"ef".repeat(32), (&id, &id), "5", "a".into());
        let mut s = link.0.lock();
        assert_eq!(first(&s).unwrap_err(), words::MOVE_NO_LIST);
        let mac: keep::Mac = serde_json::from_value(
            serde_json::json!({ "id": "ef".repeat(32), "name": "Air", "sign_off": true }),
        )
        .unwrap();
        s.keep(&link.0, |b| b.macs.push(mac.clone())).unwrap();
        assert_eq!(first(&s).unwrap().macs.unwrap().len(), 2);
        // New reads each Mac once, so it would not be the same list.
        s.keep(&link.0, |b| b.macs.push(mac)).unwrap();
        assert_eq!(first(&s).unwrap_err(), words::MOVE_LIST_TOO_LONG);
        drop(s);
        link.shut_down();
    }

    #[test]
    fn new_says_no_at_once_if_its_file_has_no_room_for_a_move() {
        let dir = tempfile::tempdir().unwrap();
        let link = coming(dir.path());
        let m = mover(&link);
        link.0.lock().steps.comes = None;
        let open = line(What::Open);
        let at = moves::file(dir.path());
        let mut v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&at).unwrap()).unwrap();
        let id = said::Line {
            id: "d".repeat(32),
            ..open
        };
        assert_eq!(m.heard(&studio(), &id), May::Do(Todo::Listen));
        v["more"] = "x".repeat(keep::LIMIT - (1 << 20)).into();
        std::fs::write(&at, v.to_string()).unwrap();
        let may = m.heard(&studio(), &id);
        assert!(matches!(may, May::No(r) if r.code == Code::Unavailable));
        link.shut_down();
    }

    /// The new file is there, and an error came after it. **Then it can be in memory only**, and nothing may be said that needs it.
    #[test]
    fn a_file_that_can_be_read_is_not_yet_on_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["gives"]);
        let mut s = link.0.lock();
        let mut line = s.moves.last().unwrap().clone();
        line.kind = Kind::Given;
        link.0.line(&mut s, line).unwrap();
        // The first write fails after the rename, and the one after it at once.
        keep::fails::NEXT.set(true);
        keep::fails::ONLY.set(Some(2));
        assert!(link.0.follow(&mut s).is_err());
        assert!(text(dir.path()).contains("\"given\""), "it can be read");
        assert_ne!(
            s.book().unwrap().line().unwrap(),
            Some(s.moves.last().unwrap().named())
        );
        keep::fails::NEXT.set(true);
        assert!(link.0.follow(&mut s).is_ok(), "written once more");
        drop(s);
        link.shut_down();
    }

    #[test]
    fn new_says_that_it_gave_up_until_old_has_confirmed_it() {
        let is_given = |done| {
            Answer::How(Word::Given(said::IsGiven {
                given: given(),
                done,
            }))
        };
        for (answer, ends) in [
            (None, false),
            (Some(Answer::How(Word::Open)), false),
            (Some(is_given(false)), false),
            (Some(is_given(true)), false),
            (Some(Answer::How(Word::Over { undone: None })), true),
            (
                Some(Answer::How(Word::Over {
                    undone: Some(false),
                })),
                true,
            ),
            (Some(Answer::How(Word::Over { undone: Some(true) })), true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let link = moved(dir.path(), &["gave_up"]);
            let steps = MoverRef(mover(&link));
            let old = Always(answer.clone(), 0.into());
            assert_eq!(steps.connected(&studio(), &old), Next::Nothing);
            assert_eq!(told(&link), ends, "{answer:?}");
            link.shut_down();
            // Also after a start.
            let link = quiet_link(dir.path());
            assert_eq!(told(&link), ends, "{answer:?}");
            let steps = MoverRef(mover(&link));
            let asked = old.1.load(SeqCst);
            steps.connected(&studio(), &old);
            assert_eq!(old.1.load(SeqCst) == asked, ends, "{answer:?}");
            link.shut_down();
        }
    }

    /// Only a Mac with its records in use says it. After `takes` that would be two.
    #[test]
    fn not_approved_confirms_giving_up_and_nothing_else() {
        for (kinds, ends) in [(&["gave_up"][..], true), (&["takes"], false)] {
            let dir = tempfile::tempdir().unwrap();
            let link = moved(dir.path(), kinds);
            let steps = MoverRef(mover(&link));
            steps.not_approved(&studio());
            let s = link.0.lock();
            let has = s.book().unwrap().has_told("1", keep::Said::GaveUp);
            assert_eq!(has, ends, "{kinds:?}");
            assert!(!s.book().unwrap().has_told("1", keep::Said::Done));
            drop(s);
            link.shut_down();
        }
        // While a copy is on its way, the user may give up at once, and nothing happens by itself.
        let dir = tempfile::tempdir().unwrap();
        let link = coming(dir.path());
        MoverRef(mover(&link)).not_approved(&studio());
        assert!(link.can_give_up());
        assert_eq!(last_kind(&link), None);
        link.shut_down();
    }

    #[test]
    fn old_stays_at_given_after_new_has_given_up() {
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["gives", "given"]);
        let m = mover(&link);
        let new = always(Answer::How(Word::GaveUp));
        let steps = MoverRef(m.clone());
        steps.connected(&studio(), &new);
        assert_eq!(new.1.load(SeqCst), 1);
        steps.connected(&studio(), &new);
        assert_eq!(new.1.load(SeqCst), 1, "it is not asked again");
        let s = link.0.lock();
        assert_eq!(s.moves.last().unwrap().kind, Kind::Given);
        assert_eq!(s.role(), Role::Joined);
        assert_eq!(s.steps.why.as_deref(), Some(words::MOVE_GIVEN_UP));
        // Whoever asks it hears that the records are New's, as before.
        let now = m.standing(&link.0, &s, "1", &studio());
        assert!(matches!(
            now,
            Standing::Of {
                at: At::OldGiven(_),
                ..
            }
        ));
        drop(s);
        link.shut_down();
    }

    /// Old and one Mac on its list, before anything has moved.
    fn has_records(home: &std::path::Path) -> Link {
        let (mut b, _) = keep::begin(home, "Mac").unwrap();
        b.macs.push(keep::Mac {
            id: studio(),
            name: "Studio".into(),
            sign_off: false,
            more: Default::default(),
        });
        keep::save(home, &b).unwrap();
        quiet_link(home)
    }

    #[test]
    fn a_new_that_cannot_listen_yet_is_asked_again_and_a_no_ends_it() {
        for (code, ends) in [("unavailable", false), ("versions", true)] {
            let dir = tempfile::tempdir().unwrap();
            let link = has_records(dir.path());
            let m = mover(&link);
            m.give_to(&studio()).unwrap();
            assert!(link.join("localhost").is_err(), "from the first step on");
            assert!(m.give_to(&studio()).is_err(), "once");
            let steps = MoverRef(m);
            steps.connected(
                &studio(),
                &always(Answer::Refused {
                    code: code.into(),
                    text: "Not yet".into(),
                }),
            );
            let open = || link.0.lock().steps.gives.is_some();
            if ends {
                becomes("it does not end", || !open());
                let wrong = link.0.lock().wrong.clone();
                assert_eq!(wrong, Some(words::move_ended("Not yet")));
                assert_eq!(link.whereabouts(), Whereabouts::Here);
                assert!(link.0.lock().moves.last().is_none());
            } else {
                std::thread::sleep(Duration::from_millis(200));
                assert!(open());
            }
            link.shut_down();
        }
    }

    #[test]
    fn records_go_only_to_a_mac_on_the_list_and_only_from_the_mac_that_has_them() {
        let dir = tempfile::tempdir().unwrap();
        let link = has_records(dir.path());
        assert!(mover(&link).give_to(&"cd".repeat(32)).is_err());
        assert!(!link.0.lock().is_moving());
        link.shut_down();
        for kinds in [&["joined"][..], &["takes"], &["gives", "given", "done"]] {
            let dir = tempfile::tempdir().unwrap();
            let link = moved(dir.path(), kinds);
            assert!(mover(&link).give_to(&studio()).is_err(), "{kinds:?}");
            link.shut_down();
        }
    }

    /// No menu entry, no command and no agent tool: only its own file has the name of what begins a move.
    #[test]
    fn nothing_that_a_user_can_reach_begins_a_move() {
        fn walk(at: &std::path::Path, all: &mut Vec<PathBuf>) {
            for e in std::fs::read_dir(at).unwrap() {
                let p = e.unwrap().path();
                match p.is_dir() {
                    true => walk(&p, all),
                    false => all.push(p),
                }
            }
        }
        let mut all = vec![];
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        walk(&src, &mut all);
        let mut has = vec![];
        for p in all
            .iter()
            .filter(|p| p.extension().is_some_and(|e| e == "rs"))
        {
            let text = std::fs::read_to_string(p).unwrap();
            let code = text.split("#[cfg(test)]\nmod tests").next().unwrap();
            let calls = code.lines().filter(|l| !l.trim_start().starts_with("//"));
            if calls.filter(|l| l.contains("give_to(")).count() > 0 {
                has.push(p.strip_prefix(&src).unwrap().to_owned());
            }
        }
        assert_eq!(has, [PathBuf::from("link/giving.rs")]);
    }
}
