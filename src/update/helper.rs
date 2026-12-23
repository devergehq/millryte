//! The helper: it exchanges the app, sees whether the new one works, and goes back if not. macOS runs it, and starts it again
//! wherever it was cut off. What it does then follows from the journal and from which app is in place, and from nothing else.
//!
//! **It ends only with an app that runs.** Otherwise it keeps the update open, tries again, and says what is in the way, with
//! whether an app is there that can show it. An error is no way out either: macOS would start the helper again every second,
//! and nobody would see that. The one exception: macOS has no job for the app, because the user has switched it off.

use super::healthy::{Seen, Time, Verdict, Watch};
use super::jobs::{Found, Jobs};
use super::journal::{self, Journal, Owner, Pen, State};
use super::lock::{self, Alone, Lock};
use super::look::Looker;
use super::restore::{End, Return, Waits};
use super::swap::{self, App, Exchange, InPlace};
use super::{store, CalledOff};
use serde::{Deserialize, Serialize};
use std::io::{Error, ErrorKind, Result, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// What the app decided. Written once, before the helper starts, and never changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// The update's, as in the journal.
    pub id: String,
    /// Where the app is, and where the other one is, in `folder`.
    pub at: PathBuf,
    pub other: PathBuf,
    pub old: App,
    /// The hash of the old app's signed code, taken after its signature was checked.
    pub code: String,
    pub new: App,
    /// The stores that change version.
    pub stores: Vec<(String, PathBuf)>,
    /// The tools that were healthy before, and must be again.
    pub tools: Vec<String>,
}

pub fn folder(home: &Path) -> PathBuf {
    home.join("update")
}

fn plan_file(home: &Path) -> PathBuf {
    folder(home).join("plan.json")
}

/// The user's answers, each a file that the menu writes. The first line is the update's id, so that an old answer is never
/// taken for one to a new question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// The update is given up. The helper does the work.
    GiveUp,
    /// These tools may begin with an empty store, because nothing is left of their data. A name in each line.
    BeginEmpty,
    /// The user goes to put the previous version back by hand. Written before the app quits for that: the Finder does not
    /// replace an app that is open.
    ByHand,
}

impl Answer {
    const ALL: [Answer; 3] = [Answer::GiveUp, Answer::BeginEmpty, Answer::ByHand];

    fn file(self, home: &Path) -> PathBuf {
        folder(home).join(match self {
            Answer::GiveUp => "give-up",
            Answer::BeginEmpty => "begin-empty",
            Answer::ByHand => "by-hand",
        })
    }

    pub fn write(self, home: &Path, id: &str, lines: &[&str]) -> Result<()> {
        let text = std::iter::once(&id).chain(lines).map(|l| format!("{l}\n"));
        store::folder(&folder(home))?;
        rename_in(&self.file(home), text.collect::<String>().as_bytes())
    }

    /// The lines after the id, if it is for this update, and when it was written.
    fn read(self, home: &Path, id: Option<&str>) -> Option<(Vec<String>, SystemTime)> {
        let at = self.file(home);
        let text = std::fs::read_to_string(&at).ok()?;
        let mut lines = text.lines().map(str::to_owned);
        (lines.next().as_deref() == id).then_some(())?;
        Some((
            lines.collect(),
            std::fs::metadata(at).ok()?.modified().ok()?,
        ))
    }
}

impl Plan {
    pub fn write(&self, home: &Path) -> Result<()> {
        store::folder(&folder(home))?;
        whole(&plan_file(home), self)
    }

    /// `None` if there is none for this update, or if it cannot be understood.
    pub fn read(home: &Path, id: Option<&str>) -> Option<Plan> {
        let text = std::fs::read(plan_file(home)).ok()?;
        let plan: Plan = serde_json::from_slice(&text).ok()?;
        // The other app is deleted at the end, so it must be where updates are kept.
        let inside = plan.other.parent() == Some(&folder(home));
        (Some(plan.id.as_str()) == id && inside).then_some(plan)
    }
}

fn whole(at: &Path, what: &impl Serialize) -> Result<()> {
    rename_in(at, &serde_json::to_vec(what)?)
}

