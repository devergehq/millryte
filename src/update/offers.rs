//! Which version waits for a click, where it comes from, and what the click does. One version waits at most: its app lies
//! where the helper expects the new one.

use super::begin::new_app;
use super::fetch::Why;
use super::helper::newer;
use super::journal::{self, Owner, State};
use super::release::{self, is_version, Files, Not, Releases};
use super::swap::App;
use super::{store, words, CalledOff};
use crate::supervisor::Supervisor;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// D-61, and a minute for the Mac to find its network after a login.
pub const FIRST: Duration = Duration::from_secs(60);
pub const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// After a look without a connection. A Mac that wakes up often has none yet.
const NO_CONNECTION: Duration = Duration::from_secs(10 * 60);
/// After any other look that failed. GitHub may be telling us to stop.
const FAILED: Duration = Duration::from_secs(60 * 60);

/// In the status, for the menu.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub version: String,
    /// The user has clicked, and it is being tried.
    pub trying: bool,
    /// These tools do not work now, and their data would change, or may. The user has to agree to that first.
    pub ask: Vec<String>,
    /// Of one of them, nobody knows whether it would.
    #[serde(default)]
    pub may: bool,
    /// How many times that was found out. Each time the menu asks by itself, because the user has just clicked.
    pub asked: u32,
}

/// What it needs from the app.
pub struct With {
    pub home: PathBuf,
    /// This app's version.
    pub version: String,
    pub releases: Releases,
    /// As `swap::Sealed`.
    #[allow(clippy::type_complexity)]
    pub sealed: Box<dyn Fn(&Path) -> Option<String> + Send + Sync>,
    pub tools: Arc<Supervisor>,
    /// Begins the update to the app that waits. The names are the tools for which the user has agreed. After `Ok` this process
    /// has to end.
    #[allow(clippy::type_complexity)]
    pub begin: Box<dyn Fn(&[String]) -> Result<(), CalledOff> + Send + Sync>,
    /// Stops the tools and ends with 0.
    pub leave: Box<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct Now {
    offer: Option<Offer>,
    /// A release whose download did not pass. It is not downloaded again before the next start.
    unsound: Option<String>,
    /// How many times it was found out that the user has to be asked, whatever the version was. The menu has a count of its own
    /// and asks when this one is ahead, so it never goes back.
    asked: u32,
}

pub struct Offers {
    with: With,
    now: Mutex<Now>,
    /// Whoever changes the app that waits, or needs it to stay.
    work: Mutex<()>,
}

/// Downloads, and files that a command hands over. Nothing in it outlives the app.
fn folder(home: &Path) -> PathBuf {
    home.join("download")
}

/// Where the command puts a file for the app, which may not be allowed to read where the file was.
pub fn handed(home: &Path, pid: u32) -> PathBuf {
    folder(home).join(format!("handed-{pid}"))
}

/// The name of the file in there.
pub const HANDED: &str = "file.zip";

/// Makes the command's folder.
pub fn make_handed(home: &Path) -> std::io::Result<PathBuf> {
    let at = handed(home, std::process::id());
    store::folder(&folder(home))?;
    store::folder(&at)?;
    Ok(at)
}

impl Offers {
    /// Nothing else may run in this folder yet: it deletes what an earlier app left.
    pub fn new(with: With) -> Arc<Offers> {
        let _ = std::fs::remove_dir_all(folder(&with.home));
        let all = Arc::new(Offers {
            with,
            now: Mutex::default(),
            work: Mutex::default(),
        });
        let me = all.clone();
        all.with.tools.on_file(Box::new(move |name| me.file(name)));
        all
    }

    /// Offers again what waited before, and then looks for a new version from time to time.
    pub fn run(self: Arc<Self>, first: Duration, every: Duration) {
        std::thread::spawn(move || {
            // An update that is not over yet needs both apps.
            while !self.clear() {
                std::thread::sleep(Duration::from_secs(1));
            }
            self.again();
            let mut looks = Looks {
                next: clock() + first,
                every,
            };
            loop {
                std::thread::sleep(looks.go_on(clock, || self.look()));
            }
        });
    }

