//! **Every text about an update that the menu and `millryte status` show**, apart from what the helper waits for. The user has
//! agreed to these words, so a change goes to them first. Tools come in by name, and `title` gives what the menu calls them.

use super::helper::{and, Outcome, Report};
use super::offers::{Found, Offer};
use super::sessions::{Holding, Session};
use super::CalledOff;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::SystemTime;

/// What the user should know about an update that is over, or was not begun.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Said {
    /// Sentences.
    pub text: String,
    /// macOS did not let Millryte replace itself. The user can, in System Settings.
    #[serde(default)]
    pub refused: bool,
    /// Millryte has to be switched on in System Settings.
    #[serde(default)]
    pub login_items: bool,
    /// What stores held before they were put back.
    #[serde(default)]
    pub kept: Vec<PathBuf>,
    /// Everybody who has a tool's data open, if the text does not name them all.
    #[serde(default)]
    pub open: Vec<String>,
    /// Only for the app itself, to know when this need not be said any more.
    #[serde(skip)]
    pub until: Option<SystemTime>,
    #[serde(skip)]
    pub unchecked: Option<Box<Unchecked>>,
}

/// A version that is installed, and the tools that were broken before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unchecked {
    pub to: String,
    pub tools: Vec<String>,
    pub until: SystemTime,
}

fn installed(to: &str, tools: &[String], title: &impl Fn(&str) -> String) -> String {
    let tools: Vec<_> = tools.iter().map(|n| title(n)).collect();
    format!("Millryte {to} is installed. Not checked: {}.", and(&tools))
}

/// Leaves out a tool for good once it `works` with the new version, and says nothing when none is left or it is too late.
pub fn still(
    said: &mut Option<Said>,
    now: SystemTime,
    works: impl Fn(&str) -> bool,
    title: impl Fn(&str) -> String,
) {
    let Some(s) = said else { return };
    if s.until.is_some_and(|u| now >= u) {
        *said = None;
        return;
    }
    let Some(u) = &mut s.unchecked else { return };
    u.tools.retain(|t| !works(t));
    if u.tools.is_empty() || now >= u.until {
        *said = None;
    } else {
        s.text = installed(&u.to, &u.tools, &title);
    }
}

/// At the end of what is said about a version that did not work, as long as that is so.
pub const NOT_AGAIN: &str = " It is not offered again.";

pub const NO_UPDATES: &str = "This build of Millryte does not update itself.";
/// By the command. The version waits once, however often it is handed over.
pub const NO_ANSWER: &str =
    "Millryte did not answer. Look in its menu: if the version is not there, run this command again.";

pub const NO_ANSWER_TO_CHECK: &str =
    "Millryte did not answer. If there is a new version, it waits in the menu.";

pub fn accepted(version: &str) -> String {
    format!("Millryte {version} passed the checks and waits in the menu.")
}

pub fn not_accepted(why: &str) -> String {
    format!("This file was not accepted: {why}. Nothing was changed.")
}

pub fn unsound(version: &str) -> Said {
    Said {
        text: format!(
            "Millryte {version} is not offered, because its download did not pass the checks."
        ),
        ..Said::default()
    }
}

/// The line in the menu, and the one below it.
pub fn offer(o: &Offer) -> (String, &'static str) {
    let v = &o.version;
    if o.trying {
        let below = "Your tools keep running";
        return (format!("Trying Millryte {v} on a copy of your data"), below);
    }
    let more = if o.ask.is_empty() { "" } else { "…" };
    let below = "The tools restart and accept no changes for about a minute";
    (format!("Install Millryte {v}{more}"), below)
}

