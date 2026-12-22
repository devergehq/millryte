//! All the tools together.

use crate::config::{Config, Timing};
use crate::status::Status;
use crate::tool::{Msg, Runner, Shared};
use serde::{Deserialize, Serialize};
use std::io::Result;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// What a person can ask of a tool, from the menu or with the command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    Start,
    Stop,
    Restart,
}

struct Tool {
    name: String,
    tx: Sender<Msg>,
    shared: Arc<Mutex<Shared>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

pub struct Supervisor {
    tools: Vec<Tool>,
    real: bool,
}

impl Supervisor {
    /// Take every port and start every tool. Returns at once.
    pub fn start(config: &Config, timing: Timing) -> Result<Supervisor> {
        let logs = config.home.join("logs");
        std::fs::create_dir_all(&logs)?;
        let tools = config.tools.iter().map(|t| {
            let (tx, rx) = channel();
            let shared = Arc::new(Mutex::new(Shared::new(t, &logs)));
            let runner = Runner {
                tool: t.clone(),
                timing,
                home: config.home.clone(),
                helper: config.helper.clone(),
                shared: shared.clone(),
                tx: tx.clone(),
                rx,
            };
            let thread = std::thread::Builder::new()
                .name(t.name.clone())
                .spawn(move || runner.run())?;
            Ok(Tool {
                name: t.name.clone(),
                tx,
                shared,
                thread: Mutex::new(Some(thread)),
            })
        });
        Ok(Supervisor {
            tools: tools.collect::<Result<_>>()?,
            real: config.real,
        })
    }

    pub fn status(&self) -> Status {
        let tools: Vec<_> = self
            .tools
            .iter()
            .map(|t| t.shared.lock().unwrap().now())
            .collect();
        Status {
            version: env!("CARGO_PKG_VERSION").into(),
            test_copy: !self.real || tools.iter().any(|t| t.stand_in),
            tools,
        }
    }

    /// False when there is no such tool. Waits a moment, so that a status read next shows that it was heard.
    pub fn act(&self, tool: &str, act: Act) -> bool {
        let Some(t) = self.tools.iter().find(|t| t.name == tool) else {
            return false;
        };
        let (tx, heard) = channel();
        if t.tx.send(Msg::Act(act, tx)).is_ok() {
            let _ = heard.recv_timeout(Duration::from_secs(1));
        }
        true
    }

    pub fn address(&self, tool: &str) -> Option<String> {
        let t = self.tools.iter().find(|t| t.name == tool)?;
        Some(t.shared.lock().unwrap().now().address)
    }

    /// Shown with the tool until it is taken back with `None`.
    pub(crate) fn note(&self, tool: &str, note: Option<&str>) {
        if let Some(t) = self.tools.iter().find(|t| t.name == tool) {
            t.shared.lock().unwrap().note(note);
        }
    }

    /// Have a tool send a sign-in link for this ticket (part 7). False when it does not run or does not listen.
    /// Not an `Act`: the control socket takes those from any program, and only the menu may ask for a link.
    pub(crate) fn ask_for_link(&self, tool: &str, ticket: &str) -> bool {
        let Some(t) = self.tools.iter().find(|t| t.name == tool) else {
            return false;
        };
        let (tx, heard) = channel();
        t.tx.send(Msg::Open(ticket.into(), tx)).is_ok()
            && heard.recv_timeout(Duration::from_secs(1)) == Ok(true)
    }

    /// Stop every tool, all at the same time, and wait until they have ended: at most 7 seconds and a little.
    pub fn quit(&self) {
        for t in &self.tools {
            let _ = t.tx.send(Msg::Quit);
        }
        for t in &self.tools {
            if let Some(h) = t.thread.lock().unwrap().take() {
                let _ = h.join();
            }
        }
    }
}
