//! The app's part of an update: look whether it can be done, try it, hold everything still, and hand it to the helper.

use super::handover::Door;
use super::helper::{self, Plan};
use super::hold;
use super::jobs::{self, Found, Job, Jobs};
use super::look::Looker;
use super::power;
use super::swap::{App, Sealed};
use super::trial::{self, Attempt, Tried};
use super::{helper_job, store, CalledOff, Patience, Step};
use crate::config::Config;
use crate::spawn::{self, Exit};
use crate::supervisor::Supervisor;
use std::ffi::CString;
use std::io::{Error, Result};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Until macOS has started the helper and it has connected, and until it has said that it is ready.
const CONNECT: Duration = Duration::from_secs(60);
const READY: Duration = Duration::from_secs(10);
/// Until macOS has started the helper once, to see that it does. Much longer than it takes on a busy Mac: a program that macOS
/// checks first has a process by then.
const RUNS: Duration = Duration::from_secs(120);
const CANNOT: &str = "The helper could not be started";

fn runs() -> Duration {
    #[cfg(debug_assertions)]
    if std::env::var_os("MILLRYTE_TEST_FAST").is_some() {
        return Duration::from_secs(10);
    }
    RUNS
}
/// How long the helper waits at the other end, while the tools stop and the stores become quiet.
pub const HANDED: Duration = Duration::from_secs(120);

pub struct Begin<'a> {
    pub now: &'a Config,
    /// The app in place, which runs this.
    pub place: &'a Path,
    pub tools: &'a Supervisor,
    /// Those that run and are healthy now.
    pub healthy: &'a [String],
    /// As in `Attempt`.
    pub agreed: &'a [String],
    pub jobs: &'a dyn Jobs,
    pub sealed: Sealed<'a>,
    pub patience: Patience,
    pub step: Step<'a>,
}

/// Where a new version is put before `run`.
pub fn new_app(home: &Path) -> PathBuf {
    helper::folder(home).join("Millryte.app")
}

/// The helper of the version that is being replaced, so that it writes what that version can read. A copy, because the app
/// that it comes from is moved.
pub fn helper_copy(home: &Path) -> PathBuf {
    helper::folder(home).join("helper")
}

/// Copy it out of this app. Never over a file that may still run.
pub(super) fn put_helper(app: &Path, home: &Path) -> Result<()> {
    let new = helper::folder(home).join("helper.new");
    std::fs::copy(app.join("Contents/Helpers/millryte-helper"), &new)?;
    std::fs::rename(new, helper_copy(home))
}

/// The job that finishes an update. It needs nothing but this to begin again.
pub fn job(home: &Path, identifier: &str, place: &Path) -> Job {
    let text = |p: &Path| p.display().to_string();
    let args = [
        "--home",
        &text(home),
        "--app",
        identifier,
        "--place",
        &text(place),
    ];
    Job {
        label: helper_job(identifier),
        program: helper_copy(home),
        args: args.map(str::to_owned).to_vec(),
    }
}

fn later(what: &str) -> impl Fn(Error) -> CalledOff + '_ {
    move |e| CalledOff::Later(format!("{what}: {e}"))
}

