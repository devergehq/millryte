//! What the menu holds, as plain data. To arrange the menu differently, change `menu` here and nothing else:
//! `menu.rs` shows whatever this returns, and does what each entry's `Action` says.

use millryte::status::{State, Status, ToolStatus};
use millryte::supervisor::Act;
use std::time::Instant;

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Open an address in the browser.
    Open(String),
    /// Open a tool as soon as it runs. `start`: ask for that first.
    OpenWhenUp {
        tool: String,
        start: bool,
    },
    /// Open a file.
    Log(String),
    Tool(Act, String),
    RestartAll,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    Good,
    Off,
    Busy,
    Bad,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Entry {
    /// Empty for a line between two groups.
    pub label: String,
    pub below: String,
    pub mark: Option<Mark>,
    /// Without an action or children, the entry is grey.
    pub action: Option<Action>,
    pub children: Vec<Entry>,
    /// With the command key.
    pub key: &'static str,
}

fn line() -> Entry {
    Entry::default()
}

fn entry(label: &str, action: Option<Action>) -> Entry {
    Entry {
        label: label.into(),
        action,
        ..Entry::default()
    }
}

fn mark(s: State) -> Mark {
    match s {
        State::Running => Mark::Good,
        State::Stopped => Mark::Off,
        State::Starting | State::Stopping | State::Restarting => Mark::Busy,
        _ if s.needs_attention() => Mark::Bad,
        _ => Mark::Off,
    }
}

/// A menu is as wide as its longest line.
fn short(s: &str) -> String {
    if s.chars().count() <= 70 {
        return s.into();
    }
    s.chars().take(69).chain(['…']).collect()
}

/// The row of a tool. A click does the most useful thing there is: open it, or else help to get there.
fn row(t: &ToolStatus) -> Entry {
    let action = match t.state {
        State::Running => Some(Action::Open(t.address.clone())),
        State::Stopped => Some(Action::OpenWhenUp {
            tool: t.name.clone(),
            start: true,
        }),
        State::Starting => Some(Action::OpenWhenUp {
            tool: t.name.clone(),
            start: false,
        }),
        s if s.needs_attention() => Some(Action::Log(t.log.clone())),
        _ => None,
    };
    // A tool that refuses to start says why in a sentence. Any other reason is an exit code or the like, which
    // belongs in the log and in `millryte status`.
    let below = match (&t.reason, t.state) {
        (Some(r), State::Refused) => format!("{}: {r}", t.summary),
        _ => t.summary.clone(),
    };
    Entry {
        below: short(&below),
        mark: Some(mark(t.state)),
        ..entry(&t.title, action)
    }
}

/// Everything else that can be done to a tool, under its name.
fn manage(tools: &[ToolStatus]) -> Vec<Entry> {
    let mut all = Vec::new();
    for t in tools {
        let act = |label, a| entry(label, Some(Action::Tool(a, t.name.clone())));
        all.push(entry(&t.title, None));
        if t.state.is_up() {
            all.extend([act("Stop", Act::Stop), act("Restart", Act::Restart)]);
        } else {
            all.push(act("Start", Act::Start));
        }
        all.extend([entry("Show Log", Some(Action::Log(t.log.clone()))), line()]);
    }
    all.push(entry("Restart All Tools", Some(Action::RestartAll)));
    all
}

pub fn menu(s: &Status) -> Vec<Entry> {
    let mut all = vec![entry(&format!("Millryte {}", s.version), None), line()];
    all.extend(s.tools.iter().map(row));
    all.extend([
        line(),
        Entry {
            children: manage(&s.tools),
            ..entry("Manage Tools", None)
        },
        line(),
        Entry {
            key: "q",
            ..entry("Quit Millryte", Some(Action::Quit))
        },
    ]);
    all
}

