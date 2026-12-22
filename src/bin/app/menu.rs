//! Shows `layout::menu` in the menu bar and does what is clicked.

use crate::icon;
use crate::layout::{self, Action, Entry, Mark};
use block2::RcBlock;
use millryte::supervisor::{Act, Supervisor};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSColor, NSImage, NSImageSymbolConfiguration,
    NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength, NSWorkspace,
};
use objc2_foundation::{
    NSObject, NSObjectProtocol, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer, NSURL,
};
use std::cell::RefCell;
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Inside {
    tools: Arc<Supervisor>,
    item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    shown: RefCell<Vec<Entry>>,
    alert: RefCell<Option<bool>>,
    /// An item's tag is a place in this list.
    actions: RefCell<Vec<Action>>,
    /// Tools to open once they run, and until when that is still wanted.
    waiting: RefCell<Vec<(String, Instant)>>,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MillryteMenu"]
    #[ivars = Inside]
    struct Menu;

    unsafe impl NSObjectProtocol for Menu {}

    impl Menu {
        #[unsafe(method(clicked:))]
        fn clicked(&self, sender: &NSMenuItem) {
            let i = self.ivars();
            let a = i.actions.borrow().get(sender.tag() as usize).cloned();
            match a {
                Some(Action::OpenWhenUp { tool, start }) => {
                    let until = Instant::now() + Duration::from_secs(60);
                    i.waiting.borrow_mut().push((tool.clone(), until));
                    if start {
                        act(Action::Tool(Act::Start, tool), i.tools.clone());
                    }
                }
                Some(a) => act(a, i.tools.clone()),
                None => {}
            }
        }
    }
);

fn open(address: &str) {
    if let Some(u) = NSURL::URLWithString(&NSString::from_str(address)) {
        NSWorkspace::sharedWorkspace().openURL(&u);
    }
}

fn act(a: Action, tools: Arc<Supervisor>) {
    match a {
        // DEV-1649 asks the tool for a sign-in link first.
        Action::Open(address) => open(&address),
        Action::Log(file) => {
            let u = NSURL::fileURLWithPath(&NSString::from_str(&file));
            NSWorkspace::sharedWorkspace().openURL(&u);
        }
        // Kept by `clicked`, which has the list.
        Action::OpenWhenUp { .. } => {}
        // The rest waits for a tool, which the menu must not.
        Action::Tool(a, tool) => {
            std::thread::spawn(move || tools.act(&tool, a));
        }
        Action::RestartAll => {
            std::thread::spawn(move || {
                for t in tools.status().tools {
                    tools.act(&t.name, Act::Restart);
                }
            });
        }
        Action::Quit => {
            std::thread::spawn(move || {
                tools.quit();
                // 0: macOS leaves the app down until the next login, or until it is opened.
                std::process::exit(0);
            });
        }
    }
}

impl Menu {
    fn new(tools: Arc<Supervisor>, mtm: MainThreadMarker) -> Retained<Self> {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let menu = NSMenu::new(mtm);
        // Otherwise AppKit decides what is grey.
        menu.setAutoenablesItems(false);
        item.setMenu(Some(&menu));
        let inside = Inside {
            tools,
            item,
            menu,
            shown: RefCell::default(),
            alert: RefCell::default(),
            actions: RefCell::default(),
            waiting: RefCell::default(),
        };
        let this = Self::alloc(mtm).set_ivars(inside);
        unsafe { msg_send![super(this), init] }
    }

    fn refresh(&self, mtm: MainThreadMarker) {
        let i = self.ivars();
        let now = i.tools.status();
        for address in layout::ready(&mut i.waiting.borrow_mut(), &now) {
            open(&address);
        }
        let alert = now.needs_attention();
        if i.alert.replace(Some(alert)) != Some(alert) {
            if let Some(b) = i.item.button(mtm) {
                b.setImage(Some(&icon::image(alert)));
                b.setToolTip(Some(&NSString::from_str(icon::says(alert))));
            }
        }
        let want = layout::menu(&now);
        if *i.shown.borrow() != want {
            let mut actions = Vec::new();
            self.show(&i.menu, &want, &mut actions, mtm);
            i.actions.replace(actions);
            i.shown.replace(want);
        }
    }

    /// Make a menu show these entries. Items are changed in place, so that an open menu stays open and still.
    fn show(&self, m: &NSMenu, want: &[Entry], actions: &mut Vec<Action>, mtm: MainThreadMarker) {
        for (n, e) in want.iter().enumerate() {
            let n = n as isize;
            let line = e.label.is_empty();
            // Asking for an item that is not there ends the app.
            let old = (n < m.numberOfItems()).then(|| m.itemAtIndex(n)).flatten();
            let old = old.filter(|o| o.isSeparatorItem() == line);
            let it = old.unwrap_or_else(|| {
                let new = if line {
                    NSMenuItem::separatorItem(mtm)
                } else {
                    NSMenuItem::new(mtm)
                };
                m.insertItem_atIndex(&new, n);
                new
            });
            if line {
                continue;
            }
            it.setTitle(&NSString::from_str(&e.label));
            it.setSubtitle(
                (!e.below.is_empty())
                    .then(|| NSString::from_str(&e.below))
                    .as_deref(),
            );
            it.setImage(e.mark.and_then(symbol).as_deref());
            it.setKeyEquivalent(&NSString::from_str(e.key));
            it.setEnabled(e.action.is_some() || !e.children.is_empty());
            match &e.action {
                Some(a) => unsafe {
                    it.setTag(actions.len() as isize);
                    actions.push(a.clone());
                    let me: &AnyObject = self;
                    it.setTarget(Some(me));
                    it.setAction(Some(sel!(clicked:)));
                },
                None => unsafe { it.setAction(None) },
            }
            if e.children.is_empty() {
                it.setSubmenu(None);
            } else {
                let sub = it.submenu().unwrap_or_else(|| {
                    let s = NSMenu::new(mtm);
                    s.setAutoenablesItems(false);
                    it.setSubmenu(Some(&s));
                    s
                });
                self.show(&sub, &e.children, actions, mtm);
            }
        }
        while m.numberOfItems() > want.len() as isize {
            m.removeItemAtIndex(want.len() as isize);
        }
    }
}

fn symbol(m: Mark) -> Option<Retained<NSImage>> {
    let (name, says, colour) = match m {
        Mark::Good => ("checkmark.circle", "running", NSColor::systemGreenColor()),
        Mark::Off => ("stop.circle", "stopped", NSColor::secondaryLabelColor()),
        Mark::Busy => ("ellipsis.circle", "busy", NSColor::secondaryLabelColor()),
        Mark::Bad => (
            "exclamationmark.circle",
            "needs attention",
            NSColor::systemOrangeColor(),
        ),
    };
    let i = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        Some(&NSString::from_str(says)),
    )?;
    i.imageWithSymbolConfiguration(
        &NSImageSymbolConfiguration::configurationWithHierarchicalColor(&colour),
    )
}

/// Does not return.
pub fn run(tools: Arc<Supervisor>) -> ! {
    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let menu = Menu::new(tools, mtm);
    menu.refresh(mtm);
    let each_second = RcBlock::new(move |_: NonNull<NSTimer>| menu.refresh(mtm));
    unsafe {
        let t = NSTimer::timerWithTimeInterval_repeats_block(1.0, true, &each_second);
        // Common modes, or the timer would stop while the menu is open.
        NSRunLoop::currentRunLoop().addTimer_forMode(&t, NSRunLoopCommonModes);
    }
    app.run();
    std::process::exit(0)
}