/// What a look for a new version came to: the title and the text of the window.
pub fn found(f: &Found) -> (String, String) {
    const NOT_CHECKED: &str = "Millryte could not check for updates";
    let (title, text) = match f {
        Found::Newest(now) => (
            "You have the newest version".into(),
            format!("Millryte {now}, checked just now."),
        ),
        Found::Ready(v) => (
            format!("Millryte {v} is ready to install"),
            "The tools restart and accept no changes for about a minute.".into(),
        ),
        Found::NoConnection => (
            NOT_CHECKED.into(),
            "This Mac has no connection to GitHub. Your version stays as it is.".into(),
        ),
        Found::NoAnswer => (
            NOT_CHECKED.into(),
            "GitHub did not give an answer that Millryte can use. Try again later.".into(),
        ),
        Found::NotSaved(why) => (
            NOT_CHECKED.into(),
            format!(
                "The new version could not be saved on this Mac: {} Your version stays as it is.",
                stop(why)
            ),
        ),
        Found::WentBack(v, why) => (
            went_back(v),
            format!(
                "{}You can try this version again. If it does not work, Millryte goes back by itself.",
                why.as_deref().map(|w| stop(w) + " ").unwrap_or_default()
            ),
        ),
        Found::Unsound(v) => (
            format!("Millryte {v} was not accepted"),
            "Its download did not pass the checks. Nothing was changed.".into(),
        ),
        Found::Nothing(now) => (
            "No version has been published yet".into(),
            format!("You have Millryte {now}."),
        ),
        Found::Updating => (
            "Millryte is being updated".into(),
            "Try again in a minute.".into(),
        ),
    };
    (title, text)
}

fn went_back(version: &str) -> String {
    format!("Millryte {version} did not work here before")
}

/// The same for the command. There is no button in Terminal, so it says where to go on.
pub fn found_in_terminal(f: &Found) -> String {
    match f {
        Found::Ready(_) => format!("{}. It waits in the menu.", found(f).0),
        Found::WentBack(v, why) => {
            let why = why.as_deref().map(|w| stop(w) + " ").unwrap_or_default();
            let before = went_back(v);
            format!("{before}. {why}To try it again, choose {CHECK} in the menu.")
        }
        _ => {
            let (title, text) = found(f);
            format!("{title}. {text}")
        }
    }
}

pub const CHECK: &str = "Check for updates…";

/// Below what macOS did not show as a notification.
pub const NOTIFICATIONS_OFF: &str = "Notifications are off. Turn them on…";

/// Seconds since 1970 by this Mac's own time.
fn local(s: u64) -> libc::tm {
    let s = s as libc::time_t;
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&s, &mut t) };
    t
}

fn day_and_month(t: &libc::tm) -> String {
    let months = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    format!("{} {}", t.tm_mday, months[t.tm_mon.clamp(0, 11) as usize])
}

/// The day by this Mac's own time, such as `28 December 2026`. `at` is in seconds since 1970.
pub fn day(at: u64) -> String {
    let t = local(at);
    format!("{} {}", day_and_month(&t), t.tm_year + 1900)
}

/// Below it. Both are seconds since 1970, and the text has this Mac's own time.
pub fn last_checked(at: u64, now: u64) -> String {
    let day = |t: &libc::tm| (t.tm_year, t.tm_yday);
    let t = local(at);
    // By the calendar, and not 24 hours ago: a day in spring is shorter.
    let today = local(now);
    let mut noon = today;
    (noon.tm_hour, noon.tm_mday, noon.tm_isdst) = (12, noon.tm_mday - 1, -1);
    let yesterday = local(unsafe { libc::mktime(&mut noon) }.max(0) as u64);
    let when = if day(&t) == day(&today) {
        "today".into()
    } else if day(&t) == day(&yesterday) {
        "yesterday".into()
    } else {
        format!("on {}", day_and_month(&t))
    };
    format!("Last checked {when} at {:02}:{:02}", t.tm_hour, t.tm_min)
}

/// Before the data of tools changes that do not work already: the title and the text. `tools` are what the menu calls them.
/// `may`: nobody knows whether all of it would change.
pub fn although(version: &str, tools: &[String], may: bool) -> (String, String) {
    let all = and(tools);
    let changes = if may { "may change" } else { "changes" };
    let (does, them, still) = match tools {
        [one] => ("does", "it", format!("{one} still does")),
        _ => ("do", "them", "they still do".into()),
    };
    (
        format!("Install Millryte {version} although {all} {does} not work?"),
        format!(
            "{all} {does} not work with the version you have now, so the update cannot be checked for {them}.\n\nThis update \
             {changes} how the data of {all} is stored. A backup is made first. If {still} not work afterwards, the new \
             version stays."
        ),
    )
}

/// More than these are a list of their own.
const NAMED: usize = 3;