    /// The user has clicked on this version. `agreed` are the tools that the question named. Only one click counts at a time, and
    /// none if another version has taken its place since: the user has not agreed to that one.
    pub fn install(self: &Arc<Self>, version: &str, agreed: Vec<String>) {
        {
            let mut now = self.now.lock().unwrap();
            match &mut now.offer {
                Some(o) if !o.trying && o.version == version => {
                    o.trying = true;
                    o.ask.clear();
                }
                _ => return,
            }
            self.show(&now);
        }
        self.with.tools.update(None);
        let (me, version) = (self.clone(), version.to_owned());
        std::thread::spawn(move || {
            let _work = me.work.lock().unwrap();
            // Whoever had the work until now can have put another one there.
            let still = |o: &Offer| o.trying && o.version == version;
            if !me.now.lock().unwrap().offer.as_ref().is_some_and(still) {
                return;
            }
            match (me.with.begin)(&agreed) {
                // The work is never let go of again.
                Ok(()) => (me.with.leave)(),
                Err(e) => me.called_off(&e),
            }
        });
    }

    fn called_off(&self, e: &CalledOff) {
        let tools = &self.with.tools;
        let mut now = self.now.lock().unwrap();
        let count = now.asked + 1;
        let Some(o) = &mut now.offer else { return };
        o.trying = false;
        match e {
            CalledOff::Ask { tools, may } => {
                (o.ask, o.may, o.asked) = (tools.clone(), *may, count);
                now.asked = count;
            }
            _ => {
                crate::tell!("millryte: the update to {} was not begun: {e}", o.version);
                tools.update(Some(words::called_off(&o.version, e, |t| tools.title(t))));
            }
        }
        if matches!(e, CalledOff::Bad { .. }) {
            now.offer = None;
            self.throw_away();
        }
        self.show(&now);
    }

    /// Whether no update is open, so that the other app is this one's to change.
    fn clear(&self) -> bool {
        journal::read(&self.with.home)
            .is_ok_and(|j| j.state == State::None && j.owner == Owner::App)
    }

    fn show(&self, now: &MutexGuard<Now>) {
        self.with.tools.offer(now.offer.clone());
    }

    fn waits(&self) -> Option<String> {
        self.now
            .lock()
            .unwrap()
            .offer
            .as_ref()
            .map(|o| o.version.clone())
    }

    fn offer(&self, version: &str) {
        let mut now = self.now.lock().unwrap();
        let asked = now.asked;
        now.offer = Some(Offer {
            version: version.into(),
            asked,
            ..Offer::default()
        });
        self.show(&now);
    }

    /// The app that waited when this one was started, or came back when an update was called off.
    fn again(&self) {
        let _work = self.work.lock().unwrap();
        let at = new_app(&self.with.home);
        if !self.clear() || !at.exists() {
            return;
        }
        let (home, now) = (&self.with.home, &self.with.version);
        let version = (self.with.sealed)(&at)
            .and_then(|_| App::at(&at).ok())
            .map(|a| a.version)
            .filter(|v| is_version(v) && newer(v, now) && !super::is_bad(home, v));
        match version {
            Some(v) => self.offer(&v),
            None => self.throw_away(),
        }
    }

