//! What the menu shows and what `millryte status` prints: one value, made in one place, so that the two cannot
//! say different things.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// The app's own version.
    pub version: String,
    pub tools: Vec<ToolStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolStatus {
    pub name: String,
    pub title: String,
    pub address: String,
    pub state: State,
    /// One short line about the state. The menu shows it under the tool's name.
    pub summary: String,
    /// Why, when there is more to say.
    pub reason: Option<String>,
    /// Whether the user has to do something about it. Puts a dot on the menu-bar icon.
    pub needs_attention: bool,
    pub pid: Option<i32>,
    /// What the tool last reported about itself.
    pub version: Option<String>,
    pub last_use: Option<String>,
    pub unsent: bool,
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

impl Status {
    pub fn needs_attention(&self) -> bool {
        self.tools.iter().any(|t| t.needs_attention)
    }

    /// For a person or an agent at a terminal.
    pub fn text(&self) -> String {
        let wide = self.tools.iter().map(|t| t.name.len()).max().unwrap_or(0);
        let mut s = format!("Millryte {}\n", self.version);
        for t in &self.tools {
            s += &format!("  {:wide$}  {}  {}\n", t.name, t.address, t.summary);
            if let Some(r) = &t.reason {
                s += &format!("  {:wide$}  {r}\n", "");
            }
            if t.needs_attention {
                s += &format!("  {:wide$}  log: {}\n", "", t.log);
            }
        }
        s
    }
}
