//! The window of an app that was opened from anywhere but Applications. See src/place.rs.

use crate::{macs, menu, settings};
use millryte::place::{self, Moved, Opened, There};
use millryte::seal::Bad;
use millryte::update::message::Message;
use millryte::update::offers::Found;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy,
    NSBitmapImageFileType, NSBitmapImageRep, NSImage, NSTextField, NSView,
};
use objc2_foundation::{NSDictionary, NSSize, NSString};
use std::path::Path;
use std::time::Duration;

const MOVE: &str = "Move to Applications";
const OPEN: &str = "Open the Installed One";
const QUIT: &str = "Quit";
const NOT_MOVED: &str = "Millryte could not be moved.";

struct Window {
    says: String,
    more: String,
    /// The first one is what Return does.
    buttons: &'static [&'static str],
    /// The app is not good, so not even its icon is used.
    distrusts: bool,
}

fn window(there: &There) -> Window {
    let (says, more, buttons): (_, _, &[_]) = match there {
        There::Nothing => (place::MOVE_IT, "", &[MOVE, QUIT]),
        There::Installed(_) => (place::IS_THERE, "", &[OPEN, QUIT]),
        There::Other(_) => (
            "Something else in your Applications folder is called Millryte.",
            "Rename it or take it out, then open this one again. Nothing was changed.",
            &[QUIT],
        ),
    };
    Window {
        says: says.into(),
        more: more.into(),
        buttons,
        distrusts: false,
    }
}

fn says(says: &'static str, more: &str) -> Window {
    Window {
        says: says.into(),
        more: more.into(),
        buttons: &[QUIT],
        distrusts: false,
    }
}

fn failed(why: &str) -> Window {
    let more =
        format!("The reason: {why}.\n\nYou can drag it to your Applications folder yourself.");
    says(NOT_MOVED, &more)
}

/// Without the advice to drag it there: the copy is not good.
fn damaged() -> Window {
    let more = "The reason: it is not as we signed it. Download it again.";
    says(NOT_MOVED, more)
}

/// The opened one itself is not good, so it is not offered to move it.
fn refused(foreign: bool) -> Window {
    let w = if foreign {
        says(
            "This copy of Millryte is not from Deverge.",
            "Download Millryte again and install it. If you built it yourself, see \"Building it yourself\" in the README.",
        )
    } else {
        says(
            "Millryte cannot start.",
            "The app was changed or damaged after it was installed. Download Millryte again and install it. Your data \
             stays as it is.",
        )
    };
    Window {
        distrusts: true,
        ..w
    }
}

/// Why the app does not run, although it is where it belongs.
pub enum Why {
    Damaged {
        foreign: bool,
    },
    Off,
    NotStarted(String),
    /// Opened by hand. `cannot_start` is for a start by macOS, which tries again.
    Failed(String),
}

fn because(why: &str, then: &str) -> String {
    format!("The reason: {}. {then}", why.trim_end_matches('.'))
}

const COULD_NOT: &str = "Millryte could not start.";

fn stopped(why: &Why) -> Window {
    match why {
        Why::Damaged { foreign } => refused(*foreign),
        Why::Off => says(
            "Millryte is turned off.",
            "Turn it on under Login Items in System Settings.",
        ),
        Why::NotStarted(why) => says(
            "macOS did not start Millryte.",
            &because(why, "Open Millryte again."),
        ),
        Why::Failed(why) => says(COULD_NOT, &because(why, "Open Millryte again.")),
    }
}

/// Until the user closes it.
pub fn tell(why: &Why) {
    if let Some(mtm) = MainThreadMarker::new() {
        show(&stopped(why), mtm);
    }
}

/// The same words for a file, from a test copy.
pub fn words(why: &Why) -> Message {
    let w = stopped(why);
    Message {
        title: w.says,
        text: w.more,
    }
}

/// macOS shows it, and it stays when this program has ended. macOS calls its button "OK".
pub fn cannot_start(why: &str) -> Message {
    Message {
        title: COULD_NOT.into(),
        text: because(why, "It keeps trying by itself."),
    }
}

const INSTALL: &str = "Install";
const LATER: &str = "Later";
const TRY_AGAIN: &str = "Try Again";
const NOT_NOW: &str = "Not Now";
const OK: &str = "OK";

/// What a look for a new version came to.
fn result(f: &Found) -> Window {
    let (says, more) = millryte::update::words::found(f);
    let buttons: &[_] = match f {
        Found::Ready(_) => &[INSTALL, LATER],
        Found::WentBack(..) => &[TRY_AGAIN, NOT_NOW],
        Found::NoConnection | Found::NoAnswer | Found::NotSaved(_) => &[TRY_AGAIN, OK],
        Found::Newest(_) | Found::Unsound(_) | Found::Nothing(_) | Found::Updating => &[OK],
    };
    Window {
        says,
        more,
        buttons,
        distrusts: false,
    }
}

