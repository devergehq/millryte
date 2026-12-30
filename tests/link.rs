//! Two Macs, played by two links in one process, over the encrypted link on this Mac. Nothing leaves it, and nothing is asked of
//! macOS: `localhost` is no name on the network.

use calls::Desk;
use millryte::link::net::{self, Endpoint, Id, Key};
use millryte::link::wire::{self, why, Line, Lines};
use millryte::link::{
    find, keep, words, Answered, Asking, Joining, Link, LinkState, LinkStatus, NotJoined, Pace,
    Still, Update, With,
};
use millryte::old_records::Old;
use millryte::own::Own;
use quinn::{Connection, SendStream};
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;

#[path = "link/calls.rs"]
mod calls;

const PACE: Pace = Pace {
    window: Duration::from_secs(60),
    people: Duration::from_secs(30),
    line: Duration::from_secs(5),
    aside: Duration::from_secs(20),
    waits: Duration::from_secs(30),
    look: Duration::from_secs(5),
    look_on: Duration::from_secs(20),
    silence: Duration::from_secs(15),
    again: Duration::from_millis(100),
    again_at_most: Duration::from_millis(400),
};

/// How many ports one run of this program may use. It takes more than 200.
const PORTS: u16 = 500;

/// None twice in this program: a port that a test keeps closed on purpose would lead it to another test's Mac. And none that macOS gives
/// to a connection by itself (from 49152). Programs that run at once have a range each, below those that `program.rs` takes.
fn free() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let from = 10000 + (std::process::id() % 19) as u16 * PORTS;
    loop {
        let n = NEXT.fetch_add(1, Relaxed);
        assert!(n < PORTS, "no port is left: raise PORTS");
        let port = from + n;
        // Also none where a program listens on this one address only: it would get what is meant for the test.
        if !taken(port) && TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err() {
            return port;
        }
    }
}

struct Mac {
    link: Link,
    dir: TempDir,
    port: u16,
    name: &'static str,
    pace: Pace,
    desk: Option<Desk>,
}

impl Mac {
    fn new(name: &'static str) -> Mac {
        Mac::with(name, PACE)
    }

    fn with(name: &'static str, pace: Pace) -> Mac {
        Mac::with_desk(name, pace, None)
    }

    fn with_desk(name: &'static str, pace: Pace, desk: Option<Desk>) -> Mac {
        let dir = tempfile::tempdir().unwrap();
        let port = free();
        let link = start_with(dir.path(), port, name, pace, desk.clone());
        Mac {
            link,
            dir,
            port,
            name,
            pace,
            desk,
        }
    }

    /// The app ends and starts again. The old one's network goes with it.
    fn restart(&mut self) {
        self.link.shut_down();
        let (at, desk) = (self.dir.path(), self.desk.clone());
        self.link = start_with(at, self.port, self.name, self.pace, desk);
    }

    fn at(&self) -> String {
        format!("localhost:{}", self.port)
    }

    fn now(&self) -> LinkStatus {
        self.link.status().unwrap_or_default()
    }

    fn until<T>(&self, what: &str, f: impl Fn(&LinkStatus) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(25);
        loop {
            let now = self.now();
            if let Some(t) = f(&now) {
                return t;
            }
            assert!(Instant::now() < end, "{}: {what}: {now:#?}", self.name);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn question(&self) -> Asking {
        self.until("no question", |s| s.asking.first().cloned())
    }

    fn number(&self) -> String {
        self.until("no number", |s| match &s.joining {
            Some(Joining::Compare { number, .. }) => Some(number.clone()),
            _ => None,
        })
    }

    fn same(&self, yes: bool) {
        assert_eq!(self.link.same_number(&self.number(), yes), Answered::InTime);
    }

    fn failed(&self) -> NotJoined {
        self.until("it did not fail", |s| match &s.joining {
            Some(Joining::Failed { why, .. }) => Some(why.clone()),
            _ => None,
        })
    }

    fn state(&self, want: LinkState) {
        self.until(&format!("not {want:?}"), |s| {
            (s.joined.as_ref()?.state == want).then_some(())
        });
    }

    fn joins(&self, other: &Mac) {
        other.link.let_join();
        self.link.join(&other.at()).unwrap();
        let both = || format!("{:#?}\n{:#?}", self.now(), other.now());
        becomes_or("no question", || !other.now().asking.is_empty(), both);
        let (q, n) = (other.question(), self.number());
        assert_eq!(q.number, n);
        assert_eq!(q.name, self.name);
        other.link.answer(q.ticket, true);
        self.same(true);
        self.state(LinkState::Connected);
        other.until("not on the list", |s| {
            s.macs
                .iter()
                .find(|m| m.name == self.name && m.connected)
                .cloned()
        });
    }

    fn id(&self) -> String {
        let b: keep::Book =
            serde_json::from_slice(&std::fs::read(keep::file(self.dir.path())).unwrap()).unwrap();
        b.id
    }

    fn key(&self) -> Key {
        match keep::load(self.dir.path(), &|| self.name.into()).unwrap() {
            keep::Found::Good(_, k) => k,
            _ => panic!("no key"),
        }
    }
}

impl Drop for Mac {
    fn drop(&mut self) {
        self.link.shut_down();
    }
}

fn start(home: &Path, port: u16, name: &str, pace: Pace) -> Link {
    start_near(home, port, name, pace, find::at_home)
}

fn start_near(home: &Path, port: u16, name: &str, pace: Pace, near: fn(Ipv4Addr) -> bool) -> Link {
    start_all(home, port, name, pace, near, at_once(), None)
}

fn start_with(home: &Path, port: u16, name: &str, pace: Pace, desk: Option<Desk>) -> Link {
    start_all(home, port, name, pace, find::at_home, at_once(), desk)
}

/// There are no tools.
fn at_once() -> Still {
    Box::new(|write| {
        write();
        Ok(())
    })
}

fn start_all(
    home: &Path,
    port: u16,
    name: &str,
    pace: Pace,
    near: fn(Ipv4Addr) -> bool,
    still: Still,
    desk: Option<Desk>,
) -> Link {
    Link::start(with(home, port, name, pace, near, still, desk))
}

fn with(
    home: &Path,
    port: u16,
    name: &str,
    pace: Pace,
    near: fn(Ipv4Addr) -> bool,
    still: Still,
    desk: Option<Desk>,
) -> With {
    With {
        moving: None,
        own: None,
        near,
        home: home.into(),
        real: false,
        port,
        pace,
        name: {
            let n = name.to_owned();
            Box::new(move || n.clone())
        },
        tools: Box::new(|| [("floor".to_owned(), "1.0.0".to_owned())].into()),
        calls: desk.map(|d| Box::new(d) as _),
        still,
    }
}

fn taken(port: u16) -> bool {
    UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).is_err()
        || TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).is_err()
}

#[track_caller]
fn becomes(what: &str, f: impl Fn() -> bool) {
    becomes_or(what, f, String::new);
}

#[track_caller]
fn becomes_or(what: &str, f: impl Fn() -> bool, now: impl Fn() -> String) {
    let end = Instant::now() + Duration::from_secs(25);
    while !f() {
        assert!(Instant::now() < end, "{what} {}", now());
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// No wait of these tests is without an end. One that goes on for ever would take the whole run with it, and nobody would hear which test
/// it was. Much more than any of them needs.
const STUCK: Duration = Duration::from_secs(60);

#[track_caller]
fn within<T>(rt: &tokio::runtime::Runtime, f: impl std::future::Future<Output = T>) -> T {
    match rt.block_on(async { tokio::time::timeout(STUCK, f).await }) {
        Ok(t) => t,
        Err(_) => panic!("this does not end"),
    }
}

#[track_caller]
fn joined<T>(t: std::thread::JoinHandle<T>) -> T {
    becomes("this thread does not end", || t.is_finished());
    t.join().unwrap()
}

/// The next one that connects.
#[track_caller]
fn comes(to: &TcpListener) -> TcpStream {
    to.set_nonblocking(true).unwrap();
    let c = std::cell::RefCell::new(None);
    becomes("nobody connects", || {
        *c.borrow_mut() = to.accept().ok();
        c.borrow().is_some()
    });
    to.set_nonblocking(false).unwrap();
    let (c, _) = c.into_inner().unwrap();
    // On macOS it takes that over from the listener.
    c.set_nonblocking(false).unwrap();
    c
}

/// Ends the threads that go on until it is set, also when the test fails. Otherwise their scope would wait for them for ever.
struct Stops<'a>(&'a AtomicBool);

impl Drop for Stops<'_> {
    fn drop(&mut self) {
        self.0.store(true, SeqCst);
    }
}

/// Somebody else on the network, with a program of their own.
struct Stranger {
    rt: tokio::runtime::Runtime,
    ep: Endpoint,
    id: Id,
}

impl Stranger {
    fn new(key: Key) -> Stranger {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let id = key.public();
        let ep = within(&rt, async {
            Endpoint::new(key, 0, PACE.silence, None).unwrap()
        });
        Stranger { rt, ep, id }
    }

    fn dial(&self, to: &str, port: u16, alpn: &[u8]) -> Connection {
        self.try_dial(to, port, alpn).expect("nobody answers")
    }

    fn try_dial(&self, to: &str, port: u16, alpn: &[u8]) -> Option<Connection> {
        let id = Id::from_bytes(wire::unhex(to).unwrap());
        let at = [SocketAddr::from((Ipv4Addr::LOCALHOST, port))];
        let c = self.ep.connect(id, &at, alpn, PACE.line);
        within(&self.rt, c).ok()
    }

    /// Why it was closed.
    fn end(&self, c: &Connection) -> u32 {
        let end = async { tokio::time::timeout(Duration::from_secs(10), c.closed()).await };
        let end = within(&self.rt, end).expect("it stays open");
        net::closed(c).unwrap_or_else(|| panic!("{end}"))
    }

    /// The joining step up to the point where the number is known, and no further.
    fn begins(&self, c: &Connection) -> Result<(SendStream, Lines), wire::Cut> {
        self.begins_as(c, wire::SPEAKS)
    }

    fn begins_as(
        &self,
        c: &Connection,
        speaks: wire::Speaks,
    ) -> Result<(SendStream, Lines), wire::Cut> {
        within(&self.rt, async {
            let (mut to, from) = c.open_bi().await.map_err(|_| wire::Cut)?;
            let first = Line::Join {
                speaks,
                millryte: "1".into(),
                name: "Stranger".into(),
                commitment: "00".repeat(32),
            };
            wire::send(&mut to, &first).await?;
            let mut lines = Lines::new(from, wire::SHORT);
            match lines.next().await? {
                Line::Meet { .. } => Ok((to, lines)),
                _ => Err(wire::Cut),
            }
        })
    }
}

fn greeting(port: u16) -> String {
    use std::io::Read;
    // It begins to listen in the background.
    becomes("no greeting", || {
        std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok()
    });
    let mut text = String::new();
    let mut c = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    c.set_read_timeout(Some(STUCK)).unwrap();
    c.read_to_string(&mut text).unwrap();
    serde_json::from_str::<wire::Greeting>(&text)
        .unwrap()
        .millryte
}

#[test]
fn a_mac_in_normal_mode_opens_and_writes_nothing() {
    let m = Mac::new("Alone");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(m.link.status(), None);
    assert!(!taken(m.port));
    assert_eq!(std::fs::read_dir(m.dir.path()).unwrap().count(), 0);
}

