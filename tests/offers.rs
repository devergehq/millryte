//! Which version waits in the menu, and what a click does. The update itself is played; tests/program.rs has whole ones.

mod budget;
mod github;

use budget::Budget;
use github::{server, zipped, Server};
use millryte::config::Config;
use millryte::seal;
use millryte::status::Notice;
use millryte::supervisor::Supervisor;
use millryte::update::begin::new_app;
use millryte::update::helper::{Outcome, Report};
use millryte::update::offers::{handed, Found, Offer, Offers, With, HANDED};
use millryte::update::swap::App;
use millryte::update::CalledOff;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const APP: &str = "test.millryte.offers";

struct World {
    dir: tempfile::TempDir,
    github: Server,
    tools: Arc<Supervisor>,
    offers: Arc<Offers>,
    /// What each update was begun with.
    begun: Arc<Mutex<Vec<Vec<String>>>>,
    /// How the update that is being tried ends.
    ends: Sender<Result<(), CalledOff>>,
    left: Arc<AtomicUsize>,
    budget: Budget,
}

fn offers(
    dir: &Path,
    github: &Server,
    begun: Arc<Mutex<Vec<Vec<String>>>>,
    left: Arc<AtomicUsize>,
) -> (Arc<Supervisor>, Arc<Offers>, Sender<Result<(), CalledOff>>) {
    let table = serde_json::json!({ "identifier": APP, "home": dir.join("h"), "tools": [] });
    std::fs::write(dir.join("t.json"), table.to_string()).unwrap();
    let config = Config::load(&dir.join("t.json")).unwrap();
    std::fs::create_dir_all(&config.home).unwrap();
    let tools = Arc::new(Supervisor::idle(&config, Notice::default()));
    let (ends, end): (_, Receiver<Result<(), CalledOff>>) = channel();
    let end = Mutex::new(end);
    let offers = Offers::new(With {
        home: config.home,
        version: "0.8.0".into(),
        releases: github.releases(&[]),
        sealed: Box::new(|p| seal::sealed(p, &format!("identifier \"{APP}\"")).ok()),
        tools: tools.clone(),
        begin: Box::new(move |agreed| {
            begun.lock().unwrap().push(agreed.to_vec());
            end.lock().unwrap().recv().unwrap()
        }),
        leave: Box::new(move || {
            left.fetch_add(1, SeqCst);
        }),
    });
    (tools, offers, ends)
}

impl World {
    fn new() -> World {
        World::at(tempfile::tempdir().unwrap(), server(), Budget::take(1))
    }

    fn at(dir: tempfile::TempDir, github: Server, budget: Budget) -> World {
        let (begun, left) = (Arc::default(), Arc::default());
        let (tools, offers, ends) =
            offers(dir.path(), &github, Arc::clone(&begun), Arc::clone(&left));
        World {
            dir,
            github,
            tools,
            offers,
            begun,
            ends,
            left,
            budget,
        }
    }

    /// The app is started again.
    fn restarted(self) -> World {
        let w = World::at(self.dir, self.github, self.budget);
        w.offers
            .clone()
            .run(Duration::from_secs(600), Duration::from_secs(600));
        w
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("h")
    }

    fn release(&self, version: &str, identifier: &str) {
        let d = tempfile::tempdir().unwrap();
        self.github
            .release(version, &zipped(d.path(), version, identifier));
    }

    /// As the command does.
    fn file(&self, version: &str, number: u32) -> Result<String, String> {
        let d = tempfile::tempdir().unwrap();
        let files = zipped(d.path(), version, APP);
        let at = handed(&self.home(), number);
        std::fs::create_dir_all(&at).unwrap();
        std::fs::copy(files.zip, at.join(HANDED)).unwrap();
        std::fs::copy(files.sum, at.join(format!("{HANDED}.sha256"))).unwrap();
        self.tools.file(&format!("handed-{number}"))
    }

    fn offer(&self) -> Option<Offer> {
        self.tools.status().offer
    }

    fn waits(&self) -> Option<String> {
        self.offer().map(|o| o.version)
    }

    fn said(&self) -> String {
        self.tools
            .status()
            .update
            .map(|s| s.text)
            .unwrap_or_default()
    }

