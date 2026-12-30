//! What the menu holds, as plain data. To arrange the menu differently, change `menu` here and nothing else:
//! `menu.rs` shows whatever this returns, and does what each entry's `Action` says.

use crate::macs;
use millryte::status::{State, Status, ToolStatus};
use millryte::supervisor::Act;
use millryte::update::helper::{and, Answer, Told};
use millryte::update::offers::{Look, Looking, Offer};
use millryte::update::words::{self, Said};
use std::path::PathBuf;
use std::time::{Instant, SystemTime};

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Open a tool's page, signed in.
    Open(String),
    /// Open a tool as soon as it runs. `start`: ask for that first.
    OpenWhenUp {
        tool: String,
        start: bool,
    },
    /// Open a file.
    Log(String),
    Tool(Act, String),
    RestartAll,
    /// Ask first, and then tell the helper of an update.
    Decide(Box<Told>, Answer, Question),
    /// Quit, so that the user can replace this app in the Finder. Show the previous version there, if there is one.
    PutBackByHand(Box<Told>),
    /// Install the version that waits. The names are the tools that the question named, if there was one.
    Install(String, Vec<String>, Option<Question>),
    /// Look for a new version now, and answer in a window.
    Check,
    /// Show these files in the Finder.
    Show(Vec<PathBuf>),
    /// The page of System Settings where macOS lets an app change other apps.
    AllowInSettings,
    /// The page where the user switches Millryte on.
    LoginItems,
    /// The page where the user allows Millryte's notifications.
    Notifications,
    /// The window with the custom host names.
    Settings,
    /// About other Macs.
    Macs(crate::macs::Click),
    /// The page in the bundle with the licences of everything inside.
    Licences,
    Quit,
}

/// Asked in a window of its own before something that cannot be taken back. Return means no.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub title: String,
    pub text: String,
    pub yes: &'static str,
}

/// The key that a window answers to at once.
pub const RETURN: &str = "\r";

impl Question {
    /// The titles of the two buttons and their keys, no before yes. Return means no: somebody can be typing when the window comes up.
    pub fn buttons(&self) -> [(&'static str, &'static str); 2] {
        [("Not Now", RETURN), (self.yes, "")]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    Good,
    Off,
    Busy,
    Bad,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Entry {
    /// What the entry stands for, if its label can change while it still stands for the same. Otherwise empty. See `steps`.
    pub id: String,
    /// Empty for a line between two groups.
    pub label: String,
    pub below: String,
    pub mark: Option<Mark>,
    /// Without an action or children, the entry is grey.
    pub action: Option<Action>,
    pub children: Vec<Entry>,
    /// With the command key.
    pub key: &'static str,
}

pub fn line() -> Entry {
    Entry::default()
}

pub fn entry(label: &str, action: Option<Action>) -> Entry {
    Entry {
        label: label.into(),
        action,
        ..Entry::default()
    }
}

impl Entry {
    pub fn id(self, id: impl Into<String>) -> Entry {
        let id = id.into();
        Entry { id, ..self }
    }
}

/// What makes one menu into the next, in this order. After that, each entry has its item at its place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Remove(usize),
    /// A new item, before the one that is at this place.
    Insert(usize),
}

/// An item never becomes another entry: the pointer can rest on it, and its submenu can be open. So items are matched by what they stand
/// for, and not by their place. Stop and Start of a tool are one entry, so that the rows below stay still.
pub fn steps(old: &[Entry], new: &[Entry]) -> Vec<Step> {
    let (was, is) = (keys(old), keys(new));
    // The most that can stay in the same order. `most[o][n]`: of the entries from `o` and `n` on.
    let mut most = vec![vec![0; is.len() + 1]; was.len() + 1];
    for o in (0..was.len()).rev() {
        for n in (0..is.len()).rev() {
            most[o][n] = if was[o] == is[n] {
                most[o + 1][n + 1] + 1
            } else {
                most[o + 1][n].max(most[o][n + 1])
            };
        }
    }
    let (mut gone, mut come) = (vec![], vec![]);
    let (mut o, mut n) = (0, 0);
    while o < was.len() || n < is.len() {
        if o < was.len() && n < is.len() && was[o] == is[n] {
            (o, n) = (o + 1, n + 1);
        } else if n == is.len() || o < was.len() && most[o + 1][n] >= most[o][n + 1] {
            gone.push(Step::Remove(o));
            o += 1;
        } else {
            come.push(Step::Insert(n));
            n += 1;
        }
    }
    // From the end, so that the places before stay right.
    gone.into_iter().rev().chain(come).collect()
}

/// Whether it is a line, and what it stands for. A line stands for the group below it.
type Key<'a> = (bool, &'a str);

fn keys(all: &[Entry]) -> Vec<Key<'_>> {
    let has_label = |e: &Entry| !e.label.is_empty();
    let key = |(n, e): (usize, &Entry)| {
        let says = all[n..].iter().find(|e| has_label(e));
        let says = says.map_or("", |e| {
            if e.id.is_empty() {
                e.label.as_str()
            } else {
                e.id.as_str()
            }
        });
        let line = !has_label(e);
        (line, says)
    };
    all.iter().enumerate().map(key).collect()
}

fn mark(s: State) -> Mark {
    match s {
        State::Running => Mark::Good,
        State::Stopped => Mark::Off,
        State::Starting | State::Stopping | State::Restarting => Mark::Busy,
        _ if s.needs_attention() => Mark::Bad,
        _ => Mark::Off,
    }
}

/// Sentences in rows, none of them too wide and nothing left out. All with the same id: a text that changes stays where it is.
pub fn rows(text: &str) -> Vec<Entry> {
    let mut all = Vec::new();
    for sentence in text.split_inclusive(". ") {
        let mut row = String::new();
        for word in sentence.split_whitespace() {
            if !row.is_empty() && row.chars().count() + 1 + word.chars().count() > WIDE {
                all.push(entry(&row, None).id("text"));
                row.clear();
            }
            if !row.is_empty() {
                row.push(' ');
            }
            row += word;
        }
        if !row.is_empty() {
            all.push(entry(&short(&row), None).id("text"));
        }
    }
    all
}

fn title(s: &Status, name: &str) -> String {
    let t = s.tools.iter().find(|t| t.name == name);
    t.map_or(name, |t| &t.title).to_owned()
}

