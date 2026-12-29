//! This Mac's own records, while its role changes: set aside when it joins another Mac, and put back when it leaves. `old_records` moves
//! the folders, `role` holds everything still, and here is the order of the steps. See "Old records" in docs/app.md.

use crate::config::Config;
use crate::env;
use crate::health;
use crate::link::carry::Moving;
use crate::link::keep;
use crate::link::steps::{Hands, Mover, MoverRef};
use crate::move_lines::Tried;
use crate::moving::{self, Sent};
use crate::old_records::{self as old, Old, Place};
use crate::role;
use crate::status::State;
use crate::supervisor::Supervisor;
use crate::update::hold;
use crate::update::lock::Alone;
use crate::update::look::{Looker, NotQuiet, Quiet, LIMIT};
use crate::update::trial::Says;
use crate::update::Patience;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// What the link needs of it. Everything here can take most of two minutes, so never with the link's lock held.
pub trait Own: Send + Sync {
    /// Whether they could be set aside. Nothing is changed, and nobody has to wait. The error says what is in the way.
    fn check(&self) -> Result<(), String>;

    /// Holds all still, counts the records, has `write` put the name of their folder into `mac.json` with the role `joined`, and then moves
    /// them. `write` says whether that is written: if not, nothing is moved. If `mac.json` names a folder already, it goes on from there
    /// and does not call `write`.
    ///
    /// `wanted` is asked when nobody else is moving them any more, and before anything is held: the user can have left meanwhile.
    ///
    /// **An error means that nothing was written.** After that, this Mac has joined, and what goes wrong is in `Old::waits`. `None`:
    /// `wanted` or `write` has said no.
    fn set_aside(
        &self,
        until: Instant,
        wanted: &dyn Fn() -> bool,
        write: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Option<Old>, String>;

    /// Holds all still, puts the records back, and has `write` put the role `records` into `mac.json`. If that is not written, they are set
    /// aside again. If Millryte has changed since they were set aside, they are backed up first, and without that this Mac does not leave.
    /// An error means that this Mac is joined as before. If they could not all be set aside again, `now` says so.
    fn put_back(&self, write: &mut dyn FnMut() -> bool) -> Result<(), String>;

    /// What `mac.json` and the disk say now, and whether nothing is left to do. `None`: this Mac uses its own records.
    /// **It waits for nobody who moves them**: the link asks with its lock held, and `wanted` and `write` take that lock.
    fn now(&self) -> Option<(Old, bool)>;

    /// At a start, before anybody can join: deletes what was prepared for a join that came to nothing.
    fn tidy(&self);
}

/// The one of an app.
pub struct Records {
    config: Config,
    tools: Weak<Supervisor>,
    looker: Looker,
    patience: Patience,
    /// The user can leave while they are still being set aside.
    one: Mutex<()>,
}

impl Records {
    pub fn of(config: &Config, tools: &Arc<Supervisor>) -> Records {
        Records {
            looker: Looker::new(&config.helper),
            config: config.clone(),
            tools: Arc::downgrade(tools),
            patience: Patience::default(),
            one: Mutex::default(),
        }
    }

    fn tools(&self) -> Result<Arc<Supervisor>, String> {
        self.tools
            .upgrade()
            .ok_or_else(|| "Millryte is ending".into())
    }

    fn places(&self) -> Result<Vec<Place>, String> {
        old::places(&self.config, |_| None)
    }

    fn look<'a>(
        &self,
        lock: &'a Alone,
        stores: &[PathBuf],
        until: Instant,
    ) -> Result<Quiet<'a>, String> {
        let until = until.min(Instant::now() + self.patience.hold);
        hold::quiet(lock, stores, &self.looker, until).map_err(|e| match e {
            NotQuiet::Open(_) => format!("{e}. Close it, and try again"),
            NotQuiet::NoAnswer(_) => format!("{e}. Try again in a minute"),
        })
    }

    fn away(&self) -> Result<Option<keep::Away>, String> {
        keep::away(&self.config.home).map_err(|e| e.to_string())
    }

    /// `waits`: what went wrong just now.
    fn old(&self, archive: PathBuf, waits: Option<String>) -> Old {
        let about = old::about(&archive);
        let title = |tool: &str| {
            let t = self.config.tools.iter().find(|t| t.name == tool);
            t.map_or(tool, |t| &t.title).to_owned()
        };
        let set_aside = about.as_ref().ok().and_then(old::About::set_aside);
        let differ = about.iter().flat_map(|a| &a.tools);
        let differ = differ.filter(|k| k.differs.is_some());
        Old {
            differs: differ.map(|k| title(&k.tool)).collect(),
            folder: archive,
            waits,
            not_left: None,
            set_aside,
            not_yet: false,
        }
    }
}