/// Who has data open, as a sentence, what the user can do about it, and all of them if the sentence leaves some out.
fn holding(h: &Holding, title: impl Fn(&str) -> String) -> (String, &'static str, Vec<String>) {
    let mut sessions: Vec<&Session> = vec![];
    let mut programs = vec![];
    for b in &h.by {
        match &b.session {
            Some(s) if sessions.iter().any(|o| o.pid == s.pid) => {}
            Some(s) => sessions.push(s),
            None => programs.push(b.program.to_string()),
        }
    }
    let session = |s: &&Session| match &s.project {
        Some(p) => format!("“{}” ({p})", s.name),
        None => format!("“{}”", s.name),
    };
    let (ours, others) = (sessions.len(), programs.len());
    let mut all: Vec<String> = sessions.iter().map(session).collect();
    all.append(&mut programs);
    let data: Vec<String> = h.tools.iter().map(|t| title(t) + "'s").collect();
    let data = if data.is_empty() {
        "a tool's".into()
    } else {
        and(&data)
    };
    let text = if let [one] = &all[..] {
        let the = if ours == 1 { "The session " } else { "" };
        format!("{the}{one} still has {data} data open")
    } else {
        let count = |n: usize, what: &str| match n {
            0 => None,
            1 => Some(format!("1 {what}")),
            n => Some(format!("{n} {what}s")),
        };
        let who = [count(ours, "session"), count(others, "program")];
        let who = and(&who.into_iter().flatten().collect::<Vec<_>>());
        let names = if all.len() > NAMED {
            format!("{} and {} more", all[..NAMED].join(", "), all.len() - NAMED)
        } else {
            and(&all)
        };
        format!("{who} still have {data} data open: {names}")
    };
    // Said only if it is true for each one. Otherwise the old program would come back.
    let restart = h.by.iter().all(|b| b.restart);
    let what = match (ours, others) {
        (1, 0) if restart => "Close or restart it",
        (1, 0) => "Close it",
        (_, 0) if restart => "Close or restart them",
        (0, 1) => "Quit it",
        (0, _) => "Quit them",
        _ => "Close them",
    };
    let all = if all.len() > NAMED { all } else { vec![] };
    (text, what, all)
}

/// While data is put back. It goes on by itself.
pub fn waits_for(h: &Holding, title: impl Fn(&str) -> String) -> (String, Vec<String>) {
    let (text, what, all) = holding(h, title);
    (format!("{text}. {what}."), all)
}

fn open(to: &str, h: &Holding, title: impl Fn(&str) -> String) -> Said {
    let (text, what, open) = holding(h, title);
    Said {
        text: format!(
            "Millryte {to} was not installed. {text}. {what}, then install again. Nothing was changed."
        ),
        open,
        ..Said::default()
    }
}

fn stop(s: &str) -> String {
    format!("{}.", s.trim_end().trim_end_matches('.'))
}

/// How the last update ended. `None` if there is nothing to say. That one is installed is said `until` then.
pub fn ended(r: &Report, until: SystemTime, title: impl Fn(&str) -> String) -> Option<Said> {
    let to = r.to.as_deref()?;
    if let (Outcome::TryLater, Some(h)) = (r.outcome, &r.open) {
        return Some(open(to, h, title));
    }
    let why = r.why.as_deref().map(|w| format!(" {}", stop(w)));
    let why = why.unwrap_or_default();
    let all = |names: &[String]| names.iter().map(|n| title(n)).collect::<Vec<_>>();
    let mut said = Said::default();
    said.text = match r.outcome {
        Outcome::Bad if r.update.is_none() => format!(
            "Millryte {to} does not work with your data, so it was not installed.{why}{NOT_AGAIN}"
        ),
        Outcome::Bad => format!(
            "Millryte {to} did not work, so you have the version from before.{why}{NOT_AGAIN}"
        ),
        Outcome::TryLater => format!("Millryte {to} was not installed.{why}"),
        Outcome::Refused => {
            said.refused = true;
            "macOS did not let Millryte replace itself.".into()
        }
        Outcome::Worked if !r.unchecked.is_empty() => {
            said.unchecked = Some(Box::new(Unchecked {
                to: to.into(),
                tools: r.unchecked.clone(),
                until,
            }));
            installed(to, &r.unchecked, &title)
        }
        Outcome::Worked | Outcome::Kept => return None,
    };
    if !r.kept.is_empty() {
        let names: Vec<String> = r.kept.iter().map(|(t, _)| t.clone()).collect();
        let tools = and(&all(&names));
        said.text += &put_back(&names, &tools);
        said.kept = r.kept.iter().map(|(_, at)| at.clone()).collect();
    }
    Some(said)
}

