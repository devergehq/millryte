//! Updates (part 4 of the agreement), as far as they cannot change anything real: trying the new version on a copy, and
//! holding everything still for a store that changes version. Swapping the app comes with the helper (DEV-1672).
//!
//! | Module | Used by |
//! |---|---|
//! | `lock`, `journal` | The app, the helper, and the launcher behind every command. Neither needs SQLite |
//! | `look`, `store` | The app and the helper |
//! | `jobs`, `handover` | The app and the helper |
//! | `started` | The app notes the tools that it starts, and the helper ends them |
//! | `again` | The app, when an update is open and its helper is gone |
//! | `helper`, `healthy`, `swap` | The helper. The app asks `swap` which one is in place |
//! | `restore` | The helper, and the app in its place |
//! | `trial`, `hold`, `power` | The app |
//! | `offers`, `release`, `fetch` | The app, to find, get, check and offer a new version |
//! | `words` | The app, for what it says about an update |

pub mod again;
pub mod begin;
pub mod fetch;
pub mod handover;
pub mod healthy;
pub mod helper;
pub mod hold;
pub mod jobs;
pub mod journal;
pub mod lock;
pub mod look;
pub mod message;
pub mod news;
pub mod offers;
pub mod power;
pub mod release;
pub mod restore;
pub mod sessions;
pub mod started;
pub mod store;
pub mod swap;
pub mod trial;
pub mod words;

use crate::config::{Config, ToolConfig};

use crate::status::Notice;
use journal::{Journal, Owner, Pen, State};
use look::{NotQuiet, Program};
use std::io::ErrorKind;
use std::path::Path;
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
    /// How long a wrong answer must last before it counts. A tool may answer before its store is open.
    pub wrong: Duration,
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
            wrong: s(10),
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
    /// macOS says that the user has switched the helper off.
    SwitchedOff,
    /// macOS does not run the helper, and does not say that it was switched off.
    NoHelper(String),
    /// These programs have a store open, and whose they are.
    Open(NotQuiet, sessions::Holding),
    /// These tools are broken already, and the new version changes how their data is stored. Only the user can decide that.
    /// `may`: of one of them nobody knows, because its new version did not run on a copy either.
    Ask { tools: Vec<String>, may: bool },
    /// macOS did not say who has a store open, with the program it was asked about.
    NoAnswer(Option<Program>),
}

impl std::fmt::Display for CalledOff {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            CalledOff::Bad { why, .. } => write!(f, "The new version does not work. {why}"),
            CalledOff::Later(why) | CalledOff::NoHelper(why) => f.write_str(why),
            CalledOff::SwitchedOff => f.write_str(
                "Millryte is switched off under Login Items in System Settings, and an update needs it. Turn it on and \
                 install again.",
            ),
            CalledOff::Ask { tools, may } => write!(
                f,
                "The version you have now does not work for {}, and the new one {} how that data is stored",
                helper::and(tools),
                if *may { "may change" } else { "changes" }
            ),
            CalledOff::Open(who, _) => who.fmt(f),
            CalledOff::NoAnswer(p) => NotQuiet::NoAnswer(p.clone()).fmt(f),
        }
    }
}

/// How long the menu says what is not a problem.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// When this was written, if it is still so for the app that runs now. Somebody can have put another version in place by hand since.
fn of_use(home: &Path, r: &helper::Report) -> Option<std::time::SystemTime> {
    let (now, to) = (crate::version(), r.to.as_deref()?);
    let so = match r.outcome {
        helper::Outcome::Worked => to == now,
        _ => helper::newer(to, &now),
    };
    let at = std::fs::metadata(helper::report_file(home)).and_then(|m| m.modified());
    at.ok().filter(|_| so)
}