    /// The version of the app that lies there. Nothing else is left of a download.
    fn there(&self) -> Option<String> {
        let left = std::fs::read_dir(self.home().join("download"));
        let left: Vec<_> = left
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        assert!(left.is_empty(), "{left:?}");
        App::at(&new_app(&self.home())).ok().map(|a| a.version)
    }

    /// On what the menu shows now.
    fn click(&self, agreed: &[&str]) {
        self.click_on(&self.waits().unwrap_or_default(), agreed);
    }

    fn click_on(&self, version: &str, agreed: &[&str]) {
        let agreed = agreed.iter().map(|s| s.to_string()).collect();
        self.offers.install(version, agreed);
    }

    fn ends(&self, r: Result<(), CalledOff>) {
        self.ends.send(r).unwrap();
        soon("it has ended", || self.offer().is_none_or(|o| !o.trying));
    }
}

fn soon(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "not so: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn some(v: &str) -> Option<String> {
    Some(v.into())
}

#[test]
fn a_newer_release_waits_and_nothing_else_is_ever_downloaded() {
    let w = World::new();
    // No release at all, GitHub down, the same version, an older one.
    w.github.put(
        "/o/r/releases/latest",
        302,
        &format!("{}/o/r/releases", w.github.at),
        b"",
    );
    w.offers.look().unwrap();
    w.github.put("/o/r/releases/latest", 500, "", b"");
    assert!(w.offers.look().is_err());
    for v in ["0.8.0", "0.7.0"] {
        w.release(v, APP);
        w.offers.look().unwrap();
    }
    assert_eq!(w.github.times(".zip") + w.github.times(".sha256"), 0);
    assert_eq!((w.waits(), w.said()), (None, String::new()), "silence");
    w.release("0.9.0", APP);
    w.offers.look().unwrap();
    assert_eq!((w.waits(), w.there()), (some("0.9.0"), some("0.9.0")));
    w.offers.look().unwrap();
    assert_eq!(w.github.times(".zip"), 1, "it is there already");
    w.release("0.10.0", APP);
    w.offers.look().unwrap();
    assert_eq!((w.waits(), w.there()), (some("0.10.0"), some("0.10.0")));
    assert!(w.begun.lock().unwrap().is_empty(), "only a click installs");
}

#[test]
fn a_check_asks_at_once_and_says_what_it_came_to() {
    let w = World::new();
    let mine = || "0.8.0".to_owned();
    let none = format!("{}/o/r/releases", w.github.at);
    w.github.put("/o/r/releases/latest", 302, &none, b"");
    assert_eq!(w.offers.check(None), Found::Nothing(mine()));
    w.github.put("/o/r/releases/latest", 500, "", b"");
    let last = || w.tools.status().look.unwrap().last;
    let before = last();
    assert!(before.is_some());
    assert_eq!(w.offers.check(None), Found::NoAnswer);
    assert_eq!(last(), before, "that was no answer");
    w.release("0.8.0", APP);
    w.offers.look().unwrap();
    let asked = w.github.times("/latest");
    assert_eq!(w.offers.check(None), Found::Newest(mine()));
    assert_eq!(
        w.github.times("/latest"),
        asked + 1,
        "just after another look"
    );
    w.release("0.9.0", APP);
    assert_eq!(w.offers.check(None), Found::Ready("0.9.0".into()));
    assert_eq!((w.waits(), w.there()), (some("0.9.0"), some("0.9.0")));
    assert_eq!(w.offers.check(None), Found::Ready("0.9.0".into()));
    assert_eq!(w.github.times(".zip"), 1, "it is there already");
    assert_eq!(w.tools.status().look.unwrap().now, None);
    // The command says the same.
    let said = w.tools.check().unwrap();
    assert_eq!(
        said,
        "Millryte 0.9.0 is ready to install. It waits in the menu."
    );
    w.github.put("/o/r/releases/latest", 500, "", b"");
    let said = w.tools.check().unwrap_err();
    assert!(
        said.starts_with("Millryte could not check for updates. GitHub"),
        "{said}"
    );
}

