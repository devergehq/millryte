//! Puts the link and [`Side`] together. The app gives one of these to its link.

use super::check::{Code, Refused};
use super::link::{Answers, Calls};
use super::pages::{At, Site};
use super::pass;
use super::run::Tool;
use super::side::{Is, Side};
use crate::config::Config;
use crate::link::keep::{self, Role};
use crate::link::Handle;
use crate::status::State;
use crate::supervisor::Supervisor;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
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

/// The page servers of this app.
struct Pages(Weak<Supervisor>);

impl Site for Pages {
    fn at(&self, tool: &str) -> Result<At, Refused> {
        let no = |why| Refused::new(Code::Unavailable, why);
        let t = self.0.upgrade().and_then(|s| s.tool(tool));
        let t = t.ok_or_else(|| no(format!("{tool} is not in Millryte there")))?;
        // While it runs, the app has its port. At any other time that could be somebody else's.
        if t.state != State::Running {
            let why = format!("{} does not run there at the moment", t.title);
            return Err(no(why));
        }
        let host = t.address.strip_prefix("http://");
        let at = host.and_then(|host| {
            Some(At {
                port: host.rsplit_once(':')?.1.parse().ok()?,
                host: host.into(),
            })
        });
        at.ok_or_else(|| no(format!("{} has no address there", t.title)))
    }
}

impl Wired {
    /// Makes nothing yet.
    pub(crate) fn of(config: &Config, tools: &Arc<Supervisor>) -> Wired {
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
                Some(Arc::new(Pages(Arc::downgrade(tools)))),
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
