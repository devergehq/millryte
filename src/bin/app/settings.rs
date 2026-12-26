//! The Settings window: one more host name for each tool. What a name may be is decided in src/hosts.rs.

use crate::menu;
use millryte::config::Config;
use millryte::hosts::Hosts;
use millryte::status::Notice;
use millryte::supervisor::Supervisor;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSBackingStoreType, NSButton, NSColor,
    NSControlTextEditingDelegate, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
    NSLineBreakMode, NSMenu, NSMenuItem, NSTextAlignment, NSTextField, NSTextFieldDelegate, NSView,
    NSWindow, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{
    NSMutableAttributedString, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRange,
    NSRect, NSSize, NSString,
};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

const HELP: &str = "https://github.com/devergehq/millryte/blob/main/docs/custom-hosts.md";

const WHAT: &str =
    "Each tool always works at its localhost address. Here you can give it one more name.";
/// Broken here and not by macOS, because the link follows the last word.
const HOW: [&str; 2] = [
    "Millryte only tells the tool to accept the name, and opens it with https. How the name",
    "reaches this Mac is up to you.",
];
const ONE_WAY: &str = "One way to set it up";
const RESTARTS: &str = "Saving restarts only the tools you changed.";

const WIDE: f64 = 560.0;
const EDGE: f64 = 24.0;
/// Where the fields begin.
const FIELDS: f64 = 140.0;
/// From one field to the next.
const EACH: f64 = 53.0;

struct Row {
    tool: String,
    address: String,
    field: Retained<NSTextField>,
    /// Below the field: the tool's own address, or why the name is refused.
    note: Retained<NSTextField>,
}

struct Inside {
    tools: Arc<Supervisor>,
    title: String,
    view: Retained<NSView>,
    rows: Vec<Row>,
    foot: Retained<NSTextField>,
    save: Retained<NSButton>,
    cancel: Retained<NSButton>,
    /// The tools whose name is refused, as shown.
    wrong: RefCell<BTreeSet<String>>,
    closed: Cell<bool>,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MillryteSettings"]
    #[ivars = Inside]
    struct Settings;

    unsafe impl NSObjectProtocol for Settings {}

    unsafe impl NSWindowDelegate for Settings {
        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _: &NSNotification) {
            self.ivars().closed.set(true);
        }
    }

    unsafe impl NSControlTextEditingDelegate for Settings {
        #[unsafe(method(controlTextDidChange:))]
        fn changed(&self, n: &NSNotification) {
            self.look(self.row(n));
        }

        #[unsafe(method(controlTextDidEndEditing:))]
        fn left(&self, _: &NSNotification) {
            self.look(None);
        }
    }

    unsafe impl NSTextFieldDelegate for Settings {}

    impl Settings {
        #[unsafe(method(save:))]
        fn save(&self, _: Option<&AnyObject>) {
            if self.saved() {
                if let Some(w) = self.ivars().view.window() {
                    w.close();
                }
            }
        }

        #[unsafe(method(help:))]
        fn help(&self, _: Option<&AnyObject>) {
            menu::open_in_browser(HELP);
        }
    }
);

/// Which refusals to show. Not a new one for the field that somebody is typing in: half a name is often no name.
fn shown(wrong: &Hosts, before: &BTreeSet<String>, typing: Option<&str>) -> BTreeSet<String> {
    let all = wrong.keys().cloned();
    all.filter(|t| typing != Some(t) || before.contains(t))
        .collect()
}

fn text(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

fn say(l: &NSTextField, s: &str, wrong: bool) {
    l.setStringValue(&text(s));
    let colour = if wrong {
        NSColor::systemRedColor()
    } else {
        NSColor::secondaryLabelColor()
    };
    l.setTextColor(Some(&colour));
}

fn label(s: &str, font: &NSFont, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&text(s), mtm);
    l.setFont(Some(font));
    l
}

