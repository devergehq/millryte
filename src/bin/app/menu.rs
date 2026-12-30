//! Shows `layout::menu` in the menu bar and does what is clicked.

use crate::ask as window;
use crate::icon;
use crate::layout::{self, Action, Entry, Mark, Question, Step};
use crate::macs::Click;
use crate::notify;
use crate::settings;
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained, DispatchTime};
use millryte::config::Config;
use millryte::link::{words, Answered, Link};
use millryte::links::Links;
use millryte::supervisor::{Act, Supervisor};
use millryte::update::helper::{Answer, Told};
use millryte::update::offers::{Found, Offers};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSApplication, NSApplicationActivationPolicy,
    NSApplicationDelegate, NSApplicationTerminateReply, NSCellImagePosition, NSColor, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSImage, NSImageSymbolConfiguration,
    NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSBundle, NSMutableAttributedString, NSObject, NSObjectProtocol, NSRange, NSRunLoop,
    NSRunLoopCommonModes, NSString, NSTimer, NSURL,
};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

struct Inside {
    tools: Arc<Supervisor>,
    /// Where a test copy writes its news, which shows none.
    writes_news: Option<PathBuf>,
    /// Not in an app that does not update itself.
    offers: Option<Arc<Offers>>,
    /// How many times the menu has asked about tools that do not work.
    asked: Cell<u32>,
    /// Seconds since macOS was last asked whether notifications are allowed by now.
    since: Cell<u32>,
    links: Links,
    item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    shown: RefCell<Vec<Entry>>,
    /// What the icon says now: its description and the word beside it.
    icon: RefCell<(String, &'static str)>,
    /// What a click on an item does. The item's tag is `first` and its place in this list.
    actions: RefCell<Vec<Action>>,
    /// Higher for each new list, so that no tag is used twice: a click made for an older list finds nothing.
    first: Cell<isize>,
    /// Tools to open once they run, and until when that is still wanted.
    waiting: RefCell<Vec<layout::Waiting>>,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MillryteMenu"]
    #[ivars = Inside]
    struct Menu;

    unsafe impl NSObjectProtocol for Menu {}

    unsafe impl NSApplicationDelegate for Menu {
        /// macOS asks this at logout, and when another program tells the app to quit. AppKit would end the app
        /// at once, with its tools still running.
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _app: &NSApplication) -> NSApplicationTerminateReply {
            quit(self.ivars().tools.clone());
            NSApplicationTerminateReply::TerminateLater
        }
    }

    impl Menu {
        #[unsafe(method(clicked:))]
        fn clicked(&self, sender: &NSMenuItem) {
            let i = self.ivars();
            let place = usize::try_from(sender.tag() - i.first.get()).ok();
            let a = place.and_then(|n| i.actions.borrow().get(n).cloned());
            match a {
                Some(Action::OpenWhenUp { tool, start }) => {
                    let until = Instant::now() + Duration::from_secs(60);
                    layout::wait_for(&mut i.waiting.borrow_mut(), &tool, until);
                    if start {
                        act(Action::Tool(Act::Start, tool), i);
                    }
                }
                Some(a) => act(a, i),
                None => {}
            }
        }
    }
);

/// Privacy & Security, App Management.
const ALLOW: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_AppBundles";

/// Privacy & Security, Local Network.
const LOCAL_NETWORK: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork";

/// Notifications, at this app.
const NOTIFICATIONS: &str = "x-apple.systempreferences:com.apple.Notifications-Settings.extension";

/// Through macOS and not the `open` command, whose arguments other programs can read. From any thread.
pub fn open_in_browser(address: &str) {
    let address = address.to_string();
    DispatchQueue::main().exec_async(move || {
        if let Some(u) = NSURL::URLWithString(&NSString::from_str(&address)) {
            NSWorkspace::sharedWorkspace().openURL(&u);
        }
    });
}

/// Stop the tools, and then end. The menu stays alive meanwhile.
fn quit(tools: Arc<Supervisor>) {
    std::thread::spawn(move || {
        tools.quit();
        // 0: macOS leaves the app down until the next login, or until it is opened.
        std::process::exit(0);
    });
}

