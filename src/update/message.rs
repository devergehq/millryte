//! One plain message of macOS, for when no Millryte can show a menu that says what is in the way. Once for each update.
//!
//! `CFUserNotification` is made "for the use of processes that do not otherwise have user interfaces" (its header). It brings no
//! window or icon of ours.

use super::helper::{folder, Told};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// So long nobody could show a menu, while the Mac was awake.
pub const AFTER: Duration = Duration::from_secs(60);
/// An app that has run for so long, and answers, shows its menu.
const UP: Duration = Duration::from_secs(3);

/// The update that a message was shown for, also if the helper was started again since.
pub(super) fn file(home: &Path) -> PathBuf {
    folder(home).join("message")
}

#[derive(Debug, PartialEq, Eq)]
pub struct Message {
    pub title: String,
    pub text: String,
}

/// Hears every few seconds how it is. Times are those that the Mac was awake.
pub struct Need {
    after: Duration,
    alone: Option<Duration>,
    app: Option<(i32, Duration)>,
}

impl Need {
    pub fn new(after: Duration) -> Need {
        Need {
            after,
            alone: None,
            app: None,
        }
    }

    /// `app` asks macOS, which takes a moment. The update can end meanwhile, and then there is nothing to say any more. So
    /// what the helper waits for is held while the message is decided on.
    pub fn check(
        &mut self,
        home: &Path,
        now: Duration,
        told: &Mutex<Option<Told>>,
        app: impl FnOnce() -> Option<i32>,
    ) -> Option<Message> {
        let waits = told.lock().unwrap().is_some();
        let app = if waits { app() } else { None };
        let told = told.lock().unwrap();
        self.look(home, now, told.as_ref(), app)
    }

    /// `told` is what the helper waits for, if it does. `app` is the app's process, if it has one that answers.
    fn look(
        &mut self,
        home: &Path,
        now: Duration,
        told: Option<&Told>,
        app: Option<i32>,
    ) -> Option<Message> {
        self.app = app.map(|pid| match self.app {
            Some((p, since)) if p == pid => (p, since),
            _ => (pid, now),
        });
        let up = self
            .app
            .is_some_and(|(_, since)| now - since >= UP.min(self.after));
        let Some(told) = told.filter(|t| !up && !t.by_hand) else {
            self.alone = None;
            return None;
        };
        let since = *self.alone.get_or_insert(now);
        let id = told.update.as_deref().unwrap_or("none");
        let shown = std::fs::read_to_string(file(home)).is_ok_and(|s| s == id);
        if shown || now - since < self.after {
            return None;
        }
        // Written first: rather none than one every ten seconds.
        std::fs::write(file(home), id).ok()?;
        Some(message(told))
    }
}

fn message(told: &Told) -> Message {
    let version = told.version.as_deref().map(|v| format!(" {v}"));
    let version = version.unwrap_or_default();
    let safe = if told.safe {
        "Your data is safe.\n\n"
    } else {
        ""
    };
    Message {
        title: "Millryte could not finish an update".into(),
        text: format!(
            "Millryte is not running now, and neither are its tools. {safe}Please download Millryte{version} and put it into \
             Applications. The rest then happens by itself."
        ),
    }
}

/// Shows it, and waits for nothing. A test build only writes it to `at`.
pub fn show(m: &Message, at: &Path) -> Result<(), String> {
    #[cfg(debug_assertions)]
    {
        let text = format!("{}\n{}\n", m.title, m.text);
        std::fs::write(at, text).map_err(|e| e.to_string())
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = at;
        // It stays until the user has seen it.
        on_the_screen(m, 0.0)
    }
}

/// For `scripts/show-message.sh`: the message as a user would see it, marked as a test. It goes away by itself after two minutes.
#[cfg(debug_assertions)]
pub fn show_a_test() -> Result<(), String> {
    let mut m = message(&Told {
        update: None,
        version: Some("1.2.0".into()),
        text: String::new(),
        answers: vec![],
        tool: None,
        safe: true,
        by_hand: false,
    });
    m.title = format!("TEST: {}", m.title);
    m.text = format!(
        "This is only a test. Nothing is wrong, and there is nothing to do.\n\n{}",
        m.text
    );
    on_the_screen(&m, 120.0)
}