impl Begin<'_> {
    /// `Ok` means that the update is the helper's now. **The app must then stop its tools and end with 0, and do nothing
    /// else.** After an error nothing real has changed, and the tools run again.
    pub fn run(&self) -> std::result::Result<(), CalledOff> {
        let me = helper_job(&self.now.identifier);
        let gone = || jobs::removed(self.jobs, &me, Duration::from_secs(10));
        gone().map_err(later("An earlier update is not quite finished"))?;
        let done = self.with(&me);
        if let Err(CalledOff::Bad { why, .. }) = &done {
            if let Ok(new) = App::at(&new_app(&self.now.home)) {
                helper::Report::not_begun(&new.version, why).write(&self.now.home);
            }
        }
        if done.is_err() {
            helper::forget(&self.now.home);
            // Its own look at the journal ends it, too.
            if let Err(e) = gone() {
                crate::tell!(
                    "millryte: the helper of an update that was called off is still there: {e}"
                );
            }
        }
        done
    }

    fn with(&self, me: &str) -> std::result::Result<(), CalledOff> {
        if let Some(why) = power::too_little() {
            return Err(CalledOff::Later(why));
        }
        let home = &self.now.home;
        no_move(home)?;
        let new_at = new_app(home);
        let first = "The update could not start";
        let (old, new) = self.possible(&new_at).map_err(later(first))?;
        let sealed = |p: &Path| {
            (self.sealed)(p)
                .ok_or_else(|| CalledOff::Later(format!("{} is not as it was signed", p.display())))
        };
        let code = sealed(self.place)?;
        sealed(&new_at)?;
        // The same as the one that is built into the new app, and just seen to be signed with it: see scripts/check-bundle.sh.
        let config = Config::load(&new_at.join("Contents/Resources/millryte.json"));
        let config = config.map_err(later(first))?;
        self.helper_runs(me)?;
        (self.step)("helper runs");

        let tried = trial::run(&Attempt {
            now: self.now,
            new: &config,
            from: &old.version,
            to: &new.version,
            healthy: self.healthy,
            agreed: self.agreed,
            patience: self.patience,
            step: self.step,
        })?;
        // A trial can take minutes.
        if let Some(why) = power::too_little() {
            tried.end();
            return Err(CalledOff::Later(why));
        }
        let plan = Plan {
            id: tried.id.clone(),
            at: self.place.into(),
            other: new_at,
            old,
            code,
            new,
            stores: tried.stores.clone(),
            tools: self.healthy.to_vec(),
            unchecked: tried.unchecked.clone(),
        };
        let met = match self.call(&plan, me) {
            Ok(m) => m,
            Err(e) => {
                tried.end();
                return Err(e);
            }
        };
        (self.step)("helper connected");
        self.hand(tried, met)
    }

    /// Whether macOS runs the helper at all (D-38). Its list of what is switched off is the only thing that says why not, and it
    /// may not name everything, so the helper is also run once. No update is open yet, so the helper
    /// has nothing to do, and takes its own job away.
    fn helper_runs(&self, me: &str) -> std::result::Result<(), CalledOff> {
        if self.jobs.off(me) {
            return Err(CalledOff::SwitchedOff);
        }
        let home = &self.now.home;
        store::folder(&helper::folder(home)).map_err(later(CANNOT))?;
        put_helper(self.place, home).map_err(later(CANNOT))?;
        self.register(me)?;
        let until = Instant::now() + runs();
        let ran = loop {
            match self.jobs.find(me) {
                Found::There(Some(_)) | Found::Gone => break true,
                _ if Instant::now() > until => break false,
                _ => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        let gone = jobs::removed(self.jobs, me, Duration::from_secs(10));
        gone.map_err(later(CANNOT))?;
        ran.then_some(()).ok_or_else(|| {
            let what = "macOS did not start Millryte's helper within two minutes";
            self.off_or(me, CalledOff::NoHelper(what.into()))
        })
    }

    /// It can have been switched off just now, also while a trial ran.
    fn off_or(&self, me: &str, other: CalledOff) -> CalledOff {
        match self.jobs.off(me) {
            true => CalledOff::SwitchedOff,
            false => other,
        }
    }

    fn register(&self, me: &str) -> std::result::Result<(), CalledOff> {
        let job = job(&self.now.home, &self.now.identifier, self.place);
        self.jobs.add(&job).map_err(|e| match jobs::refused(&e) {
            true => {
                let what = format!("macOS did not take Millryte's helper: {e}");
                self.off_or(me, CalledOff::NoHelper(what))
            }
            false => later(CANNOT)(e),
        })
    }

    /// Everything that can be known without running anything.
    fn possible(&self, new_at: &Path) -> Result<(App, App)> {
        let folder = self.place.parent().unwrap_or(Path::new("/"));
        let c = CString::new(folder.as_os_str().as_bytes())?;
        if unsafe { libc::access(c.as_ptr(), libc::W_OK) } != 0 {
            return Err(Error::other(format!(
                "you may not change what is in {}",
                folder.display()
            )));
        }
        if std::fs::metadata(self.place)?.dev() != std::fs::metadata(new_at)?.dev() {
            return Err(Error::other(
                "Millryte is not on the same disk as your home folder",
            ));
        }
        for app in [self.place, new_at] {
            if has_a_policy(app)? {
                return Err(Error::other(
                    "one of the two versions does not let itself be replaced",
                ));
            }
        }
        Ok((App::at(self.place)?, App::at(new_at)?))
    }

    fn call(&self, plan: &Plan, me: &str) -> std::result::Result<super::handover::Met, CalledOff> {
        let home = &self.now.home;
        plan.write(home).map_err(later(CANNOT))?;
        put_helper(self.place, home).map_err(later(CANNOT))?;
        store::folder(&helper::folder(home)).map_err(later(CANNOT))?;
        let door = Door::open(home).map_err(later(CANNOT))?;
        self.register(me)?;
        (self.step)("helper registered");
        door.wait(self.jobs, me, &plan.id, CONNECT)
            .map_err(|e| self.off_or(me, later(CANNOT)(e)))
    }

    fn hand(&self, tried: Tried, met: super::handover::Met) -> std::result::Result<(), CalledOff> {
        let looker = Looker::new(&self.now.helper);
        let home = &self.now.home;
        let held = hold::hold(tried, home, self.tools, &looker, &self.patience, self.step)?;
        // A move can have begun while the trial ran. From here on none can: it needs the journal, which this update has.
        if let Err(why) = no_move(home) {
            held.let_go();
            return Err(why);
        }
        let signed = met.hand(held.lock.as_deref(), READY).and_then(|()| {
            (self.step)("helper ready");
            held.pen.sign_over()
        });
        match signed {
            Ok(()) => {
                (self.step)("signed over");
                Ok(())
            }
            Err(e) => {
                held.let_go();
                Err(later("The update could not be handed to its helper")(e))
            }
        }
    }
}

/// The app is not exchanged in the middle of a move of the records.
fn no_move(home: &Path) -> std::result::Result<(), CalledOff> {
    match crate::link::keep::holds_up_an_update(home) {
        true => Err(CalledOff::Later(
            "The records are being moved to or from this Mac".into(),
        )),
        false => Ok(()),
    }
}

/// Whether this app decides itself who may replace it. macOS could then keep the helper from taking it back.
fn has_a_policy(app: &Path) -> Result<bool> {
    let list = app.join("Contents/Info.plist");
    let list = list
        .to_str()
        .ok_or_else(|| Error::other("a path that is not UTF-8"))?;
    let args = ["-convert", "json", "-o", "-", list];
    match spawn::run(
        Path::new("/usr/bin/plutil"),
        &args,
        Duration::from_secs(5),
        || {},
    ) {
        Some((Exit::Code(0), text)) => {
            let v: serde_json::Value = serde_json::from_str(&text)?;
            Ok(!v["NSUpdateSecurityPolicy"].is_null())
        }
        _ => Err(Error::other(format!("{list} could not be read"))),
    }
}
