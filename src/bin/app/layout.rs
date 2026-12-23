//! What the menu holds, as plain data. To arrange the menu differently, change `menu` here and nothing else:
//! `menu.rs` shows whatever this returns, and does what each entry's `Action` says.

use millryte::status::{State, Status, ToolStatus};
use millryte::supervisor::Act;
use std::time::Instant;

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Open a tool's page, signed in.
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
        State::Running => Some(Action::Open(t.name.clone())),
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
        (_, State::Running) => t.note.as_ref().unwrap_or(&t.summary).clone(),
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
        // Always as many rows, or the ones below would move under the pointer while the menu is open.
        if t.state.is_up() {
            all.extend([act("Stop", Act::Stop), act("Restart", Act::Restart)]);
        } else {
            all.extend([act("Start", Act::Start), entry("Restart", None)]);
        }
        all.extend([entry("Show Log", Some(Action::Log(t.log.clone()))), line()]);
    }
    all.push(entry("Restart All Tools", Some(Action::RestartAll)));
    all
}

pub fn menu(s: &Status) -> Vec<Entry> {
    let mut all = vec![entry(&s.heading(), None), line()];
    if let Some(n) = &s.notice {
        // No tool can be started, so there is nothing to click.
        all.extend(
            n.text
                .split_inclusive(". ")
                .map(|l| entry(&short(l.trim()), None)),
        );
        all.push(line());
        all.extend(s.tools.iter().map(|t| Entry {
            action: None,
            ..row(t)
        }));
    } else {
        all.extend(s.tools.iter().map(row));
        all.extend([
            line(),
            Entry {
                children: manage(&s.tools),
                ..entry("Manage Tools", None)
            },
        ]);
    }
    if !s.commands.is_empty() {
        all.push(line());
        all.extend(s.commands.iter().map(|c| entry(&short(c), None)));
    }
    if !s.names.is_empty() {
        all.push(line());
        all.extend(s.names.iter().map(|n| entry(&short(n), None)));
    }
    all.extend([
        line(),
        Entry {
            key: "q",
            ..entry("Quit Millryte", Some(Action::Quit))
        },
    ]);
    all
}

/// The word beside the icon. The user's own app has none.
pub fn beside_icon(s: &Status) -> &'static str {
    if s.test_copy {
        "TEST"
    } else {
        ""
    }
}

/// Shown when the pointer rests on the icon, and read out: the picture does not spell the name.
pub fn says(s: &Status) -> String {
    let test = if s.test_copy { " TEST COPY" } else { "" };
    let alert = if s.needs_attention() {
        ", a tool needs attention"
    } else {
        ""
    };
    format!("Millryte{test}{alert}")
}

/// A tool that the user wants opened as soon as it runs.
#[derive(Debug)]
pub struct Waiting {
    tool: String,
    until: Instant,
    /// Whether it has been seen on its way up. If it is stopped after that, nobody waits for it any more.
    seen: bool,
}

/// Once for each tool, however often it is clicked.
pub fn wait_for(waiting: &mut Vec<Waiting>, tool: &str, until: Instant) {
    waiting.retain(|w| w.tool != tool);
    waiting.push(Waiting {
        tool: tool.into(),
        until,
        seen: false,
    });
}

/// Of the tools that wait to be opened: the ones to open now. Those are taken off the list, and so are the
/// ones that will not get there without the user.
pub fn ready(waiting: &mut Vec<Waiting>, s: &Status) -> Vec<String> {
    let mut open = Vec::new();
    waiting.retain_mut(|w| {
        let Some(t) = s.tools.iter().find(|t| t.name == w.tool) else {
            return false;
        };
        if t.state == State::Running {
            open.push(t.name.clone());
            return false;
        }
        let stopped = matches!(t.state, State::Stopped | State::Stopping);
        let given_up = stopped && w.seen;
        w.seen |= !stopped;
        !given_up && !t.needs_attention && Instant::now() < w.until
    });
    open
}