fn keep(s: &Status, t: &Told) -> Question {
    let checked = match &t.bad {
        Some(bad) => format!(
            "This version did not pass its check: {}.",
            bad.trim_end_matches('.')
        ),
        None => "The check of this version was cut off.".into(),
    };
    // The reason begins with the tool's title, if it is about one.
    let bad = t.bad.as_deref().unwrap_or_default();
    let which = s.tools.iter().find(|t| bad.starts_with(&t.title));
    let which = which.map_or("some of its tools", |t| &t.title);
    let nothing = if t.backup {
        "Nothing is put back or deleted, and the backup from before the update is kept."
    } else {
        "Nothing is put back or deleted."
    };
    Question {
        title: format!("Keep Millryte {}?", s.version),
        text: format!(
            "{checked}\n\nIf you keep it, it stays as it is, and {which} may not work until there is a new version. Your \
             data stays as this version has it. {nothing}"
        ),
        yes: "Keep It",
    }
}

fn give_up(tools: &[String]) -> Question {
    let [tool] = tools else {
        let all = and(tools);
        return Question {
            title: format!("Go on without the backups of {all}?"),
            text: format!(
                "The backups of {all} from before the update cannot be used.\n\nIf you go on, these tools do not start until \
                 there is a new version of Millryte. The others do. Nothing is deleted: the data of these tools stays as it is."
            ),
            yes: "Go On",
        };
    };
    Question {
        title: format!("Go on without the backup of {tool}?"),
        text: format!(
            "The backup of {tool} from before the update cannot be used.\n\nIf you go on, {tool} does not start until there \
             is a new version of Millryte. The other tools do. Nothing is deleted: the data of {tool} stays as it is."
        ),
        yes: "Go On",
    }
}

fn begin_empty(tool: &str) -> Question {
    Question {
        title: format!("Start {tool} with no data?"),
        text: format!(
            "The data of {tool} is gone, from its own place and from the backup.\n\nIf you have a copy of your own, such as \
             in Time Machine, choose Not Now and put it back first. If you go on, {tool} starts empty."
        ),
        yes: "Start Empty",
    }
}

/// What the user can do about an update that waits.
fn answers(s: &Status, t: &Told) -> Vec<Entry> {
    let tools: Vec<String> = t.tools.iter().map(|t| title(s, t)).collect();
    let tool = and(&tools);
    let backups = if tools.len() > 1 { "Backups" } else { "Backup" };
    let ask = |label: &str, a, q| entry(label, Some(Action::Decide(Box::new(t.clone()), a, q)));
    let mut all = Vec::new();
    if t.refused {
        all.push(entry("Open System Settings", Some(Action::AllowInSettings)));
    }
    for a in &t.answers {
        all.extend(match a {
            Answer::Keep => Some(ask("Keep the New Version…", *a, keep(s, t))),
            Answer::GiveUp => Some(ask(
                &format!("Go On without the {backups} of {tool}…"),
                *a,
                give_up(&tools),
            )),
            Answer::BeginEmpty => Some(ask(
                &format!("Start {tool} with No Data…"),
                *a,
                begin_empty(&tool),
            )),
            // The Finder does not replace an app that is open.
            Answer::ByHand => {
                let (label, below) = if t.other.is_some() {
                    (
                        "Show the Previous Version in the Finder",
                        "Drag it into Applications. Millryte quits for that.",
                    )
                } else {
                    (
                        "Quit Millryte to Replace It",
                        "Download first. It stays closed until you have replaced it, or for 10 minutes.",
                    )
                };
                let below = below.into();
                let put = Action::PutBackByHand(Box::new(t.clone()));
                Some(Entry {
                    below,
                    ..entry(label, Some(put))
                })
            }
        });
    }
    all
}

/// A menu is as wide as its longest line.
const WIDE: usize = 70;

pub fn short(s: &str) -> String {
    if s.chars().count() <= WIDE {
        return s.into();
    }
    s.chars().take(WIDE - 1).chain(['…']).collect()
}

/// The row of a tool. A click does the most useful thing there is: open it, or else help to get there.
fn row(t: &ToolStatus) -> Entry {
    let action = match t.state {
        State::Running | State::Elsewhere => Some(Action::Open(t.name.clone())),
        State::Stopped => Some(Action::OpenWhenUp {
            tool: t.name.clone(),
            start: true,
        }),
        State::Starting => Some(Action::OpenWhenUp {
            tool: t.name.clone(),
            start: false,
        }),
        s if s.needs_attention() => Some(Action::Log(t.log.clone())),
        _ => None,
    };
    // A tool that refuses to start says why in a sentence. Any other reason is an exit code or the like, which
    // belongs in the log and in `millryte status`.
    let below = match (&t.reason, t.state) {
        (Some(r), State::Refused) => format!("{}: {r}", t.summary),
        (_, State::Running | State::Elsewhere) => t.note.as_ref().unwrap_or(&t.summary).clone(),
        _ => t.summary.clone(),
    };
    // One line, whatever the tool wrote.
    let below: Vec<_> = below.split_whitespace().collect();
    Entry {
        below: short(&below.join(" ")),
        mark: Some(mark(t.state)),
        ..entry(&t.title, action)
    }
}

/// Everything else that can be done to a tool, under its name.
fn manage(tools: &[ToolStatus]) -> Vec<Entry> {
    let mut all = Vec::new();
    for t in tools {
        let act = |label, a| entry(label, Some(Action::Tool(a, t.name.clone())));
        all.push(entry(&t.title, None));
        // Always as many rows, or the ones below would move under the pointer while the menu is open.
        if t.state == State::Elsewhere {
            all.extend([entry("Start", None).id("start"), entry("Restart", None)]);
        } else if t.state.is_up() {
            let stop = act("Stop", Act::Stop).id("start");
            all.extend([stop, act("Restart", Act::Restart)]);
        } else {
            let start = act("Start", Act::Start).id("start");
            all.extend([start, entry("Restart", None)]);
        }
        all.extend([entry("Show Log", Some(Action::Log(t.log.clone()))), line()]);
    }
    all.push(entry("Restart All Tools", Some(Action::RestartAll)));
    all
}

/// Everybody who has a tool's data open, if a sentence would be too long.
fn everybody(open: &[String]) -> Option<Entry> {
    (!open.is_empty()).then(|| Entry {
        children: open.iter().map(|o| entry(&short(o), None)).collect(),
        ..entry(&format!("Show All {}", open.len()), None).id("everybody")
    })
}

/// About an update that is over, or was not begun.
fn update(u: &Said) -> Vec<Entry> {
    let mut all = rows(&u.text);
    all.extend(everybody(&u.open));
    if u.refused {
        all.push(entry("Open System Settings", Some(Action::AllowInSettings)));
    }
    if u.login_items {
        all.push(entry(LOGIN_ITEMS, Some(Action::LoginItems)));
    }
    if !u.kept.is_empty() {
        let show = Action::Show(u.kept.clone());
        all.push(entry("Show the Kept Data in the Finder", Some(show)));
    }
    all
}

