//! The encrypted link between two Macs: joining, approving, removing, and staying connected (DEV-1993).
//!
//! One Mac keeps the records, and others join it. The link is iroh, without relays and without address lookup, so it goes straight from
//! Mac to Mac and asks no server for anything. What is said over it once it is there is in docs/mac-agreement.md.
//!
//! | File | What |
//! |---|---|
//! | `keep.rs` | This Mac's key, its mode, and the Macs that are approved |
//! | `number.rs` | The number on both screens |
//! | `wire.rs` | The lines that go over it, and the rule for versions |
//! | `find.rs` | The other Mac by its name, and what macOS allows |
//! | `records.rs` | The Mac with the records: who gets in |
//! | `joined.rs` | The Mac that joins, and stays joined |
//! | `words.rs` | Every text about it |
//!
//! **A Mac in normal mode opens nothing.** Without `mac.json` there is not even a thread for it. This Mac listens only while the user
//! lets another one join, or while at least one is approved (`State::listens`).
//!
//! **Only the menu may change anything here**: let a Mac join, approve, remove, join, leave. The `millryte` command and the socket
//! (src/control.rs) can only read the state, because any program and any agent can use them.

pub mod find;
mod joined;
pub mod keep;
mod number;
mod records;
pub mod wire;
pub mod words;

use crate::config::Config;
use crate::supervisor::Supervisor;
use crate::update::healthy::Time;
use iroh::endpoint::{presets, Connection, QuicTransportConfig};
use iroh::{Endpoint, RelayMode, SecretKey};
use keep::{Book, Found, Role};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;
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
            silence: s(15),
            again: s(1),
            again_at_most: s(30),
        }
    }
}

/// What a Mac that joins has to send first, for tests that play one.
pub fn commitment(
    joining: &iroh::EndpointId,
    records: &iroh::EndpointId,
    value: &[u8; 32],
) -> String {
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
}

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
}

