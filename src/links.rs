//! Opening a tool already signed in: part 7 of docs/tool-agreement.md, the app's half.
//!
//! The app gives a tool a ticket on its standard input. The tool says hello with it to the app's named service, the
//! app asks for the link, and only the reply to that holds it. macOS has checked the app for the tool by then.
//!
//! A link signs whoever opens it in. It goes to `Opener` and nowhere else: not to a log, a status or an error.

use crate::status::{State, ToolStatus};
use crate::supervisor::Supervisor;
use crate::xpc::*;
use block2::RcBlock;
use std::collections::HashMap;
use std::ffi::CString;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Opens an address in the browser.
pub type Opener = Box<dyn Fn(&str) + Send + Sync>;

/// How long after a click the link may come. Then the page is opened without it.
const PATIENCE: Duration = Duration::from_secs(10);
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
    open: Opener,
}

#[derive(Clone)]
pub struct Links(Arc<Inside>);

impl Links {
    /// Listen on the named service, which macOS gives only to the job that names it.
    pub fn listen(service: &str, tools: Arc<Supervisor>, open: Opener) -> Links {
        let links = Links(Arc::new(Inside {
            tools,
            tickets: Mutex::default(),
            open,
        }));
        listen(service, links.clone());
        links
    }

    /// Open a tool's page, signed in if the tool sends a link. Returns at once.
    pub fn open(&self, tool: &str) {
        let (links, tool) = (self.clone(), tool.to_string());
        std::thread::spawn(move || links.order(&tool));
    }

    fn order(&self, tool: &str) {
        // Asked again after the wait: the user may have set another host name by then.
        let page = || self.0.tools.tool(tool).map(|t| t.page());
        let Some(now_at) = page() else {
            return;
        };
        // No tool runs here that could send a link.
        let there = |t: ToolStatus| t.state == State::Elsewhere;
        if self.0.tools.tool(tool).is_some_and(there) {
            return (self.0.open)(&now_at);
        }
        let ticket = match new_ticket() {
            Ok(t) => t,
            Err(e) => {
                crate::tell!("millryte: {tool}: no ticket for a sign-in link: {e}");
                self.0.tools.note(tool, Some(UNSIGNED));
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
            self.0.tools.note(tool, Some(UNSIGNED));
            (self.0.open)(&page().unwrap_or(now_at));
        }
    }

    fn expects(&self, tool: &str, ticket: &str) -> bool {
        self.0.tickets.lock().unwrap().good(tool, ticket, now())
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
            self.0.tools.note(tool, None);
            (self.0.open)(link);
        }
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
        let links = Links(Arc::new(Inside {
            tools: tools.clone(),
            tickets: Mutex::default(),
            open: Box::new(move |a| tx.send(a.to_string()).unwrap()),
        }));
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
        tools.quit();
    }

    #[test]
    fn on_a_joined_mac_a_click_opens_the_page_at_once_and_nothing_is_noted() {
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
        let links = Links(Arc::new(Inside {
            tools: tools.clone(),
            tickets: Mutex::default(),
            open: Box::new(move |a| tx.send(a.to_string()).unwrap()),
        }));
        links.order("floor");
        let own = format!("http://floor.localhost:{port}");
        assert_eq!(opened.try_iter().collect::<Vec<_>>(), [own]);
        assert_eq!(tools.tool("floor").unwrap().note, None);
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
        let links = Links(Arc::new(Inside {
            tools: tools.clone(),
            tickets: Mutex::default(),
            open: Box::new(move |a| tx.send(a.to_string()).unwrap()),
        }));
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
