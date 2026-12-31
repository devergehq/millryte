//! With a stand-in for Allele. The user's own is never asked: each test names a socket in a folder of its own.

use super::*;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

/// What the stand-in does with a line.
pub enum Does {
    Says(Value),
    /// Says this as it is, and ends the connection.
    Cuts(&'static str),
    /// Nothing, until the test is over or a while has passed.
    Hangs,
}

pub use Does::{Cuts, Hangs, Says};

type Script = Box<dyn FnMut(&Value) -> Does + Send>;

struct Inside {
    script: Mutex<Script>,
    heard: Mutex<Vec<Value>>,
    over: AtomicBool,
    ended: AtomicUsize,
}

pub struct Stand {
    at: PathBuf,
    i: Arc<Inside>,
    takes: Option<std::thread::JoinHandle<()>>,
}

pub fn hello() -> Value {
    json!({ "result": "hello", "granted": ["observe", "prompt"], "prompt_guards": ["unsent_text"] })
}

impl Stand {
    /// Says hello as Allele does, and the rest is up to `script`.
    pub fn new(at: &Path, mut script: impl FnMut(&Value) -> Does + Send + 'static) -> Stand {
        Stand::whole(at, move |v| match v["op"] == "hello" {
            true => Says(hello()),
            false => script(v),
        })
    }

    fn whole(at: &Path, script: impl FnMut(&Value) -> Does + Send + 'static) -> Stand {
        let l = UnixListener::bind(at).unwrap();
        let i = Arc::new(Inside {
            script: Mutex::new(Box::new(script)),
            heard: Mutex::default(),
            over: AtomicBool::new(false),
            ended: AtomicUsize::new(0),
        });
        let mine = i.clone();
        let takes = std::thread::spawn(move || {
            for s in l.incoming() {
                if mine.over.load(SeqCst) {
                    return;
                }
                let (s, i) = (s.unwrap(), mine.clone());
                std::thread::spawn(move || {
                    serve(&s, &i);
                    drop(s);
                    i.ended.fetch_add(1, SeqCst);
                });
            }
        });
        Stand {
            at: at.into(),
            i,
            takes: Some(takes),
        }
    }

    pub fn now(&self, mut script: impl FnMut(&Value) -> Does + Send + 'static) {
        *self.i.script.lock().unwrap() = Box::new(move |v| match v["op"] == "hello" {
            true => Says(hello()),
            false => script(v),
        });
    }

    pub fn heard(&self, op: &str) -> Vec<Value> {
        let all = self.i.heard.lock().unwrap();
        all.iter().filter(|v| v["op"] == op).cloned().collect()
    }

