//! The helper: it exchanges the app, sees whether the new one works, and goes back if not. macOS runs it, and starts it again
//! wherever it was cut off. What it does then follows from the journal and from which app is in place, and from nothing else.
//!
//! It never ends as if it were finished before it is: macOS would not start it again.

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
use std::time::{Duration, Instant};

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
}

pub fn folder(home: &Path) -> PathBuf {
    home.join("update")
}

fn plan_file(home: &Path) -> PathBuf {
    folder(home).join("plan.json")
}

/// Here the menu puts the user's answer when an update is given up. The helper does the work.
pub fn give_up_file(home: &Path) -> PathBuf {
    folder(home).join("give-up")
}

/// Here it says that a tool may begin with an empty store, because nothing is left of its data. A tool's name in each line.
pub fn begin_empty_file(home: &Path) -> PathBuf {
    folder(home).join("begin-empty")
}

/// Made when the user goes to put the previous version back by hand, before the app quits for that: the Finder does not
/// replace an app that is open.
pub fn by_hand_file(home: &Path) -> PathBuf {
    folder(home).join("by-hand")
}

impl Plan {
    pub fn write(&self, home: &Path) -> Result<()> {
        store::folder(&folder(home))?;
        whole(&plan_file(home), self)
    }

    /// `None` if there is none for this update.
    fn read(home: &Path, id: Option<&str>) -> Result<Option<Plan>> {
        let text = match std::fs::read(plan_file(home)) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        let plan: Plan = serde_json::from_slice(&text)?;
        // The other app is deleted at the end, so it must be where updates are kept.
        let inside = plan.other.parent() == Some(&folder(home));
        Ok((Some(plan.id.as_str()) == id && inside).then_some(plan))
    }
}

/// Never half written.
fn whole(at: &Path, what: &impl Serialize) -> Result<()> {
    let new = at.with_extension("new");
    let mut f = std::fs::File::create(&new)?;
    f.write_all(&serde_json::to_vec(what)?)?;
    f.sync_all()?;
    std::fs::rename(&new, at)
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
    pub outcome: Outcome,
    pub from: Option<String>,
    pub to: Option<String>,
    /// Sentences.
    pub why: Option<String>,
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
    /// Hears what is waited for, and `None` when it goes on.
    pub waits: &'a dyn Fn(Option<&str>),
    pub step: super::Step<'a>,
}

/// How the helper comes to the journal.
pub enum From {
    /// The app has just signed it over, with the lock if a store changes.
    App(Option<Alone>),
    /// macOS started the helper again.
    CutOff,
}

