//! What goes the other way: the Mac with the records asks a joined one about its sessions, part 9. One stream for each question, over the
//! connection that the joined Mac has made.
//!
//! What is in them is not known here: see `src/across/sessions.rs`.

use super::*;
use crate::across::sessions::{Named, NoWay, Others};

impl Others for Handle {
    fn all(&self) -> Vec<Named> {
        let Some(i) = self.0.upgrade() else {
            return vec![];
        };
        let s = i.lock();
        let macs = s.book().map(|b| &*b.macs).unwrap_or_default();
        macs.iter()
            .filter(|m| s.approved(&m.id))
            .map(|m| Named {
                id: m.id.clone(),
                name: m.name.clone(),
            })
            .collect()
    }

    fn open(&self, mac: &str) -> Result<Box<dyn Stream>, NoWay> {
        let ending = || NoWay::Away("Millryte is ending".into());
        let i = self.0.upgrade().ok_or_else(ending)?;
        if i.quits.load(SeqCst) {
            return Err(ending());
        }
        let (name, conn) = {
            // As one step, so that nothing is sent to a Mac that was removed before it.
            let s = i.lock();
            let m = s.book().and_then(|b| b.macs.iter().find(|m| m.id == mac));
            let m = m.filter(|_| s.approved(mac)).ok_or(NoWay::NotApproved)?;
            let up = s.open.get(mac).filter(|o| o.said_hello);
            let fits = up.and_then(|o| o.fits);
            let conn = up.filter(|_| fits.is_none()).map(|o| o.conn.clone());
            let away = || NoWay::Away(words::not_asked(&m.name, fits));
            (m.name.clone(), conn.ok_or_else(away)?)
        };
        // Looked at once, so that nobody waits.
        let opens = pin!(conn.open_bi()).poll(&mut Context::from_waker(Waker::noop()));
        match opens {
            Poll::Ready(Ok(both)) => Ok(Box::new(Quic::new(both))),
            Poll::Ready(Err(_)) => Err(NoWay::Away(words::just_lost(&name))),
            // Also in the first moment, before that Mac has said how many it takes.
            Poll::Pending => Err(NoWay::Away(words::takes_no_questions(&name))),
        }
    }

    fn may_sign_off(&self, mac: &str) -> Option<bool> {
        check::Approved::while_approved(self, mac, |m| m.sign_off)
    }
}