/// What to tell the user about the last update, for the app that runs now. The result is best effort, so it can be missing.
pub fn last(home: &Path, title: impl Fn(&str) -> String) -> Option<words::Said> {
    let r = helper::Report::read(home)?;
    // What works needs no line for ever.
    let until = of_use(home, &r)? + DAY;
    let mut said = words::ended(&r, until, title)?;
    if !is_bad(home, r.to.as_deref()?) {
        said.text = said.text.replace(words::NOT_AGAIN, "");
    }
    Some(said)
}

/// Why this version did not work here, if so. Also when the user wants to try it again.
pub fn did_not_work(home: &Path, version: &str) -> Option<helper::Report> {
    let bad =
        |r: &helper::Report| r.outcome == helper::Outcome::Bad && r.to.as_deref() == Some(version);
    helper::Report::read(home).filter(bad)
}

/// Whether this version is known not to work here. It is not offered again, unless the user has asked for that.
pub fn is_bad(home: &Path, version: &str) -> bool {
    let again = || std::fs::read_to_string(helper::again_file(home));
    did_not_work(home, version).is_some() && again().ok().as_deref() != Some(version)
}

/// The user wants to try this version again, although it did not work here. That holds until the next update ends.
pub fn try_again(home: &Path, version: &str) -> std::io::Result<()> {
    std::fs::write(helper::again_file(home), version)
}