#[test]
fn a_check_without_a_connection_never_says_that_this_is_the_newest() {
    let mut nobody = server();
    // The port was free a moment ago, and nobody listens on it.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    nobody.at = format!("http://{}", port.local_addr().unwrap());
    drop(port);
    let w = World::at(tempfile::tempdir().unwrap(), nobody, Budget::take(1));
    assert_eq!(w.offers.check(None), Found::NoConnection);
    assert_eq!(w.tools.status().look.unwrap().last, None);
    assert_eq!(
        w.tools.check().unwrap_err(),
        "Millryte could not check for updates. This Mac has no connection to GitHub. Your version stays as it is."
    );
}

#[test]
fn after_a_check_the_next_look_by_itself_has_time() {
    let w = World::new();
    w.release("0.8.0", APP);
    let first = Duration::from_millis(1500);
    w.offers.clone().run(first, Duration::from_secs(600));
    w.offers.check(None);
    std::thread::sleep(first * 2);
    assert_eq!(w.github.times("/latest"), 1);
}

#[test]
fn a_check_says_so_when_this_mac_cannot_save_the_download() {
    let w = World::new();
    w.release("0.9.0", APP);
    std::fs::write(w.home().join("download"), "in the way").unwrap();
    let why = "Millryte could not write to its own folder".into();
    assert_eq!(w.offers.check(None), Found::NotSaved(why));
}

#[test]
fn a_check_leaves_a_version_from_a_file_and_an_update_alone() {
    let w = World::new();
    w.file("0.9.1", 1).unwrap();
    w.release("0.9.0", APP);
    assert_eq!(w.offers.check(None), Found::Ready("0.9.1".into()));
    assert_eq!((w.waits(), w.there()), (some("0.9.1"), some("0.9.1")));
    assert_eq!(w.github.times(".zip"), 0, "nothing better is there to get");
    let asked = w.github.times("/latest");
    w.release("0.9.2", APP);
    w.click(&[]);
    let offers = w.offers.clone();
    let check = std::thread::spawn(move || offers.check(None));
    soon("it does not wait for the update", || check.is_finished());
    assert_eq!(check.join().unwrap(), Found::Updating);
    w.ends(Err(CalledOff::Later("x".into())));
    let j = r#"{"format":1,"state":"swapped","owner":"helper","update":"1","swaps":1,"stores":[]}"#;
    std::fs::write(w.home().join("journal.json"), j).unwrap();
    assert_eq!(w.offers.check(None), Found::Updating);
    assert_eq!(w.github.times("/latest"), asked, "nobody was asked");
    assert_eq!((w.waits(), w.there()), (some("0.9.1"), some("0.9.1")));
}

#[test]
fn a_check_gets_a_download_that_did_not_pass_once_more() {
    let w = World::new();
    w.release("0.9.0", "test.somebody.else");
    w.offers.look().unwrap();
    assert_eq!(w.offers.check(None), Found::Unsound("0.9.0".into()));
    assert_eq!(w.github.times(".zip"), 2);
    assert!(w.said().contains("did not pass the checks"));
    w.release("0.9.0", APP);
    assert_eq!(w.offers.check(None), Found::Ready("0.9.0".into()));
    assert_eq!(w.said(), "", "it did pass now");
}

#[test]
fn a_version_that_went_back_is_tried_again_only_when_the_user_says_so() {
    // Newer than the program of this test, or what is said about it would be of no use.
    const NEXT: &str = "999.0.0";
    let w = World::new();
    w.release(NEXT, APP);
    let bad = |w: &World| Report::not_begun(NEXT, "Floor: no").write(&w.home());
    bad(&w);
    let went_back = || Found::WentBack(NEXT.into(), Some("Floor: no".into()));
    assert_eq!(w.offers.check(None), went_back());
    assert_eq!(
        w.offers.check(Some("0.9.0")),
        went_back(),
        "that is another one"
    );
    assert_eq!((w.github.times(".zip"), w.waits()), (0, None));
    assert_eq!(w.offers.check(Some(NEXT)), Found::Ready(NEXT.into()));
    assert_eq!(
        w.said(),
        format!(
            "Millryte {NEXT} does not work with your data, so it was not installed. Floor: no."
        )
    );
    let w = w.restarted();
    soon("it is offered again", || w.waits() == some(NEXT));
    // It fails again, for the same reason.
    bad(&w);
    let w = w.restarted();
    soon("it is gone", || !new_app(&w.home()).exists());
    assert_eq!((w.waits(), w.offers.check(None)), (None, went_back()));
}

