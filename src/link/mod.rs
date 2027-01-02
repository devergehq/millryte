//! The encrypted link between two Macs: joining, approving, removing, and staying connected (DEV-1993).
//!
//! One Mac keeps the records, and others join it. The link is QUIC, straight from Mac to Mac, and no server is asked for
//! anything. What is said over it once it is there is in docs/mac-agreement.md.
//!
//! | File | What |
//! |---|---|
//! | `keep.rs` | This Mac's key, its mode, and the Macs that are approved |
//! | `moves.rs` | The steps of a move of the records, which decide who has them |
//! | `net.rs` | The encrypted connection, and whose key is at the other end |
//! | `number.rs` | The number on both screens |
//! | `places.rs` | How many at once, and how many of them from one |
//! | `wire.rs` | The lines that go over it, and the rule for versions |
//! | `find.rs` | The other Mac by its name, and what macOS allows |
//! | `records.rs` | The Mac with the records: who gets in |
//! | `joined.rs` | The Mac that joins, and stays joined |
//! | `streams.rs` | Calls: a stream for each, on both Macs |
//! | `back.rs` | Questions of the Mac with the records about the sessions of a joined one |
//! | `carry.rs` | The lines by which two Macs move the records, and the copy |
//! | `words.rs` | Every text about it |
//!
//! **A Mac in normal mode opens nothing.** Without `mac.json` there is not even a thread for it. This Mac listens only while the user
//! lets another one join, or while at least one is approved (`State::listens`).
//!
//! **Only the menu may change anything here**: let a Mac join, approve, remove, join, leave. The `millryte` command and the socket
//! (src/control.rs) can only read the state, because any program and any agent can use them.

mod asked;
pub mod find;
mod giving;
mod joined;
pub mod keep;
pub mod moves;
pub mod net;
mod number;
pub(crate) mod places;
mod records;
pub mod speaks;
pub mod steps;
mod streams;
mod taking;
pub mod wire;
pub mod words;

use crate::across::link::{Answers, Calls};
use crate::across::wired::Wired;
use crate::config::Config;
use crate::move_lines::Steps;
use crate::old_records::Old;
use crate::own::{self, Own};
use crate::role;
use crate::supervisor::Supervisor;
use crate::update::healthy::Time;
use crate::update::Patience;
use keep::{Book, Found, Mac, Role};
use moves::{Kind, Moves, Peer};
use net::{Endpoint, Id, Key, Lets};
use places::Places;
use quinn::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, OnceLock, RwLock, TryLockError};
use std::time::Duration;
pub use streams::{carry, Handle};
use streams::{News, Way};
use tokio::sync::{watch, Notify};

/// Where the Mac with the records listens. Not in the table of tools: a Millryte that updates reads the new one's table, and refuses a
/// field that it does not know.
pub const PORT: u16 = 47_341;

/// The waits, in one place, so that a test can shorten them.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// How long another Mac may ask to join after a click.
    pub window: Duration,
    /// How long two people have to compare a number.
    pub people: Duration,
    /// How long the other end may take for a line.
    pub line: Duration,
    /// How long a Mac that joins may take from its approval until `mac.json` is written: calls end, the tools stop, and its own records
    /// are counted. After that it does not join.
    pub aside: Duration,
    /// How long the other one waits to hear what came of it. Longer than `aside`, for what is on its way.
    pub waits: Duration,
    /// How long macOS may take to find a name on the network.
    pub look: Duration,
    /// How long a Mac that joins tries again and again. While macOS asks the user about the local network, it can say nothing at all, or
    /// no before the user has answered (Apple's TN3179).
    pub look_on: Duration,
    /// Without a sign of life for so long, the other Mac cannot be reached.
    pub silence: Duration,
    /// Between two tries. It doubles, up to the second one.
    pub again: Duration,
    pub again_at_most: Duration,
}

impl Default for Pace {
    fn default() -> Pace {
        let s = Duration::from_secs;
        Pace {
            window: s(600),
            people: s(300),
            line: s(10),
            aside: s(100),
            waits: s(120),
            look: s(5),
            look_on: s(120),
            silence: s(15),
            again: s(1),
            again_at_most: s(30),
        }
    }
}

impl Pace {
    /// How long the calls of other Macs on this one may take to end, before this one joins. Those that still run get five seconds of it. It
    /// counts as part of `aside`.
    fn ready(&self) -> Duration {
        self.line * 7 / 10
    }
}

/// What a Mac that joins has to send first, for tests that play one.
pub fn commitment(joining: &Id, records: &Id, value: &[u8; 32]) -> String {
    wire::hex(&number::commitment(joining, records, value))
}

/// How often another Mac may get as far as a number in one window. Each time is one guess in a million for somebody in the middle.
const ATTEMPTS: u32 = 10;
/// Numbers that can be on the screen at the same time.
const AT_ONCE: usize = 3;

pub struct With {
    pub home: PathBuf,
    /// The user's own app. Another one may also use `localhost` and a port of its own.
    pub real: bool,
    pub port: u16,
    pub pace: Pace,
    /// Which addresses are in the home network: `find::at_home`, except in a test.
    pub near: fn(Ipv4Addr) -> bool,
    /// What this Mac is called. Only asked when another one is to hear it.
    pub name: Box<dyn Fn() -> String + Send + Sync>,
    /// The versions of the tools, for the hello.
    pub tools: Box<dyn Fn() -> BTreeMap<String, String> + Send + Sync>,
    /// Who sends calls and answers them. Without it, no call is taken.
    pub calls: Option<Box<dyn Calls>>,
    /// Holds everything still that uses the tools' data, runs this, and lets all go on: see `role::change`. An error says why it was not
    /// run. **It can take most of a minute, so never with the lock of the link held.**
    pub still: Still,
    /// This Mac's own records, which are set aside while it has joined another one. Without it there are none.
    pub own: Option<Box<dyn Own>>,
    /// What moves the records to another Mac. Without it nothing about that is said or heard, and each stream goes where it always went.
    pub moving: Option<carry::Moving>,
}

pub type Still = Box<dyn Fn(&mut (dyn FnMut() + Send)) -> Result<(), String> + Send + Sync>;

/// What the menu and `millryte status` say. `None` in their place: this Mac is in normal mode, and nothing is going on.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LinkStatus {
    /// Another Mac could connect now.
    pub listens: bool,
    /// Minutes in which another Mac can still ask to join, and the name that has to be entered there.
    pub letting: Option<(u64, String)>,
    pub asking: Vec<Asking>,
    pub macs: Vec<Approved>,
    /// This Mac is on its way to join one.
    pub joining: Option<Joining>,
    pub joined: Option<Joined>,
    /// What does not work, in a sentence.
    pub wrong: Option<String>,
    /// That sentence is about something that is still so. The user cannot put it away, and it goes by itself.
    #[serde(default)]
    pub stays: bool,
    /// Its list cannot be read, so nothing can be begun.
    #[serde(default)]
    pub broken: bool,
    /// Another program has the port, so nobody can connect although `listens` says so.
    #[serde(default)]
    pub port_taken: bool,
    /// This Mac's own records, while it has joined another one.
    #[serde(default)]
    pub old: Option<Old>,
    /// It is putting them back, and has not left yet.
    #[serde(default)]
    pub leaving: bool,
}

/// What came of a click that answers a question.
#[derive(Debug, Clone, PartialEq)]
pub enum Answered {
    InTime,
    /// The question was gone, and nothing has come of it.
    Over,
    /// The Mac with this name is approved already, or this Mac has joined it. The click has not changed that.
    Already(String),
}

impl LinkStatus {
    /// Somebody waits for the user, or something does not work.
    pub fn needs_attention(&self) -> bool {
        let asks = matches!(self.joining, Some(Joining::Compare { .. }));
        let stuck = self
            .joined
            .as_ref()
            .is_some_and(|j| j.state.needs_attention());
        let waits = self.old.as_ref().is_some_and(Old::is_unfinished);
        self.wrong.is_some()
            || asks
            || waits
            || stuck
            || self.asking.iter().any(|a| !a.waits_for_other && !a.adding)
    }
}

