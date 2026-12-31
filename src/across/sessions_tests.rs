//! Two or three Macs in folders of their own, each with a stand-in for Allele, and a socket in place of the link.

use super::super::allele::tests::{
    entry, knows, lists, no, paired, prompted, Hangs, Place, Says, Stand, SOON,
};
use super::*;
use std::collections::BTreeMap;
use std::sync::Mutex;

const QUICK: Pace = Pace {
    look: Duration::from_millis(1500),
    notice: Duration::from_secs(10),
};

/// How a joined Mac is reached.
enum Reached {
    Here(Arc<Allele>),
    Away,
    /// Takes the question and says this, or nothing.
    Odd(&'static str),
    /// Says this and ends, before it has read anything.
    Refuses(&'static str),
    /// Never answers.
    Silent,
}

#[derive(Default)]
struct Macs {
    all: Mutex<BTreeMap<String, (Reached, Option<bool>)>>,
    /// Those that hang, so that they stay open.
    open: Mutex<Vec<UnixStream>>,
}

impl Macs {
    fn set(&self, mac: &str, how: Reached, sign_off: bool) {
        let new = (how, Some(sign_off));
        self.all.lock().unwrap().insert(mac.into(), new);
    }
    fn remove(&self, mac: &str) {
        self.all.lock().unwrap().remove(mac);
    }
}

impl Others for Macs {
    fn all(&self) -> Vec<Named> {
        self.all
            .lock()
            .unwrap()
            .keys()
            .map(|id| named(id))
            .collect()
    }
    fn open(&self, mac: &str) -> std::result::Result<Box<dyn Stream>, NoWay> {
        let all = self.all.lock().unwrap();
        let (how, _) = all.get(mac).ok_or(NoWay::NotApproved)?;
        let (ours, theirs) = UnixStream::pair().unwrap();
        match how {
            Reached::Away => return Err(NoWay::Away(format!("{mac} is not connected"))),
            Reached::Here(a) => {
                let a = a.clone();
                std::thread::spawn(move || answer(&a, Box::new(Socket(theirs))));
            }
            Reached::Odd(says) => {
                let says = *says;
                std::thread::spawn(move || {
                    let mut from = BufReader::new(Socket(&theirs));
                    let _ = from.read_until(b'\n', &mut vec![]);
                    let _ = (&theirs).write_all(says.as_bytes());
                });
            }
            Reached::Refuses(says) => (&theirs).write_all(says.as_bytes()).unwrap(),
            Reached::Silent => self.open.lock().unwrap().push(theirs),
        }
        Ok(Box::new(Socket(ours)))
    }
    fn may_sign_off(&self, mac: &str) -> Option<bool> {
        self.all.lock().unwrap().get(mac)?.1
    }
}

fn named(id: &str) -> Named {
    Named {
        id: id.into(),
        name: format!("Mac {id}"),
    }
}

/// The Mac with the records, "hub".
struct Hub {
    // Before its folder, which has the socket that ends it.
    allele: Stand,
    place: Place,
    macs: Arc<Macs>,
    sessions: Arc<Sessions>,
    has_records: Arc<AtomicBool>,
}

fn hub() -> Hub {
    let place = Place::new();
    let allele = Stand::new(&place.sock(), lists(vec![entry("h1", "idle")], vec![]));
    let macs = Arc::new(Macs::default());
    let has_records = Arc::new(AtomicBool::new(true));
    let has = has_records.clone();
    let me = move || match has.load(SeqCst) {
        true => Ok(named("hub")),
        false => Err("The records are on another Mac now".to_owned()),
    };
    let here = Arc::new(place.allele(SOON));
    let sessions = Sessions::new(Box::new(me), here, macs.clone(), QUICK);
    Hub {
        allele,
        place,
        macs,
        sessions: Arc::new(sessions),
        has_records,
    }
}

impl Hub {
    fn asks(&self, ask: Value) -> Value {
        self.sessions
            .answer(ask.to_string().as_bytes(), &mut || false)
    }
    fn gives(&self, mac: &str, notice: &str) -> Value {
        self.asks(
            json!({ "op": "sessions_prompt", "mac": mac, "session_id": "s1", "notice": notice,
            "prompt": "[From the Floor] hello" }),
        )
    }
}

/// A joined Mac with one session, `s1`.
fn laptop(h: &Hub) -> (Place, Stand) {
    let place = Place::new();
    let stand = Stand::new(&place.sock(), lists(vec![entry("s1", "idle")], vec![]));
    let allele = Arc::new(place.allele(SOON));
    h.macs.set("laptop", Reached::Here(allele), false);
    (place, stand)
}

fn code(v: &Value) -> &str {
    v["code"].as_str().unwrap_or("none")
}

fn reached(v: &Value) -> Vec<(String, bool)> {
    let all = v["macs"].as_array().unwrap().iter();
    all.map(|m| (m["id"].as_str().unwrap().into(), m["reached"] == true))
        .collect()
}

fn is(all: &[(&str, bool)]) -> Vec<(String, bool)> {
    all.iter().map(|(id, r)| (id.to_string(), *r)).collect()
}

#[test]
fn the_list_has_the_sessions_of_all_macs_each_with_its_mac() {
    let h = hub();
    // Also with no other Mac: the tools use the socket as soon as this one has the records.
    let alone = h.asks(json!({ "op": "sessions_list" }));
    assert_eq!(reached(&alone), is(&[("hub", true)]));
    let (_place, stand) = laptop(&h);
    let mut lies = entry("s1", "idle");
    lies["mac"] = json!("hub");
    stand.now(lists(vec![lies], vec![]));
    let v = h.asks(json!({ "op": "sessions_list" }));
    assert_eq!(v["result"], "sessions");
    let want = json!([{ "id": "hub", "name": "Mac hub", "reached": true },
        { "id": "laptop", "name": "Mac laptop", "reached": true }]);
    assert_eq!(v["macs"], want);
    let of: Vec<_> = v["sessions"].as_array().unwrap().iter().collect();
    let who = |e: &Value| {
        (
            e["session_id"].clone(),
            e["mac"].clone(),
            e["mac_name"].clone(),
        )
    };
    assert_eq!(who(of[0]), (json!("h1"), json!("hub"), json!("Mac hub")));
    assert_eq!(
        who(of[1]),
        (json!("s1"), json!("laptop"), json!("Mac laptop"))
    );
    assert_eq!(of[1]["input"], "deliverable_now");
}

/// Each Allele names the sessions of the other Mac, too. The Floor would send each notice to all of them.
#[test]
fn two_macs_whose_alleles_are_paired_give_each_session_once() {
    let h = hub();
    let (_place, stand) = laptop(&h);
    h.allele.now(lists(
        vec![entry("h1", "idle"), paired("s1", "idle")],
        vec![],
    ));
    stand.now(lists(
        vec![entry("s1", "idle"), paired("h1", "idle")],
        vec![],
    ));
    let v = h.asks(json!({ "op": "sessions_list" }));
    let all = v["sessions"].as_array().unwrap().iter();
    let of: Vec<_> = all.map(|e| (&e["session_id"], &e["mac"])).collect();
    let want = [
        (&json!("h1"), &json!("hub")),
        (&json!("s1"), &json!("laptop")),
    ];
    assert_eq!(of, want);
}

#[test]
fn a_mac_that_gives_no_list_is_not_reached_and_costs_the_others_nothing() {
    let h = hub();
    let (_place, stand) = laptop(&h);
    h.macs.set("a-away", Reached::Away, false);
    h.macs.set("b-silent", Reached::Silent, false);
    h.macs.set("c-half", Reached::Odd("{\"sessions\":["), false);
    h.macs.set("d-odd", Reached::Odd("{\"sessions\":7}"), false);
    let refuses = "{\"refused\":{\"code\":\"unavailable\",\"text\":\"Full. Nothing was done.\"}}\n";
    h.macs.set("e-refuses", Reached::Odd(refuses), false);
    let t = Instant::now();
    let v = h.asks(json!({ "op": "sessions_list" }));
    // Review Desk gives up after 3 seconds.
    assert!(
        t.elapsed() < Duration::from_millis(2900),
        "{:?}",
        t.elapsed()
    );
    let away = [
        ("a-away", false),
        ("b-silent", false),
        ("c-half", false),
        ("d-odd", false),
    ];
    let want = [
        &[("hub", true)][..],
        &away,
        &[("e-refuses", false), ("laptop", true)],
    ]
    .concat();
    assert_eq!(reached(&v), is(&want));
    assert_eq!(v["sessions"].as_array().unwrap().len(), 2);
    // An Allele that has ended is not one without sessions, here and there.
    drop(stand);
    drop(h.allele);
    let v = h
        .sessions
        .answer(b"{\"op\":\"sessions_list\"}", &mut || false);
    assert!(reached(&v).iter().all(|(_, r)| !r), "{v}");
    drop(h.place);
}

#[test]
fn a_notice_goes_to_the_allele_of_its_mac_and_is_typed_there_once() {
    let h = hub();
    let (_place, stand) = laptop(&h);
    stand.now(knows(|_| Says(prompted())));
    assert_eq!(h.gives("laptop", "floor:1"), prompted());
    stand.now(knows(|_| Says(no("session_busy"))));
    assert_eq!(h.gives("laptop", "floor:1"), prompted());
    let heard = stand.heard("sessions_prompt");
    assert_eq!(heard.len(), 1);
    // Allele hears its own words only.
    let want =
        json!({ "op": "sessions_prompt", "session_id": "s1", "prompt": "[From the Floor] hello" });
    assert_eq!(heard[0], want);
    assert_eq!(h.allele.heard("sessions_prompt").len(), 0);
    // Its own answer, unchanged.
    assert_eq!(h.gives("laptop", "floor:2"), no("session_busy"));
    // For a session of this Mac.
    h.allele.now(knows(|_| Says(prompted())));
    assert_eq!(h.gives("hub", "floor:3"), prompted());
    assert_eq!(h.allele.heard("sessions_prompt").len(), 1);
}

/// After the records have moved, the same notice comes from another Mac.
#[test]
fn a_notice_that_another_mac_with_the_records_has_sent_is_known() {
    let (old, new) = (hub(), hub());
    let (place, stand) = laptop(&old);
    stand.now(knows(|_| Says(prompted())));
    assert_eq!(old.gives("laptop", "floor:1"), prompted());
    let same = Arc::new(place.allele(SOON));
    new.macs.set("laptop", Reached::Here(same), false);
    assert_eq!(new.gives("laptop", "floor:1"), prompted());
    assert_eq!(stand.heard("sessions_prompt").len(), 1);
}

#[test]
fn what_the_way_says_about_a_notice() {
    let h = hub();
    assert_eq!(code(&h.gives("laptop", "floor:1")), "not_approved");
    h.macs.set("laptop", Reached::Away, false);
    let t = Instant::now();
    let v = h.gives("laptop", "floor:1");
    assert_eq!(v, error("cannot_reach", "laptop is not connected"));
    assert!(t.elapsed() < Duration::from_secs(1), "at once");
    for lost in ["", "{\"result\":\"prom", "[]\n"] {
        h.macs.set("laptop", Reached::Odd(lost), false);
        assert_eq!(code(&h.gives("laptop", "floor:1")), "not_known", "{lost:?}");
        let state = json!({ "op": "sessions_status", "mac": "laptop", "session_id": "s1" });
        assert_eq!(code(&h.asks(state)), "cannot_reach", "{lost:?}");
    }
    let refuses = "{\"refused\":{\"code\":\"unavailable\",\"text\":\"Full. Nothing was done.\"}}\n";
    h.macs.set("laptop", Reached::Odd(refuses), false);
    let v = h.gives("laptop", "floor:1");
    assert_eq!(v, error("cannot_reach", "Full. Nothing was done."));
}

#[test]
fn a_notice_without_an_answer_ends_in_time_and_is_asked_about_again() {
    let mut all = vec![];
    // On a busy disk the shortest time can be over before the notice has arrived. Each limit is below the time of `QUICK`.
    for millis in [500, 2000, 4000] {
        let notice = Duration::from_millis(millis);
        let mut h = hub();
        Arc::get_mut(&mut h.sessions).unwrap().pace = Pace { notice, ..QUICK };
        let (_place, stand) = laptop(&h);
        stand.now(knows(|_| Hangs));
        let t = Instant::now();
        assert_eq!(code(&h.gives("laptop", "floor:1")), "not_known");
        let (took, heard) = (t.elapsed(), stand.heard("sessions_prompt").len());
        assert!(heard < 2, "it was given {heard} times");
        if took < notice + Duration::from_secs(4) && heard == 1 {
            return;
        }
        all.push((notice, took, heard));
    }
    panic!("the time, how long it took, how often it was heard: {all:?}");
}

/// Review Desk asks again for ever after `bad_request`.
#[test]
fn a_notice_in_the_agreed_form_never_gets_bad_request() {
    let h = hub();
    let (_place, stand) = laptop(&h);
    stand.now(knows(|_| Says(prompted())));
    h.allele.now(knows(|_| Says(prompted())));
    // As the two tools make them, the longest id, and the longest text in the characters that take most room on the way.
    let ids = [
        "floor:1684:9f2c1a7b:00f1e2d3c4b5a697".to_owned(),
        "review-desk:7:12:1:0a1b2c3d".to_owned(),
        format!("floor:{}", "x".repeat(194)),
    ];
    let long = format!("[From the Floor]\n\t{}", "\u{1f600}\"\\".repeat(1327));
    assert!((3995..=4000).contains(&long.chars().count()));
    for mac in ["hub", "laptop"] {
        for id in &ids {
            let ask = json!({ "op": "sessions_prompt", "session_id": "s1", "mac": mac, "notice": id, "prompt": long });
            assert_eq!(h.asks(ask), prompted(), "{mac} {id}");
        }
    }
    for heard in [&stand, &h.allele] {
        let all = heard.heard("sessions_prompt");
        assert_eq!(all.len(), ids.len());
        assert!(all.iter().all(|v| v["prompt"] == long));
    }
}

#[test]
fn a_yes_counts_only_from_a_mac_that_may_sign_off_when_it_comes() {
    let h = hub();
    let (place, stand) = laptop(&h);
    let yes = json!({ "result": "verified" });
    let says = |stand: &Stand, v: &Value| {
        let v = v.clone();
        stand.now(move |_| Says(v.clone()));
    };
    let asks = |mac: &str| {
        h.asks(json!({ "op": "prompts_verify", "mac": mac, "session_id": "s1", "text": "yes" }))
    };
    says(&stand, &yes);
    says(&h.allele, &yes);
    assert_eq!(asks("hub"), yes);
    assert_eq!(code(&asks("laptop")), "permission_denied");
    let allele = Arc::new(place.allele(SOON));
    h.macs.set("laptop", Reached::Here(allele.clone()), true);
    assert_eq!(asks("laptop"), yes);
    // An answer that is no yes stays as it is.
    says(&stand, &no("bad_request"));
    assert_eq!(asks("laptop"), no("bad_request"));
    // The user takes the right away, or removes the Mac, while its Allele looks.
    for removes in [false, true] {
        h.macs.set("laptop", Reached::Here(allele.clone()), true);
        let (macs, yes, again) = (h.macs.clone(), yes.clone(), allele.clone());
        stand.now(move |_| {
            match removes {
                true => macs.remove("laptop"),
                false => macs.set("laptop", Reached::Here(again.clone()), false),
            }
            Says(yes.clone())
        });
        let want = ["permission_denied", "not_approved"][usize::from(removes)];
        assert_eq!(code(&asks("laptop")), want);
    }
}

#[test]
fn nothing_else_is_passed_on() {
    let h = hub();
    let (_place, stand) = laptop(&h);
    for op in [
        "sessions_create",
        "sessions_discard",
        "sessions_interrupt",
        "projects_list",
        "subscribe",
        "",
    ] {
        let ask = json!({ "op": op, "mac": "laptop", "session_id": "s1" });
        assert_eq!(code(&h.asks(ask.clone())), "capability_not_granted", "{op}");
        // Nor by a Mac with the records that would send it.
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        ours.write_all(format!("{}\n", json!({ "sessions": ask })).as_bytes())
            .unwrap();
        let all = h.macs.all.lock().unwrap();
        let Reached::Here(a) = &all["laptop"].0 else {
            unreachable!()
        };
        answer(a, Box::new(Socket(theirs)));
        let mut said = String::new();
        ours.read_to_string(&mut said).unwrap();
        assert_eq!(
            code(&serde_json::from_str(&said).unwrap()),
            "capability_not_granted"
        );
    }
    let heard = [
        "sessions_create",
        "sessions_discard",
        "sessions_interrupt",
        "projects_list",
        "subscribe",
    ];
    assert!(heard.iter().all(|op| stand.heard(op).is_empty()));
}

#[test]
fn a_mac_that_has_not_the_records_any_more_passes_nothing_on() {
    let h = hub();
    let (_place, stand) = laptop(&h);
    h.has_records.store(false, SeqCst);
    assert_eq!(code(&h.gives("laptop", "floor:1")), "cannot_reach");
    assert_eq!(
        code(&h.asks(json!({ "op": "sessions_list" }))),
        "cannot_reach"
    );
    assert_eq!(stand.heard("sessions_prompt").len(), 0);
}

/// As the tools ask: the Floor with a hello, and Review Desk without one for all but a notice.
#[test]
fn the_socket_is_there_as_long_as_it_is_served_and_only_for_this_user() {
    let h = hub();
    let home = h.place.0.path().to_owned();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    // One from an app that was killed.
    drop(UnixListener::bind(file(&home)).unwrap());
    for _ in 0..2 {
        let serving = serve(&home, h.sessions.clone()).unwrap();
        assert_eq!(mode(&file(&home)), 0o600);
        let c = UnixStream::connect(file(&home)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut from = BufReader::new(Socket(&c));
        let mut asks = |v: Value| -> Value {
            (&c).write_all(format!("{v}\n").as_bytes()).unwrap();
            let mut line = String::new();
            from.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        };
        let state = json!({ "op": "sessions_status", "mac": "hub", "session_id": "h1" });
        assert_eq!(asks(state)["session"]["state"], "idle");
        let hello =
            asks(json!({ "op": "hello", "contract": "allele.ext/1", "capabilities": ["prompt"] }));
        assert_eq!(hello["result"], "hello");
        assert_eq!(hello["granted"], json!(["observe", "prompt"]));
        assert_eq!(hello["prompt_guards"], json!(["unsent_text"]));
        assert_eq!(asks(json!({ "op": "sessions_list" }))["result"], "sessions");
        let other = asks(json!({ "op": "hello", "contract": "allele.ext/2" }));
        assert_eq!(code(&other), "unsupported_contract");
        // It can go and come back, as when a move of the records is called off.
        drop(serving);
        assert!(!file(&home).exists());
        assert!(UnixStream::connect(file(&home)).is_err());
    }
}

/// Nobody has read the notice, so it is sent again later. Taken for a break, nobody would know what became of it.
#[test]
fn a_refusal_that_comes_before_the_question_is_heard() {
    let h = hub();
    let says =
        r#"{"refused":{"code":"unavailable","text":"It is ending there. Nothing was done."}}"#;
    h.macs.set("laptop", Reached::Refuses(says), false);
    let v = h.gives("laptop", "floor:1");
    let want = json!([v["code"], v["message"]]);
    assert_eq!(
        want,
        json!(["cannot_reach", "It is ending there. Nothing was done."])
    );
}

/// Its tool, or the Mac with the records, asks again with the same id. Typed now, nobody would hear of it.
#[test]
fn nothing_is_typed_for_one_who_has_left_neither_here_nor_on_a_joined_mac() {
    let h = hub();
    let (place, stand) = laptop(&h);
    for (mac, stand) in [("hub", &h.allele), ("laptop", &stand)] {
        let ask = json!({ "op": "sessions_prompt", "mac": mac, "session_id": "s1", "notice": "floor:1",
            "prompt": "[From the Floor] hello" });
        let (ours, theirs) = UnixStream::pair().unwrap();
        let line = match mac {
            "hub" => ask,
            _ => json!({ "sessions": ask }),
        };
        (&ours).write_all(format!("{line}\n").as_bytes()).unwrap();
        // It leaves while Allele says how the session is.
        let mut ours = Some(ours);
        let mut says = knows(|_| Says(prompted()));
        stand.now(move |v| {
            if v["op"] == "sessions_status" {
                drop(ours.take());
            }
            says(v)
        });
        match mac {
            "hub" => {
                let _ = one(&theirs, &h.sessions);
            }
            _ => answer(&place.allele(SOON), Box::new(Socket(theirs))),
        }
        assert_eq!(stand.heard("sessions_status").len(), 1, "{mac}");
        assert_eq!(stand.heard("sessions_prompt").len(), 0, "{mac}");
        assert_eq!(h.gives(mac, "floor:1"), prompted(), "{mac}");
    }
}

/// A notice takes its time, and nobody waits that long for a state.
#[test]
fn a_notice_has_longer_than_a_state_and_longer_than_allele_there() {
    use super::super::allele::PACE as ALLELE;
    assert_eq!(PACE.look, Duration::from_secs(2));
    assert_eq!(PACE.notice, Duration::from_secs(60));
    // So that the Mac with the session says what is so, and not the link.
    assert!(PACE.notice > ALLELE.hello + ALLELE.notice);
    assert!(PACE.look > ALLELE.look);
    let mut h = hub();
    let look = Duration::from_millis(300);
    Arc::get_mut(&mut h.sessions).unwrap().pace = Pace { look, ..QUICK };
    let (_place, stand) = laptop(&h);
    stand.now(knows(move |_| {
        std::thread::sleep(3 * look);
        Says(prompted())
    }));
    assert_eq!(h.gives("laptop", "floor:1"), prompted());
    h.macs.set("laptop", Reached::Silent, false);
    let t = Instant::now();
    let state = json!({ "op": "sessions_status", "mac": "laptop", "session_id": "s1" });
    assert_eq!(code(&h.asks(state)), "cannot_reach");
    assert!(t.elapsed() < QUICK.notice / 2, "{:?}", t.elapsed());
}
