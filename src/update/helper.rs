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
use super::look::{Looker, NotQuiet};
use super::restore::{End, Return, Waits};
use super::sessions::Holding;
use super::store::{self, Problem};
use super::swap::{self, App, Exchange, InPlace};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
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
    /// The stores that change version, or may.
    pub stores: Vec<(String, PathBuf)>,
    /// The tools that were healthy before, and must be again.
    pub tools: Vec<String>,
    /// Those that were broken before.
    #[serde(default)]
    pub unchecked: Vec<String>,
}

pub fn folder(home: &Path) -> PathBuf {
    home.join("update")
}

fn plan_file(home: &Path) -> PathBuf {
    folder(home).join("plan.json")
}

/// The user's answers, each a file that the menu writes. The first line is the update's id, so that an old answer is never
/// taken for one to a new question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// Keep the new version, although it did not pass its check. No data is put back.
    Keep,
    /// Go on without a backup that cannot be used. The tool of that store then refuses it.
    GiveUp,
    /// These tools may begin with an empty store, because nothing is left of their data. A name in each line.
    BeginEmpty,
    /// The user goes to put an app into Applications by hand: the previous version, or a downloaded one. Written before the app quits for that: the Finder does not
    /// replace an app that is open.
    ByHand,
}

impl Answer {
    const ALL: [Answer; 4] = [
        Answer::Keep,
        Answer::GiveUp,
        Answer::BeginEmpty,
        Answer::ByHand,
    ];