fn put_back(names: &[String], tools: &str) -> String {
    if names.len() == 1 {
        format!(
            " {tools} has its data from before the update again. A copy of what it held after the update is kept."
        )
    } else {
        format!(
            " {tools} have their data from before the update again. Copies of what they held after the update are kept."
        )
    }
}

/// A tool of this version, by its title.
pub struct Change {
    pub title: String,
    /// Before and now, if both are known.
    pub versions: Option<(String, String)>,
}

/// The notification about a version that works: the title and the text. `unchecked` did not work before, neither in the app nor
/// on a copy of its data.
pub fn news_installed(
    to: &str,
    tools: &[Change],
    unchecked: &[String],
    title: impl Fn(&str) -> String,
) -> (String, String) {
    let versions = |c: &Change| c.versions.clone();
    let new = |c: &Change| {
        let (old, now) = versions(c).filter(|(o, n)| o != n)?;
        Some(format!("{} {old} → {now}", c.title))
    };
    let news: Vec<String> = tools.iter().filter_map(new).collect();
    let mut all = vec![];
    if !news.is_empty() {
        all.push(format!("{}.", news.join(", ")));
    }
    // Only if that is known of each.
    if tools.iter().all(|c| c.versions.is_some()) {
        all.extend(match (news.len(), tools.len() - news.len()) {
            (_, 0) => None,
            (0, _) => Some("The tools are unchanged.".to_owned()),
            (_, 1) => Some("The other tool is unchanged.".to_owned()),
            _ => Some("The other tools are unchanged.".to_owned()),
        });
    }
    if !unchecked.is_empty() {
        let names: Vec<String> = unchecked.iter().map(|t| title(t)).collect();
        all.push(format!(
            "{} already had a problem before the update.",
            and(&names)
        ));
    }
    (format!("Millryte {to} is installed"), all.join(" "))
}

/// About a version that was taken back.
pub fn news_went_back(r: &Report, title: impl Fn(&str) -> String) -> Option<(String, String)> {
    let (from, to) = (r.from.as_deref()?, r.to.as_deref()?);
    let names: Vec<String> = r.kept.iter().map(|(t, _)| title(t)).collect();
    let data = if r.safe {
        " No data was lost.".to_owned()
    } else if names.is_empty() {
        String::new()
    } else {
        put_back(&names, &and(&names))
    };
    let title = format!("Millryte {to} did not work");
    Some((title, format!("{from} is running again.{data}")))
}

/// About a version that was not installed after a click. The reason is the menu's.
pub fn news_put_off(to: &str, said: &Said) -> (String, String) {
    let title = format!("Millryte {to} was not installed");
    let text = said.text.strip_prefix(&format!("{title}. "));
    let text = text.unwrap_or(&said.text).to_owned();
    (title, text)
}

