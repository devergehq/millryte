//! Calls over the link, with a stand-in for what sends and answers them.

use super::*;
use millryte::across::check::{Approved, Code, Refused};
use millryte::across::link::{Answers, Calls, Road, Stream};
use millryte::link::Handle;
use std::io::{ErrorKind, Write};
use std::sync::{Condvar, Mutex};

/// Notes what the link tells it. Each time it also looks whether it may wait there: not on a thread of the link, and not with its lock held.
#[derive(Clone, Default)]
pub struct Desk(Arc<Inside>);

#[derive(Default)]
struct Inside {
    heard: Mutex<Vec<String>>,
    link: Mutex<Option<Handle>>,
    /// Instead of `answers`, and instead of a yes to joining.
    no_answers: Mutex<Option<String>>,
    no_joining: Mutex<Option<String>>,
    /// Before it says yes to joining.
    before_yes: Mutex<Option<Box<dyn Fn() + Send>>>,
    /// Those that said `hold` go on.
    go_on: (Mutex<bool>, Condvar),
    holding: AtomicUsize,
}

impl Desk {
    fn hears(&self, what: impl Into<String>) {
        let here = std::thread::current();
        assert_ne!(here.name(), Some("link"), "it may wait here");
        if let Some(l) = &*self.0.link.lock().unwrap() {
            // Would never end with the lock held.
            assert!(l.while_approved("nobody", |_| ()).is_none());
        }
        self.0.heard.lock().unwrap().push(what.into());
    }

    fn heard(&self) -> Vec<String> {
        self.0.heard.lock().unwrap().clone()
    }

    fn until(&self, what: &str) {
        let has = || self.heard().iter().any(|h| h == what);
        becomes_or(what, has, || format!("{:?}", self.heard()));
    }

    fn count(&self, what: &str) -> usize {
        self.heard().iter().filter(|h| h.starts_with(what)).count()
    }

    fn holding(&self) -> usize {
        self.0.holding.load(SeqCst)
    }

    fn go_on(&self) {
        *self.0.go_on.0.lock().unwrap() = true;
        self.0.go_on.1.notify_all();
    }
}

impl Calls for Desk {
    fn answers(&self, link: &Handle) -> Result<Arc<dyn Answers>, String> {
        *self.0.link.lock().unwrap() = Some(link.clone());
        self.hears("answers");
        match &*self.0.no_answers.lock().unwrap() {
            Some(why) => Err(why.clone()),
            None => Ok(Arc::new(self.clone())),
        }
    }
    fn role_changed(&self, link: &Handle) {
        self.hears(format!("role joined={}", link.joined()));
    }
    fn before_joining(&self) -> Result<(), String> {
        self.hears("before_joining");
        if let Some(f) = &*self.0.before_yes.lock().unwrap() {
            f();
        }
        self.0
            .no_joining
            .lock()
            .unwrap()
            .clone()
            .map_or(Ok(()), Err)
    }
    fn ending(&self) {
        self.hears("ending");
    }
}

