//! Puts the link and [`Side`] together. The app gives one of these to its link.

use super::link::{Answers, Calls};
use super::pass;
use super::run::Tool;
use super::side::{Is, Side};
use crate::config::Config;
use crate::link::keep::{self, Role};
use crate::link::Handle;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Until it is tried again to answer at `calls.sock`, after a full disk for example.
const AGAIN: Duration = Duration::from_secs(1);

pub struct Wired {
    home: PathBuf,
    side: Side,
    /// This Mac's agents are answered at `calls.sock`. That stays once it has begun: after this Mac has left the other one, no launcher
    /// asks there, and whoever does hears that it has not joined one.
    passes: Arc<Mutex<bool>>,
}

impl Wired {
    /// Makes nothing yet.
    pub fn of(config: &Config) -> Wired {
        let tool = |t: &crate::config::ToolConfig| {
            let (program, env) = (t.program.clone(), t.env.clone());
            (t.name.clone(), Tool { program, env })
        };
        let home = config.home.clone();
        let role = move || {
            Ok(match keep::role(&home)? {
                None => Is::Alone,
                Some((Role::Records, me)) => Is::Records(me),
                Some((Role::Joined, _)) => Is::Joined,
            })
        };
        Wired {
            home: config.home.clone(),
            side: Side::new(
                config.home.clone(),
                config.tools.iter().map(tool).collect(),
                role,
            ),
            passes: Arc::default(),
        }
    }

    fn pass_on(&self, link: &Handle) {
        if std::mem::replace(&mut *self.passes.lock().unwrap(), true) {
            return;
        }
        let begin = |home: &PathBuf, link: &Handle| {
            pass::serve(home, Arc::new(pass::hello), Arc::new(link.clone()))
        };
        let Err(e) = begin(&self.home, link) else {
            return;
        };
        crate::tell!("millryte: calls.sock cannot be made yet, trying again: {e}");
        let (home, link, passes) = (self.home.clone(), link.clone(), self.passes.clone());
        let tries = move || {
            while link.joined() {
                std::thread::sleep(AGAIN);
                if begin(&home, &link).is_ok() {
                    return;
                }
            }
            *passes.lock().unwrap() = false;
        };
        if std::thread::Builder::new().spawn(tries).is_err() {
            *self.passes.lock().unwrap() = false;
        }
    }
}

impl Calls for Wired {
    fn answers(&self, link: &Handle) -> Result<Arc<dyn Answers>, String> {
        Ok(self.side.answers(link.clone())?)
    }
    fn role_changed(&self, link: &Handle) {
        // Agents wait for this, and removing the answers can take a while.
        if link.joined() {
            self.pass_on(link);
        }
        self.side.role_changed();
    }
    fn before_joining(&self) -> Result<(), String> {
        self.side.before_joining()
    }
    fn ending(&self) {
        self.side.ending()
    }
}