/// Never half written.
fn rename_in(at: &Path, text: &[u8]) -> Result<()> {
    let new = at.with_extension("new");
    let mut f = std::fs::File::create(&new)?;
    f.write_all(text)?;
    f.sync_all()?;
    std::fs::rename(&new, at)?;
    let folder = at.parent().unwrap_or(Path::new("/"));
    std::fs::File::open(folder)?.sync_all()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Worked,
    /// This version is not offered again.
    Bad,
    TryLater,
    /// macOS did not allow the exchange. Tried again only when the user asks: each try stops the tools.
    Refused,
}

/// For the menu, and for whoever offers the next update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// The update's id.
    pub update: Option<String>,
    pub outcome: Outcome,
    pub from: Option<String>,
    pub to: Option<String>,
    /// Sentences.
    pub why: Option<String>,
}

fn waiting(home: &Path) -> PathBuf {
    folder(home).join("waiting")
}

/// For the app in place, which shows it. `None` when the helper goes on.
pub fn tell(home: &Path, told: Option<&Told>) {
    let _ = match told {
        Some(t) => rename_in(&waiting(home), t.text.as_bytes()),
        None => std::fs::remove_file(waiting(home)),
    };
}

/// What the helper waits for.
pub fn told(home: &Path) -> Option<String> {
    std::fs::read_to_string(waiting(home)).ok()
}

pub fn report_file(home: &Path) -> PathBuf {
    home.join("update-result.json")
}

/// Every wait of the helper.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The app has this long to end by itself, and then as long after SIGTERM.
    pub quit: Duration,
    pub term: Duration,
    /// Until nobody has a store open, before the backup.
    pub quiet: Duration,
    /// See `healthy`.
    pub whole: Duration,
    pub healthy: Duration,
    pub between: Duration,
    /// Between two tries of what has no limit.
    pub again: Duration,
    /// So long the app is not started again while the user replaces it in the Finder.
    pub by_hand: Duration,
    /// An app that is not whole and has not changed for so long is not being copied any more.
    pub copying: Duration,
    /// The app must have run for so long before the helper leaves.
    pub settled: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        let s = Duration::from_secs;
        Limits {
            quit: s(20),
            term: s(15),
            quiet: s(30),
            whole: super::healthy::WHOLE,
            healthy: super::healthy::LIMIT,
            between: s(1),
            again: s(10),
            by_hand: s(300),
            copying: s(600),
            settled: s(3),
        }
    }
}

pub struct Helper<'a> {
    pub home: &'a Path,
    /// The labels of the two jobs.
    pub app: &'a str,
    pub me: &'a str,
    pub jobs: &'a dyn Jobs,
    pub exchange: Exchange<'a>,
    pub sealed: swap::Sealed<'a>,
    /// How the new app and its tools are, when the app has this process.
    pub seen: &'a dyn Fn(&Plan, i32) -> Seen,
    /// End the tools that the new app started, and no other program.
    pub end_tools: &'a dyn Fn(),
    pub looker: &'a Looker,
    pub limits: Limits,
    /// Where the app belongs. The plan says it too, but it can be gone.
    pub place: &'a Path,
    /// Every tool with its store, as the app in place names them. For when the plan is gone.
    pub stores: &'a dyn Fn() -> Vec<(String, PathBuf)>,
    /// Hears what is waited for, and `None` when it goes on.
    pub waits: &'a dyn Fn(Option<&Told>),
    pub step: super::Step<'a>,
}

/// What is in the way, in sentences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    pub text: String,
    /// Whether an app runs that can show it. If not, only the log has it, and the launcher tells whoever starts a command
    /// that the update is not finished. **Here a message of the helper's own would come in**, if the user wants one.
    pub shown: bool,
}

/// How the helper comes to the journal.
pub enum From {
    /// The app has just signed it over, with the lock if a store changes.
    App(Option<Alone>),
    /// macOS started the helper again.
    CutOff,
}