/// The version that waits.
fn offer(s: &Status, o: &Offer) -> Entry {
    let (label, below) = words::offer(o);
    let install = Action::Install(o.version.clone(), o.ask.clone(), although(s));
    // While an update is open, nothing can begin another.
    let action = (!o.trying && s.notice.is_none()).then_some(install);
    Entry {
        below: below.into(),
        ..entry(&label, action).id("offer")
    }
}

/// Asks whether there is a new version.
fn check(s: &Status, l: &Look) -> Entry {
    let label = match &l.now {
        None => words::CHECK.into(),
        Some(Looking::Asking) => "Checking for updates…".into(),
        Some(Looking::Downloading(v)) => format!("Downloading Millryte {v}…"),
    };
    let updating = s.notice.is_some() || s.offer.as_ref().is_some_and(|o| o.trying);
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let now = now.map_or(0, |n| n.as_secs());
    Entry {
        below: l
            .last
            .map(|at| words::last_checked(at, now))
            .unwrap_or_default(),
        ..entry(
            &label,
            (l.now.is_none() && !updating).then_some(Action::Check),
        )
        .id("check")
    }
}

/// What the user has to agree to before it is installed.
pub fn although(s: &Status) -> Option<Question> {
    let o = s.offer.as_ref().filter(|o| !o.ask.is_empty())?;
    let tools: Vec<String> = o.ask.iter().map(|t| title(s, t)).collect();
    let (title, text) = words::although(&o.version, &tools, o.may);
    let yes = "Install";
    Some(Question { title, text, yes })
}

const LOGIN_ITEMS: &str = "Open Login Items in System Settings";

pub fn menu(s: &Status) -> Vec<Entry> {
    let mut all = vec![entry(&s.heading(), None), line()];
    if let Some(n) = &s.notice {
        // No tool can be started, so there is nothing to click.
        all.extend(rows(&n.text));
        all.extend(everybody(&n.open));
        if n.login_items {
            all.push(entry(LOGIN_ITEMS, Some(Action::LoginItems)));
        }
        if let Some(t) = &n.told {
            all.extend(answers(s, t));
        }
        all.push(line());
        all.extend(s.tools.iter().map(|t| Entry {
            action: None,
            ..row(t)
        }));
    } else {
        all.extend(s.tools.iter().map(row));
        all.extend([
            line(),
            Entry {
                children: manage(&s.tools),
                ..entry("Manage Tools", None)
            },
        ]);
        all.extend(macs::entries(s.link.as_ref()));
        let first = s.link.as_ref().map(macs::first).unwrap_or_default();
        if !first.is_empty() {
            all.push(line());
            all.extend(first);
        }
    }
    if !s.commands.is_empty() {
        all.push(line());
        all.extend(s.commands.iter().map(|c| entry(&short(c), None)));
    }
    if s.update.is_some() || s.offer.is_some() {
        all.push(line());
        all.extend(s.update.iter().flat_map(update));
        if s.update.is_some() && s.notifications_off {
            all.push(entry(words::NOTIFICATIONS_OFF, Some(Action::Notifications)));
        }
        all.extend(s.offer.as_ref().map(|o| offer(s, o)));
    }
    let quit = if s.notice.as_ref().is_some_and(|n| n.busy) {
        Entry {
            below: "Not before the update is finished".into(),
            ..entry("Quit Millryte", None)
        }
    } else {
        entry("Quit Millryte", Some(Action::Quit))
    };
    all.push(line());
    all.extend(s.look.as_ref().map(|l| check(s, l)));
    all.extend([
        Entry {
            key: ",",
            ..entry("Settings…", Some(Action::Settings))
        },
        entry("Licences", Some(Action::Licences)),
        Entry { key: "q", ..quit },
    ]);
    all
}

/// The word beside the icon. The user's own app has none.
pub fn beside_icon(s: &Status) -> &'static str {
    if s.test_copy {
        "TEST"
    } else {
        ""
    }
}

/// Shown when the pointer rests on the icon, and read out: the picture does not spell the name.
pub fn says(s: &Status) -> String {
    let test = if s.test_copy { " TEST COPY" } else { "" };
    let macs = s.link.as_ref().is_some_and(|l| l.needs_attention());
    let alert = if macs {
        ", another Mac needs your attention"
    } else if s.needs_attention() {
        ", a tool needs attention"
    } else {
        ""
    };
    format!("Millryte{test}{alert}")
}

/// A tool that the user wants opened as soon as it runs.
#[derive(Debug)]
pub struct Waiting {
    tool: String,
    until: Instant,
    /// Whether it has been seen on its way up. If it is stopped after that, nobody waits for it any more.
    seen: bool,
}

/// Once for each tool, however often it is clicked.
pub fn wait_for(waiting: &mut Vec<Waiting>, tool: &str, until: Instant) {
    waiting.retain(|w| w.tool != tool);
    waiting.push(Waiting {
        tool: tool.into(),
        until,
        seen: false,
    });
}

/// Of the tools that wait to be opened: the ones to open now. Those are taken off the list, and so are the
/// ones that will not get there without the user.
pub fn ready(waiting: &mut Vec<Waiting>, s: &Status) -> Vec<String> {
    let mut open = Vec::new();
    waiting.retain_mut(|w| {
        let Some(t) = s.tools.iter().find(|t| t.name == w.tool) else {
            return false;
        };
        // Stopped by the user before this Mac joined another one, it has its page from there.
        if matches!(t.state, State::Running | State::Elsewhere) {
            open.push(t.name.clone());
            return false;
        }
        let stopped = matches!(t.state, State::Stopped | State::Stopping);
        let given_up = stopped && w.seen;
        w.seen |= !stopped;
        !given_up && !t.needs_attention && Instant::now() < w.until
    });
    open
}

#[cfg(test)]
mod tests {
    use super::*;
    use millryte::link::LinkStatus;

    fn status(state: State, reason: Option<&str>) -> Status {
        let tool = ToolStatus {
            name: "floor".into(),
            title: "Floor".into(),
            address: "http://floor.localhost:4777".into(),
            hostname: None,
            state,
            summary: "a summary".into(),
            reason: reason.map(Into::into),
            note: None,
            needs_attention: state.needs_attention(),
            pid: None,
            version: None,
            last_use: None,
            unsent: false,
            stand_in: false,
            log: "/l/floor.log".into(),
        };
        Status {
            version: "1.2.3".into(),
            test_copy: false,
            notice: None,
            commands: vec![],
            update: None,
            notifications_off: false,
            look: None,
            link: None,
            offer: None,
            tools: vec![tool],
        }
    }

