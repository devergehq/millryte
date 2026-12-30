//! What the menu shows and what `millryte status` prints: one value, made in one place, so that the two cannot
//! say different things.

use crate::link::{words as macs, LinkStatus};
use crate::update::helper::Told;
use crate::update::offers::{Look, Offer};
use crate::update::words::{self, Said};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// The app's own version.
    pub version: String,
    /// Not the user's own app: another identifier, folder, port or program, or a stand-in for a tool.
    pub test_copy: bool,
    /// Why no tool runs, when that is so for all of them, and what to do about it.
    #[serde(default)]
    pub notice: Option<Notice>,
    /// What is wrong with the commands on PATH, a line each.
    #[serde(default)]
    pub commands: Vec<String>,
    /// About an update that is over, or was not begun.
    #[serde(default)]
    pub update: Option<Said>,
    /// macOS did not show what `update` says, because the user has not allowed notifications.
    #[serde(default)]
    pub notifications_off: bool,
    /// A newer version, which waits for a click in the menu.
    #[serde(default)]
    pub offer: Option<Offer>,
    /// Not there in an app that does not update itself.
    #[serde(default)]
    pub look: Option<Look>,
    /// About other Macs. Not there in normal mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<LinkStatus>,
    pub tools: Vec<ToolStatus>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    /// A few sentences.
    pub text: String,
    /// Whether something is wrong. An update that is being finished is not.
    pub wrong: bool,
    /// Quitting now would count as a new version that does not work, or leave nobody to say what an update waits for.
    #[serde(default)]
    pub busy: bool,
    /// Millryte has to be switched on in System Settings.
    #[serde(default)]
    pub login_items: bool,
    /// What an update waits for, with what the user can decide.
    #[serde(default)]
    pub told: Option<Box<Told>>,
    /// Everybody who has a store open, if the text does not name them all.
    #[serde(default)]
    pub open: Vec<String>,
}

impl Notice {
    /// From the helper of an update.
    pub fn from_helper(t: Told, title: impl Fn(&str) -> String) -> Notice {
        let (text, open) = match &t.open {
            Some(h) => words::waits_for(h, title),
            None => (t.text.clone(), vec![]),
        };
        Notice {
            login_items: false,
            text,
            open,
            wrong: true,
            busy: true,
            told: Some(Box::new(t)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolStatus {
    pub name: String,
    pub title: String,
    /// Its own address on this Mac, which always works.
    pub address: String,
    /// The host name that the user has set, while it runs with one.
    #[serde(default)]
    pub hostname: Option<String>,
    pub state: State,
    /// One short line about the state. The menu shows it under the tool's name.
    pub summary: String,
    /// Why, when there is more to say.
    pub reason: Option<String>,
    /// What the user should know about the last Open. The menu shows it while the tool runs.
    pub note: Option<String>,
    /// Whether the user has to do something about it. Puts a dot on the menu-bar icon.
    pub needs_attention: bool,
    pub pid: Option<i32>,
    /// What the tool last reported about itself.
    pub version: Option<String>,
    pub last_use: Option<String>,
    pub unsent: bool,
    /// It is the stand-in, and not the tool.
    pub stand_in: bool,
    pub log: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Starting,
    Running,
    Stopping,
    /// By the user, until they start it or the app starts again.
    Stopped,
    /// It crashed, and will be started again.
    Restarting,
    /// It crashed too often. The app does not try again by itself.
    GaveUp,
    /// It would not start, and said why. Trying again would not help.
    Refused,
    /// Another program has its port. The app keeps trying.
    PortTaken,
    /// Its program is not in the app.
    Missing,
    /// This Mac has joined another one and uses the records there, so the tool does not run here.
    Elsewhere,
}

impl State {
    pub fn needs_attention(self) -> bool {
        matches!(
            self,
            State::GaveUp | State::Refused | State::PortTaken | State::Missing
        )
    }

    /// Whether Stop makes sense, and not Start.
    pub fn is_up(self) -> bool {
        matches!(
            self,
            State::Starting | State::Running | State::Restarting | State::PortTaken
        )
    }
}

impl ToolStatus {
    /// Where to open it.
    pub fn page(&self) -> String {
        match &self.hostname {
            Some(h) => format!("https://{h}"),
            None => self.address.clone(),
        }
    }
}

impl Status {
    pub fn needs_attention(&self) -> bool {
        self.notice.as_ref().is_some_and(|n| n.wrong)
            || !self.commands.is_empty()
            || self.link.as_ref().is_some_and(LinkStatus::needs_attention)
            || self.tools.iter().any(|t| t.needs_attention)
    }

    /// The first line of the menu, and of `millryte status`.
    pub fn heading(&self) -> String {
        let test = if self.test_copy {
            ", TEST COPY, not your real tools"
        } else {
            ""
        };
        format!("Millryte {}{test}", self.version)
    }

    /// For a person or an agent at a terminal.
    pub fn text(&self) -> String {
        let wide = self.tools.iter().map(|t| t.name.len()).max().unwrap_or(0);
        let mut s = format!("{}\n", self.heading());
        if let Some(n) = &self.notice {
            s += &format!("  {}\n", n.text);
            for o in &n.open {
                s += &format!("  open: {o}\n");
            }
        }
        for t in &self.tools {
            s += &format!("  {:wide$}  {}  {}\n", t.name, t.page(), t.summary);
            for r in t.reason.iter().chain(&t.note) {
                s += &format!("  {:wide$}  {r}\n", "");
            }
            if t.needs_attention {
                s += &format!("  {:wide$}  log: {}\n", "", t.log);
            }
        }
        for c in &self.commands {
            s += &format!("  {c}\n");
        }
        for l in self.link.iter().flat_map(macs::lines) {
            s += &format!("  {l}\n");
        }
        if let Some(o) = &self.offer {
            s += &format!("  {}\n", words::offer(o).0);
        }
        if let Some(u) = &self.update {
            s += &format!("  {}\n", u.text);
            for o in &u.open {
                s += &format!("  open: {o}\n");
            }
            for k in &u.kept {
                s += &format!("  kept: {}\n", k.display());
            }
        }
        s
    }
}