thread_local! {
    /// On the main thread, for `open`.
    static MENU: RefCell<Option<Retained<Menu>>> = const { RefCell::new(None) };
}

/// After a click on a notification macOS brings this app to the front, and that closes a menu that is open already. So the menu
/// waits for it.
pub fn open_in_front() {
    look(InFront::default());
}

fn look(mut so_far: InFront) {
    let mtm = MainThreadMarker::new().expect("main thread");
    let front = NSApplication::sharedApplication(mtm).isActive();
    if so_far.may_open(front) {
        return open();
    }
    let next = DispatchTime::try_from(LOOK).unwrap_or(DispatchTime::NOW);
    let _ = DispatchQueue::main().after(next, move || look(so_far));
}

const LOOK: Duration = Duration::from_millis(50);

/// What was seen while the menu waits.
#[derive(Clone, Copy, Default)]
struct InFront {
    looks: u32,
    in_front: u32,
}

impl InFront {
    /// In front for two looks, or macOS is not going to do it: after two seconds it opens anyway.
    fn may_open(&mut self, front: bool) -> bool {
        self.looks += 1;
        self.in_front = if front { self.in_front + 1 } else { 0 };
        self.in_front >= 2 || LOOK * (self.looks - 1) >= Duration::from_secs(2)
    }
}

/// As a click on the icon. On the main thread, which it keeps until the menu is closed.
fn open() {
    let menu = MENU.with(|m| m.borrow().clone());
    if let (Some(menu), Some(mtm)) = (menu, MainThreadMarker::new()) {
        if let Some(b) = menu.ivars().item.button(mtm) {
            unsafe { b.performClick(None) };
        }
    }
}

/// Two buttons. Return means no.
fn ask(q: &Question, mtm: MainThreadMarker) -> bool {
    let a = question(q, mtm);
    // The app has no window, and another app is in front.
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    a.runModal() == NSAlertSecondButtonReturn
}

/// Not on the screen yet.
pub fn question(q: &Question, mtm: MainThreadMarker) -> Retained<NSAlert> {
    let text = NSString::from_str;
    let a = NSAlert::new(mtm);
    a.setMessageText(&text(&q.title));
    a.setInformativeText(&text(&q.text));
    for (title, key) in q.buttons() {
        a.addButtonWithTitle(&text(title))
            .setKeyEquivalent(&text(key));
    }
    a
}

/// The helper looks for it. If it does not ask any more, the menu says by now how it went on.
fn answer(tools: &Supervisor, told: &Told, a: Answer) -> bool {
    let done = tools.answer(told, a);
    if let Err(e) = &done {
        millryte::tell!("millryte: the answer to an update was not written: {e}");
    }
    done.is_ok()
}

fn show(files: &[PathBuf]) {
    let all: Vec<_> = files
        .iter()
        .filter_map(|p| Some(NSURL::fileURLWithPath(&NSString::from_str(p.to_str()?))))
        .collect();
    if !all.is_empty() {
        let all = NSArray::from_retained_slice(&all);
        NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&all);
    }
}

fn open_file(file: &str) {
    let u = NSURL::fileURLWithPath(&NSString::from_str(file));
    NSWorkspace::sharedWorkspace().openURL(&u);
}

/// Looks for a new version, and shows what came of it. `again`: a version that did not work here, which the user wants to try
/// once more.
fn check(tools: Arc<Supervisor>, offers: Arc<Offers>, again: Option<String>) {
    std::thread::spawn(move || {
        let found = offers.check(again.as_deref());
        DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().expect("main thread");
            if !window::wants(&found, mtm) {
                return;
            }
            match found {
                Found::Ready(v) => {
                    let now = tools.status();
                    // What the menu asks before the same click.
                    let agreed = now.offer.as_ref().map_or(vec![], |o| o.ask.clone());
                    if layout::although(&now).is_none_or(|q| ask(&q, mtm)) {
                        offers.install(&v, agreed);
                    }
                }
                Found::WentBack(v, _) => check(tools, offers, Some(v)),
                _ => check(tools, offers, again),
            }
        });
    });
}