/// macOS takes it away after so many seconds, or never with 0.
fn on_the_screen(m: &Message, seconds: f64) -> Result<(), String> {
    use std::ffi::c_void;
    type Ref = *const c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithBytes(a: Ref, b: *const u8, n: isize, encoding: u32, ext: u8) -> Ref;
        fn CFRelease(o: Ref);
        fn CFUserNotificationDisplayNotice(
            timeout: f64,
            flags: usize,
            icon: Ref,
            sound: Ref,
            localization: Ref,
            title: Ref,
            text: Ref,
            button: Ref,
        ) -> i32;
    }
    const UTF8: u32 = 0x0800_0100;
    const CAUTION: usize = 2;
    let none = std::ptr::null();
    unsafe {
        let [title, text] = [&m.title, &m.text]
            .map(|s| CFStringCreateWithBytes(none, s.as_ptr(), s.len() as isize, UTF8, 0));
        if title.is_null() || text.is_null() {
            return Err("macOS could not take the text".into());
        }
        // macOS names the button.
        let e =
            CFUserNotificationDisplayNotice(seconds, CAUTION, none, none, none, title, text, none);
        CFRelease(title);
        CFRelease(text);
        match e {
            0 => Ok(()),
            e => Err(format!("macOS did not show the message (error {e})")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(id: &str) -> Told {
        Told {
            update: Some(id.into()),
            version: Some("1.2.0".into()),
            text: "There is no Millryte in Applications.".into(),
            answers: vec![],
            tool: None,
            safe: true,
            by_hand: false,
        }
    }

    #[test]
    fn none_when_the_update_ends_while_macos_is_asked() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        super::super::store::folder(&folder(home)).unwrap();
        let s = Duration::from_secs;
        let waits = Mutex::new(Some(told("a")));
        let mut n = Need::new(AFTER);
        assert_eq!(n.check(home, s(0), &waits, || None), None);
        let ends = || {
            *waits.lock().unwrap() = None;
            super::super::helper::forget(home);
            None
        };
        assert_eq!(n.check(home, s(61), &waits, ends), None);
        assert!(!file(home).exists());
    }

    #[test]
    fn once_for_each_update_and_only_when_nobody_can_show_a_menu() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        super::super::store::folder(&folder(home)).unwrap();
        let s = Duration::from_secs;
        let (a, b) = (told("a"), told("b"));
        let mut n = Need::new(AFTER);
        // It waits, and the app has a menu.
        for t in 0..200 {
            assert_eq!(n.look(home, s(t), Some(&a), Some(7)), None);
        }
        // The helper goes on for a moment: the minute begins again.
        assert_eq!(n.look(home, s(200), Some(&a), None), None);
        assert_eq!(n.look(home, s(259), None, None), None);
        assert_eq!(n.look(home, s(261), Some(&a), None), None);
        // An app that crashes every two seconds shows nothing.
        for t in 262..321 {
            assert_eq!(n.look(home, s(t), Some(&a), Some(t as i32 / 2)), None);
        }
        let m = n.look(home, s(321), Some(&a), None).unwrap();
        assert!(m.text.contains("Your data is safe") && m.text.contains("Millryte 1.2.0"));
        assert_eq!(n.look(home, s(999), Some(&a), None), None, "only once");
        // Also when macOS has started the helper again.
        let mut n = Need::new(AFTER);
        for t in 0..200 {
            assert_eq!(n.look(home, s(t), Some(&a), None), None);
        }
        // The user is just dragging one in.
        let mut hand = b.clone();
        hand.by_hand = true;
        for t in 200..400 {
            assert_eq!(n.look(home, s(t), Some(&hand), None), None);
        }
        for t in 400..460 {
            assert_eq!(n.look(home, s(t), Some(&b), None), None);
        }
        let mut lost = b.clone();
        lost.safe = false;
        let m = n.look(home, s(460), Some(&lost), None).unwrap();
        assert!(!m.text.contains("safe"));
    }
}