    fn throw_away(&self) {
        let at = new_app(&self.with.home);
        // In one step, so that never a half of it is left there.
        let away = folder(&self.with.home).join("away");
        let moved = store::folder(&folder(&self.with.home))
            .and_then(|()| match std::fs::remove_dir_all(&away) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            })
            .and_then(|()| std::fs::rename(&at, &away));
        match moved {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                crate::tell!("millryte: {} could not be removed: {e}", at.display());
            }
            _ => {
                let _ = std::fs::remove_dir_all(&away);
            }
        }
    }

    /// Asks for the newest release, and gets it if it is of use. An error is not for the user: the next look may work.
    pub fn look(&self) -> Result<(), Why> {
        let Some(version) = self.with.releases.latest()? else {
            return Ok(());
        };
        let of_use = |v: &str| {
            newer(v, &self.with.version)
                && self.waits().is_none_or(|w| newer(v, &w))
                && !super::is_bad(&self.with.home, v)
                && self.now.lock().unwrap().unsound.as_deref() != Some(v)
        };
        if !of_use(&version) {
            return Ok(());
        }
        let at = folder(&self.with.home).join("release");
        let done = self.fetch(&version, &at);
        let _ = std::fs::remove_dir_all(&at);
        // GitHub was reached just now, and this is a large file.
        done.map_err(|e| match e {
            Why::Offline(e) => Why::Other(e),
            e => e,
        })
    }

    fn fetch(&self, version: &str, at: &Path) -> Result<(), Why> {
        let bad = |e: std::io::Error| Why::Other(e.to_string());
        let _ = std::fs::remove_dir_all(at);
        store::folder(&folder(&self.with.home)).map_err(bad)?;
        store::folder(at).map_err(bad)?;
        let files = self.with.releases.get(version, at)?;
        match self.take(&files, at, Some(version)) {
            Ok(_) | Err(Refused::Waits(_) | Refused::Bad(_) | Refused::Open) => Ok(()),
            // The disk is full, for example.
            Err(Refused::Not(Not::Read(e))) => Err(Why::Other(e)),
            Err(Refused::Not(e)) => {
                crate::tell!("millryte: the download of {version} was not accepted: {e}");
                self.now.lock().unwrap().unsound = Some(version.into());
                let tools = &self.with.tools;
                // How an update ended matters more.
                if tools.status().update.is_none() {
                    tools.update(Some(words::unsound(version)));
                }
                Ok(())
            }
        }
    }

    /// For the command: a file that it has put into `handed`. Gives the text for the user, as an error if it was not accepted.
    fn file(&self, name: &str) -> Result<String, String> {
        let number = name.strip_prefix("handed-").unwrap_or_default();
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return Err(words::not_accepted("it could not be read"));
        }
        let at = folder(&self.with.home).join(name);
        let took = self.take(&Files::of(at.join(HANDED)), &at, None);
        let _ = std::fs::remove_dir_all(&at);
        took.map(|v| words::accepted(&v))
            .map_err(|e| words::not_accepted(&e.to_string()))
    }

    /// Checks these files, and lets their app wait in place of an older one. `at` is a folder for it to work in. While an
    /// update is being tried, this waits: if that one goes on, this app ends, and nobody gets an answer.
    fn take(&self, files: &Files, at: &Path, release: Option<&str>) -> Result<String, Refused> {
        let with = &self.with;
        let read = |e: std::io::Error| Refused::Not(Not::Read(e.to_string()));
        let into = at.join("app");
        store::folder(&into).map_err(read)?;
        let took = release::accept(files, &into, &with.version, release, &*with.sealed);
        let (app, new) = took.map_err(Refused::Not)?;
        if super::is_bad(&with.home, &new.version) {
            return Err(Refused::Bad(new.version));
        }
        let _work = self.work.lock().unwrap();
        if let Some(w) = self.waits().filter(|w| !newer(&new.version, w)) {
            return Err(Refused::Waits(w));
        }
        if !self.clear() {
            return Err(Refused::Open);
        }
        self.throw_away();
        let to = new_app(&with.home);
        store::folder(&super::helper::folder(&with.home)).map_err(read)?;
        if let Err(e) = std::fs::rename(&app, &to) {
            // The one before is gone.
            let mut now = self.now.lock().unwrap();
            now.offer = None;
            self.show(&now);
            return Err(read(e));
        }
        self.offer(&new.version);
        Ok(new.version)
    }
}