/// Shows it, from the running app. Whether the user wants what the first of two buttons says.
pub fn wants(f: &Found, mtm: MainThreadMarker) -> bool {
    let w = result(f);
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    alert(&w, mtm).runModal() == NSAlertFirstButtonReturn && w.buttons.len() > 1
}

const JOIN: &str = "Join";

/// Asks for the name of the Mac to join. `wrong`: why the last one was not taken.
fn which_mac(
    typed: &str,
    wrong: Option<&str>,
    mtm: MainThreadMarker,
) -> (Retained<NSAlert>, Retained<NSTextField>) {
    let how = "On the Mac with the records, choose Other Macs, Let Another Mac Join. The menu there then shows its name, such as \
               studio.local.";
    let w = Window {
        says: "Which Mac do you want to join?".into(),
        more: wrong.map_or(how.into(), |e| {
            format!("{}.\n\n{how}", e.trim_end_matches('.'))
        }),
        buttons: &[JOIN, NOT_NOW],
        distrusts: false,
    };
    let a = alert(&w, mtm);
    let field = NSTextField::textFieldWithString(&NSString::from_str(typed), mtm);
    field.setPlaceholderString(Some(&NSString::from_str("studio.local")));
    field.setFrameSize(NSSize::new(230.0, 24.0));
    a.setAccessoryView(Some(&field));
    a.window().setInitialFirstResponder(Some(&field));
    (a, field)
}

/// None if the user does not want to.
pub fn name_of_mac(typed: &str, wrong: Option<&str>, mtm: MainThreadMarker) -> Option<String> {
    let app = NSApplication::sharedApplication(mtm);
    // For pasting.
    if app.mainMenu().is_none() {
        app.setMainMenu(Some(&settings::keys(mtm)));
    }
    let (a, field) = which_mac(typed, wrong, mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    (a.runModal() == NSAlertFirstButtonReturn).then(|| field.stringValue().to_string())
}

/// Says something, from the running app.
pub fn note(says: &str, more: &str, mtm: MainThreadMarker) {
    let w = Window {
        says: says.into(),
        more: more.into(),
        buttons: &[OK],
        distrusts: false,
    };
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    alert(&w, mtm).runModal();
}

fn not_opened(more: &str) -> Window {
    says("The installed Millryte could not be opened.", more)
}

const MARKED: &str =
    "macOS still treats it as a download. In Finder, drag it out of your Applications folder and \
    back in. Then open it there.";
const NOT_STARTED: &str = "macOS did not start it. Open it from your Applications folder.";

/// Asks until there is nothing left to ask. Everything that it opens is in Applications and will not ask the same again.
pub fn ask(bundle: &Path, check: impl Fn(&Path) -> Result<(), Bad>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    if let Err(e) = check(bundle) {
        millryte::tell!("millryte: {e}");
        show(&refused(e.foreign), mtm);
        return;
    }
    millryte::tell!("millryte: {}", place::MOVE_IT);
    let ours = |b: &Path| check(b).is_ok();
    let folders = place::applications();
    loop {
        let there = place::there(&folders, ours);
        if !show(&window(&there), mtm) {
            return;
        }
        let wrong = match there {
            There::Installed(_) => match place::open_installed(&folders, ours, open) {
                Opened::Yes => return,
                // Ask about what is there now.
                Opened::Gone => continue,
                Opened::Marked => not_opened(MARKED),
                Opened::Failed => not_opened(NOT_STARTED),
            },
            There::Other(_) => return,
            There::Nothing => match place::move_in(bundle, &folders, ours) {
                Moved::To(p) if open(&p) => return,
                Moved::To(_) => not_opened(NOT_STARTED),
                // One has appeared since. Ask about that one.
                Moved::Not(_) => continue,
                Moved::Failed(why) => failed(&why),
                Moved::Damaged => damaged(),
            },
        };
        show(&wrong, mtm);
        return;
    }
}

/// `-n`, or macOS takes this program, which still runs, for the one to open.
fn open(app: &Path) -> bool {
    let args = ["-n", app.to_str().unwrap_or_default()];
    millryte::spawn::output(Path::new("/usr/bin/open"), &args, Duration::from_secs(30)).is_some()
}

/// From the bundle, at once. macOS loads the icon of an app that it has not seen before only after the first window is
/// there, which then has an empty frame.
fn icon() -> Option<Retained<NSImage>> {
    NSImage::imageNamed(&NSString::from_str("Millryte"))
}

/// One of macOS's own. By its name in `imageNamed`, a bundle could put a picture in its place.
fn warning() -> Option<Retained<NSImage>> {
    let name = NSString::from_str("exclamationmark.triangle.fill");
    // Never without one: macOS would take the icon of the bundle.
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&name, None)
        .or_else(|| Some(NSImage::new()))
}