#[test]
fn a_try_again_that_cannot_be_noted_leaves_what_waits_as_it_is() {
    const NEXT: &str = "999.0.0";
    let w = World::new();
    w.file("0.9.0", 1).unwrap();
    w.release(NEXT, APP);
    Report::not_begun(NEXT, "Floor: no").write(&w.home());
    // Nothing can be written where the note belongs.
    std::fs::create_dir(w.home().join("update-again")).unwrap();
    let found = w.offers.check(Some(NEXT));
    assert!(matches!(found, Found::NotSaved(_)), "{found:?}");
    assert_eq!((w.waits(), w.there()), (some("0.9.0"), some("0.9.0")));
}

#[test]
fn a_download_that_does_not_pass_is_said_and_not_tried_again() {
    let w = World::new();
    w.release("0.9.0", "test.somebody.else");
    w.offers.look().unwrap();
    w.offers.look().unwrap();
    assert_eq!((w.waits(), w.there()), (None, None));
    assert_eq!(
        w.said(),
        "Millryte 0.9.0 is not offered, because its download did not pass the checks."
    );
    assert_eq!(w.github.times(".zip"), 1);
    // One that is not whole yet, because the release is just being made, is no reason to say anything.
    let w = World::new();
    let to = format!("{}/o/r/releases/tag/v0.9.0", w.github.at);
    w.github.put("/o/r/releases/latest", 302, &to, b"");
    assert!(w.offers.look().is_err());
    assert_eq!((w.said(), w.there()), (String::new(), None));
}

#[test]
fn of_a_file_and_a_download_the_newer_one_waits_and_the_other_is_gone() {
    let w = World::new();
    w.release("0.9.0", APP);
    w.offers.look().unwrap();
    let said = w.file("0.9.1", 1).unwrap();
    assert_eq!(
        said,
        "Millryte 0.9.1 passed the checks and waits in the menu."
    );
    assert_eq!((w.waits(), w.there()), (some("0.9.1"), some("0.9.1")));
    w.offers.look().unwrap();
    assert_eq!(w.waits(), some("0.9.1"));
    for v in ["0.9.0", "0.9.1"] {
        let e = w.file(v, 2).unwrap_err();
        let want = "This file was not accepted: it is not newer than 0.9.1, which waits in the menu. Nothing was changed.";
        assert_eq!(e, want);
    }
    let e = w.file("0.8.0", 3).unwrap_err();
    assert_eq!(e, "This file was not accepted: it is not newer than 0.8.0, which you have. Nothing was changed.");
    let e = w.file("0.9.2-beta", 4).unwrap_err();
    assert_eq!(
        e,
        "This file was not accepted: its version, 0.9.2-beta, is not made of three plain numbers. Nothing was changed."
    );
    w.release("0.9.2", APP);
    w.offers.look().unwrap();
    assert_eq!((w.waits(), w.there()), (some("0.9.2"), some("0.9.2")));
}

#[test]
fn a_command_cannot_name_another_folder() {
    let w = World::new();
    let precious = w.home().join("backups");
    std::fs::create_dir_all(&precious).unwrap();
    for name in [
        "",
        "handed-",
        "handed-1/../../backups",
        "../backups",
        "handed-x",
        "backups",
    ] {
        let e = w.tools.file(name).unwrap_err();
        assert!(e.contains("could not be read"), "{name}: {e}");
    }
    assert!(precious.is_dir());
    // An app that does not update itself.
    let config = Config::load(&w.dir.path().join("t.json")).unwrap();
    let other = Supervisor::idle(&config, Notice::default());
    let e = other.file("handed-1").unwrap_err();
    assert_eq!(e, "This build of Millryte does not update itself.");
    assert_eq!(other.check().unwrap_err(), e);
    assert_eq!(other.status().look, None, "so the menu has no such entry");
}

