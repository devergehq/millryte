//! **Every text about an update that the menu and `millryte status` show**, apart from what the helper waits for. The user has
//! agreed to these words, so a change goes to them first. Tools come in by name, and `title` gives what the menu calls them.

use super::helper::{and, Outcome, Report};
use super::CalledOff;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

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
}

fn stop(s: &str) -> String {
    format!("{}.", s.trim_end().trim_end_matches('.'))
}

/// How the last update ended. `None` if there is nothing to say.
pub fn ended(r: &Report, title: impl Fn(&str) -> String) -> Option<Said> {
    let to = r.to.as_deref()?;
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
            let tools = and(&all(&r.unchecked));
            format!("Millryte {to} is installed. Not checked: {tools}.")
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
            ended(&r, title).unwrap_or_default()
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
        CalledOff::Ask(_) => Said::default(),
        other => Said {
            text: format!("{not} {} Nothing was changed.", stop(&other.to_string())),
            ..Said::default()
        },
    }
}

#[cfg(test)]
mod tests {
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
        }
    }

    fn text(r: &Report) -> String {
        ended(r, title).unwrap().text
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
        let refused = ended(&report(Outcome::Refused), title).unwrap();
        assert_eq!(refused.text, "macOS did not let Millryte replace itself.");
        assert!(refused.refused);
        for o in [Outcome::Worked, Outcome::Kept] {
            assert_eq!(ended(&report(o), title), None);
        }
        let mut r = report(Outcome::Worked);
        r.unchecked = vec!["floor".into(), "rulebook".into()];
        assert_eq!(
            text(&r),
            "Millryte 0.9.0 is installed. Not checked: Floor and Rulebook."
        );
    }

    #[test]
    fn what_was_kept_is_said_with_its_place() {
        let mut r = report(Outcome::Bad);
        r.why = None;
        r.kept = vec![("floor".into(), "/b/floor.db".into())];
        let said = ended(&r, title).unwrap();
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