    /// Stands for an item of macOS: its number stays, whatever it shows.
    #[derive(Debug, Clone)]
    struct Item {
        number: usize,
        shows: Entry,
        submenu: Vec<Item>,
    }

    /// What `Menu::show` does, without macOS.
    fn show(m: &mut Vec<Item>, old: &[Entry], want: &[Entry], next: &mut usize) {
        let mut stand: Vec<Option<&Entry>> = old.iter().map(Some).collect();
        for step in steps(old, want) {
            match step {
                Step::Remove(n) => {
                    m.remove(n);
                    stand.remove(n);
                }
                Step::Insert(n) => {
                    *next += 1;
                    let (number, shows) = (*next, want[n].clone());
                    let submenu = vec![];
                    m.insert(
                        n,
                        Item {
                            number,
                            shows,
                            submenu,
                        },
                    );
                    stand.insert(n, None);
                }
            }
        }
        assert_eq!(m.len(), want.len());
        for ((it, e), was) in m.iter_mut().zip(want).zip(stand) {
            assert_eq!(
                it.shows.label.is_empty(),
                e.label.is_empty(),
                "a line stays a line"
            );
            it.shows = e.clone();
            let was = was.map_or(&[][..], |w| &w.children);
            show(&mut it.submenu, was, &e.children, next);
        }
    }

    /// An open menu that goes from one state of the link to another.
    fn goes(from: &str, to: &str) -> (Vec<Item>, Vec<Item>) {
        changes(example(from), example(to))
    }

    fn example(name: &str) -> Option<LinkStatus> {
        let all = macs::examples();
        all.into_iter().find(|e| e.0 == name).expect(name).1
    }

    fn changes(old: Option<LinkStatus>, new: Option<LinkStatus>) -> (Vec<Item>, Vec<Item>) {
        let of = |link| {
            let mut s = status(State::Running, None);
            s.look = Some(Look::default());
            s.link = link;
            menu(&s)
        };
        let (old, new) = (of(old), of(new));
        let (mut m, mut next) = (vec![], 0);
        show(&mut m, &[], &old, &mut next);
        let before = m.clone();
        show(&mut m, &old, &new, &mut next);
        (before, m)
    }

    fn number(m: &[Item], label: &str) -> Option<usize> {
        let mut with = m.iter().filter(|i| i.shows.label == label);
        let one = with.next()?.number;
        with.next().is_none().then_some(one)
    }

    fn compare(before: &[Item], after: &[Item], what: &str) {
        for i in before.iter().filter(|i| !i.shows.label.is_empty()) {
            let label = &i.shows.label;
            // Two texts can be the same by chance, and nobody clicks on them.
            if i.shows.id != "text" {
                if let (Some(a), Some(b)) = (number(before, label), number(after, label)) {
                    assert_eq!(a, b, "{what}: {label} is in both, and was made anew");
                }
            }
            if let Some(now) = after.iter().find(|n| n.number == i.number) {
                let same = now.shows.label == *label || !i.shows.id.is_empty();
                assert!(same, "{what}: {label} became {}", now.shows.label);
                assert_eq!(now.shows.id, i.shows.id, "{what}: {label}");
                compare(&i.submenu, &now.submenu, what);
            }
        }
    }

    #[test]
    fn an_item_of_an_open_menu_never_becomes_another_entry() {
        let names: Vec<_> = macs::examples().into_iter().map(|e| e.0).collect();
        assert!(names.len() > 20, "{names:?}");
        for from in &names {
            for to in &names {
                let (before, after) = goes(from, to);
                compare(&before, &after, &format!("{from} to {to}"));
            }
        }
    }

    #[test]
    fn when_a_mac_has_joined_the_entries_below_stay_the_same_items() {
        let (before, after) = goes("looking", "joined");
        for label in ["Manage Tools", "Settings…", "Licences", "Quit Millryte"] {
            assert!(number(&before, label).is_some(), "{label}");
            assert_eq!(number(&before, label), number(&after, label), "{label}");
        }
        let joining = before.iter().find(|i| i.shows.id == "joining").unwrap();
        assert!(after.iter().all(|i| i.number != joining.number));
    }

    #[test]
    fn a_submenu_stays_with_its_entry_when_its_label_changes() {
        let (before, after) = goes("cannot-reach", "removed");
        let joined = |m: &[Item]| m.iter().find(|i| i.shows.id == "joined").unwrap().clone();
        let (a, b) = (joined(&before), joined(&after));
        assert_ne!(a.shows.label, b.shows.label);
        assert_eq!(a.number, b.number);
        let leave = |i: &Item| {
            let l = i
                .submenu
                .iter()
                .find(|i| i.shows.label.starts_with("Leave "));
            l.unwrap().number
        };
        assert_eq!(leave(&a), leave(&b));

        let (before, after) = goes("removed", "leaving");
        let (a, b) = (joined(&before), joined(&after));
        assert_ne!(a.shows.label, b.shows.label);
        assert_eq!(a.number, b.number);
    }

    #[test]
    fn a_text_that_gets_longer_or_shorter_moves_only_its_own_rows() {
        let with = |texts: usize| {
            let mut all = vec![entry("a text", None).id("text"); texts];
            all.extend([line(), entry("Let It", None), entry("Remove…", None)]);
            all
        };
        assert_eq!(
            steps(&with(1), &with(3)),
            [Step::Insert(1), Step::Insert(2)]
        );
        assert_eq!(
            steps(&with(3), &with(1)),
            [Step::Remove(2), Step::Remove(1)]
        );
        // Other words in as many rows: nothing moves.
        let (old, new) = (rows(&"word ".repeat(40)), rows(&"text ".repeat(40)));
        assert!(old.len() > 1 && old.len() == new.len());
        assert_ne!(old, new);
        assert_eq!(steps(&old, &new), []);
    }