fn alert(w: &Window, mtm: MainThreadMarker) -> Retained<NSAlert> {
    let a = NSAlert::new(mtm);
    a.setMessageText(&NSString::from_str(&w.says));
    a.setInformativeText(&NSString::from_str(&w.more));
    let icon = if w.distrusts { warning() } else { icon() };
    if let Some(icon) = icon {
        unsafe { a.setIcon(Some(&icon)) };
    }
    for b in w.buttons {
        let b = a.addButtonWithTitle(&NSString::from_str(b));
        if [QUIT, LATER, NOT_NOW].contains(&b.title().to_string().as_str()) {
            b.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        }
    }
    a
}

/// `main` blocks these signals, and a window can stay open for hours. Nothing runs yet that has to be stopped first.
pub fn end_when_asked() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| millryte::signals::on_stop(|| std::process::exit(0)));
}

/// Whether the first of two buttons was clicked.
fn show(w: &Window, mtm: MainThreadMarker) -> bool {
    end_when_asked();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    alert(w, mtm).runModal() == NSAlertFirstButtonReturn && w.buttons.len() > 1
}

/// For looking at the windows without showing them: a picture of each, in this folder.
pub fn draw(folder: Option<String>) {
    let folder = folder.unwrap_or_else(|| ".".into());
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    // For scripts/check-bundle.sh: only a bundle has one.
    millryte::answer!("icon: {}", if icon().is_some() { "yes" } else { "no" });
    let p = || "/Applications/Millryte.app".into();
    for (name, w) in [
        ("move", window(&There::Nothing)),
        ("installed", window(&There::Installed(p()))),
        ("other", window(&There::Other(p()))),
        ("failed", failed(place::NOT_ALLOWED)),
        ("damaged", damaged()),
        ("refused-foreign", refused(true)),
        ("refused-changed", refused(false)),
        ("off", stopped(&Why::Off)),
        ("not-started", stopped(&Why::NotStarted("x".into()))),
        ("could-not-start", stopped(&Why::Failed("x".into()))),
        ("not-opened-marked", not_opened(MARKED)),
        ("not-opened", not_opened(NOT_STARTED)),
        ("check-newest", result(&Found::Newest("0.14.0".into()))),
        ("check-ready", result(&Found::Ready("0.15.0".into()))),
        ("check-no-connection", result(&Found::NoConnection)),
        ("check-no-answer", result(&Found::NoAnswer)),
        (
            "check-not-saved",
            result(&Found::NotSaved(
                "there is not enough room on the disk".into(),
            )),
        ),
        (
            "check-went-back",
            result(&Found::WentBack(
                "0.15.0".into(),
                Some("Floor: it does not answer".into()),
            )),
        ),
        ("check-unsound", result(&Found::Unsound("0.15.0".into()))),
        ("check-nothing", result(&Found::Nothing("0.14.0".into()))),
    ] {
        let file = format!("{folder}/window-{name}.png");
        let a = alert(&w, mtm);
        a.layout();
        written(&file, a.window().contentView());
    }
    for (name, wrong) in [
        ("join", None),
        ("join-refused", Some("A name on the network is one word")),
    ] {
        let (a, _) = which_mac(if wrong.is_some() { "my mac" } else { "" }, wrong, mtm);
        a.layout();
        written(
            &format!("{folder}/window-{name}.png"),
            a.window().contentView(),
        );
    }
    for (name, q) in [
        ("approve", macs::to_approve("Laptop", "338 963", true)),
        ("compare", macs::to_compare("Studio", "338 963")),
        ("sign-off", macs::to_let_sign_off("Laptop")),
    ] {
        let a = menu::question(&q, mtm);
        a.layout();
        written(
            &format!("{folder}/window-{name}.png"),
            a.window().contentView(),
        );
    }
    let settings = settings::drawn(Path::new(&folder), mtm);
    for (name, w) in &settings {
        // With its frame, which has the title.
        let view = w.contentView().and_then(|v| unsafe { v.superview() });
        written(&format!("{folder}/window-{name}.png"), view);
    }
}

fn written(file: &str, view: Option<Retained<NSView>>) {
    let done = view
        .and_then(|v| png(&v))
        .is_some_and(|b| std::fs::write(file, b).is_ok());
    millryte::answer!("{file}: {}", if done { "written" } else { "failed" });
}

