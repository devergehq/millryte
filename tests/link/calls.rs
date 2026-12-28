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
    /// While `ending` goes on.
    at_the_end: Mutex<Option<Box<dyn Fn() + Send>>>,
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
        if let Some(f) = &*self.0.at_the_end.lock().unwrap() {
            f();
        }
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
            // Only the link can wake it: nobody else does, and it does not look again by itself for a minute.
            "wait" => {
                while !s.gone() {
                    std::thread::park_timeout(Duration::from_secs(60));
                }
                self.hears(format!("gone, and still so {}", s.gone()));
            }
            // Has its answer only a while after `hold` would have it, and more than is sent at once.
            "hold long" => {
                self.0.holding.fetch_add(1, SeqCst);
                let (go, bell) = &self.0.go_on;
                drop(bell.wait_while(go.lock().unwrap(), |go| !*go).unwrap());
                std::thread::sleep(Duration::from_millis(300));
                let _ = s.write_all(&vec![b'x'; 4 << 20]).and_then(|()| s.finish());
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
fn whoever_answers_hears_at_once_that_nobody_reads_any_more() {
    let (hub, desk, mac) = pair();
    let gone = "gone, and still so true";
    let mut left = opens(&mac, "wait\n");
    let mut stays = opens(&mac, "wait\n");
    // Whoever has said everything still waits for the answer.
    left.finish().unwrap();
    stays.finish().unwrap();
    desk.until("serve 1 wait");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(desk.count(gone), 0);
    let t = Instant::now();
    drop(left);
    desk.until(gone);
    assert!(t.elapsed() < Duration::from_secs(5));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(desk.count(gone), 1, "the other one is still there");
    // And with the connection.
    hub.link.remove(&mac.id());
    let t = Instant::now();
    while desk.count(gone) < 2 {
        assert!(t.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(stays);
}

/// As when it falls asleep or its cable is pulled: nothing says that it is gone.
#[test]
fn whoever_answers_hears_of_a_mac_that_vanished_without_a_word() {
    let desk = Desk::default();
    let silence = Duration::from_secs(3);
    let pace = Pace { silence, ..PACE };
    let hub = Mac::with_desk("Studio", pace, Some(desk.clone()));
    let mac = Mac::new("Laptop");
    mac.joins(&hub);
    // One with its key takes its place, and this one must not come back.
    mac.link.shut_down();
    let twin = Stranger::new(mac.key());
    let c = twin.dial(&hub.id(), hub.port, wire::LINK);
    let streams = twin.rt.block_on(async {
        let (mut to, from) = c.open_bi().await.unwrap();
        let hello = wire::Hello {
            speaks: wire::SPEAKS,
            millryte: "1".into(),
            tools: Default::default(),
            host: None,
        };
        wire::send(&mut to, &Line::Hello(hello)).await.unwrap();
        let mut lines = Lines::new(from, wire::HELLO);
        lines.next().await.unwrap();
        let (mut asks, hears) = c.open_bi().await.unwrap();
        asks.write_all(b"wait\n").await.unwrap();
        asks.finish().unwrap();
        (to, lines, asks, hears)
    });
    becomes("it is not served", || {
        desk.heard().iter().any(|h| h.ends_with(" wait"))
    });
    let Stranger { rt, ep, .. } = twin;
    // Without its threads it sends nothing any more, and dropped it would say goodbye.
    rt.shutdown_background();
    std::mem::forget((ep, c, streams));
    let t = Instant::now();
    desk.until("gone, and still so true");
    // Not because somebody said so.
    assert!(t.elapsed() > silence / 3, "{:?}", t.elapsed());
    assert!(t.elapsed() < silence * 4, "{:?}", t.elapsed());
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
    let start = Instant::now();
    mac.link.shut_down();
    assert!(start.elapsed() < Duration::from_millis(900));
    assert_eq!(desk.heard(), Vec::<String>::new());
}

#[test]
fn joining_and_leaving_are_said_and_also_what_is_so_at_the_start() {
    let desk = Desk::default();
    let hub = Mac::new("Studio");
    let mut mac = Mac::with_desk("Laptop", PACE, Some(desk.clone()));
    mac.joins(&hub);
    desk.until("role joined=true");
    // It is asked although it has never answered anybody.
    assert_eq!(desk.heard(), ["before_joining", "role joined=true"]);
    mac.restart();
    becomes("nothing at the start", || {
        desk.count("role joined=true") == 2
    });
    mac.link.leave().unwrap();
    desk.until("role joined=false");
    mac.link.shut_down();
    mac.link.shut_down();
    let all = [
        "before_joining",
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

#[test]
fn an_answer_that_ends_with_the_app_still_arrives_whole() {
    let (hub, desk, mac) = pair();
    let mut slow = opens(&mac, "hold long\n");
    becomes("not served", || desk.holding() == 1);
    let ends = desk.clone();
    *desk.0.at_the_end.lock().unwrap() = Some(Box::new(move || {
        std::thread::sleep(Duration::from_millis(500));
        ends.go_on();
    }));
    let reads = std::thread::spawn(move || {
        let mut all = vec![];
        slow.read_to_end(&mut all).map(|_| all.len())
    });
    hub.link.shut_down();
    assert_eq!(reads.join().unwrap().unwrap(), 4 << 20);
}

/// On the way it is lost once, and only somebody who is still there can send it again.
#[test]
fn an_answer_that_is_lost_while_the_app_ends_is_sent_again() {
    let (hub, desk, mut mac) = pair();
    let way = between(hub.port);
    // From now on by way of that.
    mac.link.shut_down();
    let file = keep::file(mac.dir.path());
    let book = std::fs::read_to_string(&file).unwrap();
    let new = book.replace(&hub.at(), &format!("localhost:{}", way.port));
    assert_ne!(new, book);
    std::fs::write(&file, new).unwrap();
    mac.restart();
    mac.state(LinkState::Connected);
    let mut waits = opens(&mac, "hold\n");
    becomes("not served", || desk.holding() == 1);
    assert!(way.back[0].load(SeqCst) > 0, "it goes another way");
    let (ends, lost) = (desk.clone(), way.drop_answers.clone());
    *desk.0.at_the_end.lock().unwrap() = Some(Box::new(move || {
        lost.store(true, SeqCst);
        ends.go_on();
        let lost = lost.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            lost.store(false, SeqCst);
        });
    }));
    let reads = std::thread::spawn(move || {
        let mut all = String::new();
        waits.read_to_string(&mut all).map(|_| all)
    });
    hub.link.shut_down();
    assert_eq!(reads.join().unwrap().unwrap(), "held\n");
}

/// The calls get their time, and meanwhile nobody can open again what was closed for them.
#[test]
fn while_the_app_ends_calls_are_answered_and_nothing_else_begins() {
    let (hub, desk, mut mac) = pair();
    let (goes_on, ends) = std::sync::mpsc::channel::<()>();
    *desk.0.at_the_end.lock().unwrap() = Some(Box::new(move || {
        let _ = ends.recv_timeout(Duration::from_secs(5));
    }));
    let quits = [(); 2].map(|()| {
        let link = hub.link.clone();
        std::thread::spawn(move || link.shut_down())
    });
    desk.until("ending");
    assert_eq!(asks(&mac, "name\n").unwrap(), "Laptop\n");
    hub.link.let_join();
    assert_eq!(hub.now().letting, None);
    assert!(hub.link.join("localhost:1").is_err());
    assert_eq!(refused(&hub).text, "Millryte is ending. Nothing was done.");
    let asked = desk.count("answers");
    mac.restart();
    mac.state(LinkState::Connected);
    let said = asks(&mac, "name\n").unwrap();
    assert!(said.contains("Millryte is ending there"), "{said}");
    assert_eq!(desk.count("answers"), asked);
    hub.link.remove(&mac.id());
    assert!(hub.now().macs.is_empty());
    desk.until("removed");
    assert!(quits.iter().all(|q| !q.is_finished()));
    goes_on.send(()).unwrap();
    for q in quits {
        q.join().unwrap();
    }
    assert_eq!(desk.count("ending"), 1);
}

#[test]
fn a_joined_mac_that_ends_does_not_leave() {
    let hub = Mac::new("Studio");
    let desk = Desk::default();
    let mac = Mac::with_desk("Laptop", PACE, Some(desk.clone()));
    mac.joins(&hub);
    let (link, (says, said)) = (mac.link.clone(), std::sync::mpsc::channel());
    *desk.0.at_the_end.lock().unwrap() = Some(Box::new(move || {
        says.send(link.leave()).unwrap();
    }));
    mac.link.shut_down();
    assert!(said.recv().unwrap().is_err());
    assert_eq!(desk.count("role joined=false"), 0);
}

/// macOS gives the app 15 seconds, and more has to be done in them.
#[test]
fn the_end_waits_only_so_long_for_calls() {
    let (hub, desk, mac) = pair();
    let _never = opens(&mac, "hold\n");
    becomes("not served", || desk.holding() == 1);
    *desk.0.at_the_end.lock().unwrap() =
        Some(Box::new(|| std::thread::sleep(Duration::from_secs(12))));
    let start = Instant::now();
    hub.link.shut_down();
    let took = start.elapsed();
    desk.go_on();
    assert!(took < Duration::from_secs(10), "{took:?}");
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

/// A call is written down while this Mac is approved, and a busy disk can take seconds for that.
#[test]
fn the_menu_does_not_stand_still_while_a_call_is_written_down() {
    let (hub, _desk, mac) = pair();
    let (link, id) = (hub.link.handle(), mac.id());
    let (begun, begins) = std::sync::mpsc::channel();
    let writes = std::thread::spawn(move || {
        link.while_approved(&id, |_| {
            begun.send(()).unwrap();
            std::thread::sleep(Duration::from_secs(2));
        })
    });
    begins.recv().unwrap();
    let t = Instant::now();
    assert!(hub.now().macs[0].connected && !hub.link.handle().joined());
    hub.link.is_free();
    assert!(t.elapsed() < Duration::from_secs(1), "it has waited");
    assert!(writes.join().unwrap().is_some());
}

#[test]
fn a_mac_is_removed_only_after_a_call_that_is_being_written_down() {
    let (hub, desk, mac) = pair();
    asks(&mac, "name\n").unwrap();
    let (link, id) = (hub.link.handle(), mac.id());
    let done = std::sync::atomic::AtomicBool::new(false);
    let (begun, begins) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        s.spawn(|| {
            link.while_approved(&id, |_| {
                begun.send(()).unwrap();
                std::thread::sleep(Duration::from_secs(1));
                assert_eq!(desk.count("removed"), 0);
                done.store(true, SeqCst);
            })
        });
        begins.recv().unwrap();
        hub.link.remove(&id);
        assert!(done.load(SeqCst), "it has not waited");
    });
    assert!(link.while_approved(&id, |_| ()).is_none());
    desk.until("removed");
}

/// The other Mac has approved this one by then, and waits only so long to hear that it has not joined. `then`: what comes of being ready
/// after that time.
fn is_ready_too_late(then: Result<(), String>, gives_up: bool) {
    let quick = Pace {
        line: Duration::from_secs(2),
        ..PACE
    };
    let desk = Desk::default();
    let mac = Mac::with_desk("Studio", quick, Some(desk.clone()));
    let laptop = Mac::new("Laptop");
    laptop.joins(&mac);
    asks(&laptop, "name\n").unwrap();
    mac.link.remove(&laptop.id());
    desk.until("removed");
    becomes("still listens", || !mac.now().listens);
    let other = Mac::with("Tower", quick);
    *desk.0.no_joining.lock().unwrap() = then.err();
    let link = mac.link.clone();
    let takes_long = move || {
        if gives_up {
            link.stop_joining();
        }
        std::thread::sleep(Duration::from_secs(4));
    };
    *desk.0.before_yes.lock().unwrap() = Some(Box::new(takes_long));
    both_say_yes(&mac, &other);
    desk.until("before_joining");
    let t = Instant::now();
    assert!(!other.now().macs.is_empty(), "nothing to take off its list");
    becomes("still on the list there", || other.now().macs.is_empty());
    assert!(t.elapsed() < quick.line, "later than the other one waits");
    if gives_up {
        assert_eq!(mac.now().joining, None);
    } else {
        assert!(matches!(mac.failed(), NotJoined::NotSaved(_)));
    }
    // Whatever it says after that changes nothing, and it hears that this Mac goes on as before.
    assert_eq!(desk.count("role joined=false"), 0);
    desk.until("role joined=false");
    assert!(!mac.link.handle().joined() && other.now().macs.is_empty());
}

#[test]
fn a_mac_that_is_ready_too_late_does_not_join() {
    is_ready_too_late(Ok(()), false);
}

#[test]
fn a_mac_that_says_too_late_that_it_cannot_join_is_on_no_list() {
    is_ready_too_late(Err("A command still runs".into()), false);
}

#[test]
fn a_user_who_gives_up_while_it_gets_ready_leaves_no_entry_there() {
    is_ready_too_late(Ok(()), true);
}

/// Each takes only so much that nobody reads, and one that is not read on holds up no other.
#[test]
fn calls_that_nobody_reads_hold_up_no_other() {
    let (_hub, desk, mac) = pair();
    let some = vec![b'x'; 1 << 20];
    let mut held = vec![];
    for _ in 0..6 {
        let mut s = opens(&mac, "hold\n");
        s.limit(Some(Duration::from_millis(100))).unwrap();
        let _ = s.write_all(&some);
        held.push(s);
    }
    assert_eq!(asks(&mac, "name\n").unwrap(), "Laptop\n");
    let big = "0123456789abcdef".repeat(200_000);
    assert!(asks(&mac, &format!("echo\n{big}")).unwrap() == big);
    desk.go_on();
}