/// What the user hears about a click on another Mac's entry.
#[derive(Debug, PartialEq)]
enum After {
    Nothing,
    Note(String, String),
    /// For the name of the Mac again: what was typed, and why it was not taken.
    AskAgain(String, String),
}

/// Asks where a click needs it. What the click then does runs beside the menu, one after the other: it may have to wait for the disk.
fn about_macs(c: Click, wrong: Option<String>, tools: Arc<Supervisor>, mtm: MainThreadMarker) {
    static ONE_BY_ONE: OnceLock<DispatchRetained<DispatchQueue>> = OnceLock::new();
    if c.asks().is_some_and(|q| !ask(q, mtm)) {
        return;
    }
    let c = match c {
        Click::Join(host) => match window::name_of_mac(&host, wrong.as_deref(), mtm) {
            Some(name) => Click::Join(name),
            None => return,
        },
        Click::AllowNetwork => return open_in_browser(LOCAL_NETWORK),
        c => c,
    };
    let queue = ONE_BY_ONE.get_or_init(|| DispatchQueue::new("macs", DispatchQueueAttr::SERIAL));
    queue.exec_async(move || {
        let after = tools.link().map_or_else(
            || {
                let more =
                    "Millryte is still checking a new version. Try again when it is finished.";
                After::Note("Not now.".into(), more.into())
            },
            |l| carry_out(c, l),
        );
        if after == After::Nothing {
            return;
        }
        DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().expect("main thread");
            match after {
                After::Nothing => {}
                After::Note(says, more) => window::note(&says, &more, mtm),
                After::AskAgain(typed, why) => {
                    about_macs(Click::Join(typed), Some(why), tools, mtm)
                }
            }
        });
    });
}

fn carry_out(c: Click, link: &Link) -> After {
    // On this Mac, or on the one with the records.
    let joins = matches!(c, Click::Same(..) | Click::NotSame(_) | Click::StopJoining);
    let answered = match c {
        Click::Approve(ticket, _) => link.answer(ticket, true),
        Click::Refuse(ticket) => link.answer(ticket, false),
        Click::Same(number, _) => link.same_number(&number, true),
        Click::NotSame(number) => link.same_number(&number, false),
        Click::StopJoining => link.stop_joining(),
        Click::Join(name) => {
            return match link.join(&name) {
                Ok(()) => After::Nothing,
                Err(e) => After::AskAgain(name, e),
            }
        }
        Click::Leave(_) => {
            return match link.leave() {
                Ok(()) => After::Nothing,
                Err(e) => After::Note("This Mac could not leave.".into(), e),
            }
        }
        Click::LetJoin => {
            link.let_join();
            return After::Nothing;
        }
        Click::StopLetting => {
            link.stop_letting();
            return After::Nothing;
        }
        Click::Remove(id, _) => {
            link.remove(&id);
            return After::Nothing;
        }
        Click::LetSignOff(e, _) => {
            return switched(link.set_sign_off(&e.id, e.approval, true), &e.name)
        }
        Click::StopSignOff(e) => {
            return switched(link.set_sign_off(&e.id, e.approval, false), &e.name)
        }
        Click::Seen => {
            link.seen();
            return After::Nothing;
        }
        Click::AllowNetwork => return After::Nothing,
    };
    match answered {
        Answered::InTime => After::Nothing,
        Answered::Over => After::Note("Too late.".into(), words::GONE.into()),
        Answered::Already(name) => {
            let (says, more) = if joins {
                words::joined_already(&name)
            } else {
                words::approved_already(&name)
            };
            After::Note(says, more)
        }
    }
}

/// Whether the entry that was clicked was still there.
fn switched(done: bool, name: &str) -> After {
    match done {
        true => After::Nothing,
        false => After::Note("Too late.".into(), words::sign_off_too_late(name)),
    }
}