/// What "Restart All Tools" restarts: not a tool that the user has stopped.
pub fn to_restart(s: &Status) -> Vec<String> {
    s.tools
        .iter()
        .filter(|t| !matches!(t.state, State::Stopped | State::Stopping))
        .map(|t| t.name.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: State, reason: Option<&str>) -> Status {
        let tool = ToolStatus {
            name: "floor".into(),
            title: "Floor".into(),
            address: "http://floor.localhost:4777".into(),
            hostname: None,
            state,
            summary: "a summary".into(),
            reason: reason.map(Into::into),
            note: None,
            needs_attention: state.needs_attention(),
            pid: None,
            version: None,
            last_use: None,
            unsent: false,
            stand_in: false,
            log: "/l/floor.log".into(),
        };
        Status {
            version: "1.2.3".into(),
            test_copy: false,
            notice: None,
            commands: vec![],
            names: vec![],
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
        let open = Some(Action::Open("floor".into()));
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
    fn why_no_tool_runs_is_said_first_and_nothing_can_be_started() {
        let mut s = status(State::Stopped, None);
        s.notice = Some(millryte::status::Notice {
            text: "One thing. Do another. ".into(),
            wrong: true,
        });
        let m = menu(&s);
        let labels: Vec<_> = m.iter().map(|e| e.label.as_str()).collect();
        let want = [
            "One thing.",
            "Do another.",
            "",
            "Floor",
            "",
            "Quit Millryte",
        ];
        assert_eq!(labels[2..], want);
        assert!(m[..m.len() - 1].iter().all(|e| e.action.is_none()));
        assert!(s.needs_attention());
        s.notice.as_mut().unwrap().wrong = false;
        assert!(!s.needs_attention(), "an update that is being finished");
    }

    #[test]
    fn a_command_that_was_replaced_is_said_under_the_tools() {
        let mut s = status(State::Running, None);
        let before = menu(&s);
        assert!(!s.needs_attention());
        s.commands = vec!["The command floor is not Millryte's: ~/.cargo/bin/floor".into()];
        assert!(s.needs_attention() && s.text().contains(&s.commands[0]));
        let now = menu(&s);
        assert_eq!(now.len(), before.len() + 2);
        let said = now.iter().find(|e| e.label == s.commands[0]).unwrap();
        assert!(said.action.is_none());
    }

    #[test]
    fn why_the_local_names_are_off_is_said_and_is_no_alarm() {
        let mut s = status(State::Running, None);
        s.names = vec!["Local names are off".into(), "To close it".into()];
        assert!(!s.needs_attention() && s.text().contains("To close it"));
        let labels: Vec<_> = menu(&s).into_iter().map(|e| e.label).collect();
        let end = [
            "",
            "Local names are off",
            "To close it",
            "",
            "Quit Millryte",
        ];
        assert!(labels.ends_with(&end.map(String::from)), "{labels:?}");
    }

    #[test]
    fn a_page_opened_without_signing_in_is_said_under_its_tool() {
        let mut s = status(State::Running, None);
        s.tools[0].note = Some("Opened without".into());
        assert_eq!(menu(&s)[2].below, "Opened without");
        s.tools[0].state = State::Stopped;
        assert_eq!(
            menu(&s)[2].below,
            "a summary",
            "what it does now matters more"
        );
    }

    #[test]
    fn a_test_copy_is_known_by_its_first_line_and_beside_the_icon() {
        let mut s = status(State::Running, None);
        assert_eq!(menu(&s)[0].label, "Millryte 1.2.3");
        assert_eq!((beside_icon(&s), says(&s).as_str()), ("", "Millryte"));
        s.test_copy = true;
        assert_eq!(
            menu(&s)[0].label,
            "Millryte 1.2.3, TEST COPY, not your real tools"
        );
        assert_eq!(beside_icon(&s), "TEST");
        assert_eq!(says(&s), "Millryte TEST COPY");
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
            ["Floor", "Start", "Restart", "Show Log", "Restart All Tools"]
        );
    }

    fn waits(until: Instant) -> Vec<Waiting> {
        let mut w = Vec::new();
        // Two clicks.
        wait_for(&mut w, "floor", until);
        wait_for(&mut w, "floor", until);
        w
    }

    #[test]
    fn a_tool_that_waits_is_opened_once_when_it_runs() {
        let later = Instant::now() + std::time::Duration::from_secs(60);
        let mut w = waits(later);
        assert!(ready(&mut w, &status(State::Stopped, None)).is_empty());
        assert!(ready(&mut w, &status(State::Starting, None)).is_empty());
        assert_eq!(ready(&mut w, &status(State::Running, None)), ["floor"]);
        assert!(w.is_empty());
        for (state, until) in [(State::Refused, later), (State::Starting, Instant::now())] {
            let mut w = waits(until);
            assert!(ready(&mut w, &status(state, None)).is_empty() && w.is_empty());
        }
    }

    #[test]
    fn a_tool_stopped_on_its_way_up_is_not_opened_later() {
        let mut w = waits(Instant::now() + std::time::Duration::from_secs(60));
        for state in [
            State::Starting,
            State::Stopping,
            State::Stopped,
            State::Running,
        ] {
            assert!(ready(&mut w, &status(state, None)).is_empty(), "{state:?}");
        }
    }

    #[test]
    fn rows_do_not_move_when_a_tool_changes() {
        let rows = |s| {
            menu(&status(s, None))
                .iter()
                .map(|e| e.children.len())
                .collect::<Vec<_>>()
        };
        for s in [
            State::GaveUp,
            State::Stopped,
            State::Stopping,
            State::Missing,
        ] {
            assert_eq!(rows(s), rows(State::Running), "{s:?}");
        }
    }

    #[test]
    fn restarting_all_leaves_a_stopped_tool_alone() {
        assert_eq!(to_restart(&status(State::Running, None)), ["floor"]);
        assert_eq!(to_restart(&status(State::GaveUp, None)), ["floor"]);
        assert!(to_restart(&status(State::Stopped, None)).is_empty());
    }
}