/// On a joined Mac: takes the questions of the Mac with the records, whose key this connection has proved, until the connection ends.
///
/// With `only_moves` the other Mac is there because of a move and for nothing else, on whichever side: it hears nothing about the sessions.
/// `millryte` is its version.
pub(in crate::link) fn answer(
    i: &Arc<Inner>,
    (records, millryte): (&str, &str),
    only_moves: bool,
    conn: &Connection,
) {
    let moves = i.can_move();
    if !moves && (only_moves || i.with.calls.is_none()) {
        return;
    }
    let millryte = millryte.to_owned();
    let (link, records, c) = (Arc::downgrade(i), records.to_owned(), conn.clone());
    let takes = move || {
        let mut open: Vec<Weak<Mutex<Ends>>> = vec![];
        while let Some(Ok(both)) = wait(None, c.accept_bi()) {
            // Those that came before the end are still given out after it, and nobody would hear the answer.
            if c.close_reason().is_some() {
                break;
            }
            let stream = Quic::new(both);
            let refused = |why: &str| Refused::new(Code::Unavailable, why);
            let Some(i) = link.upgrade().filter(|i| !i.quits.load(SeqCst)) else {
                stream.refuse(&refused("Millryte is ending there"));
                continue;
            };
            // After a break the old ones can still be with Allele.
            let Some(place) = i.served.place(records.clone()) else {
                stream.refuse(&refused("Too many questions still run there"));
                continue;
            };
            let (sending, ends) = (Sending::new(&i.sending), stream.ends.clone());
            open.retain(|e| e.strong_count() > 0);
            open.push(Arc::downgrade(&ends));
            // Without a thread it is dropped, and the other Mac hears that.
            let (mac, millryte, link) = (records.clone(), millryte.clone(), link.clone());
            drop(i);
            let _ = thread::Builder::new().spawn(move || {
                let _sending = sending;
                let looked = match moves {
                    true => carry::look(stream),
                    false => Ok((false, Box::new(stream) as Box<dyn Stream>)),
                };
                let (Ok((is_move, mut stream)), Some(i)) = (looked, link.upgrade()) else {
                    return;
                };
                if is_move {
                    carry::hears(&i, &mac, &millryte, stream);
                } else if only_moves {
                    let why = "This Mac is not approved there";
                    no(stream.as_mut(), &Refused::new(Code::NotApproved, why));
                } else {
                    let answers = match &i.with.calls {
                        Some(calls) => calls.sessions(),
                        None => return,
                    };
                    // Allele can take most of a minute, and the link may end meanwhile.
                    drop(i);
                    match answers {
                        Ok(a) => a(stream),
                        Err(why) => no(stream.as_mut(), &refused(&why)),
                    }
                }
                drop(place);
                let arrived = poll_fn(|cx| ends.lock().unwrap().stopped(cx));
                let _ = wait(Some(ARRIVES), arrived);
            });
        }
        drop(c);
        for ends in open.iter().filter_map(Weak::upgrade) {
            ends.lock().unwrap().let_go();
        }
    };
    let most = match only_moves {
        true => crate::link::carry::OF_ONE_MOVE,
        false => OF_ONE,
    };
    match thread::Builder::new().name("questions".into()).spawn(takes) {
        // Only now, so that no question waits for a thread that is not there.
        Ok(_) => conn.set_max_concurrent_bi_streams((most as u32).into()),
        Err(e) => crate::tell!("millryte: no thread for questions of the other Mac: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::keep::{self, Mac};
    use super::super::super::{Mode, Open, Pace, Update, With};
    use super::super::tests::{connected, Both};
    use super::*;
    use crate::across::link::{Calls, Tells};
    use std::net::{Ipv4Addr, UdpSocket};
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    /// Answers each question with the question.
    struct Echo;

    impl Calls for Echo {
        fn answers(&self, _: &Handle) -> Result<Arc<dyn Answers>, String> {
            Err("not here".into())
        }
        fn role_changed(&self, _: &Handle) {}
        fn before_joining(&self) -> Result<(), String> {
            Ok(())
        }
        fn ending(&self) {}
        fn sessions(&self) -> Result<Tells, String> {
            Ok(Arc::new(|mut s: Box<dyn Stream>| {
                let mut all = vec![];
                // Some tests cut it off.
                if s.read_to_end(&mut all).is_ok() {
                    let _ = s.write_all(&all).and_then(|()| s.finish());
                }
            }))
        }
    }

    /// Has begun so many answers, and ends none before the test says so.
    #[derive(Clone, Default)]
    struct Holds {
        begun: Arc<AtomicUsize>,
        over: Arc<AtomicBool>,
    }

    impl Holds {
        fn has_begun(&self, n: usize) {
            until("they are not answered", || self.begun.load(SeqCst) == n);
        }
    }

    /// Also if the test fails.
    struct Over(Holds);

    impl Drop for Over {
        fn drop(&mut self) {
            self.0.over.store(true, SeqCst);
        }
    }

    impl Calls for Holds {
        fn answers(&self, _: &Handle) -> Result<Arc<dyn Answers>, String> {
            Err("not here".into())
        }
        fn role_changed(&self, _: &Handle) {}
        fn before_joining(&self) -> Result<(), String> {
            Ok(())
        }
        fn ending(&self) {}
        fn sessions(&self) -> Result<Tells, String> {
            let me = self.clone();
            Ok(Arc::new(move |_stream| {
                me.begun.fetch_add(1, SeqCst);
                while !me.over.load(SeqCst) {
                    thread::sleep(Duration::from_millis(5));
                }
            }))
        }
    }

    fn until(what: &str, f: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !f() {
            assert!(Instant::now() < end, "{what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn link(home: &std::path::Path) -> Link {
        with(home, Box::new(Echo))
    }

    fn with(home: &std::path::Path, calls: Box<dyn Calls>) -> Link {
        Link::start(With {
            moving: None,
            own: None,
            home: home.into(),
            real: false,
            port: 0,
            pace: Pace::default(),
            near: |_| false,
            name: Box::new(|| "Mac".into()),
            tools: Box::new(Default::default),
            calls: Some(calls),
            still: Box::new(|write| {
                write();
                Ok(())
            }),
        })
    }

    /// The Mac with the records, which has approved "laptop", and the joined one.
    struct Two {
        hub: Link,
        laptop: Link,
        c: Both,
        _dirs: [tempfile::TempDir; 2],
    }

    fn two() -> Two {
        let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let (hub, laptop) = (link(dirs[0].path()), link(dirs[1].path()));
        let (mut book, key) = keep::begin(dirs[0].path(), "Studio").unwrap();
        book.macs.push(Mac {
            id: "laptop".into(),
            name: "Laptop".into(),
            sign_off: false,
            more: Default::default(),
        });
        // Not on the disk, and nothing listens.
        hub.0.lock().mode = Mode::Known(Box::new(book), key);
        let c = connected();
        Two {
            hub,
            laptop,
            c,
            _dirs: dirs,
        }
    }

    impl Two {
        fn is_connected(&self, said_hello: bool, fits: Option<Update>) {
            let conn = self.c.there.clone();
            let open = Open {
                only_moves: false,
                conn,
                millryte: "1".into(),
                fits,
                said_hello,
            };
            self.hub.0.lock().open.insert("laptop".into(), open);
        }
        fn opens(&self, mac: &str) -> Result<Box<dyn Stream>, NoWay> {
            Others::open(&self.hub.handle(), mac)
        }
        fn away(&self) -> String {
            match self.opens("laptop") {
                Err(NoWay::Away(why)) => why,
                Err(NoWay::NotApproved) => panic!("it is approved"),
                Ok(_) => panic!("it opens"),
            }
        }
        /// Once the joined Mac has said how many it takes.
        fn opened(&self) -> Box<dyn Stream> {
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                match self.opens("laptop") {
                    Ok(s) => return s,
                    Err(e) => assert!(Instant::now() < end, "{e:?}"),
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn said(mut s: Box<dyn Stream>) -> String {
        s.limit(Some(Duration::from_secs(20))).unwrap();
        // It may fail if the other side has refused it already.
        let _ = s.write_all(b"how are you\n").and_then(|()| s.finish());
        let mut all = String::new();
        s.read_to_string(&mut all).unwrap();
        all
    }

    #[test]
    fn the_mac_with_the_records_asks_a_joined_one() {
        let t = two();
        t.is_connected(true, None);
        answer(&t.laptop.0, ("studio", "1"), false, &t.c.here);
        // More than the one that a connection begins with.
        let all: Vec<_> = (0..20).map(|_| t.opened()).collect();
        for s in all {
            assert_eq!(said(s), "how are you\n");
        }
    }

    #[test]
    fn a_mac_that_cannot_be_asked_is_away_at_once() {
        let t = two();
        assert_eq!(t.away(), "Laptop is not connected");
        t.is_connected(false, None);
        assert_eq!(t.away(), "Laptop is not connected");
        t.is_connected(true, Some(Update::Other));
        assert_eq!(t.away(), "Update Millryte on Laptop");
        // It takes no questions, as one that has not come that far. Nothing may be sent then: nobody would read it.
        t.is_connected(true, None);
        assert_eq!(t.away(), words::takes_no_questions("Laptop"));
        t.c.here.close(wire::code(why::DONE), b"");
        t.c.rt.block_on(t.c.there.closed());
        assert_eq!(t.away(), words::just_lost("Laptop"));
        t.hub.0.quits.store(true, SeqCst);
        assert_eq!(t.away(), "Millryte is ending");
    }

    #[test]
    fn only_a_mac_on_the_list_is_asked() {
        let t = two();
        t.is_connected(true, None);
        answer(&t.laptop.0, ("studio", "1"), false, &t.c.here);
        drop(t.opened());
        let hub = t.hub.handle();
        let laptop = Named {
            id: "laptop".into(),
            name: "Laptop".into(),
        };
        assert_eq!(hub.all(), [laptop]);
        assert_eq!(hub.may_sign_off("laptop"), Some(false));
        assert!(matches!(t.opens("other"), Err(NoWay::NotApproved)));
        // The connection of one that was removed can still be there for a moment.
        if let Mode::Known(b, _) = &mut t.hub.0.lock().mode {
            b.macs.clear();
        }
        assert!(matches!(t.opens("laptop"), Err(NoWay::NotApproved)));
        assert_eq!((hub.all(), hub.may_sign_off("laptop")), (vec![], None));
    }

    #[test]
    fn a_joined_mac_that_ends_says_that_nothing_was_done() {
        let t = two();
        t.is_connected(true, None);
        answer(&t.laptop.0, ("studio", "1"), false, &t.c.here);
        let before = t.opened();
        assert_eq!(said(before), "how are you\n");
        t.laptop.0.quits.store(true, SeqCst);
        let v: serde_json::Value = serde_json::from_str(&said(t.opened())).unwrap();
        let why = "Millryte is ending there. Nothing was done.";
        assert_eq!(v["refused"]["text"], why);
    }

    #[test]
    fn an_answer_that_breaks_off_never_looks_whole() {
        let t = two();
        t.is_connected(true, None);
        answer(&t.laptop.0, ("studio", "1"), false, &t.c.here);
        // It waits for the end of the question, so it cannot have answered yet.
        let mut s = t.opened();
        s.write_all(b"how are").unwrap();
        let ended = AtomicBool::new(false);
        thread::scope(|scope| {
            scope.spawn(|| {
                let r = s.read_to_end(&mut vec![]);
                ended.store(true, SeqCst);
                assert!(r.is_err(), "{r:?}");
            });
            thread::sleep(Duration::from_millis(200));
            assert!(!ended.load(SeqCst));
            t.c.here.close(wire::code(why::DONE), b"");
        });
    }

    /// Allele can take most of a minute, and this Mac connects again meanwhile.
    #[test]
    fn the_port_is_free_after_a_break_although_questions_still_run() {
        let dir = tempfile::tempdir().unwrap();
        let over = Over(Holds::default());
        let link = with(dir.path(), Box::new(over.0.clone()));
        let c = connected();
        answer(&link.0, ("studio", "1"), false, &c.there);
        // More than one, for each of them has to be let go of.
        let asked = [(); 3].map(|()| {
            let asks = async {
                let (mut to, from) = c.here.open_bi().await.unwrap();
                to.write_all(b"{}\n").await.unwrap();
                (to, from)
            };
            c.within(asks)
        });
        over.0.has_begun(3);
        c.here.close(wire::code(why::LEFT), b"");
        let port = c.port;
        c.within(c._ends[0].close());
        // Nothing but the answers can have the port now.
        drop((asked, c));
        until("the port is still taken", || {
            UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok()
        });
        assert_eq!(link.0.sending.load(SeqCst), 3, "an answer has ended");
    }

    /// `quinn` still gives out what came before the end. A notice from there would be typed, and nobody would hear of it.
    #[test]
    fn a_question_from_before_the_end_is_not_answered_after_it() {
        for ended in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let over = Over(Holds::default());
            let link = with(dir.path(), Box::new(over.0.clone()));
            let c = connected();
            let (mut to, _from) = c.within(c.here.open_bi()).unwrap();
            c.within(to.write_all(b"{}\n")).unwrap();
            thread::sleep(Duration::from_millis(300));
            if ended {
                c.there.close(wire::code(why::REMOVED), b"");
            }
            answer(&link.0, ("studio", "1"), false, &c.there);
            if ended {
                thread::sleep(Duration::from_millis(500));
                assert_eq!(over.0.begun.load(SeqCst), 0);
            } else {
                over.0.has_begun(1);
            }
        }
    }
}