impl Helper<'_> {
    /// Returns when nothing is left to do. An error is only possible while the journal is not the helper's.
    pub fn run(&self, from: From) -> Result<()> {
        let mut from = from;
        loop {
            let e = match self.once(from) {
                Ok(()) => return Ok(()),
                Err(e) => e,
            };
            // It is not known what is wrong. The app in place may still be able to show it.
            if let Found::There(None) = self.jobs.find(self.app) {
                let _ = self.jobs.restart(self.app);
            }
            self.wait(&format!("An update could not be finished yet: {e}"));
            from = From::CutOff;
        }
    }

    fn wait(&self, text: &str) {
        let told = Told {
            text: text.to_owned(),
            shown: matches!(self.jobs.find(self.app), Found::There(Some(_))),
        };
        (self.waits)(Some(&told));
        std::thread::sleep(self.limits.again);
    }

    fn once(&self, from: From) -> Result<()> {
        let j = journal::read(self.home)?;
        if j.owner == Owner::App {
            // Cleared, or never signed over. Whether the app still wants this helper is for the caller to know.
            return self.remove_me();
        }
        let run = Run {
            h: self,
            pen: Pen::take(self.home, Owner::Helper)?,
            plan: Plan::read(self.home, j.update.as_deref()),
            j,
        };
        match from {
            From::App(lock) if run.j.state == State::Holding && run.plan.is_some() => {
                run.forward(lock)
            }
            other => {
                // It may hold the lock, which is taken again where it is needed.
                drop(other);
                run.after_a_stop()
            }
        }
    }

    fn remove_me(&self) -> Result<()> {
        // This ends the process, too.
        self.jobs.remove(self.me)
    }
}

/// What the end has to know.
#[derive(Default)]
struct Left {
    /// The app that handed the update over is known to have ended. So one that runs now is a new process.
    ended: bool,
    /// The other app is kept.
    keep: bool,
}

/// How many files there are in it, and how many bytes. Changes while it is being copied.
fn size(at: &Path) -> (u64, u64) {
    let (mut files, mut bytes) = (0, 0);
    for e in std::fs::read_dir(at).into_iter().flatten().flatten() {
        let Ok(m) = e.metadata() else { continue };
        let (f, b) = if m.is_dir() {
            size(&e.path())
        } else {
            (0, m.len())
        };
        files += f + 1;
        bytes += b;
    }
    (files, bytes)
}

struct Run<'a> {
    h: &'a Helper<'a>,
    pen: Pen,
    plan: Option<Plan>,
    j: Journal,
}

