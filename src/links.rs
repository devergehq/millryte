//! Opening a tool already signed in: part 7 of docs/tool-agreement.md, the app's half.
//!
//! The app gives a tool a ticket on its standard input. The tool says hello with it to the app's named service, the
//! app asks for the link, and only the reply to that holds it. macOS has checked the app for the tool by then.
//!
//! A link signs whoever opens it in. It goes to `Opener`, or what stands after its `#` to the joined Mac whose user clicked
//! (part 1 of docs/mac-agreement.md). Nowhere else: not to a log, a status or an error.

use crate::across::sign_in::{No, Secret};
use crate::status::{State, ToolStatus};
use crate::supervisor::Supervisor;
use crate::xpc::*;
use block2::RcBlock;
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::ptr::null_mut;
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// Opens an address in the browser.
pub type Opener = Box<dyn Fn(&str) + Send + Sync>;

/// How long after a click the link may come. Then the page is opened without it.
const PATIENCE: Duration = Duration::from_secs(10);
/// The same for a click on a joined Mac. Shorter, so that the answer is there before that one stops waiting.
const PATIENCE_FAR: Duration = Duration::from_secs(8);
/// A tool is asked no more often than this for one joined Mac.
const PAUSE: Duration = Duration::from_secs(1);
/// The menu shows this then, because the page cannot say why nothing can be changed on it.
const UNSIGNED: &str = "Opened without signing in. Click again to retry";

