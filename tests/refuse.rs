//! Whether the user hears that the app does not start: once, and never while the helper of an update puts it right. macOS is played: it
//! starts the app again as long as that ends with anything but 0.

use millryte::config::{Config, Timing};
use millryte::refuse::{Refuse, AGAIN, LEAVE};
use millryte::update::jobs::{Found, Job, Jobs};
use millryte::update::journal::{Owner, Pen, State};
use std::cell::Cell;
use std::io::Result;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MS: fn(u64) -> Duration = Duration::from_millis;
const APP: &str = "test.millryte.refuse";

/// What macOS says of the helper's job, each time that it is asked. The last answer stays.
struct Helper(Mutex<Vec<Found>>);

impl Helper {
    fn says(all: &[Found]) -> Helper {
        Helper(Mutex::new(all.iter().rev().copied().collect()))
    }
}

impl Jobs for Helper {
    fn find(&self, label: &str) -> Found {
        assert_eq!(label, "test.millryte.refuse.helper");
        let mut all = self.0.lock().unwrap();
        match all.len() {
            1 => all[0],
            _ => all.pop().unwrap(),
        }
    }
    fn add(&self, _: &Job) -> Result<()> {
        panic!("only asked")
    }
    fn restart(&self, _: &str) -> Result<()> {
        panic!("only asked")
    }
    fn remove(&self, _: &str) -> Result<()> {
        panic!("only asked")
    }
}

const RUNS: Found = Found::There(Some(7));
const NO_PROCESS: Found = Found::There(None);

fn refuse<'a>(home: &'a Path, jobs: &'a Helper) -> Refuse<'a> {
    Refuse {
        home,
        identifier: APP,
        jobs,
        // One that comes may take as long as it likes, so that a slow Mac does not decide the test. The others are waited for in full.
        helper: match jobs.0.lock().unwrap()[0] {
            Found::There(Some(_)) => MS(60_000),
            _ => MS(300),
        },
        look: MS(1),
    }
}

/// How many messages come from a damaged app that macOS starts five times at most, and whether macOS leaves it alone in the end.
fn messages(home: &Path, helper: &Helper) -> (usize, bool) {
    let told = Cell::new(0);
    for _ in 0..5 {
        let code = refuse(home, helper).damaged(|| false, || told.set(told.get() + 1));
        if code == LEAVE {
            return (told.get(), true);
        }
        assert_eq!(code, AGAIN);
    }
    (told.get(), false)
}

fn no_update(_: &Path) {}

fn apps(home: &Path) {
    let app = Pen::take(home, Owner::App).unwrap();
    app.begin("1.2.0", "1.3.0").unwrap();
    app.hold(&[]).unwrap();
}

fn helpers(home: &Path) {
    apps(home);
    Pen::take(home, Owner::App).unwrap().sign_over().unwrap();
    let helper = Pen::take(home, Owner::Helper).unwrap();
    helper.swapped(State::Swapped).unwrap();
}

fn unreadable(home: &Path) {
    std::fs::write(home.join("journal.json"), "not a journal").unwrap();
}

#[test]
fn a_damaged_app_is_told_once_unless_the_helper_really_runs() {
    type Journal = fn(&Path);
    let all: [(&str, Journal, &[Found], bool); 12] = [
        ("no journal", no_update, &[Found::Gone], true),
        // It can be another update's. Without a journal nobody puts anything right.
        ("no journal, a helper", no_update, &[RUNS], true),
        ("the app's", apps, &[Found::Gone], true),
        ("the app's, a helper that waits for it", apps, &[RUNS], true),
        ("the helper's, it runs", helpers, &[RUNS], false),
        (
            "the helper's, it is just coming",
            helpers,
            &[Found::Gone, NO_PROCESS, RUNS],
            false,
        ),
        (
            "the helper's, its job is gone",
            helpers,
            &[Found::Gone],
            true,
        ),
        (
            "the helper's, its program is gone",
            helpers,
            &[NO_PROCESS],
            true,
        ),
        (
            "the helper's, macOS does not say",
            helpers,
            &[Found::Unknown],
            true,
        ),
        ("unreadable, a helper runs", unreadable, &[RUNS], false),
        ("unreadable, none", unreadable, &[Found::Gone], true),
        (
            "unreadable, one without a process",
            unreadable,
            &[NO_PROCESS],
            true,
        ),
    ];
    for (what, journal, says, told) in all {
        let d = tempfile::tempdir().unwrap();
        journal(d.path());
        let got = messages(d.path(), &Helper::says(says));
        assert_eq!(got, if told { (1, true) } else { (0, false) }, "{what}");
    }
}