/// Why an app does not get to wait.
#[derive(Debug, PartialEq, Eq)]
enum Refused {
    Not(Not),
    Waits(String),
    Bad(String),
    /// An update that began before this app is not over.
    Open,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Refused::Not(n) => n.fmt(f),
            Refused::Waits(v) => write!(f, "it is not newer than {v}, which waits in the menu"),
            Refused::Open => f.write_str("an update is not finished yet. Try again when it is"),
            Refused::Bad(v) => write!(f, "it is {v}, which did not work here"),
        }
    }
}

/// When to look for a new version.
struct Looks {
    next: Duration,
    every: Duration,
}

impl Looks {
    /// Looks if it is time to, and says how long to sleep until it is asked again. However long the Mac slept, that is one look.
    fn go_on(
        &mut self,
        clock: impl Fn() -> Duration,
        look: impl FnOnce() -> Result<(), Why>,
    ) -> Duration {
        if clock() >= self.next {
            let wait = match look() {
                Ok(()) => self.every,
                Err(e) => {
                    crate::tell!("millryte: no look for a new version: {e}");
                    let wait = match e {
                        Why::Offline(_) => NO_CONNECTION,
                        _ => FAILED,
                    };
                    wait.min(self.every)
                }
            };
            self.next = clock() + wait;
        }
        // Not the whole time at once: a sleep does not count the time that the Mac sleeps.
        let left = self.next.saturating_sub(clock());
        left.min(Duration::from_secs(30))
    }
}

/// Goes on while the Mac sleeps.
fn clock() -> Duration {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC_RAW, &mut t) };
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Plays this many hours, with a Mac that sleeps between the two given hours. Returns the minutes in which it looked.
    fn play(hours: u64, sleeps: (u64, u64), look: impl Fn(u64) -> Result<(), Why>) -> Vec<u64> {
        let now = Cell::new(Duration::ZERO);
        let mut looks = Looks {
            next: FIRST,
            every: EVERY,
        };
        let (from, to) = (sleeps.0 * 3600, sleeps.1 * 3600);
        let mut all = vec![];
        while now.get().as_secs() < hours * 3600 {
            let minute = now.get().as_secs() / 60;
            let wait = looks.go_on(
                || now.get(),
                || {
                    all.push(minute);
                    look(minute)
                },
            );
            assert!(!wait.is_zero(), "it never runs hot");
            now.set(now.get() + wait);
            if (from..to).contains(&now.get().as_secs()) {
                now.set(Duration::from_secs(to));
            }
        }
        all
    }

    const AWAKE: (u64, u64) = (0, 0);

    #[test]
    fn it_looks_every_six_hours_and_sooner_only_after_a_look_that_failed() {
        assert_eq!(play(13, AWAKE, |_| Ok(())), [1, 361, 721]);
        // No connection in the first half hour.
        let late = |m| match m {
            0..30 => Err(Why::Offline("no connection".into())),
            _ => Ok(()),
        };
        assert_eq!(play(7, AWAKE, late), [1, 11, 21, 31, 391]);
        // Whatever GitHub says, it is left alone for an hour.
        for e in [
            Why::Status(429),
            Why::Status(500),
            Why::Other("cut off".into()),
        ] {
            assert_eq!(play(3, AWAKE, |_| Err(e.clone())), [1, 61, 121], "{e}");
        }
    }

    #[test]
    fn a_mac_that_wakes_up_looks_once() {
        // Asleep for 19 hours, in which it would have looked three times.
        assert_eq!(play(27, (1, 20), |_| Ok(())), [1, 1200, 1560]);
        // Awake before its network is.
        let late = |m| match m {
            1200..1205 => Err(Why::Offline("no connection".into())),
            _ => Ok(()),
        };
        assert_eq!(play(21, (1, 20), late), [1, 1200, 1210]);
    }
}