fn act(a: Action, i: &Inside) {
    let tools = i.tools.clone();
    match a {
        Action::Open(tool) => i.links.open(&tool),
        Action::Log(file) => {
            open_file(&file);
        }
        Action::Settings => {
            // As for `Decide`.
            DispatchQueue::main().exec_async(move || {
                settings::open(tools, MainThreadMarker::new().expect("main thread"));
            });
        }
        Action::Macs(c) => {
            // As for `Decide`.
            DispatchQueue::main().exec_async(move || {
                about_macs(
                    c,
                    None,
                    tools,
                    MainThreadMarker::new().expect("main thread"),
                );
            });
        }
        Action::Licences => {
            if let Ok(b) = Config::bundle() {
                open_file(&b.join("Contents/Resources/Licences.html").to_string_lossy());
            }
        }
        // Kept by `clicked`, which has the list.
        Action::OpenWhenUp { .. } => {}
        // The rest waits for a tool, which the menu must not.
        Action::Tool(a, tool) => {
            std::thread::spawn(move || tools.act(&tool, a));
        }
        Action::RestartAll => {
            std::thread::spawn(move || tools.restart_all());
        }
        Action::Decide(told, a, q) => {
            // Not while the menu is still closing, and `clicked` must have ended: the timer goes on while the question is open.
            DispatchQueue::main().exec_async(move || {
                let mtm = MainThreadMarker::new().expect("main thread");
                if ask(&q, mtm) {
                    answer(&tools, &told, a);
                }
            });
        }
        Action::PutBackByHand(told) => {
            // Written first: the helper then leaves the app down.
            if answer(&tools, &told, Answer::ByHand) {
                show(told.other.as_slice());
                quit(tools);
            }
        }
        Action::Install(version, agreed, question) => {
            let Some(offers) = i.offers.clone() else {
                return;
            };
            // As for `Decide`.
            DispatchQueue::main().exec_async(move || {
                let mtm = MainThreadMarker::new().expect("main thread");
                if question.is_none_or(|q| ask(&q, mtm)) {
                    offers.install(&version, agreed);
                }
            });
        }
        Action::Check => {
            if let Some(offers) = i.offers.clone() {
                check(tools, offers, None);
            }
        }
        Action::Show(files) => show(&files),
        Action::AllowInSettings => open_in_browser(ALLOW),
        Action::Notifications => {
            let id = NSBundle::mainBundle().bundleIdentifier();
            let id = id.map_or(String::new(), |id| format!("?id={id}"));
            open_in_browser(&format!("{NOTIFICATIONS}{id}"));
        }
        Action::LoginItems => unsafe {
            objc2_service_management::SMAppService::openSystemSettingsLoginItems();
        },
        Action::Quit => quit(tools),
    }
}

impl Menu {
    fn new(
        tools: Arc<Supervisor>,
        offers: Option<Arc<Offers>>,
        links: Links,
        writes_news: Option<PathBuf>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let menu = NSMenu::new(mtm);
        // Otherwise AppKit decides what is grey.
        menu.setAutoenablesItems(false);
        item.setMenu(Some(&menu));
        let inside = Inside {
            tools,
            writes_news,
            offers,
            asked: Cell::new(0),
            since: Cell::new(0),
            links,
            item,
            menu,
            shown: RefCell::default(),
            icon: RefCell::default(),
            actions: RefCell::default(),
            first: Cell::new(0),
            waiting: RefCell::default(),
        };
        let this = Self::alloc(mtm).set_ivars(inside);
        unsafe { msg_send![super(this), init] }
    }

