//! The Settings window, used as a person does it: found by what it says, typed into and saved with the keyboard. It is made and never
//! shown. It runs on the main thread (see Cargo.toml), so all of it is one program and not Rust's own kind of test.

#[path = "../src/bin/app/settings.rs"]
#[allow(dead_code)]
mod settings;

/// What the window needs of the menu.
mod menu {
    pub fn open_in_browser(address: &str) {
        super::OPENED.with(|o| o.borrow_mut().push(address.into()));
    }
}

use millryte::config::Config;
use millryte::hosts;
use millryte::status::Notice;
use millryte::supervisor::Supervisor;
use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{msg_send, sel, MainThreadMarker};
use objc2_app_kit::{
    NSButton, NSEvent, NSEventModifierFlags, NSEventType, NSText, NSTextField, NSView, NSWindow,
};
use objc2_foundation::{NSPoint, NSString};
use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;

thread_local! {
    static OPENED: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
}

const OWN: [&str; 4] = [
    "http://drafting-desk.localhost:7341",
    "http://review-desk.localhost:7777",
    "http://floor.localhost:4777",
    "http://rulebook.localhost:4778",
];
const RESTARTS: &str = "Saving restarts only the tools you changed.";

struct Window {
    tools: Arc<Supervisor>,
    made: settings::Open,
    mtm: MainThreadMarker,
}

impl Window {
    /// With the four real tools in the table, none of them running, and a folder of its own.
    fn new(home: &Path, saved: Option<&str>) -> Window {
        let table = include_str!("../resources/millryte.json");
        let mut config: Config = serde_json::from_str(table).unwrap();
        config.home = home.into();
        config.real = true;
        if let Some(s) = saved {
            std::fs::write(hosts::file(home), s).unwrap();
        }
        let tools = Arc::new(Supervisor::idle(&config, Notice::default()));
        let mtm = MainThreadMarker::new().expect("main thread");
        Window {
            made: settings::made(tools.clone(), mtm),
            tools,
            mtm,
        }
    }

    fn w(&self) -> &NSWindow {
        &self.made.window
    }

    fn all<T: objc2::DowncastTarget>(&self) -> Vec<Retained<T>> {
        let views = self.w().contentView().unwrap().subviews().to_vec();
        let is = |v: Retained<NSView>| v.downcast::<T>().ok();
        views.into_iter().filter_map(is).collect()
    }

    fn fields(&self) -> Vec<Retained<NSTextField>> {
        let mut all = self.all::<NSTextField>();
        all.retain(|f| f.isEditable());
        assert_eq!(all.len(), 4);
        all
    }

    fn typed(&self) -> Vec<String> {
        let all = self.fields();
        all.iter().map(|f| f.stringValue().to_string()).collect()
    }

    /// Everything that it says, from top to bottom as it was made.
    fn says(&self) -> Vec<String> {
        let mut all = self.all::<NSTextField>();
        all.retain(|f| !f.isEditable());
        all.iter().map(|f| f.stringValue().to_string()).collect()
    }

    /// What stands below the field of this tool.
    fn below(&self, tool: usize) -> String {
        let field = self.fields()[tool].frame();
        let all = self.all::<NSTextField>().into_iter();
        let near = all.filter(|f| {
            let (f, gap) = (f.frame(), field.origin.y);
            f.origin.x > 100.0 && f.origin.y < gap && f.origin.y > gap - 25.0
        });
        let near: Vec<_> = near.collect();
        assert_eq!(near.len(), 1);
        near[0].stringValue().to_string()
    }

    fn button(&self, title: &str) -> Retained<NSButton> {
        let mut all = self.all::<NSButton>().into_iter();
        all.find(|b| b.title().to_string() == title).unwrap()
    }

    /// Put the cursor into this field.
    fn go_to(&self, tool: usize) {
        let field = &self.fields()[tool];
        assert!(self.w().makeFirstResponder(Some(field)));
    }

    /// Which field has the cursor.
    fn at(&self) -> Option<usize> {
        self.fields()
            .iter()
            .position(|f| f.currentEditor().is_some())
    }

    /// Type this over what is in the field with the cursor.
    fn types(&self, text: &str) {
        let field = &self.fields()[self.at().unwrap()];
        let editor: Retained<NSText> = field.currentEditor().unwrap();
        unsafe {
            editor.selectAll(None);
            let text = NSString::from_str(text);
            let _: () = msg_send![&editor, insertText: &*text];
        }
    }