/// Clear the journal, however long that takes: while it says `holding`, commands wait.
pub(crate) fn clear(pen: &Pen) {
    while let Err(e) = pen.clear_mine() {
        // It belongs to the helper now, or cannot be read. Then it is not ours to clear.
        if matches!(
            e.kind(),
            ErrorKind::PermissionDenied | ErrorKind::InvalidData
        ) {
            crate::tell!("millryte: the journal was not cleared: {e}");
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
    /// This is the new version, and the helper is checking it: run the tools, but let them accept no change until `verdict`.
    Check,
    /// Hold no port, start no tool, change nothing, and say this.
    Stay(Notice),
}

/// What macOS says of the helper's job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Helper {
    /// There is no such job, so no process of it either.
    Gone,
    There,
    /// No clear answer. Never taken for `Gone`: a helper may be taking the journal over at this moment.
    Unknown,
}

pub fn helper(identifier: &str) -> Helper {
    // Only asked, so it needs no folder.
    let macos = jobs::Launchd { files: "/".into() };
    match jobs::Jobs::find(&macos, &helper_job(identifier)) {
        jobs::Found::There(_) => Helper::There,
        jobs::Found::Gone => Helper::Gone,
        jobs::Found::Unknown => Helper::Unknown,
    }
}

/// Whether the helper has just put this version in place, and has not decided about it.
pub fn checked(home: &Path) -> bool {
    journal::read(home).is_ok_and(|j| {
        j.owner == Owner::Helper
            && j.state == State::Swapped
            && j.to.as_deref() == Some(crate::version().as_str())
    })
}

/// Returns once the helper has decided for this version. If it decides against it, it ends this app. `say` gets what the helper
/// waits for meanwhile.
pub fn verdict(home: &Path, say: impl Fn(helper::Told)) {
    loop {
        if let Some(t) = helper::told(home) {
            say(t);
        }
        match journal::read(home) {
            Ok(j) if matches!(j.state, State::Done | State::None) => return,
            _ => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

/// `helper` is asked only if the answer matters. `leftovers` ends what a trial left running, while its copies are there.
pub fn at_start(
    home: &Path,
    helper: impl Fn() -> Helper,
    leftovers: impl Fn(),
) -> std::io::Result<Start> {
    if checked(home) && helper() != Helper::Gone {
        return Ok(Start::Check);
    }
    if let Some(why) = stay(home, &helper) {
        return Ok(Start::Stay(why));
    }
    let j = journal::read(home)?;
    if j.owner == Owner::App {
        helper::forget(home);
        // Nothing real has changed. The journal goes first, because commands wait for it. The copies are looked for at
        // every start, whatever the journal says: the app can have ended between the two.
        let old = (j.state != State::None).then_some(j);
        let clear = || old.as_ref().map_or(Ok(()), |j| clear_old(home, j));
        let first = clear();
        leftovers();
        let removed = store::remove(&trial::folder(home), store::PATIENCE);
        // Without the copies there may be room for it.
        let cleared = first.or_else(|_| clear());
        for (what, r) in [("journal", &cleared), ("copies of a trial", &removed)] {
            if let Err(e) = r {
                crate::tell!("millryte: the {what} could not be cleared, trying again: {e}");
            }
        }
        if let Err(e) = &cleared {
            match helper() {
                Helper::Gone => {}
                Helper::There => return Ok(Start::Stay(finishing())),
                Helper::Unknown => {
                    let text = format!(
                        "An update was cut off, and what it left cannot be cleared: {e}. {SAFE} Millryte keeps trying. \
                         If this stays, make room on the disk or restart the Mac."
                    );
                    return Ok(Start::Stay(wrong(text)));
                }
            }
        }
        if cleared.is_err() || removed.is_err() {
            let home = home.to_owned();
            std::thread::spawn(move || keep_clearing(&home, old.filter(|_| cleared.is_err())));
        }
    }
    Ok(Start::Go)
}

/// For `at_start`: no tool of an app that is gone runs on. Most end by themselves, because their input is closed.
pub fn end_leftovers(config: &Config) {
    let file = |t: &ToolConfig| Some(t.program.file_name()?.to_str()?.to_owned());
    let names: Vec<String> = config.tools.iter().filter_map(file).collect();
    trial::end_leftovers(&config.home, &look::Looker::new(&config.helper), &names);
    // One that hung before it opened anything is known only by the note that was made when it was started.
    if !started::end(&config.home, Duration::from_secs(1)) {
        crate::tell!("millryte: a tool of an app that is gone does not end");
    }
}

/// For an app that stays: whether it still has to. It tries again to clear what is its own.
pub fn in_the_way(home: &Path, helper: impl Fn() -> Helper) -> bool {
    if stay(home, || Helper::There).is_some() {
        return true;
    }
    let Ok(j) = journal::read(home) else {
        return true;
    };
    let mine = j.owner == Owner::App && j.state != State::None;
    mine && clear_old(home, &j).is_err() && helper() != Helper::Gone
}

fn clear_old(home: &Path, old: &Journal) -> std::io::Result<()> {
    Pen::take(home, Owner::App)?.clear_old(old)
}

/// What could not be done at the start. A new update that begins meanwhile is left alone, and cleans up itself.
fn keep_clearing(home: &Path, old: Option<Journal>) {
    if let Some(old) = old {
        while clear_old(home, &old).is_err() {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    let done = || {
        // No trial can begin while this looks and deletes.
        journal::before_the_end(home, || match journal::read(home) {
            Ok(j) if j.owner == Owner::App && j.state == State::None => {
                store::remove(&trial::folder(home), Duration::ZERO).is_ok()
            }
            _ => true,
        })
    };
    while !done() {
        std::thread::sleep(Duration::from_secs(10));
    }
}

/// The app is quitting: no update goes on from here, and commands need not wait for this app to come back. Before the
/// tools are stopped.
pub fn quitting(home: &Path) {
    if let Err(e) = journal::end(home) {
        crate::tell!("millryte: the journal could not be cleared: {e}");
    }
    trial::ask_to_stop(home);
}

/// The last thing before the app ends: no copy of the user's data stays behind.
pub fn ended(home: &Path) {
    trial::stop(home, Duration::from_secs(1));
    if !journal::read(home).is_ok_and(|j| j.owner == Owner::App) {
        return;
    }
    // macOS gives the app 15 seconds in all, and what comes before can take 9: the calls of other Macs, and the second above.
    if let Err(e) = store::remove(&trial::folder(home), Duration::from_secs(3)) {
        crate::tell!("millryte: the copies of a trial could not be deleted: {e}");
    }
}

const SAFE: &str = "No tool was started, so that no data is at risk.";

pub fn finishing() -> Notice {
    let text = "An update is being finished. The tools start by themselves afterwards.".into();
    Notice {
        text,
        busy: true,
        ..Notice::default()
    }
}

/// What the user has to know when the helper could not be given to macOS again.
pub fn no_helper(went: &again::Went) -> Option<Notice> {
    use again::Went;
    match went {
        Went::Fine | Went::Registered => None,
        Went::Off => Some(Notice {
            login_items: true,
            ..wrong(
                "An update was cut off. Turn Millryte on under Login Items in System Settings, and it finishes by itself."
                    .into(),
            )
        }),
        Went::Failed(e) => Some(wrong(format!(
            "An update was cut off, and it could not be taken up again: {e}. {SAFE} Millryte keeps trying."
        ))),
    }
}

fn wrong(text: String) -> Notice {
    Notice {
        text,
        wrong: true,
        ..Notice::default()
    }
}

/// Why the tools must not start, if so, and what the user can do about it.
fn stay(home: &Path, helper: impl Fn() -> Helper) -> Option<Notice> {
    let why = match journal::read(home) {
        Ok(j) if j.owner == Owner::App => return None,
        Ok(j) if matches!(j.state, State::Done | State::None) => return None,
        Ok(_) => None,
        Err(e) => Some(e),
    };
    if helper() == Helper::There {
        return Some(finishing());
    }
    let text = match why {
        None => format!(
            "An update was cut off, and nothing is finishing it. {SAFE} Millryte keeps trying. If this stays, install the \
             newest Millryte."
        ),
        Some(e) => format!(
            "The file that says how far an update got cannot be read. {SAFE} Install the newest Millryte. If this \
             stays, move the file to the Bin, and the tools start. The file is {}. What is wrong with it: {e}.",
            home.join("journal.json").display()
        ),
    };
    Some(wrong(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spawn;
    use journal::Change;

    #[test]
    fn what_is_said_about_a_version_fits_the_one_that_runs() {
        let d = tempfile::tempdir().unwrap();
        let now = crate::version();
        let said = |outcome, to: &str| {
            let mut r = helper::Report::not_begun(to, "Floor: it does not answer");
            (r.outcome, r.unchecked) = (outcome, vec!["floor".into()]);
            r.write(d.path());
            last(d.path(), str::to_owned).is_some()
        };
        use helper::Outcome::*;
        // By hand, the user can put in the version that was refused, or go back to an older one.
        for (outcome, newer, same) in [
            (Bad, true, false),
            (TryLater, true, false),
            (Refused, true, false),
            (Worked, false, true),
            (Kept, false, false),
        ] {
            assert_eq!(said(outcome, "999.0.0"), newer, "{outcome:?}, newer");
            assert_eq!(said(outcome, &now), same, "{outcome:?}, the same");
            assert!(!said(outcome, "0.0.1"), "{outcome:?}, older");
        }
    }

    #[test]
    fn what_an_app_does_with_a_journal_that_is_not_its_own() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        let asked = std::cell::Cell::new(0);
        let start = |working| {
            let helper = || {
                asked.set(asked.get() + 1);
                [Helper::Unknown, Helper::There][usize::from(working)]
            };
            at_start(home, helper, || {}).unwrap()
        };
        let file = home.join("journal.json");
        assert_eq!(start(true), Start::Go);
        assert!(!file.exists(), "no file means no update, and none is made");

        Pen::take(home, Owner::App).unwrap().sign_over().unwrap();
        let helper = Pen::take(home, Owner::Helper).unwrap();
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
            assert!(
                n.wrong && n.text.contains("nothing is finishing it"),
                "{n:?}"
            );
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
    fn a_version_that_is_being_checked_says_what_the_helper_waits_for() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().to_owned();
        let app = Pen::take(&home, Owner::App).unwrap();
        app.begin("1.2.0", "1.3.0").unwrap();
        app.sign_over().unwrap();
        let helper = Pen::take(&home, Owner::Helper).unwrap();
        helper.write(State::Swapped).unwrap();
        store::folder(&helper::folder(&home)).unwrap();
        helper::tell(
            &home,
            Some(&helper::Told {
                text: "Another program has the port".into(),
                safe: true,
                ..Default::default()
            }),
        );
        let (tx, said) = std::sync::mpsc::channel();
        let at = home.clone();
        let checked = std::thread::spawn(move || verdict(&at, |t| drop(tx.send(t.text))));
        let limit = std::time::Duration::from_secs(5);
        assert_eq!(
            said.recv_timeout(limit).unwrap(),
            "Another program has the port"
        );
        assert!(!checked.is_finished(), "nothing is decided yet");
        helper.write(State::Done).unwrap();
        checked.join().unwrap();
    }

    #[test]
    fn copies_are_deleted_also_when_the_journal_is_clear() {
        let d = tempfile::tempdir().unwrap();
        let copy = d.path().join("trial/floor/copy.db");
        for begun in [false, true] {
            std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
            std::fs::write(&copy, "x").unwrap();
            if begun {
                let pen = Pen::take(d.path(), Owner::App).unwrap();
                pen.begin("1", "2").unwrap();
                pen.clear().unwrap();
            }
            let start = at_start(d.path(), || panic!("nobody needs to know"), || {});
            assert_eq!(start.unwrap(), Start::Go);
            assert!(!d.path().join("trial").exists());
        }
    }

    #[test]
    fn if_the_journal_cannot_be_cleared_the_tools_start_only_without_a_helper() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        let one = Change {
            tool: "floor".into(),
            from: 1,
            to: 2,
        };
        let pen = Pen::take(home, Owner::App).unwrap();
        pen.hold(&[one]).unwrap();
        // Nothing can be written there, as on a full disk.
        let may = |m| std::fs::set_permissions(home, std::fs::Permissions::from_mode(m)).unwrap();
        may(0o500);
        let start = |h| at_start(home, move || h, || {}).unwrap();
        let Start::Stay(n) = start(Helper::There) else {
            panic!()
        };
        assert!(!n.wrong && n.text.contains("is being finished"), "{n:?}");
        let Start::Stay(n) = start(Helper::Unknown) else {
            panic!()
        };
        assert!(n.wrong && n.text.contains("cannot be cleared"), "{n:?}");
        for (h, stays) in [
            (Helper::There, true),
            (Helper::Unknown, true),
            (Helper::Gone, false),
        ] {
            assert_eq!(in_the_way(home, || h), stays, "{h:?}");
        }
        assert_eq!(journal::read(home).unwrap().state, State::Holding);
        assert_eq!(start(Helper::Gone), Start::Go);
        may(0o700);
        // It has gone on trying.
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while journal::read(home).unwrap().state != State::None {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!in_the_way(home, || Helper::Unknown));
    }

    #[test]
    fn macos_says_clearly_that_there_is_no_such_job() {
        let me = unsafe { libc::getuid() };
        // Not every test machine has a user who is logged in at the screen.
        let ctl = Path::new("/bin/launchctl");
        let there = ["print", &format!("gui/{me}")];
        if spawn::output(ctl, &there, Duration::from_secs(20)).is_some() {
            assert_eq!(helper("millryte.test.no-such"), Helper::Gone);
        }
    }

    #[test]
    fn why_it_was_called_off_is_a_sentence_with_names() {
        let p = |pid, name: &str| Program {
            pid,
            name: name.into(),
        };
        let open = |all: &[Program]| {
            NotQuiet::Open(all.iter().map(|p| (p.clone(), "/s".into())).collect()).to_string()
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