/// Of the tools that wait to be opened: the addresses to open now. Those are taken off the list, and so are the
/// ones that will not get there without the user.
pub fn ready(waiting: &mut Vec<(String, Instant)>, s: &Status) -> Vec<String> {
    let mut open = Vec::new();
    waiting.retain(|(name, until)| {
        let Some(t) = s.tools.iter().find(|t| t.name == *name) else {
            return false;
        };
        if t.state == State::Running {
            open.push(t.address.clone());
            return false;
        }
        !t.needs_attention && Instant::now() < *until
    });
    open
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: State, reason: Option<&str>) -> Status {
        let tool = ToolStatus {
            name: "floor".into(),
            title: "Floor".into(),
            address: "http://floor.localhost:4777".into(),
            state,
            summary: "a summary".into(),
            reason: reason.map(Into::into),
            needs_attention: state.needs_attention(),
            pid: None,
            version: None,
            last_use: None,
            unsent: false,
            log: "/l/floor.log".into(),
        };
        Status {
            version: "1.2.3".into(),
            tools: vec![tool],
        }
    }

    fn click(state: State) -> Option<Action> {
        menu(&status(state, None))[2].action.clone()
    }

    #[test]
    fn a_click_on_a_tool_opens_it_or_helps_to_get_there() {
        let when_up = |start| {
            Some(Action::OpenWhenUp {
                tool: "floor".into(),
                start,
            })
        };
        let log = Some(Action::Log("/l/floor.log".into()));
        let open = Some(Action::Open("http://floor.localhost:4777".into()));
        assert_eq!(click(State::Running), open);
        assert_eq!(click(State::Stopped), when_up(true));
        assert_eq!(click(State::Starting), when_up(false));
        for s in [
            State::GaveUp,
            State::Refused,
            State::PortTaken,
            State::Missing,
        ] {
            assert_eq!(click(s), log);
        }
        assert_eq!(click(State::Restarting), None);
        assert_eq!(click(State::Stopping), None);
    }

    #[test]
    fn the_name_is_on_top_and_what_a_person_can_use_is_under_the_tool() {
        let m = menu(&status(State::GaveUp, Some("it ended with code 1")));
        assert_eq!(m[0].label, "Millryte 1.2.3");
        assert_eq!((m[2].label.as_str(), m[2].mark), ("Floor", Some(Mark::Bad)));
        assert_eq!(m[2].below, "a summary", "an exit code is for the log");
        let m = menu(&status(State::Refused, Some("this store is newer")));
        assert_eq!(m[2].below, "a summary: this store is newer");
        let m = menu(&status(State::Refused, Some(&"é".repeat(300))));
        assert_eq!(
            m[2].below.chars().count(),
            70,
            "a long reason does not make a wide menu"
        );
    }

    #[test]
    fn the_rest_is_in_one_submenu_by_tool() {
        let labels = |state| {
            let m = menu(&status(state, None));
            let all = m
                .iter()
                .find(|e| e.label == "Manage Tools")
                .unwrap()
                .children
                .clone();
            all.into_iter()
                .map(|c| c.label)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
        };
        let up = ["Floor", "Stop", "Restart", "Show Log", "Restart All Tools"];
        assert_eq!(labels(State::Running), up);
        assert_eq!(
            labels(State::GaveUp),
            ["Floor", "Start", "Show Log", "Restart All Tools"]
        );
    }

    #[test]
    fn a_tool_that_waits_is_opened_once_when_it_runs() {
        let later = Instant::now() + std::time::Duration::from_secs(60);
        let mut w = vec![("floor".to_string(), later)];
        assert!(ready(&mut w, &status(State::Stopped, None)).is_empty());
        assert!(ready(&mut w, &status(State::Starting, None)).is_empty());
        assert_eq!(
            ready(&mut w, &status(State::Running, None)),
            ["http://floor.localhost:4777"]
        );
        assert!(w.is_empty());
        for (state, until) in [(State::Refused, later), (State::Starting, Instant::now())] {
            let mut w = vec![("floor".to_string(), until)];
            assert!(ready(&mut w, &status(state, None)).is_empty() && w.is_empty());
        }
    }
}