    #[test]
    fn entries_that_change_places_still_give_the_wanted_menu() {
        let all = |names: &[&str]| -> Vec<Entry> { names.iter().map(|n| entry(n, None)).collect() };
        for (old, new) in [
            (all(&["A", "B", "C"]), all(&["C", "A", "B"])),
            (all(&["A", "", "B", "", "A"]), all(&["", "A", "A", ""])),
            (all(&["A", "A", "B"]), all(&[])),
        ] {
            let (mut m, mut next) = (vec![], 0);
            show(&mut m, &[], &old, &mut next);
            show(&mut m, &old, &new, &mut next);
            let shows: Vec<_> = m.into_iter().map(|i| i.shows).collect();
            assert_eq!(shows, new);
        }
        let turned = steps(&all(&["A", "B", "C"]), &all(&["C", "A", "B"]));
        assert_eq!(
            turned,
            [Step::Remove(2), Step::Insert(0)],
            "only one is made anew"
        );
    }

    /// The one item for this id, also in a submenu.
    fn with_id(m: &[Item], id: &str) -> Item {
        fn all<'a>(m: &'a [Item], id: &str, to: &mut Vec<&'a Item>) {
            for i in m {
                if i.shows.id == id {
                    to.push(i);
                }
                all(&i.submenu, id, to);
            }
        }
        let mut found = vec![];
        all(m, id, &mut found);
        assert_eq!(found.len(), 1, "{id}");
        found[0].clone()
    }

    fn numbers(i: &Item) -> Vec<usize> {
        let below = i.submenu.iter().map(|i| i.number);
        std::iter::once(i.number).chain(below).collect()
    }

    #[test]
    fn a_mac_keeps_its_item_when_the_one_above_it_is_removed() {
        let old = example("macs").unwrap();
        let mut new = old.clone();
        new.macs.remove(0);
        let second = old.macs[1].id.clone();
        let (before, after) = changes(Some(old), Some(new));
        let (a, b) = (with_id(&before, &second), with_id(&after, &second));
        assert!(numbers(&a).len() > 1);
        assert_eq!(numbers(&a), numbers(&b));
    }

    #[test]
    fn a_mac_keeps_its_item_when_another_of_the_same_name_comes() {
        let old = example("macs").unwrap();
        let mut new = old.clone();
        let mut other = new.macs[0].clone();
        other.id = "another".into();
        new.macs.insert(0, other);
        let first = old.macs[0].id.clone();
        let (before, after) = changes(Some(old), Some(new));
        let (a, b) = (with_id(&before, &first), with_id(&after, &first));
        assert_ne!(a.shows.label, b.shows.label, "its key stands there now");
        assert_eq!(numbers(&a), numbers(&b));
    }

    #[test]
    fn the_switch_to_sign_off_stays_the_same_item_when_only_its_words_change() {
        for may in [false, true] {
            let mut old = example("macs").unwrap();
            old.macs.truncate(1);
            old.macs[0].sign_off = may;
            let mut new = old.clone();
            new.macs[0].sign_off = !may;
            let id = old.macs[0].id.clone();
            let (before, after) = changes(Some(old), Some(new));
            let (a, b) = (with_id(&before, "sign-off"), with_id(&after, "sign-off"));
            assert_ne!(a.shows.label, b.shows.label);
            assert_eq!(a.number, b.number);
            // And so does what stands below it.
            let remove = |m: &[Item]| number(&with_id(m, &id).submenu, "Remove…").unwrap();
            assert_eq!(remove(&before), remove(&after));
        }
    }

    #[test]
    fn who_asks_keeps_the_item_when_another_request_goes() {
        let mut old = example("asking").unwrap();
        // Told apart by the ticket alone.
        let mut other = old.asking[0].clone();
        other.ticket += 1;
        let id = format!("asking {}", other.ticket);
        old.asking.push(other);
        let mut new = old.clone();
        new.asking.remove(0);
        let gone = format!("asking {}", new.asking[0].ticket - 1);
        let (before, after) = changes(Some(old), Some(new));
        let (a, b) = (with_id(&before, &id), with_id(&after, &id));
        assert!(numbers(&a).len() > 1);
        assert_eq!(numbers(&a), numbers(&b));
        let gone = numbers(&with_id(&before, &gone));
        assert!(gone.iter().all(|n| !numbers(&b).contains(n)));
    }

    #[test]
    fn an_entry_whose_words_change_stays_the_same_item() {
        let mut s = status(State::Running, None);
        s.look = Some(Look::default());
        s.offer = Some(Offer::default());
        s.update = Some(Said {
            text: "It was not begun.".into(),
            open: vec!["a".into()],
            ..Said::default()
        });
        let old = menu(&s);
        s.look.as_mut().unwrap().now = Some(Looking::Asking);
        s.offer.as_mut().unwrap().version = "9.9.9".into();
        s.update.as_mut().unwrap().open.push("b".into());
        let new = menu(&s);
        let labels = |m: &[Entry]| m.iter().map(|e| e.label.clone()).collect::<Vec<_>>();
        let changed = labels(&old)
            .into_iter()
            .filter(|l| !labels(&new).contains(l));
        assert_eq!(changed.count(), 3, "check, offer and everybody");
        assert_eq!(steps(&old, &new), []);
    }

    #[test]
    fn stopping_a_tool_leaves_the_rows_of_the_others_in_place() {
        let mut s = status(State::Running, None);
        let mut other = s.tools[0].clone();
        (other.name, other.title) = ("rulebook".into(), "Rulebook".into());
        s.tools.push(other);
        let old = menu(&s);
        s.tools[0].state = State::Stopped;
        let new = menu(&s);
        assert_eq!(steps(&old, &new), []);
        let manage = |m: &[Entry]| {
            m.iter()
                .find(|e| e.label == "Manage Tools")
                .unwrap()
                .children
                .clone()
        };
        assert_ne!(manage(&old), manage(&new));
        assert_eq!(steps(&manage(&old), &manage(&new)), []);
    }

    fn click(state: State) -> Option<Action> {
        menu(&status(state, None))[2].action.clone()
    }

    #[test]
    fn what_macos_did_not_show_stands_above_the_way_to_allow_it() {
        let mut s = status(State::Running, None);
        let there = |s: &Status| {
            let m = menu(s);
            let n = m.iter().position(|e| e.label == words::NOTIFICATIONS_OFF)?;
            assert_eq!(m[n].action, Some(Action::Notifications));
            Some(m[n - 1].label.clone() + &m[n - 1].below)
        };
        s.notifications_off = true;
        s.offer = Some(Offer::default());
        assert_eq!(
            there(&s),
            None,
            "a version waits, and nothing was left unsaid"
        );
        s.update = Some(Said {
            text: "Millryte 1.2.4 is installed.".into(),
            ..Said::default()
        });
        assert!(there(&s).unwrap().contains("1.2.4 is installed"));
        s.notifications_off = false;
        assert_eq!(there(&s), None);
    }

    #[test]
    fn the_check_for_updates_stands_above_the_licences_and_is_grey_while_it_cannot_be_clicked() {
        let mut s = status(State::Running, None);
        let row = |s: &Status| {
            let m = menu(s);
            let e = &m[m.len() - 4];
            (e.label.clone(), e.below.clone(), e.action.clone())
        };
        assert_ne!(
            row(&s).0,
            "Check for updates…",
            "not in a build that never updates itself"
        );
        s.look = Some(Look::default());
        let can = Some(Action::Check);
        assert_eq!(
            row(&s),
            ("Check for updates…".into(), String::new(), can.clone())
        );
        let m = menu(&s);
        let below: Vec<_> = m[m.len() - 3..]
            .iter()
            .map(|e| (&*e.label, e.key))
            .collect();
        assert_eq!(
            below,
            [("Settings…", ","), ("Licences", ""), ("Quit Millryte", "q")]
        );
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let last = Some(now.unwrap().as_secs());
        s.look = Some(Look { last, now: None });
        let (_, below, action) = row(&s);
        assert!(below.starts_with("Last checked today at "), "{below}");
        assert_eq!(action, can);
        for (now, label) in [
            (Looking::Asking, "Checking for updates…"),
            (
                Looking::Downloading("0.15.0".into()),
                "Downloading Millryte 0.15.0…",
            ),
        ] {
            s.look = Some(Look {
                last,
                now: Some(now),
            });
            assert_eq!(row(&s), (label.into(), below.clone(), None));
        }
        s.look = Some(Look::default());
        s.offer = Some(Offer {
            trying: true,
            ..Offer::default()
        });
        assert_eq!(row(&s).2, None, "an update is being tried");
        (s.offer, s.notice) = (None, Some(millryte::status::Notice::default()));
        assert_eq!(row(&s).2, None, "an update is not finished");
    }

    #[test]
    fn other_macs_stand_in_the_menu_and_the_icon_calls_only_if_the_user_can_do_something() {
        for (name, l) in macs::examples() {
            let mut s = status(State::Running, None);
            s.link = l;
            let calls = [
                "asking",
                "compare",
                "not-allowed",
                "another-mac",
                "removed",
                "versions",
                "join-again",
                "not-told",
                "wrong",
                "own-records-wait",
                "not-left",
            ];
            assert_eq!(s.needs_attention(), calls.contains(&name), "{name}");
            assert_eq!(says(&s).contains("another Mac"), s.needs_attention());
            let all = menu(&s);
            let macs = all
                .iter()
                .any(|e| e.label == "Other Macs" || macs::entries(s.link.as_ref()).is_none());
            assert!(macs, "{name}");
            assert!(!all
                .windows(2)
                .any(|w| w[0].label.is_empty() && w[1].label.is_empty()));
        }
    }

    #[test]
    fn a_click_on_a_tool_opens_it_or_helps_to_get_there() {
        let when_up = |start| {
            Some(Action::OpenWhenUp {
                tool: "floor".into(),
                start,
            })
        };
        let log = Some(Action::Log("/l/floor.log".into()));
        let open = Some(Action::Open("floor".into()));
        assert_eq!(click(State::Running), open);
        assert_eq!(click(State::Stopped), when_up(true));
        assert_eq!(click(State::Starting), when_up(false));
        for s in [
            State::GaveUp,
            State::Refused,
            State::PortTaken,
            State::Missing,
        ] {
            assert_eq!(click(s), log);
        }
        assert_eq!(click(State::Restarting), None);
        assert_eq!(click(State::Stopping), None);
    }

    #[test]
    fn the_name_is_on_top_and_what_a_person_can_use_is_under_the_tool() {
        let m = menu(&status(State::GaveUp, Some("it ended with code 1")));
        assert_eq!(m[0].label, "Millryte 1.2.3");
        assert_eq!((m[2].label.as_str(), m[2].mark), ("Floor", Some(Mark::Bad)));
        assert_eq!(m[2].below, "a summary", "an exit code is for the log");
        let m = menu(&status(State::Refused, Some("this store is newer")));
        assert_eq!(m[2].below, "a summary: this store is newer");
        let m = menu(&status(State::Refused, Some("this store\n\n is newer\n")));
        assert_eq!(m[2].below, "a summary: this store is newer", "one line");
        let m = menu(&status(State::Refused, Some(&"é".repeat(300))));
        assert_eq!(
            m[2].below.chars().count(),
            70,
            "a long reason does not make a wide menu"
        );
    }

    #[test]
    fn why_no_tool_runs_is_said_first_and_nothing_can_be_started() {
        let mut s = status(State::Stopped, None);
        s.notice = Some(millryte::status::Notice {
            text: "One thing. Do another. ".into(),
            wrong: true,
            ..Default::default()
        });
        let m = menu(&s);
        let labels: Vec<_> = m.iter().map(|e| e.label.as_str()).collect();
        let want = [
            "One thing.",
            "Do another.",
            "",
            "Floor",
            "",
            "Settings…",
            "Licences",
            "Quit Millryte",
        ];
        assert_eq!(labels[2..], want);
        assert!(m[..m.len() - 3].iter().all(|e| e.action.is_none()));
        assert_eq!(m[m.len() - 2].action, Some(Action::Licences));
        assert!(s.needs_attention());
        s.notice.as_mut().unwrap().wrong = false;
        assert!(!s.needs_attention(), "an update that is being finished");
    }

    fn update_waits(told: Told) -> Vec<Entry> {
        let mut s = status(State::Stopped, None);
        s.version = "1.3.0".into();
        s.notice = Some(millryte::status::Notice::from_helper(told, |t| t.into()));
        menu(&s)
    }

    fn asked<'a>(m: &'a [Entry], label: &str) -> &'a Question {
        let e = m.iter().find(|e| e.label == label);
        match e.unwrap_or_else(|| panic!("{label}")).action.as_ref() {
            Some(Action::Decide(_, _, q)) => q,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn what_an_update_waits_for_is_said_whole_with_what_the_user_can_do() {
        let text = "Version 1.3.0 did not pass its check: Floor does not answer. The new version does not work, and macOS does \
                    not let Millryte put the previous one back.";
        let m = update_waits(Told {
            text: text.into(),
            answers: vec![Answer::Keep, Answer::ByHand],
            bad: Some("Floor does not answer".into()),
            backup: true,
            other: Some("/u/Millryte.app".into()),
            refused: true,
            ..Told::default()
        });
        let end = m[2..].iter().position(|e| e.action.is_some()).unwrap() + 2;
        let said: Vec<_> = m[2..end].iter().map(|e| e.label.as_str()).collect();
        assert_eq!(said.join(" "), text);
        assert!(said.iter().all(|r| r.chars().count() <= WIDE));
        let labels: Vec<_> = m[end..].iter().map(|e| e.label.as_str()).collect();
        let want = [
            "Open System Settings",
            "Keep the New Version…",
            "Show the Previous Version in the Finder",
            "",
            "Floor",
            "",
            "Settings…",
            "Licences",
            "Quit Millryte",
        ];
        assert_eq!(labels, want);
        assert!(
            m.last().unwrap().action.is_none(),
            "nobody would say it any more"
        );
        // The text that the user has confirmed (D-66).
        let q = asked(&m, "Keep the New Version…");
        assert_eq!(q.title, "Keep Millryte 1.3.0?");
        assert_eq!(
            q.text,
            "This version did not pass its check: Floor does not answer.\n\nIf you keep it, it stays as it is, and Floor may \
             not work until there is a new version. Your data stays as this version has it. Nothing is put back or deleted, \
             and the backup from before the update is kept."
        );
    }

    #[test]
    fn a_helper_that_was_switched_off_leads_to_login_items() {
        let mut s = status(State::Stopped, None);
        s.notice = millryte::update::no_helper(&millryte::update::again::Went::Off);
        let m = menu(&s);
        let rows: Vec<_> = m
            .iter()
            .map(|e| (e.label.as_str(), e.action.clone()))
            .collect();
        assert!(rows.contains(&("An update was cut off.", None)));
        assert!(rows.contains(&(
            "Open Login Items in System Settings",
            Some(Action::LoginItems)
        )));
        assert_eq!(
            m.last().unwrap().action,
            Some(Action::Quit),
            "nobody is at work"
        );
    }

    #[test]
    fn nothing_is_said_that_is_not_so() {
        // No check, no store that changes, and no old version to put back.
        let m = update_waits(Told {
            answers: vec![Answer::Keep, Answer::ByHand],
            ..Told::default()
        });
        let q = asked(&m, "Keep the New Version…");
        assert!(!q.text.contains("did not pass") && !q.text.contains("backup"));
        assert!(q.text.contains("some of its tools"));
        assert!(!m
            .iter()
            .any(|e| e.label.contains("Finder") || e.label.contains("System Settings")));
        // Without the old one it has to be downloaded, and this app must not be open then.
        let replace = m.iter().find(|e| e.label == "Quit Millryte to Replace It");
        assert!(matches!(
            replace.unwrap().action,
            Some(Action::PutBackByHand(_))
        ));
        assert!(m.last().unwrap().action.is_none(), "the usual one");
        // The tool by its title.
        for (a, label) in [
            (Answer::GiveUp, "Go On without the Backup of Floor…"),
            (Answer::BeginEmpty, "Start Floor with No Data…"),
        ] {
            let m = update_waits(Told {
                answers: vec![a],
                tools: vec!["floor".into()],
                ..Told::default()
            });
            assert!(asked(&m, label).title.contains("Floor"));
        }
        let m = update_waits(Told {
            answers: vec![Answer::GiveUp],
            tools: vec!["floor".into(), "rulebook".into()],
            ..Told::default()
        });
        let q = asked(&m, "Go On without the Backups of Floor and rulebook…");
        assert!(q.title.contains("Floor and rulebook") && !q.text.contains("The other tools do"));
    }

    #[test]
    fn a_command_that_was_replaced_is_said_under_the_tools() {
        let mut s = status(State::Running, None);
        let before = menu(&s);
        assert!(!s.needs_attention());
        s.commands = vec!["The command floor is not Millryte's: ~/.cargo/bin/floor".into()];
        assert!(s.needs_attention() && s.text().contains(&s.commands[0]));
        let now = menu(&s);
        assert_eq!(now.len(), before.len() + 2);
        let said = now.iter().find(|e| e.label == s.commands[0]).unwrap();
        assert!(said.action.is_none());
    }

    #[test]
    fn how_an_update_ended_is_said_above_quit_with_what_the_user_can_do() {
        let mut s = status(State::Running, None);
        s.update = Some(Said {
            text: "Millryte 0.9.0 did not work. Floor: no.".into(),
            refused: true,
            login_items: true,
            kept: vec!["/b/floor.db".into()],
            ..Said::default()
        });
        let m = menu(&s);
        let labels: Vec<_> = m.iter().map(|e| e.label.as_str()).collect();
        let end = [
            "",
            "Millryte 0.9.0 did not work.",
            "Floor: no.",
            "Open System Settings",
            "Open Login Items in System Settings",
            "Show the Kept Data in the Finder",
            "",
            "Settings…",
            "Licences",
            "Quit Millryte",
        ];
        assert!(labels.ends_with(&end), "{labels:?}");
        let show = Action::Show(vec!["/b/floor.db".into()]);
        assert!(m.iter().any(|e| e.action.as_ref() == Some(&show)));
        assert!(!s.needs_attention());
        assert!(
            s.text().contains("kept: /b/floor.db"),
            "the command names the place"
        );
    }

    #[test]
    fn everybody_who_has_data_open_is_in_a_submenu_and_in_the_status() {
        let mut s = status(State::Running, None);
        let all: Vec<String> = (1..=5).map(|n| format!("“{n}” (website)")).collect();
        s.update = Some(Said {
            text: "5 sessions still have Floor's data open.".into(),
            open: all.clone(),
            ..Said::default()
        });
        let m = menu(&s);
        let sub = m.iter().find(|e| e.label == "Show All 5").unwrap();
        let names: Vec<_> = sub.children.iter().map(|e| e.label.clone()).collect();
        assert_eq!(names, all);
        for o in &all {
            assert!(s.text().contains(&format!("open: {o}\n")));
        }
        s.update.as_mut().unwrap().open.clear();
        assert!(!menu(&s).iter().any(|e| e.label.starts_with("Show All")));
    }

    #[test]
    fn who_holds_up_the_way_back_is_said_with_the_tools_title() {
        use millryte::update::look::Program;
        use millryte::update::sessions::{Holder, Holding};
        let by = |pid| Holder {
            program: Program {
                pid,
                name: "floor".into(),
            },
            session: None,
            restart: false,
        };
        let told = |n| Told {
            text: "for the log".into(),
            open: Some(Holding {
                tools: vec!["floor".into()],
                by: (1..=n).map(by).collect(),
            }),
            ..Told::default()
        };
        let mut s = status(State::Running, None);
        let of = |n| millryte::status::Notice::from_helper(told(n), |_| "Floor".into());
        s.notice = Some(of(1));
        let labels = |s: &Status| menu(s).into_iter().map(|e| e.label).collect::<Vec<_>>();
        let has = |l: &str, s: &Status| labels(s).contains(&l.to_owned());
        assert!(has("floor (pid 1) still has Floor's data open.", &s) && has("Quit it.", &s));
        assert!(!has("Show All 1", &s));
        s.notice = Some(of(4));
        assert!(has("Show All 4", &s), "{:?}", labels(&s));
        assert!(s.text().contains("open: floor (pid 4)\n"));
    }

    #[test]
    fn a_version_that_waits_is_offered_and_asked_about_only_if_it_has_to_be() {
        let mut s = status(State::Running, None);
        let last = |s: &Status| {
            let m = menu(s);
            let n = m.len();
            assert_eq!(m[n - 4], line());
            assert_eq!(m[n - 6], line(), "a group of its own");
            m[n - 5].clone()
        };
        s.offer = Some(Offer {
            version: "0.9.0".into(),
            ..Offer::default()
        });
        assert!(!s.needs_attention(), "no dot on the icon");
        let e = last(&s);
        assert_eq!(e.label, "Install Millryte 0.9.0");
        assert_eq!(
            e.below,
            "The tools restart and accept no changes for about a minute"
        );
        assert_eq!(
            e.action,
            Some(Action::Install("0.9.0".into(), vec![], None))
        );
        assert!(s.text().contains("Install Millryte 0.9.0"));
        s.offer.as_mut().unwrap().ask = vec!["floor".into()];
        let e = last(&s);
        assert_eq!(e.label, "Install Millryte 0.9.0…");
        let Some(Action::Install(_, tools, Some(q))) = e.action else {
            panic!()
        };
        assert_eq!(tools, ["floor"]);
        assert_eq!(
            q.title,
            "Install Millryte 0.9.0 although Floor does not work?"
        );
        assert_eq!(q.yes, "Install");
        s.offer.as_mut().unwrap().trying = true;
        let e = last(&s);
        assert_eq!(e.label, "Trying Millryte 0.9.0 on a copy of your data");
        assert_eq!(e.below, "Your tools keep running");
        assert_eq!(e.action, None, "no second click");
    }

    #[test]
    fn a_page_opened_without_signing_in_is_said_under_its_tool() {
        let mut s = status(State::Running, None);
        s.tools[0].note = Some("Opened without".into());
        assert_eq!(menu(&s)[2].below, "Opened without");
        s.tools[0].state = State::Elsewhere;
        assert_eq!(menu(&s)[2].below, "Opened without", "of another Mac");
        s.tools[0].state = State::Stopped;
        assert_eq!(
            menu(&s)[2].below,
            "a summary",
            "what it does now matters more"
        );
    }

    #[test]
    fn a_test_copy_is_known_by_its_first_line_and_beside_the_icon() {
        let mut s = status(State::Running, None);
        assert_eq!(menu(&s)[0].label, "Millryte 1.2.3");
        assert_eq!((beside_icon(&s), says(&s).as_str()), ("", "Millryte"));
        s.test_copy = true;
        assert_eq!(
            menu(&s)[0].label,
            "Millryte 1.2.3, TEST COPY, not your real tools"
        );
        assert_eq!(beside_icon(&s), "TEST");
        assert_eq!(says(&s), "Millryte TEST COPY");
    }

    #[test]
    fn the_rest_is_in_one_submenu_by_tool() {
        let labels = |state| {
            let m = menu(&status(state, None));
            let all = m
                .iter()
                .find(|e| e.label == "Manage Tools")
                .unwrap()
                .children
                .clone();
            all.into_iter()
                .map(|c| c.label)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
        };
        let up = ["Floor", "Stop", "Restart", "Show Log", "Restart All Tools"];
        assert_eq!(labels(State::Running), up);
        assert_eq!(
            labels(State::GaveUp),
            ["Floor", "Start", "Restart", "Show Log", "Restart All Tools"]
        );
    }

    #[test]
    fn a_tool_that_uses_another_mac_can_be_opened_and_not_started() {
        let s = status(State::Elsewhere, None);
        // A click on one that was stopped starts it, and waits for this.
        let mut waiting = vec![];
        wait_for(
            &mut waiting,
            "floor",
            Instant::now() + std::time::Duration::from_secs(9),
        );
        assert_eq!(ready(&mut waiting, &s), ["floor"]);
        assert!(waiting.is_empty());
        let open = Some(Action::Open("floor".into()));
        assert_eq!(
            (row(&s.tools[0]).action, s.needs_attention()),
            (open, false)
        );
        let acts = manage(&s.tools);
        assert!(!acts
            .iter()
            .any(|e| matches!(e.action, Some(Action::Tool(..)))));
        assert_eq!(
            acts.len(),
            manage(&status(State::Running, None).tools).len()
        );
    }

    fn waits(until: Instant) -> Vec<Waiting> {
        let mut w = Vec::new();
        // Two clicks.
        wait_for(&mut w, "floor", until);
        wait_for(&mut w, "floor", until);
        w
    }

    #[test]
    fn a_tool_that_waits_is_opened_once_when_it_runs() {
        let later = Instant::now() + std::time::Duration::from_secs(60);
        let mut w = waits(later);
        assert!(ready(&mut w, &status(State::Stopped, None)).is_empty());
        assert!(ready(&mut w, &status(State::Starting, None)).is_empty());
        assert_eq!(ready(&mut w, &status(State::Running, None)), ["floor"]);
        assert!(w.is_empty());
        for (state, until) in [(State::Refused, later), (State::Starting, Instant::now())] {
            let mut w = waits(until);
            assert!(ready(&mut w, &status(state, None)).is_empty() && w.is_empty());
        }
    }

    #[test]
    fn a_tool_stopped_on_its_way_up_is_not_opened_later() {
        let mut w = waits(Instant::now() + std::time::Duration::from_secs(60));
        for state in [
            State::Starting,
            State::Stopping,
            State::Stopped,
            State::Running,
        ] {
            assert!(ready(&mut w, &status(state, None)).is_empty(), "{state:?}");
        }
    }

    #[test]
    fn rows_do_not_move_when_a_tool_changes() {
        let rows = |s| {
            menu(&status(s, None))
                .iter()
                .map(|e| e.children.len())
                .collect::<Vec<_>>()
        };
        for s in [
            State::GaveUp,
            State::Stopped,
            State::Stopping,
            State::Missing,
        ] {
            assert_eq!(rows(s), rows(State::Running), "{s:?}");
        }
    }
}