#[test]
fn a_second_click_does_nothing_while_the_first_is_at_work() {
    let w = World::new();
    w.click(&[]);
    assert!(w.begun.lock().unwrap().is_empty(), "nothing waits");
    w.file("0.9.0", 1).unwrap();
    for _ in 0..5 {
        w.click(&[]);
    }
    assert!(w.offer().unwrap().trying);
    soon("it has begun", || !w.begun.lock().unwrap().is_empty());
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(w.begun.lock().unwrap().len(), 1);
    // Not its fault: it can be tried again.
    w.ends(Err(CalledOff::Later("The battery is low".into())));
    assert_eq!(
        w.said(),
        "Millryte 0.9.0 was not installed. The battery is low. Nothing was changed."
    );
    let n = w
        .tools
        .news()
        .expect("the user has clicked, and may not look at the menu again");
    assert_eq!(n.title, "Millryte 0.9.0 was not installed");
    assert_eq!(n.text, "The battery is low. Nothing was changed.");
    let said = w.said();
    assert!(!w.tools.status().notifications_off, "nobody was asked yet");
    w.tools.in_menu(&n);
    assert_eq!(w.said(), said, "the menu has said it");
    assert!(w.tools.status().notifications_off);
    assert_eq!(w.tools.news(), None, "once");
    assert_eq!((w.waits(), w.there()), (some("0.9.0"), some("0.9.0")));
    w.click(&[]);
    assert_eq!(w.said(), "", "that was the last one");
    assert!(!w.tools.status().notifications_off);
    // The user is asked for permission, and says yes later.
    w.tools.in_menu(&n);
    assert_eq!(w.said(), said);
    let off = || w.tools.status().notifications_off;
    assert!(off(), "the menu says why there was no notification");
    assert_eq!(w.tools.not_shown().as_ref(), Some(&n));
    assert!(!off() && w.tools.not_shown().is_none(), "sent once");
    w.tools.told(&n);
    let mut old = n.clone();
    old.until = std::time::UNIX_EPOCH;
    w.tools.in_menu(&old);
    assert!(!off(), "that was more than a day ago");
    w.tools.update(None);
    assert_eq!(w.said(), "", "the notification says it now");
    w.ends.send(Ok(())).unwrap();
    soon("the app ends", || w.left.load(SeqCst) == 1);
    assert_eq!(w.begun.lock().unwrap().len(), 2);
}

#[test]
fn a_file_waits_until_the_update_that_is_tried_is_over() {
    let w = World::new();
    w.file("0.9.0", 1).unwrap();
    w.click(&[]);
    soon("it has begun", || !w.begun.lock().unwrap().is_empty());
    std::thread::scope(|s| {
        let file = s.spawn(|| w.file("0.9.1", 2));
        std::thread::sleep(Duration::from_secs(1));
        assert!(!file.is_finished());
        let app = App::at(&new_app(&w.home())).unwrap();
        assert_eq!(app.version, "0.9.0", "it is not taken away from the update");
        w.ends.send(Err(CalledOff::Later("x".into()))).unwrap();
        assert!(file.join().unwrap().is_ok());
    });
    assert_eq!((w.waits(), w.there()), (some("0.9.1"), some("0.9.1")));
    assert!(!w.offer().unwrap().trying);
}

#[test]
fn the_user_is_asked_once_for_each_click_about_tools_that_do_not_work() {
    let w = World::new();
    w.file("0.9.0", 1).unwrap();
    for n in 1..3 {
        w.click(&[]);
        let (tools, may) = (vec!["floor".into()], n == 2);
        w.ends(Err(CalledOff::Ask { tools, may }));
        let o = w.offer().unwrap();
        assert_eq!(o.may, may);
        assert_eq!((o.ask, o.asked), (vec!["floor".to_owned()], n));
        assert_eq!(w.tools.news(), None, "the question is on the screen");
        assert_eq!(w.said(), "");
    }
    w.click(&["floor"]);
    soon("it has begun", || w.begun.lock().unwrap().len() == 3);
    assert_eq!(w.begun.lock().unwrap()[2], ["floor"]);
    w.ends(Err(CalledOff::Later("x".into())));
}