    fn file(self, home: &Path) -> PathBuf {
        folder(home).join(match self {
            Answer::Keep => "keep",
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

    fn about(self, home: &Path) -> Option<String> {
        let text = std::fs::read_to_string(self.file(home)).ok()?;
        text.lines().next().map(str::to_owned)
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

pub(super) fn whole(at: &Path, what: &impl Serialize) -> Result<()> {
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
    /// The new version did not pass its check, and the user kept it.
    Kept,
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
    /// If the new version stays: the tools of which nobody knows whether it works for them.
    #[serde(default)]
    pub unchecked: Vec<String>,
    /// If it was taken back: the tools whose data was put back, and where the copy is of what each held just before.
    #[serde(default)]
    pub kept: Vec<(String, PathBuf)>,
    /// The old version is back, and every store holds what it held before the update. A helper from before this was written does
    /// not say so.
    #[serde(default)]
    pub safe: bool,
    /// If that was why: who had a store open. `why` says it, too, with numbers only.
    #[serde(default)]
    pub open: Option<Holding>,
}

impl Report {
    /// Of a version that failed on the copies, so no helper has seen it.
    pub fn not_begun(to: &str, why: &str) -> Report {
        Report {
            update: None,
            outcome: Outcome::Bad,
            from: Some(crate::version()),
            to: Some(to.into()),
            why: Some(why.into()),
            unchecked: vec![],
            kept: vec![],
            safe: true,
            open: None,
        }
    }

    pub fn read(home: &Path) -> Option<Report> {
        serde_json::from_slice(&std::fs::read(report_file(home)).ok()?).ok()
    }

    /// Best effort.
    pub fn write(&self, home: &Path) {
        if let Err(e) = self.put(home) {
            crate::tell!("millryte: how the update ended could not be written: {e}: {self:?}");
        }
    }

    pub fn put(&self, home: &Path) -> Result<()> {
        // It was for one more try, and this is how that one ended.
        match std::fs::remove_file(again_file(home)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        whole(&report_file(home), self)
    }
}

/// `floor`, `floor and rulebook`, `floor, rulebook and drafting-desk`.
pub fn and(all: &[String]) -> String {
    match all {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// Which folder it is. Another app at the same place is another one.
fn which(app: &Path) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(app).map_or((0, 0), |m| (m.dev(), m.ino()))
}

fn waiting(home: &Path) -> PathBuf {
    folder(home).join("waiting.json")
}

/// For the app in place, which shows it with the answers. `None` when the helper goes on.
pub fn tell(home: &Path, told: Option<&Told>) {
    let _ = match told {
        Some(t) => whole(&waiting(home), t),
        None => std::fs::remove_file(waiting(home)),
    };
}

/// What the helper waits for. Everything that a menu needs is in it, because the journal can have a later format than this app
/// can read.
pub fn told(home: &Path) -> Option<Told> {
    serde_json::from_slice(&std::fs::read(waiting(home)).ok()?).ok()
}

/// What an update that is over, or was called off, leaves in its folder. Best effort: with another id it counts for nothing.
pub fn forget(home: &Path) {
    for a in Answer::ALL {
        let _ = std::fs::remove_file(a.file(home));
    }
    let files = [
        plan_file(home),
        waiting(home),
        super::message::file(home),
        super::handover::socket(home),
    ];
    for f in files {
        let _ = std::fs::remove_file(f);
    }
}

pub fn report_file(home: &Path) -> PathBuf {
    home.join("update-result.json")
}

/// The version that did not work and that the user wants to try again.
pub fn again_file(home: &Path) -> PathBuf {
    home.join("update-again")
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
    /// So long it tries to write how the update ended, once the app and the tools run.
    pub late: Duration,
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
            by_hand: s(600),
            copying: s(600),
            settled: s(3),
            late: s(10),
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
    /// Whether an app is whole, but not ours.
    pub foreign: &'a dyn Fn(&Path) -> bool,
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
    /// Writes how the update ended.
    pub put: &'a dyn Fn(&Report) -> Result<()>,
    /// For what only has to be in the log.
    pub log: &'a dyn Fn(&str),
    pub step: super::Step<'a>,
}

/// What is in the way.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Told {
    /// The update's id, for the answer.
    pub update: Option<String>,
    /// The version that helps if the user downloads it.
    pub version: Option<String>,
    /// Sentences.
    pub text: String,
    /// What the user can decide now.
    pub answers: Vec<Answer>,
    /// The tools that `GiveUp` and `BeginEmpty` are about.
    #[serde(default)]
    pub tools: Vec<String>,
    /// Every store is whole, or there is a whole backup of it.
    pub safe: bool,
    /// The user is just putting an app into Applications.
    #[serde(default)]
    pub by_hand: bool,
    /// Why the new version did not pass its check, for `Keep`. None if the check was cut off.
    #[serde(default)]
    pub bad: Option<String>,
    /// There is a backup from before the update, because a store changed version.
    #[serde(default)]
    pub backup: bool,
    /// Where the previous version is, for `ByHand`.
    #[serde(default)]
    pub other: Option<PathBuf>,
    /// macOS did not allow the exchange. The user can, in System Settings.
    #[serde(default)]
    pub refused: bool,
    /// Who has a store open, if it waits for that. `text` says it, too, with numbers only, because it is also for the log.
    #[serde(default)]
    pub open: Option<Holding>,
}

impl Told {
    /// The user has decided. An error if the helper does not ask that any more.
    pub fn answer(&self, home: &Path, a: Answer) -> Result<()> {
        let now = told(home).filter(|t| t.update == self.update && t.tools == self.tools);
        let id = now
            .filter(|t| t.answers.contains(&a))
            .and_then(|t| t.update);
        let id = id.ok_or_else(|| Error::other("the update does not wait for that any more"))?;
        // Those that were agreed to before stay so: after a stop the helper asks for each of them again.
        let mut tools = a.read(home, Some(&id)).map_or(vec![], |(l, _)| l);
        tools.extend(self.tools.clone());
        let lines: Vec<&str> = tools.iter().map(String::as_str).collect();
        a.write(home, &id, &lines)
    }
}

/// How the helper comes to the journal.
pub enum From {
    /// The app has just signed it over, with the lock if a store changes.
    App(Option<Alone>),
    /// macOS started the helper again.
    CutOff,
}

/// The user has agreed to these words.
const FOREIGN: &str = "This copy of Millryte is not from Deverge.";

/// Why the app is started.
enum Start {
    /// Its menu can then say what is in the way. Nothing happens if it runs. `known` is a click that was about an app that is
    /// not there any more.
    Tells { known: Option<SystemTime> },
    /// It is to be checked, or it stays. One that runs is ended first: it can be the other version. No click counts: before the
    /// check nothing was offered, and with the app that stays there is nothing left to replace.
    Works,
}

impl Helper<'_> {
    /// Returns when nothing is left to do. An error is only possible while the journal is not the helper's.
    pub fn run(&self, from: From) -> Result<()> {
        let mut from = from;
        let mut tries = 0;
        loop {
            let e = match self.once(from) {
                Ok(()) => return Ok(()),
                Err(e) => e,
            };
            from = From::CutOff;
            // The update is over, and only this job is left. The app is the user's again: they may have quit it. macOS starts no
            // job again that ends well. At the next login, or before the next update, it is removed.
            if journal::read(self.home).is_ok_and(|j| j.owner == Owner::App) {
                tries += 1;
                if tries == 3 {
                    crate::tell!(
                        "millryte: the update is over, but its job could not be removed: {e}"
                    );
                    return Ok(());
                }
                std::thread::sleep(self.limits.again);
                continue;
            }
            // It is not known what is wrong. The app in place may still be able to show it.
            let _ = self.start(Start::Tells { known: None });
            self.wait(&format!("An update could not be finished yet: {e}"));
        }
    }

    /// **The only place that starts the app.** An app that only has something to tell is never started when the user has quit it
    /// to replace it. That is asked last, after the app was seen to be down: the menu writes the click before the app quits, so
    /// it is there by then. So nothing about the click may be looked up before and handed in.
    fn start(&self, why: Start) -> Result<()> {
        if let Start::Tells { known } = why {
            if self.jobs.find(self.app) != Found::There(None) {
                return Ok(());
            }
            let click = self.clicked();
            if click.is_some() && click != known {
                return Ok(());
            }
        }
        self.jobs.restart(self.app)
    }

    /// When the user quit the app to replace it, as long as that counts.
    fn clicked(&self) -> Option<SystemTime> {
        let update = match journal::read(self.home) {
            Ok(j) => j.update,
            // Then the click says itself which update it is about.
            Err(_) => Answer::ByHand.about(self.home),
        };
        let asked = Answer::ByHand.read(self.home, update.as_deref());
        asked.map(|(_, t)| t).filter(|&t| {
            // The user has opened it again, or logged in. It is in the way of the Finder then, and has to offer the same again. One
            // that is just quitting began before.
            if let Found::There(Some(pid)) = self.jobs.find(self.app) {
                if super::started::began(pid).is_some_and(|b| b > t) {
                    return false;
                }
            }
            // After a restart of the Mac, macOS has started the app already.
            let since_start = SystemTime::now() - Time::now().all;
            t > since_start && t.elapsed().is_ok_and(|e| e < self.limits.by_hand)
        })
    }

    fn wait(&self, text: &str) {
        let j = journal::read(self.home).ok();
        self.waits_for(Told {
            update: j.as_ref().and_then(|j| j.update.clone()),
            version: j.and_then(|j| j.from),
            text: text.to_owned(),
            safe: true,
            ..Told::default()
        });
    }

    fn waits_for(&self, told: Told) {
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
            unwritten: RefCell::default(),
            open: RefCell::default(),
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
    /// The data from before the update is in its place again.
    back: bool,
}

impl Left {
    fn ended() -> Left {
        Left {
            ended: true,
            keep: false,
            back: false,
        }
    }
}

/// Which app is in place in the end.
enum Stays {
    /// The one from before the update, or any that is older than the new one: it gets the data from before the update.
    Old(Left),
    /// The new one, because the user said so.
    Kept,
    /// One that is later than the new one. It upgrades the data itself, so they stay as they are.
    Newer,
}

/// Whether version `a` is later than `b`. By its numbers; anything after them counts for nothing.
pub(super) fn newer(a: &str, b: &str) -> bool {
    let n = |v: &str| -> Vec<u64> {
        let plain = v.split(['-', '+']).next().unwrap_or_default();
        plain.split('.').map(|p| p.parse().unwrap_or(0)).collect()
    };
    n(a) > n(b)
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
    /// What was to be written last of how the update ends, if that failed.
    unwritten: RefCell<Option<Report>>,
    /// Who had a store open, if the update was called off for that.
    open: RefCell<Option<Holding>>,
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

    /// Which app is in place. Without a plan, its version says it. A copy of the new version that the user put there is the
    /// new one, too.
    fn in_place(&self) -> Result<InPlace> {
        let is = |v: &Option<String>, a: &App| v.as_deref() == Some(a.version.as_str());
        let place = self.h.place;
        if let Some(p) = &self.plan {
            let now = swap::in_place(&p.at, &p.old, &p.code, &p.new, self.h.sealed)?;
            let new = now == InPlace::Another && is(&self.j.to, &App::at(place)?);
            return Ok(if new { InPlace::New } else { now });
        }
        if !place.try_exists()? {
            return Ok(InPlace::Nothing);
        }
        if (self.h.sealed)(place).is_none() {
            return Ok(InPlace::Damaged);
        }
        let app = App::at(place)?;
        Ok(if is(&self.j.from, &app) {
            InPlace::Old
        } else if is(&self.j.to, &app) {
            InPlace::New
        } else {
            InPlace::Another
        })
    }

    /// Where the other app is, and whether it is the old one, whole.
    fn other(&self) -> (PathBuf, bool) {
        match &self.plan {
            Some(p) => {
                let whole = (self.h.sealed)(&p.other).is_some_and(|c| c == p.code);
                (p.other.clone(), whole)
            }
            None => {
                let at = super::begin::new_app(self.h.home);
                let whole = (self.h.sealed)(&at).is_some()
                    && App::at(&at).is_ok_and(|a| Some(a.version) == self.j.from);
                (at, whole)
            }
        }
    }

    /// The stores that change version.
    fn stores(&self) -> Vec<(String, PathBuf)> {
        match &self.plan {
            Some(p) => p.stores.clone(),
            None if self.j.stores.is_empty() => vec![],
            None => (self.h.stores)(),
        }
    }

    /// The same, but never none when the journal names some. Without a plan the app in place has to say where they are.
    fn known_stores(&self) -> Result<Vec<(String, PathBuf)>> {
        let version = || App::at(self.h.place).ok().map(|a| a.version);
        let before = version();
        loop {
            let stores = self.stores();
            if !stores.is_empty() || self.j.stores.is_empty() {
                return Ok(stores);
            }
            self.step("stores not known");
            let mut answers = vec![];
            if !self.by_hand() {
                self.somebody_tells(None);
                answers.push(Answer::ByHand);
            }
            let text = format!(
                "The Millryte in Applications does not say where the tools' data is, so it could not be put back. {}",
                self.download()
            );
            self.h.waits_for(self.told(text, answers));
            // Another app: which data it gets is decided again.
            if version() != before {
                return Err(Error::other("another Millryte was put in its place"));
            }
        }
    }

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
        let mut named = super::look::Named::default();
        let quiet = loop {
            match self.h.looker.look(lock, &paths, super::look::LIMIT) {
                Ok(q) => break q,
                Err(e) => {
                    let e = named.of(&e).unwrap_or(e);
                    if Instant::now() > until {
                        if let NotQuiet::Open(open) = &e {
                            let whose = self.h.looker.holding(open, self.h.home, &plan.stores);
                            self.open.replace(Some(whose));
                        }
                        return Err(e.to_string());
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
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
        let _ = self.h.start(Start::Works);
        self.step("new app started");
        let mut down = 0;
        let why = loop {
            let from = Time::now();
            let seen = match self.h.jobs.find(self.h.app) {
                Found::There(Some(pid)) => {
                    down = 0;
                    (self.h.seen)(plan, pid)
                }
                Found::Gone => Seen::Later("Millryte was switched off during the check".into()),
                _ => {
                    // An app that the user quit is not started again by macOS.
                    down += 1;
                    if down % 3 == 0 {
                        let _ = self.h.start(Start::Works);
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
        self.report(&why, None);
        self.pen.insist(|p| p.write(State::GoingBack))?;
        self.step("going back");
        self.back(lock)
    }

    /// Each part can be done again.
    fn back(&self, lock: Option<Alone>) -> Result<()> {
        self.app_ended(false);
        (self.h.end_tools)();
        self.step("new app ended");
        let stays = self.goes_back()?;
        // The next part takes it for itself, as the app does in the helper's place. The journal keeps everybody out.
        if let Some(l) = lock {
            l.unlock();
        }
        let left = match stays {
            Stays::Old(left) => left,
            Stays::Kept | Stays::Newer => {
                let stores = self.known_stores()?;
                let r = self.put_back(&stores);
                // Not before the stores that were emptied have their contents again.
                if !stores.is_empty() {
                    self.give_up(&r)?;
                }
                return self.end_another(stays);
            }
        };
        self.step("old app in place");
        // Also when an earlier try has done so already: it only has to differ.
        self.pen.insist(|p| p.swapped(State::GoingBack))?;
        // The user can have quit it to replace it, and it is still the one that does not say where the stores are.
        let unknown = self.stores().is_empty() && !self.j.stores.is_empty();
        if unknown {
            // One that runs can be the new one.
            self.app_ended(false);
            self.somebody_tells(None);
        } else {
            self.start_old();
        }
        self.step("old app started");
        let stores = self.known_stores()?;
        let r = self.put_back(&stores);
        if !stores.is_empty() {
            if let End::NoBackup { tools, why } = r.run()? {
                self.step("no backup");
                // Another backup can have gone bad since the user agreed.
                let agreed = || {
                    self.answer(Answer::GiveUp)
                        .is_some_and(|(agreed, _)| tools.iter().all(|t| agreed.contains(t)))
                };
                while !agreed() {
                    let text = match &tools[..] {
                        [tool] => format!(
                            "The backup of {tool} cannot be used: {why}. If you give up on it, {tool} does not start until \
                             there is a new version of Millryte. The other tools do, and nothing is deleted."
                        ),
                        _ => format!(
                            "The backups of {} cannot be used: {why}. If you give up on them, these tools do not start until \
                             there is a new version of Millryte. The others do, and nothing is deleted.",
                            and(&tools)
                        ),
                    };
                    let mut told = self.told(text, vec![Answer::GiveUp]);
                    told.safe = false;
                    told.tools = tools.clone();
                    self.h.waits_for(told);
                }
                self.give_up(&r)?;
            }
        }
        self.end(None, self.last_report(), Left { back: true, ..left })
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
            self.answer(Answer::BeginEmpty)
                .is_some_and(|(tools, _)| tools.iter().any(|t| t == tool))
        };
        r.give_up(&agreed)
    }

    /// Also when one runs: it can be the new one, from its folder that is somewhere else now.
    fn start_old(&self) {
        while let Err(e) = self.h.start(Start::Works) {
            if self.h.jobs.find(self.h.app) == Found::Gone {
                break;
            }
            self.wait(&format!("The previous version could not be started: {e}"));
        }
    }

    fn answer(&self, a: Answer) -> Option<(Vec<String>, SystemTime)> {
        a.read(self.h.home, self.j.update.as_deref())
    }

    fn told(&self, text: String, answers: Vec<Answer>) -> Told {
        Told {
            update: self.j.update.clone(),
            version: self.wanted(),
            text,
            answers,
            safe: true,
            by_hand: self.by_hand(),
            backup: !self.j.stores.is_empty(),
            ..Told::default()
        }
    }

    /// Whether this app is older than the new version, and so may not read what that one left. It gets the backup. A later one
    /// reads both.
    fn reads_old_stores(&self) -> Result<bool> {
        let now = App::at(self.h.place)?.version;
        Ok(self.j.to.as_deref().is_some_and(|to| newer(to, &now)))
    }

    /// Goes on until an app is in place that can stay. Meanwhile the app in place tells the user what is in the way.
    fn goes_back(&self) -> Result<Stays> {
        let at = self.h.place;
        let mut nothing_before = false;
        let mut copy: Option<((u64, u64), Instant)> = None;
        // The app that the user quit to replace it, and when. A later click is about the one that is there then.
        let mut quit: Option<(SystemTime, (u64, u64))> = None;
        loop {
            let now = self.in_place()?;
            let click = self.clicked();
            let by_hand = click.is_some_and(|click| {
                // Once another one is there, that one is looked at like any other.
                let is = which(at);
                if quit.is_none_or(|(when, _)| when != click) {
                    quit = Some((click, is));
                }
                now != InPlace::New || quit == Some((click, is))
            });
            // Never put in what is not the old one, or not whole.
            let (other, old) = self.other();
            let refused = std::cell::Cell::new(false);
            let not_back = |e: Error| {
                refused.set(swap::refused(&e));
                self.not_back(&e)
            };
            let exchange = || (self.h.exchange)(at, &other).map_err(not_back);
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
            // Offered only if it can run.
            let whole = now == InPlace::New && (self.h.sealed)(at).is_some();
            let tried = match now {
                InPlace::Old => return Ok(Stays::Old(Left::ended())),
                InPlace::Another if self.reads_old_stores()? => {
                    // The other app stays, too: it may be the one that the user wants next.
                    let keep = true;
                    return Ok(Stays::Old(Left {
                        ended: true,
                        keep,
                        back: false,
                    }));
                }
                InPlace::Another => return Ok(Stays::Newer),
                InPlace::Damaged if !still(copy) && (self.h.foreign)(at) => Err(FOREIGN.to_owned()),
                InPlace::Damaged if !still(copy) => Err(
                    "The app in Applications is not whole. It may still be being copied."
                        .to_owned(),
                ),
                _ if whole && self.answer(Answer::Keep).is_some() => return Ok(Stays::Kept),
                _ if by_hand => {
                    Err("Waiting for the previous version to be put into Applications.".to_owned())
                }
                // The Finder may be in the middle of it: then it is not there for a moment.
                InPlace::Nothing if !nothing_before => {
                    Err("There is no Millryte in Applications.".to_owned())
                }
                _ if !old => Err(self.old_is_gone()),
                InPlace::Nothing => std::fs::rename(&other, at).map_err(not_back),
                InPlace::New | InPlace::Damaged => exchange(),
            };
            nothing_before = now == InPlace::Nothing;
            let Err(why) = tried else { continue };
            if self.in_place()? == InPlace::Old {
                return Ok(Stays::Old(Left::ended()));
            }
            self.step("could not go back");
            let mut answers = vec![];
            if now == InPlace::New && !by_hand {
                self.somebody_tells(click);
                if whole {
                    answers.push(Answer::Keep);
                }
                // Also without the old one: the text then says to download it, and the Finder does not replace an app that is open.
                answers.push(Answer::ByHand);
            }
            // First what was wrong with the new version, because that is what the user decides about.
            let bad = self.not_passed().filter(|_| whole);
            let said = bad.as_ref().map(|b| {
                let to = self.j.to.as_deref().unwrap_or_default();
                format!(
                    "Version {to} did not pass its check: {}. ",
                    b.trim_end_matches('.')
                )
            });
            let mut told = self.told(said.unwrap_or_default() + &why, answers);
            told.bad = bad;
            told.other = old.then(|| other.clone());
            told.refused = refused.get();
            told.by_hand = by_hand;
            self.h.waits_for(told);
        }
    }

    fn old_is_gone(&self) -> String {
        format!(
            "The previous version is gone or damaged, so it cannot be put back. {}",
            self.download()
        )
    }

    /// The version whose data the stores hold in the end.
    fn wanted(&self) -> Option<String> {
        let r = self.written();
        let stays = r.is_some_and(|r| matches!(r.outcome, Outcome::Worked | Outcome::Kept));
        let v = if stays { &self.j.to } else { &self.j.from };
        v.clone()
    }

    fn download(&self) -> String {
        let v = self.wanted().unwrap_or_default();
        format!("Download Millryte {v} and put it into Applications. The update is then finished by itself.")
    }

    /// Have the app in place run, so that its menu can say what is in the way. It starts no tool.
    fn somebody_tells(&self, known: Option<SystemTime>) {
        let _ = self.h.start(Start::Tells { known });
    }

    fn clicked(&self) -> Option<SystemTime> {
        self.h.clicked()
    }

    fn by_hand(&self) -> bool {
        self.clicked().is_some()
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

    /// An app stays that is not the one from before the update, and so do the tools' data.
    fn end_another(&self, stays: Stays) -> Result<()> {
        let how = match stays {
            Stays::Kept => {
                let why = match self.not_passed() {
                    Some(bad) => format!("You kept this version, although it did not pass its check. {bad}"),
                    None => "You kept this version. Its check was cut off.".to_owned(),
                };
                (Outcome::Kept, why)
            }
            _ => (
                Outcome::TryLater,
                "Another copy of Millryte was put in its place during the update. It was left as it is, and so was the \
                 tools' data. A backup from before the update is in the folder backups"
                    .to_owned(),
            ),
        };
        // It is not the one that commands and servers of agents were started from.
        let now = self.pen.read()?.state;
        self.pen.insist(|p| p.swapped(now))?;
        let (ended, keep, back) = (false, true, false);
        self.end(None, (how.0, Some(how.1)), Left { ended, keep, back })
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
            State::Ready => {
                let mut left = Left::ended();
                if self.in_place()? != InPlace::Old {
                    left = match self.goes_back()? {
                        Stays::Old(left) => left,
                        other => return self.end_another(other),
                    };
                    self.pen.insist(|p| p.swapped(State::Ready))?;
                }
                // One that runs can be the new one, or be quitting.
                self.app_ended(true);
                self.start_old();
                self.step("old app in place");
                self.end(None, cut_off, left)
            }
            State::Swapped => match self.in_place()? {
                InPlace::New if self.plan.is_some() => self.check(self.lock()?),
                // Which tools must be healthy is not known without a plan, so it is not checked, and goes back.
                _ => {
                    self.pen.insist(|p| p.write(State::GoingBack))?;
                    self.back(self.lock()?)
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
        self.h.waits_for(self.told(why.to_owned(), vec![]));
    }

    /// The app was seen to end before, so one that runs now stays.
    fn finish(&self, lock: Option<Alone>, how: (Outcome, Option<String>)) -> Result<()> {
        self.end(lock, how, Left::ended())
    }

    /// From `done` on there is no way back. The app in place is the one that stays.
    fn end(&self, lock: Option<Alone>, how: (Outcome, Option<String>), left: Left) -> Result<()> {
        // Not before there is an app that can run.
        while let Some(why) = self.no_app() {
            self.step("no app");
            self.wait(&why);
        }
        match how.0 {
            Outcome::Worked => store::protect_no_longer(self.h.home),
            Outcome::Kept if !self.stores().is_empty() => {
                if let Err(e) =
                    store::protect(self.h.home, self.j.update.as_deref().unwrap_or("none"))
                {
                    crate::tell!(
                        "millryte: the backup from before the update could not be marked: {e:?}"
                    );
                }
            }
            _ => {}
        }
        self.report(&how, left.back.then(|| self.were_kept()));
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
        self.write_late();
        // Best effort. What is left is deleted before the next update.
        if let (Some(p), false) = (&self.plan, left.keep || self.waits_again()) {
            let _ = std::fs::remove_dir_all(&p.other);
        }
        forget(self.h.home);
        self.step("deleted");
        self.pen.insist(|p| p.clear())?;
        self.step("cleared");
        self.h.remove_me()
    }

    /// Whether the other app is the new version, and nothing was found to be wrong with it. Then the app offers it again: one
    /// that came as a file would be gone otherwise. The app checks it before that. Read from the disk, because the helper can
    /// have been started again since.
    fn waits_again(&self) -> bool {
        let fine = |r: Report| matches!(r.outcome, Outcome::Refused | Outcome::TryLater);
        let new = |p: &Plan| App::at(&p.other).is_ok_and(|a| a.version == p.new.version);
        self.written().is_some_and(fine) && self.plan.as_ref().is_some_and(new)
    }

    /// Why no app can run, unless the user has switched Millryte off.
    fn no_app(&self) -> Option<String> {
        let place = self.h.place;
        if (self.h.sealed)(place).is_some() || self.h.jobs.find(self.h.app) == Found::Gone {
            return None;
        }
        let what = if (self.h.foreign)(place) {
            FOREIGN.trim_end_matches('.')
        } else if place.exists() {
            "The Millryte in Applications is not whole"
        } else {
            "There is no Millryte in Applications"
        };
        Some(format!("{what}. {}", self.download()))
    }

    /// Returns once a whole app has run for a while with one process. It may crash and be started again by macOS; that is no
    /// longer the update's business. But it must not be down.
    fn app_runs(&self) {
        let l = &self.h.limits;
        let mut now: Option<(i32, Instant)> = None;
        let (mut next, mut pause) = (Instant::now(), l.settled.min(Duration::from_secs(1)));
        let mut say = Instant::now() + l.healthy;
        loop {
            match self.h.jobs.find(self.h.app) {
                // The user has switched Millryte off, or removed it.
                Found::Gone => return,
                Found::There(Some(pid)) => {
                    let since = now
                        .filter(|(p, _)| *p == pid)
                        .map_or_else(Instant::now, |n| n.1);
                    if since.elapsed() >= l.settled && self.no_app().is_none() {
                        return;
                    }
                    now = Some((pid, since));
                }
                Found::There(None) => {
                    now = None;
                    // Not again and again at once: each crash can cost macOS a report.
                    if Instant::now() >= next {
                        if let Err(e) = self.h.start(Start::Works) {
                            self.wait(&format!("Millryte could not be started: {e}"));
                        }
                        next = Instant::now() + pause;
                        pause = (pause * 2).min(l.again.max(l.settled * 2));
                    }
                }
                Found::Unknown => {}
            }
            if Instant::now() > say {
                let why = self.no_app();
                self.wait(&why.unwrap_or("Millryte does not stay running.".into()));
                // Long enough for one more try.
                say = Instant::now() + l.settled * 2 + pause;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Once, so it never holds anything up. If that fails, it is known here all the same, and `write_late` tries again.
    /// `kept`, once the old version and its data are back: see `Report`.
    fn report(
        &self,
        (outcome, why): &(Outcome, Option<String>),
        kept: Option<Vec<(String, PathBuf)>>,
    ) {
        let stays = matches!(outcome, Outcome::Worked | Outcome::Kept);
        let plan = self.plan.as_ref().filter(|_| stays);
        let r = Report {
            update: self.j.update.clone(),
            outcome: *outcome,
            from: self.j.from.clone(),
            to: self.j.to.clone(),
            why: why.clone(),
            unchecked: plan.map_or(vec![], |p| p.unchecked.clone()),
            safe: kept.is_some() && !self.has_lost(),
            kept: kept.unwrap_or_default(),
            open: self.open.borrow().clone(),
        };
        let done = (self.h.put)(&r);
        if let Err(e) = &done {
            (self.h.log)(&format!("how the update ends could not be written: {e}"));
        }
        self.unwritten.replace(done.is_err().then_some(r));
    }

    /// The app and the tools run, and nothing waits for this. The app offers no update and reads this once more after the end,
    /// which comes in any case.
    fn write_late(&self) {
        let until = Instant::now() + self.h.limits.late;
        while let Some(r) = self.unwritten.take() {
            if (self.h.put)(&r).is_ok() {
                return;
            }
            // Still known for what is deleted next.
            self.unwritten.replace(Some(r));
            if Instant::now() > until {
                return;
            }
            std::thread::sleep(self.h.limits.between);
        }
    }

    /// Whether the user had to go on without the data of a tool.
    fn has_lost(&self) -> bool {
        [Answer::GiveUp, Answer::BeginEmpty]
            .iter()
            .any(|a| self.answer(*a).is_some())
    }

    /// Looked up on the disk, because the helper can have been started again since. Not of a tool whose backup was given up: it
    /// has what it held before.
    fn were_kept(&self) -> Vec<(String, PathBuf)> {
        let id = self.j.update.as_deref().unwrap_or_default();
        let given_up = self.answer(Answer::GiveUp).map_or(vec![], |(l, _)| l);
        let stores = self.j.stores.iter().map(|c| &c.tool);
        stores
            .filter(|t| !given_up.contains(t))
            .filter_map(|t| Some((t.clone(), store::last_kept(self.h.home, id, t)?)))
            .collect()
    }

    /// What was written for this update so far, or was to be written.
    fn written(&self) -> Option<Report> {
        if let Some(r) = &*self.unwritten.borrow() {
            return Some(r.clone());
        }
        let r = Report::read(self.h.home)?;
        (r.update == self.j.update).then_some(r)
    }

    /// What was wrong with the new version, if it was checked.
    fn not_passed(&self) -> Option<String> {
        let r = self.written()?;
        (r.outcome == Outcome::Bad).then_some(r.why).flatten()
    }

    /// Why it goes back, as it was written when that was decided.
    fn last_report(&self) -> (Outcome, Option<String>) {
        match self.written() {
            Some(r) if r.outcome != Outcome::Worked => (r.outcome, r.why),
            _ => (
                Outcome::TryLater,
                Some("The new version was taken back".into()),
            ),
        }
    }
}

impl super::restore::Hears for Run<'_> {
    fn waits(&self, w: &Waits) {
        let mut told = self.told(sentence(w), vec![]);
        if let Waits::Open(NotQuiet::Open(open)) = w {
            let stores = match &self.plan {
                Some(p) => p.stores.clone(),
                None => (self.h.stores)(),
            };
            told.open = Some(self.h.looker.holding(open, self.h.home, &stores));
        }
        if let Waits::Store {
            tool,
            why: Problem::NothingLeft,
        } = w
        {
            told.answers.push(Answer::BeginEmpty);
            told.tools = vec![tool.clone()];
            told.safe = false;
        }
        (self.h.waits)(Some(&told));
    }

    fn kept(&self, tool: &str, at: &Path) {
        let at = at.display();
        (self.h.log)(&format!(
            "{tool}'s data as the new version left it is in {at}"
        ));
    }

    fn before_done(&self) {
        self.report(&self.last_report(), Some(self.were_kept()));
    }
}

fn sentence(w: &Waits) -> String {
    match w {
        Waits::Lock => "Waiting for a command that is still running".into(),
        // Such a program is stuck in the kernel, and only a restart ends it.
        Waits::Open(e @ NotQuiet::NoAnswer(_)) => format!(
            "{e}. If this stays for some minutes, restart the Mac. The update then goes on by itself."
        ),
        Waits::Open(e) => e.to_string(),
        Waits::Store { tool, why } => {
            format!("The data of {tool} could not be put back yet: {why}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_answer_for_long_means_a_restart_and_a_program_that_is_named_does_not() {
        let p = |pid| super::super::look::Program {
            pid,
            name: "floor".into(),
        };
        let stuck = Waits::Open(NotQuiet::NoAnswer(Some(p(123))));
        assert_eq!(
            sentence(&stuck),
            "macOS gave no answer about floor (pid 123). If this stays for some minutes, restart the Mac. The update then \
             goes on by itself."
        );
        assert!(sentence(&Waits::Open(NotQuiet::NoAnswer(None))).contains("restart the Mac"));
        let open = Waits::Open(NotQuiet::Open(vec![(p(5), "/s".into())]));
        assert!(!sentence(&open).contains("restart"));
    }

    #[test]
    fn versions_are_compared_by_their_numbers() {
        assert!(newer("1.10.0", "1.9.9") && newer("2.0.0", "1.99.0"));
        // The same one gets the data from before the update, also as another copy.
        assert!(!newer("1.2.0", "1.2.0") && !newer("1.2.0-beta", "1.2.0"));
        assert!(!newer("1.1.9", "1.2.0"));
    }
}