impl Own for Records {
    fn check(&self) -> Result<(), String> {
        let named = self.config.tools.iter().filter_map(|t| t.store.as_ref());
        let named: Vec<_> = named.map(|s| s.variable.as_str()).collect();
        // One that is set elsewhere would leave records behind without a word, so not knowing is a no.
        let user = env::of_user(&named).ok_or(
            "Your login shell did not say in 10 seconds whether it sets another place for them. Try again in a minute",
        )?;
        let places = old::places(&self.config, |v| user.get(v).cloned())?;
        old::check(&self.config.home, &places)
    }

    fn set_aside(
        &self,
        until: Instant,
        wanted: &dyn Fn() -> bool,
        write: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Option<Old>, String> {
        let _one = self.one.lock().unwrap();
        if !wanted() {
            return Ok(None);
        }
        let (home, tools) = (&self.config.home, self.tools()?);
        let places = self.places()?;
        let away = self.away()?;
        // One that had joined before anything was set aside can have been updated since.
        let version = away.is_none().then(crate::version);
        let named = away.and_then(|a| a.archive);
        let named = named.map(|n| old::folder(home, &n)).transpose()?;
        if let Some(archive) = &named {
            // Commands wait during a hold, and this is tried again and again. So nobody waits for a store that is open anyway.
            let open = self.looker.who(&old::stores(&places, archive), LIMIT);
            if let Some((p, _)) = open.unwrap_or_default().first() {
                return Err(format!("{p} still has a tool's data open"));
            }
        }
        let step = |s: &str| crate::kill_here("own", s, || {});
        role::held(home, &tools, &self.patience, until, |lock| {
            let (archive, quiet) = match named {
                Some(archive) => {
                    let quiet = self.look(lock, &old::stores(&places, &archive), until)?;
                    (archive, quiet)
                }
                None => {
                    let stores: Vec<_> = places.iter().map(Place::store).collect();
                    let quiet = self.look(lock, &stores, until)?;
                    let name = old::prepare(home, &places, version, &quiet)?;
                    let archive = old::folder(home, &name)?;
                    step("prepared");
                    // What was prepared stays until the next start or the next join: nobody knows for certain what the file says.
                    if !write(&name) {
                        return Ok(None);
                    }
                    step("joined");
                    (archive, quiet)
                }
            };
            let done = old::put_aside(home, &places, &archive, &quiet);
            Ok(Some(self.old(archive, done.err())))
        })
    }

    fn put_back(&self, write: &mut dyn FnMut() -> bool) -> Result<(), String> {
        let _one = self.one.lock().unwrap();
        let (home, tools) = (&self.config.home, self.tools()?);
        let places = self.places()?;
        let named = self.away()?.and_then(|a| a.archive);
        let named = named.map(|n| old::folder(home, &n)).transpose()?;
        let step = |s: &str| crate::kill_here("own", s, || {});
        // Until all is still and nobody has a store open. A backup after that takes as long as it takes.
        let until = Instant::now() + self.patience.stop + self.patience.hold * 2;
        role::held(home, &tools, &self.patience, until, |lock| {
            let Some(archive) = named else {
                // They have never left their place.
                write();
                return Ok(());
            };
            old::may_come_back(home, &archive)?;
            let quiet = self.look(lock, &old::stores(&places, &archive), until)?;
            let again = || {
                if let Err(e) = old::put_aside(home, &places, &archive, &quiet) {
                    crate::tell!("millryte: this Mac's own records are not all set aside: {e}");
                }
            };
            if old::back_up(home, &places, &archive, &quiet)?.is_some() {
                step("backed up");
            }
            old::put_back(&places, &archive, &quiet).inspect_err(|_| again())?;
            step("back");
            if !write() {
                again();
                return Ok(());
            }
            step("left");
            if let Err(e) = old::clear_unused(home, None) {
                crate::tell!("millryte: the empty folder of the old records stays: {e}");
            }
            Ok(())
        })
    }

    fn now(&self) -> Option<(Old, bool)> {
        let away = self.away().ok()??;
        let archive = away.archive.map(|n| old::folder(&self.config.home, &n));
        let Some(Ok(archive)) = archive else {
            let none = Old {
                not_yet: true,
                ..Old::default()
            };
            return Some((none, false));
        };
        let done = self.places().is_ok_and(|p| {
            let about = old::about(&archive);
            about.is_ok_and(|a| old::is_finished(&a, &p, &archive))
        });
        let mut now = self.old(archive, None);
        now.not_yet = !done;
        Some((now, done))
    }

    fn tidy(&self) {
        // Only if the file can be read. Otherwise nobody knows which one is in use.
        let Ok(away) = self.away() else { return };
        let named = away.and_then(|a| a.archive);
        if let Err(e) = old::clear_unused(&self.config.home, named.as_deref()) {
            crate::tell!("millryte: an unused folder for old records stays: {e}");
        }
    }
}

impl Hands for Records {
    fn places(&self) -> Result<Vec<Place>, String> {
        Records::places(self)
    }