    /// What macOS makes of Tab in a field.
    fn tab(&self, way: Sel) {
        let field = &self.fields()[self.at().unwrap()];
        let editor = field.currentEditor().unwrap();
        let _: () = unsafe { msg_send![&editor, doCommandBySelector: way] };
    }

    /// A key that a button listens to.
    fn key(&self, key: &str) -> bool {
        let key = NSString::from_str(key);
        let e = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::ZERO,
            NSEventModifierFlags::empty(),
            0.0,
            self.w().windowNumber(),
            None,
            &key,
            &key,
            false,
            0,
        );
        self.w().performKeyEquivalent(&e.unwrap())
    }

    fn open(&self) -> bool {
        !self.made.closed()
    }
}

fn it_says_what_was_agreed(home: &Path) {
    let w = Window::new(home, None);
    assert_eq!(w.w().title().to_string(), "Millryte Settings");
    let mut want = vec![
        "Custom hosts",
        "Each tool always works at its localhost address. Here you can give it one more name.",
    ];
    for (title, own) in ["Drafting Desk", "Review Desk", "Floor", "Rulebook"]
        .iter()
        .zip(OWN)
    {
        want.extend([title, own]);
    }
    want.extend([
        "Millryte only tells the tool to accept the name, and opens it with https. How the name",
        "reaches this Mac is up to you.",
        RESTARTS,
    ]);
    assert_eq!(w.says(), want);
    for f in w.fields() {
        let inside = f.placeholderString().unwrap().to_string();
        assert_eq!(inside, "Only localhost");
    }
    // Nothing is cut off, and nothing lies over something else.
    let views = w.w().contentView().unwrap().subviews().to_vec();
    let room = w.w().contentView().unwrap().frame().size;
    for (n, v) in views.iter().enumerate() {
        let (at, size) = (v.frame().origin, v.frame().size);
        assert!(at.x >= 0.0 && at.y >= 0.0, "{n}");
        assert!(
            at.x + size.width <= room.width && at.y + size.height <= room.height,
            "{n}"
        );
        for o in &views[n + 1..] {
            let (b, s) = (o.frame().origin, o.frame().size);
            let apart = at.x + size.width <= b.x
                || b.x + s.width <= at.x
                || at.y + size.height <= b.y
                || b.y + s.height <= at.y;
            assert!(apart, "{v:?} and {o:?}");
        }
    }
    for l in w.all::<NSTextField>().iter().filter(|f| !f.isEditable()) {
        let (needs, has) = (l.intrinsicContentSize().width, l.frame().size.width);
        assert!(needs <= has + 0.5, "{} needs {needs}", l.stringValue());
    }

    unsafe { w.button("One way to set it up").performClick(None) };
    let page = "https://github.com/devergehq/millryte/blob/main/docs/custom-hosts.md";
    assert_eq!(OPENED.with(|o| o.take()), [page]);
}