#[test]
fn a_mac_joins_is_approved_and_comes_back_after_restarts_on_both_sides() {
    let (mut hub, mut mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    assert_eq!(hub.now().letting, None, "one click lets one Mac join");
    assert!(!hub.now().macs[0].sign_off);
    mac.restart();
    mac.state(LinkState::Connected);
    hub.restart();
    mac.state(LinkState::CannotReach);
    mac.state(LinkState::Connected);
    hub.until("not back", |s| s.macs[0].connected.then_some(()));
    assert!(
        mac.link.join("localhost:1").is_err(),
        "it has joined one already"
    );
    mac.link.let_join();
    assert_eq!(mac.now().letting, None, "a joined Mac lets nobody in");
}

#[test]
fn it_listens_only_while_it_lets_a_mac_join_or_one_is_approved() {
    let quick = Pace {
        window: Duration::from_secs(2),
        ..PACE
    };
    let (mut hub, mac) = (Mac::with("Studio", quick), Mac::new("Laptop"));
    hub.link.let_join();
    becomes("does not listen", || taken(hub.port));
    hub.link.stop_letting();
    becomes("still listens", || !taken(hub.port));
    hub.link.let_join();
    becomes("does not listen", || taken(hub.port));
    becomes("still listens after its time", || !taken(hub.port));
    assert_eq!(hub.link.status(), None);
    // Now with the usual time: it is the approval that ends the greeting.
    hub.pace = PACE;
    hub.restart();
    mac.joins(&hub);
    let id = mac.id();
    std::thread::sleep(Duration::from_secs(3));
    assert!(hub.now().listens);
    assert!(
        std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, hub.port)).is_err(),
        "it still gives its key away"
    );
    hub.link.remove(&id);
    becomes("still listens for nobody", || !taken(hub.port));
}

#[test]
fn removing_a_mac_ends_its_open_connection_and_lets_none_in_again() {
    let (mut hub, mut mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    let other = Mac::new("Second");
    mac.joins(&hub);
    other.joins(&hub);
    let began = Instant::now();
    hub.link.remove(&mac.id());
    mac.state(LinkState::Removed);
    assert!(
        began.elapsed() < PACE.silence,
        "it was told, and did not just notice"
    );
    assert_eq!(hub.now().macs.len(), 1);
    other.state(LinkState::Connected);
    // With a program of its own that asks again all the same.
    let s = Stranger::new(mac.key());
    let c = s.dial(&hub.id(), hub.port, wire::LINK);
    assert_eq!(s.end(&c), why::NOT_APPROVED);
    mac.restart();
    mac.state(LinkState::Removed);
    hub.restart();
    other.state(LinkState::Connected);
    assert_eq!(hub.now().macs.len(), 1, "it was saved");
    // It can join again, as any other.
    mac.joins(&hub);
}

#[test]
fn a_mac_that_is_removed_offline_hears_it_when_it_comes_back() {
    let (hub, mut mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    let other = Mac::new("Second");
    other.joins(&hub);
    mac.joins(&hub);
    mac.link.shut_down();
    hub.link.remove(&mac.id());
    mac.restart();
    mac.state(LinkState::Removed);
}

#[test]
fn removing_cuts_off_also_when_it_cannot_be_saved() {
    use std::os::unix::fs::PermissionsExt;
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    let closed =
        |m| std::fs::set_permissions(hub.dir.path(), PermissionsExt::from_mode(m)).unwrap();
    closed(0o500);
    hub.link.remove(&mac.id());
    mac.state(LinkState::Removed);
    assert!(hub.now().wrong.unwrap().contains("could not be saved"));
    hub.link.seen();
    assert!(
        hub.now().wrong.is_some(),
        "it cannot be put away while it is still so"
    );
    hub.link.let_join();
    assert!(hub.now().stays && hub.now().wrong.is_some());
    hub.link.stop_letting();
    closed(0o700);
    becomes("not saved later", || {
        !std::fs::read_to_string(keep::file(hub.dir.path()))
            .unwrap()
            .contains("Laptop")
    });
    becomes("still says so", || hub.link.status().is_none());
}

#[test]
fn the_right_to_sign_off_is_for_one_mac_and_one_approval() {
    let (mut hub, mut mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    // Of the same name.
    let other = Mac::new("Laptop");
    mac.joins(&hub);
    other.joins(&hub);
    let may = |hub: &Mac, m: &Mac| hub.link.while_approved(&m.id(), |m| m.sign_off);
    let its = |hub: &Mac| {
        let id = mac.id();
        let all = hub.now().macs;
        all.into_iter().find(|m| m.id == id).unwrap()
    };
    let first = its(&hub).approval;
    assert!(hub.link.set_sign_off(&mac.id(), first, true));
    assert!(its(&hub).sign_off);
    assert_eq!(
        (may(&hub, &mac), may(&hub, &other)),
        (Some(true), Some(false))
    );
    // Of another approval, and nobody at all.
    assert!(!hub.link.set_sign_off(&other.id(), first, true));
    assert!(!hub.link.set_sign_off(&"0".repeat(64), 0, true));
    assert_eq!(may(&hub, &other), Some(false));
    // The other one, wherever it stands on the list.
    let second = hub.now().macs;
    let second = second.iter().find(|m| m.id == other.id()).unwrap().approval;
    assert!(hub.link.set_sign_off(&other.id(), second, true));
    assert!(hub.link.set_sign_off(&mac.id(), first, false));
    assert_eq!(
        (may(&hub, &mac), may(&hub, &other)),
        (Some(false), Some(true))
    );
    assert!(hub.link.set_sign_off(&other.id(), second, false));
    assert!(hub.link.set_sign_off(&mac.id(), first, true));

    hub.restart();
    assert_eq!(
        (may(&hub, &mac), may(&hub, &other)),
        (Some(true), Some(false))
    );
    let first = its(&hub).approval;
    assert!(hub.link.set_sign_off(&mac.id(), first, false));
    assert_eq!(may(&hub, &mac), Some(false));
    assert!(hub.link.set_sign_off(&mac.id(), first, true));

    // It joins again. The right is gone, and a question that is still open is about the entry before.
    let id = mac.id();
    hub.link.remove(&id);
    assert!(
        !hub.link.set_sign_off(&id, first, true),
        "it is not on the list"
    );
    mac.state(LinkState::Removed);
    mac.joins(&hub);
    assert_eq!(may(&hub, &mac), Some(false));
    assert!(!hub.link.set_sign_off(&id, first, true));
    assert_eq!(may(&hub, &mac), Some(false));
    mac.restart();
    mac.state(LinkState::Connected);
    assert_eq!(may(&hub, &mac), Some(false));
}

/// Whoever hears that it is off knows that nothing still begins with the right.
#[test]
fn switching_off_waits_for_what_has_begun_with_the_right() {
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    let (id, approval) = (mac.id(), hub.now().macs[0].approval);
    assert!(hub.link.set_sign_off(&id, approval, true));
    let (began, begins) = std::sync::mpsc::channel();
    let ended = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            hub.link.while_approved(&id, |m| {
                assert!(m.sign_off);
                began.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(500));
                ended.store(true, SeqCst);
            })
        });
        begins.recv_timeout(STUCK).unwrap();
        assert!(hub.link.set_sign_off(&id, approval, false));
        assert!(ended.load(SeqCst), "it is off, and something still begins");
    });
    assert_eq!(hub.link.while_approved(&id, |m| m.sign_off), Some(false));
}

#[test]
fn a_right_that_cannot_be_saved_is_off() {
    use std::os::unix::fs::PermissionsExt;
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    let (id, approval) = (mac.id(), hub.now().macs[0].approval);
    let closed =
        |m| std::fs::set_permissions(hub.dir.path(), PermissionsExt::from_mode(m)).unwrap();
    let may = || hub.link.while_approved(&id, |m| m.sign_off);
    let saved = || {
        let text = std::fs::read(keep::file(hub.dir.path())).unwrap();
        serde_json::from_slice::<keep::Book>(&text).unwrap().macs[0].sign_off
    };
    closed(0o500);
    assert!(hub.link.set_sign_off(&id, approval, true));
    assert_eq!((may(), saved()), (Some(false), false));
    let now = hub.now();
    assert!(now.wrong.unwrap().contains("may still not sign off") && !now.stays);
    closed(0o700);
    assert!(hub.link.set_sign_off(&id, approval, true));
    assert_eq!((may(), saved(), hub.now().wrong), (Some(true), true, None));

    // Off at once, and it is said for as long as the disk has it otherwise.
    closed(0o500);
    assert!(hub.link.set_sign_off(&id, approval, false));
    assert_eq!((may(), saved()), (Some(false), true));
    hub.link.seen();
    let now = hub.now();
    assert!(now.wrong.unwrap().contains("could not be saved") && now.stays);
    closed(0o700);
    becomes("not saved later", || !saved());
    becomes("still says so", || hub.now().wrong.is_none());
    assert_eq!(may(), Some(false));
}

/// The warning is about what the next start would do, so nothing else that fails takes its place.
#[test]
fn an_off_that_is_not_saved_is_said_until_it_is() {
    use std::os::unix::fs::PermissionsExt;
    let (hub, first, second) = (Mac::new("Studio"), Mac::new("Laptop"), Mac::new("Tower"));
    first.joins(&hub);
    second.joins(&hub);
    let switch = |m: &Mac, may: bool| {
        let all = hub.now().macs;
        let its = all.iter().find(|a| a.id == m.id()).unwrap();
        assert!(hub.link.set_sign_off(&its.id, its.approval, may));
    };
    let closed =
        |m| std::fs::set_permissions(hub.dir.path(), PermissionsExt::from_mode(m)).unwrap();
    const WARNS: &str = "Laptop may not sign off any more, but that could not be saved. Millryte keeps trying. Do not quit it before this message is gone.";
    switch(&first, true);
    closed(0o500);
    switch(&first, false);
    assert_eq!(hub.now().wrong.as_deref(), Some(WARNS));
    switch(&second, true);
    let now = hub.now();
    let both = now.wrong.unwrap();
    let after = both.strip_prefix(WARNS).expect(&both);
    assert!(
        after.starts_with(" Tower may still not sign off, because"),
        "{both}"
    );
    assert!(now.stays);
    // Seen, only the second one goes.
    hub.link.seen();
    assert_eq!(hub.now().wrong.as_deref(), Some(WARNS));

    // Another one that is not saved stands beside it.
    hub.link.remove(&second.id());
    let both = hub.now().wrong.unwrap();
    assert!(
        both.starts_with(WARNS) && both.contains("Tower is cut off"),
        "{both}"
    );
    closed(0o700);
    becomes("still says so", || hub.now().wrong.is_none());
    let text = std::fs::read(keep::file(hub.dir.path())).unwrap();
    let macs = serde_json::from_slice::<keep::Book>(&text).unwrap().macs;
    assert_eq!((macs.len(), macs[0].sign_off), (1, false));
}

/// Nothing can be written, and the file still has the right: then on is what it says, and the warning would be wrong.
#[test]
fn on_again_after_an_off_that_was_not_saved_is_on_and_says_nothing_else() {
    use std::os::unix::fs::PermissionsExt;
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    let (id, approval) = (mac.id(), hub.now().macs[0].approval);
    let closed =
        |m| std::fs::set_permissions(hub.dir.path(), PermissionsExt::from_mode(m)).unwrap();
    assert!(hub.link.set_sign_off(&id, approval, true));
    closed(0o500);
    assert!(hub.link.set_sign_off(&id, approval, false));
    assert!(hub.now().wrong.is_some());
    assert!(hub.link.set_sign_off(&id, approval, true));
    let now = hub.now();
    assert_eq!(
        (now.macs[0].sign_off, now.wrong, now.stays),
        (true, None, false)
    );
    closed(0o700);
}