/// Why the update to this version was not begun. Nothing real has changed.
pub fn called_off(to: &str, why: &CalledOff, title: impl Fn(&str) -> String) -> Said {
    let not = format!("Millryte {to} was not installed.");
    match why {
        CalledOff::Bad { why, .. } => {
            let r = Report::not_begun(to, why);
            ended(&r, SystemTime::now(), title).unwrap_or_default()
        }
        CalledOff::SwitchedOff => Said {
            text: format!("{not} {} Nothing was changed.", stop(&why.to_string())),
            login_items: true,
            ..Said::default()
        },
        // It may be switched off all the same, so the way there is offered.
        CalledOff::NoHelper(why) => Said {
            text: format!(
                "{not} {} Check that Millryte is switched on under Login Items, then install again. Nothing was changed.",
                stop(why)
            ),
            login_items: true,
            ..Said::default()
        },
        // The user is asked, and that says it.
        CalledOff::Ask { .. } => Said::default(),
        CalledOff::Open(_, h) => open(to, h, title),
        other => Said {
            text: format!("{not} {} Nothing was changed.", stop(&other.to_string())),
            ..Said::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::super::look::{NotQuiet, Program};
    use super::super::sessions::Holder;
    use super::*;

    fn title(name: &str) -> String {
        name[..1].to_uppercase() + &name[1..]
    }

    fn report(outcome: Outcome) -> Report {
        Report {
            update: Some("1".into()),
            outcome,
            from: Some("0.8.0".into()),
            to: Some("0.9.0".into()),
            why: Some("Floor: it does not answer".into()),
            unchecked: vec![],
            kept: vec![],
            safe: false,
            open: None,
        }
    }

    fn text(r: &Report) -> String {
        ended(r, SystemTime::now(), title).unwrap().text
    }

    /// The texts that the user has agreed to.
    #[test]
    fn how_an_update_ended() {
        assert_eq!(
            text(&report(Outcome::Bad)),
            "Millryte 0.9.0 did not work, so you have the version from before. Floor: it does not answer. It is not offered \
             again."
        );
        assert_eq!(
            text(&Report::not_begun("0.9.0", "Floor: it does not answer.")),
            "Millryte 0.9.0 does not work with your data, so it was not installed. Floor: it does not answer. It is not \
             offered again."
        );
        assert_eq!(
            text(&report(Outcome::TryLater)),
            "Millryte 0.9.0 was not installed. Floor: it does not answer."
        );
        let refused = ended(&report(Outcome::Refused), SystemTime::now(), title).unwrap();
        assert_eq!(refused.text, "macOS did not let Millryte replace itself.");
        assert!(refused.refused);
        for o in [Outcome::Worked, Outcome::Kept] {
            assert_eq!(ended(&report(o), SystemTime::now(), title), None);
        }
        let mut r = report(Outcome::Worked);
        r.unchecked = vec!["floor".into(), "rulebook".into()];
        assert_eq!(
            text(&r),
            "Millryte 0.9.0 is installed. Not checked: Floor and Rulebook."
        );
    }

    /// The first seven are agreed.
    #[test]
    fn what_a_look_came_to() {
        let v = || "0.15.0".to_owned();
        let why = Some("Floor: it does not answer".to_owned());
        const NOT: &str = "Millryte could not check for updates";
        for (f, title, text, terminal) in [
            (
                Found::Newest("0.14.0".into()),
                "You have the newest version",
                "Millryte 0.14.0, checked just now.",
                None,
            ),
            (
                Found::Ready(v()),
                "Millryte 0.15.0 is ready to install",
                "The tools restart and accept no changes for about a minute.",
                Some("Millryte 0.15.0 is ready to install. It waits in the menu."),
            ),
            (
                Found::NoConnection,
                NOT,
                "This Mac has no connection to GitHub. Your version stays as it is.",
                None,
            ),
            (
                Found::NoAnswer,
                NOT,
                "GitHub did not give an answer that Millryte can use. Try again later.",
                None,
            ),
            (
                Found::WentBack(v(), why),
                "Millryte 0.15.0 did not work here before",
                "Floor: it does not answer. You can try this version again. If it does not work, Millryte goes back by itself.",
                Some(
                    "Millryte 0.15.0 did not work here before. Floor: it does not answer. To try it again, choose Check for \
                     updates… in the menu.",
                ),
            ),
            (
                Found::Unsound(v()),
                "Millryte 0.15.0 was not accepted",
                "Its download did not pass the checks. Nothing was changed.",
                None,
            ),
            (
                Found::Nothing("0.14.0".into()),
                "No version has been published yet",
                "You have Millryte 0.14.0.",
                None,
            ),
            (
                Found::NotSaved("there is not enough room on the disk".into()),
                NOT,
                "The new version could not be saved on this Mac: there is not enough room on the disk. Your version stays as \
                 it is.",
                None,
            ),
            (
                Found::Updating,
                "Millryte is being updated",
                "Try again in a minute.",
                None,
            ),
        ] {
            assert_eq!(found(&f), (title.to_owned(), text.to_owned()));
            let same = format!("{title}. {text}");
            assert_eq!(found_in_terminal(&f), terminal.unwrap_or(&same));
        }
    }

    #[test]
    fn when_it_was_last_checked_is_said_by_the_calendar() {
        let at = |day, hour, minute| {
            let mut t: libc::tm = unsafe { std::mem::zeroed() };
            (t.tm_year, t.tm_mon, t.tm_mday) = (126, 11, day);
            (t.tm_hour, t.tm_min, t.tm_isdst) = (hour, minute, -1);
            unsafe { libc::mktime(&mut t) as u64 }
        };
        let now = at(24, 16, 50);
        assert_eq!(
            last_checked(at(24, 16, 45), now),
            "Last checked today at 16:45"
        );
        assert_eq!(
            last_checked(at(24, 0, 5), now),
            "Last checked today at 00:05"
        );
        assert_eq!(
            last_checked(at(23, 23, 59), now),
            "Last checked yesterday at 23:59"
        );
        assert_eq!(
            last_checked(at(22, 9, 0), now),
            "Last checked on 22 December at 09:00"
        );
        // On the first day of a year, yesterday was in the last one.
        assert_eq!(
            last_checked(at(31, 8, 0), at(32, 7, 0)),
            "Last checked yesterday at 08:00"
        );
    }

    /// A quarter to three in the afternoon in UTC is the next day in Sydney.
    #[test]
    fn a_day_is_the_one_of_this_mac() {
        const HERE: &str = "MILLRYTE_TEST_DAY";
        if let Ok(is) = std::env::var(HERE) {
            assert_eq!(day(1_798_469_399), is);
            return;
        }
        // The time zone counts for a whole process, so each one gets its own.
        for (zone, is) in [
            ("UTC", "28 December 2026"),
            ("Australia/Sydney", "29 December 2026"),
            ("Pacific/Kiritimati", "29 December 2026"),
            ("America/Los_Angeles", "28 December 2026"),
        ] {
            let mut c = std::process::Command::new(std::env::current_exe().unwrap());
            c.args([
                "--exact",
                "update::words::tests::a_day_is_the_one_of_this_mac",
            ]);
            let out = c.env("TZ", zone).env(HERE, is).output().unwrap();
            let says = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success(), "{zone}: {says}");
            assert!(says.contains("1 passed"), "{zone}: it did not run: {says}");
        }
    }

    #[test]
    fn what_a_notification_says() {
        let tool = |title: &str, old: &str, now: &str| Change {
            title: title.into(),
            versions: (!old.is_empty()).then(|| (old.into(), now.into())),
        };
        let desk = || tool("Drafting Desk", "0.12.0", "0.13.0");
        let floor = || tool("Floor", "0.5.2", "0.5.2");
        let book = || tool("Rulebook", "0.2.5", "0.2.5");
        let says = |tools: &[Change], unchecked: &[&str]| {
            let unchecked: Vec<_> = unchecked.iter().map(|u| (*u).to_owned()).collect();
            let (title, text) = news_installed("0.14.0", tools, &unchecked, title);
            assert_eq!(title, "Millryte 0.14.0 is installed");
            text
        };
        assert_eq!(
            says(&[desk(), floor(), book()], &[]),
            "Drafting Desk 0.12.0 → 0.13.0. The other tools are unchanged."
        );
        assert_eq!(says(&[floor(), book()], &[]), "The tools are unchanged.");
        assert_eq!(
            says(&[desk(), floor()], &["floor"]),
            "Drafting Desk 0.12.0 → 0.13.0. The other tool is unchanged. Floor already had a problem before the update."
        );
        assert_eq!(says(&[desk()], &[]), "Drafting Desk 0.12.0 → 0.13.0.");
        // Nothing is claimed about one whose version is not known.
        let unknown = || tool("Floor", "", "");
        assert_eq!(
            says(&[desk(), unknown()], &[]),
            "Drafting Desk 0.12.0 → 0.13.0."
        );
        assert_eq!(says(&[unknown()], &[]), "");

        let mut r = report(Outcome::Bad);
        r.safe = true;
        r.kept = vec![("floor".into(), "/b/floor.db".into())];
        let (t, text) = news_went_back(&r, title).unwrap();
        assert_eq!(t, "Millryte 0.9.0 did not work");
        assert_eq!(text, "0.8.0 is running again. No data was lost.");
        // Not known, as from a helper that does not say so.
        r.safe = false;
        assert_eq!(
            news_went_back(&r, title).unwrap().1,
            "0.8.0 is running again. Floor has its data from before the update again. A copy of what it held after the update \
             is kept."
        );
        r.kept.clear();
        assert_eq!(
            news_went_back(&r, title).unwrap().1,
            "0.8.0 is running again."
        );

        let low = CalledOff::Later("The battery is low".into());
        let off = |e| news_put_off("0.9.0", &called_off("0.9.0", e, title));
        assert_eq!(
            off(&low),
            (
                "Millryte 0.9.0 was not installed".into(),
                "The battery is low. Nothing was changed.".into()
            )
        );
    }

    #[test]
    fn a_tool_that_was_not_checked_is_named_until_it_works_or_a_day_is_over() {
        let mut r = report(Outcome::Worked);
        r.unchecked = vec!["floor".into(), "rulebook".into()];
        let now = SystemTime::now();
        let until = now + std::time::Duration::from_secs(60);
        let first = ended(&r, until, title);
        let mut said = first.clone();
        still(&mut said, now, |_| false, title);
        assert_eq!(said, first);
        still(&mut said, now, |t| t == "floor", title);
        let text = |s: &Option<Said>| s.as_ref().map(|s| s.text.clone());
        let left = Some("Millryte 0.9.0 is installed. Not checked: Rulebook.".to_owned());
        assert_eq!(text(&said), left);
        still(&mut said, now, |_| false, title);
        assert_eq!(
            text(&said),
            left,
            "it is not named again if it breaks later"
        );
        still(&mut said, now, |t| t == "rulebook", title);
        assert_eq!(said, None);
        let mut said = first;
        still(&mut said, until, |_| false, title);
        assert_eq!(said, None);
        // Anything else stays.
        let mut said = ended(&report(Outcome::Bad), now, title);
        still(&mut said, until, |_| true, title);
        assert!(said.is_some());
    }

    #[test]
    fn what_was_kept_is_said_with_its_place() {
        let mut r = report(Outcome::Bad);
        r.why = None;
        r.kept = vec![("floor".into(), "/b/floor.db".into())];
        let said = ended(&r, SystemTime::now(), title).unwrap();
        assert_eq!(
            said.text,
            "Millryte 0.9.0 did not work, so you have the version from before. It is not offered again. Floor has its data \
             from before the update again. A copy of what it held after the update is kept."
        );
        assert_eq!(said.kept, [PathBuf::from("/b/floor.db")]);
        r.kept.push(("rulebook".into(), "/b/rulebook.db".into()));
        assert!(text(&r).ends_with(
            "Floor and Rulebook have their data from before the update again. Copies of what they held after the update are \
             kept."
        ));
    }

    #[test]
    fn the_offer_and_its_question() {
        let mut o = Offer {
            version: "0.9.0".into(),
            ..Offer::default()
        };
        assert_eq!(offer(&o).0, "Install Millryte 0.9.0");
        o.ask = vec!["floor".into()];
        assert_eq!(offer(&o).0, "Install Millryte 0.9.0…");
        o.trying = true;
        assert_eq!(offer(&o).0, "Trying Millryte 0.9.0 on a copy of your data");
        let (t, text) = although("0.9.0", &["Floor".into()], false);
        assert_eq!(t, "Install Millryte 0.9.0 although Floor does not work?");
        assert_eq!(
            text,
            "Floor does not work with the version you have now, so the update cannot be checked for it.\n\nThis update changes \
             how the data of Floor is stored. A backup is made first. If Floor still does not work afterwards, the new \
             version stays."
        );
        let (t, text) = although("0.9.0", &["Floor".into(), "Rulebook".into()], true);
        assert_eq!(
            t,
            "Install Millryte 0.9.0 although Floor and Rulebook do not work?"
        );
        let may = "\n\nThis update may change how the data of Floor and Rulebook is stored. A backup is made first. If";
        assert!(text.contains(may), "{text}");
        assert!(text.contains("checked for them") && text.contains("If they still do not work"));
    }

    fn by(pid: i32, session: Option<(i32, &str)>, restart: bool) -> Holder {
        let project = |n: &str| if n == "B" { "shop" } else { "website" }.to_owned();
        Holder {
            program: Program {
                pid,
                name: "floor".into(),
            },
            session: session.map(|(pid, n)| Session {
                pid,
                name: n.into(),
                project: Some(project(n)),
            }),
            restart,
        }
    }

    #[test]
    fn who_holds_up_an_update_is_named_with_what_to_do() {
        let says = |tools: &[&str], by: Vec<Holder>| {
            let tools = tools.iter().map(|t| (*t).to_owned()).collect();
            let h = Holding { tools, by };
            let who = NotQuiet::Open(vec![]);
            let said = called_off("0.9.0", &CalledOff::Open(who, h.clone()), title);
            // The helper's report says the same.
            let mut r = report(Outcome::TryLater);
            r.open = Some(h.clone());
            assert_eq!(ended(&r, SystemTime::now(), title).unwrap(), said);
            // While data is put back, nobody has to install again.
            let (waits, all) = waits_for(&h, title);
            assert_eq!(all, said.open);
            let text = said.text.strip_prefix("Millryte 0.9.0 was not installed. ");
            let text = text
                .unwrap()
                .strip_suffix(", then install again. Nothing was changed.");
            assert_eq!(waits, format!("{}.", text.unwrap()));
            (waits, all)
        };
        let one = |by| says(&["floor"], by).0;
        let login = Some((7, "Fix the login"));
        assert_eq!(
            one(vec![by(1, login, true)]),
            "The session “Fix the login” (website) still has Floor's data open. Close or restart it."
        );
        let two = vec![by(1, login, true), by(2, login, false)];
        assert_eq!(
            one(two),
            "The session “Fix the login” (website) still has Floor's data open. Close it.",
            "two programs of one session, and one of them would come back as it was"
        );
        assert_eq!(
            one(vec![by(123, None, false)]),
            "floor (pid 123) still has Floor's data open. Quit it."
        );
        let same = vec![by(1, Some((7, "A")), true), by(2, Some((8, "A")), true)];
        assert_eq!(
            one(same),
            "2 sessions still have Floor's data open: “A” (website) and “A” (website). Close or restart them.",
            "two with the same name"
        );
        assert_eq!(
            says(&["floor", "rulebook"], vec![by(1, Some((7, "A")), true), by(2, None, true)]).0,
            "1 session and 1 program still have Floor's and Rulebook's data open: “A” (website) and floor (pid 2). Close \
             them."
        );
        let many = |n: i32| -> Vec<Holder> {
            let name = |i| ["A", "B", "C", "D"][i as usize % 4];
            (0..n)
                .map(|i| by(i, Some((100 + i, name(i))), true))
                .collect()
        };
        let (text, all) = says(&["floor"], many(3));
        assert!(
            text.ends_with(": “A” (website), “B” (shop) and “C” (website). Close or restart them.")
        );
        assert!(all.is_empty(), "the sentence has them all");
        let (text, all) = says(&["floor"], many(24));
        assert_eq!(
            text,
            "24 sessions still have Floor's data open: “A” (website), “B” (shop), “C” (website) and 21 more. Close or \
             restart them."
        );
        assert_eq!(all.len(), 24);
        assert_eq!(all[3], "“D” (website)");
    }

    #[test]
    fn why_an_update_was_not_begun() {
        let said = called_off("0.9.0", &CalledOff::SwitchedOff, title);
        assert_eq!(
            said.text,
            "Millryte 0.9.0 was not installed. Millryte is switched off under Login Items in System Settings, and an update \
             needs it. Turn it on and install again. Nothing was changed."
        );
        assert!(said.login_items);
        let said = called_off("0.9.0", &CalledOff::NoHelper("macOS did not".into()), title);
        assert_eq!(
            said.text,
            "Millryte 0.9.0 was not installed. macOS did not. Check that Millryte is switched on under Login Items, then \
             install again. Nothing was changed."
        );
        assert!(said.login_items, "worth a look");
        let why = CalledOff::Later(
            "The data of Floor could not be copied: file is not a database".into(),
        );
        assert_eq!(
            called_off("0.9.0", &why, title).text,
            "Millryte 0.9.0 was not installed. The data of Floor could not be copied: file is not a database. Nothing was \
             changed."
        );
        let bad = CalledOff::Bad {
            tool: "floor".into(),
            why: "Floor: no".into(),
        };
        assert!(called_off("0.9.0", &bad, title)
            .text
            .starts_with("Millryte 0.9.0 does not work with your data"));
    }
}