pub fn png(view: &NSView) -> Option<Vec<u8>> {
    let rep: Retained<NSBitmapImageRep> =
        view.bitmapImageRepForCachingDisplayInRect(view.bounds())?;
    view.cacheDisplayInRect_toBitmapImageRep(view.bounds(), &rep);
    let none = NSDictionary::new();
    let data = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &none) };
    Some(data?.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Not a test: the process that the next one stops.
    #[test]
    #[ignore = "the other process of a_window_does_not_keep_the_app_from_being_stopped"]
    fn waits_as_with_a_window() {
        std::thread::spawn(|| {
            millryte::signals::block();
            end_when_asked();
            println!("waits");
            std::thread::sleep(Duration::from_secs(20));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_window_does_not_keep_the_app_from_being_stopped() {
        use std::io::{BufRead, BufReader};
        // As in `main`: blocked before there is any thread. Perl does it and becomes the program. Not `pre_exec`: with that, Rust uses
        // `fork`, and here, beside other threads, macOS can end the new process before it has begun.
        let blocks = "use POSIX; my $s = POSIX::SigSet->new(SIGTERM, SIGINT); \
                      sigprocmask(SIG_BLOCK, $s) or die; exec { $ARGV[0] } @ARGV or die";
        let mut c = std::process::Command::new("/usr/bin/perl");
        c.args(["-e", blocks]);
        c.arg(std::env::current_exe().unwrap());
        c.args(["--ignored", "--nocapture", "waits_as_with_a_window"]);
        c.stdout(std::process::Stdio::piped());
        let mut child = c.spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(lines.any(|l| l.unwrap().contains("waits")));
        let asked = std::time::Instant::now();
        unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
        assert_eq!(child.wait().unwrap().code(), Some(0));
        assert!(asked.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_answer_to_a_check_has_the_agreed_buttons() {
        let v = || "0.15.0".to_owned();
        for (f, buttons) in [
            (Found::Newest(v()), &["OK"][..]),
            (Found::Ready(v()), &["Install", "Later"]),
            (Found::NoConnection, &["Try Again", "OK"]),
            (Found::NoAnswer, &["Try Again", "OK"]),
            (Found::NotSaved("x".into()), &["Try Again", "OK"]),
            (Found::WentBack(v(), None), &["Try Again", "Not Now"]),
            (Found::Unsound(v()), &["OK"]),
            (Found::Nothing(v()), &["OK"]),
        ] {
            assert_eq!(result(&f).buttons, buttons, "{f:?}");
        }
    }

    #[test]
    fn the_windows_say_what_was_agreed_and_never_offer_to_replace() {
        let w = window(&There::Nothing);
        assert_eq!(w.says, "Millryte needs to be in your Applications folder.");
        assert_eq!(w.buttons, ["Move to Applications", "Quit"]);
        let w = window(&There::Installed("/a".into()));
        assert_eq!(w.says, "Millryte is already in your Applications folder.");
        assert_eq!(w.buttons, ["Open the Installed One", "Quit"]);
        assert_eq!(window(&There::Other("/a".into())).buttons, ["Quit"]);
        assert_eq!(failed("x").buttons, ["Quit"]);
        // One that is not good is not to be put there by hand either.
        assert!(failed("x").more.contains("drag it"));
        assert!(!damaged().more.contains("drag it"));
        let w = refused(true);
        assert!(w.distrusts);
        assert_eq!(w.says, "This copy of Millryte is not from Deverge.");
        let w = refused(false);
        assert!(w.distrusts);
        assert_eq!(w.says, "Millryte cannot start.");
        assert_eq!(w.buttons, ["Quit"]);
        let w = not_opened(MARKED);
        assert_eq!(w.says, "The installed Millryte could not be opened.");
        assert_eq!(
            w.more,
            "macOS still treats it as a download. In Finder, drag it out of your Applications folder and back in. Then open it there."
        );
        assert_eq!(w.buttons, ["Quit"]);
        assert_eq!(
            not_opened(NOT_STARTED).more,
            "macOS did not start it. Open it from your Applications folder."
        );
        let w = stopped(&Why::Off);
        assert_eq!(w.says, "Millryte is turned off.");
        assert_eq!(w.more, "Turn it on under Login Items in System Settings.");
        assert_eq!(w.buttons, ["Quit"]);
        let w = stopped(&Why::NotStarted("it is late.".into()));
        assert_eq!(w.says, "macOS did not start Millryte.");
        assert_eq!(w.more, "The reason: it is late. Open Millryte again.");
        assert_eq!(w.buttons, ["Quit"]);
        let m = cannot_start("it is late");
        assert_eq!(m.title, "Millryte could not start.");
        assert_eq!(m.text, "The reason: it is late. It keeps trying by itself.");
    }
}