/// Whoever adds a caller has to change this, and says why.
#[test]
fn only_the_menu_and_the_program_for_tests_give_the_right() {
    fn all(at: &Path, found: &mut Vec<(String, usize, usize)>) {
        for e in std::fs::read_dir(at).unwrap() {
            let at = e.unwrap().path();
            if at.is_dir() {
                all(&at, found);
            } else if at.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&at).unwrap();
                let code = text.split("\n#[cfg(test)]\nmod tests").next().unwrap();
                let code: Vec<&str> = code.lines().map(str::trim_start).collect();
                let has = |what: &str| {
                    let lines = code.iter().filter(|l| !l.starts_with("//"));
                    lines.filter(|l| l.contains(what)).count()
                };
                // In any way of calling it, and past it.
                let (calls, writes) = (has("set_sign_off"), has(".sign_off = "));
                if (calls, writes) != (0, 0) {
                    found.push((at.display().to_string(), calls, writes));
                }
            }
        }
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = vec![];
    all(&src, &mut found);
    found.sort();
    let of = |(f, calls, writes): &(String, usize, usize)| {
        let file = f.strip_prefix(src.to_str().unwrap()).unwrap();
        (file.to_owned(), *calls, *writes)
    };
    let found: Vec<_> = found.iter().map(of).collect();
    // The last is the function itself.
    let known = [
        // On and off.
        ("/bin/app/menu.rs", 2, 0),
        ("/bin/headless.rs", 1, 0),
        ("/link/records.rs", 1, 1),
    ];
    assert_eq!(found, known.map(|(f, c, w)| (f.to_owned(), c, w)));
}

#[test]
fn a_list_that_cannot_be_read_is_said_and_stays() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(keep::file(d.path()), "not a list").unwrap();
    let link = start(d.path(), free(), "Studio", PACE);
    let now = link.status().unwrap();
    assert!(now.broken && now.stays && now.wrong.is_some() && !now.listens);
}

#[test]
fn a_key_that_is_not_approved_gets_nothing() {
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    let s = Stranger::new(Key::generate());
    let c = s.dial(&hub.id(), hub.port, wire::LINK);
    assert_eq!(s.end(&c), why::NOT_APPROVED);
    // Nobody lets a Mac join now, so there is not even a question.
    let c = s.dial(&hub.id(), hub.port, wire::JOIN);
    assert!(s.begins(&c).is_err());
    assert_eq!(s.end(&c), why::NOT_APPROVED);
    assert_eq!(hub.now().asking, []);
    // Nor does it hear what this Mac is called, also with a version that would not fit.
    let c = s.dial(&hub.id(), hub.port, wire::JOIN);
    assert!(s
        .begins_as(&c, wire::Speaks { link: 9, oldest: 9 })
        .is_err());
    assert_eq!(s.end(&c), why::NOT_APPROVED);
    // Also while it lets one join, being asked about is not being in.
    hub.link.let_join();
    let id = wire::hex(s.id.as_bytes());
    let c = s.dial(&hub.id(), hub.port, wire::LINK);
    assert_eq!(s.end(&c), why::NOT_APPROVED);
    assert_eq!(hub.link.while_approved(&id, |_| ()), None);
    assert_eq!(
        hub.link.while_approved(&mac.id(), |m| m.sign_off),
        Some(false)
    );
    mac.state(LinkState::Connected);
}

#[test]
fn it_needs_a_yes_on_both_screens() {
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    // Approved there, and refused here.
    hub.link.let_join();
    mac.link.join(&hub.at()).unwrap();
    hub.link.answer(hub.question().ticket, true);
    mac.number();
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        hub.now().macs.is_empty() && mac.now().joined.is_none(),
        "one yes is not enough"
    );
    mac.same(false);
    hub.until("still asks", |s| s.asking.is_empty().then_some(()));
    assert!(hub.now().macs.is_empty());
    // Yes here, and refused there.
    mac.link.join(&hub.at()).unwrap();
    mac.number();
    mac.same(true);
    hub.link.answer(hub.question().ticket, false);
    assert_eq!(mac.failed(), NotJoined::Refused);
    // Whoever was refused cannot ask again this time.
    mac.link.join(&hub.at()).unwrap();
    assert_eq!(mac.failed(), NotJoined::NotLetting);
    assert!(hub.now().asking.is_empty());
    assert!(!keep::file(mac.dir.path()).exists() && !keep::file(hub.dir.path()).exists());
}

#[test]
fn two_macs_that_ask_at_once_have_a_number_each_and_one_click_answers_one() {
    let hub = Mac::new("Studio");
    let (a, b) = (Mac::new("First"), Mac::new("Second"));
    hub.link.let_join();
    a.link.join(&hub.at()).unwrap();
    b.link.join(&hub.at()).unwrap();
    let both = hub.until("not both", |s| {
        (s.asking.len() == 2).then(|| s.asking.clone())
    });
    let of = |n: &str| both.iter().find(|q| q.name == n).unwrap();
    assert_eq!(
        (&of("First").number, &of("Second").number),
        (&a.number(), &b.number())
    );
    a.same(true);
    b.same(true);
    hub.link.answer(of("Second").ticket, true);
    b.state(LinkState::Connected);
    assert_eq!(hub.now().macs.len(), 1);
    assert_eq!(hub.now().macs[0].name, "Second");
    // The first one is still asking, and gets in with a click of its own.
    hub.link.answer(of("Second").ticket, true);
    assert_eq!(hub.now().macs.len(), 1);
    hub.link.answer(of("First").ticket, true);
    a.state(LinkState::Connected);
}

#[test]
fn a_second_request_takes_the_place_of_the_first_and_an_old_click_does_not_count() {
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    hub.link.let_join();
    mac.link.join(&hub.at()).unwrap();
    let old = hub.question();
    mac.link.stop_joining();
    hub.until("still asks", |s| s.asking.is_empty().then_some(()));
    mac.link.join(&hub.at()).unwrap();
    let new = hub.question();
    mac.number();
    assert_eq!(
        mac.link.same_number(&old.number, true),
        Answered::Over,
        "the number of before"
    );
    assert_ne!((old.ticket, &old.number), (new.ticket, &new.number));
    mac.number();
    mac.same(true);
    assert_eq!(hub.link.answer(old.ticket, true), Answered::Over);
    std::thread::sleep(Duration::from_millis(300));
    assert!(hub.now().macs.is_empty());
    hub.link.answer(new.ticket, true);
    mac.state(LinkState::Connected);
}

/// The rows of an open menu are as old as the menu. A no that comes after both have said yes has not kept the other Mac out, and "nothing
/// was changed" would be wrong.
#[test]
fn a_no_that_comes_after_the_approval_says_that_the_mac_is_in() {
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    hub.link.let_join();
    mac.link.join(&hub.at()).unwrap();
    let q = hub.question();
    mac.number();
    assert_eq!(hub.link.answer(q.ticket, true), Answered::InTime);
    mac.same(true);
    mac.state(LinkState::Connected);
    let laptop = Answered::Already("Laptop".into());
    assert_eq!(hub.link.answer(q.ticket, false), laptop);
    let studio = Answered::Already("Studio".into());
    assert_eq!(mac.link.stop_joining(), studio);
    assert_eq!(mac.link.same_number(&q.number, false), studio);
    assert_eq!(hub.now().macs.len(), 1);
    // Taken off since: then nothing has come of it.
    hub.link.remove(&hub.now().macs[0].id);
    assert_eq!(hub.link.answer(q.ticket, false), Answered::Over);
}

#[test]
fn a_yes_to_the_number_can_be_taken_back_until_the_other_mac_has_approved() {
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    hub.link.let_join();
    mac.link.join(&hub.at()).unwrap();
    let q = hub.question();
    mac.same(true);
    assert_eq!(mac.link.same_number(&q.number, false), Answered::InTime);
    hub.until("still asks", |s| s.asking.is_empty().then_some(()));
    assert_eq!(hub.link.answer(q.ticket, true), Answered::Over);
    assert!(hub.now().macs.is_empty() && mac.link.status().is_none());
}

/// How this Mac gives up a join after the user has said that the numbers are the same.
#[derive(Debug, Clone, Copy, PartialEq)]
enum GivesUp {
    AnotherNumber,
    StopJoining,
    TimeIsUp,
    /// Millryte is quit. Nobody sees its state any more, and its next start goes by the file.
    Quits,
}

/// Laptop gives up at the moment when `hub` approves it: first a little before, and later with each round. It is on its way to join, and
/// nobody has answered yet. Whether it has joined all the same.
fn gives_up_while_it_is_approved(mac: &Mac, hub: &Mac, how: GivesUp, round: u32) -> bool {
    let q = hub.question();
    mac.number();
    let shown = Instant::now();
    mac.same(true);
    let said = std::thread::scope(|t| {
        if how == GivesUp::TimeIsUp {
            // It counts from the moment when the number was shown there.
            let end = shown + mac.pace.people + Duration::from_millis(2) * round;
            let before = Duration::from_millis(15);
            std::thread::sleep(end.saturating_duration_since(Instant::now() + before));
            hub.link.answer(q.ticket, true);
            return None;
        }
        t.spawn(|| hub.link.answer(q.ticket, true));
        // Saving and the way over the network take a few milliseconds.
        std::thread::sleep(Duration::from_micros(700) * round);
        if how == GivesUp::Quits {
            mac.link.shut_down();
            return None;
        }
        Some(match how {
            GivesUp::AnotherNumber => mac.link.same_number(&q.number, false),
            _ => mac.link.stop_joining(),
        })
    });
    becomes("it does not end", || {
        let now = mac.link.status().and_then(|s| s.joining);
        matches!(now, None | Some(Joining::Failed { .. }))
    });
    // What is still on its way arrives.
    std::thread::sleep(Duration::from_millis(300));
    let file = std::fs::read(keep::file(mac.dir.path())).unwrap_or_default();
    let file: Option<keep::Book> = serde_json::from_slice(&file).ok();
    let joined = file
        .and_then(|b| b.records)
        .is_some_and(|r| r.name == hub.name && r.host == hub.at());
    match said {
        Some(Answered::Already(name)) => assert!(joined && name == hub.name, "{how:?} {round}"),
        // Before, it can have been joined to this very Mac.
        Some(Answered::InTime) => {}
        Some(Answered::Over) => panic!("{how:?} {round}: over"),
        None => {}
    }
    joined
}

fn each_way(rounds: u32, f: impl Fn(GivesUp, u32, Pace) + Sync) {
    let short = Pace {
        people: Duration::from_secs(3),
        ..PACE
    };
    std::thread::scope(|t| {
        let f = &f;
        t.spawn(move || (0..rounds).for_each(|n| f(GivesUp::AnotherNumber, n, PACE)));
        t.spawn(move || (0..rounds).for_each(|n| f(GivesUp::StopJoining, n, PACE)));
        t.spawn(move || (0..rounds.min(4)).for_each(|n| f(GivesUp::TimeIsUp, n, short)));
        t.spawn(move || (0..rounds.max(8)).for_each(|n| f(GivesUp::Quits, n, PACE)));
    });
}

