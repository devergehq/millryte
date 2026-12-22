//! Updates (part 4 of the agreement), as far as they cannot change anything real: trying the new version on a copy, and
//! holding everything still for a store that changes version. Swapping the app comes with the helper (DEV-1672).
//!
//! | Module | Used by |
//! |---|---|
//! | `lock`, `journal` | The app, the helper, and the launcher behind every command. Neither needs SQLite |
//! | `look`, `store` | The app and the helper |
//! | `trial`, `hold` | The app |

pub mod hold;
pub mod journal;
pub mod lock;
pub mod look;
pub mod store;
pub mod trial;

use crate::status::Notice;
use journal::{Owner, Pen, State};
use look::{NotQuiet, Program};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Hears of each step once it is done. For tests, which kill the app there.
pub type Step<'a> = &'a (dyn Fn(&str) + Sync);

/// Every wait of a trial and a hold.
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    /// Until a tool in a trial answers for the first time. macOS checks a new program at its first start, which has taken
    /// tens of seconds.
    pub first_answer: Duration,
    /// For one health check, and between two.
    pub health_wait: Duration,
    pub between: Duration,
    /// As for any tool (part 2).
    pub stop_term: Duration,
    pub stop_kill: Duration,
    /// Until the four tools have stopped.
    pub stop: Duration,
    /// For the lock and the looks together.
    pub hold: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        let s = Duration::from_secs;
        Patience {
            first_answer: s(120),
            health_wait: s(5),
            between: Duration::from_millis(250),
            stop_term: s(5),
            stop_kill: s(2),
            stop: s(15),
            hold: s(30),
        }
    }
}

/// Why an update did not go on. Nothing real has changed.
#[derive(Debug, PartialEq, Eq)]
pub enum CalledOff {
    /// The new version failed on the copy. Trying it again gives the same.
    Bad { tool: String, why: String },
    /// Not the new version's fault. Try again later.
    Later(String),
    /// These programs have a store open.
    Open(Vec<(Program, PathBuf)>),
    /// macOS did not say who has a store open, with the program it was asked about.
    NoAnswer(Option<Program>),
}

impl From<NotQuiet> for CalledOff {
    fn from(n: NotQuiet) -> CalledOff {
        match n {
            NotQuiet::Open(p) => CalledOff::Open(p),
            NotQuiet::NoAnswer(p) => CalledOff::NoAnswer(p),
        }
    }
}

impl std::fmt::Display for CalledOff {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            CalledOff::Bad { why, .. } => write!(f, "The new version does not work. {why}"),
            CalledOff::Later(why) => f.write_str(why),
            CalledOff::Open(all) => {
                let mut names: Vec<String> = all.iter().map(|(p, _)| p.to_string()).collect();
                names.dedup();
                let have = if names.len() == 1 { "has" } else { "have" };
                write!(f, "{} still {have} a tool's data open", names.join(", "))
            }
            CalledOff::NoAnswer(Some(p)) => {
                write!(f, "macOS gave no answer about {p}")
            }
            CalledOff::NoAnswer(None) => {
                f.write_str("macOS did not say which programs have a tool's data open")
            }
        }
    }
}

