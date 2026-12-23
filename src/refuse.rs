//! Whether somebody has to be told that the app does not start, and how it ends then. The app shows the words.
//!
//! While the helper of an update is at work, it is not told: the helper puts the old version back, and talks to the user itself
//! if that does not work.

use crate::update::helper_job;
use crate::update::jobs::{Found, Jobs};
use crate::update::journal::{self, Owner, State};
use std::fs::File;
use std::io::ErrorKind;
use std::path::Path;
use std::time::{Duration, Instant};

/// macOS leaves the app alone until the next login, or until somebody opens it.
pub const LEAVE: i32 = 0;
/// macOS starts it again, at most every ten seconds.
pub const AGAIN: i32 = 1;

pub struct Refuse<'a> {
    pub home: &'a Path,
    pub identifier: &'a str,
    pub jobs: &'a dyn Jobs,
    /// After a login macOS starts the app and the helper in no fixed order. So long the helper may take.
    pub helper: Duration,
    /// Before a second look at the signature: an app that is just being copied is whole a moment later.
    pub look: Duration,
}

impl Refuse<'_> {
    pub const HELPER: Duration = Duration::from_secs(30);
    pub const LOOK: Duration = Duration::from_secs(5);

    /// The app is not as it was signed. Nothing gets better by itself, so it is told and then left alone.
    pub fn damaged(&self, whole: impl Fn() -> bool, tell: impl FnOnce()) -> i32 {
        if self.helper_works() {
            return AGAIN;
        }
        std::thread::sleep(self.look);
        if whole() {
            return AGAIN;
        }
        tell();
        // The message can have been open for hours. What was put in place meanwhile could not start: this one still ran.
        if whole() {
            AGAIN
        } else {
            LEAVE
        }
    }

    /// It could not start for a reason that may pass. `tell` says whether macOS has shown the message. `told` is a file that is
    /// there from the message until a proper start.
    pub fn failed(&self, told: &Path, tell: impl FnOnce() -> bool) -> i32 {
        if self.helper_works() {
            return AGAIN;
        }
        match File::create_new(told) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Ok(_) => {
                if !tell() {
                    let _ = std::fs::remove_file(told);
                }
            }
            // It cannot be remembered, so it is not tried again for a while: rather one message an hour than one every ten seconds.
            Err(_) => {
                tell();
                std::thread::sleep(self.helper * 120);
            }
        }
        AGAIN
    }

    /// A job without a process does not count: macOS keeps the job of a program that is gone.
    fn helper_works(&self) -> bool {
        match journal::read(self.home) {
            Ok(j) if j.state == State::None || j.owner == Owner::App => return false,
            // One that cannot be read may be the helper's.
            _ => {}
        }
        let me = helper_job(self.identifier);
        let end = Instant::now() + self.helper;
        loop {
            if let Found::There(Some(_)) = self.jobs.find(&me) {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(200).min(self.helper));
        }
    }
}