/// Whoever comes first, both Macs have to agree in the end.
#[test]
fn giving_up_at_the_moment_of_the_approval_leaves_both_macs_agreed() {
    each_way(12, |how, round, pace| {
        let (hub, mac) = (Mac::new("Studio"), Mac::with("Laptop", pace));
        hub.link.let_join();
        mac.link.join(&hub.at()).unwrap();
        let joined = gives_up_while_it_is_approved(&mac, &hub, how, round);
        let on = hub.link.status().is_some_and(|s| !s.macs.is_empty());
        assert_eq!(on, joined, "{how:?} {round}");
    });
}

/// It is still joined by its old entry, so the other Mac must not take it off the list.
#[test]
fn giving_up_a_second_join_to_the_same_mac_keeps_the_first() {
    each_way(4, |how, round, pace| {
        let (mut hub, mut mac) = (Mac::new("Studio"), Mac::with("Laptop", pace));
        mac.joins(&hub);
        joins_while_the_old_link_comes_back(&mut hub, &mac, None);
        gives_up_while_it_is_approved(&mac, &hub, how, round);
        if how == GivesUp::Quits {
            mac.restart();
        }
        assert_eq!(hub.now().macs.len(), 1, "{how:?} {round}");
        mac.state(LinkState::Connected);
    });
}

#[test]
fn giving_up_a_join_to_another_mac_keeps_the_link_to_the_first() {
    each_way(4, |how, round, pace| {
        let (mut old, new) = (Mac::new("Studio"), Mac::new("Mini"));
        let mut mac = Mac::with("Laptop", pace);
        mac.joins(&old);
        joins_while_the_old_link_comes_back(&mut old, &mac, Some(&new));
        let joined = gives_up_while_it_is_approved(&mac, &new, how, round);
        let has = |m: &Mac| m.link.status().is_some_and(|s| !s.macs.is_empty());
        assert_eq!((has(&new), has(&old)), (joined, !joined), "{how:?} {round}");
        if how == GivesUp::Quits {
            mac.restart();
        }
        mac.state(LinkState::Connected);
    });
}

/// Without a limit, somebody in the middle could begin again and again until the number is the one on the other screen, and hang up
/// before anything is seen here.
#[test]
fn attempts_that_hang_up_before_the_number_is_shown_count_too() {
    let hub = Mac::new("Studio");
    hub.link.let_join();
    becomes("does not listen", || taken(hub.port));
    let id = greeting(hub.port);
    let mut got = 0;
    for _ in 0..15 {
        // A new key each time.
        let s = Stranger::new(Key::generate());
        // After the last one nothing listens any more.
        let Some(c) = s.try_dial(&id, hub.port, wire::JOIN) else {
            break;
        };
        match s.begins(&c) {
            Ok(_) => got += 1,
            Err(_) => break,
        }
        c.close(0u32.into(), b"");
    }
    assert_eq!(got, 10);
    let now = hub.now();
    assert!(now.letting.is_none() && now.wrong.unwrap().contains("too many times"));
    assert!(now.asking.is_empty());
}

/// Stands between a stranger and the other Mac, and can change the address that packets seem to come from. Counts bytes.
struct Between {
    port: u16,
    move_on: Arc<AtomicBool>,
    drop_answers: Arc<AtomicBool>,
    sent: Arc<AtomicUsize>,
    /// To the first address, and to the second one.
    back: [Arc<AtomicUsize>; 2],
}

fn between(to: u16) -> Between {
    let front = UdpSocket::bind("127.0.0.1:0").unwrap();
    let b = Between {
        port: front.local_addr().unwrap().port(),
        move_on: Arc::default(),
        drop_answers: Arc::default(),
        sent: Arc::default(),
        back: Default::default(),
    };
    let client = Arc::new(std::sync::Mutex::new(None));
    let backs = [0, 1].map(|n| {
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        s.connect(("127.0.0.1", to)).unwrap();
        let (s2, front, client) = (
            s.try_clone().unwrap(),
            front.try_clone().unwrap(),
            client.clone(),
        );
        let (count, drop) = (b.back[n].clone(), b.drop_answers.clone());
        std::thread::spawn(move || {
            let mut buf = [0; 2000];
            while let Ok(n) = s2.recv(&mut buf) {
                count.fetch_add(n, SeqCst);
                if let (false, Some(c)) = (drop.load(SeqCst), *client.lock().unwrap()) {
                    let _ = front.send_to(&buf[..n], c);
                }
            }
        });
        s
    });
    let (sent, move_on) = (b.sent.clone(), b.move_on.clone());
    std::thread::spawn(move || {
        let mut buf = [0; 2000];
        while let Ok((n, from)) = front.recv_from(&mut buf) {
            *client.lock().unwrap() = Some(from);
            sent.fetch_add(n, SeqCst);
            let _ = backs[usize::from(move_on.load(SeqCst))].send(&buf[..n]);
        }
    });
    b
}

#[test]
fn a_connection_cannot_move_to_another_address() {
    let hub = Mac::new("Studio");
    hub.link.let_join();
    let id = greeting(hub.port);
    let way = between(hub.port);
    let s = Stranger::new(Key::generate());
    let c = s.dial(&id, way.port, wire::JOIN);
    let (mut to, _lines) = s.begins(&c).unwrap();
    way.move_on.store(true, SeqCst);
    // Good packets of a good connection, from somewhere else.
    let _ = within(&s.rt, wire::send(&mut to, &Line::Value("11".repeat(32))));
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(
        way.back[1].load(SeqCst),
        0,
        "it answered to the new address"
    );
}

#[test]
fn nobody_gets_more_than_they_have_sent_before_they_show_that_the_address_is_theirs() {
    let hub = Mac::new("Studio");
    hub.link.let_join();
    let id = greeting(hub.port);
    let way = between(hub.port);
    way.drop_answers.store(true, SeqCst);
    let s = Stranger::new(Key::generate());
    assert!(s.try_dial(&id, way.port, wire::JOIN).is_none());
    let (sent, back) = (way.sent.load(SeqCst), way.back[0].load(SeqCst));
    assert!(back > 0 && back * 4 < sent, "{back} bytes for {sent}");
}

/// Goes as far as the number, and leaves the last step to the caller.
fn knocks(s: &Stranger, hub: &str, port: u16, name: &str) -> (Connection, SendStream) {
    let c = s.dial(hub, port, wire::JOIN);
    let to = Id::from_bytes(wire::unhex(hub).unwrap());
    let first = Line::Join {
        speaks: wire::SPEAKS,
        millryte: "1".into(),
        name: name.into(),
        commitment: millryte::link::commitment(&s.id, &to, &[7; 32]),
    };
    let to = within(&s.rt, async {
        let (mut to, from) = c.open_bi().await.unwrap();
        wire::send(&mut to, &first).await.unwrap();
        assert!(matches!(
            Lines::new(from, wire::SHORT).next().await,
            Ok(Line::Meet { .. })
        ));
        to
    });
    (c, to)
}

#[test]
fn no_more_than_three_ask_at_once_also_if_all_of_them_waited_with_the_last_step() {
    let hub = Mac::new("Studio");
    hub.link.let_join();
    let id = greeting(hub.port);
    let all: Vec<_> = (0..6).map(|_| Stranger::new(Key::generate())).collect();
    let mut waits: Vec<_> = all
        .iter()
        .map(|s| knocks(s, &id, hub.port, "Stranger"))
        .collect();
    for (s, (_, to)) in all.iter().zip(&mut waits) {
        let value = Line::Value(wire::hex(&[7; 32]));
        within(&s.rt, wire::send(to, &value)).unwrap();
    }
    hub.until("no question", |s| (s.asking.len() == 3).then_some(()));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(hub.now().asking.len(), 3);
}

#[test]
fn a_name_cannot_put_another_number_or_a_sentence_beside_ours() {
    let (hub, mac) = (Mac::new("Studio show 111 222, not"), Mac::new("Laptop"));
    hub.link.let_join();
    let s = Stranger::new(Key::generate());
    let name = "Laptop shows 333 444. \u{ff13}\u{2462}\u{217b} Ours";
    let (_c, mut to) = knocks(&s, &greeting(hub.port), hub.port, name);
    let value = Line::Value(wire::hex(&[7; 32]));
    within(&s.rt, wire::send(&mut to, &value)).unwrap();
    let q = hub.question();
    assert_eq!(q.name, "Laptop shows Ours");
    assert_ne!(q.number, "333 444");
    // On the joining Mac stands what its user typed.
    mac.link.join(&hub.at()).unwrap();
    let shown = mac.until("no number", |s| match &s.joining {
        Some(Joining::Compare { name, .. }) => Some(name.clone()),
        _ => None,
    });
    assert_eq!(shown, hub.at());
}

#[test]
fn a_value_that_was_not_committed_to_is_refused() {
    let hub = Mac::new("Studio");
    hub.link.let_join();
    becomes("does not listen", || taken(hub.port));
    let s = Stranger::new(Key::generate());
    let c = s.dial(&greeting(hub.port), hub.port, wire::JOIN);
    let (mut to, _lines) = s.begins(&c).unwrap();
    within(&s.rt, wire::send(&mut to, &Line::Value("11".repeat(32)))).unwrap();
    assert_eq!(s.end(&c), why::WRONG);
    assert!(hub.now().asking.is_empty());
}