    pub fn until(&self, what: &str, f: impl Fn() -> bool) {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// As when Allele ends: nobody listens any more, and its socket is still there or not.
impl Drop for Stand {
    fn drop(&mut self) {
        self.i.over.store(true, SeqCst);
        let woken = UnixStream::connect(&self.at);
        if let Some(t) = self.takes.take() {
            let end = Instant::now() + Duration::from_secs(20);
            while woken.is_ok() && !t.is_finished() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(1));
            }
            // Its thread hears of the end only over the socket.
            let ended = t.is_finished();
            if !std::thread::panicking() {
                assert!(ended, "the stand-in does not end: is its folder gone?");
            }
        }
        let _ = std::fs::remove_file(&self.at);
    }
}

fn serve(s: &UnixStream, i: &Inside) {
    for line in BufReader::new(Socket(s)).lines() {
        let Ok(line) = line else { return };
        let v: Value = serde_json::from_str(&line).unwrap();
        i.heard.lock().unwrap().push(v.clone());
        // Without the lock while it is hanging: the others are answered meanwhile.
        let does = (i.script.lock().unwrap())(&v);
        let mut to: &UnixStream = s;
        match does {
            Says(v) => {
                if to.write_all(format!("{v}\n").as_bytes()).is_err() {
                    return;
                }
            }
            Cuts(what) => {
                let _ = to.write_all(what.as_bytes());
                return;
            }
            Hangs => {
                let t = Instant::now();
                while !i.over.load(SeqCst) && t.elapsed() < Duration::from_secs(20) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                return;
            }
        }
    }
}

pub const SOON: Pace = Pace {
    look: Duration::from_millis(1500),
    hello: Duration::from_millis(1500),
    notice: Duration::from_secs(20),
};

pub struct Place(pub tempfile::TempDir);

impl Place {
    pub fn new() -> Place {
        Place(tempfile::tempdir().unwrap())
    }
    pub fn sock(&self) -> PathBuf {
        self.0.path().join("a.sock")
    }
    pub fn allele(&self, pace: Pace) -> Allele {
        let known = Notices::open(self.0.path()).unwrap();
        Allele::new(Some(self.sock()), known, pace)
    }
}

fn give(a: &Allele, notice: &str) -> Value {
    a.prompt(notice, "s1", "[From the Floor] hello", &mut || false)
}

pub fn prompted() -> Value {
    json!({ "result": "prompted", "session": { "session_id": "s1", "now_state": "running" } })
}

pub fn no(code: &str) -> Value {
    error(code, "as planned")
}

pub fn entry(id: &str, state: &str) -> Value {
    let input = match state {
        "suspended" | "archived" | "done" => "no_process",
        _ => "deliverable_now",
    };
    json!({ "session_id": id, "name": id, "project": "bakery", "state": state, "input": input,
        "turn": 3, "state_age_secs": 42, "reply_to": "uds:/x", "started_at": 1 })
}

fn sessions(all: &[Value]) -> Value {
    json!({ "result": "sessions", "sessions": all })
}

fn states(list: &[Value]) -> Vec<(String, String)> {
    let word = |v: &Value| v.as_str().unwrap_or("?").to_owned();
    let mut all: Vec<_> = list
        .iter()
        .map(|e| (word(&e["session_id"]), word(&e["state"])))
        .collect();
    all.sort();
    all
}

fn is(all: &[(&str, &str)]) -> Vec<(String, String)> {
    all.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

/// Allele with the workspaces open: it knows every session, and `then` says what comes of a notice.
pub fn knows(mut then: impl FnMut(&Value) -> Does + Send) -> impl FnMut(&Value) -> Does + Send {
    move |v| match v["op"] == "sessions_status" {
        true => {
            let id = v["session_id"].as_str().unwrap();
            Says(json!({ "result": "status", "session": entry(id, "idle") }))
        }
        false => then(v),
    }
}

#[test]
fn a_notice_that_was_typed_is_never_typed_again() {
    let p = Place::new();
    let stand = Stand::new(&p.sock(), knows(|_| Says(prompted())));
    let a = p.allele(SOON);
    assert_eq!(give(&a, "floor:1"), prompted());
    let heard = stand.heard("sessions_prompt");
    assert_eq!(heard.len(), 1);
    assert_eq!(heard[0]["session_id"], "s1");
    assert_eq!(heard[0]["prompt"], "[From the Floor] hello");
    // Whatever the session is called or does by now, and also when Allele is gone.
    stand.now(knows(|_| Says(no("session_busy"))));
    assert_eq!(give(&a, "floor:1"), prompted());
    let other = a.prompt("floor:1", "s1-longer", "hello", &mut || false);
    assert_eq!(other, prompted());
    assert_eq!(stand.heard("sessions_prompt").len(), 1);
    drop(stand);
    drop(a);
    assert_eq!(give(&p.allele(SOON), "floor:1"), prompted());
}

fn may_be_tried_again_after(code: &'static str) {
    let p = Place::new();
    let stand = Stand::new(&p.sock(), knows(move |_| Says(no(code))));
    let a = p.allele(SOON);
    let said = give(&a, "floor:1");
    match code {
        // Allele knew it a moment ago, so its workspace was closed in between.
        "session_not_found" => assert_eq!(self::code(&said), "session_not_live"),
        _ => assert_eq!(said, no(code), "it is passed on as it is"),
    }
    stand.now(knows(|_| Says(prompted())));
    // Also after a restart: the store has to say that nothing was typed.
    drop(a);
    assert_eq!(give(&p.allele(SOON), "floor:1"), prompted());
    assert_eq!(stand.heard("sessions_prompt").len(), 2);
}

macro_rules! nothing_was_typed {
    ($($code:ident)*) => {
        mod nothing_was_typed_after {
            $(#[test]
            fn $code() {
                super::may_be_tried_again_after(stringify!($code));
            })*
        }

        #[test]
        fn each_code_that_says_so_has_its_test() {
            assert_eq!(NOT_TYPED, [$(stringify!($code)),*]);
        }
    };
}

nothing_was_typed!(bad_request capability_not_granted session_not_found session_busy session_awaiting_person session_not_live);

#[test]
fn whatever_else_allele_says_the_notice_may_have_been_typed() {
    let what: [fn() -> Does; 8] = [
        || Says(no("prompt_delivery_unconfirmed")),
        || Says(no("internal")),
        || Says(no("a_code_from_tomorrow")),
        || Says(json!({ "result": "something else" })),
        || Cuts(""),
        || Cuts("{\"result\":\"prom"),
        // Whole, but for its end.
        || Cuts("{\"result\":\"error\",\"code\":\"session_busy\"}"),
        || Cuts("[1]\n"),
    ];
    for (n, does) in what.into_iter().enumerate() {
        let p = Place::new();
        let stand = Stand::new(&p.sock(), knows(move |_| does()));
        let a = p.allele(SOON);
        let first = give(&a, "floor:1");
        assert_eq!(code(&first), "prompt_delivery_unconfirmed", "{n}: {first}");
        stand.now(knows(|_| Says(prompted())));
        assert_eq!(give(&a, "floor:1"), first, "{n}");
        assert_eq!(stand.heard("sessions_prompt").len(), 1, "{n}");
    }
}

/// As after a kill between the two: the id is there, and no answer.
#[test]
fn a_notice_that_was_with_allele_when_millryte_ended_is_not_typed_again() {
    let p = Place::new();
    let stand = Stand::new(&p.sock(), knows(|_| Says(prompted())));
    Notices::open(p.0.path()).unwrap().note("floor:1").unwrap();
    let a = p.allele(SOON);
    assert_eq!(code(&give(&a, "floor:1")), "prompt_delivery_unconfirmed");
    assert_eq!(give(&a, "floor:2"), prompted());
    assert_eq!(stand.heard("sessions_prompt").len(), 1);
}

/// Both ask for one notice, the second while the first is with Allele.
fn both(stand: &Stand, a: &Allele, then: impl Fn()) -> [Value; 2] {
    std::thread::scope(|s| {
        let first = s.spawn(|| give(a, "floor:1"));
        stand.until("Allele was not asked", || {
            !stand.heard("sessions_prompt").is_empty()
        });
        let second = s.spawn(|| give(a, "floor:1"));
        std::thread::sleep(Duration::from_millis(200));
        assert!(!second.is_finished(), "it has to wait for the first");
        then();
        [first.join().unwrap(), second.join().unwrap()]
    })
}

#[test]
fn the_same_notice_twice_at_once_is_typed_once_and_both_hear_what_came_of_it() {
    for answer in [prompted(), no("session_busy")] {
        let p = Place::new();
        let go = Arc::new(AtomicBool::new(false));
        let (now, says) = (go.clone(), answer.clone());
        let stand = Stand::new(
            &p.sock(),
            knows(move |_| {
                let t = Instant::now();
                while !now.load(SeqCst) && t.elapsed() < Duration::from_secs(10) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Says(says.clone())
            }),
        );
        let a = p.allele(SOON);
        let heard = both(&stand, &a, || go.store(true, SeqCst));
        assert_eq!(heard, [answer.clone(), answer]);
        assert_eq!(stand.heard("sessions_prompt").len(), 1);
    }
}

#[test]
fn the_second_ends_with_the_first_also_when_allele_never_answers() {
    // The other Mac waits 60 seconds.
    assert!(PACE.hello + PACE.notice < Duration::from_secs(58));
    let p = Place::new();
    let stand = Stand::new(&p.sock(), knows(|_| Hangs));
    let a = p.allele(Pace {
        notice: Duration::from_secs(2),
        ..SOON
    });
    let t = Instant::now();
    for v in both(&stand, &a, || ()) {
        assert_eq!(code(&v), "prompt_delivery_unconfirmed");
    }
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    assert_eq!(stand.heard("sessions_prompt").len(), 1);
}

#[test]
fn an_allele_that_cannot_take_notices_gets_none() {
    let hellos = [
        json!({ "result": "hello", "granted": ["observe", "prompt"], "prompt_guards": [] }),
        json!({ "result": "hello", "granted": ["observe", "prompt"] }),
        json!({ "result": "hello", "granted": ["prompt"], "prompt_guards": ["unsent_text"] }),
        json!({ "result": "hello", "granted": ["observe"], "prompt_guards": ["unsent_text"] }),
        no("bad_request"),
        no("unsupported_contract"),
        no("internal"),
    ];
    for h in hellos {
        let p = Place::new();
        let says = h.clone();
        let mut then = knows(|_| Says(prompted()));
        let stand = Stand::whole(&p.sock(), move |v| match v["op"] == "hello" {
            true => Says(says.clone()),
            false => then(v),
        });
        let a = p.allele(SOON);
        assert_eq!(code(&give(&a, "floor:1")), "cannot_reach", "{h}");
        assert_eq!(stand.heard("sessions_prompt").len(), 0, "{h}");
        drop(stand);
        // Once it is updated, or ready, the same notice gets there.
        let _stand = Stand::new(&p.sock(), knows(|_| Says(prompted())));
        assert_eq!(give(&a, "floor:1"), prompted(), "{h}");
    }
}

#[test]
fn without_allele_a_notice_waits_and_no_session_counts_as_ended() {
    let p = Place::new();
    let a = p.allele(Pace {
        look: Duration::from_millis(300),
        hello: Duration::from_millis(300),
        ..SOON
    });
    let away = |how: &str| {
        assert_eq!(code(&give(&a, "floor:1")), "cannot_reach", "{how}");
        assert_eq!(code(&a.list().unwrap_err()), "cannot_reach", "{how}");
        assert_eq!(code(&a.status("s1")), "cannot_reach", "{how}");
        assert_eq!(code(&a.verify(&Map::new())), "cannot_reach", "{how}");
    };
    away("it does not run");
    // Its socket stays behind when it is killed.
    drop(UnixListener::bind(p.sock()).unwrap());
    away("it was killed");
    std::fs::remove_file(p.sock()).unwrap();
    let silent = Stand::whole(&p.sock(), |_| Hangs);
    away("it does not answer");
    drop(silent);
    let half = Stand::whole(&p.sock(), |_| Cuts("{"));
    away("it ends at once");
    drop(half);
    let none = Allele::new(None, Notices::open(p.0.path()).unwrap(), SOON);
    assert_eq!(code(&give(&none, "floor:1")), "cannot_reach");
    let _stand = Stand::new(&p.sock(), knows(|_| Says(prompted())));
    assert_eq!(give(&a, "floor:1"), prompted());
}

#[test]
fn an_answer_that_is_no_list_says_nothing_about_the_sessions() {
    let p = Place::new();
    let stand = Stand::new(&p.sock(), |_| Says(no("internal")));
    let a = p.allele(SOON);
    assert_eq!(code(&a.list().unwrap_err()), "cannot_reach");
    stand.now(|_| Says(json!({ "result": "sessions" })));
    assert_eq!(code(&a.list().unwrap_err()), "cannot_reach");
    // But an Allele that really has none says that.
    stand.now(|_| Says(sessions(&[])));
    assert_eq!(a.list(), Ok(vec![]));
}

/// Allele ends between its hello and the notice, and that is certain: not a byte could be sent.
#[test]
fn a_notice_that_could_not_be_sent_may_be_tried_again() {
    let p = Place::new();
    // It says how the session is, and that is its last word.
    let stand = Stand::new(&p.sock(), |_| {
        Cuts("{\"result\":\"status\",\"session\":{\"session_id\":\"s1\",\"state\":\"idle\"}}\n")
    });
    let a = p.allele(SOON);
    let mut ended = || {
        stand.until("it goes on", || stand.i.ended.load(SeqCst) == 1);
        false
    };
    let v = a.prompt("floor:1", "s1", "hello", &mut ended);
    assert_eq!(code(&v), "cannot_reach", "{v}");
    stand.now(knows(|_| Says(prompted())));
    assert_eq!(give(&a, "floor:1"), prompted());
}

#[test]
fn nothing_is_typed_for_one_who_has_given_up() {
    let p = Place::new();
    let stand = Stand::new(&p.sock(), knows(|_| Says(prompted())));
    let a = p.allele(SOON);
    let v = a.prompt("floor:1", "s1", "hello", &mut || true);
    assert_eq!(code(&v), "not_known");
    assert_eq!(stand.heard("sessions_prompt").len(), 0);
    assert_eq!(give(&a, "floor:1"), prompted());
}

#[test]
fn an_id_is_up_to_200_plain_characters() {
    let p = Place::new();
    let stand = Stand::new(&p.sock(), knows(|_| Says(prompted())));
    let a = p.allele(SOON);
    for bad in ["", "a b", "a\nb", "é", &"x".repeat(201)] {
        assert_eq!(code(&give(&a, bad)), "bad_request", "{bad:?}");
    }
    assert_eq!(stand.heard("sessions_prompt").len(), 0);
    assert_eq!(give(&a, &"x".repeat(200)), prompted());
}

/// Allele with no workspace open. It says hello all the same.
fn no_window(v: &Value) -> Does {
    Says(match v["op"].as_str().unwrap() {
        "sessions_list" => sessions(&[]),
        "sessions_status" => no("session_not_found"),
        _ => no("internal"),
    })
}

#[test]
fn a_notice_while_allele_has_no_window_open_is_typed_once_there_is_one() {
    let p = Place::new();
    let stand = Stand::new(&p.sock(), lists(vec![entry("s1", "idle")], vec![]));
    let a = p.allele(SOON);
    a.list().unwrap();
    stand.now(no_window);
    assert_eq!(code(&give(&a, "floor:1")), "session_not_live");
    // Nobody ever listed this one.
    let v = a.prompt("floor:2", "s9", "hello", &mut || false);
    assert_eq!(code(&v), "session_not_found");
    assert_eq!(stand.heard("sessions_prompt").len(), 0);
    stand.now(knows(|_| Says(prompted())));
    // Also after a restart: nothing was written down.
    drop(a);
    let a = p.allele(SOON);
    assert_eq!(give(&a, "floor:1"), prompted());
    assert_eq!(give(&a, "floor:2"), prompted());
}

/// Review Desk asks for the state, and for a list only when the session is not found. With the notices of the Floor off, nobody else does.
#[test]
fn a_session_that_was_only_asked_about_is_remembered_too() {
    let p = Place::new();
    let mut odd = entry("s1", "idle");
    odd.as_object_mut().unwrap().remove("project");
    let stand = Stand::new(&p.sock(), lists(vec![entry("s1", "idle")], vec![]));
    let a = p.allele(SOON);
    assert_eq!(a.status("s1")["session"], entry("s1", "idle"));
    // One odd answer does not take its project away.
    stand.now(lists(vec![odd.clone()], vec![]));
    assert_eq!(a.status("s1")["session"], odd);
    assert_eq!(stand.heard("sessions_list").len(), 0);
    stand.now(no_window);
    drop(a);
    let a = p.allele(SOON);
    let one = a.status("s1");
    assert_eq!(one["session"]["state"], "suspended");
    assert_eq!(one["session"]["project"], "bakery");
    assert_eq!(code(&give(&a, "floor:1")), "session_not_live");
}

#[test]
fn a_notice_is_not_typed_when_allele_does_not_say_how_the_session_is() {
    let what: [fn() -> Does; 5] = [
        || Says(no("internal")),
        || Says(json!({ "result": "status" })),
        || Says(json!({ "result": "status", "session": entry("s2", "idle") })),
        || Cuts(""),
        || Cuts("[1]\n"),
    ];
    for (n, does) in what.into_iter().enumerate() {
        let p = Place::new();
        let stand = Stand::new(&p.sock(), move |v| match v["op"] == "sessions_status" {
            true => does(),
            false => Says(prompted()),
        });
        let a = p.allele(SOON);
        assert_eq!(code(&give(&a, "floor:1")), "cannot_reach", "{n}");
        assert_eq!(stand.heard("sessions_prompt").len(), 0, "{n}");
        stand.now(knows(|_| Says(prompted())));
        assert_eq!(give(&a, "floor:1"), prompted(), "{n}");
    }
}

#[test]
fn nothing_is_typed_while_its_id_cannot_be_written_down() {
    let p = Place::new();
    let stand = Stand::new(&p.sock(), knows(|_| Says(prompted())));
    let a = p.allele(SOON);
    a.known.full(true);
    assert_eq!(code(&give(&a, "floor:1")), "cannot_reach");
    assert_eq!(stand.heard("sessions_prompt").len(), 0);
    a.known.full(false);
    assert_eq!(give(&a, "floor:1"), prompted());
}

/// The store can be written, and what it has of this notice cannot be read.
#[test]
fn nothing_is_typed_while_the_store_does_not_say_whether_it_was() {
    let p = Place::new();
    let stand = Stand::new(&p.sock(), knows(|_| Says(prompted())));
    let a = p.allele(SOON);
    a.known.note("floor:1").unwrap();
    a.known.sql("UPDATE notices SET answer = x'00'");
    assert_eq!(code(&give(&a, "floor:1")), "cannot_reach");
    assert_eq!(stand.heard("sessions_prompt").len(), 0);
    assert_eq!(give(&a, "floor:2"), prompted());
}

#[test]
fn an_allele_that_is_too_old_and_one_that_is_too_new_are_told_apart() {
    let all = [
        ("bad_request", "Allele there is too old"),
        ("unsupported_contract", "Update Millryte on that Mac"),
    ];
    for (says, want) in all {
        let p = Place::new();
        let _stand = Stand::whole(&p.sock(), move |_| Says(no(says)));
        let v = give(&p.allele(SOON), "floor:1");
        assert!(v["message"].as_str().unwrap().contains(want), "{v}");
    }
}

/// Lists `all`, and knows these besides, as Allele knows the archived ones.
pub fn lists(all: Vec<Value>, besides: Vec<Value>) -> impl FnMut(&Value) -> Does + Send {
    move |v| {
        let known = || all.iter().chain(&besides);
        let one = |id: &Value| known().find(|e| e["session_id"] == *id).cloned();
        Says(match v["op"].as_str().unwrap() {
            "sessions_list" => sessions(&all),
            "sessions_status" => match one(&v["session_id"]) {
                Some(e) => json!({ "result": "status", "session": e }),
                None => no("session_not_found"),
            },
            _ => no("session_not_found"),
        })
    }
}

#[test]
fn a_session_whose_workspace_is_closed_is_suspended_until_allele_says_that_it_has_ended() {
    let p = Place::new();
    let (s1, s2) = (entry("s1", "idle"), entry("s2", "running"));
    let stand = Stand::new(&p.sock(), lists(vec![s1.clone(), s2.clone()], vec![]));
    let a = p.allele(SOON);
    // As Allele gave them.
    assert_eq!(a.list(), Ok(vec![s1.clone(), s2.clone()]));
    stand.now(lists(vec![s2.clone()], vec![]));
    let both = is(&[("s1", "suspended"), ("s2", "running")]);
    drop(a);
    // On the disk, so that also a new start knows it.
    let a = p.allele(SOON);
    let list = a.list().unwrap();
    assert_eq!(states(&list), both);
    let e = list.iter().find(|e| e["session_id"] == "s1").unwrap();
    assert_eq!(
        (&e["project"], &e["input"]),
        (&json!("bakery"), &json!("no_process"))
    );
    assert_eq!(e["reply_to"], Value::Null);
    let one = a.status("s1");
    assert_eq!((&one["result"], &one["session"]), (&json!("status"), e));
    assert_eq!(code(&give(&a, "floor:1")), "session_not_live");
    // Nobody ever listed this one.
    assert_eq!(code(&a.status("s9")), "session_not_found");
    let v = a.prompt("floor:2", "s9", "hello", &mut || false);
    assert_eq!(code(&v), "session_not_found");
    // Allele with no window open lists none at all.
    stand.now(lists(vec![], vec![]));
    let none = is(&[("s1", "suspended"), ("s2", "suspended")]);
    assert_eq!(states(&a.list().unwrap()), none);
    // Its workspace is open again.
    stand.now(lists(vec![s1.clone(), s2.clone()], vec![]));
    assert_eq!(a.list(), Ok(vec![s1, s2.clone()]));
    // Now it was discarded, and it leaves the list at once.
    stand.now(lists(vec![s2.clone()], vec![entry("s1", "archived")]));
    assert_eq!(a.list(), Ok(vec![s2.clone()]));
    stand.now(lists(vec![s2.clone()], vec![]));
    assert_eq!(p.allele(SOON).list(), Ok(vec![s2]));
}

#[test]
fn a_session_that_allele_calls_done_or_archived_is_not_remembered() {
    for state in ["done", "archived"] {
        let p = Place::new();
        let stand = Stand::new(&p.sock(), lists(vec![entry("s1", "idle")], vec![]));
        let a = p.allele(SOON);
        a.list().unwrap();
        stand.now(lists(vec![entry("s1", state)], vec![]));
        assert_eq!(states(&a.list().unwrap()), is(&[("s1", state)]));
        stand.now(lists(vec![], vec![]));
        assert_eq!(a.list(), Ok(vec![]), "{state}");
        // The same when only its state was asked for.
        stand.now(lists(vec![entry("s2", "idle")], vec![]));
        a.list().unwrap();
        stand.now(lists(vec![], vec![entry("s2", state)]));
        assert_eq!(a.status("s2")["session"]["state"], state);
        stand.now(lists(vec![], vec![]));
        assert_eq!(a.list(), Ok(vec![]), "{state}");
    }
}

/// The Floor takes a session that is not in the list for ended, and passes over an entry without a project.
#[test]
fn an_odd_entry_costs_neither_its_own_session_nor_the_others_their_notices() {
    let p = Place::new();
    let all = vec![
        entry("s1", "idle"),
        entry("s2", "idle"),
        entry("s3", "idle"),
    ];
    let stand = Stand::new(&p.sock(), lists(all, vec![]));
    let a = p.allele(SOON);
    a.list().unwrap();
    let without = |id: &str, what: &str| {
        let mut e = entry(id, "idle");
        e.as_object_mut().unwrap().remove(what);
        e
    };
    let odd = vec![
        without("s1", "project"),
        without("s2", "session_id"),
        entry("s3", "idle"),
        without("s4", "project"),
        json!("no entry"),
    ];
    stand.now(lists(odd, vec![]));
    let list = a.list().unwrap();
    let want = [
        ("s1", "idle"),
        ("s2", "suspended"),
        ("s3", "idle"),
        ("s4", "idle"),
    ];
    assert_eq!(states(&list), is(&want));
    let of = |id: &str| list.iter().find(|e| e["session_id"] == id).unwrap();
    assert_eq!(*of("s3"), entry("s3", "idle"));
    // Nothing is sent to it before its entry is whole again.
    assert_eq!(
        (&of("s1")["project"], &of("s1")["input"]),
        (&json!("bakery"), &json!("unknown"))
    );
    assert_eq!(
        (&of("s4")["project"], &of("s4")["input"]),
        (&json!(""), &json!("unknown"))
    );
}

#[test]
fn the_list_does_not_wait_for_what_allele_says_about_the_missing_ones() {
    let p = Place::new();
    let all = ["s1", "s2", "s3"].map(|id| entry(id, "idle")).to_vec();
    let stand = Stand::new(&p.sock(), lists(all, vec![]));
    let a = p.allele(Pace {
        look: Duration::from_millis(700),
        ..SOON
    });
    a.list().unwrap();
    let hangs = |v: &Value| match v["op"] == "sessions_list" {
        true => Says(sessions(&[entry("s3", "idle")])),
        false => Hangs,
    };
    stand.now(hangs);
    let want = is(&[("s1", "suspended"), ("s2", "suspended"), ("s3", "idle")]);
    let t = Instant::now();
    assert_eq!(states(&a.list().unwrap()), want);
    assert_eq!(states(&a.list().unwrap()), want);
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    // Each time another one, so that none is left out for good.
    let asked: Vec<_> = stand
        .heard("sessions_status")
        .into_iter()
        .map(|v| v["session_id"].clone())
        .collect();
    assert_eq!(asked, ["s1", "s2"]);
}

#[test]
fn a_question_about_what_the_user_typed_goes_to_allele_as_it_is() {
    let p = Place::new();
    // As Allele 0.29.0, which does not know the question.
    let stand = Stand::new(&p.sock(), |_| Says(no("bad_request")));
    let ask = json!({ "op": "x", "mac": "ab", "session_id": "s1", "text": "yes", "typed_at": 7 });
    let v = p.allele(SOON).verify(ask.as_object().unwrap());
    assert_eq!(v, no("bad_request"));
    let want = json!({ "op": "prompts_verify", "session_id": "s1", "text": "yes", "typed_at": 7 });
    assert_eq!(stand.heard("prompts_verify"), [want]);
}

#[test]
fn only_the_users_own_app_gets_the_socket_of_the_users_allele() {
    let shipped = include_str!("../../resources/millryte.json");
    let at = |place: &str, from: &str, to: &str| {
        assert!(shipped.contains(from), "{from}");
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join(place);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, shipped.replace(from, to)).unwrap();
        let c = Config::load(&f).unwrap();
        (socket(&c), c.home)
    };
    let bundle = "A.app/Contents/Resources/millryte.json";
    let users = crate::env::home().join(".allele/control.sock");
    assert_eq!(at(bundle, "", "").0, users);

    for (place, from, to) in [
        ("millryte.json", "", ""),
        (
            bundle,
            "au.com.deverge.millryte",
            "au.com.deverge.millryte.trial",
        ),
        (bundle, "4777", "24777"),
        (bundle, "~/.millryte", "/Users/Shared/trial/.millryte"),
        // Not even one that has its home there.
        (bundle, "~/.millryte", "~/.allele"),
    ] {
        let (asked, home) = at(place, from, to);
        assert_eq!(asked, home.join(STAND_IN), "{to}");
        assert_ne!(asked, users, "{to}");
    }
}

#[test]
fn a_link_in_the_place_of_the_socket_is_not_followed() {
    let p = Place::new();
    let users = p.0.path().join("users.sock");
    let stand = Stand::new(&users, lists(vec![entry("s1", "idle")], vec![]));
    let known = p.0.path().join("known");
    std::fs::create_dir(&known).unwrap();
    // It answers when it is asked itself.
    let direct = Allele::new(Some(users.clone()), Notices::open(&known).unwrap(), SOON);
    assert_eq!(direct.list().unwrap().len(), 1);
    let before = stand.heard("hello").len();

    std::os::unix::fs::symlink(&users, p.sock()).unwrap();
    assert_eq!(p.allele(SOON).list().unwrap_err()["code"], "cannot_reach");
    assert_eq!(stand.heard("hello").len(), before);
}

#[test]
fn a_session_that_comes_back_right_after_the_list_is_given_as_it_is() {
    let p = Place::new();
    let s1 = entry("s1", "idle");
    let stand = Stand::new(&p.sock(), lists(vec![s1.clone()], vec![]));
    let a = p.allele(SOON);
    a.list().unwrap();
    stand.now(lists(vec![], vec![s1.clone()]));
    assert_eq!(a.list(), Ok(vec![s1]));
}

#[test]
fn a_list_asks_about_a_few_of_the_missing_sessions_and_each_gets_its_turn() {
    let p = Place::new();
    let ids: Vec<String> = (0..12).map(|n| format!("s{n:02}")).collect();
    let all = ids.iter().map(|id| entry(id, "idle")).collect();
    let stand = Stand::new(&p.sock(), lists(all, vec![]));
    let a = p.allele(SOON);
    a.list().unwrap();
    stand.now(lists(vec![], vec![]));
    let asked = || {
        let all = stand.heard("sessions_status").into_iter();
        all.map(|v| v["session_id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    for n in 1..=2 {
        assert_eq!(a.list().unwrap().len(), 12);
        assert_eq!(asked().len(), n * AT_ONCE);
    }
    a.list().unwrap();
    assert_eq!(asked()[..12], ids);
}

/// As Allele 0.31.0 gives a session of a Mac that is paired with it.
pub fn paired(id: &str, state: &str) -> Value {
    let mut e = entry(id, state);
    e["machine"] = "Mac B".into();
    e["started_at"] = 0.into();
    e["reply_to"] = Value::Null;
    e
}

#[test]
fn a_session_of_a_paired_mac_is_neither_listed_nor_remembered() {
    let p = Place::new();
    let own = [entry("s1", "idle"), entry("s2", "suspended")];
    let all = [own.to_vec(), vec![paired("p1", "idle")]].concat();
    let stand = Stand::new(&p.sock(), lists(all, vec![]));
    let a = p.allele(SOON);
    assert_eq!(a.list(), Ok(own.to_vec()));
    // Asked about by its id, too.
    assert_eq!(code(&a.status("p1")), "session_not_found");
    // Its workspace is closed there, and this Allele does not list it any more.
    stand.now(lists(own.to_vec(), vec![]));
    assert_eq!(a.list(), Ok(own.to_vec()));
    drop(a);
    assert_eq!(p.allele(SOON).list(), Ok(own.to_vec()));
}

#[test]
fn a_notice_for_a_session_of_a_paired_mac_is_not_typed_from_here() {
    let p = Place::new();
    let stand = Stand::new(&p.sock(), |v| match v["op"] == "sessions_status" {
        true => Says(json!({ "result": "status", "session": paired("s1", "idle") })),
        false => Says(prompted()),
    });
    assert_eq!(code(&give(&p.allele(SOON), "floor:1")), "session_not_found");
    assert_eq!(stand.heard("sessions_prompt").len(), 0);
}

/// Session Sync of Allele copies a session to another Mac with its id, and the first Mac keeps its own. While its workspace is closed here,
/// Allele only gives the other one, also as the last it knew of a Mac that is away.
#[test]
fn an_own_session_stays_suspended_when_allele_only_knows_it_from_a_paired_mac() {
    let mut away = paired("s1", "idle");
    away["unreachable"] = true.into();
    let on_b = || Says(json!({ "result": "status", "session": paired("s1", "idle") }));
    /// What Allele lists, and what it says of the session.
    type Case = (Vec<Value>, fn() -> Does);
    let cases: [Case; 5] = [
        (vec![paired("s1", "idle")], on_b),
        (vec![], on_b),
        (vec![away], || Says(no("machine_unreachable"))),
        (vec![], || Says(no("machine_unreachable"))),
        (vec![], || Says(no("session_not_listed"))),
    ];
    for (n, (list, status)) in cases.into_iter().enumerate() {
        let p = Place::new();
        let own = entry("s1", "idle");
        let stand = Stand::new(&p.sock(), lists(vec![own.clone()], vec![]));
        let a = p.allele(SOON);
        a.list().unwrap();
        stand.now(move |v| match v["op"] == "sessions_list" {
            true => Says(sessions(&list)),
            false => status(),
        });
        let want = is(&[("s1", "suspended")]);
        assert_eq!(states(&a.list().unwrap()), want, "{n}");
        assert_eq!(a.status("s1")["session"]["state"], "suspended", "{n}");
        assert_eq!(code(&give(&a, "floor:1")), "session_not_live", "{n}");
        assert_eq!(stand.heard("sessions_prompt").len(), 0, "{n}");
        // Also after a new start.
        drop(a);
        let a = p.allele(SOON);
        assert_eq!(states(&a.list().unwrap()), want, "{n}");
        // Its workspace is open again.
        stand.now(lists(vec![own.clone()], vec![]));
        assert_eq!(a.list(), Ok(vec![own]), "{n}");
    }
}

#[test]
fn a_session_that_was_never_here_is_not_found_whatever_allele_knows_of_other_macs() {
    for says in NOT_OPEN_HERE {
        let p = Place::new();
        let _stand = Stand::new(&p.sock(), move |_| Says(no(says)));
        assert_eq!(
            code(&p.allele(SOON).status("s9")),
            "session_not_found",
            "{says}"
        );
    }
}

/// 0.19.1 took down the sessions of a paired Mac as if they were of this one.
#[test]
fn what_an_older_millryte_remembered_of_a_paired_mac_does_not_come_back() {
    let p = Place::new();
    let about = |id: &str, began: i64| {
        (
            id.to_owned(),
            json!({ "session_id": id, "project": "bakery", "started_at": began }),
        )
    };
    let known = Notices::open(p.0.path()).unwrap();
    let bare = (
        "s2".to_owned(),
        json!({ "session_id": "s2", "project": "bakery" }),
    );
    known.listed(vec![about("s1", 7), bare, about("p1", 0)], &[]);
    drop(known);
    let _stand = Stand::new(&p.sock(), lists(vec![], vec![]));
    let a = p.allele(SOON);
    assert_eq!(code(&a.status("p1")), "session_not_found");
    let own = is(&[("s1", "suspended"), ("s2", "suspended")]);
    assert_eq!(states(&a.list().unwrap()), own);
    // It is off the disk, too.
    a.known.sql("CREATE TEMP TABLE t (n INTEGER CHECK (n = 0)); INSERT INTO t SELECT count(*) FROM sessions WHERE id = 'p1'");
}