impl Answers for Desk {
    fn connected(&self, n: u64) {
        self.hears(format!("connected {n}"));
    }
    fn broke(&self, n: u64) {
        self.hears(format!("broke {n}"));
    }
    fn removed(&self, mac: &str) {
        let link = self.0.link.lock().unwrap().clone().unwrap();
        assert!(link.while_approved(mac, |_| ()).is_none());
        self.hears("removed");
    }
    fn serve(&self, mac: &str, n: u64, mut s: Box<dyn Stream>) {
        let link = self.0.link.lock().unwrap().clone().unwrap();
        let name = link.while_approved(mac, |m| m.name.clone());
        let mut line = vec![];
        let mut one = [0];
        while !matches!(s.read(&mut one), Ok(0) | Err(_)) && one[0] != b'\n' {
            line.push(one[0]);
        }
        let line = String::from_utf8(line).unwrap();
        self.hears(format!("serve {n} {line}"));
        match line.as_str() {
            "name" => {
                writeln!(s, "{}", name.unwrap()).unwrap();
                s.finish().unwrap();
            }
            "echo" => {
                let mut all = vec![];
                s.read_to_end(&mut all).unwrap();
                s.write_all(&all).unwrap();
                s.finish().unwrap();
            }
            "half" => s.write_all(b"{\"half\":").unwrap(),
            "panic" => {
                s.write_all(b"{\"half\":").unwrap();
                panic!("as planned");
            }
            "too slow" => {
                s.limit(Some(Duration::from_millis(300))).unwrap();
                let e = s.write_all(&vec![b'x'; 40 << 20]).unwrap_err();
                self.hears(format!("wrote {:?}", e.kind()));
                self.hears(format!("finished {}", s.finish().is_ok()));
            }
            "listen" => {
                s.limit(None).unwrap();
                let e = s.read(&mut [0]);
                self.hears(format!("listened {}", e.is_err()));
            }
            "hold" => {
                self.0.holding.fetch_add(1, SeqCst);
                let (go, bell) = &self.0.go_on;
                drop(bell.wait_while(go.lock().unwrap(), |go| !*go).unwrap());
                self.0.holding.fetch_sub(1, SeqCst);
                let _ = s.write_all(b"held\n").and_then(|()| s.finish());
            }
            _ => {}
        }
    }
}

fn pair() -> (Mac, Desk, Mac) {
    let desk = Desk::default();
    let hub = Mac::with_desk("Studio", PACE, Some(desk.clone()));
    let mac = Mac::new("Laptop");
    mac.joins(&hub);
    (hub, desk, mac)
}

fn opens(mac: &Mac, text: &str) -> Box<dyn Stream> {
    let mut s = mac.link.handle().open().unwrap();
    s.write_all(text.as_bytes()).unwrap();
    s
}

fn asks(mac: &Mac, text: &str) -> std::io::Result<String> {
    let mut s = opens(mac, text);
    s.finish()?;
    let mut all = String::new();
    s.read_to_string(&mut all)?;
    Ok(all)
}

fn refused(mac: &Mac) -> Refused {
    mac.link.handle().open().err().expect("it is open")
}

#[test]
fn many_calls_go_over_the_link_at_once_and_a_slow_one_holds_up_no_other() {
    let (_hub, desk, mac) = pair();
    let mut slow = opens(&mac, "hold\n");
    // More than fits into any buffer on the way.
    let big = "0123456789abcdef".repeat(200_000);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| assert!(asks(&mac, &format!("echo\n{big}")).unwrap() == big));
        }
        for _ in 0..40 {
            s.spawn(|| assert_eq!(asks(&mac, "name\n").unwrap(), "Laptop\n"));
        }
    });
    desk.go_on();
    let mut said = String::new();
    slow.read_to_string(&mut said).unwrap();
    assert_eq!(said, "held\n");
}

#[test]
fn an_answer_that_was_not_finished_never_looks_whole() {
    let (_hub, desk, mac) = pair();
    for how in ["half\n", "panic\n"] {
        assert!(asks(&mac, how).is_err(), "{how}");
    }
    // And one that goes on after a write that failed.
    let mut s = opens(&mac, "too slow\n");
    desk.until("finished false");
    assert_eq!(desk.count("wrote WouldBlock"), 1);
    assert!(std::io::copy(&mut s, &mut std::io::sink()).is_err());
    // The same the other way: what the joined Mac gives up is not a whole question.
    let gives_up = opens(&mac, "listen\n");
    desk.until("serve 1 listen");
    drop(gives_up);
    desk.until("listened true");
}

#[test]
fn what_has_arrived_can_be_read_after_the_connection_has_ended() {
    let (hub, _desk, mac) = pair();
    let mut s = opens(&mac, "name\n");
    // For the answer to arrive.
    std::thread::sleep(Duration::from_millis(500));
    hub.link.remove(&mac.id());
    mac.state(LinkState::Removed);
    let mut said = String::new();
    assert!(s.write_all(b"more").is_err());
    s.read_to_string(&mut said).unwrap();
    assert_eq!(said, "Laptop\n");
}

