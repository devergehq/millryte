//! For an app that finds an update open with nobody to finish it: it gives macOS the helper's job again. The user can have
//! switched the job off, or its files can be gone. The app itself finishes nothing, so there is always one program that does.

use super::begin::{helper_copy, job, put_helper};
use super::helper::Plan;
use super::jobs::{self, Found, Jobs};
use super::journal::{self, Owner, State};
use super::swap::Sealed;
use super::{helper_job, store};
use std::path::Path;
use std::time::{Duration, Instant};

/// A job whose program was deleted is still there, but never has a process. One that crashes has none for a second.
pub const NO_PROCESS: Duration = Duration::from_secs(10);

pub struct Again<'a> {
    pub home: &'a Path,
    pub identifier: &'a str,
    /// The bundle of the app that runs this.
    pub place: &'a Path,
    pub jobs: &'a dyn Jobs,
    pub sealed: Sealed<'a>,
    pub no_process: Duration,
    pub seen: Seen,
}

/// What earlier looks found.
#[derive(Debug, Clone, Copy, Default)]
pub struct Seen {
    /// Since when the job has had no process.
    idle: Option<Instant>,
    /// How many times it was given to macOS again and still got none.
    in_vain: u32,
    /// When macOS last refused it, and how many times so far.
    refused: Option<(Instant, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Went {
    /// No update is open, or its helper is there, or it is not clear. Also when the journal cannot be read: a helper that does
    /// not know its format could only do harm.
    Fine,
    /// macOS runs it again.
    Registered,
    /// macOS takes no job, or takes it and never runs it: the user has switched it off.
    Off,
    /// The helper could not be put there.
    Failed(String),
}

impl Again<'_> {
    /// Asks macOS. To be called again and again.
    pub fn look(&mut self) -> Went {
        match journal::read(self.home) {
            Ok(j) if j.owner == Owner::Helper && j.state != State::None => {}
            _ => return Went::Fine,
        }
        let me = helper_job(self.identifier);
        match self.jobs.find(&me) {
            Found::Unknown => Went::Fine,
            Found::There(Some(_)) => {
                self.seen = Seen::default();
                Went::Fine
            }
            Found::There(None) => {
                let since = *self.seen.idle.get_or_insert_with(Instant::now);
                if since.elapsed() < self.pause(self.seen.in_vain) {
                    return self.unless_in_vain(Went::Fine);
                }
                self.seen.in_vain += 1;
                // It takes a kill at any step, so it does no harm if it is just coming back.
                match jobs::removed(self.jobs, &me, Duration::from_secs(10)) {
                    Ok(()) => self.register(),
                    Err(e) => Went::Failed(e.to_string()),
                }
            }
            Found::Gone => match self.seen.refused {
                Some((last, times)) if last.elapsed() < self.pause(times) => Went::Off,
                _ => self.register(),
            },
        }
    }

    /// Longer each time that it was in vain, because macOS may tell the user about each new job. But not so long that they
    /// think that the switch did nothing.
    fn pause(&self, in_vain: u32) -> Duration {
        self.no_process * (1 << in_vain.min(3))
    }

    /// Takes away a job that an update which is over left behind: its helper can be gone for good just before it would have
    /// done so itself. Says whether there is nothing more to do.
    pub fn tidy(&mut self) -> bool {
        match journal::read(self.home) {
            Ok(j) if j.owner == Owner::App && j.state == State::None => {}
            // The next update has begun, and its job is needed.
            Ok(j) => return j.owner == Owner::App,
            Err(_) => return true,
        }
        let me = helper_job(self.identifier);
        match self.jobs.find(&me) {
            Found::Unknown => return false,
            Found::There(Some(_)) => {
                self.seen = Seen::default();
                return false;
            }
            Found::There(None) => {
                let since = *self.seen.idle.get_or_insert_with(Instant::now);
                if since.elapsed() < self.no_process {
                    return false;
                }
            }
            // Its file can be left, and would bring it back at the next login.
            Found::Gone => {}
        }
        jobs::removed(self.jobs, &me, Duration::from_secs(10)).is_ok()
    }

    /// The first time, its program may have been gone. That has been put right.
    fn unless_in_vain(&self, went: Went) -> Went {
        if self.seen.in_vain > 1 {
            Went::Off
        } else {
            went
        }
    }

    fn register(&mut self) -> Went {
        self.seen.idle = None;
        if let Err(e) = self.program() {
            return Went::Failed(e.to_string());
        }
        // Where the update takes place, which this app may not be in.
        let id = journal::read(self.home).ok().and_then(|j| j.update);
        let plan = Plan::read(self.home, id.as_deref());
        let place = plan.as_ref().map_or(self.place, |p| &p.at);
        // Always the same name, and macOS has only one job of a name. So there are never two, whoever else adds it now.
        match self.jobs.add(&job(self.home, self.identifier, place)) {
            Ok(()) => {
                self.seen.refused = None;
                self.unless_in_vain(Went::Registered)
            }
            Err(_) if self.jobs.find(&helper_job(self.identifier)) != Found::Gone => Went::Fine,
            Err(e) if jobs::refused(&e) => {
                crate::tell!("millryte: macOS does not take the helper's job: {e}");
                let times = self.seen.refused.map_or(0, |(_, n)| n);
                self.seen.refused = Some((Instant::now(), times + 1));
                Went::Off
            }
            Err(e) => Went::Failed(e.to_string()),
        }
    }

    /// The copy that the update began with, or else the one in this app. A copy, because it may have to move this app.
    fn program(&self) -> std::io::Result<()> {
        let to = helper_copy(self.home);
        if (self.sealed)(&to).is_some() {
            return Ok(());
        }
        store::folder(&super::helper::folder(self.home))?;
        put_helper(self.place, self.home)?;
        (self.sealed)(&to)
            .map(|_| ())
            .ok_or_else(|| std::io::Error::other("the helper in this app is not as it was signed"))
    }
}