impl Helper<'_> {
    /// Returns when nothing is left to do. After an error the process must end with something else than 0.
    pub fn run(&self, from: From) -> Result<()> {
        let j = journal::read(self.home)?;
        if j.owner == Owner::App {
            // Cleared, or never signed over. Whether the app still wants this helper is for the caller to know.
            return self.remove_me();
        }
        let pen = Pen::take(self.home, Owner::Helper)?;
        let plan = Plan::read(self.home, j.update.as_deref())?;
        let run = Run {
            h: self,
            pen,
            plan,
            j,
        };
        match from {
            From::App(lock) if run.j.state == State::Holding => run.forward(lock),
            _ => run.after_a_stop(),
        }
    }

    fn remove_me(&self) -> Result<()> {
        // This ends the process, too.
        self.jobs.remove(self.me)
    }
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
            return self.finish(lock, later("Millryte did not quit".into()));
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
                self.give_up(&self.put_back(plan))?;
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
        let r = self.put_back(plan);
        if let End::NoBackup { tool, why } = r.run()? {
            self.step("no backup");
            while !give_up_file(self.h.home).exists() {
                self.wait(&format!("The backup of {tool} cannot be used: {why}"));
            }
            self.give_up(&r)?;
        }
        self.finish(None, self.last_report())
    }

    fn put_back<'b>(&'b self, plan: &'b Plan) -> Return<'b> {
        Return {
            home: self.h.home,
            stores: &plan.stores,
            looker: self.h.looker,
            again: self.h.limits.again,
            waits: self,
            step: self.h.step,
        }
    }

    fn give_up(&self, r: &Return) -> Result<End> {
        let agreed = |tool: &str| {
            std::fs::read_to_string(begin_empty_file(self.h.home))
                .is_ok_and(|s| s.lines().any(|l| l == tool))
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

    /// False if another app is there, whole, which is not touched. Otherwise it goes on until the old one is in place, for
    /// there is nothing else that it could do. Meanwhile the app in place tells the user.
    fn old_in_place(&self) -> Result<bool> {
        let plan = self.plan()?;
        let mut nothing_before = false;
        loop {
            let now = self.in_place()?;
            let nothing = now == InPlace::Nothing;
            let by_hand = self.by_hand();
            let tried = match now {
                InPlace::Old => return Ok(true),
                InPlace::Another => return Ok(false),
                // The Finder may be in the middle of it: then it is not there for a moment, or not whole yet.
                InPlace::Damaged => Err(
                    "The app in Applications is not whole. It may still be being copied".to_owned(),
                ),
                _ if by_hand => {
                    Err("Waiting for the previous version to be put into Applications".to_owned())
                }
                InPlace::Nothing if !nothing_before => {
                    Err("There is no Millryte in Applications".to_owned())
                }
                InPlace::Nothing => {
                    std::fs::rename(&plan.other, &plan.at).map_err(|e| self.not_back(&e))
                }
                InPlace::New => {
                    (self.h.exchange)(&plan.at, &plan.other).map_err(|e| self.not_back(&e))
                }
            };
            nothing_before = nothing;
            let Err(why) = tried else { continue };
            if self.in_place()? == InPlace::Old {
                return Ok(true);
            }
            self.step("could not go back");
            if now == InPlace::New && !by_hand {
                if let Found::There(None) = self.h.jobs.find(self.h.app) {
                    let _ = self.h.jobs.restart(self.h.app);
                }
            }
            self.wait(&why);
        }
    }

    fn by_hand(&self) -> bool {
        let asked = std::fs::metadata(by_hand_file(self.h.home)).and_then(|m| m.modified());
        asked.is_ok_and(|t| t.elapsed().is_ok_and(|e| e < self.h.limits.by_hand))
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
        self.end(lock, (Outcome::TryLater, Some(why.into())), true)
    }

    fn after_a_stop(&self) -> Result<()> {
        let cut_off = (
            Outcome::TryLater,
            Some("The update was cut off before anything changed".to_owned()),
        );
        match self.j.state {
            State::None | State::Trying | State::Holding | State::BackingUp => {
                self.finish(None, cut_off)
            }
            State::Ready => {
                let exchanged = self.in_place()? != InPlace::Old;
                if exchanged && !self.old_in_place()? {
                    return self.another(None);
                }
                if exchanged {
                    self.pen.insist(|p| p.swapped(State::Ready))?;
                    self.start_old();
                }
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
            State::Done => self.after_done(false),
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
        (self.h.waits)(Some(why));
        std::thread::sleep(self.h.limits.again);
    }

    fn finish(&self, lock: Option<Alone>, how: (Outcome, Option<String>)) -> Result<()> {
        self.end(lock, how, false)
    }

    /// From `done` on there is no way back. The app in place is the one that stays.
    fn end(&self, lock: Option<Alone>, how: (Outcome, Option<String>), keep: bool) -> Result<()> {
        self.report(&how);
        self.step("reported");
        self.pen.insist(|p| p.write(State::Done))?;
        self.step("done");
        if let Some(l) = lock {
            l.unlock();
        }
        self.after_done(keep)
    }

    /// Needs no plan.
    fn after_done(&self, keep_the_other: bool) -> Result<()> {
        (self.h.waits)(None);
        loop {
            match self.h.jobs.find(self.h.app) {
                Found::There(Some(_)) | Found::Gone => break,
                _ => match self.h.jobs.restart(self.h.app) {
                    Ok(()) => break,
                    Err(e) => self.wait(&format!("Millryte could not be started: {e}")),
                },
            }
        }
        self.step("app runs");
        // Best effort. What is left is deleted before the next update.
        if let (Some(p), false) = (&self.plan, keep_the_other) {
            let _ = std::fs::remove_dir_all(&p.other);
        }
        for f in [give_up_file, begin_empty_file, by_hand_file] {
            let _ = std::fs::remove_file(f(self.h.home));
        }
        let _ = std::fs::remove_file(plan_file(self.h.home));
        self.step("deleted");
        self.pen.insist(|p| p.clear())?;
        self.step("cleared");
        self.h.remove_me()
    }

    /// Best effort: it never holds anything up.
    fn report(&self, (outcome, why): &(Outcome, Option<String>)) {
        let r = Report {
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
            Ok(r) if r.outcome != Outcome::Worked && r.to == self.j.to => (r.outcome, r.why),
            _ => (
                Outcome::TryLater,
                Some("The new version was taken back".into()),
            ),
        }
    }
}

impl super::restore::Hears for Run<'_> {
    fn waits(&self, w: &Waits) {
        (self.h.waits)(Some(&sentence(w)));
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