    fn says(&self) -> Result<Vec<(String, Says)>, String> {
        let one = |t: &crate::config::ToolConfig| {
            let h = health::check(t, self.patience.health_wait);
            let h = h.map_err(|e| format!("{} does not say what it has: {e}", t.title))?;
            Ok((t.name.clone(), Says::of(&h)))
        };
        self.config.tools.iter().map(one).collect()
    }

    fn held(&self, f: &mut dyn FnMut(&Alone) -> Result<(), String>) -> Result<(), String> {
        let _one = self.one.lock().unwrap();
        let until = Instant::now() + self.patience.stop + self.patience.hold * 2;
        let (home, tools) = (&self.config.home, self.tools()?);
        role::held(home, &tools, &self.patience, until, |lock| f(lock))
    }

    fn quiet<'a>(&self, lock: &'a Alone, stores: &[PathBuf]) -> Result<Quiet<'a>, String> {
        self.look(lock, stores, Instant::now() + self.patience.hold)
    }

    fn tried(&self, sent: Option<&Sent>) -> Option<Vec<Tried>> {
        let tools = self.tools.upgrade()?;
        let one = |t: &crate::config::ToolConfig| {
            let now = tools.tool(&t.name)?;
            let wrong = match now.state {
                State::Running => {
                    // It can have stopped since. Then its state says so the next time.
                    let h = health::check(t, self.patience.health_wait).ok()?;
                    let had = sent.and_then(|s| s.says.iter().find(|(n, _)| *n == t.name));
                    had.and_then(|(_, had)| lacks(had, &Says::of(&h)))
                }
                // For the hold, and not by the user.
                State::Stopped if now.summary == role::WHY => return None,
                State::Stopped => Some("The user has stopped it".into()),
                State::GaveUp | State::Refused | State::PortTaken | State::Missing => {
                    Some(now.reason.unwrap_or(now.summary))
                }
                State::Starting | State::Restarting | State::Stopping | State::Elsewhere => {
                    return None
                }
            };
            let tool = t.name.clone();
            Some(Tried { tool, wrong })
        };
        self.config.tools.iter().map(one).collect()
    }
}

/// What moves the records of an app to another Mac. **Nothing that a user can reach begins it**, see `Mover::give_to`.
pub(crate) fn moves(config: &Config, tools: &Arc<Supervisor>) -> Moving {
    let hands = Records::of(config, tools);
    // The steps are asked for once.
    let hands = Mutex::new(Some(Box::new(hands) as Box<dyn Hands>));
    let c = config.clone();
    let check = move |at: &Path, sent: &Sent| {
        let me = keep::me(&c.home).map_err(|e| vec![e.to_string()])?;
        let (_, id, name) = me.ok_or_else(|| vec!["This Mac has no id".to_owned()])?;
        let places = old::places(&c, |_| None).map_err(|e| vec![e])?;
        let (tools, patience) = (&c.tools, Patience::default());
        moving::check_arrived(&c.home, tools, &places, at, sent, (&id, &name), &patience)
    };
    Moving {
        steps: Box::new(move |link| {
            let hands = hands.lock().unwrap().take().expect("asked for once");
            Arc::new(MoverRef(Mover::new(link, hands)))
        }),
        tools: config.tools.iter().map(|t| t.name.clone()).collect(),
        check: Box::new(check),
    }
}

/// What a tool lacks that it had on the other Mac. **More is nothing wrong**: it is in use already.
fn lacks(had: &Says, has: &Says) -> Option<String> {
    if had.version != has.version {
        let (a, b) = (had.version, has.version);
        return Some(format!("Its store was version {a}, and is {b}"));
    }
    if had.old_rows_mac != has.old_rows_mac {
        return Some("Its old rows would show another Mac".into());
    }
    let less = |(what, n): (&String, &i64)| {
        let now = has.counts.get(what).copied().unwrap_or(0);
        (now < *n).then(|| format!("{what}: there were {n}, and there are {now}"))
    };
    had.counts.iter().find_map(less)
}

/// How long one try to finish it may take, once this Mac has joined.
pub(crate) const TRY: Duration = Duration::from_secs(100);
/// Between two tries.
pub(crate) const AGAIN: Duration = Duration::from_secs(30);