/// Also counts the time asleep, which `Instant` does not.
fn now() -> Duration {
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

pub(crate) fn new_ticket() -> std::io::Result<String> {
    let mut b = [0u8; 16];
    if unsafe { libc::getentropy(b.as_mut_ptr().cast(), b.len()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(b.iter().map(|b| format!("{b:02x}")).collect())
}

/// The tickets given out, at most one for each tool. A second click takes the place of the first, so two quick
/// clicks open one page.
#[derive(Default)]
struct Tickets(HashMap<String, (String, Duration)>);

impl Tickets {
    fn give(&mut self, tool: &str, ticket: &str, now: Duration) {
        self.0.insert(tool.into(), (ticket.into(), now));
    }

    /// Whether this tool was given this ticket, a short time ago, and it has not been used.
    fn good(&self, tool: &str, ticket: &str, now: Duration) -> bool {
        self.0
            .get(tool)
            .is_some_and(|(t, at)| t == ticket && now.saturating_sub(*at) <= PATIENCE)
    }

    /// The same, and it cannot be used again.
    fn spend(&mut self, tool: &str, ticket: &str, now: Duration) -> bool {
        let good = self.good(tool, ticket, now);
        if good {
            self.0.remove(tool);
        }
        good
    }

    /// Nothing came for it. False when it was used, or another took its place.
    fn give_up(&mut self, tool: &str, ticket: &str) -> bool {
        let still = self.0.get(tool).is_some_and(|(t, _)| t == ticket);
        if still {
            self.0.remove(tool);
        }
        still
    }
}

/// A joined Mac's question that waits for its link.
struct Waits {
    ticket: String,
    since: Duration,
    /// Dropped without a word, it ends the wait.
    gives: SyncSender<Option<Secret>>,
}

/// Those questions, **at most one for each tool and Mac**. A newer one ends the older at once. They are apart from [`Tickets`], so that a click
/// there and one here don't get in each other's way.
#[derive(Default)]
struct Far(HashMap<(String, String), Place>);

#[derive(Default)]
struct Place {
    waits: Option<Waits>,
    /// When the tool was last asked for this Mac.
    asked: Option<Duration>,
}

impl Far {
    fn give(&mut self, mac: &str, tool: &str, waits: Waits) {
        let place = self.0.entry((mac.into(), tool.into())).or_default();
        place.waits = Some(waits);
    }

    fn place(&mut self, mac: &str, tool: &str, ticket: &str) -> Option<&mut Place> {
        let place = self.0.get_mut(&(mac.to_string(), tool.to_string()))?;
        let its = place.waits.as_ref().is_some_and(|w| w.ticket == ticket);
        its.then_some(place)
    }

    /// Whether the tool may be asked now, which then counts as done. Otherwise how long that has to wait. `None`: a newer question
    /// has taken the place.
    fn asks(&mut self, mac: &str, tool: &str, ticket: &str, now: Duration) -> Option<Duration> {
        let place = self.place(mac, tool, ticket)?;
        let since = place.asked.map(|at| now.saturating_sub(at));
        let left = since.map_or(Duration::ZERO, |s| PAUSE.saturating_sub(s));
        if left.is_zero() {
            place.asked = Some(now);
        }
        Some(left)
    }

    fn good(&self, tool: &str, ticket: &str, now: Duration) -> bool {
        let of_tool = self.0.iter().filter(|((_, t), _)| t == tool);
        let mut waits = of_tool.filter_map(|(_, p)| p.waits.as_ref());
        waits.any(|w| w.ticket == ticket && now.saturating_sub(w.since) <= PATIENCE_FAR)
    }

    /// Who waits for it. It cannot be used again.
    fn spend(
        &mut self,
        tool: &str,
        ticket: &str,
        now: Duration,
    ) -> Option<SyncSender<Option<Secret>>> {
        if !self.good(tool, ticket, now) {
            return None;
        }
        let of_tool = self.0.iter_mut().filter(|((_, t), _)| t == tool);
        let mut places = of_tool.map(|(_, p)| &mut p.waits);
        let its = places.find(|w| w.as_ref().is_some_and(|w| w.ticket == ticket))?;
        its.take().map(|w| w.gives)
    }

    /// Nobody waits for it any more.
    fn give_up(&mut self, mac: &str, tool: &str, ticket: &str) {
        if let Some(place) = self.place(mac, tool, ticket) {
            place.waits = None;
        }
    }
}

/// Only the tool's own address, `/`, and a short fragment. Otherwise a tool could have any page opened.
fn is_own(link: &str, address: &str) -> bool {
    let Some(rest) = link.strip_prefix(address).and_then(|r| r.strip_prefix('/')) else {
        return false;
    };
    match rest.strip_prefix('#') {
        None => rest.is_empty(),
        Some(f) => {
            f.len() <= 200
                && f.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"=_-".contains(&b))
        }
    }
}

struct Inside {
    tools: Arc<Supervisor>,
    tickets: Mutex<Tickets>,
    far: Mutex<Far>,
    /// The clicks that wait for another Mac now: the tool, and the joining.
    asks: Mutex<HashSet<(String, String)>>,
    open: Opener,
}

#[derive(Clone)]
pub struct Links(Arc<Inside>);

/// What the [`Supervisor`] keeps of it. The one holds the other, so this must not hold it back.
pub(crate) struct Known(Weak<Inside>);

impl Known {
    pub(crate) fn links(&self) -> Option<Links> {
        self.0.upgrade().map(Links)
    }
}

impl Links {
    /// Listen on the named service, which macOS gives only to the job that names it.
    pub fn listen(service: &str, tools: Arc<Supervisor>, open: Opener) -> Links {
        let links = Links::of(tools, open);
        listen(service, links.clone());
        links
    }

    /// For tests without launchd: `headless` brings the links itself, with [`Links::brought`]. The app never calls this.
    #[doc(hidden)]
    pub fn without_macos(tools: Arc<Supervisor>, open: Opener) -> Links {
        Links::of(tools, open)
    }

    #[doc(hidden)]
    pub fn brought(&self, tool: &str, ticket: &str, link: &str) {
        if self.expects(tool, ticket) {
            self.arrived(tool, ticket, link);
        }
    }

    /// From here on the tools' links are asked for through this one.
    fn of(tools: Arc<Supervisor>, open: Opener) -> Links {
        let links = Links(Arc::new(Inside {
            tools,
            tickets: Mutex::default(),
            far: Mutex::default(),
            asks: Mutex::default(),
            open,
        }));
        links.0.tools.links_are(Known(Arc::downgrade(&links.0)));
        links
    }

    /// A sign-in for a click on this joined Mac. It waits for the tool. `None`: the tool has a page that needs none. An error is in our own
    /// words and holds nothing of a link. **Whether that Mac may have one is for the caller to look at**, before this and after it.
    pub(crate) fn for_mac(&self, mac: &str, tool: &str) -> Result<Option<Secret>, &'static str> {
        const NEWER: &str = "a newer click took its place";
        const NONE: &str = "the tool sent none in time";
        let runs = |t: ToolStatus| t.state == State::Running;
        if !self.0.tools.tool(tool).is_some_and(runs) {
            return Err("the tool does not run");
        }
        let ticket = new_ticket().map_err(|_| "no ticket could be made")?;
        let since = now();
        let left = || PATIENCE_FAR.saturating_sub(now().saturating_sub(since));
        // Room for one, so that whoever gives it never waits.
        let (gives, given) = sync_channel(1);
        let far = || self.0.far.lock().unwrap();
        let waits = Waits {
            ticket: ticket.clone(),
            since,
            gives,
        };
        far().give(mac, tool, waits);
        loop {
            let pause = far().asks(mac, tool, &ticket, now()).ok_or(NEWER)?;
            if pause.is_zero() {
                break;
            }
            if given.recv_timeout(pause) == Err(RecvTimeoutError::Disconnected) {
                return Err(NEWER);
            }
        }
        let got = if self.0.tools.ask_for_link(tool, &ticket) {
            given.recv_timeout(left()).map_err(|e| match e {
                RecvTimeoutError::Timeout => NONE,
                RecvTimeoutError::Disconnected => "it was no sign-in, or a newer click came",
            })
        } else {
            Err("the tool could not be asked")
        };
        far().give_up(mac, tool, &ticket);
        got
    }

    /// Open a tool's page, signed in if the tool sends a link. Returns at once.
    pub fn open(&self, tool: &str) {
        let (links, tool) = (self.clone(), tool.to_string());
        std::thread::spawn(move || links.order(&tool));
    }

    fn order(&self, tool: &str) {
        // Asked again after the wait: the user may have set another host name by then.
        let page = || self.0.tools.tool(tool).map(|t| t.page());
        // `false`: the page has become another Mac's meanwhile, and this click says nothing about that one.
        let unsigned = || self.0.tools.note(tool, None, Some(UNSIGNED));
        let Some(now_at) = page() else {
            return;
        };
        // No tool runs here that could send a link.
        if let Some(joining) = self.0.tools.joining(tool) {
            return self.far(tool, &joining);
        }
        let ticket = match new_ticket() {
            Ok(t) => t,
            Err(e) => {
                crate::tell!("millryte: {tool}: no ticket for a sign-in link: {e}");
                unsigned();
                return (self.0.open)(&now_at);
            }
        };
        self.0.tickets.lock().unwrap().give(tool, &ticket, now());
        let asked = self.0.tools.ask_for_link(tool, &ticket);
        if asked {
            std::thread::sleep(PATIENCE);
        }
        if self.0.tickets.lock().unwrap().give_up(tool, &ticket) {
            let why = if asked { "sent" } else { "was asked for" };
            crate::tell!(
                "millryte: {tool}: no sign-in link {why}, so its page was opened without one"
            );
            unsigned();
            (self.0.open)(&page().unwrap_or(now_at));
        }
    }

    /// A click for the page of the Mac that this one has joined.
    fn far(&self, tool: &str, joining: &str) {
        let tools = &self.0.tools;
        // A second click joins the first, and one page opens for both. Two questions could arrive there in the other order, and the wrong one
        // would be ended.
        let click = (tool.to_string(), joining.to_string());
        if !self.0.asks.lock().unwrap().insert(click.clone()) {
            return;
        }
        // One from before this Mac has joined opens nothing any more.
        self.0.tickets.lock().unwrap().0.remove(tool);
        let start = now();
        let left = || PATIENCE.saturating_sub(now().saturating_sub(start));
        let got = tools.far_sign_in(tool, joining, left);
        self.0.asks.lock().unwrap().remove(&click);
        let Some(page) = tools.tool(tool).map(|t| t.page()) else {
            return;
        };
        let (secret, note) = match got {
            Ok(secret) => (secret, None),
            // The page is another one by now, and nothing is said about it.
            Err(No::Changed) => return (self.0.open)(&page),
            Err(No::Why(why)) => {
                crate::tell!("millryte: {tool}: no sign-in from the other Mac, so its page was opened without one: {why}");
                (None, Some(UNSIGNED))
            }
        };
        let same = tools.still(joining) && tools.note(tool, Some(joining), note);
        match secret.filter(|_| same) {
            Some(secret) => (self.0.open)(&secret.behind(&page)),
            None => (self.0.open)(&page),
        }
    }

    fn expects(&self, tool: &str, ticket: &str) -> bool {
        self.0.tickets.lock().unwrap().good(tool, ticket, now())
            || self.0.far.lock().unwrap().good(tool, ticket, now())
    }

    fn arrived(&self, tool: &str, ticket: &str, link: &str) {
        let own = self
            .0
            .tools
            .tool(tool)
            .is_some_and(|t| is_own(link, &t.address) || is_own(link, &t.page()));
        if !own {
            // `order` opens the plain page once it has waited long enough.
            crate::tell!("millryte: {tool}: it sent a link that is not to its own page, which was not opened");
        } else if self.0.tickets.lock().unwrap().spend(tool, ticket, now()) {
            if self.0.tools.note(tool, None, None) {
                (self.0.open)(link);
            } else if let Some(t) = self.0.tools.tool(tool) {
                // This Mac has joined another one since the click. The link is to the tool that ran here.
                (self.0.open)(&t.page());
            }
        } else {
            self.give_far(tool, ticket, link);
        }
    }

    /// To the joined Mac that waits for it, without the address, which is this Mac's.
    fn give_far(&self, tool: &str, ticket: &str, link: &str) {
        let Some(gives) = self.0.far.lock().unwrap().spend(tool, ticket, now()) else {
            return;
        };
        let secret = match link.split_once('#') {
            None => None,
            Some((_, f)) => match Secret::of(tool, f) {
                // `gives` is dropped here, which ends the wait.
                None => return crate::tell!("millryte: {tool}: it sent a link without a sign-in of its own, which was given to no other Mac"),
                some => some,
            },
        };
        // Nobody waits any more: the secret ends here, and in the tool after a minute.
        let _ = gives.try_send(secret);
    }
}

fn listen(service: &str, links: Links) {
    let Ok(name) = CString::new(service) else {
        return crate::tell!("millryte: {service:?} cannot be a service");
    };
    unsafe {
        let l = xpc_connection_create_mach_service(name.as_ptr(), null_mut(), LISTENER);
        let accept = RcBlock::new(move |peer: Obj| {
            if is(peer, &_xpc_type_connection) {
                talk(peer, links.clone());
            } else {
                crate::tell!(
                    "millryte: macOS does not give this program the service for sign-in links"
                );
            }
        });
        // Never released: it listens for as long as the app runs.
        xpc_connection_set_event_handler(l, &accept);
        xpc_connection_resume(l);
    }
}

/// One tool that says hello. Anyone can, and is told nothing but the ticket they came with.
fn talk(peer: Obj, links: Links) {
    unsafe {
        // Kept until the other side has gone, which is the last thing the handler hears.
        let kept = xpc_retain(peer) as usize;
        let heard = RcBlock::new(move |m: Obj| {
            let peer = kept as Obj;
            if !is(m, &_xpc_type_dictionary) {
                if std::ptr::eq(m, &raw const _xpc_error_connection_invalid) {
                    xpc_release(peer);
                }
                return;
            }
            let (Some(ticket), Some(tool)) = (text(m, c"ticket"), text(m, c"tool")) else {
                return;
            };
            if !links.expects(&tool, &ticket) {
                return;
            }
            let Ok(want) = CString::new(ticket.as_str()) else {
                return;
            };
            let ask = message(&[(c"want", &want)]);
            let links = links.clone();
            let answer = RcBlock::new(move |r: Obj| {
                if is(r, &_xpc_type_dictionary) {
                    if let Some(link) = text(r, c"link") {
                        links.arrived(&tool, &ticket, &link);
                    }
                }
            });
            xpc_connection_send_message_with_reply(peer, ask, null_mut(), &answer);
            xpc_release(ask);
        });
        xpc_connection_set_event_handler(peer, &heard);
        xpc_connection_resume(peer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, TryRecvError};

    const S: Duration = Duration::from_secs(1);

    #[test]
    fn a_ticket_is_good_for_its_tool_for_ten_seconds_and_once() {
        let mut t = Tickets::default();
        assert!(!t.good("floor", "a", S), "never given out");
        t.give("floor", "a", S);
        assert!(!t.good("floor", "b", S));
        assert!(!t.good("rulebook", "a", S), "another tool's");
        assert!(t.good("floor", "a", 11 * S));
        assert!(!t.good("floor", "a", 12 * S), "too old");
        assert!(!t.spend("floor", "a", 12 * S));
        assert!(t.spend("floor", "a", 2 * S));
        assert!(!t.spend("floor", "a", 2 * S), "a second link");
        assert!(!t.give_up("floor", "a"), "it was used");
    }

    #[test]
    fn a_second_click_takes_the_place_of_the_first() {
        let mut t = Tickets::default();
        t.give("floor", "a", S);
        t.give("floor", "b", S);
        assert!(!t.spend("floor", "a", S) && !t.give_up("floor", "a"));
        assert!(t.spend("floor", "b", S));
    }

    /// A question of a joined Mac, and where its answer comes.
    fn asks(f: &mut Far, mac: &str, ticket: &str) -> Receiver<Option<Secret>> {
        let (gives, given) = sync_channel(1);
        let waits = Waits {
            ticket: ticket.into(),
            since: S,
            gives,
        };
        f.give(mac, "floor", waits);
        given
    }

    #[test]
    fn a_joined_mac_has_one_open_question_for_each_tool_and_a_newer_one_ends_it() {
        let mut f = Far::default();
        let first = asks(&mut f, "laptop", "a");
        let other = asks(&mut f, "studio", "b");
        assert_eq!(first.try_recv(), Err(TryRecvError::Empty));
        let second = asks(&mut f, "laptop", "c");
        assert_eq!(first.try_recv(), Err(TryRecvError::Disconnected), "at once");
        assert!(!f.good("floor", "a", S) && f.spend("floor", "a", S).is_none());
        assert_eq!(f.asks("laptop", "floor", "a", S), None);
        f.give_up("laptop", "floor", "a");
        assert_eq!(second.try_recv(), Err(TryRecvError::Empty), "it stays");
        assert_eq!(other.try_recv(), Err(TryRecvError::Empty), "another Mac's");
        assert_eq!(f.0.len(), 2);

        assert!(!f.good("rulebook", "c", S), "another tool's");
        assert!(f.good("floor", "c", 9 * S) && !f.good("floor", "c", 10 * S));
        assert!(f.spend("floor", "c", 10 * S).is_none(), "too old");
        f.spend("floor", "c", S).unwrap().send(None).unwrap();
        assert_eq!(second.try_recv(), Ok(None));
        assert!(f.spend("floor", "c", S).is_none(), "once");
        assert!(f.good("floor", "b", S));
    }

    #[test]
    fn a_tool_is_asked_once_a_second_for_each_mac() {
        let mut f = Far::default();
        let _all = [asks(&mut f, "laptop", "a"), asks(&mut f, "studio", "b")];
        assert_eq!(f.asks("laptop", "floor", "a", S), Some(Duration::ZERO));
        let _newer = asks(&mut f, "laptop", "c");
        assert_eq!(f.asks("laptop", "floor", "c", S), Some(S));
        assert_eq!(f.asks("laptop", "floor", "c", S * 3 / 2), Some(S / 2));
        assert_eq!(f.asks("studio", "floor", "b", S), Some(Duration::ZERO));
        assert_eq!(f.asks("laptop", "floor", "c", 2 * S), Some(Duration::ZERO));
        assert_eq!(f.asks("laptop", "floor", "c", 2 * S), Some(S), "it counts");
    }

    #[test]
    fn the_menu_says_when_a_page_was_opened_without_a_link_until_one_works() {
        let d = tempfile::tempdir().unwrap();
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let table = serde_json::json!({ "identifier": "test", "home": d.path(), "tools": [
            { "name": "floor", "title": "Floor", "port": port, "program": "no-such-tool" }] });
        let file = d.path().join("table.json");
        std::fs::write(&file, table.to_string()).unwrap();
        let config = crate::config::Config::load(&file).unwrap();
        let tools = Arc::new(Supervisor::start(&config, Default::default()).unwrap());
        let (tx, opened) = std::sync::mpsc::channel();
        let open = Box::new(move |a: &str| tx.send(a.to_string()).unwrap());
        let links = Links::of(tools.clone(), open);
        let note = || tools.status().tools[0].note.clone();
        assert_eq!(note(), None);

        let address = tools.tool("floor").unwrap().address;
        links.order("floor");
        assert_eq!(opened.try_recv().unwrap(), address);
        assert_eq!(note().as_deref(), Some(UNSIGNED));

        let link = format!("{address}/#sign-in=THE-SECRET");
        links.arrived("floor", "a", &link);
        assert!(opened.try_recv().is_err(), "nobody clicked");
        assert_eq!(note().as_deref(), Some(UNSIGNED));

        links.0.tickets.lock().unwrap().give("floor", "a", now());
        links.arrived("floor", "a", &link);
        assert_eq!(opened.try_recv().unwrap(), link);
        assert_eq!(note(), None);

        // The same link for a joined Mac: nothing opens here, and it gets what stands after the `#`. A click here goes on.
        links.0.tickets.lock().unwrap().give("floor", "b", now());
        let far = |ticket: &str, link: &str| {
            let (gives, given) = sync_channel(1);
            let waits = Waits {
                ticket: ticket.into(),
                since: now(),
                gives,
            };
            links.0.far.lock().unwrap().give("laptop", "floor", waits);
            links.arrived("floor", ticket, link);
            given.try_recv()
        };
        let secret = Secret::of("floor", "sign-in=THE-SECRET");
        assert_eq!(far("c", &link), Ok(secret));
        assert_eq!(far("d", &format!("{address}/")), Ok(None));
        let gone = Err(TryRecvError::Disconnected);
        assert_eq!(far("e", &format!("{address}/#auth=THE-SECRET")), gone);
        let elsewhere = "http://example.com/#sign-in=THE-SECRET";
        // As for a click here: it goes on waiting for the right one.
        assert_eq!(far("f", elsewhere), Err(TryRecvError::Empty));
        assert!(opened.try_recv().is_err());
        assert!(links.expects("floor", "b"));
        assert_eq!(
            links.for_mac("laptop", "floor"),
            Err("the tool does not run")
        );
        tools.quit();
    }

    #[test]
    fn on_a_joined_mac_without_the_other_one_a_click_opens_the_page_at_once_and_says_so() {
        let d = tempfile::tempdir().unwrap();
        crate::link::keep::has_joined(d.path(), "one");
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let table = serde_json::json!({ "identifier": "test", "home": d.path(), "tools": [
            { "name": "floor", "title": "Floor", "port": port, "program": "no-such-tool" }] });
        let file = d.path().join("table.json");
        std::fs::write(&file, table.to_string()).unwrap();
        let config = crate::config::Config::load(&file).unwrap();
        let tools = Arc::new(Supervisor::start(&config, Default::default()).unwrap());
        let end = std::time::Instant::now() + 20 * S;
        while tools.tool("floor").unwrap().state != State::Elsewhere {
            assert!(std::time::Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
        let (tx, opened) = std::sync::mpsc::channel();
        let open = Box::new(move |a: &str| tx.send(a.to_string()).unwrap());
        let links = Links::of(tools.clone(), open);
        links.order("floor");
        let own = format!("http://floor.localhost:{port}");
        assert_eq!(
            opened.try_iter().collect::<Vec<_>>(),
            std::slice::from_ref(&own)
        );
        let note = || tools.tool("floor").unwrap().note;
        assert_eq!(note().as_deref(), Some(UNSIGNED));
        // A click from just before it joined, whose link comes now: that is to the tool that ran here.
        let before = |ticket: &str| links.0.tickets.lock().unwrap().give("floor", ticket, now());
        before("a");
        links.arrived("floor", "a", &format!("{own}/#sign-in=THE-SECRET"));
        assert_eq!(
            opened.try_iter().collect::<Vec<_>>(),
            std::slice::from_ref(&own)
        );
        assert_eq!(note().as_deref(), Some(UNSIGNED), "it says nothing of it");
        // And one whose link has not come. A click made since ends it, or it would open a second page.
        before("b");
        links.order("floor");
        assert!(!links.expects("floor", "b"));
        assert_eq!(
            opened.try_iter().collect::<Vec<_>>(),
            std::slice::from_ref(&own)
        );
        // Its file says already that it has joined again, and the tool has not heard of that yet.
        tools.note("floor", tools.joining("floor").as_deref(), None);
        crate::link::keep::has_joined(d.path(), "two");
        links.order("floor");
        assert_eq!(opened.try_iter().collect::<Vec<_>>(), [own]);
        assert_eq!(note(), None, "nothing about the new one");
        tools.quit();
    }

    #[test]
    fn a_link_to_the_custom_host_is_opened_only_while_the_tool_has_that_name() {
        let d = tempfile::tempdir().unwrap();
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        // Never healthy, which does not matter here. It ignores the first signal, so that its stopping can be seen.
        let program = d.path().join("tool");
        std::fs::write(&program, "#!/bin/sh\ntrap '' TERM\nexec sleep 60\n").unwrap();
        std::fs::set_permissions(
            &program,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let table = serde_json::json!({ "identifier": "test", "home": d.path(), "tools": [
            { "name": "floor", "title": "Floor", "port": port, "program": program }] });
        let file = d.path().join("table.json");
        std::fs::write(&file, table.to_string()).unwrap();
        let config = crate::config::Config::load(&file).unwrap();
        let timing = crate::config::Timing {
            stop_term: S,
            ..Default::default()
        };
        let tools = Arc::new(Supervisor::start(&config, timing).unwrap());
        let (tx, opened) = std::sync::mpsc::channel();
        let open = Box::new(move |a: &str| tx.send(a.to_string()).unwrap());
        let links = Links::of(tools.clone(), open);
        let at_name = "https://my.test-copy.localhost/#sign-in=A".to_string();
        let own = format!("http://floor.localhost:{port}/#sign-in=A");
        let is_opened = |link: &String| {
            links.0.tickets.lock().unwrap().give("floor", "a", now());
            links.arrived("floor", "a", link);
            opened.try_recv().ok().as_ref() == Some(link)
        };
        let set = |name: &str| {
            let all = [("floor".to_string(), name.to_string())];
            tools.set_hosts(&all.into()).unwrap();
        };
        let has = |name: Option<&str>| {
            set(name.unwrap_or_default());
            let until = std::time::Instant::now() + 20 * S;
            let is = || {
                let t = tools.tool("floor").unwrap();
                t.pid.is_some() && t.hostname.as_deref() == name
            };
            while !is() {
                assert!(std::time::Instant::now() < until);
                std::thread::sleep(S / 100);
            }
        };
        has(None);
        assert!(!is_opened(&at_name) && is_opened(&own));
        has(Some("my.test-copy.localhost"));
        assert!(is_opened(&at_name) && is_opened(&own));
        assert!(!is_opened(&"https://other.localhost/#sign-in=A".into()));
        set("");
        let until = std::time::Instant::now() + 20 * S;
        let stopping = loop {
            let t = tools.tool("floor").unwrap();
            if t.state == crate::status::State::Stopping {
                break t;
            }
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(S / 100);
        };
        assert_eq!(stopping.hostname, None, "gone before the tool is");
        has(None);
        assert!(!is_opened(&at_name));
        tools.quit();
    }

    #[test]
    fn tickets_are_long_and_never_the_same() {
        let (a, b) = (new_ticket().unwrap(), new_ticket().unwrap());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }

    #[test]
    fn only_the_tools_own_page_is_opened() {
        let own = |l: &str| is_own(l, "http://floor.localhost:4777");
        let long = |n| format!("http://floor.localhost:4777/#{}", "a".repeat(n));
        for good in [
            "http://floor.localhost:4777/",
            "http://floor.localhost:4777/#sign-in=Ab_9-z",
            &long(200),
        ] {
            assert!(own(good), "{good}");
        }
        for bad in [
            "",
            "http://floor.localhost:4777",
            "http://floor.localhost:47771/",
            "http://floor.localhost:4777.example.com/",
            "http://floor.localhost:4777@example.com/",
            "https://floor.localhost:4777/",
            "http://rulebook.localhost:4778/",
            "http://floor.localhost:4777/wall",
            "http://floor.localhost:4777/?a=1",
            "http://floor.localhost:4777/#a b",
            "http://floor.localhost:4777/#a%20b",
            "http://floor.localhost:4777/#a#b",
            "http://floor.localhost:4777/#é",
            " http://floor.localhost:4777/",
            "file:///etc/passwd",
            &long(201),
        ] {
            assert!(!own(bad), "{bad}");
        }
    }
}
