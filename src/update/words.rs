//! **Every text about an update that the menu and `millryte status` show**, apart from what the helper waits for. The user has
//! agreed to these words, so a change goes to them first. Tools come in by name, and `title` gives what the menu calls them.

use super::helper::{and, Outcome, Report};
use super::offers::Offer;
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
    let Some(u) = &mut s.unchecked else { return };
    u.tools.retain(|t| !works(t));
    if u.tools.is_empty() || now >= u.until {
        *said = None;
    } else {
        s.text = installed(&u.to, &u.tools, &title);
    }
}

pub const NO_UPDATES: &str = "This build of Millryte does not update itself.";
/// By the command. The version waits once, however often it is handed over.
pub const NO_ANSWER: &str =
    "Millryte did not answer. Look in its menu: if the version is not there, run this command again.";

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
            "Millryte {to} does not work with your data, so it was not installed.{why} It is not offered again."
        ),
        Outcome::Bad => format!(
            "Millryte {to} did not work, so you have the version from before.{why} It is not offered again."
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
        said.text += &if names.len() == 1 {
            format!(
                " {tools} has its data from before the update again. A copy of what it held after the update is kept."
            )
        } else {
            format!(
                " {tools} have their data from before the update again. Copies of what they held after the update are kept."
            )
        };
        said.kept = r.kept.iter().map(|(_, at)| at.clone()).collect();
    }
    Some(said)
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