/// A Mac that wants to be let in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Asking {
    /// Says which question a click answers. The next one from the same Mac has another.
    pub ticket: u64,
    pub name: String,
    pub number: String,
    /// The user here has said yes, and the one at the other Mac has not yet.
    pub waits_for_other: bool,
    /// Both have. The tools stop for a moment, so that they learn which Mac they are on.
    #[serde(default)]
    pub adding: bool,
    /// A Mac with this name is approved already. It may be another one.
    pub same_name: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approved {
    pub id: String,
    pub name: String,
    pub connected: bool,
    pub sign_off: bool,
    /// Which approval it is on the list by: the ticket of that question, or 0 for one from before the app began. A click is for this one,
    /// and not for the entry that the same Mac has after it has joined again.
    #[serde(default)]
    pub approval: u64,
    /// It connects, and its version does not fit: which Mac to update.
    pub versions: Option<Update>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Update {
    This,
    Other,
    /// Nobody can tell.
    Unknown,
}

impl Update {
    fn of(f: wire::Fit) -> Option<Update> {
        match f {
            wire::Fit::Fits(_) => None,
            wire::Fit::UpdateThis => Some(Update::This),
            wire::Fit::UpdateOther => Some(Update::Other),
            wire::Fit::Unknown => Some(Update::Unknown),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "step")]
pub enum Joining {
    /// Looking for it, and connecting.
    Looking {
        host: String,
        /// Why it is still not there after the first try: `Nobody`, `NoAnswer` or `NotAllowed`. macOS may still be asking the user about
        /// the local network then.
        #[serde(default)]
        so_far: Option<NotJoined>,
    },
    /// Does the other Mac show this number?
    Compare { name: String, number: String },
    /// Approved. The tools stop, and this Mac's own records are counted and set aside.
    SettingAside { name: String, number: String },
    /// Yes. Now the user has to approve it there.
    Waiting { name: String, number: String },
    /// It did not come to anything.
    Failed { host: String, why: NotJoined },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotJoined {
    /// No Mac has answered to this name. **It can also be that macOS did not let Millryte look**, and has not said so.
    Nobody,
    /// The name leads to a Mac, and nothing answers there. **Here, too, it can be macOS.**
    NoAnswer,
    /// macOS does not let Millryte onto the local network.
    NotAllowed,
    /// The Mac is there, and does not let one join at the moment.
    NotLetting,
    /// The name leads to this Mac.
    Itself,
    Versions(Update),
    /// The user said no there, or here.
    Refused,
    /// The link was cut, or nobody answered in time.
    Cut,
    /// The other end did not keep to the agreement. It could be somebody in the middle.
    Wrong,
    /// It could not be saved, here or there.
    NotSaved(String),
    /// This Mac's own records could not be set aside, and why.
    OwnRecords(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Joined {
    pub name: String,
    pub host: String,
    pub state: LinkState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    Connecting,
    Connected,
    CannotReach,
    /// macOS does not let Millryte onto the local network.
    NotAllowed,
    /// Another Mac has the name now, or the other one has a new key.
    AnotherMac,
    /// It does not let this Mac in any more.
    Removed,
    Versions(Update),
    /// This Mac's key is gone or from another Mac.
    JoinAgain,
}

impl LinkState {
    /// Not while the other Mac cannot be reached: a laptop away from home is that all day, and it comes back by itself.
    pub fn needs_attention(self) -> bool {
        use LinkState::*;
        !matches!(self, Connecting | Connected | CannotReach)
    }
}

/// While the user lets another Mac join.
struct Window {
    until: Duration,
    attempts: u32,
    /// Whom the user has refused. They have to wait for the next time.
    refused: BTreeSet<String>,
}

struct Ask {
    shown: Asking,
    /// All of it, for the list. Not on the screen before the number was compared.
    name: String,
    id: String,
    until: Duration,
    /// The user's answer, for the connection that waits for it.
    answer: watch::Sender<Option<bool>>,
}

/// An approved Mac that is connected.
struct Open {
    conn: Connection,
    /// Which Millryte it has, from its hello.
    millryte: String,
    fits: Option<Update>,
    said_hello: bool,
    /// What `State::only_moves` said when it came. Its streams, what it hears in the hello and its place all follow from that.
    only_moves: bool,
}

/// A Mac that has to hear how a move ended, and that nothing else connects to this one. See `Moves::to_tell`.
struct Tell {
    to: Peer,
    stop: Arc<Notify>,
    /// While it is connected, with the version of Millryte there.
    conn: Option<(Connection, String)>,
}

// There is one of it.
#[allow(clippy::large_enum_variant)]
enum Mode {
    /// Never joined and nobody let in.
    Normal,
    Known(Box<Book>, Key),
    JoinAgain(Box<Book>),
    /// `mac.json`, the key or `moves.json` cannot be read, or they do not fit together, so nobody knows. Nothing is opened. With the sentence for
    /// the user.
    Broken(String),
}

struct State {
    mode: Mode,
    /// The lines of `moves.json`. They stand beside the mode, because they count more than it.
    moves: Moves,
    /// What is so about a move and does not stand in a line.
    steps: steps::Now,
    window: Option<Window>,
    asking: Vec<Ask>,
    tickets: u64,
    /// Goes up each time the user begins or stops letting Macs join.
    lettings: u64,
    /// Goes up with each attempt of this Mac to join.
    joins: u64,
    open: BTreeMap<String, Open>,
    joining: Option<Joining>,
    /// The user's answer about the number, for the task that joins.
    same: Option<watch::Sender<Option<bool>>>,
    link: LinkState,
    /// The connection to the Mac with the records.
    up: Option<Connection>,
    /// The version of Millryte there.
    up_millryte: String,
    /// The Mac with the records, which is about to give them to this one, and until when it may connect here.
    awaited: Option<(String, Duration)>,
    /// By the id of the Mac.
    tells: BTreeMap<String, Tell>,
    /// What is so already and not on the disk yet: a Mac was removed, or may not sign off any more. At the next start it would be as before,
    /// so nothing else takes the place of these sentences until it is saved. Each with the id of its Mac.
    unsaved: Vec<(String, String)>,
    /// The last save has not said that all is well, so the app saves again every second. Read back, the file can say what it should, and the
    /// one before can still return after a power cut.
    unsure: bool,
    /// Its socket is open. The greeting waits for that, because it tells another Mac to come now.
    hears: watch::Sender<bool>,
    /// Ends what listens, or what keeps this Mac connected.
    stop_listening: Option<Arc<Notify>>,
    stop_greeting: Option<Arc<Notify>>,
    stop_link: Option<Arc<Notify>>,
    /// What listening came to.
    port_wrong: Option<String>,
    /// Why no agent is told of anything at the moment. Whoever answers calls says it.
    not_told: Option<String>,
    /// The last thing that did not work after a click.
    wrong: Option<String>,
    /// The questions that have led to an approval, and the id of the Mac.
    approved_by: Vec<(u64, String)>,
    /// The number that was compared when this Mac joined.
    joined_by: Option<String>,
    /// Which Mac this one was joined to when the app began to end. The mode does not say it any more, and `mac.json` still does.
    was_joined: Option<String>,
    /// This Mac's own records, while it has joined another one.
    old: Option<Old>,
    leaving: bool,
}

impl State {
    fn book(&self) -> Option<&Book> {
        match &self.mode {
            Mode::Known(b, _) | Mode::JoinAgain(b) => Some(b),
            _ => None,
        }
    }

    /// The id of the Mac that this one is joined to, unless it was removed there. In `JoinAgain` it is joined to nobody: the other Mac knows
    /// it by a key that is gone.
    fn joined_to(&self) -> Option<&str> {
        match &self.mode {
            Mode::Broken(_) => self.was_joined.as_deref(),
            Mode::Known(b, _) => {
                let to = b.records.as_ref()?;
                (!to.removed).then_some(to.id.as_str())
            }
            Mode::Normal | Mode::JoinAgain(_) => None,
        }
    }

    fn role(&self) -> Role {
        self.book().map_or(Role::Records, |b| b.role)
    }

    fn is_joined(&self) -> bool {
        self.book().is_some_and(|b| b.role == Role::Joined)
    }

    fn joined(&self) -> Option<Joined> {
        self.book()?.records.as_ref().map(|r| Joined {
            name: r.name.clone(),
            host: r.host.clone(),
            state: match self.mode {
                Mode::JoinAgain(_) => LinkState::JoinAgain,
                _ => self.link,
            },
        })
    }

    /// The records are being moved from or to this Mac.
    fn is_moving(&self) -> bool {
        self.steps.is_open() || self.book().is_some_and(|b| self.moves.is_open(b))
    }

    /// Why this Mac can neither join another one nor leave the one that it has joined.
    fn in_the_way(&self) -> Option<&'static str> {
        let lines = self.moves.in_the_way(self.book());
        lines.or(self.steps.is_open().then_some(words::NOT_WHILE_MOVING))
    }

    /// The Macs that may connect to this one: also while it gives its records away, and afterwards, until they have followed.
    fn let_in(&self) -> Vec<Mac> {
        let Mode::Known(b, _) = &self.mode else {
            return vec![];
        };
        if b.role == Role::Records {
            return b.macs.clone();
        }
        match (&b.records, self.moves.last()) {
            // One that has joined yet another Mac since cannot say where the records are now.
            (Some(r), Some(last)) if r.id == last.other.id => self.moves.let_in(),
            _ => vec![],
        }
    }

    /// The one rule for when this Mac can be reached from the network. **It goes on without a gap when the records move away**: the other Macs
    /// ask here where they are.
    fn listens(&self) -> bool {
        match &self.mode {
            Mode::Known(b, _) => {
                let asked = self.window.is_some() || !self.asking.is_empty();
                b.role == Role::Records && asked
                    || !self.let_in().is_empty()
                    || self.awaited.is_some()
            }
            _ => false,
        }
    }

    /// The one rule for when this Mac connects to the one in `records`. One that is giving its records away does so only once they are given:
    /// before that the other Mac connects here.
    fn connects(&self) -> bool {
        match &self.mode {
            Mode::Known(b, _) => {
                // Nor one that has gone back, until `mac.json` says so.
                let own = |l: &moves::Line| matches!(l.kind, Kind::Gives | Kind::Undone);
                let gives = self.moves.last().is_some_and(own);
                b.role == Role::Joined && !gives
            }
            _ => false,
        }
    }

    /// Whether that Mac is let in on the link. "Not approved" is only said by a Mac that has its records and knows its list.
    fn lets(&self, id: &str) -> Lets {
        match &self.mode {
            _ if self.let_in().iter().any(|m| m.id == id) => Lets::In,
            // Only for what it may say about a move: see `State::only_moves`.
            Mode::Known(b, _) if self.awaits(id) || self.moves.may_say(b, id).is_some() => Lets::In,
            Mode::Known(b, _) if b.role == Role::Records => Lets::NotApproved,
            _ => Lets::NotNow,
        }
    }

    fn awaits(&self, id: &str) -> bool {
        let is = |(mac, until): &(String, Duration)| mac == id && now() < *until;
        self.awaited.as_ref().is_some_and(is)
    }

    /// Whether that Mac may use the records here. Not the same as `lets`: while they move, nobody may.
    fn approved(&self, id: &str) -> bool {
        matches!(&self.mode, Mode::Known(b, _) if b.role == Role::Records && b.macs.iter().any(|m| m.id == id))
    }

    fn shown(&self) -> Option<LinkStatus> {
        let s = self;
        if matches!(s.mode, Mode::Normal) && s.joining.is_none() && s.wrong().is_none() {
            return None;
        }
        let wrong = match &s.mode {
            Mode::Broken(why) => Some(why.clone()),
            _ => s.wrong().or(s.port_wrong.clone()).or(s.not_told.clone()),
        };
        let broken = matches!(s.mode, Mode::Broken(_));
        let port_taken = s.port_wrong.is_some();
        let mut now_is = LinkStatus {
            listens: s.listens(),
            wrong,
            stays: broken
                || !s.unsaved.is_empty()
                || s.wrong.is_none() && (port_taken || s.not_told.is_some()),
            broken,
            port_taken,
            joining: s.joining.clone(),
            asking: s.asking.iter().map(|a| a.shown.clone()).collect(),
            ..LinkStatus::default()
        };
        now_is.letting = s.window.as_ref().map(|w| {
            let left = w.until.saturating_sub(now()).as_secs().div_ceil(60);
            (left, find::my_host().unwrap_or_default())
        });
        if let Some(b) = s.book() {
            now_is.macs = b
                .macs
                .iter()
                .map(|m| {
                    let open = s.open.get(&m.id);
                    Approved {
                        id: m.id.clone(),
                        name: m.name.clone(),
                        connected: open.is_some_and(|o| o.said_hello && o.fits.is_none()),
                        sign_off: m.sign_off,
                        approval: s.approval(&m.id),
                        versions: open.and_then(|o| o.fits),
                    }
                })
                .collect();
            now_is.joined = s.joined();
        }
        if s.is_joined() {
            now_is.old = s.old.clone();
            now_is.leaving = s.leaving;
        }
        let quiet = LinkStatus::default();
        // Once joined by somebody, and by nobody any more: that is normal again.
        (now_is != quiet).then_some(now_is)
    }

    fn asked(&mut self, ticket: u64) -> Option<&mut Ask> {
        self.asking.iter_mut().find(|a| a.shown.ticket == ticket)
    }

    /// The user has seen it. What is not saved stays: see `unsaved`.
    fn put_away(&mut self) {
        self.wrong = None;
    }

    /// What is not saved, and behind it the last thing that did not work.
    fn wrong(&self) -> Option<String> {
        let unsaved = self.unsaved.iter().map(|(_, warning)| warning);
        let all: Vec<&str> = unsaved.chain(&self.wrong).map(|w| &**w).collect();
        (!all.is_empty()).then(|| all.join(" "))
    }

    /// Writes down what is so already. If that does not work, the app tries again every second, and says `warning` until it has.
    fn save_or_warn(&mut self, i: &Inner, id: &str, what: &str, warning: String) {
        let Some(new) = self.book().cloned() else {
            return;
        };
        match i.on_disk(self, || keep::save(&i.with.home, &new)) {
            Ok(()) => self.all_saved(),
            Err(e) => {
                crate::tell!("millryte: {what} was not saved: {e}");
                self.unsure = true;
                let warning = (id.to_owned(), warning);
                if !self.unsaved.contains(&warning) {
                    self.unsaved.push(warning);
                }
            }
        }
    }

    fn all_saved(&mut self) {
        self.unsaved.clear();
        self.unsure = false;
    }

    /// This Mac is as the user wants it now, so what was said about it before is not true any more. The others' sentences stay.
    fn no_warning(&mut self, id: &str) {
        self.unsaved.retain(|(mac, _)| mac != id);
    }

    fn is_free(&self) -> bool {
        self.role() == Role::Records && !matches!(self.mode, Mode::Broken(_))
    }

    /// The ticket of the last question that this Mac was approved by, since the app began.
    fn approval(&self, id: &str) -> u64 {
        let last = self.approved_by.iter().rev().find(|(_, mac)| mac == id);
        last.map_or(0, |(ticket, _)| *ticket)
    }

    /// Like `keep`, for what the user must not be told wrongly. An error can come after the file has changed, and then the next start
    /// would do what nobody was told. Only the very list that was to be written counts. An older one can have the same Macs too, and
    /// others that were removed since. While the app ends there is no new one, and nothing begins again.
    fn keep_or_find(&mut self, i: &Inner, change: impl FnOnce(&mut Book)) -> std::io::Result<()> {
        let mut new = None;
        let saved = self.keep(i, |b| {
            change(b);
            new = Some(b.clone());
        });
        saved.or_else(|e| {
            let there = new.filter(|new| keep::is_saved(&i.with.home, new));
            match (&mut self.mode, there) {
                (Mode::Known(b, _), Some(new)) => {
                    **b = new;
                    self.unsure = true;
                    Ok(())
                }
                _ => Err(e),
            }
        })
    }

    /// Change what is kept. Nothing has changed if it cannot be saved.
    fn keep(&mut self, i: &Inner, change: impl FnOnce(&mut Book)) -> std::io::Result<()> {
        let Mode::Known(b, _) = &self.mode else {
            return Err(std::io::Error::other("this Mac's settings cannot be used"));
        };
        let mut new = b.clone();
        change(&mut new);
        if new.role != b.role {
            return Err(std::io::Error::other("only `take_role` changes the role"));
        }
        i.on_disk(self, || keep::save(&i.with.home, &new))?;
        if let Mode::Known(b, _) = &mut self.mode {
            *b = new;
        }
        // The whole list is there now.
        self.all_saved();
        Ok(())
    }
}

/// Why the role has not changed.
enum Written {
    /// All is as before. With a line that was taken back: what the two files say now.
    Not(std::io::Error, Option<Box<(Book, Moves)>>),
    /// Nobody can tell what the files say. The next start looks again.
    Unclear(std::io::Error),
}

/// What was so when saving began.
struct Before {
    shown: Option<LinkStatus>,
    is_free: bool,
    road: Way,
}

/// For what can take seconds: a busy disk, or the lock of somebody who waits for it. The link has two threads, and what else they do
/// goes on meanwhile.
fn aside<T>(f: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor::MultiThread};
    match Handle::try_current() {
        Ok(h) if h.runtime_flavor() == MultiThread => tokio::task::block_in_place(f),
        _ => f(),
    }
}

struct Inner {
    with: With,
    /// Held while `mac.json` is written for the first time. A second approval then waits, and finds it there.
    first: Mutex<()>,
    state: Mutex<State>,
    /// Only while something is written to the disk.
    before: Mutex<Option<Before>>,
    /// Held for reading while a call is noted, and for writing by a click that takes a Mac off the list or changes what it may do. A Mac that
    /// joins again gets a new entry without it: both users have just agreed to that. Always taken before `state`.
    noting: RwLock<()>,
    /// Only once something needs the network.
    runtime: OnceLock<tokio::runtime::Runtime>,
    /// Tasks that hold a socket.
    running: AtomicUsize,
    /// The Mac has woken up.
    woke: Notify,
    /// The app is ending. The role stays, and nobody is let in any more. The connections are still there for the last answers, and a Mac
    /// can still be removed.
    quits: AtomicBool,
    /// Nothing is served any more, and the connections are closed.
    ended: AtomicBool,
    /// Held by `shut_down`, so that a second one waits for the first.
    shutting: Mutex<()>,
    /// Somebody is trying again to set this Mac's own records aside.
    repairing: AtomicBool,
    /// Goes up when the role changes.
    roles: Arc<AtomicU64>,
    /// With the number from `roles` that it is for.
    answers: Mutex<Option<(u64, Arc<dyn Answers>)>>,
    news: Mutex<Option<mpsc::Sender<News>>>,
    /// The number of the next connection that brings calls. None is used again.
    connections: AtomicU64,
    /// Streams that are being answered.
    served: Arc<Places<String>>,
    /// See `With::moving`. There before anything listens or connects.
    steps: OnceLock<Arc<dyn Steps>>,
    /// Lines about a move that are being answered.
    move_lines: Arc<Places<String>>,
    /// Held while this Mac fetches a copy.
    fetching: Mutex<()>,
    /// Their answers, until they have arrived.
    sending: Arc<AtomicUsize>,
}

/// The link of this app. The menu holds one.
#[derive(Clone)]
pub struct Link(Arc<Inner>);

/// Goes on while the Mac sleeps. **It counts from the start of the Mac**, so it can be less than any limit here.
#[cfg(not(test))]
fn now() -> Duration {
    Time::now().all
}
#[cfg(test)]
use clock::now;

/// A test sets it forward, for its own thread. Setting back when something was is not the same: a Mac can have run for a minute only.
#[cfg(test)]
mod clock {
    use super::{Duration, Time};
    use std::cell::Cell;

    thread_local!(pub static AHEAD: Cell<Duration> = const { Cell::new(Duration::ZERO) });
    thread_local!(pub static STARTED: Cell<Option<Duration>> = const { Cell::new(None) });

    pub fn now() -> Duration {
        STARTED.get().unwrap_or_else(|| Time::now().all) + AHEAD.get()
    }
}

impl Link {
    /// The link of an app. A test copy has another port, so that it is never taken for the real one.
    pub(crate) fn of(config: &Config, tools: &Arc<Supervisor>) -> Link {
        let port = std::env::var("MILLRYTE_LINK_PORT").ok();
        let port = port.and_then(|p| p.parse().ok()).unwrap_or(PORT + 1);
        let own = Box::new(own::Records::of(config, tools));
        let calls = Box::new(Wired::of(config, tools));
        let moving = own::moves(config, tools);
        let tools = Arc::downgrade(tools);
        let (all, home) = (tools.clone(), config.home.clone());
        Link::start(With {
            still: Box::new(move |write| {
                let tools = all.upgrade().ok_or("Millryte is ending")?;
                role::change(&home, &tools, &Patience::default(), write)
            }),
            home: config.home.clone(),
            real: config.real,
            port: if config.real { PORT } else { port },
            pace: Pace::default(),
            near: find::at_home,
            name: Box::new(find::my_name),
            tools: Box::new(move || {
                let all = tools.upgrade().map(|t| t.status().tools);
                let all = all.unwrap_or_default().into_iter();
                all.filter_map(|t| Some((t.name, t.version?))).collect()
            }),
            calls: Some(calls),
            own: Some(own),
            moving: Some(moving),
        })
    }

    /// Reads what is kept, and takes up from there. In normal mode that is nothing at all.
    pub fn start(with: With) -> Link {
        // A new key comes before the lines: those of the old one count for nothing.
        let load = || {
            let found = keep::load(&with.home, &with.name);
            found.map_err(|e| (words::broken(&e.to_string()), e))
        };
        let found = load().and_then(|_| {
            let moves = keep::put_right(&with.home, &with.name)
                .and_then(|()| keep::moves(&with.home))
                .map_err(|e| (words::unclear(&e.to_string()), e))?;
            // It can be another one now, or there for the first time.
            Ok((load()?, moves))
        });
        let (mode, moves) = match found {
            Ok((Found::Nothing, moves)) => (Mode::Normal, moves),
            Ok((Found::Good(b, k), moves)) => (Mode::Known(b, k), moves),
            Ok((Found::JoinAgain(b), moves)) => (Mode::JoinAgain(b), moves),
            Err((text, e)) => {
                crate::tell!("millryte: no link to other Macs: {e}");
                (Mode::Broken(text), Moves::default())
            }
        };
        let link = Link(Arc::new(Inner {
            with,
            first: Mutex::new(()),
            state: Mutex::new(State {
                mode,
                moves,
                steps: steps::Now::begin(),
                window: None,
                asking: vec![],
                tickets: 0,
                lettings: 0,
                joins: 0,
                up: None,
                up_millryte: String::new(),
                awaited: None,
                tells: BTreeMap::new(),
                unsaved: vec![],
                unsure: false,
                hears: watch::Sender::new(false),
                stop_greeting: None,
                open: BTreeMap::new(),
                joining: None,
                same: None,
                link: LinkState::Connecting,
                stop_listening: None,
                stop_link: None,
                port_wrong: None,
                not_told: None,
                wrong: None,
                approved_by: vec![],
                joined_by: None,
                was_joined: None,
                old: None,
                leaving: false,
            }),
            before: Mutex::new(None),
            noting: RwLock::new(()),
            runtime: OnceLock::new(),
            running: AtomicUsize::new(0),
            woke: Notify::new(),
            quits: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            shutting: Mutex::default(),
            repairing: AtomicBool::new(false),
            roles: Arc::default(),
            answers: Mutex::new(None),
            news: Mutex::new(None),
            connections: AtomicU64::new(1),
            served: Places::new(streams::SERVED, streams::OF_ONE),
            steps: OnceLock::new(),
            move_lines: Places::new(carry::OF_ALL_MOVES, carry::OF_ONE_MOVE),
            fetching: Mutex::default(),
            sending: Arc::default(),
        }));
        if let Some(m) = &link.0.with.moving {
            // Without the lock on the state: they may look at it.
            let _ = link.0.steps.set((m.steps)(&link.handle()));
        }
        {
            let mut s = link.0.lock();
            link.0.called(&mut s);
            // Nobody can join yet, so nothing is being prepared.
            if let Some(own) = &link.0.with.own {
                own.tidy();
            }
            link.0.settle(&mut s);
            if s.is_joined() {
                link.0.news(News::Role);
                link.0.repair(&mut s);
            } else if let Some(b) = s.book() {
                link.0.news(News::Records);
                if !b.macs.is_empty() {
                    link.0.news(News::Wanted);
                }
            }
        }
        link
    }

    /// Never waits for the disk: see `Inner::on_disk`.
    pub fn status(&self) -> Option<LinkStatus> {
        self.0.look(State::shown, |b| b.shown.clone())
    }

    /// Whether this Mac may let others in or join one now. The menu offers it only then.
    pub fn is_free(&self) -> bool {
        self.0.look(State::is_free, |b| b.is_free)
    }

    /// Runs `f` only if this Mac is still approved, and as one step with that: it cannot be removed, and its right to sign off cannot
    /// change, before `f` has ended. `f` gets its name and whether it may sign off. For the number of a call, which has to be noted in that step.
    ///
    /// `f` can wait for the disk, so the link's lock is not held meanwhile: the menu and the other Macs go on. `noting` alone keeps the
    /// step whole, because `remove` and `set_sign_off` wait for it before they look at the list. A Mac that joins another
    /// one drops its whole list, and has `Calls::before_joining` for that. Several `f` can run at once. That a number is noted only once
    /// is not up to this lock but to whoever notes it.
    ///
    /// **`f` must not call this again.** It would wait for ever if a `remove` has come in between.
    pub fn while_approved<T>(&self, id: &str, f: impl FnOnce(&keep::Mac) -> T) -> Option<T> {
        let _noting = self.0.noting.read().unwrap();
        let mac = {
            let s = self.0.lock();
            if !s.approved(id) {
                return None;
            }
            s.book()?.macs.iter().find(|m| m.id == id)?.clone()
        };
        Some(f(&mac))
    }

    /// For the end of the app. First the calls of the other Macs end and their answers go out, for seven seconds at most. Then everything
    /// that this link has open is closed, within a second. In normal mode there is only the second step.
    pub fn shut_down(&self) {
        let _one = self.0.shutting.lock().unwrap();
        let mut s = self.0.lock();
        let first = !self.0.quits.swap(true, SeqCst);
        if first && !matches!(s.mode, Mode::Normal) {
            // Whoever is joining here, or is about to be let in, hears that at once.
            s.stop_joining();
            s.stop_letting();
            self.0.settle(&mut s);
            drop(s);
            self.0.end_calls();
            s = self.0.lock();
        }
        self.0.ended.store(true, SeqCst);
        let stops = [
            s.stop_listening.take(),
            s.stop_greeting.take(),
            s.stop_link.take(),
        ];
        std::mem::take(&mut s.tells)
            .values()
            .for_each(|t| t.stop.notify_one());
        stops.iter().flatten().for_each(|stop| stop.notify_one());
        // For a join that ends with this: see `goodbye`. Not if this is called again, when nobody knows it any more.
        if let Some(to) = s.joined_to().map(str::to_owned) {
            s.was_joined = Some(to);
        }
        // Nothing starts again, and this Mac does not join another one while its tools end.
        s.mode = Mode::Broken(words::broken("Millryte is ending"));
        s.joining = None;
        s.same = None;
        drop(s);
        if let Some(r) = self.0.runtime.get() {
            let all_gone = async {
                while self.0.running.load(SeqCst) > 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            r.block_on(async { tokio::time::timeout(Duration::from_secs(1), all_gone).await })
                .ok();
        }
    }

    /// As when the Mac has woken up. For tests, which cannot put it to sleep.
    pub fn woke(&self) {
        self.0.woke.notify_waiters();
    }

    /// Put away what did not work, once the user has seen it.
    pub fn seen(&self) {
        let mut s = self.0.lock();
        s.put_away();
        if matches!(s.joining, Some(Joining::Failed { .. })) {
            s.joining = None;
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // The last one to hold it can be a task of its own, and a runtime that ends there panics.
        if let Some(r) = self.runtime.take() {
            r.shutdown_background();
        }
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        match self.state.try_lock() {
            Ok(s) => s,
            Err(_) => aside(|| self.state.lock().unwrap()),
        }
    }

    /// Everything that is written with the lock held goes through here. The lock stays, so that checking and writing are one step, and
    /// `look` answers meanwhile.
    fn on_disk<T>(&self, s: &State, write: impl FnOnce() -> T) -> T {
        *self.before.lock().unwrap() = Some(Before {
            shown: s.shown(),
            is_free: s.is_free(),
            road: s.way(),
        });
        let done = write();
        *self.before.lock().unwrap() = None;
        done
    }

    /// What is so now, or while something is being saved, what was so when that began. The menu stands still if this waits for the disk.
    fn look<T>(&self, now: impl Fn(&State) -> T, before: impl Fn(&Before) -> T) -> T {
        loop {
            match self.state.try_lock() {
                Ok(s) => return now(&s),
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Poisoned(_)) => return now(&self.lock()),
            }
            if let Some(b) = &*self.before.lock().unwrap() {
                return before(b);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// **The only place where this Mac's role changes**: it has joined another one, or uses its own records again. On the disk first, and
    /// nothing has changed if that fails. **Only while all is held still** (`own`): the tools are stopped, and the update waits.
    ///
    /// Where the records have ever moved, a line of `moves.json` comes first, or this Mac could never join a third one. If `mac.json` cannot be
    /// written after it, **another line takes it back**. If that cannot be written either, nobody knows the role, and nothing is given out.
    fn take_role(self: &Arc<Self>, s: &mut State, mut b: Book, key: Key) -> std::io::Result<()> {
        if self.quits.load(SeqCst) {
            return Err(std::io::Error::other("Millryte is ending"));
        }
        b.no_promise();
        let home = &self.with.home;
        // Written again every second, until that is no error.
        let unsure = std::cell::Cell::new(false);
        let written = self.on_disk(s, || {
            let files = keep::writing();
            // An error can come after the file has changed, and then the next start would do what nobody was told. What is there counts.
            let save = |b: &Book| {
                let saved = files.save_surely(home, b);
                saved.or_else(|e| match files.is_saved(home, b) {
                    true => {
                        unsure.set(true);
                        Ok(())
                    }
                    false => Err(e),
                })
            };
            let no = |e| Written::Not(e, None);
            if !moves::is_there(home).map_err(no)? {
                return save(&b).map(|()| None).map_err(no);
            }
            // A Mac with a new key has no lines yet.
            let same_mac = s.book().is_some_and(|old| old.id == b.id);
            let known = if same_mac {
                s.moves.clone()
            } else {
                Moves::default()
            };
            let line = moves::Line::of_role(&b, s.book()).map_err(no)?;
            let add = |known: &Moves, line: &moves::Line| match files.add(home, known, line) {
                Err(moves::NotAdded::Unsure(e)) => match files.make_sure(home, known, line) {
                    Ok(Some(now)) => Ok(now),
                    Ok(None) => Err(Written::Not(e, None)),
                    Err(e) => Err(Written::Unclear(e)),
                },
                Err(moves::NotAdded::No(e)) => Err(Written::Not(e, None)),
                Ok(now) => Ok(now),
            };
            let now = add(&known, &line)?;
            b.set_line(&line.named());
            let Err(e) = save(&b) else {
                return Ok(Some(now));
            };
            // As it was.
            let back = s.book().cloned().map(|mut old| {
                let line = moves::Line::of_role(&old, Some(&b)).ok()?;
                let now = add(&now, &line).ok()?;
                old.set_line(&line.named());
                save(&old).ok()?;
                Some((old, now))
            });
            match back.flatten() {
                Some(was) => Err(Written::Not(e, Some(Box::new(was)))),
                None => Err(Written::Unclear(e)),
            }
        });
        s.unsure |= unsure.get();
        match written {
            Ok(Some(moves)) => s.moves = moves,
            Ok(None) => {}
            Err(Written::Not(e, was)) => {
                if let (Some(was), Mode::Known(b, _) | Mode::JoinAgain(b)) = (was, &mut s.mode) {
                    (**b, s.moves) = *was;
                }
                return Err(e);
            }
            Err(Written::Unclear(e)) => {
                s.mode = Mode::Broken(words::unclear(&e.to_string()));
                self.settle(s);
                return Err(e);
            }
        }
        // Joined to the same Mac again: it has just approved this one, so nobody leaves.
        let same = |r: &keep::Records| b.records.as_ref().is_some_and(|n| n.id == r.id);
        let stays = s.book().and_then(|b| b.records.as_ref()).is_some_and(same);
        let why = if stays {
            wire::why::DONE
        } else {
            wire::why::LEFT
        };
        s.mode = Mode::Known(Box::new(b), key);
        s.joined_by = match s.joining.take() {
            Some(Joining::Waiting { number, .. } | Joining::SettingAside { number, .. }) => {
                Some(number)
            }
            _ => None,
        };
        s.same = None;
        // Said before the task that holds it ends: that one says only that it is done, and the other Mac would keep this one on its list.
        if let Some(c) = s.up.take() {
            c.close(wire::code(why), b"");
        }
        // What kept it connected to the one before.
        if let Some(old) = s.stop_link.take() {
            old.notify_one();
        }
        self.roles.fetch_add(1, SeqCst);
        self.news(News::Role);
        Ok(())
    }

    /// This Mac has joined another one, and its own records may not all be set aside: the app was killed, or a program has a store open. It
    /// goes on until they are. Everything else works meanwhile, and nothing is ended for it.
    ///
    /// **Not while the records move.** The folders are then in other places on purpose, and what has come would be set aside.
    fn repair(self: &Arc<Self>, s: &mut State) {
        if s.is_moving() {
            return;
        }
        let Some((old, done)) = self.with.own.as_ref().and_then(|o| o.now()) else {
            return;
        };
        // What the last try has said is newer than what the disk can say.
        s.old.get_or_insert(old);
        if done || self.repairing.swap(true, SeqCst) {
            return;
        }
        let i = self.clone();
        std::thread::spawn(move || {
            while !i.set_aside_again() {
                let until = std::time::Instant::now() + own::AGAIN;
                while std::time::Instant::now() < until && !i.quits.load(SeqCst) {
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        });
    }

    /// One try. True if there is no more to do.
    fn set_aside_again(self: &Arc<Self>) -> bool {
        let (Some(own), false) = (&self.with.own, self.quits.load(SeqCst)) else {
            return true;
        };
        let still = |s: &State| s.is_joined() && !s.is_moving();
        let wanted = || still(&self.lock());
        // From before folders were set aside: it has none yet.
        let mut name = |archive: &str| {
            let mut s = self.lock();
            still(&s) && s.keep(self, |b| b.set_archive(archive)).is_ok()
        };
        let tried = own.set_aside(std::time::Instant::now() + own::TRY, &wanted, &mut name);
        let mut s = self.lock();
        if !still(&s) {
            // The user has left the other Mac meanwhile, the records move, or the app ends.
            self.repairing.store(false, SeqCst);
            return true;
        }
        let waits = match tried {
            Ok(Some(mut old)) => {
                // Asked again: the user can have tried to leave since, and that can have stopped halfway.
                let waits = old.waits.is_some() || own.now().is_some_and(|(_, done)| !done);
                if waits {
                    old.not_left = s.old.take().and_then(|o| o.not_left);
                }
                s.old = Some(old);
                waits
            }
            Ok(None) => true,
            Err(why) => {
                s.old.get_or_insert_default().waits = Some(why);
                true
            }
        };
        if !waits {
            self.repairing.store(false, SeqCst);
        }
        !waits
    }

    /// The name in `mac.json` stands on what this Mac's agents write, so it follows the one in System Settings.
    fn called(&self, s: &mut State) {
        // In normal mode macOS is not even asked.
        if !matches!(s.mode, Mode::Known(..)) {
            return;
        }
        let name = (self.with.name)();
        if !keep::file(&self.with.home).exists() {
            // Nobody has joined yet. Written here, the file would be there while the tools run without this Mac's id: see `approve`.
            if let Mode::Known(b, _) = &mut s.mode {
                b.name = name;
            }
            return;
        }
        if matches!(&s.mode, Mode::Known(b, _) if b.name != name) {
            if let Err(e) = s.keep(self, |b| b.name = name) {
                crate::tell!("millryte: this Mac's new name is not saved: {e}");
            }
        }
    }

    /// Makes what runs fit the state. After every change, and with the lock that the change was made under.
    fn settle(self: &Arc<Self>, s: &mut State) {
        match (s.listens(), &s.stop_listening) {
            (true, None) => {
                let stop = Arc::new(Notify::new());
                s.stop_listening = Some(stop.clone());
                self.spawn(records::listen(self.clone(), stop));
            }
            (false, Some(stop)) => {
                stop.notify_one();
                s.stop_listening = None;
                s.hears.send_replace(false);
                s.port_wrong = None;
            }
            _ => {}
        }
        match (s.window.is_some(), &s.stop_greeting) {
            (true, None) => {
                let stop = Arc::new(Notify::new());
                s.stop_greeting = Some(stop.clone());
                self.spawn(records::greet(self.clone(), stop));
            }
            (false, Some(stop)) => {
                stop.notify_one();
                s.stop_greeting = None;
                // With the other socket open, only this one can have been the reason.
                if *s.hears.borrow() {
                    s.port_wrong = None;
                }
            }
            _ => {}
        }
        match (s.connects(), &s.stop_link) {
            (true, None) => {
                let stop = Arc::new(Notify::new());
                s.stop_link = Some(stop.clone());
                s.link = LinkState::Connecting;
                self.spawn(joined::stay(self.clone(), stop));
            }
            (false, Some(stop)) => {
                stop.notify_one();
                s.stop_link = None;
            }
            _ => {}
        }
        // One that was here only because of a move is approved now. It comes again, as any other one, instead of keeping 16 streams for all its calls.
        for (id, o) in &s.open {
            if o.only_moves && !s.only_moves(id) {
                o.conn.close(wire::code(wire::why::DONE), b"");
            }
        }
        let to_tell = match &s.mode {
            Mode::Known(b, _) if self.can_move() && !self.quits.load(SeqCst) => s.moves.to_tell(b),
            _ => vec![],
        };
        s.tells.retain(|_, t| {
            let still = to_tell.iter().any(|(_, to)| *to == t.to);
            if !still {
                t.stop.notify_one();
            }
            still
        });
        for (_, to) in to_tell {
            if s.tells.contains_key(&to.id) {
                continue;
            }
            let (stop, id) = (Arc::new(Notify::new()), to.id.clone());
            let tell = Tell {
                to: to.clone(),
                stop: stop.clone(),
                conn: None,
            };
            s.tells.insert(id, tell);
            self.spawn(joined::tell(self.clone(), to, stop));
        }
    }

    fn spawn(self: &Arc<Self>, f: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut first = false;
        let r = self.runtime.get_or_init(|| {
            first = true;
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("link")
                .enable_all()
                .build()
                // As with any thread of the app: without it, macOS starts the app again.
                .expect("no threads for the link")
        });
        if first {
            r.spawn(each_second(Arc::downgrade(self)));
        }
        self.running.fetch_add(1, SeqCst);
        let i = self.clone();
        r.spawn(async move {
            f.await;
            i.running.fetch_sub(1, SeqCst);
        });
    }

    /// `only_moves`: the other Mac is there because of a move and for nothing else, so it does not hear which tools this one has.
    fn hello(&self, host: Option<String>, only_moves: bool) -> wire::Hello {
        let tools = match only_moves {
            true => BTreeMap::new(),
            false => (self.with.tools)(),
        };
        wire::Hello {
            speaks: self.speaks(),
            millryte: crate::version(),
            tools,
            host,
        }
    }

    /// In a test, this Mac can be from another time.
    fn speaks(&self) -> wire::Speaks {
        #[cfg(debug_assertions)]
        if !self.with.real {
            let said = std::fs::read(self.with.home.join("test-speaks")).ok();
            if let Some(s) = said.and_then(|t| serde_json::from_slice(&t).ok()) {
                return s;
            }
        }
        wire::SPEAKS
    }

    /// The one place where a socket for the link is made. With a port it also lets others in: those that are approved, and anybody while
    /// the user lets a Mac join. Everybody else is refused in the handshake, before anything of theirs is looked at.
    fn endpoint(self: &Arc<Self>, key: Key, port: Option<u16>) -> Result<Endpoint, String> {
        let me = Arc::downgrade(self);
        // The handshake asks this with a lock of its own connection held. Under our lock only connections that are made are touched.
        let may = move |id: &Id| {
            let Some(i) = me.upgrade() else {
                return Lets::NotNow;
            };
            let s = i.lock();
            match s.window {
                Some(_) => Lets::In,
                None => s.lets(&wire::hex(id.as_bytes())),
            }
        };
        let lets = port.map(|_| (&[wire::JOIN, wire::LINK][..], Arc::new(may) as Arc<_>));
        Endpoint::new(key, port.unwrap_or(0), self.with.pace.silence, lets)
    }
}

/// Ends what has waited too long, and notices that the Mac was asleep.
async fn each_second(link: std::sync::Weak<Inner>) {
    let mut last = Time::now();
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let Some(i) = link.upgrade() else { return };
        let time = Time::now();
        if time.slept_since(last) {
            i.woke.notify_waiters();
        }
        last = time;
        let mut s = i.lock();
        let s = &mut *s;
        if s.window.as_ref().is_some_and(|w| w.until <= time.all) {
            s.window = None;
        }
        s.asking.retain(|a| a.until > time.all);
        s.awaited.take_if(|(_, until)| *until <= time.all);
        if s.unsure {
            let _ = s.keep(&i, |_| {});
        }
        i.make_sure(s);
        i.settle(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// There are no tools.
    fn at_once() -> Still {
        Box::new(|write| {
            write();
            Ok(())
        })
    }

    #[test]
    fn nothing_but_take_role_changes_the_role() {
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
            tools: Box::new(BTreeMap::new),
            calls: None,
            still: at_once(),
        });
        let mut s = link.0.lock();
        let (b, k) = keep::begin(dir.path(), "Mac").unwrap();
        s.mode = Mode::Known(Box::new(b), k);
        s.keep(&link.0, |b| b.name = "New".into()).unwrap();
        assert!(s.keep(&link.0, |b| b.role = Role::Joined).is_err());
        assert_eq!(s.role(), Role::Records);
        let kept: Book =
            serde_json::from_slice(&std::fs::read(keep::file(dir.path())).unwrap()).unwrap();
        assert_eq!((kept.role, kept.name.as_str()), (Role::Records, "New"));
    }

    /// What is lost at the next start comes first. A click that failed can be put away, and then what lasts is there again.
    #[test]
    fn of_several_things_that_are_wrong_the_worst_is_said_first_and_what_lasts_stays() {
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
            tools: Box::new(BTreeMap::new),
            calls: None,
            still: at_once(),
        });
        // Held until the end, so that the link itself changes nothing.
        let mut s = link.0.lock();
        let (b, k) = keep::begin(dir.path(), "Mac").unwrap();
        s.mode = Mode::Known(Box::new(b), k);
        s.unsaved = vec![("laptop".into(), "Not saved.".into())];
        s.wrong = Some("The click.".into());
        s.port_wrong = Some("The port.".into());
        s.not_told = Some("Not told.".into());
        let is = |s: &State, wrong: &str, stays: bool| {
            let now = s.shown().unwrap();
            assert_eq!((now.wrong.as_deref(), now.stays), (Some(wrong), stays));
        };
        is(&s, "Not saved. The click.", true);
        s.unsaved.clear();
        is(&s, "The click.", false);
        s.put_away();
        is(&s, "The port.", true);
        s.port_wrong = None;
        is(&s, "Not told.", true);
        s.not_told = None;
        assert_eq!(s.shown(), None);
    }

    /// What the link says to whoever wants to join.
    fn greeting(port: u16) -> Option<String> {
        let at = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let some = Duration::from_secs(5);
        let mut c = std::net::TcpStream::connect_timeout(&at, some).ok()?;
        c.set_read_timeout(Some(some)).unwrap();
        let mut text = String::new();
        std::io::Read::read_to_string(&mut c, &mut text).ok()?;
        Some(text)
    }

    /// A link that lets a Mac join on this port, or why there is none.
    fn lets_join(home: &std::path::Path, port: u16) -> Result<Link, String> {
        let link = Link::start(With {
            moving: None,
            own: None,
            home: home.into(),
            real: false,
            port,
            pace: Pace::default(),
            near: |_| true,
            name: Box::new(|| "Mac".into()),
            tools: Box::new(BTreeMap::new),
            calls: None,
            still: at_once(),
        });
        link.let_join();
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while !greeting(port).is_some_and(|g| g.contains("millryte")) {
            let now = link.status().unwrap_or_default();
            if now.port_taken || std::time::Instant::now() > end {
                link.shut_down();
                let wrong = now.wrong.unwrap_or_default();
                return Err(format!(
                    "no greeting on port {port}. The link says: {wrong:?}"
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(link)
    }

    /// Saving can take seconds. `status` and the greeting go on, also with more tasks waiting for the lock than the link has threads.
    #[test]
    fn nothing_but_a_change_waits_for_the_disk() {
        // Anybody can take a free port before the link does. Here somebody has the first one.
        let has = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        let mut port = has.local_addr().unwrap().port();
        let mut tries = 0;
        let (_dir, link) = loop {
            let dir = tempfile::tempdir().unwrap();
            match lets_join(dir.path(), port) {
                Ok(link) => break (dir, link),
                Err(why) => assert!(tries < 3, "{why}"),
            }
            tries += 1;
            let free = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
            port = free.local_addr().unwrap().port();
        };
        assert!(tries > 0, "it has a port that is taken");
        let greeting = || greeting(port);
        let was = link.status();
        let (end, wait) = std::sync::mpsc::channel::<()>();
        let (begun, begins) = std::sync::mpsc::channel();
        let saving = link.clone();
        let saves = std::thread::spawn(move || {
            let s = saving.0.lock();
            saving.0.on_disk(&s, || {
                begun.send(()).unwrap();
                let _ = wait.recv_timeout(Duration::from_secs(20));
            });
        });
        let begins = begins.recv_timeout(Duration::from_secs(20));
        begins.expect("it does not begin to save");
        for _ in 0..4 {
            let i = link.0.clone();
            link.0.spawn(async move { drop(i.lock()) });
        }
        std::thread::sleep(Duration::from_millis(200));
        let t = std::time::Instant::now();
        assert_eq!(link.status(), was);
        assert!(link.is_free());
        assert!(greeting().is_some_and(|g| g.contains("millryte")));
        assert!(t.elapsed() < Duration::from_secs(5), "it has waited");
        end.send(()).unwrap();
        saves.join().unwrap();
        link.shut_down();
    }

    fn asks(link: &Link, id: &str) {
        let (answer, _) = watch::channel(None);
        link.0.lock().asking.push(Ask {
            shown: Asking {
                ticket: 1,
                name: "Laptop".into(),
                number: "123 456".into(),
                waits_for_other: true,
                adding: false,
                same_name: false,
            },
            name: "Laptop".into(),
            id: id.into(),
            until: now() + Duration::from_secs(60),
            answer,
        });
    }

    /// Also while the app ends, when the mode does not say it any more.
    #[test]
    fn a_mac_without_its_key_is_joined_to_nobody() {
        for has_key in [true, false] {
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
                tools: Box::new(BTreeMap::new),
                calls: None,
                still: at_once(),
            });
            let (mut b, k) = keep::begin(dir.path(), "Mac").unwrap();
            let id = wire::hex(Key::generate().public().as_bytes());
            b.role = Role::Joined;
            b.records = Some(keep::Records {
                id: id.clone(),
                name: "Studio".into(),
                host: "localhost".into(),
                last: None,
                removed: false,
                more: Default::default(),
            });
            link.0.lock().mode = match has_key {
                true => Mode::Known(Box::new(b), k),
                false => Mode::JoinAgain(Box::new(b)),
            };
            let to = has_key.then_some(id);
            assert_eq!(link.0.lock().joined_to(), to.as_deref());
            link.shut_down();
            assert_eq!(link.0.lock().joined_to(), to.as_deref());
        }
    }

    /// The list can have changed although writing it ended with an error. Taken for a no, that Mac would be let in at the next start.
    #[test]
    fn what_is_on_the_disk_counts_and_not_the_error() {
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
            tools: Box::new(BTreeMap::new),
            calls: None,
            still: at_once(),
        });
        let (b, k) = keep::begin(dir.path(), "Mac").unwrap();
        link.0.lock().mode = Mode::Known(Box::new(b), k);
        let id = wire::hex(Key::generate().public().as_bytes());
        asks(&link, &id);
        keep::fails::NEXT.set(true);
        link.0.on_list(1).unwrap();
        assert!(!keep::fails::NEXT.get(), "nothing failed");
        assert_eq!(link.0.lock().lets(&id), Lets::In);
        assert_eq!(link.status().unwrap().wrong, None);

        // Nothing could be written at all.
        let other = wire::hex(Key::generate().public().as_bytes());
        asks(&link, &other);
        std::fs::create_dir(dir.path().join("mac.json.new")).unwrap();
        assert_eq!(link.0.on_list(1), Err(wire::why::NOT_SAVED));
        assert_eq!(link.0.lock().lets(&other), Lets::NotApproved);
        link.shut_down();
    }

    /// The link of a Mac with the records that has let in these: their names, and whether they may sign off. Their ids come with it.
    fn with_macs(home: &std::path::Path, macs: &[(&str, bool)]) -> (Link, Vec<String>) {
        let link = Link::start(With {
            moving: None,
            own: None,
            home: home.into(),
            real: false,
            port: 0,
            pace: Pace::default(),
            near: |_| false,
            name: Box::new(|| "Mac".into()),
            tools: Box::new(BTreeMap::new),
            calls: None,
            still: at_once(),
        });
        let (mut b, k) = keep::begin(home, "Mac").unwrap();
        let mac = |(name, sign_off): &(&str, bool)| keep::Mac {
            id: wire::hex(Key::generate().public().as_bytes()),
            name: name.to_string(),
            sign_off: *sign_off,
            more: Default::default(),
        };
        b.macs = macs.iter().map(mac).collect();
        let ids = b.macs.iter().map(|m| m.id.clone()).collect();
        keep::save(home, &b).unwrap();
        link.0.lock().mode = Mode::Known(Box::new(b), k);
        (link, ids)
    }

    /// Who may sign off after the next start.
    fn on_disk(home: &std::path::Path) -> Vec<bool> {
        match keep::load(home, &|| "Mac".into()).unwrap() {
            keep::Found::Good(b, _) => b.macs.iter().map(|m| m.sign_off).collect(),
            _ => panic!("no list"),
        }
    }

    /// The disk fails just after the file has changed. What the user is told is what the next start does.
    #[test]
    fn a_right_that_was_saved_all_the_same_counts() {
        let dir = tempfile::tempdir().unwrap();
        let (link, ids) = with_macs(dir.path(), &[("Laptop", false)]);
        for may in [true, false] {
            keep::fails::NEXT.set(true);
            assert!(link.set_sign_off(&ids[0], 0, may));
            assert!(!keep::fails::NEXT.get(), "nothing failed");
            let now = link.while_approved(&ids[0], |m| m.sign_off);
            assert_eq!((now, on_disk(dir.path())), (Some(may), vec![may]));
        }
        link.shut_down();
    }

    /// The file has changed, and the disk has not said that it stays so. That is enough for the click, and not for what was not saved before.
    #[test]
    fn only_a_save_without_an_error_ends_the_warning_about_another_mac() {
        let dir = tempfile::tempdir().unwrap();
        let (link, ids) = with_macs(dir.path(), &[("Laptop", true), ("Tower", false)]);
        // Held all the time: the app saves again every second.
        let mut s = link.0.lock();
        let full = dir.path().join("mac.json.new");
        std::fs::create_dir(&full).unwrap();
        s.save_or_warn(&link.0, &ids[0], "a test", "Laptop's".into());
        std::fs::remove_dir(&full).unwrap();
        let on = |b: &mut Book| b.macs[1].sign_off = true;
        keep::fails::NEXT.set(true);
        s.keep_or_find(&link.0, on).unwrap();
        assert!(!keep::fails::NEXT.get(), "nothing failed");
        s.no_warning(&ids[1]);
        assert_eq!(on_disk(dir.path()), [true, true]);
        assert_eq!(s.wrong().as_deref(), Some("Laptop's"));
        s.keep(&link.0, |_| {}).unwrap();
        assert_eq!((s.wrong(), s.unsure), (None, false));

        // Nothing had failed before.
        keep::fails::NEXT.set(true);
        s.keep_or_find(&link.0, |b| b.macs[1].sign_off = false)
            .unwrap();
        assert!(s.unsure, "nobody saves again");
        drop(s);
        // What looks every second begins with the first task of the link.
        link.0.spawn(async {});
        let until = std::time::Instant::now() + Duration::from_secs(30);
        while link.0.lock().unsure {
            assert!(std::time::Instant::now() < until, "it is not saved again");
            std::thread::sleep(Duration::from_millis(50));
        }
        link.shut_down();
    }

    /// It left while this Mac could not be reached, so its entry was still here.
    #[test]
    fn a_mac_that_joins_again_does_not_keep_its_right() {
        let dir = tempfile::tempdir().unwrap();
        let (link, ids) = with_macs(dir.path(), &[("Laptop", true)]);
        asks(&link, &ids[0]);
        link.0.on_list(1).unwrap();
        let now = link.while_approved(&ids[0], |m| m.sign_off);
        assert_eq!((now, on_disk(dir.path())), (Some(false), vec![false]));
        // A click that was for the entry before.
        assert!(!link.set_sign_off(&ids[0], 0, true));
        assert!(link.set_sign_off(&ids[0], 1, true));
        link.shut_down();
    }

    #[test]
    fn two_switches_at_once_both_count() {
        let dir = tempfile::tempdir().unwrap();
        let (link, ids) = with_macs(dir.path(), &[("Laptop", false), ("Tower", true)]);
        std::thread::scope(|s| {
            for (id, ends) in ids.iter().zip([true, false]) {
                let link = &link;
                s.spawn(move || {
                    for n in 0..20 {
                        assert!(link.set_sign_off(id, 0, (n % 2 == 1) == ends));
                    }
                });
            }
        });
        let may = |id| link.while_approved(id, |m| m.sign_off).unwrap();
        let now: Vec<_> = ids.iter().map(|id| may(id)).collect();
        assert_eq!(
            (now, on_disk(dir.path())),
            (vec![true, false], vec![true, false])
        );
        link.shut_down();
    }

    /// Only the very list that was to be written counts. An older one can have the same Mac on it.
    #[test]
    fn an_older_list_on_the_disk_lets_nobody_in_again() {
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
            tools: Box::new(BTreeMap::new),
            calls: None,
            still: at_once(),
        });
        let mac = |sign_off| keep::Mac {
            id: wire::hex(Key::generate().public().as_bytes()),
            name: "Laptop".into(),
            sign_off,
            more: Default::default(),
        };
        let (mut b, k) = keep::begin(dir.path(), "Mac").unwrap();
        b.macs = vec![mac(false), mac(true)];
        let (gone, stays) = (b.macs[0].id.clone(), b.macs[1].id.clone());
        keep::save(dir.path(), &b).unwrap();
        link.0.lock().mode = Mode::Known(Box::new(b), k);
        let full = dir.path().join("mac.json.new");
        std::fs::create_dir(&full).unwrap();

        // It asks again, and nothing can be written. Its old entry may sign off, and the new one may not.
        asks(&link, &stays);
        assert_eq!(link.0.on_list(1), Err(wire::why::NOT_SAVED));
        // The other one is removed, and the file still has it.
        link.remove(&gone);
        asks(&link, &stays);
        assert_eq!(link.0.on_list(1), Err(wire::why::NOT_SAVED));
        assert_eq!(link.0.lock().lets(&gone), Lets::NotApproved);
        assert!(!link.0.lock().unsaved.is_empty());

        // The app ends. The file has this Mac, and nothing begins again.
        link.shut_down();
        asks(&link, &stays);
        assert_eq!(link.0.on_list(1), Err(wire::why::NOT_SAVED));
        let s = link.0.lock();
        assert!(matches!(s.mode, Mode::Broken(_)) && s.stop_listening.is_none());
    }

    #[test]
    fn a_new_name_is_known_when_the_next_mac_may_join() {
        let dir = tempfile::tempdir().unwrap();
        let name = Arc::new(Mutex::new("Old"));
        let its = name.clone();
        let link = Link::start(With {
            moving: None,
            own: None,
            home: dir.path().into(),
            real: false,
            port: 0,
            pace: Pace::default(),
            near: |_| false,
            name: Box::new(move || its.lock().unwrap().to_string()),
            tools: Box::new(BTreeMap::new),
            calls: None,
            still: at_once(),
        });
        let named = || link.0.lock().book().map(|b| b.name.clone());
        link.let_join();
        assert_eq!(named().as_deref(), Some("Old"));
        link.stop_letting();
        *name.lock().unwrap() = "New";
        link.let_join();
        assert_eq!(named().as_deref(), Some("New"));
        // Nobody has joined, so the tools have not been told of any Mac.
        assert!(!keep::file(dir.path()).exists());
        link.shut_down();
    }

    /// The other Mac takes "not approved" to mean that it was removed. Nobody says it who does not know the list.
    #[test]
    fn only_a_mac_that_knows_its_list_says_not_approved() {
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
            tools: Box::new(BTreeMap::new),
            calls: None,
            still: at_once(),
        });
        let (mut b, k) = keep::begin(dir.path(), "Mac").unwrap();
        let id = wire::hex(Key::generate().public().as_bytes());
        b.macs.push(keep::Mac {
            id: id.clone(),
            name: "Laptop".into(),
            sign_off: false,
            more: Default::default(),
        });
        let lets = |mode: Mode, id: &str| {
            let mut s = link.0.lock();
            s.mode = mode;
            s.lets(id)
        };
        let known = || Mode::Known(Box::new(b.clone()), k.clone());
        assert_eq!(lets(known(), &id), Lets::In);
        assert_eq!(lets(known(), &"00".repeat(32)), Lets::NotApproved);
        assert_eq!(lets(Mode::Normal, &id), Lets::NotNow);
        assert_eq!(lets(Mode::Broken("x".into()), &id), Lets::NotNow);
        let mut joined = b.clone();
        joined.role = Role::Joined;
        let joined = Mode::Known(Box::new(joined), k.clone());
        assert_eq!(lets(joined, &id), Lets::NotNow);
        // Quitting.
        lets(known(), &id);
        link.shut_down();
        assert_eq!(link.0.lock().lets(&id), Lets::NotNow);
    }

    #[test]
    fn a_mac_on_its_own_is_not_even_asked_for_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let link = Link::start(With {
            moving: None,
            own: None,
            home: dir.path().into(),
            real: true,
            port: 0,
            pace: Pace::default(),
            near: |_| false,
            name: Box::new(|| panic!("nobody is to hear it")),
            tools: Box::new(|| panic!("nobody is to hear them")),
            calls: None,
            still: Box::new(|_| panic!("no tool is stopped for it")),
        });
        assert_eq!(link.status(), None);
        link.shut_down();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    pub(super) fn quiet_link(home: &std::path::Path) -> Link {
        quiet_link_with(home, None)
    }

    pub(super) fn quiet_link_with(home: &std::path::Path, calls: Option<Box<dyn Calls>>) -> Link {
        Link::start(With {
            moving: None,
            own: None,
            home: home.into(),
            real: false,
            port: 0,
            pace: Pace::default(),
            near: |_| false,
            name: Box::new(|| "Mac".into()),
            tools: Box::new(BTreeMap::new),
            calls,
            still: at_once(),
        })
    }

    /// A joined Mac with these lines about a move with the one that it has joined, as its app finds it at the start.
    pub(super) fn moved(home: &std::path::Path, kinds: &[&str]) -> Link {
        has_moved(home, kinds);
        quiet_link(home)
    }

    /// The same before its app starts.
    pub(super) fn has_moved(home: &std::path::Path, kinds: &[&str]) {
        let (mut b, _) = keep::begin(home, "Mac").unwrap();
        let to = "ab".repeat(32);
        b.role = Role::Joined;
        b.records = Some(keep::Records {
            id: to.clone(),
            name: "Studio".into(),
            host: "localhost".into(),
            last: None,
            removed: false,
            more: Default::default(),
        });
        let last = serde_json::json!({ "kind": kinds.last(), "move": "1" });
        b.more.insert("line".into(), last);
        keep::save(home, &b).unwrap();
        let line = |kind: &&str| {
            serde_json::json!({ "mac": b.id, "kind": kind, "move": "1",
                "other": { "id": to, "name": "Studio", "host": "localhost" }, "copy": "c1", "sha256": "5".repeat(64),
                "macs": [{ "id": "ef".repeat(32), "name": "Air" }], "archive": "20261229T000000.000Z" })
        };
        let all: Vec<_> = kinds.iter().map(line).collect();
        let text = serde_json::json!({ "format": 1, "lines": all }).to_string();
        let at = moves::file(home);
        std::fs::write(&at, text).unwrap();
        std::fs::set_permissions(at, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    }

    /// Every click while a move is open. Nothing on the disk changes.
    #[test]
    fn while_the_records_move_nobody_joins_leaves_or_is_let_in() {
        for kinds in [&["gives"][..], &["gives", "given"], &["takes"]] {
            let dir = tempfile::tempdir().unwrap();
            let link = moved(dir.path(), kinds);
            let before = std::fs::read(keep::file(dir.path())).unwrap();
            assert!(link.0.lock().is_moving(), "{kinds:?}");
            let wait = words::NOT_WHILE_MOVING;
            assert_eq!(link.join("localhost").unwrap_err(), wait, "{kinds:?}");
            assert_eq!(link.leave().unwrap_err(), wait, "{kinds:?}");
            link.let_join();
            let new = "cd".repeat(32);
            asks(&link, &new);
            assert!(link.0.on_list(1).is_err(), "{kinds:?}");
            assert_ne!(link.0.lock().lets(&new), Lets::In, "{kinds:?}");
            let Err(no) = link.0.lock().way().to else {
                panic!("a call of this Mac's own agents went through: {kinds:?}");
            };
            assert!(
                matches!(no.code, crate::across::check::Code::Moving),
                "{kinds:?}"
            );
            assert_eq!(std::fs::read(keep::file(dir.path())).unwrap(), before);
            link.shut_down();
        }
    }

    /// Its list is in the line then, and not in `mac.json`. Its closed connection must not count as an open one, or the menu would show it as
    /// connected once the records are back.
    #[test]
    fn a_mac_that_leaves_while_the_records_move_is_not_connected_any_more() {
        let (hub_dir, laptop_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (hub_home, home) = (hub_dir.path(), laptop_dir.path());
        moved(hub_home, &["gives"]).shut_down();
        let (mut b, _) = keep::begin(home, "Laptop").unwrap();
        let on_list = std::fs::read_to_string(moves::file(hub_home)).unwrap();
        let on_list = on_list.replace(&"ef".repeat(32), &b.id);
        std::fs::write(moves::file(hub_home), on_list).unwrap();
        let port = {
            let any = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            any.local_addr().unwrap().port()
        };
        let hub: serde_json::Value =
            serde_json::from_slice(&std::fs::read(keep::file(hub_home)).unwrap()).unwrap();
        b.role = Role::Joined;
        b.records = Some(keep::Records {
            id: hub["id"].as_str().unwrap().into(),
            name: "Mac".into(),
            host: format!("localhost:{port}"),
            last: None,
            removed: false,
            more: Default::default(),
        });
        keep::save(home, &b).unwrap();
        let start = |home: &std::path::Path, port| {
            Link::start(With {
                moving: None,
                own: None,
                home: home.into(),
                real: false,
                port,
                pace: Pace::default(),
                near: |_| true,
                name: Box::new(|| "Mac".into()),
                tools: Box::new(BTreeMap::new),
                calls: None,
                still: at_once(),
            })
        };
        let hub = start(hub_home, port);
        let laptop = start(home, 0);
        let becomes = |open: bool| {
            let end = std::time::Instant::now() + Duration::from_secs(20);
            while hub.0.lock().open.get(&b.id).is_some_and(|o| o.said_hello) != open {
                let now = laptop.status();
                assert!(std::time::Instant::now() < end, "not {open}: {now:?}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        becomes(true);
        laptop.leave().unwrap();
        becomes(false);
        laptop.shut_down();
        hub.shut_down();
    }

    /// Those that this Mac had let in may ask where the records are, and it goes on listening for them.
    #[test]
    fn a_mac_that_gave_its_records_away_still_knows_its_macs() {
        for (kinds, connects) in [
            (&["gives"][..], false),
            (&["gives", "given"], true),
            (&["gives", "given", "done"], true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let link = moved(dir.path(), kinds);
            let s = link.0.lock();
            assert_eq!(s.lets(&"ef".repeat(32)), Lets::In, "{kinds:?}");
            assert_eq!(s.connects(), connects, "{kinds:?}");
            drop(s);
            link.shut_down();
        }
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["gives", "given", "done"]);
        let e = link.leave().unwrap_err();
        assert!(e.contains("moved to Studio"), "{e}");
        assert_eq!(link.0.lock().role(), Role::Joined);
        link.shut_down();
    }

    /// The question came before this Mac joined another one. A list in the `mac.json` of a joined Mac would count as damaged.
    #[test]
    fn a_late_yes_to_an_old_question_does_not_damage_a_mac_that_has_joined() {
        let dir = tempfile::tempdir().unwrap();
        keep::has_joined(dir.path(), "one");
        let link = quiet_link(dir.path());
        let before = std::fs::read(keep::file(dir.path())).unwrap();
        asks(&link, &"cd".repeat(32));
        assert_eq!(link.0.on_list(1), Err(wire::why::REFUSED));
        assert_eq!(std::fs::read(keep::file(dir.path())).unwrap(), before);
        link.shut_down();
    }

    /// The folders of such a Mac can be half moved.
    #[test]
    fn a_mac_that_lost_its_key_in_the_middle_of_a_move_neither_joins_nor_leaves() {
        for (kinds, refused) in [(&["takes"][..], true), (&["gives", "given", "done"], false)] {
            let dir = tempfile::tempdir().unwrap();
            moved(dir.path(), kinds).shut_down();
            std::fs::remove_file(dir.path().join("mac.key")).unwrap();
            let link = quiet_link(dir.path());
            assert!(matches!(link.0.lock().mode, Mode::JoinAgain(_)));
            assert_eq!(link.0.lock().in_the_way().is_some(), refused, "{kinds:?}");
            if refused {
                for e in [link.join("localhost"), link.leave()] {
                    assert_eq!(e.unwrap_err(), words::NOT_FINISHED);
                }
                assert!(!dir.path().join("mac.key").exists(), "no new key either");
            }
            link.shut_down();
        }
    }

    #[test]
    fn a_mac_that_cannot_tell_who_has_the_records_says_so_and_opens_nothing() {
        let dir = tempfile::tempdir().unwrap();
        moved(dir.path(), &["gives", "given"]).shut_down();
        std::fs::remove_file(moves::file(dir.path())).unwrap();
        let link = quiet_link(dir.path());
        let s = link.0.lock();
        assert!(matches!(&s.mode, Mode::Broken(why) if why.contains("still has the records")));
        assert!(!s.listens() && !s.connects());
        assert_eq!(s.lets(&"ef".repeat(32)), Lets::NotNow);
        drop(s);
        link.shut_down();
    }

    /// Its own records are not all aside, as after a stop in the middle.
    struct HalfAside(Arc<std::sync::atomic::AtomicUsize>);

    impl Own for HalfAside {
        fn check(&self) -> Result<(), String> {
            Ok(())
        }
        fn set_aside(
            &self,
            _: std::time::Instant,
            _: &dyn Fn() -> bool,
            _: &mut dyn FnMut(&str) -> bool,
        ) -> Result<Option<Old>, String> {
            self.0.fetch_add(1, SeqCst);
            Ok(None)
        }
        fn put_back(&self, _: &mut dyn FnMut() -> bool) -> Result<(), String> {
            self.0.fetch_add(1, SeqCst);
            Err("not in this test".into())
        }
        fn now(&self) -> Option<(Old, bool)> {
            Some((Old::default(), false))
        }
        fn tidy(&self) {}
    }

    /// The folders of such a Mac can be half moved, in either direction. The last case has only the mark in a folder of old records.
    #[test]
    fn nothing_is_set_aside_or_put_back_while_a_move_is_open() {
        for (kinds, key, lines, moves_folders) in [
            (&["gives"][..], true, true, false),
            (&["gives", "given"], true, true, false),
            (&["takes"], true, true, false),
            (&["takes"], false, true, false),
            (&["gives", "given", "done"], false, true, true),
            (&[], false, false, false),
        ] {
            let what = format!("{kinds:?}, key: {key}");
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path();
            if lines {
                moved(home, kinds).shut_down();
            } else {
                keep::has_joined(home, "one");
                let archive = home.join("old-records/20261229T000000.000Z");
                std::fs::create_dir_all(&archive).unwrap();
                let about = serde_json::json!({ "format": 1, "made": "x", "finished": false, "tools": [],
                    "moved": { "mac": "a".repeat(64), "id": "1", "to": "Studio" } });
                std::fs::write(archive.join("about.json"), about.to_string()).unwrap();
            }
            if !key && lines {
                std::fs::remove_file(home.join("mac.key")).unwrap();
            }
            let tried = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let link = Link::start(With {
                moving: None,
                own: Some(Box::new(HalfAside(tried.clone())) as _),
                home: home.into(),
                real: false,
                port: 0,
                pace: Pace::default(),
                near: |_| false,
                name: Box::new(|| "Mac".into()),
                tools: Box::new(BTreeMap::new),
                calls: None,
                still: at_once(),
            });
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(tried.load(SeqCst) > 0, moves_folders, "{what}");
            if !moves_folders {
                assert!(link.leave().is_err(), "{what}");
                assert_eq!(tried.load(SeqCst), 0, "{what}");
            }
            link.shut_down();
        }
    }

    // ------------------------------------------------------------ mac.json follows from the last line

    fn text(at: std::path::PathBuf) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(at).unwrap()).unwrap()
    }

    /// Whatever `mac.json` says at the start, also nothing or another Mac, it says what follows from the last line before a tool looks at it.
    #[test]
    fn at_the_start_the_last_line_decides_and_not_an_older_mac_json() {
        let studio = "ab".repeat(32);
        for (kinds, role) in [
            (&["gives"][..], "joined"),
            (&["gives", "given"], "joined"),
            (&["gives", "given", "done"], "joined"),
            (&["takes"], "joined"),
            (&["gives", "undone"], "records"),
            (&["joined"], "joined"),
            (&["records"], "records"),
        ] {
            for older in ["alone", "with a list", "joined", "another", "none"] {
                let what = format!("{kinds:?}, {older}");
                let dir = tempfile::tempdir().unwrap();
                moved(dir.path(), kinds).shut_down();
                let at = keep::file(dir.path());
                let to = |id: &str| serde_json::json!({ "id": id, "name": "Studio", "host": "localhost" });
                let mut b = serde_json::json!({ "format": 1, "id": text(at.clone())["id"], "name": "Mac", "role": "records" });
                match older {
                    "joined" => (b["role"], b["records"]) = ("joined".into(), to(&studio)),
                    "another" => {
                        (b["role"], b["records"]) = ("joined".into(), to(&"77".repeat(32)))
                    }
                    "with a list" => {
                        b["macs"] = serde_json::json!([{ "id": "cd".repeat(32), "name": "Air" }])
                    }
                    _ => {}
                }
                std::fs::write(&at, b.to_string()).unwrap();
                if older == "none" {
                    std::fs::remove_file(&at).unwrap();
                }
                keep::put_right(dir.path(), &|| "Mac".into()).unwrap();
                let now = text(at.clone());
                assert_eq!(now["role"], role, "{what}");
                assert_eq!(now["line"]["kind"], *kinds.last().unwrap(), "{what}");
                if role == "joined" {
                    assert_eq!(now["records"]["id"], *studio, "{what}");
                    assert_eq!(now["macs"], serde_json::json!([]), "{what}");
                }
                // Those of the move, where the list was not there.
                if kinds.contains(&"undone") && !matches!(older, "alone" | "none") {
                    let id = if older == "with a list" { "cd" } else { "ef" };
                    assert_eq!(now["macs"][0]["id"], id.repeat(32), "{what}");
                }
                // Lost with the file, and not taken from the move: a Mac that was removed since would be let in again.
                if role == "records" && matches!(older, "alone" | "none") {
                    assert!(keep::moves(dir.path()).is_ok(), "{what}");
                    assert!(now["macs"].as_array().is_none_or(Vec::is_empty), "{what}");
                }
                assert!(keep::this_mac(dir.path()).is_ok(), "{what}");
                let link = quiet_link(dir.path());
                assert!(matches!(link.0.lock().mode, Mode::Known(..)), "{what}");
                assert_eq!(text(at), now, "{what}: once is enough");
                link.shut_down();
            }
        }
    }

    /// The one that it gave them to is let in by itself, and only then: with `joined`, each Mac that has joined one would listen.
    #[test]
    fn the_mac_that_gets_the_records_is_let_in_although_no_list_names_it() {
        let studio = "ab".repeat(32);
        // One that takes them connects to Old by itself. Old would be let in, and nobody listens for it.
        for (kinds, lets, listens) in [
            (&["gives"][..], Lets::In, true),
            (&["gives", "given"], Lets::In, true),
            (&["gives", "given", "done"], Lets::In, true),
            (&["takes"], Lets::In, false),
            (&["joined"], Lets::NotNow, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let link = moved(dir.path(), kinds);
            let s = link.0.lock();
            assert_eq!(s.lets(&studio), lets, "{kinds:?}");
            assert_eq!(s.listens(), listens, "{kinds:?}");
            drop(s);
            link.shut_down();
        }
    }

    fn joins_a_third(link: &Link) -> std::io::Result<()> {
        let mut s = link.0.lock();
        let (mut b, k) = match &s.mode {
            Mode::Known(b, k) => ((**b).clone(), k.clone()),
            _ => panic!("no book"),
        };
        b.is_joined_to(&moves::Peer {
            id: "33".repeat(32),
            name: "Third".into(),
            host: "third.example".into(),
        });
        b.set_archive("20261230T000000.000Z");
        link.0.take_role(&mut s, b, k)
    }

    fn kinds(home: &std::path::Path) -> Vec<String> {
        let all = text(moves::file(home));
        let all = all["lines"].as_array().unwrap().iter();
        all.map(|l| l["kind"].as_str().unwrap().into()).collect()
    }

    /// Without a line for it, the last one would lead the next start back to the Mac before.
    #[test]
    fn after_a_move_each_change_of_the_role_has_a_line_and_holds_over_a_start() {
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["gives", "given", "done"]);
        joins_a_third(&link).unwrap();
        link.shut_down();
        assert_eq!(kinds(dir.path()), ["gives", "given", "done", "joined"]);
        let link = quiet_link(dir.path());
        assert_eq!(link.0.lock().joined_to(), Some(&*"33".repeat(32)));
        assert!(!link.0.lock().is_moving());
        link.leave().unwrap();
        link.shut_down();
        assert_eq!(kinds(dir.path()).last().unwrap(), "records");
        let link = quiet_link(dir.path());
        assert_eq!(link.0.lock().role(), Role::Records);
        link.shut_down();
        // A Mac that never moved gets no such file.
        let dir = tempfile::tempdir().unwrap();
        keep::has_joined(dir.path(), "one");
        std::fs::remove_file(keep::file(dir.path())).unwrap();
        let link = quiet_link(dir.path());
        let (b, k) = keep::begin(dir.path(), "Mac").unwrap();
        link.0.lock().mode = Mode::Known(Box::new(b), k);
        joins_a_third(&link).unwrap();
        assert!(!moves::file(dir.path()).exists());
        link.shut_down();
    }

    /// The line is there, and `mac.json` cannot follow.
    #[test]
    fn a_change_of_the_role_that_fails_halfway_is_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["undone"]);
        assert_eq!(link.0.lock().role(), Role::Records);
        keep::fails::ONLY.set(Some(2));
        assert!(joins_a_third(&link).is_err());
        assert_eq!(link.0.lock().role(), Role::Records);
        assert_eq!(keep::role(dir.path()).unwrap().unwrap().0, Role::Records);
        assert!(joins_a_third(&link).is_ok(), "and it can be tried again");
        link.shut_down();
    }

    #[test]
    fn with_nothing_to_take_back_a_change_that_failed_before_its_line_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let link = moved(dir.path(), &["joined"]);
        let before = (text(moves::file(dir.path())), text(keep::file(dir.path())));
        keep::fails::ONLY.set(Some(1));
        assert!(joins_a_third(&link).is_err());
        let after = (text(moves::file(dir.path())), text(keep::file(dir.path())));
        assert_eq!(after, before);
        assert!(!link.0.lock().is_moving());
        link.shut_down();
    }
}
