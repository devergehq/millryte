//! The window of an app that was opened from anywhere but Applications. See src/place.rs.

use millryte::place::{self, Moved, There};
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy,
    NSBitmapImageFileType, NSBitmapImageRep,
};
use objc2_foundation::{NSDictionary, NSString};
use std::path::Path;
use std::time::Duration;

const MOVE: &str = "Move to Applications";
const OPEN: &str = "Open the Installed One";
const QUIT: &str = "Quit";

struct Window {
    says: &'static str,
    more: String,
    /// The first one is what Return does.
    buttons: &'static [&'static str],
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
        says,
        more: more.into(),
        buttons,
    }
}

fn failed(why: &str) -> Window {
    Window {
        says: "Millryte could not be moved.",
        more: format!(
            "The reason: {why}.\n\nYou can drag it to your Applications folder yourself."
        ),
        buttons: &[QUIT],
    }
}

/// Asks until there is nothing left to ask. Everything that it opens is in Applications.
pub fn ask(bundle: &Path, ours: impl Fn(&Path) -> bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let folders = place::applications();
    loop {
        let there = place::there(&folders, &ours);
        if !show(&window(&there), mtm) {
            return;
        }
        match there {
            There::Installed(p) => return open(&p),
            There::Other(_) => return,
            There::Nothing => match place::move_in(bundle, &folders, &ours) {
                Moved::To(p) => return open(&p),
                // One has appeared since. Ask about that one.
                Moved::Not(_) => {}
                Moved::Failed(why) => {
                    show(&failed(&why), mtm);
                    return;
                }
            },
        }
    }
}

/// `-n`, or macOS takes this program, which still runs, for the one to open.
fn open(app: &Path) {
    let args = ["-n", app.to_str().unwrap_or_default()];
    let _ = millryte::spawn::output(Path::new("/usr/bin/open"), &args, Duration::from_secs(30));
}

fn alert(w: &Window, mtm: MainThreadMarker) -> Retained<NSAlert> {
    let a = NSAlert::new(mtm);
    a.setMessageText(&NSString::from_str(w.says));
    a.setInformativeText(&NSString::from_str(&w.more));
    for b in w.buttons {
        let b = a.addButtonWithTitle(&NSString::from_str(b));
        if b.title().to_string() == QUIT {
            b.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        }
    }
    a
}

/// `main` blocks these signals, and a window can stay open for hours. Nothing runs yet that has to be stopped first.
fn end_when_asked() {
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
    let p = || "/Applications/Millryte.app".into();
    for (name, w) in [
        ("move", window(&There::Nothing)),
        ("installed", window(&There::Installed(p()))),
        ("other", window(&There::Other(p()))),
        ("failed", failed(place::NOT_ALLOWED)),
    ] {
        let file = format!("{folder}/window-{name}.png");
        let done = png(&w, mtm).is_some_and(|b| std::fs::write(&file, b).is_ok());
        println!("{file}: {}", if done { "written" } else { "failed" });
    }
}

fn png(w: &Window, mtm: MainThreadMarker) -> Option<Vec<u8>> {
    let a = alert(w, mtm);
    a.layout();
    let view = a.window().contentView()?;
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
        use std::os::unix::process::CommandExt;
        let mut c = std::process::Command::new(std::env::current_exe().unwrap());
        c.args(["--ignored", "--nocapture", "waits_as_with_a_window"]);
        c.stdout(std::process::Stdio::piped());
        // As in `main`: blocked before there is any thread.
        unsafe {
            c.pre_exec(|| {
                millryte::signals::block();
                Ok(())
            })
        };
        let mut child = c.spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(lines.any(|l| l.unwrap().contains("waits")));
        let asked = std::time::Instant::now();
        unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
        assert_eq!(child.wait().unwrap().code(), Some(0));
        assert!(asked.elapsed() < Duration::from_secs(5));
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
    }
}