#[test]
fn a_read_waits_as_long_as_it_may_and_ends_with_the_connection() {
    let (hub, desk, mac) = pair();
    let mut s = opens(&mac, "hold\n");
    s.limit(Some(Duration::from_millis(200))).unwrap();
    let t = Instant::now();
    assert_eq!(s.read(&mut [0]).unwrap_err().kind(), ErrorKind::WouldBlock);
    assert!(t.elapsed() >= Duration::from_millis(200));
    // Here it waits without end, and there too.
    let mut listens = opens(&mac, "listen\n");
    listens.limit(None).unwrap();
    desk.until("serve 1 listen");
    let hears = std::thread::spawn(move || listens.read(&mut [0]).is_err());
    std::thread::sleep(Duration::from_millis(100));
    let t = Instant::now();
    hub.link.remove(&mac.id());
    assert!(hears.join().unwrap());
    desk.until("listened true");
    assert!(t.elapsed() < Duration::from_secs(5));
    desk.go_on();
}

#[test]
fn each_connection_has_a_number_of_its_own_and_its_end_is_said_once() {
    let (hub, desk, mut mac) = pair();
    asks(&mac, "name\n").unwrap();
    mac.restart();
    desk.until("broke 1");
    desk.until("connected 2");
    mac.state(LinkState::Connected);
    asks(&mac, "name\n").unwrap();
    // One that takes the place of another, which is still there.
    let twin = Stranger::new(mac.key());
    let c = twin.dial(&hub.id(), hub.port, wire::LINK);
    twin.rt.block_on(async {
        let (mut to, from) = c.open_bi().await.unwrap();
        let hello = wire::Hello {
            speaks: wire::SPEAKS,
            millryte: "1".into(),
            tools: Default::default(),
            host: None,
        };
        wire::send(&mut to, &Line::Hello(hello)).await.unwrap();
        Lines::new(from, wire::HELLO).next().await.unwrap();
    });
    desk.until("broke 2");
    desk.until("connected 3");
    hub.link.remove(&mac.id());
    desk.until("removed");
    desk.until("broke 3");
    let heard = desk.heard();
    let at = |what: &str| {
        let all: Vec<_> = (0..heard.len()).filter(|n| heard[*n] == what).collect();
        assert_eq!(all.len(), 1, "{what}: {heard:?}");
        all[0]
    };
    assert!(at("connected 1") < at("serve 1 name") && at("serve 1 name") < at("broke 1"));
    assert!(at("connected 2") < at("serve 2 name") && at("serve 2 name") < at("broke 2"));
    assert!(at("connected 3") < at("broke 3"));
    assert_eq!(desk.count("answers"), 1);
}