impl LinkStatus {
    /// Somebody waits for the user, or something does not work.
    pub fn needs_attention(&self) -> bool {
        let asks = matches!(self.joining, Some(Joining::Compare { .. }));
        let stuck = self
            .joined
            .as_ref()
            .is_some_and(|j| j.state.needs_attention());
        self.wrong.is_some() || asks || stuck || self.asking.iter().any(|a| !a.waits_for_other)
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
    /// A Mac with this name is approved already. It may be another one.
    pub same_name: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approved {
    pub id: String,
    pub name: String,
    pub connected: bool,
    pub sign_off: bool,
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
    Looking { host: String },
    /// Does the other Mac show this number?
    Compare { name: String, number: String },
    /// Yes. Now the user has to approve it there.
    Waiting { name: String, number: String },
    /// It did not come to anything.
    Failed { host: String, why: NotJoined },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotJoined {
    /// No Mac answers to this name.
    Nobody,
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
    pub fn needs_attention(self) -> bool {
        !matches!(self, LinkState::Connecting | LinkState::Connected)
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
    fits: Option<Update>,
    said_hello: bool,
}

// There is one of it.
#[allow(clippy::large_enum_variant)]
enum Mode {
    /// Never joined and nobody let in.
    Normal,
    Known(Box<Book>, SecretKey),
    JoinAgain(Box<Book>),
    /// `mac.json` or the key cannot be read, so nobody knows. Nothing is opened.
    Broken(String),
}

struct State {
    mode: Mode,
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
    /// A Mac was removed, and that is not on the disk yet.
    unsaved: bool,
    /// Its socket is open. The greeting waits for that, because it tells another Mac to come now.
    hears: watch::Sender<bool>,
    /// Ends what listens, or what keeps this Mac connected.
    stop_listening: Option<Arc<Notify>>,
    stop_greeting: Option<Arc<Notify>>,
    stop_link: Option<Arc<Notify>>,
    /// What listening came to.
    port_wrong: Option<String>,
    /// The last thing that did not work after a click.
    wrong: Option<String>,
}

impl State {
    fn book(&self) -> Option<&Book> {
        match &self.mode {
            Mode::Known(b, _) | Mode::JoinAgain(b) => Some(b),
            _ => None,
        }
    }

    fn role(&self) -> Role {
        self.book().map_or(Role::Records, |b| b.role)
    }

    /// The one rule for when this Mac can be reached from the network.
    fn listens(&self) -> bool {
        match &self.mode {
            Mode::Known(b, _) => {
                b.role == Role::Records
                    && (self.window.is_some() || !self.asking.is_empty() || !b.macs.is_empty())
            }
            _ => false,
        }
    }

    fn approved(&self, id: &str) -> bool {
        matches!(&self.mode, Mode::Known(b, _) if b.role == Role::Records && b.macs.iter().any(|m| m.id == id))
    }

    /// Change what is kept. Nothing has changed if it cannot be saved.
    fn keep(
        &mut self,
        home: &std::path::Path,
        change: impl FnOnce(&mut Book),
    ) -> std::io::Result<()> {
        let Mode::Known(b, _) = &mut self.mode else {
            return Err(std::io::Error::other("this Mac's settings cannot be used"));
        };
        let mut new = b.clone();
        change(&mut new);
        if new.role != b.role {
            return Err(std::io::Error::other("only `take_role` changes the role"));
        }
        keep::save(home, &new)?;
        *b = new;
        Ok(())
    }
}

struct Inner {
    with: With,
    state: Mutex<State>,
    /// Only once something needs the network.
    runtime: OnceLock<tokio::runtime::Runtime>,
    /// Tasks that hold a socket.
    running: AtomicUsize,
    /// The Mac has woken up.
    woke: Notify,
}

/// The link of this app. The menu holds one.
#[derive(Clone)]
pub struct Link(Arc<Inner>);

/// Goes on while the Mac sleeps.
fn now() -> Duration {
    Time::now().all
}

impl Link {
    /// The link of an app. A test copy has another port, so that it is never taken for the real one.
    pub(crate) fn of(config: &Config, tools: &Arc<Supervisor>) -> Link {
        let port = std::env::var("MILLRYTE_LINK_PORT").ok();
        let port = port.and_then(|p| p.parse().ok()).unwrap_or(PORT + 1);
        let tools = Arc::downgrade(tools);
        Link::start(With {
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
        })
    }

    /// Reads what is kept, and takes up from there. In normal mode that is nothing at all.
    pub fn start(with: With) -> Link {
        let mode = match keep::load(&with.home, &(with.name)()) {
            Ok(Found::Nothing) => Mode::Normal,
            Ok(Found::Good(b, k)) => Mode::Known(b, k),
            Ok(Found::JoinAgain(b)) => Mode::JoinAgain(b),
            Err(e) => {
                crate::tell!("millryte: no link to other Macs: {e}");
                Mode::Broken(e.to_string())
            }
        };
        let link = Link(Arc::new(Inner {
            with,
            state: Mutex::new(State {
                mode,
                window: None,
                asking: vec![],
                tickets: 0,
                lettings: 0,
                joins: 0,
                up: None,
                unsaved: false,
                hears: watch::Sender::new(false),
                stop_greeting: None,
                open: BTreeMap::new(),
                joining: None,
                same: None,
                link: LinkState::Connecting,
                stop_listening: None,
                stop_link: None,
                port_wrong: None,
                wrong: None,
            }),
            runtime: OnceLock::new(),
            running: AtomicUsize::new(0),
            woke: Notify::new(),
        }));
        {
            let mut s = link.0.lock();
            link.0.called(&mut s);
            link.0.settle(&mut s);
        }
        link
    }

    pub fn status(&self) -> Option<LinkStatus> {
        let s = self.0.lock();
        if matches!(s.mode, Mode::Normal) && s.joining.is_none() && s.wrong.is_none() {
            return None;
        }
        let wrong = match &s.mode {
            Mode::Broken(why) => Some(words::broken(why)),
            _ => s.wrong.clone().or(s.port_wrong.clone()),
        };
        let mut now_is = LinkStatus {
            listens: s.listens(),
            wrong,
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
                        versions: open.and_then(|o| o.fits),
                    }
                })
                .collect();
            now_is.joined = b.records.as_ref().map(|r| Joined {
                name: r.name.clone(),
                host: r.host.clone(),
                state: match s.mode {
                    Mode::JoinAgain(_) => LinkState::JoinAgain,
                    _ => s.link,
                },
            });
        }
        let quiet = LinkStatus::default();
        // Once joined by somebody, and by nobody any more: that is normal again.
        (now_is != quiet).then_some(now_is)
    }

    /// Whether this Mac may let others in or join one now. The menu offers it only then.
    pub fn is_free(&self) -> bool {
        let s = self.0.lock();
        s.role() == Role::Records && !matches!(s.mode, Mode::Broken(_))
    }

    /// Runs `f` only if this Mac is still approved, and as one step with that: it cannot be removed before `f` has ended. `f` gets its
    /// name and whether it may sign off. For the number of a call, which has to be noted in that step.
    pub fn while_approved<T>(&self, id: &str, f: impl FnOnce(&keep::Mac) -> T) -> Option<T> {
        let s = self.0.lock();
        if !s.approved(id) {
            return None;
        }
        let mac = s.book()?.macs.iter().find(|m| m.id == id)?;
        Some(f(mac))
    }

    /// Ends everything that this link has open, and says goodbye. For the end of the app: the others then know at once.
    pub fn shut_down(&self) {
        let mut s = self.0.lock();
        let stops = [
            s.stop_listening.take(),
            s.stop_greeting.take(),
            s.stop_link.take(),
        ];
        stops.iter().flatten().for_each(|stop| stop.notify_one());
        // Nothing starts again.
        s.mode = Mode::Broken("Millryte is ending".into());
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
        s.wrong = None;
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
        self.state.lock().unwrap()
    }

    /// **The only place where this Mac's role changes**: it has joined another one, or uses its own records again. On the disk first, and
    /// nothing has changed if that fails. DEV-1994 puts around this what the tools need: they are stopped, and the update waits.
    fn take_role(self: &Arc<Self>, s: &mut State, b: Book, key: SecretKey) -> std::io::Result<()> {
        keep::save(&self.with.home, &b)?;
        s.mode = Mode::Known(Box::new(b), key);
        s.joining = None;
        s.same = None;
        // Said before the task that holds it ends: that one says only that it is done, and the other Mac would keep this one on its list.
        if let Some(c) = s.up.take() {
            c.close(wire::code(wire::why::LEFT), b"left");
        }
        // What kept it connected to the one before.
        if let Some(old) = s.stop_link.take() {
            old.notify_one();
        }
        Ok(())
    }

    /// The name in `mac.json` stands on what this Mac's agents write, so it follows the one in System Settings.
    fn called(&self, s: &mut State) {
        let name = (self.with.name)();
        if matches!(&s.mode, Mode::Known(b, _) if b.name != name) {
            if let Err(e) = s.keep(&self.with.home, |b| b.name = name) {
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
        let wants = matches!(&s.mode, Mode::Known(b, _) if b.role == Role::Joined);
        match (wants, &s.stop_link) {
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

    fn hello(&self, host: Option<String>) -> wire::Hello {
        wire::Hello {
            speaks: self.speaks(),
            millryte: crate::version(),
            tools: (self.with.tools)(),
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

    /// The one place where a socket for the link is made. No relay, no address lookup, IPv4 only.
    async fn endpoint(
        &self,
        key: SecretKey,
        port: u16,
        alpns: Vec<Vec<u8>>,
    ) -> Result<Endpoint, String> {
        let silence = self.with.pace.silence;
        let quic = QuicTransportConfig::builder()
            .max_concurrent_uni_streams(wire::code(0))
            // One for the hello. A call raises it once the hello has fitted.
            .max_concurrent_bidi_streams(wire::code(1))
            .max_idle_timeout(silence.try_into().ok())
            .keep_alive_interval((silence / 4).min(Duration::from_secs(5)))
            .default_path_max_idle_timeout(silence)
            .default_path_keep_alive_interval((silence / 4).min(Duration::from_secs(5)))
            .build();
        let at = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port);
        Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .clear_address_lookup()
            .clear_ip_transports()
            .bind_addr(SocketAddr::V4(at))
            .map_err(|e| e.to_string())?
            .secret_key(key)
            .alpns(alpns)
            .transport_config(quic)
            .bind()
            .await
            .map_err(|e| e.to_string())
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
        if s.unsaved && s.keep(&i.with.home, |_| {}).is_ok() {
            s.unsaved = false;
            s.wrong = None;
        }
        i.settle(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_but_take_role_changes_the_role() {
        let dir = tempfile::tempdir().unwrap();
        let link = Link::start(With {
            home: dir.path().into(),
            real: false,
            port: 0,
            pace: Pace::default(),
            near: |_| false,
            name: Box::new(|| "Mac".into()),
            tools: Box::new(BTreeMap::new),
        });
        let mut s = link.0.lock();
        let (b, k) = keep::begin(dir.path(), "Mac").unwrap();
        s.mode = Mode::Known(Box::new(b), k);
        s.keep(dir.path(), |b| b.name = "New".into()).unwrap();
        assert!(s.keep(dir.path(), |b| b.role = Role::Joined).is_err());
        assert_eq!(s.role(), Role::Records);
        let kept: Book =
            serde_json::from_slice(&std::fs::read(keep::file(dir.path())).unwrap()).unwrap();
        assert_eq!((kept.role, kept.name.as_str()), (Role::Records, "New"));
    }
}