    fn refresh(&self, mtm: MainThreadMarker) {
        let i = self.ivars();
        let now = i.tools.status();
        for tool in layout::ready(&mut i.waiting.borrow_mut(), &now) {
            i.links.open(&tool);
        }
        // The trial has just found it out, after a click. So this is no window out of nowhere.
        if let Some(o) = now.offer.as_ref().filter(|o| o.asked > i.asked.get()) {
            i.asked.set(o.asked);
            if let Some(q) = layout::although(&now) {
                act(
                    Action::Install(o.version.clone(), o.ask.clone(), Some(q)),
                    i,
                );
            }
        }
        if let Some(n) = i.tools.news() {
            match &i.writes_news {
                Some(home) => {
                    n.write_down(home);
                    i.tools.told(&n);
                }
                None => notify::show(n, i.tools.clone()),
            }
        }
        if now.notifications_off && i.writes_news.is_none() {
            // Not each second, because that can go on for a day.
            i.since.set((i.since.get() + 1) % 5);
            if i.since.get() == 0 {
                notify::again(i.tools.clone());
            }
        }
        let icon = (layout::says(&now), layout::beside_icon(&now));
        if *i.icon.borrow() != icon {
            if let Some(b) = i.item.button(mtm) {
                let says = NSString::from_str(&icon.0);
                let image = icon::image(now.needs_attention());
                image.setAccessibilityDescription(Some(&says));
                b.setImage(Some(&image));
                b.setToolTip(Some(&says));
                b.setTitle(&NSString::from_str(icon.1));
                b.setImagePosition(if icon.1.is_empty() {
                    NSCellImagePosition::ImageOnly
                } else {
                    NSCellImagePosition::ImageLeading
                });
            }
            i.icon.replace(icon);
        }
        let want = layout::menu(&now);
        if *i.shown.borrow() != want {
            let mut actions = Vec::new();
            let used = i.actions.borrow().len() as isize;
            i.first.set(i.first.get() + used);
            self.show(&i.menu, &i.shown.borrow(), &want, &mut actions, mtm);
            i.actions.replace(actions);
            i.shown.replace(want);
        }
    }

    /// Make a menu that shows `old` show `want`. What stays is changed in place, so that an open menu stays open and still.
    fn show(
        &self,
        m: &NSMenu,
        old: &[Entry],
        want: &[Entry],
        actions: &mut Vec<Action>,
        mtm: MainThreadMarker,
    ) {
        // Which old entry each item stands for.
        let mut stand: Vec<Option<&Entry>> = old.iter().map(Some).collect();
        for step in layout::steps(old, want) {
            match step {
                Step::Remove(n) => {
                    if let Some(it) = m.itemAtIndex(n as isize) {
                        let_go(&it);
                    }
                    m.removeItemAtIndex(n as isize);
                    stand.remove(n);
                }
                Step::Insert(n) => {
                    let new = if want[n].label.is_empty() {
                        NSMenuItem::separatorItem(mtm)
                    } else {
                        NSMenuItem::new(mtm)
                    };
                    m.insertItem_atIndex(&new, n as isize);
                    stand.insert(n, None);
                }
            }
        }
        for (n, (e, was)) in want.iter().zip(stand).enumerate() {
            if e.label.is_empty() {
                continue;
            }
            let Some(it) = m.itemAtIndex(n as isize) else {
                continue;
            };
            words(&it, &e.label, &e.below);
            it.setImage(e.mark.and_then(symbol).as_deref());
            it.setKeyEquivalent(&NSString::from_str(e.key));
            it.setEnabled(e.action.is_some() || !e.children.is_empty());
            match &e.action {
                Some(a) => unsafe {
                    it.setTag(self.ivars().first.get() + actions.len() as isize);
                    actions.push(a.clone());
                    let me: &AnyObject = self;
                    it.setTarget(Some(me));
                    it.setAction(Some(sel!(clicked:)));
                },
                None => unsafe { it.setAction(None) },
            }
            if e.children.is_empty() {
                let_go_below(&it);
                it.setSubmenu(None);
            } else {
                let sub = it.submenu().unwrap_or_else(|| {
                    let s = NSMenu::new(mtm);
                    s.setAutoenablesItems(false);
                    it.setSubmenu(Some(&s));
                    s
                });
                let was = was.map_or(&[][..], |w| &w.children);
                self.show(&sub, was, &e.children, actions, mtm);
            }
        }
    }
}

/// Before an item goes. A click that still arrives from it does nothing.
fn let_go(it: &NSMenuItem) {
    let_go_below(it);
    // SAFETY: without an action, nothing is called.
    unsafe { it.setAction(None) };
}

/// Before an item loses its submenu. If that may be open, it would stay on the screen, and nothing would change its old text any more.
/// macOS then closes the whole menu.
fn let_go_below(it: &NSMenuItem) {
    let Some(sub) = it.submenu() else {
        return;
    };
    if it.isHighlighted() {
        sub.cancelTracking();
    }
    for n in 0..sub.numberOfItems() {
        if let Some(i) = sub.itemAtIndex(n) {
            let_go(&i);
        }
    }
}