fn it_is_used_with_the_keyboard_alone(home: &Path) {
    let w = Window::new(home, Some(r#"{"hosts":{"floor":"floor.example.test"}}"#));
    assert_eq!(w.typed(), ["", "", "floor.example.test", ""]);
    // The cursor starts in the first field, and Tab goes on to the next.
    let first = w.w().initialFirstResponder().unwrap();
    assert!(std::ptr::eq(&*first, &**w.fields()[0] as &NSView));
    w.go_to(0);
    for next in 1..4 {
        w.tab(sel!(insertTab:));
        assert_eq!(w.at(), Some(next));
    }

    w.types("Floor.example.test");
    // Not yet: whoever types is not interrupted.
    assert_eq!(w.below(3), OWN[3]);
    assert!(w.button("Save").isEnabled());
    w.tab(sel!(insertBacktab:));
    assert_eq!(w.below(3), "Floor already has this name");
    assert!(!w.button("Save").isEnabled());
    w.key("\r");
    assert!(w.open(), "Return does nothing now");
    assert_eq!(w.tools.hosts().hosts.len(), 1, "nothing is saved");

    // It stays while the name is no better, and goes away as soon as it is.
    w.go_to(3);
    w.types("rules_");
    assert!(w.below(3).starts_with("Use only letters"));
    w.types("rules.example.test");
    assert_eq!(w.below(3), OWN[3]);
    assert!(w.button("Save").isEnabled());
    assert!(w.key("\r"));
    assert!(!w.open());
    let saved = w.tools.hosts().hosts;
    assert_eq!(saved["floor"], "floor.example.test");
    assert_eq!(saved["rulebook"], "rules.example.test");

    let w = Window::new(home, None);
    w.go_to(0);
    w.types("desk.example.test");
    assert!(w.key("\u{1b}"));
    assert!(!w.open());
    assert_eq!(w.tools.hosts().hosts, saved, "Esc saves nothing");

    let edit = settings::keys(w.mtm).itemAtIndex(0).unwrap().submenu();
    let edit = edit.unwrap();
    let keys: Vec<_> = (0..edit.numberOfItems())
        .map(|n| edit.itemAtIndex(n).unwrap().keyEquivalent().to_string())
        .collect();
    assert_eq!(keys, ["z", "Z", "x", "c", "v", "a", "w"]);
}

fn a_name_written_into_the_file_while_the_app_runs_is_kept(home: &Path) {
    let w = Window::new(home, Some(r#"{"hosts":{"floor":"floor.example.test"}}"#));
    let text = r#"{"hosts":{"floor":"floor.example.test","rulebook":"rules.example.test"}}"#;
    std::fs::write(hosts::file(home), text).unwrap();
    let w = Window {
        made: settings::made(w.tools.clone(), w.mtm),
        ..w
    };
    assert_eq!(
        w.typed(),
        ["", "", "floor.example.test", "rules.example.test"]
    );
    w.go_to(0);
    w.types("desk.example.test");
    assert!(w.key("\r"));
    let saved = w.tools.hosts_in_file().hosts;
    assert_eq!(saved.len(), 3, "{saved:?}");
    assert_eq!(w.tools.hosts().hosts, saved);
}

fn it_says_why_nothing_was_saved_and_stays(home: &Path) {
    let w = Window::new(home, None);
    w.go_to(0);
    w.types("desk.example.test");
    let in_the_way = home.join("settings.json.new");
    std::fs::create_dir(&in_the_way).unwrap();
    w.key("\r");
    let last = w.says().pop().unwrap();
    assert!(last.starts_with("Not saved: ") && w.open(), "{last}");
    std::fs::remove_dir(&in_the_way).unwrap();
    w.key("\r");
    assert!(!w.open());
}

fn it_says_what_in_the_file_cannot_be_used(home: &Path) {
    let last = Window::new(home, Some("what")).says().pop().unwrap();
    assert!(
        last.starts_with("The saved names cannot be used: "),
        "{last}"
    );

    // Only one name is wrong: it stands in its field, with the reason below.
    let text = r#"{"hosts":{"floor":"floor.example.test","rulebook":"a_b"}}"#;
    let w = Window::new(home, Some(text));
    assert_eq!(w.typed(), ["", "", "floor.example.test", "a_b"]);
    assert!(w.below(3).starts_with("Use only letters"));
    assert_eq!(w.below(2), OWN[2]);
    assert_eq!(w.says().pop().unwrap(), RESTARTS);
    assert!(!w.button("Save").isEnabled());
}

fn main() {
    // Asked for the tests that are left out otherwise. There are none.
    if std::env::args().any(|a| a == "--ignored" || a == "--list") {
        return;
    }
    let run = |name: &str, test: fn(&Path)| {
        let home = tempfile::tempdir().unwrap();
        test(home.path());
        println!("test {name} ... ok");
    };
    run("it_says_what_was_agreed", it_says_what_was_agreed);
    run(
        "it_is_used_with_the_keyboard_alone",
        it_is_used_with_the_keyboard_alone,
    );
    run(
        "it_says_why_nothing_was_saved_and_stays",
        it_says_why_nothing_was_saved_and_stays,
    );
    run(
        "it_says_what_in_the_file_cannot_be_used",
        it_says_what_in_the_file_cannot_be_used,
    );
    run(
        "a_name_written_into_the_file_while_the_app_runs_is_kept",
        a_name_written_into_the_file_while_the_app_runs_is_kept,
    );
    // As Rust says it, for scripts/test.sh.
    println!("test result: ok. 5 passed; 0 failed");
}