/// Somebody who answers in the place of the Mac with the records, and passes themselves off to it as the joining one.
#[test]
fn somebody_in_the_middle_leads_to_two_numbers_and_cannot_say_yes_for_the_user() {
    let mac = Mac::new("Laptop");
    let hub = Mac::new("Studio");
    hub.link.let_join();
    becomes("does not listen", || taken(hub.port));
    let real = greeting(hub.port);

    let port = free();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let key = Key::generate();
    let me = key.public();
    let (told, lied) = std::sync::mpsc::channel();
    let hub_at = SocketAddr::from((Ipv4Addr::LOCALHOST, hub.port));
    rt.spawn(async move {
        use tokio::io::AsyncWriteExt;
        let all = std::sync::Arc::new(|_: &Id| net::Lets::In);
        let ep = Endpoint::new(key, port, PACE.silence, Some((&[wire::JOIN], all))).unwrap();
        let l = tokio::net::TcpListener::bind(("0.0.0.0", port))
            .await
            .unwrap();
        let (mut c, _) = l.accept().await.unwrap();
        let own = format!("{{\"millryte\":\"{}\"}}\n", wire::hex(me.as_bytes()));
        c.write_all(own.as_bytes()).await.unwrap();
        drop(c);
        let from_mac = ep.accept().await.unwrap().await.unwrap();
        let id = Id::from_bytes(wire::unhex(&real).unwrap());
        let to_hub = ep.connect(id, &[hub_at], wire::JOIN, PACE.line).await;
        let to_hub = to_hub.unwrap();
        // Every line is passed on. The commitment holds the keys, so it cannot be: it has to be one of its own.
        let (mut mac_to, mac_from) = from_mac.accept_bi().await.unwrap();
        let (mut hub_to, hub_from) = to_hub.open_bi().await.unwrap();
        let (mut mac_from, mut hub_from) = (Lines::new(mac_from, 4096), Lines::new(hub_from, 4096));
        let Line::Join {
            speaks,
            millryte,
            name,
            ..
        } = mac_from.next().await.unwrap()
        else {
            panic!()
        };
        let mine = [7; 32];
        let commitment = millryte::link::commitment(&me, &id, &mine);
        wire::send(
            &mut hub_to,
            &Line::Join {
                speaks,
                millryte,
                name,
                commitment,
            },
        )
        .await
        .unwrap();
        let meet = hub_from.next().await.unwrap();
        wire::send(&mut mac_to, &meet).await.unwrap();
        let _ = mac_from.next().await.unwrap();
        wire::send(&mut hub_to, &Line::Value(wire::hex(&mine)))
            .await
            .unwrap();
        // And now the lie: approved, before anybody has said so.
        wire::send(&mut mac_to, &Line::Approved).await.unwrap();
        told.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    std::thread::sleep(Duration::from_millis(300));
    mac.link.join(&format!("localhost:{port}")).unwrap();
    let q = hub.question();
    lied.recv_timeout(Duration::from_secs(10)).unwrap();
    // The number may be gone already, because of the lie.
    if let Some(Joining::Compare { number, .. }) = mac.now().joining {
        assert_ne!(number, q.number);
    }
    assert_eq!(mac.failed(), NotJoined::Wrong);
    assert!(mac.now().joined.is_none());
    assert!(hub.now().macs.is_empty());
}

#[test]
fn another_mac_at_the_same_name_is_not_taken_for_the_right_one() {
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    let port = hub.port;
    let kept = std::fs::read(keep::file(mac.dir.path())).unwrap();
    drop(hub);
    mac.state(LinkState::CannotReach);
    // It takes the address, and lets Macs join.
    let dir = tempfile::tempdir().unwrap();
    let other = start(dir.path(), port, "Studio", PACE);
    other.let_join();
    mac.state(LinkState::AnotherMac);
    assert_eq!(std::fs::read(keep::file(mac.dir.path())).unwrap(), kept);
    other.shut_down();
}

#[test]
fn versions_that_do_not_fit_name_the_mac_to_update_and_it_goes_on_after_that() {
    let (hub, mut mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    let speaks =
        |m: &Mac, text: &str| std::fs::write(m.dir.path().join("test-speaks"), text).unwrap();
    speaks(&hub, r#"{"link":3,"oldest":2}"#);
    hub.link.let_join();
    mac.link.join(&hub.at()).unwrap();
    assert_eq!(mac.failed(), NotJoined::Versions(Update::This));
    assert!(hub.now().asking.is_empty(), "nobody is asked about it");
    std::fs::remove_file(hub.dir.path().join("test-speaks")).unwrap();
    mac.joins(&hub);
    speaks(&hub, r#"{"link":3,"oldest":2}"#);
    mac.restart();
    mac.state(LinkState::Versions(Update::This));
    hub.until("does not say so", |s| {
        (s.macs[0].versions == Some(Update::Other)).then_some(())
    });
    assert!(!hub.now().macs[0].connected);
    // A number is missing.
    speaks(&hub, r#"{"link":1}"#);
    mac.restart();
    mac.state(LinkState::Versions(Update::Unknown));
    std::fs::remove_file(hub.dir.path().join("test-speaks")).unwrap();
    mac.state(LinkState::Connected);
}

#[test]
fn a_mac_that_leaves_is_normal_again_and_off_the_list() {
    let (hub, mut mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    let id = mac.id();
    mac.link.leave().unwrap();
    hub.until("still there", |s| s.macs.is_empty().then_some(()));
    assert_eq!(mac.link.status(), None);
    assert!(keep::file(mac.dir.path()).exists(), "never deleted");
    mac.restart();
    assert_eq!(mac.link.status(), None);
    mac.joins(&hub);
    assert_eq!(mac.id(), id, "the same Mac as before");
}

/// This Mac's own records, played by a few words.
#[derive(Default)]
struct Moves {
    aside: AtomicBool,
    /// Some are back, and the others are not.
    half: AtomicBool,
    /// Leaving stops halfway.
    fails: AtomicBool,
    /// Whoever sets them aside stands still.
    stands: AtomicBool,
    standing: AtomicBool,
    /// What each try has heard when it asked whether it is still wanted.
    wanted: Mutex<Vec<bool>>,
}

struct Played(Arc<Moves>);

impl Own for Played {
    fn check(&self) -> Result<(), String> {
        Ok(())
    }

    fn set_aside(
        &self,
        _: Instant,
        wanted: &dyn Fn() -> bool,
        write: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Option<Old>, String> {
        let m = &self.0;
        while m.stands.load(SeqCst) {
            m.standing.store(true, SeqCst);
            std::thread::sleep(Duration::from_millis(5));
        }
        m.standing.store(false, SeqCst);
        let w = wanted();
        m.wanted.lock().unwrap().push(w);
        if !w || (!m.aside.load(SeqCst) && !write("20261229-101500")) {
            return Ok(None);
        }
        m.aside.store(true, SeqCst);
        m.half.store(false, SeqCst);
        Ok(Some(Old::default()))
    }

    fn put_back(&self, write: &mut dyn FnMut() -> bool) -> Result<(), String> {
        let m = &self.0;
        if m.fails.load(SeqCst) {
            m.half.store(true, SeqCst);
            return Err("Floor could not be put back".into());
        }
        if write() {
            m.aside.store(false, SeqCst);
            m.half.store(false, SeqCst);
        }
        Ok(())
    }

    fn now(&self) -> Option<(Old, bool)> {
        let aside = self.0.aside.load(SeqCst);
        aside.then(|| (Old::default(), !self.0.half.load(SeqCst)))
    }

    fn tidy(&self) {}
}

/// Review of DEV-1994: the menu looked as if nothing had happened, and nobody tried again before the next start.
#[test]
fn leaving_that_stops_halfway_is_said_and_the_rest_is_set_aside_again_unless_the_mac_has_left() {
    let (hub, mut mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    let m = Arc::new(Moves::default());
    mac.link.shut_down();
    let (home, near) = (mac.dir.path(), find::at_home as fn(Ipv4Addr) -> bool);
    let mut w = with(home, mac.port, mac.name, PACE, near, at_once(), None);
    w.own = Some(Box::new(Played(m.clone())));
    mac.link = Link::start(w);
    mac.joins(&hub);
    assert_eq!(*m.wanted.lock().unwrap(), [true]);
    let says = || {
        let old = mac.now().old.unwrap_or_default();
        words::old(&old).join(" ")
    };

    m.fails.store(true, SeqCst);
    m.stands.store(true, SeqCst);
    let why = mac.link.leave().unwrap_err();
    let text = says();
    assert!(
        text.contains("Leaving is not finished") && text.contains(&why),
        "{text}"
    );
    assert!(mac.now().needs_attention());
    m.stands.store(false, SeqCst);
    becomes("it is still said", || says().is_empty());
    assert!(!m.half.load(SeqCst), "nobody has set the rest aside");
    assert_eq!(*m.wanted.lock().unwrap(), [true, true]);
    mac.state(LinkState::Connected);

    // The next try is under way when the user leaves after all.
    m.stands.store(true, SeqCst);
    mac.link.leave().unwrap_err();
    becomes("nobody tries", || m.standing.load(SeqCst));
    m.fails.store(false, SeqCst);
    mac.link.leave().unwrap();
    assert_eq!(mac.link.status(), None);
    m.stands.store(false, SeqCst);
    let tries = || m.wanted.lock().unwrap().clone();
    becomes("it has not asked", || tries() == [true, true, false]);
    assert!(!m.aside.load(SeqCst));
}

#[test]
fn after_sleep_it_connects_afresh_and_does_not_wait_for_the_old_connection_to_end() {
    // Longer than the test: only waking up can end the old one.
    let slow = Pace {
        silence: Duration::from_secs(60),
        again: Duration::from_millis(700),
        ..PACE
    };
    let (hub, mac) = (Mac::with("Studio", slow), Mac::with("Laptop", slow));
    mac.joins(&hub);
    std::thread::sleep(Duration::from_millis(300));
    mac.link.woke();
    mac.state(LinkState::Connecting);
    mac.state(LinkState::Connected);
    hub.until("not back", |s| s.macs[0].connected.then_some(()));
}

#[test]
fn what_cannot_be_read_opens_nothing_and_says_so() {
    let (mut hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    hub.link.shut_down();
    std::fs::write(keep::file(hub.dir.path()), "{").unwrap();
    hub.restart();
    hub.link.let_join();
    std::thread::sleep(Duration::from_millis(500));
    assert!(!taken(hub.port));
    assert!(hub.now().wrong.unwrap().contains("cannot tell"));
    assert!(hub.link.join("localhost:1").is_err());
    assert!(!hub.link.is_free());
}

#[test]
fn a_mac_that_is_a_moment_too_early_still_joins() {
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.link.join(&hub.at()).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    hub.link.let_join();
    let both = || format!("{:#?}\n{:#?}", mac.now(), hub.now());
    becomes_or("no question", || !hub.now().asking.is_empty(), both);
    assert_eq!(hub.question().number, mac.number());
}

#[test]
fn a_name_that_leads_nowhere_and_a_mac_that_lets_nobody_join_are_told_apart() {
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.link.join(&hub.at()).unwrap();
    assert_eq!(mac.failed(), NotJoined::NotLetting);
    assert!(mac.link.join("example.com").is_err());
    mac.link.seen();
    assert_eq!(mac.link.status(), None);
}

/// How often this Mac has looked, and whether it finds the other one.
static LOOKS: AtomicUsize = AtomicUsize::new(0);
static FOUND: AtomicBool = AtomicBool::new(false);

#[test]
fn a_long_search_that_is_given_up_ends_and_the_next_join_is_the_only_one() {
    let pace = Pace {
        look: Duration::from_millis(100),
        ..PACE
    };
    let (hub, mut mac) = (Mac::new("Studio"), Mac::with("Laptop", pace));
    mac.link.shut_down();
    mac.link = start_near(mac.dir.path(), mac.port, "Laptop", pace, |_| {
        LOOKS.fetch_add(1, SeqCst);
        FOUND.load(SeqCst)
    });
    hub.link.let_join();
    let looks_on = || {
        mac.link.join(&hub.at()).unwrap();
        mac.until("it does not look on", |s| {
            matches!(
                s.joining,
                Some(Joining::Looking {
                    so_far: Some(_),
                    ..
                })
            )
            .then_some(())
        });
    };
    looks_on();
    mac.link.stop_joining();
    assert_eq!(mac.link.status().and_then(|s| s.joining), None);
    // One that had begun may still end.
    std::thread::sleep(Duration::from_millis(300));
    let looks = LOOKS.load(SeqCst);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(LOOKS.load(SeqCst), looks, "it still looks");
    assert_eq!(mac.link.status().and_then(|s| s.joining), None);
    // Given up again, and at once the next one, which finds it.
    looks_on();
    mac.link.stop_joining();
    FOUND.store(true, SeqCst);
    mac.joins(&hub);
    let now = hub.now();
    assert_eq!((now.macs.len(), now.asking.len()), (1, 0), "{now:#?}");
}

/// An attempt that is given up, at whatever moment, says nothing any more: neither while nobody joins nor over the next attempt.
#[test]
fn joins_that_are_given_up_again_and_again_leave_nothing_behind() {
    static NEAR: AtomicBool = AtomicBool::new(false);
    let pace = Pace {
        look: Duration::from_millis(5),
        ..PACE
    };
    let (hub, mut mac) = (Mac::new("Studio"), Mac::with("Laptop", pace));
    mac.link.shut_down();
    mac.link = start_near(mac.dir.path(), mac.port, "Laptop", pace, |_| {
        NEAR.load(SeqCst)
    });
    let joining = || mac.link.status().and_then(|s| s.joining);
    // Never the same one twice in a row, so that it shows who has written.
    let names = [hub.at(), format!("localhost:{}", free())];
    for round in 0..400 {
        let name = &names[round % 2];
        mac.link.join(name).unwrap();
        // Up to 20 ms, another time in each round.
        std::thread::sleep(Duration::from_micros(round as u64 * 97 % 20_000));
        let now = joining();
        let mine = matches!(&now, Some(Joining::Looking { host, .. }) if host == name);
        assert!(mine, "round {round}, {name}: {now:?}");
        mac.link.stop_joining();
        // After every second one, the next begins at once.
        for _ in 0..round % 2 * 3 {
            assert_eq!(joining(), None, "round {round}");
            std::thread::sleep(Duration::from_micros(500));
        }
    }
    NEAR.store(true, SeqCst);
    mac.joins(&hub);
    let now = hub.now();
    assert_eq!((now.macs.len(), now.asking.len()), (1, 0), "{now:#?}");
}

/// A port that takes no more connections: the next one gets no answer at all, as when macOS holds it back.
struct Full {
    _port: TcpListener,
    _waiting: Vec<TcpStream>,
}

impl Full {
    fn new(port: u16) -> Full {
        use std::os::fd::AsRawFd;
        let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let listener = TcpListener::bind(at).unwrap();
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 1) }, 0);
        let mut waiting = vec![];
        while let Ok(c) = TcpStream::connect_timeout(&at, Duration::from_millis(300)) {
            waiting.push(c);
            assert!(waiting.len() < 300, "it is never full");
        }
        Full {
            _port: listener,
            _waiting: waiting,
        }
    }
}

#[test]
fn a_connection_that_gets_no_answer_at_first_is_tried_again() {
    let pace = Pace {
        look: Duration::from_millis(200),
        ..PACE
    };
    let (hub, mac) = (Mac::new("Studio"), Mac::with("Laptop", pace));
    let full = Full::new(hub.port);
    mac.link.join(&hub.at()).unwrap();
    mac.until("it does not say that nobody answers", |s| {
        let failed = matches!(s.joining, Some(Joining::Failed { .. }));
        assert!(!failed, "it gave up: {s:#?}");
        let so_far = Some(NotJoined::NoAnswer);
        matches!(&s.joining, Some(Joining::Looking { so_far: s, .. }) if *s == so_far).then_some(())
    });
    drop(full);
    hub.link.let_join();
    // The same join goes on, without another click.
    let (asks, number) = (hub.question(), mac.number());
    assert_eq!(asks.number, number);
    hub.link.answer(asks.ticket, true);
    mac.same(true);
    mac.state(LinkState::Connected);
    let now = hub.now();
    assert_eq!((now.macs.len(), now.asking.len()), (1, 0), "{now:#?}");
}

/// Something that takes the connection and says nothing: the wait for its key ends, too.
#[test]
fn a_first_contact_that_is_given_up_ends() {
    let there = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mac = Mac::new("Laptop");
    let port = there.local_addr().unwrap().port();
    mac.link.join(&format!("localhost:{port}")).unwrap();
    let mut c = comes(&there);
    mac.link.stop_joining();
    c.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    assert_eq!(c.read(&mut [0]).ok(), Some(0), "it still waits");
    there.set_nonblocking(true).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    assert!(there.accept().is_err(), "it tries again");
}

/// What a listening Mac lets in, seen from this Mac, which is not near then.
#[test]
fn only_the_home_network_gets_an_answer() {
    let mut hub = Mac::new("Studio");
    hub.link.let_join();
    let id = greeting(hub.port);
    hub.link.shut_down();
    hub.link = start_near(hub.dir.path(), hub.port, "Studio", PACE, |_| false);
    hub.link.let_join();
    becomes("does not listen", || {
        TcpListener::bind((Ipv4Addr::UNSPECIFIED, hub.port)).is_err()
    });
    let mut text = String::new();
    let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, hub.port)).unwrap();
    c.set_read_timeout(Some(STUCK)).unwrap();
    let end = c.read_to_string(&mut text).map_err(|e| e.kind());
    assert_eq!(text, "", "it gives its key to somebody outside");
    // Closed, in whichever way. An answer that did not come in time would look the same.
    use std::io::ErrorKind::{TimedOut, WouldBlock};
    assert!(
        !matches!(end, Err(TimedOut | WouldBlock)),
        "it does not close it"
    );
    let s = Stranger::new(Key::generate());
    let c = s.try_dial(&id, hub.port, wire::JOIN);
    assert!(c.is_none(), "it lets somebody outside in");
}

#[test]
fn the_only_mac_that_was_removed_while_away_is_told_what_may_have_happened_and_can_join_again() {
    let (hub, mut mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    mac.link.shut_down();
    hub.link.remove(&mac.id());
    becomes("still listens", || !taken(hub.port));
    mac.restart();
    // Nobody listens there any more, so it cannot know.
    mac.state(LinkState::CannotReach);
    let (_, below) = words::joined(&mac.now().joined.unwrap());
    for says in [
        "same network",
        "this Mac was removed there",
        "join again",
        "on its own",
    ] {
        assert!(below.contains(says), "{below}");
    }
    mac.joins(&hub);
}

#[test]
fn a_mac_that_was_removed_still_knows_that_after_a_start_without_the_other_one() {
    let (hub, mut mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    hub.link.remove(&mac.id());
    mac.state(LinkState::Removed);
    hub.link.shut_down();
    mac.restart();
    mac.until("not known", |s| {
        let is = s.joined.as_ref()?.state;
        assert_ne!(is, LinkState::CannotReach, "it has forgotten that");
        (is == LinkState::Removed).then_some(())
    });
}

#[test]
fn an_attempt_from_before_the_user_stopped_it_is_no_question_in_the_next_letting() {
    let hub = Mac::new("Studio");
    hub.link.let_join();
    let s = Stranger::new(Key::generate());
    let (c, mut to) = knocks(&s, &greeting(hub.port), hub.port, "Stranger");
    // The socket has to stay open for this, so a second letting begins at once.
    hub.link.let_join();
    let value = Line::Value(wire::hex(&[7; 32]));
    within(&s.rt, wire::send(&mut to, &value)).unwrap();
    assert_eq!(s.end(&c), why::NOT_JOINING);
    assert!(hub.now().asking.is_empty());
}

#[test]
fn a_name_that_looks_like_an_approved_one_is_pointed_out() {
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    hub.link.let_join();
    let s = Stranger::new(Key::generate());
    let (_c, mut to) = knocks(&s, &greeting(hub.port), hub.port, "Laptop.");
    let value = Line::Value(wire::hex(&[7; 32]));
    within(&s.rt, wire::send(&mut to, &value)).unwrap();
    let q = hub.question();
    assert_eq!((q.name.as_str(), q.same_name), ("Laptop", true));
}

#[test]
fn a_port_that_another_program_has_is_said_also_if_only_the_greeting_needs_it() {
    let hub = Mac::new("Studio");
    let other = TcpListener::bind((Ipv4Addr::UNSPECIFIED, hub.port)).unwrap();
    hub.link.let_join();
    let wrong = hub.until("not a word", |s| s.wrong.clone());
    assert_eq!(wrong, words::port_taken(hub.port));
    let now = hub.now();
    assert!(now.port_taken && now.stays && !now.broken);
    drop(other);
    hub.until("still says so", |s| s.wrong.is_none().then_some(()));
    greeting(hub.port);
}

#[test]
fn removing_a_mac_that_is_on_the_list_twice_removes_it() {
    let (mut hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    hub.link.shut_down();
    let at = keep::file(hub.dir.path());
    let mut b: keep::Book = serde_json::from_slice(&std::fs::read(&at).unwrap()).unwrap();
    b.macs.push(b.macs[0].clone());
    keep::save(hub.dir.path(), &b).unwrap();
    hub.restart();
    hub.until("not back", |s| s.macs[0].connected.then_some(()));
    hub.link.remove(&mac.id());
    assert!(hub.now().macs.is_empty());
    mac.state(LinkState::Removed);
}

#[test]
fn the_name_in_the_file_is_the_one_from_now() {
    let (mut hub, mac) = (Mac::new("Old Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    let named = |m: &Mac| {
        let b = std::fs::read(keep::file(m.dir.path())).unwrap();
        serde_json::from_slice::<keep::Book>(&b).unwrap().name
    };
    assert_eq!(named(&hub), "Old Studio");
    hub.name = "Studio";
    hub.restart();
    assert_eq!(named(&hub), "Studio");
    // Copied to another Mac: another hardware id, and a name of its own.
    hub.link.shut_down();
    let at = hub.dir.path().join("mac.key");
    let mut k: serde_json::Value = serde_json::from_slice(&std::fs::read(&at).unwrap()).unwrap();
    k["hardware"] = "another".into();
    std::fs::write(&at, k.to_string()).unwrap();
    let before = hub.id();
    hub.name = "New Studio";
    hub.restart();
    assert_ne!(hub.id(), before);
    assert_eq!(named(&hub), "New Studio");
}

#[test]
fn a_mac_that_says_nothing_at_first_is_asked_again() {
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    // Takes the connection, and ends it without a word.
    let busy = TcpListener::bind((Ipv4Addr::UNSPECIFIED, hub.port)).unwrap();
    mac.link.join(&hub.at()).unwrap();
    drop(comes(&busy));
    drop(busy);
    hub.link.let_join();
    assert_eq!(hub.question().number, mac.number());
}

/// Laptop cannot reach Studio, and its user begins to join a Mac: `to`, or Studio again. Studio is back before both have said yes.
fn joins_while_the_old_link_comes_back(hub: &mut Mac, mac: &Mac, to: Option<&Mac>) {
    hub.link.shut_down();
    mac.state(LinkState::CannotReach);
    if let Some(to) = to {
        to.link.let_join();
    }
    // Studio is not there yet, so this waits for it. Once connected, no join could begin.
    mac.link.join(&to.unwrap_or(hub).at()).unwrap();
    hub.restart();
    if to.is_none() {
        hub.link.let_join();
    }
    mac.state(LinkState::Connected);
}

#[test]
fn joining_the_same_mac_again_while_the_old_link_comes_back_keeps_it_joined() {
    let (mut hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    joins_while_the_old_link_comes_back(&mut hub, &mac, None);
    let (q, n) = (hub.question(), mac.number());
    assert_eq!(q.number, n);
    hub.link.answer(q.ticket, true);
    mac.same(true);
    mac.until("still joining", |s| s.joining.is_none().then_some(()));
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        assert_eq!(hub.now().macs.len(), 1, "taken off the list");
        assert_ne!(mac.now().joined.unwrap().state, LinkState::Removed);
        std::thread::sleep(Duration::from_millis(20));
    }
    mac.state(LinkState::Connected);
}

#[test]
fn joining_another_mac_says_goodbye_to_the_one_before() {
    let (mut hub, mac, new) = (
        Mac::new("Studio"),
        Mac::new("Laptop"),
        Mac::new("New Studio"),
    );
    mac.joins(&hub);
    joins_while_the_old_link_comes_back(&mut hub, &mac, Some(&new));
    new.link.answer(new.question().ticket, true);
    mac.same(true);
    new.until("not on the list", |s| s.macs.first().map(|_| ()));
    becomes("still on the list of the one before", || {
        hub.link.status().is_none()
    });
    assert_eq!(mac.now().joined.unwrap().name, "New Studio");
}

#[test]
fn a_join_that_cannot_be_saved_here_is_none_there_either() {
    use std::os::unix::fs::PermissionsExt;
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    hub.link.let_join();
    mac.link.join(&hub.at()).unwrap();
    let q = hub.question();
    mac.number();
    let closed =
        |m| std::fs::set_permissions(mac.dir.path(), PermissionsExt::from_mode(m)).unwrap();
    closed(0o500);
    hub.link.answer(q.ticket, true);
    mac.same(true);
    mac.until("no word", |s| match &s.joining {
        Some(Joining::Failed { why, .. }) => {
            assert!(matches!(why, NotJoined::NotSaved(_)), "{why:?}");
            Some(())
        }
        _ => None,
    });
    closed(0o700);
    becomes("still on the list", || hub.link.status().is_none());
}

/// Its key is gone, so it joins the same Mac with a new one, and that comes to nothing. The old entry stays: nobody can say goodbye for it.
#[test]
fn a_new_key_that_came_to_nothing_does_not_stay_on_the_list() {
    use std::os::unix::fs::PermissionsExt;
    let (hub, mut mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    let ids = || -> Vec<String> { hub.now().macs.iter().map(|m| m.id.clone()).collect() };
    let before = ids();
    assert_eq!(before.len(), 1);

    mac.link.shut_down();
    std::fs::remove_file(mac.dir.path().join("mac.key")).unwrap();
    mac.restart();
    mac.state(LinkState::JoinAgain);
    hub.link.let_join();
    mac.link.join(&hub.at()).unwrap();
    let q = hub.question();
    mac.number();
    let closed =
        |m| std::fs::set_permissions(mac.dir.path(), PermissionsExt::from_mode(m)).unwrap();
    closed(0o500);
    hub.link.answer(q.ticket, true);
    mac.same(true);
    // It is saved only after the other Mac has approved it.
    mac.until("no word", |s| match &s.joining {
        Some(Joining::Failed { why, .. }) => {
            assert!(matches!(why, NotJoined::NotSaved(_)), "{why:?}");
            Some(())
        }
        _ => None,
    });
    closed(0o700);
    becomes("the new key stays on the list", || ids() == before);
}

#[test]
fn somebody_with_this_macs_own_key_is_no_other_mac() {
    let (hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    hub.link.let_join();
    let s = Stranger::new(hub.key());
    if let Some(c) = s.try_dial(&hub.id(), hub.port, wire::JOIN) {
        assert!(s.begins(&c).is_err());
    }
    assert!(hub.now().asking.is_empty());
}

#[test]
fn nobody_is_told_to_come_before_the_link_listens() {
    let hub = Mac::new("Studio");
    let other = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, hub.port)).unwrap();
    hub.link.let_join();
    let end = Instant::now() + Duration::from_secs(1);
    while Instant::now() < end {
        let c = TcpStream::connect((Ipv4Addr::LOCALHOST, hub.port));
        assert!(c.is_err(), "it greets, and the link does not listen");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(other);
    greeting(hub.port);
}

/// The user has to join the Macs again at two screens after "removed". So only that word leads there, and no other end of a connection.
#[test]
fn only_the_word_that_it_was_removed_makes_a_mac_removed() {
    #[derive(Debug, Clone, Copy)]
    enum End {
        /// In the handshake: it cannot tell now.
        NotNow,
        Code(u32),
        /// Without a reason, after the hello came.
        Hello(u32),
        Garbage,
        /// The socket is gone without a word, as after a crash.
        Crash,
    }
    let quiet = Pace {
        silence: Duration::from_secs(1),
        ..PACE
    };
    let (hub, mac) = (Mac::new("Studio"), Mac::with("Laptop", quiet));
    mac.joins(&hub);
    let key = hub.key();
    hub.link.shut_down();
    becomes("still listens", || !taken(hub.port));
    let mut ends = vec![End::NotNow, End::Garbage, End::Hello(why::DONE), End::Crash];
    // Every number but the two, and some that a later version could have.
    let codes = (0..12).chain([255, 70_000]);
    ends.extend(
        codes
            .filter(|n| ![why::NOT_APPROVED, why::REMOVED].contains(n))
            .map(End::Code),
    );
    ends.push(End::Code(why::REMOVED));
    let last = ends.len() - 1;
    let rt = tokio::runtime::Runtime::new().unwrap();
    for (n, end) in ends.into_iter().enumerate() {
        // Each time it has come back by itself after the last one.
        within(&rt, async {
            let lets = move |_: &Id| match end {
                End::NotNow => net::Lets::NotNow,
                _ => net::Lets::In,
            };
            let ep = loop {
                let lets = Some((&[wire::LINK][..], Arc::new(lets) as Arc<_>));
                match Endpoint::new(key.clone(), hub.port, PACE.silence, lets) {
                    Ok(ep) => break ep,
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            };
            let come = tokio::time::timeout(Duration::from_secs(20), ep.accept()).await;
            let come = come.unwrap_or_else(|_| panic!("it does not come back before {end:?}"));
            let c = come.unwrap().accept().unwrap().await;
            match (end, c) {
                (End::NotNow, c) => assert!(c.is_err()),
                (End::Code(n), Ok(c)) => c.close(wire::code(n), b""),
                (End::Hello(n), Ok(c)) => {
                    let _ = c.accept_bi().await;
                    c.close(wire::code(n), b"");
                }
                (End::Garbage, Ok(c)) => {
                    let (mut to, _from) = c.accept_bi().await.unwrap();
                    to.write_all(b"removed\n").await.unwrap();
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                (End::Crash, Ok(_)) => {}
                (_, Err(e)) => panic!("{end:?}: {e}"),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            if !matches!(end, End::Crash) {
                ep.close().await;
            }
        });
        if n < last {
            let now = mac.now().joined.unwrap().state;
            assert_ne!(now, LinkState::Removed, "after {end:?}");
            let kept = std::fs::read(keep::file(mac.dir.path())).unwrap();
            let kept: keep::Book = serde_json::from_slice(&kept).unwrap();
            assert!(!kept.records.unwrap().removed, "after {end:?}");
        }
    }
    mac.state(LinkState::Removed);
}

#[test]
fn a_mac_that_is_quitting_or_cannot_read_its_list_says_removed_to_nobody() {
    let (mut hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    let stop = AtomicBool::new(false);
    let (id, port) = (hub.id(), hub.port);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                let like = Stranger::new(mac.key());
                while !stop.load(SeqCst) {
                    if let Some(c) = like.try_dial(&id, port, wire::LINK) {
                        let end = async { tokio::time::timeout(PACE.line, c.closed()).await };
                        let _ = within(&like.rt, end);
                        let said = net::closed(&c);
                        assert!(![Some(why::NOT_APPROVED), Some(why::REMOVED)].contains(&said));
                    }
                }
            });
        }
        let _stops = Stops(&stop);
        for _ in 0..12 {
            hub.link.shut_down();
            hub.restart();
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}

/// The one case in which a Mac that has not joined stays on the list: saving takes longer than the other one waits, and then fails.
#[test]
fn a_mac_that_is_still_on_the_list_joins_again_and_is_there_once() {
    use std::os::unix::fs::PermissionsExt;
    let quick = Pace {
        line: Duration::from_secs(2),
        waits: Duration::from_secs(2),
        ..PACE
    };
    let hub = Mac::with("Studio", quick);
    let dir = tempfile::tempdir().unwrap();
    // Its name is asked for between the last look at the clock and saving.
    let slow = Arc::new(AtomicBool::new(false));
    let link = Link::start(With {
        moving: None,
        own: None,
        near: find::at_home,
        home: dir.path().into(),
        real: false,
        port: free(),
        pace: quick,
        name: {
            let slow = slow.clone();
            Box::new(move || {
                if slow.load(SeqCst) {
                    std::thread::sleep(Duration::from_secs(4));
                }
                "Laptop".into()
            })
        },
        tools: Box::new(Default::default),
        calls: None,
        still: at_once(),
    });
    let closed = |m| std::fs::set_permissions(dir.path(), PermissionsExt::from_mode(m)).unwrap();
    let joining = || link.status().and_then(|s| s.joining);
    let both_say_yes = |fails: bool| {
        hub.link.let_join();
        link.join(&hub.at()).unwrap();
        let q = hub.question();
        assert!(!q.same_name, "it is taken for another Mac");
        becomes("no number", || {
            matches!(joining(), Some(Joining::Compare { .. }))
        });
        slow.store(fails, SeqCst);
        closed(if fails { 0o500 } else { 0o700 });
        hub.link.answer(q.ticket, true);
        assert_eq!(link.same_number(&q.number, true), Answered::InTime);
    };
    both_say_yes(true);
    becomes("it did not fail", || {
        let why = |j| match j {
            Joining::Failed { why, .. } => Some(why),
            _ => None,
        };
        matches!(joining().and_then(why), Some(NotJoined::NotSaved(_)))
    });
    closed(0o700);
    slow.store(false, SeqCst);
    let old = hub.now().macs;
    assert_eq!(old.len(), 1, "the case is not played");
    assert!(!old[0].connected && !link.handle().joined());

    both_say_yes(false);
    becomes("not connected", || {
        hub.now().macs.iter().any(|m| m.connected)
    });
    let new = hub.now().macs;
    assert_eq!((new.len(), &new[0].id), (1, &old[0].id));
    assert!(link.handle().joined());
    link.shut_down();
}

#[test]
fn a_mac_that_stays_joined_after_a_join_that_failed_stays_on_the_list() {
    use std::os::unix::fs::PermissionsExt;
    let (mut hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    joins_while_the_old_link_comes_back(&mut hub, &mac, None);
    let q = hub.question();
    mac.number();
    let closed =
        |m| std::fs::set_permissions(mac.dir.path(), PermissionsExt::from_mode(m)).unwrap();
    // Something else is in the file, so it has to be written.
    let at = mac.dir.path().join("mac.json");
    let text = std::fs::read_to_string(&at).unwrap();
    std::fs::write(&at, text.replacen('{', "{\"later\": 1,", 1)).unwrap();
    closed(0o500);
    hub.link.answer(q.ticket, true);
    mac.same(true);
    mac.until("no word", |s| {
        matches!(
            &s.joining,
            Some(Joining::Failed {
                why: NotJoined::NotSaved(_),
                ..
            })
        )
        .then_some(())
    });
    closed(0o700);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(hub.now().macs.len(), 1);
    mac.state(LinkState::Connected);
}

/// The end of the stream and the reason are two packets, and the first one can be here a moment earlier.
#[test]
fn a_no_that_comes_a_moment_after_the_end_of_the_stream_is_a_no() {
    use tokio::io::AsyncWriteExt;
    let (key, port, mac) = (Key::generate(), free(), Mac::new("Laptop"));
    let rt = tokio::runtime::Runtime::new().unwrap();
    let own = format!(
        "{{\"millryte\":\"{}\"}}\n",
        wire::hex(key.public().as_bytes())
    );
    let (ep, l) = within(&rt, async {
        let lets = Arc::new(|_: &Id| net::Lets::In);
        let ep = Endpoint::new(key, port, PACE.silence, Some((&[wire::JOIN], lets))).unwrap();
        let l = tokio::net::TcpListener::bind(("0.0.0.0", port)).await;
        (ep, l.unwrap())
    });
    mac.link.join(&format!("localhost:{port}")).unwrap();
    within(&rt, async {
        l.accept()
            .await
            .unwrap()
            .0
            .write_all(own.as_bytes())
            .await
            .unwrap();
        let c = ep.accept().await.unwrap().await.unwrap();
        let (mut to, from) = c.accept_bi().await.unwrap();
        let _ = Lines::new(from, wire::SHORT).next().await;
        to.finish().unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        c.close(wire::code(why::REFUSED), b"");
        c.closed().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    });
    let why = mac.until("no end", |s| match &s.joining {
        Some(Joining::Failed { why, .. }) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(why, NotJoined::Refused);
}

/// The first approval stops the tools, which can take most of a minute. Until then nothing is decided, and everything else goes on.
#[test]
fn while_the_tools_stop_for_the_first_mac_both_users_can_still_say_no() {
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::Mutex;
    type Stops = (Mac, Receiver<()>, Sender<Result<(), String>>);
    let hub = || -> Stops {
        let mut m = Mac::new("Studio");
        m.link.shut_down();
        let (begun, begins) = channel();
        let (go, goes) = channel();
        let (begun, goes) = (Mutex::new(begun), Mutex::new(goes));
        let still = Box::new(move |write: &mut (dyn FnMut() + Send)| {
            begun.lock().unwrap().send(()).unwrap();
            let how: Result<(), String> = goes.lock().unwrap().recv_timeout(STUCK).unwrap();
            how.map(|()| write())
        });
        m.link = start_all(
            m.dir.path(),
            m.port,
            m.name,
            m.pace,
            find::at_home,
            still,
            None,
        );
        (m, begins, go)
    };
    let half = |hub: &Mac, begins: &Receiver<()>| {
        let mac = Mac::new("Laptop");
        hub.link.let_join();
        mac.link.join(&hub.at()).unwrap();
        let q = hub.question();
        mac.number();
        hub.link.answer(q.ticket, true);
        mac.same(true);
        let begun = begins.recv_timeout(Duration::from_secs(10));
        begun.unwrap_or_else(|_| panic!("no tool stops: {:#?} {:#?}", hub.now(), mac.now()));
        let q = hub.question();
        assert!(q.adding && !q.waits_for_other);
        assert!(!hub.now().needs_attention(), "nobody has to do anything");
        assert_eq!(words::asking(&q).0, "Adding Laptop…");
        assert!(!keep::file(hub.dir.path()).exists());
        mac
    };
    let none = |hub: &Mac| {
        becomes("still asks", || hub.now().asking.is_empty());
        assert!(hub.now().macs.is_empty());
        assert!(!keep::file(hub.dir.path()).exists());
    };

    // Millryte is quit there.
    let (h, begins, go) = hub();
    let mac = half(&h, &begins);
    mac.link.shut_down();
    std::thread::sleep(Duration::from_secs(1));
    go.send(Ok(())).unwrap();
    none(&h);
    let theirs = std::fs::read_dir(mac.dir.path()).unwrap();
    let theirs: Vec<_> = theirs.map(|f| f.unwrap().file_name()).collect();
    assert_eq!(theirs, ["mac.key"], "it has not joined while it was ending");

    // The user there gives up.
    let mac = half(&h, &begins);
    mac.link.stop_joining();
    std::thread::sleep(Duration::from_secs(1));
    go.send(Ok(())).unwrap();
    none(&h);

    // The user here does.
    let mac = half(&h, &begins);
    h.link.stop_letting();
    go.send(Ok(())).unwrap();
    // Its socket closes at once, and that can be there before the reason.
    let why = mac.failed();
    assert!(
        matches!(why, NotJoined::Refused | NotJoined::Cut),
        "{why:?}"
    );
    assert!(!keep::file(mac.dir.path()).exists());
    none(&h);

    // A tool does not stop. A second Mac waits behind the first one, and its question is gone by then: nothing stops for that.
    let mac = half(&h, &begins);
    let other = Mac::new("Other");
    other.link.join(&h.at()).unwrap();
    let q = h.until("no second question", |s| {
        s.asking.iter().find(|a| a.name == "Other").cloned()
    });
    h.link.answer(q.ticket, true);
    other.same(true);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(h.link.answer(q.ticket, false), Answered::InTime);
    go.send(Err("a tool could not be stopped".into())).unwrap();
    assert!(matches!(mac.failed(), NotJoined::NotSaved(_)));
    other.failed();
    let again = begins.recv_timeout(Duration::from_secs(1));
    assert!(again.is_err(), "the tools stop for nobody");
    none(&h);
    let why = h.now().wrong.unwrap();
    assert!(why.contains("a tool could not be stopped"), "{why}");

    // And then it works. For the second Mac nothing stops.
    let mac = half(&h, &begins);
    go.send(Ok(())).unwrap();
    mac.state(LinkState::Connected);
    let other = Mac::new("Other");
    other.joins(&h);
    assert_eq!(h.now().macs.len(), 2);
    assert!(begins.try_recv().is_err());
}

/// The file says it already, so the next start would, too. A failure to write the same once more is none.
#[test]
fn what_the_file_says_already_counts_as_saved() {
    use std::os::unix::fs::PermissionsExt;
    let (mut hub, mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    mac.joins(&hub);
    joins_while_the_old_link_comes_back(&mut hub, &mac, None);
    let q = hub.question();
    mac.number();
    let closed =
        |m| std::fs::set_permissions(mac.dir.path(), PermissionsExt::from_mode(m)).unwrap();
    closed(0o500);
    hub.link.answer(q.ticket, true);
    mac.same(true);
    mac.until("still joining", |s| s.joining.is_none().then_some(()));
    closed(0o700);
    mac.state(LinkState::Connected);
    assert_eq!(hub.now().macs.len(), 1);
}

/// Its records are the ones that others use, so they cannot be set aside.
#[test]
fn a_mac_that_others_have_joined_does_not_join_one_itself() {
    let (hub, mac, new) = (
        Mac::new("Studio"),
        Mac::new("Laptop"),
        Mac::new("New Studio"),
    );
    mac.joins(&hub);
    new.link.let_join();
    let why = hub.link.join(&new.at()).unwrap_err();
    assert!(why.contains("keeps the records of others"), "{why}");
    assert!(hub.now().joining.is_none() && new.now().asking.is_empty());
    mac.state(LinkState::Connected);
    // Once they are gone, it can.
    hub.link.remove(&hub.now().macs[0].id);
    hub.joins(&new);
}

/// DEV-2006. The home folder of a Mac whose records have moved away, copied to a new one: the likely way to a new Mac. With the lines that came
/// along it joins again, and the mark of the old id does not stop it afterwards. Without them nobody can tell, and it does not.
#[test]
fn a_copy_of_a_mac_whose_records_have_moved_away_joins_again() {
    use std::os::unix::fs::PermissionsExt;
    let hub = Mac::new("Studio");
    let mut mac = Mac::new("Laptop");
    mac.joins(&hub);
    let (home, old, to) = (mac.dir.path().to_owned(), mac.id(), hub.id());
    mac.link.shut_down();
    let line = |kind: &str| {
        serde_json::json!({ "mac": old, "kind": kind, "move": "1",
            "other": { "id": to, "name": "Studio", "host": "localhost" }, "copy": "c1", "sha256": "5".repeat(64),
            "macs": [], "archive": "20261229T000000.000Z" })
    };
    let lines =
        serde_json::json!({ "format": 1, "lines": [line("gives"), line("given"), line("done")] });
    let moves = home.join("moves.json");
    std::fs::write(&moves, lines.to_string()).unwrap();
    std::fs::set_permissions(&moves, PermissionsExt::from_mode(0o600)).unwrap();
    let archive = home.join("old-records/20261229T000000.000Z");
    std::fs::create_dir_all(&archive).unwrap();
    let about = serde_json::json!({ "format": 1, "made": "x", "finished": true, "tools": [],
        "moved": { "mac": old, "id": "1", "to": "Studio" } });
    std::fs::write(archive.join("about.json"), about.to_string()).unwrap();
    let mut k: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.join("mac.key")).unwrap()).unwrap();
    k["hardware"] = "00".repeat(16).into();
    std::fs::write(home.join("mac.key"), k.to_string()).unwrap();

    // Without the lines first.
    let away = home.join("elsewhere");
    std::fs::rename(&moves, &away).unwrap();
    mac.restart();
    mac.state(LinkState::JoinAgain);
    let e = mac.link.join(&hub.at()).unwrap_err();
    assert!(e.contains("was not finished"), "{e}");
    mac.link.shut_down();

    std::fs::rename(&away, &moves).unwrap();
    mac.restart();
    mac.state(LinkState::JoinAgain);
    mac.joins(&hub);
    assert_ne!(mac.id(), old);
    assert!(keep::this_mac(&home).unwrap().is_some());
    mac.restart();
    mac.state(LinkState::Connected);
}

/// DEV-2006. The other Mac has the records by the last line, and took this one off its list. If this one gave up asking, that line would never
/// be said again, and nobody would have the records.
#[test]
fn a_mac_that_has_given_its_records_away_goes_on_asking_also_when_it_was_removed() {
    use std::os::unix::fs::PermissionsExt;
    let (mut hub, mut mac) = (Mac::new("Studio"), Mac::new("Laptop"));
    // With no Mac on its list the hub would not listen, and nobody would hear "not approved".
    let third = Mac::new("Mini");
    third.joins(&hub);
    mac.joins(&hub);
    let list = std::fs::read(keep::file(hub.dir.path())).unwrap();
    mac.link.shut_down();
    let home = mac.dir.path().to_owned();
    let line = |kind: &str| {
        serde_json::json!({ "mac": mac.id(), "kind": kind, "move": "1",
            "other": { "id": hub.id(), "name": "Studio", "host": "localhost" }, "copy": "c1", "sha256": "5".repeat(64),
            "macs": [], "archive": "20261229T000000.000Z" })
    };
    let write = |name: &str, all: serde_json::Value| {
        let at = home.join(name);
        std::fs::write(&at, all.to_string()).unwrap();
        std::fs::set_permissions(at, PermissionsExt::from_mode(0o600)).unwrap();
    };
    write(
        "moves.json",
        serde_json::json!({ "format": 1, "lines": [line("gives"), line("given")] }),
    );
    let book = || -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(keep::file(&home)).unwrap()).unwrap()
    };
    let mut b = book();
    b["line"] = serde_json::json!({ "kind": "given", "move": "1" });
    // Also when an older version has noted it.
    b["records"]["removed"] = true.into();
    write("mac.json", b);
    hub.link.remove(&mac.id());
    mac.restart();
    mac.state(LinkState::CannotReach);
    std::thread::sleep(Duration::from_secs(1));
    assert_ne!(mac.now().joined.unwrap().state, LinkState::Removed);
    // It really asks: once it is on the list again, it is connected without anybody doing anything here.
    hub.link.shut_down();
    std::fs::write(keep::file(hub.dir.path()), list).unwrap();
    hub.restart();
    mac.state(LinkState::Connected);
    // "Connected" is shown while this is still being written.
    becomes("it still counts as removed", || {
        !book()["records"]["removed"].as_bool().unwrap_or(false)
    });
}