#[test]
fn a_message_that_was_held_back_comes_once_the_helper_is_gone_or_has_given_up() {
    for given_up in [false, true] {
        let d = tempfile::tempdir().unwrap();
        helpers(d.path());
        assert_eq!(messages(d.path(), &Helper::says(&[RUNS])), (0, false));
        let now = if given_up {
            // It has closed the update and is just ending.
            Pen::take(d.path(), Owner::Helper).unwrap().clear().unwrap();
            RUNS
        } else {
            Found::Gone
        };
        assert_eq!(
            messages(d.path(), &Helper::says(&[now])),
            (1, true),
            "given up {given_up}"
        );
    }
}

#[test]
fn an_app_that_is_whole_a_moment_later_is_started_again_without_a_word() {
    let d = tempfile::tempdir().unwrap();
    let helper = Helper::says(&[Found::Gone]);
    let mut r = refuse(d.path(), &helper);
    r.look = MS(200);
    let began = Instant::now();
    let whole = || {
        assert!(began.elapsed() >= MS(200), "not looked at again at once");
        true
    };
    assert_eq!(r.damaged(whole, || panic!("told")), AGAIN);
}

#[test]
fn a_start_that_fails_is_told_once_until_there_was_a_proper_one() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("told");
    let n = Cell::new(0);
    let start = |says: Found| {
        let helper = Helper::says(&[says]);
        let code = refuse(d.path(), &helper).failed(&file, || {
            n.set(n.get() + 1);
            true
        });
        assert_eq!(code, AGAIN, "it keeps trying");
        n.get()
    };
    assert_eq!([(); 4].map(|()| start(Found::Gone)), [1; 4]);
    // As the app does after a proper start.
    std::fs::remove_file(&file).unwrap();
    assert_eq!([(); 2].map(|()| start(Found::Gone)), [2; 2]);
    std::fs::remove_file(&file).unwrap();
    helpers(d.path());
    assert_eq!(start(RUNS), 2, "the helper puts it right");
    assert_eq!(start(Found::Gone), 3, "and is gone");
}

#[test]
fn one_that_cannot_be_remembered_is_told_and_then_not_for_a_long_time() {
    let d = tempfile::tempdir().unwrap();
    let helper = Helper::says(&[Found::Gone]);
    let mut r = refuse(d.path(), &helper);
    r.helper = MS(5);
    let (n, began) = (Cell::new(0), Instant::now());
    let code = r.failed(&d.path().join("no/folder"), || {
        n.set(n.get() + 1);
        true
    });
    assert_eq!((code, n.get()), (AGAIN, 1));
    assert!(began.elapsed() >= MS(600));
    assert!(Refuse::HELPER * 120 >= Duration::from_secs(3600));
}

#[test]
fn a_message_that_macos_did_not_show_is_tried_again() {
    let d = tempfile::tempdir().unwrap();
    let helper = Helper::says(&[Found::Gone]);
    let shown = [false, false, true, true];
    let n = Cell::new(0);
    for s in shown {
        let tell = || {
            n.set(n.get() + 1);
            s
        };
        assert_eq!(
            refuse(d.path(), &helper).failed(&d.path().join("told"), tell),
            AGAIN
        );
    }
    assert_eq!(n.get(), 3, "until it was shown");
}

#[test]
fn a_good_app_that_was_put_there_while_the_message_was_open_starts() {
    let d = tempfile::tempdir().unwrap();
    let helper = Helper::says(&[Found::Gone]);
    let whole = Cell::new(false);
    let code = refuse(d.path(), &helper).damaged(|| whole.get(), || whole.set(true));
    assert_eq!(code, AGAIN);
}

#[test]
fn a_folder_that_cannot_be_written_is_named_in_plain_words() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let table = |home: &Path| {
        let at = d.path().join("table.json");
        let text = serde_json::json!({ "identifier": APP, "home": home, "tools": [] }).to_string();
        std::fs::write(&at, text).unwrap();
        Config::load(&at).unwrap()
    };
    let closed = |name: &str, has: &[&str]| {
        let at = d.path().join(name);
        std::fs::create_dir(&at).unwrap();
        for h in has {
            match *h {
                "logs" => std::fs::create_dir(at.join(h)).unwrap(),
                file => std::fs::write(at.join(file), "").unwrap(),
            }
        }
        std::fs::set_permissions(&at, PermissionsExt::from_mode(0o500)).unwrap();
        at
    };
    let new = closed("new", &[]);
    let homes = [
        new.join("cannot be made"),
        new,
        closed("used", &["app.lock"]),
        closed("used and with logs", &["app.lock", "logs"]),
    ];
    for home in &homes {
        let e = millryte::app::start(&table(home), Timing::default()).err();
        let want = format!("Millryte cannot write to its folder {}", home.display());
        assert_eq!(e.unwrap().to_string(), want);
    }
    for home in &homes[1..] {
        std::fs::set_permissions(home, PermissionsExt::from_mode(0o700)).unwrap();
    }
}