#[test]
fn an_answer_counts_only_for_the_version_that_it_was_given_for() {
    let w = World::new();
    w.file("0.9.0", 1).unwrap();
    w.click(&[]);
    let ask = || CalledOff::Ask {
        tools: vec!["floor".into()],
        may: false,
    };
    w.ends(Err(ask()));
    // While the question is open.
    w.file("0.9.1", 2).unwrap();
    w.click_on("0.9.0", &["floor"]);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(w.begun.lock().unwrap().len(), 1, "nothing has begun");
    let o = w.offer().unwrap();
    assert_eq!((o.version.as_str(), o.trying), ("0.9.1", false));
}

/// The menu asks by itself when the count is higher than what it has seen.
#[test]
fn the_count_of_questions_never_goes_back() {
    let w = World::new();
    let ask = || CalledOff::Ask {
        tools: vec!["floor".into()],
        may: false,
    };
    w.file("0.9.0", 1).unwrap();
    w.click(&[]);
    w.ends(Err(ask()));
    assert_eq!(w.offer().unwrap().asked, 1);
    w.click(&["floor"]);
    let (tool, why) = ("floor".into(), "Floor: no".into());
    w.ends(Err(CalledOff::Bad { tool, why }));
    assert_eq!(w.waits(), None);
    w.file("0.9.1", 2).unwrap();
    w.click(&[]);
    w.ends(Err(ask()));
    assert_eq!(w.offer().unwrap().asked, 2);
}

#[test]
fn a_bad_version_is_never_offered_again_and_a_later_one_is() {
    let w = World::new();
    w.release("0.9.0", APP);
    w.offers.look().unwrap();
    w.click(&[]);
    // As `Begin` does.
    Report::not_begun("0.9.0", "Floor: no").write(&w.home());
    let bad = CalledOff::Bad {
        tool: "floor".into(),
        why: "Floor: no".into(),
    };
    w.ends(Err(bad));
    assert!(w
        .said()
        .starts_with("Millryte 0.9.0 does not work with your data"));
    let w = w.restarted();
    w.offers.look().unwrap();
    assert_eq!((w.waits(), w.there()), (None, None));
    assert_eq!(w.github.times(".zip"), 1);
    let e = w.file("0.9.0", 1).unwrap_err();
    assert_eq!(
        e,
        "This file was not accepted: it is 0.9.0, which did not work here. Nothing was changed."
    );
    w.file("0.9.1", 2).unwrap();
    assert_eq!(w.waits(), some("0.9.1"));
}

#[test]
fn what_waited_is_checked_again_at_the_next_start() {
    let w = World::new();
    w.file("0.9.0", 1).unwrap();
    let left = handed(&w.home(), 7);
    std::fs::create_dir_all(&left).unwrap();
    let w = w.restarted();
    soon("it is offered again", || w.waits() == some("0.9.0"));
    assert_eq!(w.there(), some("0.9.0"), "and the leftovers are gone");
    // macOS refused the last one. It is offered, and the user decides.
    let mut r = Report::not_begun("0.9.0", "x");
    (r.update, r.outcome) = (Some("1".into()), Outcome::Refused);
    r.write(&w.home());
    let w = w.restarted();
    soon("it is offered again", || w.waits() == some("0.9.0"));
    // Somebody has changed it.
    std::fs::write(new_app(&w.home()).join("Contents/more"), "x").unwrap();
    let w = w.restarted();
    soon("it is gone", || !new_app(&w.home()).exists());
    assert_eq!(w.waits(), None);
    // An update that is open needs what lies there.
    let w = World::new();
    w.file("0.9.0", 1).unwrap();
    let j = r#"{"format":1,"state":"swapped","owner":"helper","update":"1","swaps":1,"stores":[]}"#;
    std::fs::write(w.home().join("journal.json"), j).unwrap();
    let w = w.restarted();
    let e = w.file("0.9.1", 2).unwrap_err();
    assert_eq!(
        e,
        "This file was not accepted: an update is not finished yet. Try again when it is. Nothing was changed."
    );
    assert_eq!((w.waits(), w.there()), (None, some("0.9.0")));
}