impl Run<'_> {
    fn plan(&self) -> Result<&Plan> {
        self.plan
            .as_ref()
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "the plan of this update is gone"))
    }

    fn step(&self, s: &str) {
        (self.h.step)(s)
    }

    fn in_place(&self) -> Result<InPlace> {
        let p = self.plan()?;
        swap::in_place(&p.at, &p.old, &p.code, &p.new, self.h.sealed)
    }

    /// Steps 3 to 6.
    fn forward(&self, lock: Option<Alone>) -> Result<()> {
        let later = |why: String| (Outcome::TryLater, Some(why));
        let plan = self.plan()?;
        if !self.app_ended(true) {
            // It may quit a moment from now, so it does not count as an app that runs.
            return self.end(lock, later("Millryte did not quit".into()), Left::default());
        }
        self.step("app ended");
        if let Some(l) = &lock {
            self.pen.insist(|p| p.write(State::BackingUp))?;
            self.step("backing up");
            if let Err(why) = self.back_up(l, plan) {
                return self.finish(lock, later(why));
            }
            self.step("backed up");
        }
        self.pen.insist(|p| p.write(State::Ready))?;
        self.step("ready");
        // Both can have changed since the app looked.
        let fine = (self.h.sealed)(&plan.other).is_some() && swap::can_be_taken_back(&plan.other)?;
        if !fine || self.in_place()? != InPlace::Old || !self.app_ended(true) {
            return self.finish(lock, later("Something changed one of the two apps".into()));
        }
        if let Err(e) = (self.h.exchange)(&plan.at, &plan.other) {
            // It may have been made all the same.
            if self.in_place()? != InPlace::New {
                return self.finish(lock, self.refused(&e));
            }
        }
        self.step("exchanged");
        self.pen.insist(|p| p.swapped(State::Swapped))?;
        self.step("swapped");
        self.check(lock)
    }

    fn refused(&self, e: &Error) -> (Outcome, Option<String>) {
        let old = self.j.from.as_deref().unwrap_or("the old one");
        let still = format!("version {old} is still in place and nothing has changed");
        if swap::refused(e) {
            let why = format!(
                "macOS did not let Millryte replace itself, so {still}. Allow it in System Settings, Privacy & Security, App \
                 Management, and then update again."
            );
            (Outcome::Refused, Some(why))
        } else {
            let why = format!("The app could not be replaced, so {still}: {e}.");
            (Outcome::TryLater, Some(why))
        }
    }

    fn back_up(&self, lock: &Alone, plan: &Plan) -> std::result::Result<(), String> {
        let paths: Vec<PathBuf> = plan.stores.iter().map(|(_, p)| p.clone()).collect();
        let until = Instant::now() + self.h.limits.quiet;
        let quiet = loop {
            match self.h.looker.look(lock, &paths, super::look::LIMIT) {
                Ok(q) => break q,
                Err(e) if Instant::now() > until => return Err(CalledOff::from(e).to_string()),
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        };
        store::back_up(self.h.home, &plan.id, &plan.stores, &quiet)
            .map(|_| ())
            .map_err(|e| format!("The backup could not be made: {e}"))
    }

    /// Step 6. The new app is in place, and the journal says `swapped`.
    fn check(&self, lock: Option<Alone>) -> Result<()> {
        let plan = self.plan()?;
        let l = &self.h.limits;
        let mut watch = Watch::new(Time::now(), l.whole, l.healthy);
        let _ = self.h.jobs.restart(self.h.app);
        self.step("new app started");
        let mut down = 0;
        let why = loop {
            let from = Time::now();
            let seen = match self.h.jobs.find(self.h.app) {
                Found::There(Some(pid)) => {
                    down = 0;
                    (self.h.seen)(plan, pid)
                }
                _ => {
                    // An app that the user quit is not started again by macOS.
                    down += 1;
                    if down % 3 == 0 {
                        let _ = self.h.jobs.restart(self.h.app);
                    }
                    Seen::Bad("The new version did not stay running".into())
                }
            };
            match watch.saw(seen, from, Time::now()) {
                Verdict::GoOn => std::thread::sleep(l.between),
                Verdict::Healthy => return self.finish(lock, (Outcome::Worked, None)),
                Verdict::Bad(why) => break (Outcome::Bad, Some(why)),
                Verdict::Later(why) => break (Outcome::TryLater, Some(why)),
            }
        };
        self.step("not healthy");
        // Now, because a stop can lose it. The end writes it again only if it knows more.
        self.report(&why);
        self.pen.insist(|p| p.write(State::GoingBack))?;
        self.step("going back");
        self.back(lock)
    }

    /// Each part can be done again.
    fn back(&self, lock: Option<Alone>) -> Result<()> {
        let plan = self.plan()?;
        self.app_ended(false);
        (self.h.end_tools)();
        self.step("new app ended");
        let old = self.old_in_place()?;
        if !old {
            // Not before the stores that were emptied have their contents again.
            if !plan.stores.is_empty() {
                drop(lock.map(Alone::unlock));
                self.give_up(&self.put_back(&plan.stores))?;
            }
            return self.another(None);
        }
        self.step("old app in place");
        // Also when an earlier try has done so already: it only has to differ.
        self.pen.insist(|p| p.swapped(State::GoingBack))?;
        self.start_old();
        self.step("old app started");
        if plan.stores.is_empty() {
            return self.finish(lock, self.last_report());
        }
        // The next part takes it for itself, as the app does in the helper's place. The journal keeps everybody out.
        if let Some(l) = lock {
            l.unlock();
        }
        let r = self.put_back(&plan.stores);
        if let End::NoBackup { tool, why } = r.run()? {
            self.step("no backup");
            while !self.given_up() {
                self.wait(&format!("The backup of {tool} cannot be used: {why}"));
            }
            self.give_up(&r)?;
        }
        self.finish(None, self.last_report())
    }

    fn put_back<'b>(&'b self, stores: &'b [(String, PathBuf)]) -> Return<'b> {
        Return {
            home: self.h.home,
            stores,
            looker: self.h.looker,
            again: self.h.limits.again,
            waits: self,
            step: self.h.step,
        }
    }

    fn give_up(&self, r: &Return) -> Result<End> {
        let agreed = |tool: &str| {
            Answer::BeginEmpty
                .read(self.h.home, self.id())
                .is_some_and(|(tools, _)| tools.iter().any(|t| t == tool))
        };
        r.give_up(&agreed)
    }

    /// Also when one runs: it can be the new one, from its folder that is somewhere else now.
    fn start_old(&self) {
        while let Err(e) = self.h.jobs.restart(self.h.app) {
            if self.h.jobs.find(self.h.app) == Found::Gone {
                break;
            }
            self.wait(&format!("The previous version could not be started: {e}"));
        }
    }

    fn id(&self) -> Option<&str> {
        self.j.update.as_deref()
    }

    fn given_up(&self) -> bool {
        Answer::GiveUp.read(self.h.home, self.id()).is_some()
    }

    /// False if another app is there, whole, which is not touched. Otherwise it goes on until the old one is in place, for
    /// there is nothing else that it could do. Meanwhile the app in place tells the user.
    fn old_in_place(&self) -> Result<bool> {
        let plan = self.plan()?;
        let (at, other) = (&plan.at, &plan.other);
        let mut nothing_before = false;
        let mut copy: Option<((u64, u64), Instant)> = None;
        loop {
            let now = self.in_place()?;
            let by_hand = self.by_hand();
            // Never put in what is not the old one, or not whole.
            let old = (self.h.sealed)(other).is_some_and(|c| c == plan.code);
            let exchange = || (self.h.exchange)(at, other).map_err(|e| self.not_back(&e));
            let still = |what: Option<((u64, u64), Instant)>| {
                what.is_some_and(|(_, since)| since.elapsed() >= self.h.limits.copying)
            };
            if now == InPlace::Damaged {
                let size = size(at);
                if copy.is_none_or(|(s, _)| s != size) {
                    copy = Some((size, Instant::now()));
                }
            } else {
                copy = None;
            }
            let tried = match now {
                InPlace::Old => return Ok(true),
                InPlace::Another => return Ok(false),
                InPlace::Damaged if !still(copy) => Err(
                    "The app in Applications is not whole. It may still be being copied."
                        .to_owned(),
                ),
                _ if by_hand => {
                    Err("Waiting for the previous version to be put into Applications.".to_owned())
                }
                // The Finder may be in the middle of it: then it is not there for a moment.
                InPlace::Nothing if !nothing_before => {
                    Err("There is no Millryte in Applications.".to_owned())
                }
                // "Keep the new version" would come in here, if the user wants it (DEV-1672).
                _ if !old => Err(self.old_is_gone()),
                InPlace::Nothing => std::fs::rename(other, at).map_err(|e| self.not_back(&e)),
                InPlace::New | InPlace::Damaged => exchange(),
            };
            nothing_before = now == InPlace::Nothing;
            let Err(why) = tried else { continue };
            if self.in_place()? == InPlace::Old {
                return Ok(true);
            }
            self.step("could not go back");
            if now == InPlace::New && !by_hand {
                self.somebody_tells();
            }
            self.wait(&why);
        }
    }

    fn old_is_gone(&self) -> String {
        let old = self.j.from.as_deref().unwrap_or("before");
        format!(
            "The new version cannot be taken back, because the previous one is gone or damaged. Download Millryte {old} and \
             put it into Applications. The update is then finished by itself."
        )
    }

    /// Have the app in place run, so that its menu can say what is in the way. It starts no tool.
    fn somebody_tells(&self) {
        if let Found::There(None) = self.h.jobs.find(self.h.app) {
            let _ = self.h.jobs.restart(self.h.app);
        }
    }

    fn by_hand(&self) -> bool {
        let asked = Answer::ByHand.read(self.h.home, self.id());
        asked.is_some_and(|(_, t)| t.elapsed().is_ok_and(|e| e < self.h.limits.by_hand))
    }

    /// The plan is gone, and the journal says that the exchange may have been made. Which app is the old one is not known any
    /// more, so only the user can end this.
    fn without_a_plan(&self) -> Result<()> {
        while !self.given_up() {
            self.somebody_tells();
            self.step("no plan");
            self.wait(
                "An update was cut off, and the files to finish it are gone. You can give up on it: the version that is in \
                 Applications then stays.",
            );
        }
        if self.j.state == State::GoingBack && !self.j.stores.is_empty() {
            // A store may have been emptied. This writes `done`.
            self.give_up(&self.put_back(&(self.h.stores)()))?;
        }
        let how = "The update was given up. Its files were gone";
        self.end_another(None, how)
    }

    fn not_back(&self, e: &Error) -> String {
        if swap::refused(e) {
            "The new version does not work, and macOS does not let Millryte put the previous one back. Allow it in System \
             Settings, Privacy & Security, App Management. It is then finished by itself."
                .to_owned()
        } else {
            format!("The previous version could not be put back: {e}")
        }
    }

    fn another(&self, lock: Option<Alone>) -> Result<()> {
        let why = "Another copy of Millryte was put in its place during the update. It was left as it is, and so was the \
                   tools' data. A backup from before the update is in the folder backups";
        self.end_another(lock, why)
    }

    /// The app in place is not the one that commands and servers of agents were started from.
    fn end_another(&self, lock: Option<Alone>, why: &str) -> Result<()> {
        let now = self.pen.read()?.state;
        self.pen.insist(|p| p.swapped(now))?;
        let left = Left {
            keep: true,
            ..Left::default()
        };
        self.end(lock, (Outcome::TryLater, Some(why.into())), left)
    }

    fn after_a_stop(&self) -> Result<()> {
        let cut_off = (
            Outcome::TryLater,
            Some("The update was cut off before anything changed".to_owned()),
        );
        match self.j.state {
            State::None | State::Trying | State::Holding | State::BackingUp => {
                // It may just be quitting, and macOS does not start again what ends with 0.
                let ended = self.app_ended(true);
                let left = Left {
                    ended,
                    ..Left::default()
                };
                self.end(None, cut_off, left)
            }
            State::Done => self.after_done(Left::default()),
            _ if self.plan.is_none() => self.without_a_plan(),
            State::Ready => {
                let exchanged = self.in_place()? != InPlace::Old;
                if exchanged && !self.old_in_place()? {
                    return self.another(None);
                }
                if exchanged {
                    self.pen.insist(|p| p.swapped(State::Ready))?;
                }
                // One that runs can be the new one, or be quitting.
                self.app_ended(true);
                self.start_old();
                self.step("old app in place");
                self.finish(None, cut_off)
            }
            State::Swapped => match self.in_place()? {
                InPlace::New => self.check(self.lock()?),
                InPlace::Another => self.another(None),
                InPlace::Old | InPlace::Nothing | InPlace::Damaged => {
                    self.pen.insist(|p| p.write(State::GoingBack))?;
                    self.back(None)
                }
            },
            State::GoingBack => self.back(self.lock()?),
        }
    }

    /// Only if a store changes.
    fn lock(&self) -> Result<Option<Alone>> {
        if self.j.stores.is_empty() {
            return Ok(None);
        }
        let mut lock = Lock::open(self.h.home)?;
        loop {
            match lock.try_alone() {
                Ok(a) => return Ok(Some(a)),
                Err(l) => lock = l,
            }
            std::thread::sleep(lock::TRY);
        }
    }

    /// Whether the app has no process any more. It is given time to end by itself if it was asked to. An app that macOS
    /// starts again meanwhile has nothing to finish, and is asked at once.
    fn app_ended(&self, by_itself: bool) -> bool {
        let l = &self.h.limits;
        let until = Instant::now() + l.quit + l.term * 2;
        let mut quit = if by_itself { l.quit } else { Duration::ZERO };
        let mut now: Option<(i32, Instant, bool)> = None;
        loop {
            match self.h.jobs.find(self.h.app) {
                Found::There(Some(pid)) => {
                    let (since, asked) = match now {
                        Some((p, since, asked)) if p == pid => (since, asked),
                        before => {
                            if before.is_some() {
                                quit = Duration::ZERO;
                            }
                            (Instant::now(), false)
                        }
                    };
                    let waited = since.elapsed();
                    if waited >= quit + l.term {
                        unsafe { libc::kill(pid, libc::SIGKILL) };
                    } else if waited >= quit && !asked {
                        unsafe { libc::kill(pid, libc::SIGTERM) };
                    }
                    now = Some((pid, since, waited >= quit));
                }
                Found::There(None) | Found::Gone => return true,
                Found::Unknown => {}
            }
            if Instant::now() > until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn wait(&self, why: &str) {
        self.h.wait(why)
    }

    /// The app was seen to end before, so one that runs now stays.
    fn finish(&self, lock: Option<Alone>, how: (Outcome, Option<String>)) -> Result<()> {
        let left = Left {
            ended: true,
            keep: false,
        };
        self.end(lock, how, left)
    }

    /// From `done` on there is no way back. The app in place is the one that stays.
    fn end(&self, lock: Option<Alone>, how: (Outcome, Option<String>), left: Left) -> Result<()> {
        // Not before there is an app that can run.
        while let Some(why) = self.no_app() {
            self.step("no app");
            self.wait(&why);
        }
        self.report(&how);
        self.step("reported");
        self.pen.insist(|p| p.write(State::Done))?;
        self.step("done");
        if let Some(l) = lock {
            l.unlock();
        }
        self.after_done(left)
    }

    /// Needs no plan.
    fn after_done(&self, left: Left) -> Result<()> {
        if !left.ended {
            // It may be the one that is just quitting. So it is ended first, and started again.
            self.app_ended(true);
        }
        self.app_runs();
        (self.h.waits)(None);
        self.step("app runs");
        // Best effort. What is left is deleted before the next update.
        if let (Some(p), false) = (&self.plan, left.keep) {
            let _ = std::fs::remove_dir_all(&p.other);
        }
        for a in Answer::ALL {
            let _ = std::fs::remove_file(a.file(self.h.home));
        }
        let _ = std::fs::remove_file(plan_file(self.h.home));
        self.step("deleted");
        self.pen.insist(|p| p.clear())?;
        self.step("cleared");
        self.h.remove_me()
    }

    /// Why no app can run, unless the user has switched Millryte off.
    fn no_app(&self) -> Option<String> {
        let place = self.h.place;
        if (self.h.sealed)(place).is_some() || self.h.jobs.find(self.h.app) == Found::Gone {
            return None;
        }
        let what = if place.exists() {
            "The Millryte in Applications is not whole"
        } else {
            "There is no Millryte in Applications"
        };
        Some(format!(
            "{what}. Download it and put it there. The update is then finished by itself."
        ))
    }

    /// Returns once a whole app has run for a while with one process. It may crash and be started again by macOS; that is no
    /// longer the update's business. But it must not be down.
    fn app_runs(&self) {
        let mut now: Option<(i32, Instant)> = None;
        let began = Instant::now();
        loop {
            match self.h.jobs.find(self.h.app) {
                // The user has switched Millryte off, or removed it.
                Found::Gone => return,
                Found::There(Some(pid)) => {
                    let since = now
                        .filter(|(p, _)| *p == pid)
                        .map_or_else(Instant::now, |n| n.1);
                    if since.elapsed() >= self.h.limits.settled && self.no_app().is_none() {
                        return;
                    }
                    now = Some((pid, since));
                }
                Found::There(None) => {
                    now = None;
                    if let Err(e) = self.h.jobs.restart(self.h.app) {
                        self.wait(&format!("Millryte could not be started: {e}"));
                    }
                }
                Found::Unknown => {}
            }
            if began.elapsed() > self.h.limits.healthy {
                let why = self.no_app();
                self.wait(&why.unwrap_or("Millryte does not stay running.".into()));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Best effort: it never holds anything up.
    fn report(&self, (outcome, why): &(Outcome, Option<String>)) {
        let r = Report {
            update: self.j.update.clone(),
            outcome: *outcome,
            from: self.j.from.clone(),
            to: self.j.to.clone(),
            why: why.clone(),
        };
        if let Err(e) = whole(&report_file(self.h.home), &r) {
            eprintln!("millryte: how the update ended could not be written: {e}: {r:?}");
        }
    }

    /// Why it goes back, as it was written when that was decided.
    fn last_report(&self) -> (Outcome, Option<String>) {
        let read = || -> Result<Report> {
            Ok(serde_json::from_slice(&std::fs::read(report_file(
                self.h.home,
            ))?)?)
        };
        match read() {
            Ok(r) if r.outcome != Outcome::Worked && r.update == self.j.update => {
                (r.outcome, r.why)
            }
            _ => (
                Outcome::TryLater,
                Some("The new version was taken back".into()),
            ),
        }
    }
}

impl super::restore::Hears for Run<'_> {
    fn waits(&self, w: &Waits) {
        let told = Told {
            text: sentence(w),
            shown: matches!(self.h.jobs.find(self.h.app), Found::There(Some(_))),
        };
        (self.h.waits)(Some(&told));
    }

    fn kept(&self, tool: &str, at: &Path) {
        let at = at.display();
        eprintln!("millryte: {tool}'s data as the new version left it is in {at}");
    }
}

fn sentence(w: &Waits) -> String {
    match w {
        Waits::Lock => "Waiting for a command that is still running".into(),
        Waits::Open(e) => CalledOff::from(e.clone()).to_string(),
        Waits::Store { tool, why } => {
            format!("The data of {tool} could not be put back yet: {why}")
        }
    }
}