impl Settings {
    fn new(tools: Arc<Supervisor>, mtm: MainThreadMarker) -> Retained<Self> {
        let status = tools.status();
        // Not what the app has in mind: Save would write that over a name that somebody has put into the file.
        let saved = tools.hosts_in_file();
        let problem = saved.unreadable;
        let first = 82.0;
        let high = first + EACH * status.tools.len() as f64 + 104.0;
        let size = NSRect::new(NSPoint::ZERO, NSSize::new(WIDE, high));
        let view = NSView::initWithFrame(NSView::alloc(mtm), size);
        // `top` is from the upper edge, which AppKit does not count from.
        let put = |v: &NSView, x: f64, top: f64, w: f64, h: f64| {
            v.setFrame(NSRect::new(
                NSPoint::new(x, high - top - h),
                NSSize::new(w, h),
            ));
            view.addSubview(v);
        };
        let normal = NSFont::systemFontOfSize(13.0);
        let small = NSFont::systemFontOfSize(11.0);
        let inner = WIDE - 2.0 * EDGE;
        let title = label("Custom hosts", &NSFont::boldSystemFontOfSize(15.0), mtm);
        put(&title, EDGE - 2.0, 18.0, inner, 20.0);
        put(
            &label(WHAT, &normal, mtm),
            EDGE - 2.0,
            42.0,
            inner + 4.0,
            17.0,
        );

        let mut rows: Vec<Row> = vec![];
        for (n, t) in status.tools.iter().enumerate() {
            let top = first + EACH * n as f64;
            let name = label(&t.title, &normal, mtm);
            name.setAlignment(NSTextAlignment::Right);
            put(&name, EDGE, top + 4.0, FIELDS - EDGE - 10.0, 17.0);
            let own = saved.typed.get(&t.name).map_or("", String::as_str);
            let field = NSTextField::textFieldWithString(&text(own), mtm);
            field.setFont(Some(&normal));
            field.setPlaceholderString(Some(&text("Only localhost")));
            field.setAccessibilityLabel(Some(&text(&format!("Custom host for {}", t.title))));
            if let Some(c) = field.cell() {
                // A long name moves along, and stays on its line.
                c.setScrollable(true);
                c.setLineBreakMode(NSLineBreakMode::ByClipping);
            }
            put(&field, FIELDS, top, WIDE - EDGE - FIELDS, 24.0);
            let note = label("", &small, mtm);
            say(&note, &t.address, false);
            note.setSelectable(true);
            put(
                &note,
                FIELDS - 2.0,
                top + 27.0,
                WIDE - EDGE - FIELDS + 4.0,
                15.0,
            );
            rows.push(Row {
                tool: t.name.clone(),
                address: t.address.clone(),
                field,
                note,
            });
        }

        let below = first + EACH * rows.len() as f64 + 4.0;
        put(
            &label(HOW[0], &normal, mtm),
            EDGE - 2.0,
            below,
            inner + 4.0,
            17.0,
        );
        let last = label(HOW[1], &normal, mtm);
        let long = last.intrinsicContentSize().width;
        put(&last, EDGE - 2.0, below + 18.0, long, 17.0);

        let button = |title: &str, action: Sel, key: &str| {
            let b = unsafe {
                NSButton::buttonWithTitle_target_action(&text(title), None, Some(action), mtm)
            };
            b.setKeyEquivalent(&text(key));
            b
        };
        let link = button(ONE_WAY, sel!(help:), "");
        link.setBordered(false);
        let blue = NSMutableAttributedString::from_nsstring(&text(ONE_WAY));
        let whole = NSRange::new(0, blue.length());
        // SAFETY: a font and a colour are what these two names stand for.
        unsafe {
            blue.addAttribute_value_range(NSFontAttributeName, &normal, whole);
            let colour = NSColor::linkColor();
            blue.addAttribute_value_range(NSForegroundColorAttributeName, &colour, whole);
        }
        link.setAttributedTitle(&blue);
        let link_long = link.intrinsicContentSize().width;
        put(
            &link,
            EDGE - 2.0 + long + 3.0,
            below + 17.0,
            link_long,
            19.0,
        );

        let end = below + 52.0;
        let save = button("Save", sel!(save:), "\r");
        put(&save, WIDE - EDGE - 72.0, end, 72.0, 28.0);
        let cancel = button("Cancel", sel!(performClose:), "\u{1b}");
        put(&cancel, WIDE - EDGE - 72.0 - 84.0, end, 80.0, 28.0);
        let foot = NSTextField::wrappingLabelWithString(&text(""), mtm);
        foot.setFont(Some(&small));
        say(
            &foot,
            problem.as_deref().unwrap_or(RESTARTS),
            problem.is_some(),
        );
        let foot_wide = WIDE - 2.0 * EDGE - 72.0 - 84.0 - 6.0;
        let (foot_top, foot_high) = if problem.is_some() {
            (end - 8.0, 44.0)
        } else {
            (end + 7.0, 15.0)
        };
        put(&foot, EDGE - 2.0, foot_top, foot_wide, foot_high);
        // Tab goes from field to field, and from the last one on to the buttons if macOS is set to that.
        let mut order: Vec<&NSView> = rows.iter().map(|r| &**r.field as &NSView).collect();
        order.extend([&**link as &NSView, &**cancel, &**save]);
        for (n, v) in order.iter().enumerate() {
            unsafe { v.setNextKeyView(Some(order[(n + 1) % order.len()])) };
        }

        let copy = if status.test_copy { ", TEST COPY" } else { "" };
        let this = Self::alloc(mtm).set_ivars(Inside {
            tools,
            title: format!("Millryte Settings{copy}"),
            view,
            rows,
            foot,
            save,
            cancel,
            wrong: RefCell::default(),
            closed: Cell::new(false),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        let i = this.ivars();
        for r in &i.rows {
            unsafe { r.field.setDelegate(Some(ProtocolObject::from_ref(&*this))) };
        }
        unsafe {
            i.save.setTarget(Some(&this));
            link.setTarget(Some(&this));
        }
        // A name in the file can be wrong, too.
        this.look(None);
        this
    }

    fn window(&self, mtm: MainThreadMarker) -> Retained<NSWindow> {
        let i = self.ivars();
        let w = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                i.view.frame(),
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // It is let go of here, and not by AppKit.
        unsafe { w.setReleasedWhenClosed(false) };
        w.setTitle(&text(&i.title));
        w.setContentView(Some(&i.view));
        w.setInitialFirstResponder(i.rows.first().map(|r| &**r.field as &NSView));
        w.setDelegate(Some(ProtocolObject::from_ref(self)));
        unsafe { i.cancel.setTarget(Some(&w)) };
        w
    }

    /// Save what was typed. If not, the window says why.
    fn saved(&self) -> bool {
        self.look(None);
        let i = self.ivars();
        if !i.wrong.borrow().is_empty() {
            return false;
        }
        let done = i.tools.set_hosts(&self.typed());
        if let Err(why) = &done {
            say(&i.foot, why, true);
        }
        done.is_ok()
    }

    fn typed(&self) -> Hosts {
        let rows = self.ivars().rows.iter();
        rows.map(|r| (r.tool.clone(), r.field.stringValue().to_string()))
            .collect()
    }

    /// The tool whose field this is about.
    fn row(&self, n: &NSNotification) -> Option<&str> {
        let from = n.object()?;
        let rows = &self.ivars().rows;
        let is =
            |r: &&Row| std::ptr::eq(Retained::as_ptr(&r.field).cast(), Retained::as_ptr(&from));
        rows.iter().find(is).map(|r| r.tool.as_str())
    }

    fn look(&self, typing: Option<&str>) {
        let i = self.ivars();
        let wrong = i.tools.check_hosts(&self.typed()).err().unwrap_or_default();
        let now = shown(&wrong, &i.wrong.borrow(), typing);
        for r in &i.rows {
            match wrong.get(&r.tool).filter(|_| now.contains(&r.tool)) {
                Some(why) => say(&r.note, why, true),
                None => say(&r.note, &r.address, false),
            }
        }
        i.save.setEnabled(now.is_empty());
        i.wrong.replace(now);
    }
}

/// Cut, copy and paste have no keys in an app without this menu. macOS does not show it, because the app has no menu bar.
pub fn keys(mtm: MainThreadMarker) -> Retained<NSMenu> {
    let edit = NSMenu::new(mtm);
    let add = |title: &str, action: Sel, key: &str| unsafe {
        edit.addItemWithTitle_action_keyEquivalent(&text(title), Some(action), &text(key));
    };
    add("Undo", sel!(undo:), "z");
    add("Redo", sel!(redo:), "Z");
    add("Cut", sel!(cut:), "x");
    add("Copy", sel!(copy:), "c");
    add("Paste", sel!(paste:), "v");
    add("Select All", sel!(selectAll:), "a");
    add("Close", sel!(performClose:), "w");
    let (all, it) = (NSMenu::new(mtm), NSMenuItem::new(mtm));
    it.setSubmenu(Some(&edit));
    all.addItem(&it);
    all
}

/// The window keeps only a weak hold on what is behind it.
#[derive(Clone)]
pub struct Open {
    behind: Retained<Settings>,
    pub window: Retained<NSWindow>,
}

impl Open {
    pub fn closed(&self) -> bool {
        self.behind.ivars().closed.get()
    }
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

/// Not on the screen yet.
pub fn made(tools: Arc<Supervisor>, mtm: MainThreadMarker) -> Open {
    let behind = Settings::new(tools, mtm);
    let window = behind.window(mtm);
    Open { behind, window }
}

/// Show the window, or bring the one that is open to the front with what was typed in it.
pub fn open(tools: Arc<Supervisor>, mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    if app.mainMenu().is_none() {
        app.setMainMenu(Some(&keys(mtm)));
    }
    let there = OPEN.with(|o| o.borrow().clone());
    let it = there.filter(|o| !o.closed()).unwrap_or_else(|| {
        let new = made(tools, mtm);
        new.window.center();
        OPEN.with(|o| o.replace(Some(new.clone())));
        new
    });
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    it.window.makeKeyAndOrderFront(None);
}

/// For looking at the window without showing it: with nothing in it, with names, and with some that are refused. Never the user's own
/// names: `folder` is where the pictures go.
pub fn drawn(folder: &Path, mtm: MainThreadMarker) -> Vec<(&'static str, Retained<NSWindow>)> {
    let Ok(mut config) = Config::built_in() else {
        return vec![];
    };
    config.home = folder.into();
    config.real = true;
    let tools = Arc::new(Supervisor::idle(&config, Notice::default()));
    let good = [
        ("drafting-desk", "desk.example.test"),
        ("floor", "floor.example.test"),
    ];
    let wrong = [
        ("drafting-desk", "desk.example.test"),
        ("review-desk", "http://review.example.test:4800"),
        ("floor", "desk.example.test"),
    ];
    let all: [(_, &[(&str, &str)]); 3] = [
        ("settings", &[]),
        ("settings-names", &good),
        ("settings-refused", &wrong),
    ];
    let window = |typed: &[(&str, &str)]| {
        let s = Settings::new(tools.clone(), mtm);
        for (tool, name) in typed {
            if let Some(r) = s.ivars().rows.iter().find(|r| r.tool == *tool) {
                r.field.setStringValue(&text(name));
            }
        }
        s.look(None);
        s.window(mtm)
    };
    all.map(|(name, typed)| (name, window(typed))).into()
}