/// What an item says, with smaller text below it. Not as the item's subtitle: from about 55 letters, macOS makes room for a second
/// line of that and leaves it empty.
fn words(it: &NSMenuItem, label: &str, below: &str) {
    if below.is_empty() {
        it.setAttributedTitle(None);
        it.setTitle(&NSString::from_str(label));
        return;
    }
    let all = NSMutableAttributedString::new();
    let add = |text: &str, size, colour: Option<&NSColor>| {
        let part = NSMutableAttributedString::from_nsstring(&NSString::from_str(text));
        let whole = NSRange::new(0, part.length());
        // SAFETY: a font and a colour are what these two names stand for.
        unsafe {
            part.addAttribute_value_range(
                NSFontAttributeName,
                &NSFont::menuFontOfSize(size),
                whole,
            );
            if let Some(c) = colour {
                part.addAttribute_value_range(NSForegroundColorAttributeName, c, whole);
            }
        }
        all.appendAttributedString(&part);
    };
    // 0 is the menu's own size. macOS draws a switched-off item grey, whatever the colour here.
    add(label, 0.0, None);
    add(
        &format!("\n{below}"),
        NSFont::smallSystemFontSize(),
        Some(&NSColor::secondaryLabelColor()),
    );
    it.setAttributedTitle(Some(&all));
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

/// Does not return. With `writes_news`, news go to a file in this folder, and macOS is never asked about notifications.
pub fn run(
    tools: Arc<Supervisor>,
    offers: Option<Arc<Offers>>,
    links: Links,
    writes_news: Option<PathBuf>,
) -> ! {
    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    if writes_news.is_none() {
        notify::listen();
    }
    let menu = Menu::new(tools, offers, links, writes_news, mtm);
    MENU.with(|m| m.replace(Some(menu.clone())));
    app.setDelegate(Some(ProtocolObject::from_ref(&*menu)));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_waits_until_the_app_is_in_front_because_that_would_close_it() {
        let opens = |front: &dyn Fn(u32) -> bool| {
            let mut f = InFront::default();
            (0..100).find(|n| f.may_open(front(*n))).unwrap()
        };
        assert_eq!(opens(&|_| true), 1, "it was in front before the click");
        assert_eq!(opens(&|n| n >= 5), 6, "macOS takes a moment");
        assert_eq!(
            opens(&|n| n == 2 || n >= 5),
            6,
            "it was in front and is not any more"
        );
        assert_eq!(
            LOOK * opens(&|_| false),
            Duration::from_secs(2),
            "macOS does not do it"
        );
    }

    #[test]
    fn a_long_text_below_an_entry_leaves_no_empty_line_and_none_of_it_stays() {
        // SAFETY: the menu is never shown, and only this thread knows it.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let (m, it) = (NSMenu::new(mtm), NSMenuItem::new(mtm));
        m.addItem(&it);
        let height = |below: &str| {
            words(&it, "Floor", below);
            m.size().height
        };
        let alone = height("");
        let short = height("Running");
        assert!(short > alone);
        let long = "Would not start: this store is version 10, and I read up to 9. No…";
        assert_eq!(height(long), short);
        assert_eq!(it.title().to_string(), format!("Floor\n{long}"));
        assert_eq!(height(""), alone);
        assert_eq!(it.title().to_string(), "Floor");
    }

    #[test]
    fn a_click_that_comes_late_says_so_and_a_name_that_is_wrong_is_asked_for_again() {
        use millryte::link::{Pace, With};
        let dir = tempfile::tempdir().unwrap();
        let link = Link::start(With {
            moving: None,
            own: None,
            home: dir.path().into(),
            real: false,
            port: 0,
            pace: Pace::default(),
            near: |_| false,
            name: Box::new(|| "Mac".into()),
            tools: Box::new(Default::default),
            calls: None,
            still: Box::new(|write| {
                write();
                Ok(())
            }),
        });
        let q = || crate::macs::to_approve("Laptop", "338 963", false);
        let late = After::Note("Too late.".into(), words::GONE.into());
        for c in [
            Click::Approve(7, q()),
            Click::Refuse(7),
            Click::Same("338 963".into(), q()),
            Click::NotSame("338 963".into()),
        ] {
            assert_eq!(carry_out(c.clone(), &link), late, "{c:?}");
        }
        let gone = || crate::macs::Entered {
            id: "a".repeat(64),
            approval: 1,
            name: "Laptop".into(),
        };
        let says = "Laptop has left or joined again since you clicked. Nothing was changed.";
        let late = After::Note("Too late.".into(), says.into());
        for c in [Click::LetSignOff(gone(), q()), Click::StopSignOff(gone())] {
            assert_eq!(carry_out(c.clone(), &link), late, "{c:?}");
        }
        let again = carry_out(Click::Join("my mac".into()), &link);
        assert!(matches!(again, After::AskAgain(n, _) if n == "my mac"));
        assert_eq!(carry_out(Click::Seen, &link), After::Nothing);
    }

    /// The menu or its question was open when the Mac left and joined again. What was on the screen then is for the entry before.
    #[test]
    fn a_click_from_before_gives_no_right_to_a_mac_that_has_joined_again() {
        use millryte::link::{Joining, LinkStatus, Pace, With};
        use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
        let start = |name: &'static str, port: u16| {
            let dir = tempfile::tempdir().unwrap();
            let link = Link::start(With {
                moving: None,
                own: None,
                home: dir.path().into(),
                real: false,
                port,
                pace: Pace::default(),
                near: |a| a.is_loopback(),
                name: Box::new(move || name.into()),
                tools: Box::new(Default::default),
                calls: None,
                still: Box::new(|write| {
                    write();
                    Ok(())
                }),
            });
            (link, dir)
        };
        fn until<T>(what: &str, l: &Link, f: impl Fn(&LinkStatus) -> Option<T>) -> T {
            let end = Instant::now() + Duration::from_secs(45);
            loop {
                let now = l.status().unwrap_or_default();
                if let Some(t) = f(&now) {
                    return t;
                }
                assert!(Instant::now() < end, "{what}: {now:#?}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        // Below those that the other test programs take, and that macOS gives to a connection.
        let from = 9000 + (std::process::id() % 900) as u16;
        // The link takes both. A program that listens on this one address only would get what is meant for the test.
        let is_free = |p: &u16| {
            UdpSocket::bind((Ipv4Addr::UNSPECIFIED, *p)).is_ok()
                && TcpListener::bind((Ipv4Addr::UNSPECIFIED, *p)).is_ok()
                && TcpStream::connect((Ipv4Addr::LOCALHOST, *p)).is_err()
        };
        let port = (from..from + 50).find(is_free).expect("a port");
        let ((hub, _a), (mac, _b)) = (start("Studio", port), start("Laptop", port));
        let joins = || {
            assert_eq!(carry_out(Click::LetJoin, &hub), After::Nothing);
            mac.join(&format!("localhost:{port}")).unwrap();
            let ticket = until("no question", &hub, |s| Some(s.asking.first()?.ticket));
            let number = until("no number", &mac, |s| match &s.joining {
                Some(Joining::Compare { number, .. }) => Some(number.clone()),
                _ => None,
            });
            hub.answer(ticket, true);
            mac.same_number(&number, true);
            until("not on the list", &hub, |s| {
                s.macs.first().filter(|m| m.connected).map(|_| ())
            });
            until("not joined", &mac, |s| s.joined.as_ref().map(|_| ()));
        };
        // What the menu offers now.
        let switch = || {
            fn all(e: &Entry) -> Vec<Click> {
                let own = match &e.action {
                    Some(Action::Macs(c @ (Click::LetSignOff(..) | Click::StopSignOff(_)))) => {
                        Some(c.clone())
                    }
                    _ => None,
                };
                let below = e.children.iter().flat_map(all);
                own.into_iter().chain(below).collect()
            }
            let found = all(&crate::macs::entries(hub.status().as_ref()).unwrap());
            assert_eq!(found.len(), 1);
            found[0].clone()
        };
        let may = || hub.status().unwrap().macs[0].sign_off;

        joins();
        let on = switch();
        assert!(matches!(on, Click::LetSignOff(..)) && !may());
        assert_eq!(carry_out(on.clone(), &hub), After::Nothing);
        assert!(may());
        let off = switch();
        assert!(matches!(off, Click::StopSignOff(_)));
        assert_eq!(carry_out(off.clone(), &hub), After::Nothing);
        assert!(!may());
        assert_eq!(switch(), on);

        mac.leave().unwrap();
        until("still there", &hub, |s| s.macs.is_empty().then_some(()));
        let late = After::Note("Too late.".into(), words::sign_off_too_late("Laptop"));
        assert_eq!(carry_out(on.clone(), &hub), late, "it has left");
        until("not left", &mac, |s| {
            (s.joined.is_none() && !s.leaving).then_some(())
        });
        joins();
        assert_eq!(carry_out(on.clone(), &hub), late);
        assert!(!may());
        // The menu offers it anew, and that is another click.
        let again = switch();
        assert_ne!(again, on);
        assert_eq!(carry_out(again, &hub), After::Nothing);
        assert!(may());
        // An old "off" does not count for the new entry either.
        assert_eq!(carry_out(off, &hub), late);
        assert!(may());
        mac.shut_down();
        hub.shut_down();
    }

    /// Not a test: pictures of what the menu holds about other Macs, for a person to look at. Nothing is shown on the screen, so macOS's
    /// own frame, symbols and arrows are missing: a dot stands for a symbol. What opens to the side stands below, further in.
    /// `MILLRYTE_PICTURES=<folder> cargo test --bin millryte-app -- --ignored pictures`
    #[test]
    #[ignore = "makes pictures"]
    fn pictures() {
        use crate::macs;
        use objc2_app_kit::NSTextField;
        // SAFETY: nothing of it is ever shown, and only this thread knows it.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let folder = std::env::var("MILLRYTE_PICTURES").unwrap();
        fn add(all: &[Entry], deep: usize, to: &NSMutableAttributedString) {
            let put = |text: &str, size: f64, colour: &NSColor| {
                let part = NSMutableAttributedString::from_nsstring(&NSString::from_str(text));
                let whole = NSRange::new(0, part.length());
                // SAFETY: a font and a colour are what these two names stand for.
                unsafe {
                    let font = NSFont::menuFontOfSize(size);
                    part.addAttribute_value_range(NSFontAttributeName, &font, whole);
                    part.addAttribute_value_range(NSForegroundColorAttributeName, colour, whole);
                }
                to.appendAttributedString(&part);
            };
            let grey = NSColor::grayColor();
            for e in all {
                let far = "          ".repeat(deep);
                if e.label.is_empty() {
                    put(&format!("{far}————————————\n"), 9.0, &grey);
                    continue;
                }
                let dot = match e.mark {
                    Some(Mark::Good) => NSColor::systemGreenColor(),
                    Some(Mark::Bad) => NSColor::systemOrangeColor(),
                    Some(_) => NSColor::grayColor(),
                    None => NSColor::clearColor(),
                };
                put(&format!("{far} ● "), 13.0, &dot);
                let off = e.action.is_none() && e.children.is_empty();
                let black = NSColor::blackColor();
                put(&e.label, 13.0, if off { &grey } else { &black });
                let more = if e.children.is_empty() {
                    "\n"
                } else {
                    "  ›\n"
                };
                put(more, 13.0, &grey);
                if !e.below.is_empty() {
                    put(&format!("{far}       {}\n", e.below), 11.0, &grey);
                }
                add(&e.children, deep + 1, to);
            }
        }
        for (name, l) in macs::examples() {
            let mut top = Vec::from_iter(macs::entries(l.as_ref()));
            top.extend(l.as_ref().map(macs::first).unwrap_or_default());
            let all = NSMutableAttributedString::new();
            add(&top, 0, &all);
            let t = NSTextField::labelWithString(&NSString::from_str(""), mtm);
            t.setAttributedStringValue(&all);
            t.setDrawsBackground(true);
            t.setBackgroundColor(Some(&NSColor::whiteColor()));
            t.sizeToFit();
            let png = window::png(&t).unwrap();
            std::fs::write(format!("{folder}/menu-{name}.png"), png).unwrap();
        }
    }
}