#[test]
fn a_call_that_cannot_be_sent_says_at_once_why() {
    let alone = Mac::new("Alone");
    let r = refused(&alone);
    assert_eq!(r.code, Code::Unavailable);
    assert_eq!(
        r.text,
        "This Mac has not joined another one. Nothing was done."
    );
    let (mut hub, _desk, mut mac) = pair();
    let says = |mac: &Mac, code, text: &str| {
        let t = Instant::now();
        let r = refused(mac);
        assert_eq!(r.code, code, "{}", r.text);
        assert!(
            r.text.contains(text) && r.text.ends_with(". Nothing was done."),
            "{}",
            r.text
        );
        assert!(
            !r.text.contains("..") && !r.text.contains("…"),
            "{}",
            r.text
        );
        assert!(t.elapsed() < Duration::from_secs(1), "it has waited");
    };
    // Too many at once, and room again after that.
    let mut all = vec![];
    let r = loop {
        let t = Instant::now();
        let one = mac.link.handle().open();
        assert!(t.elapsed() < Duration::from_secs(1), "it has waited");
        match one {
            Ok(s) => all.push(s),
            Err(r) => break r,
        }
        assert!(all.len() <= 512, "without end");
    };
    assert_eq!(r.code, Code::Unavailable);
    // The other Mac says that there is room again only once there is some more of it.
    assert!(all.len() >= 400, "only {}", all.len());
    assert!(r.text.starts_with("Too many calls"), "{}", r.text);
    drop(all);
    becomes("no room again", || mac.link.handle().open().is_ok());
    // Away.
    hub.link.shut_down();
    mac.state(LinkState::CannotReach);
    says(&mac, Code::Unavailable, "Cannot reach Studio");
    // From another time.
    let speaks = hub.dir.path().join("test-speaks");
    std::fs::write(&speaks, r#"{"link":3,"oldest":2}"#).unwrap();
    hub.restart();
    mac.state(LinkState::Versions(Update::This));
    says(&mac, Code::Versions, "Update Millryte on this Mac");
    std::fs::write(&speaks, r#"{"link":0,"oldest":0}"#).unwrap();
    hub.restart();
    mac.until("still too new", |s| {
        let state = s.joined.as_ref()?.state;
        (state == LinkState::Versions(Update::Unknown)).then_some(())
    });
    says(&mac, Code::Versions, "do not understand each other");
    std::fs::remove_file(&speaks).unwrap();
    hub.restart();
    mac.state(LinkState::Connected);
    // Removed, from the first moment on.
    hub.link.remove(&mac.id());
    becomes("still open", || mac.link.handle().open().is_err());
    says(&mac, Code::NotApproved, "has removed this Mac");
    mac.state(LinkState::Removed);
    says(&mac, Code::NotApproved, "has removed this Mac");
    // Its key is gone.
    mac.link.shut_down();
    says(&mac, Code::Unavailable, "Millryte is ending");
    let key = std::fs::read_dir(mac.dir.path())
        .unwrap()
        .map(|f| f.unwrap().path());
    let key = key.filter(|f| *f != keep::file(mac.dir.path()));
    key.for_each(|f| std::fs::remove_file(f).unwrap());
    mac.restart();
    assert!(
        mac.link.handle().joined(),
        "it has to join again, and is no Mac of its own"
    );
    says(&mac, Code::NotApproved, "has to join");
    // And without a link.
    let left = Mac::new("Gone").link.handle();
    assert!(!left.joined());
    assert_eq!(left.open().err().unwrap().code, Code::Unavailable);
}

#[test]
fn a_mac_on_its_own_never_hears_of_calls() {
    let desk = Desk::default();
    let mut mac = Mac::with_desk("Alone", PACE, Some(desk.clone()));
    std::thread::sleep(Duration::from_millis(300));
    mac.restart();
    mac.link.shut_down();
    assert_eq!(desk.heard(), Vec::<String>::new());
}

#[test]
fn joining_and_leaving_are_said_and_also_what_is_so_at_the_start() {
    let desk = Desk::default();
    let hub = Mac::new("Studio");
    let mut mac = Mac::with_desk("Laptop", PACE, Some(desk.clone()));
    mac.joins(&hub);
    desk.until("role joined=true");
    assert_eq!(desk.heard(), ["role joined=true"]);
    mac.restart();
    becomes("nothing at the start", || {
        desk.count("role joined=true") == 2
    });
    mac.link.leave().unwrap();
    desk.until("role joined=false");
    mac.link.shut_down();
    mac.link.shut_down();
    let all = [
        "role joined=true",
        "ending",
        "role joined=true",
        "role joined=false",
        "ending",
    ];
    assert_eq!(desk.heard(), all);
}

#[test]
fn a_mac_with_approved_ones_is_ready_before_they_come_and_asks_again_after_an_error() {
    let (mut hub, desk, mut mac) = pair();
    mac.link.shut_down();
    hub.restart();
    becomes("not asked at the start", || desk.count("answers") == 2);
    *desk.0.no_answers.lock().unwrap() = Some("The disk is full".into());
    hub.restart();
    becomes("not asked at the start", || desk.count("answers") == 3);
    mac.restart();
    mac.state(LinkState::Connected);
    let said = asks(&mac, "name\n").unwrap();
    assert_eq!(
        said,
        "{\"refused\":{\"code\":\"unavailable\",\"text\":\"The disk is full. Nothing was done.\"}}\n"
    );
    *desk.0.no_answers.lock().unwrap() = None;
    assert!(asks(&mac, "name\n").unwrap().contains("The disk is full"));
    mac.restart();
    mac.state(LinkState::Connected);
    assert_eq!(asks(&mac, "name\n").unwrap(), "Laptop\n");
}

/// A Mac that has had others, and joins one itself.
fn had_others() -> (Mac, Desk) {
    let (hub, desk, mac) = pair();
    asks(&mac, "name\n").unwrap();
    hub.link.remove(&mac.id());
    desk.until("removed");
    becomes("still listens", || !hub.now().listens);
    (hub, desk)
}

fn both_say_yes(mac: &Mac, other: &Mac) {
    other.link.let_join();
    mac.link.join(&other.at()).unwrap();
    let n = mac.number();
    let q = other.question();
    assert_eq!(q.number, n);
    other.link.answer(q.ticket, true);
    mac.same(true);
}

#[test]
fn a_mac_with_records_joins_only_when_nothing_runs_on_them_any_more() {
    let (mac, desk) = had_others();
    let other = Mac::new("Tower");
    *desk.0.no_joining.lock().unwrap() = Some("A command still runs".into());
    both_say_yes(&mac, &other);
    assert_eq!(
        mac.failed(),
        NotJoined::NotSaved("A command still runs".into())
    );
    assert!(!mac.link.handle().joined());
    becomes("still on the list there", || other.now().macs.is_empty());
    assert_eq!(desk.count("role"), 0);
    // It says yes, and the user has given up in that moment.
    *desk.0.no_joining.lock().unwrap() = None;
    let link = mac.link.clone();
    let gives_up = move || {
        link.stop_joining();
    };
    *desk.0.before_yes.lock().unwrap() = Some(Box::new(gives_up));
    both_say_yes(&mac, &other);
    desk.until("role joined=false");
    becomes("still on the list there", || other.now().macs.is_empty());
    *desk.0.before_yes.lock().unwrap() = None;
    both_say_yes(&mac, &other);
    mac.state(LinkState::Connected);
    desk.until("role joined=true");
    assert_eq!(desk.count("before_joining"), 3);
    // What was made for the old role is not used for a new one.
    assert_eq!(desk.count("answers"), 1);
    mac.link.leave().unwrap();
    let laptop = Mac::new("Laptop");
    laptop.joins(&mac);
    becomes("the old one is used", || desk.count("answers") == 2);
}

/// What a stream has asked for runs on when that is given up, and a new connection does not begin at zero.
#[test]
fn one_mac_cannot_take_all_places_also_with_a_new_connection() {
    let (hub, desk, mut mac) = pair();
    let other = Mac::new("Tower");
    other.joins(&hub);
    let holds = |mac: &Mac, more: usize| {
        let has = desk.holding();
        let all: Vec<_> = (0..more).map(|_| opens(mac, "hold\n")).collect();
        becomes("they do not run", || desk.holding() == has + more);
        drop(all);
    };
    holds(&mac, 300);
    mac.restart();
    mac.state(LinkState::Connected);
    holds(&mac, 212);
    let said = asks(&mac, "hold\n").unwrap();
    assert!(
        said.contains("unavailable") && said.contains("Try again later"),
        "{said}"
    );
    assert_eq!(asks(&other, "name\n").unwrap(), "Tower\n");
    desk.go_on();
    becomes("they do not end", || desk.holding() == 0);
    becomes("no place again", || {
        asks(&mac, "name\n").is_ok_and(|s| s == "Laptop\n")
    });
}