/// Clear the journal, however long that takes: while it says `holding`, commands wait.
fn clear(pen: &Pen) {
    while let Err(e) = pen.clear() {
        // It belongs to the helper now, or cannot be read. Then it is not ours to clear.
        if matches!(
            e.kind(),
            ErrorKind::PermissionDenied | ErrorKind::InvalidData
        ) {
            eprintln!("millryte: the journal was not cleared: {e}");
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The helper's launchd job.
pub fn helper_job(identifier: &str) -> String {
    format!("{identifier}.helper")
}

/// What an app does when it starts, before ports, tools and the menu.
#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    /// As usual. What an earlier update left behind is gone.
    Go,
    /// Hold no port, start no tool, change nothing, and say this.
    Stay(Notice),
}

/// `working` says whether macOS has the helper's job. It is asked only if that matters.
pub fn at_start(home: &Path, working: impl Fn() -> bool) -> std::io::Result<Start> {
    if let Some(why) = stay(home, working) {
        return Ok(Start::Stay(why));
    }
    let j = journal::read(home)?;
    if j.owner == Owner::App {
        // Nothing real has changed. The copies go first, or a crash in between would leave them.
        store::remove(&trial::folder(home))?;
        if j.state != State::None {
            Pen::take(home, Owner::App)?.clear()?;
        }
    }
    Ok(Start::Go)
}

/// Why the tools must not start, if so, and what the user can do about it.
pub fn stay(home: &Path, working: impl Fn() -> bool) -> Option<Notice> {
    let why = match journal::read(home) {
        Ok(j) if j.owner == Owner::App => return None,
        Ok(j) if matches!(j.state, State::Done | State::None) => return None,
        Ok(_) => None,
        Err(e) => Some(e),
    };
    if working() {
        let text = "An update is being finished. The tools start by themselves afterwards.".into();
        return Some(Notice { text, wrong: false });
    }
    const SAFE: &str = "No tool was started, so that no data is at risk.";
    let text = match why {
        None => format!(
            "An update was cut off, and nothing is finishing it. {SAFE} Restart the Mac. If this stays, install the \
             newest Millryte."
        ),
        Some(e) => format!(
            "The file that says how far an update got cannot be read. {SAFE} Install the newest Millryte. If this \
             stays, move the file to the Bin, and the tools start. The file is {}. What is wrong with it: {e}.",
            home.join("journal.json").display()
        ),
    };
    Some(Notice { text, wrong: true })
}

#[cfg(test)]
mod tests {
    use super::*;
    use journal::Change;

    #[test]
    fn what_an_app_does_with_a_journal_that_is_not_its_own() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        let asked = std::cell::Cell::new(0);
        let start = |working| {
            at_start(home, || {
                asked.set(asked.get() + 1);
                working
            })
            .unwrap()
        };
        let file = home.join("journal.json");
        assert_eq!(start(true), Start::Go);
        assert!(!file.exists(), "no file means no update, and none is made");

        let helper = Pen::take_over(home, Owner::Helper).unwrap();
        let one = [Change {
            tool: "floor".into(),
            from: 1,
            to: 2,
        }];
        helper.hold(&one).unwrap();
        for state in [
            State::Holding,
            State::BackingUp,
            State::Ready,
            State::Swapped,
            State::GoingBack,
        ] {
            helper.write(state).unwrap();
            let before = std::fs::read(&file).unwrap();
            let Start::Stay(n) = start(true) else {
                panic!("{state:?}")
            };
            assert!(!n.wrong && n.text.contains("is being finished"), "{n:?}");
            let Start::Stay(n) = start(false) else {
                panic!("{state:?}")
            };
            assert!(n.wrong && n.text.contains("Restart the Mac"), "{n:?}");
            assert_eq!(std::fs::read(&file).unwrap(), before);
        }
        asked.set(0);
        helper.write(State::Done).unwrap();
        let before = std::fs::read(&file).unwrap();
        assert_eq!(start(true), Start::Go);
        assert_eq!(
            std::fs::read(&file).unwrap(),
            before,
            "the helper clears it"
        );
        assert_eq!(asked.get(), 0, "macOS is asked only when it matters");

        std::fs::write(&file, r#"{"format":2}"#).unwrap();
        let Start::Stay(n) = start(true) else {
            panic!()
        };
        assert!(!n.wrong);
        let Start::Stay(n) = start(false) else {
            panic!()
        };
        assert!(n.wrong && n.text.contains("its format is 2") && n.text.contains("to the Bin"));
        assert_eq!(std::fs::read(&file).unwrap(), br#"{"format":2}"#);
    }

    #[test]
    fn why_it_was_called_off_is_a_sentence_with_names() {
        let p = |pid, name: &str| Program {
            pid,
            name: name.into(),
        };
        let open = |all: &[Program]| {
            CalledOff::Open(all.iter().map(|p| (p.clone(), "/s".into())).collect()).to_string()
        };
        assert_eq!(
            open(&[p(1, "floor")]),
            "floor (pid 1) still has a tool's data open"
        );
        assert_eq!(
            open(&[p(1, "floor"), p(1, "floor"), p(2, "")]),
            "floor (pid 1), a program (pid 2) still have a tool's data open"
        );
        assert_eq!(
            CalledOff::NoAnswer(Some(p(3, "x"))).to_string(),
            "macOS gave no answer about x (pid 3)"
        );
    }
}
