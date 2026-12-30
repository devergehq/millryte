//! What two Macs say to each other while the records move: part 11 of docs/mac-agreement.md (DEV-2006). "Old" gives them, "New" gets them.
//!
//! Three things are here, and **nothing of it writes to the disk or knows a link**: each line and each answer, the strict reader for them, and
//! `may`, the one place that decides who may say what while a move stands as it does.
//!
//! What follows a line (the list, a file, what New found) is not read here.

use crate::across::asks::{shown, LINE};
use crate::across::check::{object, Code, Line as One, Refused};
use crate::across::folder::is_name;
use crate::fetching::{Fetch, List, Offer, Stop};
use crate::link::find;
use crate::link::keep::Mac;
use crate::link::wire::unhex;
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// How many sentences go into one line, and how many characters of each. So a copy in which every file is wrong still fits.
const SENTENCES: (usize, usize) = (100, 1000);

// ---------------------------------------------------------------- the lines

/// One line, and the move that it is about.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub id: String,
    pub what: What,
}

/// `where` comes with part 9 of DEV-2006, and `two`, `pick` and `picked` with part 10b. Until then the reader does not know them.
#[derive(Debug, Clone, PartialEq)]
pub enum What {
    /// Old: listen for me, and for nobody else.
    Open,
    /// Old: there is a copy to fetch. Its list follows.
    Offer(Offer),
    /// New: one file, from this byte on.
    Fetch(Fetch),
    /// New: I have checked the copy. What it found follows.
    Checked(Checked),
    /// Old: do you still have this copy?
    Still(Whole),
    /// Old: the records are yours.
    Given(Given),
    /// Each to the other: what about this move?
    How,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Checked {
    pub copy: String,
    /// Empty, or what is wrong, a sentence each. **Also of a copy that never became whole**: New had said yes to the offer, and only then found
    /// that its disk cannot have these files.
    pub wrong: Vec<String>,
    /// How long that is which follows. 0 if New has found nothing.
    pub bytes: u64,
}

/// One copy, by the SHA-256 of its list.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Whole {
    pub copy: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Given {
    pub copy: String,
    /// The approved Macs. **`more` does not arrive**: read into values, it could take a hundred times its size.
    #[serde(deserialize_with = "macs")]
    pub macs: Vec<Mac>,
}

// ---------------------------------------------------------------- the answers

/// What Old says to `how` once the records are New's. **Not the line `given`:** that one never has `done`.
#[derive(Debug, Clone, PartialEq)]
pub struct IsGiven {
    pub given: Given,
    /// Old has written its line `done`, so it knows that New has the records. **Missing is "not yet"**, and New asks again.
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Open {
        host: String,
    },
    Offer,
    Fetch {
        bytes: u64,
    },
    /// What Old found when it compared.
    Checked {
        wrong: Vec<String>,
    },
    Still(bool),
    /// `true`: it is on New's disk that it takes them. `false`: New has given this move up, and will never say `true`.
    Given(bool),
    How(Word),
    /// `code` is a word of `Code`, or one that this Mac does not know.
    Refused {
        code: String,
        text: String,
    },
}

/// How a move stands, as one Mac says it to the other.
#[derive(Debug, Clone, PartialEq)]
pub enum Word {
    /// Old: not decided, or not surely on the disk yet.
    Open,
    /// Old: there is no such move any more. `Some`: it has gone back from it and uses its records again, and that is on its disk. `true`: they
    /// are those of the copy. `false`: that is not known. **`None`: Old may never have heard of the move**, because it was restored from an
    /// older backup. **Only `true` lets the copy on New go**: otherwise that can be the newest one.
    Over { undone: Option<bool> },
    /// Old: the records are New's.
    Given(IsGiven),
    /// New: they are, and it is not finished yet.
    Taking,
    /// New: it has the records and has tried to start the tools.
    Done(Done),
    /// New: it has left, and will never take them.
    GaveUp,
    /// New: it has this copy, whole and checked, and has heard nothing else.
    Waiting { copy: String },
    /// New: none of these.
    Unknown,
}

/// With both empty it says only that it is done, see `At::NewWithoutOld`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Done {
    #[serde(deserialize_with = "objects")]
    pub tools: Vec<Tried>,
    /// The ids of the Macs that have come.
    pub macs: Vec<String>,
}

/// What became of the start of one tool.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Tried {
    pub tool: String,
    /// `None`: it runs, with the numbers that it should have.
    pub wrong: Option<String>,
}

/// The other Mac of a move, as the steps see it.
pub trait Other {
    /// `None` is silence, whatever the reason, and also something that was not agreed. **A silence is never an answer.** Whoever hears an
    /// answer looks again how the move stands before acting on it: it can be old.
    fn ask(&self, line: &Line, limit: Duration) -> Option<Answer>;
}

// ---------------------------------------------------------------- the steps, and the link that carries them

/// What the link does next for the steps of a move. `id` is the move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// Until the link asks again.
    Nothing,
    /// Old: offer this copy.
    Offer {
        id: String,
        copy: String,
        trial: bool,
    },
    /// New: fetch this copy and check it. With `tools` only the folders of these: the others have moved to their places already, and what is
    /// there now is no part of the copy any more.
    Fetch {
        id: String,
        copy: String,
        tools: Option<Vec<String>>,
    },
}

/// What came of something that the link did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Came {
    /// Old: New has said yes to the offer. **Its list may not be on its disk yet.** After a silence Old asks `how`, and offers the same copy
    /// again if New says `unknown`.
    Accepted { copy: String },
    /// New: the list is on the disk, and whether it is the trial's.
    Offered { copy: String, trial: bool },
    /// Old: what New found is compared. Empty: nothing is wrong.
    Compared { copy: String, wrong: Vec<String> },
    /// New: Old has answered `checked`. `wrong` is what either of them found.
    Checked { copy: String, wrong: Vec<String> },
    /// Old: this copy is not whole any more.
    NotWhole { copy: String },
    /// Either: a `Next` did not end well. After `Wrong` and `Refused` the same would come again, so the steps decide what follows.
    Failed { copy: String, why: Stop },
}

/// Has the link look at this Mac again now, and not only after a minute of silence. It returns at once.
pub type Again = Arc<dyn Fn(&str) + Send + Sync>;

/// The steps of a move, for the link. **The link holds no lock while it calls one of these, except the one that keeps `connected` from running
/// twice for one Mac**: each can wait for the disk, and `connected` for the other Mac.
///
/// **They never hold the lock on the state of the link while they hash or ask**: a line can come in at any time, and `how` is answered meanwhile.
pub trait Steps: Send + Sync {
    /// Once, at the start, before anything else here. The steps call `again` when a move begins, after a change of the role, and once the tools
    /// were tried.
    fn begin(&self, again: Again);

    /// That Mac can be asked now. This can take minutes. The link calls it at the start, after each hello on both Macs, after a minute of silence,
    /// at once after a `Next` that ended well, and after `came`: not after each piece of a file that Old gives. After `Failed` it waits, longer each time, or for the next hello.
    /// **Never two at once for one Mac**: one that is wanted meanwhile comes afterwards.
    ///
    /// `open`, `still`, `given` and `how` are said in here. `other` is silent at once when the app ends or the connection does.
    fn connected(&self, mac: &str, other: &dyn Other) -> Next;

    /// A line has come in. `from` is the key that the connection has proved. `Todo::HashAnew` and `Todo::WriteTaking` are done in here and never
    /// given back: their answer is a `Say`. **If what has to be written first cannot be written, it is `May::No` with `unavailable`, and never
    /// `false`**: that would mean that this Mac will never take the records. Every other `Todo` is for the link.
    fn heard(&self, from: &str, line: &Line) -> May;

    /// `id` is the move. It can come late, or twice for the same copy, and **an old one changes nothing**: how the move stands is looked at again
    /// in here.
    fn came(&self, from: &str, id: &str, what: Came);

    /// That Mac has said that this one is not on its list, on a connection where its key was checked. It says so again with each try, also while
    /// no move is open. What follows from it, if anything, is decided in here.
    fn not_approved(&self, mac: &str);

    /// The list of a copy that counts, for `Offer`, `Give` and `Compare` on Old, and on New for the tools that are missing. Only the steps know its
    /// SHA-256 after a start, from their line. It is asked for with each piece of a file, and can be 64 MB: it stays in memory.
    fn list(&self, id: &str, copy: &str) -> Option<Arc<List>>;
}

// ---------------------------------------------------------------- writing them

fn sentence(text: &str) -> String {
    shown(text).chars().take(SENTENCES.1).collect()
}

/// Never empty if `all` is not: empty means that nothing is wrong.
fn sentences(all: &[String]) -> Vec<String> {
    let mut some: Vec<_> = all.iter().take(SENTENCES.0).map(|s| sentence(s)).collect();
    if all.len() > some.len() {
        some.push(format!("And {} more", all.len() - some.len()));
    }
    some
}

/// The other Mac has left out what is too much already.
fn heard(all: &[String]) -> Vec<String> {
    all.iter().map(|s| sentence(s)).collect()
}

impl Line {
    /// Without its end.
    pub fn text(&self) -> String {
        let (kind, with) = match &self.what {
            What::Open => ("open", json!({})),
            What::Offer(o) => ("offer", json!(o)),
            What::Fetch(f) => ("fetch", json!(f)),
            What::Checked(c) => (
                "checked",
                json!({ "copy": c.copy, "wrong": sentences(&c.wrong), "bytes": c.bytes }),
            ),
            What::Still(w) => ("still", json!({ "copy": w.copy, "sha256": w.sha256 })),
            What::Given(g) => ("given", given(g)),
            What::How => ("how", json!({})),
        };
        json!({ "move": { "id": self.id, kind: with } }).to_string()
    }
}

fn given(g: &Given) -> Value {
    let mac = |m: &Mac| json!({ "id": m.id, "name": m.name, "sign_off": m.sign_off });
    json!({ "copy": g.copy, "macs": g.macs.iter().map(mac).collect::<Vec<_>>() })
}

impl Answer {
    /// Without its end.
    pub fn text(&self) -> String {
        match self {
            Answer::Open { host } => json!({ "open": { "host": host } }),
            Answer::Offer => json!({ "offer": true }),
            Answer::Fetch { bytes } => json!({ "fetch": { "bytes": bytes } }),
            Answer::Checked { wrong } => json!({ "checked": { "wrong": sentences(wrong) } }),
            Answer::Still(yes) => json!({ "still": yes }),
            Answer::Given(yes) => json!({ "given": yes }),
            Answer::How(word) => json!({ "how": word.value() }),
            Answer::Refused { code, text } => {
                json!({ "refused": { "code": code, "text": text } })
            }
        }
        .to_string()
    }
}

impl Word {
    /// Always an object with one field, so that each word can bring something.
    fn value(&self) -> Value {
        match self {
            Word::Open => json!({ "open": {} }),
            Word::Over { undone: None } => json!({ "over": {} }),
            Word::Over { undone: Some(is) } => json!({ "over": { "undone": is } }),
            Word::Given(g) => {
                let mut with = given(&g.given);
                if g.done {
                    with["done"] = true.into();
                }
                json!({ "given": with })
            }
            Word::Taking => json!({ "taking": {} }),
            Word::Done(d) => {
                let one = |t: &Tried| json!({ "tool": t.tool, "wrong": t.wrong.as_deref().map(sentence) });
                let tools: Vec<_> = d.tools.iter().map(one).collect();
                json!({ "done": { "tools": tools, "macs": d.macs } })
            }
            Word::GaveUp => json!({ "gave_up": {} }),
            Word::Waiting { copy } => json!({ "waiting": { "copy": copy } }),
            Word::Unknown => json!({ "unknown": {} }),
        }
    }
}

// ---------------------------------------------------------------- reading them

/// Something with nothing in it that is known here.
#[derive(Deserialize)]
struct Empty {}

/// By itself serde takes a list for an object, with the values in the order of the fields.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        object(from).map(Object)
    }
}

fn objects<'de, T: Deserialize<'de>, D: Deserializer<'de>>(from: D) -> Result<Vec<T>, D::Error> {
    let all = Vec::<Object<T>>::deserialize(from)?;
    Ok(all.into_iter().map(|Object(one)| one).collect())
}

/// It is there, and `null` is not an object either.
fn some<'de, T: Deserialize<'de>, D: Deserializer<'de>>(from: D) -> Result<Option<T>, D::Error> {
    object(from).map(Some)
}

/// Each Mac once. **One that is there twice may sign off only if both say so**, and it is no reason to refuse, see `good`.
fn macs<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<Mac>, D::Error> {
    #[derive(Deserialize)]
    struct Said {
        id: String,
        name: String,
        // Missing is no, as in `mac.json`.
        #[serde(default)]
        sign_off: bool,
    }
    let all: Vec<Said> = objects(from)?;
    let (mut macs, mut places) = (Vec::<Mac>::new(), HashMap::new());
    for m in all {
        if let Some(place) = places.get(&m.id) {
            let first: &mut Mac = &mut macs[*place];
            first.sign_off &= m.sign_off;
            continue;
        }
        places.insert(m.id.clone(), macs.len());
        macs.push(Mac {
            id: m.id,
            name: m.name,
            sign_off: m.sign_off,
            more: Map::new(),
        });
    }
    Ok(macs)
}

/// Each field once: serde refuses the second one. A field that is not known here is passed over, as part 4 says.
#[derive(Deserialize)]
struct Move {
    id: Option<String>,
    #[serde(default, deserialize_with = "some")]
    open: Option<Empty>,
    #[serde(default, deserialize_with = "some")]
    offer: Option<Offer>,
    #[serde(default, deserialize_with = "some")]
    fetch: Option<Fetch>,
    #[serde(default, deserialize_with = "some")]
    checked: Option<Checked>,
    #[serde(default, deserialize_with = "some")]
    still: Option<Whole>,
    #[serde(default, deserialize_with = "some")]
    given: Option<Given>,
    #[serde(default, deserialize_with = "some")]
    how: Option<Empty>,
}

fn is_mac(id: &str) -> bool {
    unhex(id).is_some()
}

/// The ids of the Macs only. **A name is no reason to refuse**: Old may have written `given` already, and then nobody would get the records.
fn good(g: &Given) -> bool {
    is_name(&g.copy) && g.macs.iter().all(|m| is_mac(&m.id))
}

impl Given {
    /// Whether New will read this as it is said, by New's own reader: not too long, each id is one, and no Mac twice.
    ///
    /// **Old asks this before it writes the first line of the move**, about exactly the list that goes into that line, and under the same lock.
    /// After `given` the list cannot change any more. What New's reader refuses then, it refuses each time, and nobody would ever get the records.
    pub fn arrives(&self, id: &str) -> bool {
        let line = Line {
            id: id.into(),
            what: What::Given(self.clone()),
        };
        let text = line.text();
        Line::read(text.as_bytes()).is_ok_and(|read| read.text() == text)
    }
}

impl Line {
    /// Reads a line without its end. **Nothing of what was said is in the refusal.** It says nothing about who may say it: see `may`.
    pub fn read(text: &[u8]) -> Result<Line, Refused> {
        let bad = || Refused::new(Code::Malformed, "What was said about a move cannot be read");
        if text.len() > LINE {
            let why = "What was said about a move is too large";
            return Err(Refused::new(Code::TooLarge, why));
        }
        let One(kind, _) = serde_json::from_slice::<One<IgnoredAny>>(text).map_err(|_| bad())?;
        let unknown = || Refused::new(Code::UnknownKind, "This is not known there");
        if kind != "move" {
            return Err(unknown());
        }
        let One(_, Object(m)) =
            serde_json::from_slice::<One<Object<Move>>>(text).map_err(|_| bad())?;
        let said = [
            m.open.map(|_| What::Open),
            m.offer.map(What::Offer),
            m.fetch.map(What::Fetch),
            m.checked.map(What::Checked),
            m.still.map(What::Still),
            m.given.map(What::Given),
            m.how.map(|_| What::How),
        ];
        let mut said = said.into_iter().flatten();
        let mut what = said.next().ok_or_else(unknown)?;
        if said.next().is_some() {
            return Err(bad());
        }
        let good = match &mut what {
            What::Open | What::How => true,
            What::Offer(o) => is_name(&o.copy) && unhex(&o.sha256).is_some(),
            What::Fetch(f) => is_name(&f.copy),
            What::Checked(c) => {
                c.wrong = heard(&c.wrong);
                is_name(&c.copy)
            }
            What::Still(w) => is_name(&w.copy) && unhex(&w.sha256).is_some(),
            What::Given(g) => good(g),
        };
        let id = m.id.filter(|id| good && is_name(id)).ok_or_else(bad)?;
        Ok(Line { id, what })
    }
}

/// `{"<kind>":…}` and nothing else, or `None`.
fn under<'de, T: Deserialize<'de>>(kind: &str, text: &'de [u8]) -> Option<T> {
    let One(said, with) = serde_json::from_slice::<One<T>>(text).ok()?;
    (said == kind).then_some(with)
}

impl Answer {
    /// What was answered to `to`. `None`: it cannot be read, or it is no answer to that. Then nobody knows, as after a silence.
    pub fn read(to: &What, text: &[u8]) -> Option<Answer> {
        #[derive(Deserialize)]
        struct Host {
            host: String,
        }
        #[derive(Deserialize)]
        struct Bytes {
            bytes: u64,
        }
        #[derive(Deserialize)]
        struct Wrong {
            wrong: Vec<String>,
        }
        #[derive(Deserialize)]
        struct No {
            code: String,
            text: String,
        }
        if text.len() > LINE {
            return None;
        }
        if let Some(Object(no)) = under::<Object<No>>("refused", text) {
            return Some(Answer::Refused {
                code: sentence(&no.code),
                text: sentence(&no.text),
            });
        }
        Some(match to {
            What::Open => {
                let Object(Host { host }) = under("open", text)?;
                // It is looked up on the network.
                let host = find::host(&host).ok()?;
                Answer::Open { host }
            }
            What::Offer(_) => under::<bool>("offer", text)?.then_some(Answer::Offer)?,
            What::Fetch(_) => {
                let Object(Bytes { bytes }) = under("fetch", text)?;
                Answer::Fetch { bytes }
            }
            What::Checked(_) => {
                let Object(Wrong { wrong }) = under("checked", text)?;
                let wrong = heard(&wrong);
                Answer::Checked { wrong }
            }
            What::Still(_) => Answer::Still(under("still", text)?),
            What::Given(_) => Answer::Given(under("given", text)?),
            What::How => Answer::How(Word::read(text)?),
        })
    }
}

impl Word {
    fn read(text: &[u8]) -> Option<Word> {
        #[derive(Deserialize)]
        struct Copy {
            copy: String,
        }
        // `flatten` would read all of it into values first, see `Given::macs`.
        #[derive(Deserialize)]
        struct Is {
            copy: String,
            #[serde(deserialize_with = "macs")]
            macs: Vec<Mac>,
            #[serde(default)]
            done: bool,
        }
        /// What stands under the word.
        fn with<'de, T: Deserialize<'de>>(text: &'de [u8]) -> Option<T> {
            let One(_, Object(with)) = under::<One<Object<T>>>("how", text)?;
            Some(with)
        }
        let One(word, _) = under::<One<IgnoredAny>>("how", text)?;
        let empty = |word| with::<Empty>(text).map(|_| word);
        match word.as_str() {
            "open" => empty(Word::Open),
            "over" => {
                #[derive(Deserialize)]
                struct Is {
                    undone: Option<bool>,
                }
                let Is { undone } = with(text)?;
                Some(Word::Over { undone })
            }
            "given" => {
                let Is { copy, macs, done } = with(text)?;
                let given = Given { copy, macs };
                good(&given).then_some(Word::Given(IsGiven { given, done }))
            }
            "taking" => empty(Word::Taking),
            "done" => {
                let mut done: Done = with(text)?;
                for t in &mut done.tools {
                    t.tool = sentence(&t.tool);
                    t.wrong = t.wrong.as_deref().map(sentence);
                }
                let macs = done.macs.iter().all(|id| is_mac(id));
                macs.then_some(Word::Done(done))
            }
            "gave_up" => empty(Word::GaveUp),
            "waiting" => {
                let Copy { copy } = with(text)?;
                is_name(&copy).then_some(Word::Waiting { copy })
            }
            "unknown" => empty(Word::Unknown),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------- who may say what

/// How **one** move stands on this Mac. Whoever fills it holds the lock under which the lines of a move are written, until the answer is chosen
/// (`No`, `Say`) or what it says is on the disk (`WriteTaking`).
///
/// **For every other `Todo` it lets go of that lock first**: they can take minutes, and the other Mac decides how long. On New the lock on the
/// copy stands for it, see `fetching::hold`. Before anything follows from what came of it, it looks again how the move stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Standing {
    /// Nobody knows: a file cannot be read, this Mac is `stopped`, or it is not known which Mac the other one is.
    Unclear,
    /// This Mac has the records, and nothing here names this move.
    NoSuch,
    /// It is written that this Mac has gone back from this move, and it has the records.
    Undone {
        /// As in `Of`. Only this one hears that there was a move.
        other: String,
        /// The records that came back are those of the copy. False: that is not known.
        fits: bool,
    },
    Of {
        /// The id of the one other Mac of this move, which is the key of its connection. On a joined Mac that has not heard of the move, it
        /// is the one that it has joined.
        other: String,
        at: At,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum At {
    /// The move runs, and `"given":true` is not written.
    OldOpen {
        /// The one copy that counts now, from before it is offered. The trial's and the one that decides belong to the same move, so **what New
        /// says late about the one must not count for the other**. `None` before the first offer.
        copy: Option<String>,
    },
    /// It is, and surely on the disk.
    OldGiven(Given),
    /// Old has heard `done` and written it down. It gives out nothing of the copy any more, and does not make it again: a part of it is deleted.
    OldDone(Given),
    /// Old cannot say yet: `given` may not be on the disk, its files are being corrected, or it is still going back.
    OldUnsure,
    /// This Mac is joined to Old, **but takes nothing now**: another move is open here, also one in which it has given its records away and has
    /// not heard `done`, or the user joins another Mac or leaves. A newer copy of this same move is no other move.
    ///
    /// **And it has written nothing about this move.** What is written comes first, also while it is not free: after `gave_up` it is `NewGaveUp`,
    /// and Old hears that it can take its records back.
    NewBusy {
        /// As in `NewJoined`.
        whole: Option<Whole>,
    },
    /// This Mac is joined to Old, has written nothing about this move, and is free to take it: **none of `NewBusy` is so**.
    NewJoined {
        /// Its checked copy, **and never that of a trial**.
        whole: Option<Whole>,
        /// Whether all of its own old records are set aside. Before that, no copy that decides may come or be taken.
        own_aside: bool,
    },
    /// Its files are being corrected. The records are this Mac's.
    NewUnsure,
    /// It is on the disk that this Mac takes them.
    NewTaking,
    /// The role is written. `None`: the tools were not tried yet.
    NewFinished {
        done: Option<Done>,
    },
    /// The tools were tried, and the user has taken Old off the list before it heard `done`. **It may only ask how this one move stands, and
    /// hears nothing about this Mac's tools or other Macs.** Without that word it would wait for good.
    NewWithoutOld,
    NewGaveUp,
}

/// What this Mac does about a line.
#[derive(Debug, Clone, PartialEq)]
pub enum May {
    /// Say this, and write nothing. **`not_allowed` is for good, and after `unavailable` it can be asked again.**
    No(Refused),
    /// Say this, and write nothing.
    Say(Answer),
    Do(Todo),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Todo {
    /// Listen for Old, and say on which name.
    Listen,
    /// Read the list, and answer.
    TakeOffer,
    /// Give a piece of a file. `again`: if the copy is gone or has changed, Old makes the same one again from its old records, because no other
    /// one counts any more. So this is not the end of it, see `fetching::give`.
    Give { again: bool },
    /// Compare what New found, and say what differs. **Unless it `decides`, nothing goes back, whatever is wrong**: the records are New's.
    Compare { decides: bool },
    /// Hash the files anew, and say whether they are still those of the copy.
    HashAnew,
    /// Write down that this Mac takes them, and only then say `{"given":true}`.
    WriteTaking,
}

fn no(code: Code, why: &str) -> May {
    May::No(Refused::new(code, why))
}

/// For good: this line has no place where the move stands.
fn not_now() -> May {
    no(Code::NotAllowed, "This cannot be said about this move now")
}

/// It can be asked again.
fn unsure() -> May {
    let why = "This Mac cannot say yet how the move stands";
    no(Code::Unavailable, why)
}

/// It can be asked again, once the other move is over, or the user has left or not.
fn busy() -> May {
    let why = "This Mac cannot take records now";
    no(Code::Unavailable, why)
}

/// It can be asked again, once New has set them aside. They can be back after an offer was taken: New has left and joined again.
fn own_there() -> May {
    let why = "This Mac's own old records are not set aside yet";
    no(Code::Unavailable, why)
}

fn how(word: Word) -> May {
    May::Say(Answer::How(word))
}

/// **The one place that decides whether a line counts.** `from` is the key that the connection has proved. A line that has no row here does
/// not compile, and neither does a standing.
pub fn may(line: &Line, from: &str, standing: &Standing) -> May {
    use At::*;
    let at = match standing {
        Standing::Unclear => return unsure(),
        Standing::NoSuch | Standing::Undone { .. } => {
            let undone = match standing {
                Standing::Undone { other, fits } if other == from => Some(*fits),
                _ => None,
            };
            return match line.what {
                What::How => how(Word::Over { undone }),
                What::Open
                | What::Offer(_)
                | What::Fetch(_)
                | What::Checked(_)
                | What::Still(_)
                | What::Given(_) => not_now(),
            };
        }
        // The same words as for a line at the wrong time: it hears nothing about the move, not even that there is one.
        Standing::Of { other, .. } if other != from => return not_now(),
        Standing::Of { at, .. } => at,
    };
    match &line.what {
        What::Open => match at {
            NewBusy { .. } => busy(),
            NewJoined { .. } => May::Do(Todo::Listen),
            OldUnsure | NewUnsure => unsure(),
            OldOpen { .. }
            | OldGiven(_)
            | OldDone(_)
            | NewTaking
            | NewFinished { .. }
            | NewWithoutOld
            | NewGaveUp => not_now(),
        },
        What::Offer(offer) => match at {
            NewBusy { .. } => busy(),
            NewJoined { own_aside, .. } if *own_aside || offer.trial => May::Do(Todo::TakeOffer),
            NewJoined { .. } => own_there(),
            OldUnsure | NewUnsure => unsure(),
            OldOpen { .. }
            | OldGiven(_)
            | OldDone(_)
            | NewTaking
            | NewFinished { .. }
            | NewWithoutOld
            | NewGaveUp => not_now(),
        },
        What::Still(asked) => match at {
            NewBusy { .. } => busy(),
            // The last moment that leads back to Old.
            NewJoined { own_aside, .. } if !own_aside => own_there(),
            NewJoined { whole, .. } if whole.as_ref() == Some(asked) => May::Do(Todo::HashAnew),
            NewJoined { .. } | NewGaveUp => May::Say(Answer::Still(false)),
            OldUnsure | NewUnsure => unsure(),
            OldOpen { .. }
            | OldGiven(_)
            | OldDone(_)
            | NewTaking
            | NewFinished { .. }
            | NewWithoutOld => not_now(),
        },
        What::Given(given) => match at {
            NewBusy { .. } => busy(),
            // Old says it again, until they are set aside.
            NewJoined { own_aside, .. } if !own_aside => own_there(),
            NewJoined { whole: Some(w), .. } if w.copy == given.copy => May::Do(Todo::WriteTaking),
            // Never `false`: Old would take the records back. It offers the same copy again, and this Mac fetches it anew.
            NewJoined { .. } => no(Code::NoCopy, "This Mac does not have this copy"),
            NewTaking => May::Say(Answer::Given(true)),
            NewGaveUp => May::Say(Answer::Given(false)),
            OldUnsure | NewUnsure => unsure(),
            OldOpen { .. } | OldGiven(_) | OldDone(_) | NewFinished { .. } | NewWithoutOld => {
                not_now()
            }
        },
        What::Fetch(Fetch { copy, .. }) => match at {
            OldOpen { copy: Some(c) } if c == copy => May::Do(Todo::Give { again: false }),
            // And nothing but the copy that was given, from then on.
            OldGiven(g) if g.copy == *copy => May::Do(Todo::Give { again: true }),
            // It has deleted a part of it on purpose. Nobody needs it any more.
            OldDone(_) => no(Code::NoCopy, "This Mac does not have this copy any more"),
            OldUnsure | NewUnsure => unsure(),
            OldOpen { .. }
            | OldGiven(_)
            | NewBusy { .. }
            | NewJoined { .. }
            | NewTaking
            | NewFinished { .. }
            | NewWithoutOld
            | NewGaveUp => not_now(),
        },
        What::Checked(Checked { copy, .. }) => match at {
            OldOpen { copy: Some(c) } if c == copy => May::Do(Todo::Compare { decides: true }),
            OldGiven(g) if g.copy == *copy => May::Do(Todo::Compare { decides: false }),
            OldUnsure | NewUnsure => unsure(),
            OldOpen { .. }
            | OldGiven(_)
            | OldDone(_)
            | NewBusy { .. }
            | NewJoined { .. }
            | NewTaking
            | NewFinished { .. }
            | NewWithoutOld
            | NewGaveUp => not_now(),
        },
        What::How => how(match at {
            OldOpen { .. } | OldUnsure => Word::Open,
            OldGiven(g) | OldDone(g) => Word::Given(IsGiven {
                given: g.clone(),
                done: matches!(at, OldDone(_)),
            }),
            NewBusy { whole: Some(w) } | NewJoined { whole: Some(w), .. } => Word::Waiting {
                copy: w.copy.clone(),
            },
            NewBusy { whole: None } | NewJoined { whole: None, .. } => Word::Unknown,
            NewTaking | NewUnsure | NewFinished { done: None } => Word::Taking,
            NewFinished { done: Some(d) } => Word::Done(d.clone()),
            NewWithoutOld => Word::Done(Done::default()),
            NewGaveUp => Word::GaveUp,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(c: &str) -> String {
        c.repeat(32)
    }

    fn key(c: &str) -> String {
        c.repeat(64)
    }

    fn whole(copy: &str, sum: &str) -> Whole {
        Whole {
            copy: n(copy),
            sha256: key(sum),
        }
    }

    fn given_of(copy: &str) -> Given {
        let mac = |id: &str, name: &str, sign_off| Mac {
            id: key(id),
            name: name.into(),
            sign_off,
            more: Map::new(),
        };
        Given {
            copy: n(copy),
            macs: vec![mac("a", "Laptop", true), mac("b", "Studio", false)],
        }
    }

    fn done() -> Done {
        let tried = |tool: &str, wrong: Option<&str>| Tried {
            tool: tool.into(),
            wrong: wrong.map(Into::into),
        };
        Done {
            tools: vec![tried("floor", None), tried("rulebook", Some("No answer"))],
            macs: vec![key("a")],
        }
    }

    /// The name of each line. **A new one does not compile here**, and `every_line` has to have it then.
    fn name(what: &What) -> &'static str {
        match what {
            What::Open => "open",
            What::Offer(_) => "offer",
            What::Fetch(_) => "fetch",
            What::Checked(_) => "checked",
            What::Still(_) => "still",
            What::Given(_) => "given",
            What::How => "how",
        }
    }

    /// The row in the table. An offer has two.
    fn row(what: &What) -> &'static str {
        match what {
            What::Offer(o) if o.trial => "trial",
            _ => name(what),
        }
    }

    /// Each about the copy `copy`.
    fn every_line(copy: &str) -> Vec<What> {
        let all = vec![
            What::Open,
            What::Offer(Offer {
                copy: n(copy),
                trial: true,
                bytes: 7,
                sha256: key("5"),
            }),
            What::Offer(Offer {
                copy: n(copy),
                trial: false,
                bytes: 7,
                sha256: key("5"),
            }),
            What::Still(whole(copy, "5")),
            What::Given(given_of(copy)),
            What::Fetch(Fetch {
                copy: n(copy),
                file: 3,
                from: 1 << 40,
            }),
            What::Checked(Checked {
                copy: n(copy),
                wrong: vec!["A row is missing".into()],
                bytes: 9,
            }),
            What::How,
        ];
        let names: Vec<_> = all.iter().map(row).collect();
        let rows: Vec<_> = ROWS.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, rows, "a line without a row");
        all
    }

    fn line(what: What) -> Line {
        Line { id: n("1"), what }
    }

    // ------------------------------------------------------------ the table

    /// As in the plan. `no` is `not_allowed`, `?` is `unavailable`. The line names the copy that this Mac has, or that was given.
    #[rustfmt::skip]
    const COLUMNS: [&str; 21] =
        ["unclear", "none", "undone", "undone, differs", "old, no copy", "old", "old given", "old done", "old unsure", "busy", "busy, whole", "own there", "own there, whole", "joined", "joined, whole", "new unsure", "taking", "finished", "done", "old removed", "gave up"];
    #[rustfmt::skip]
    const ROWS: [(&str, [&str; 21]); 8] = [
        ("open",    ["?"       , "no"      , "no"      , "no"      , "no"      , "no"      , "no"      , "no"      , "?"       , "?"       , "?"       , "listen"  , "listen"  , "listen"  , "listen"  , "?"       , "no"      , "no"      , "no"      , "no"      , "no"      ]),
        ("trial",   ["?"       , "no"      , "no"      , "no"      , "no"      , "no"      , "no"      , "no"      , "?"       , "?"       , "?"       , "take"    , "take"    , "take"    , "take"    , "?"       , "no"      , "no"      , "no"      , "no"      , "no"      ]),
        ("offer",   ["?"       , "no"      , "no"      , "no"      , "no"      , "no"      , "no"      , "no"      , "?"       , "?"       , "?"       , "?"       , "?"       , "take"    , "take"    , "?"       , "no"      , "no"      , "no"      , "no"      , "no"      ]),
        ("still",   ["?"       , "no"      , "no"      , "no"      , "no"      , "no"      , "no"      , "no"      , "?"       , "?"       , "?"       , "?"       , "?"       , "false"   , "hash"    , "?"       , "no"      , "no"      , "no"      , "no"      , "false"   ]),
        ("given",   ["?"       , "no"      , "no"      , "no"      , "no"      , "no"      , "no"      , "no"      , "?"       , "?"       , "?"       , "?"       , "?"       , "no_copy" , "write"   , "?"       , "true"    , "no"      , "no"      , "no"      , "false"   ]),
        ("fetch",   ["?"       , "no"      , "no"      , "no"      , "no"      , "give"    , "again"   , "no_copy" , "?"       , "no"      , "no"      , "no"      , "no"      , "no"      , "no"      , "?"       , "no"      , "no"      , "no"      , "no"      , "no"      ]),
        ("checked", ["?"       , "no"      , "no"      , "no"      , "no"      , "decides" , "compares", "no"      , "?"       , "no"      , "no"      , "no"      , "no"      , "no"      , "no"      , "?"       , "no"      , "no"      , "no"      , "no"      , "no"      ]),
        ("how",     ["?"       , "over"    , "undone"  , "differs" , "open"    , "open"    , "given"   , "given"   , "open"    , "unknown" , "waiting" , "unknown" , "waiting" , "unknown" , "waiting" , "taking"  , "taking"  , "taking"  , "done"    , "bare"    , "gave_up" ]),
    ];

    /// **A new standing does not compile here.**
    fn column(s: &Standing) -> &'static str {
        let at = match s {
            Standing::Unclear => return "unclear",
            Standing::NoSuch => return "none",
            Standing::Undone { fits: true, .. } => return "undone",
            Standing::Undone { fits: false, .. } => return "undone, differs",
            Standing::Of { at, .. } => at,
        };
        match at {
            At::OldOpen { copy: None } => "old, no copy",
            At::OldOpen { copy: Some(_) } => "old",
            At::OldGiven(_) => "old given",
            At::OldDone(_) => "old done",
            At::OldUnsure => "old unsure",
            At::NewBusy { whole: None } => "busy",
            At::NewBusy { whole: Some(_) } => "busy, whole",
            At::NewJoined {
                whole: None,
                own_aside: false,
            } => "own there",
            At::NewJoined {
                own_aside: false, ..
            } => "own there, whole",
            At::NewJoined { whole: None, .. } => "joined",
            At::NewJoined { whole: Some(_), .. } => "joined, whole",
            At::NewUnsure => "new unsure",
            At::NewTaking => "taking",
            At::NewFinished { done: None } => "finished",
            At::NewFinished { done: Some(_) } => "done",
            At::NewWithoutOld => "old removed",
            At::NewGaveUp => "gave up",
        }
    }

    fn every_standing() -> Vec<Standing> {
        let of = |at| Standing::Of {
            other: key("c"),
            at,
        };
        let whole = Some(whole("2", "5"));
        let joined = |whole, own_aside| At::NewJoined { whole, own_aside };
        let all = vec![
            Standing::Unclear,
            Standing::NoSuch,
            Standing::Undone {
                other: key("c"),
                fits: true,
            },
            Standing::Undone {
                other: key("c"),
                fits: false,
            },
            of(At::OldOpen { copy: None }),
            of(At::OldOpen { copy: Some(n("2")) }),
            of(At::OldGiven(given_of("2"))),
            of(At::OldDone(given_of("2"))),
            of(At::OldUnsure),
            of(At::NewBusy { whole: None }),
            of(At::NewBusy {
                whole: whole.clone(),
            }),
            of(joined(None, false)),
            of(joined(whole.clone(), false)),
            of(joined(None, true)),
            of(joined(whole, true)),
            of(At::NewUnsure),
            of(At::NewTaking),
            of(At::NewFinished { done: None }),
            of(At::NewFinished { done: Some(done()) }),
            of(At::NewWithoutOld),
            of(At::NewGaveUp),
        ];
        assert_eq!(all.iter().map(column).collect::<Vec<_>>(), COLUMNS);
        all
    }

    fn cell(what: &What, may: May) -> String {
        let word = match may {
            May::No(r) => {
                assert!(r.text.ends_with(" Nothing was done."), "{}", r.text);
                match json!(r.code).as_str().unwrap() {
                    "not_allowed" => "no".into(),
                    "unavailable" => "?".into(),
                    other => other.to_owned(),
                }
            }
            May::Do(todo) => match todo {
                Todo::Listen => "listen",
                Todo::TakeOffer => "take",
                Todo::Give { again: false } => "give",
                Todo::Give { again: true } => "again",
                Todo::Compare { decides: true } => "decides",
                Todo::Compare { decides: false } => "compares",
                Todo::HashAnew => "hash",
                Todo::WriteTaking => "write",
            }
            .into(),
            May::Say(a) => {
                // The other Mac can read it, as an answer to this line.
                assert_eq!(Answer::read(what, a.text().as_bytes()), Some(a.clone()));
                match a {
                    Answer::Still(yes) | Answer::Given(yes) => yes.to_string(),
                    Answer::How(Word::Done(d)) if d == Done::default() => "bare".into(),
                    Answer::How(Word::Over { undone: Some(true) }) => "undone".into(),
                    Answer::How(Word::Over {
                        undone: Some(false),
                    }) => "differs".into(),
                    Answer::How(word) => {
                        if let Word::Given(g) = &word {
                            assert_eq!(g.given, given_of("2"));
                        }
                        if let Word::Waiting { copy } = &word {
                            assert_eq!(*copy, n("2"));
                        }
                        let word = word.value();
                        word.as_object().unwrap().keys().next().unwrap().clone()
                    }
                    other => panic!("{other:?}"),
                }
            }
        };
        word
    }

    #[test]
    fn who_may_say_what_is_as_in_the_table() {
        for (what, (row, cells)) in every_line("2").into_iter().zip(ROWS) {
            for (standing, (cell_is, at)) in every_standing().iter().zip(cells.iter().zip(COLUMNS))
            {
                let said = may(&line(what.clone()), &key("c"), standing);
                assert_eq!(cell(&what, said), *cell_is, "{row}, {at}");
            }
        }
    }

    #[test]
    fn any_other_mac_hears_nothing_about_the_move() {
        let first = may(
            &line(What::How),
            &key("d"),
            &Standing::Of {
                other: key("c"),
                at: At::OldOpen { copy: None },
            },
        );
        for what in every_line("2") {
            for standing in every_standing() {
                for from in [&key("d"), "", &key("C")] {
                    let said = may(&line(what.clone()), from, &standing);
                    let at = format!("{}, {}", name(&what), column(&standing));
                    match standing {
                        // The same as for everybody.
                        Standing::Unclear | Standing::NoSuch => {
                            assert_eq!(said, may(&line(what.clone()), &key("c"), &standing));
                        }
                        // As if it had never been.
                        Standing::Undone { .. } => {
                            let none = may(&line(what.clone()), from, &Standing::NoSuch);
                            assert_eq!(said, none, "{at}");
                        }
                        // Always the same words, so that they do not tell where it stands.
                        Standing::Of { .. } => {
                            assert_eq!(cell(&what, said.clone()), "no", "{at}");
                            assert_eq!(said, first, "{at}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn another_copy_is_not_this_one() {
        let standings = every_standing();
        let at = |column_is: &str| standings.iter().find(|s| column(s) == column_is).unwrap();
        for what in every_line("3") {
            let says = |at: &Standing| cell(&what, may(&line(what.clone()), &key("c"), at));
            let (joined, given) = (says(at("joined, whole")), says(at("old given")));
            // The trial's, while the one that decides is on its way.
            let open = match name(&what) {
                "how" => "open",
                _ => "no",
            };
            assert_eq!(says(at("old")), open, "{}", name(&what));
            let is = match name(&what) {
                "open" => ("listen", "no"),
                "offer" => ("take", "no"),
                "still" => ("false", "no"),
                "given" => ("no_copy", "no"),
                "fetch" | "checked" => ("no", "no"),
                _ => ("waiting", "given"),
            };
            assert_eq!((&*joined, &*given), is, "{}", name(&what));
        }
        // The same copy with another list.
        let still = What::Still(whole("2", "6"));
        let said = may(&line(still), &key("c"), at("joined, whole"));
        assert_eq!(said, May::Say(Answer::Still(false)));
    }

    // ------------------------------------------------------------ the reader

    #[track_caller]
    fn code(text: &str) -> &'static str {
        let no = Line::read(text.as_bytes()).expect_err(text);
        assert!(!no.text.contains("secret"), "{}", no.text);
        match no.code {
            Code::Malformed => "malformed",
            Code::UnknownKind => "unknown_kind",
            Code::TooLarge => "too_large",
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn each_line_arrives_as_it_was_said() {
        for what in every_line("2") {
            let l = line(what);
            assert_eq!(Line::read(l.text().as_bytes()), Ok(l));
        }
        let id = n("1");
        let open = format!(r#"{{"move":{{"id":"{id}","open":{{}}}}}}"#);
        assert_eq!(line(What::Open).text(), open);
        // The other order, too, and what a newer Millryte says besides.
        let open = format!(r#"{{"move":{{"open":{{"new":[1]}},"later":7,"id":"{id}"}}}}"#);
        assert_eq!(Line::read(open.as_bytes()), Ok(line(What::Open)));
    }

    /// What `fetching.rs` says by itself is read here.
    #[test]
    fn the_lines_of_a_fetch_are_these() {
        for what in every_line("2") {
            let (kind, with) = match &what {
                What::Offer(o) => ("offer", json!(o)),
                What::Fetch(f) => ("fetch", json!(f)),
                _ => continue,
            };
            let said = json!({ "move": { "id": n("1"), kind: with } }).to_string();
            assert_eq!(Line::read(said.as_bytes()), Ok(line(what)));
        }
    }

    /// The object of each line with something in it, and its fields.
    fn bodies() -> Vec<(&'static str, Value)> {
        let all = every_line("2").into_iter().map(|what| {
            let mut said: Value = serde_json::from_str(&line(what.clone()).text()).unwrap();
            (name(&what), said["move"][name(&what)].take())
        });
        all.collect()
    }

    fn with(kind: &str, body: &str) -> String {
        format!(r#"{{"move":{{"id":"{}","{kind}":{body}}}}}"#, n("1"))
    }

    #[test]
    fn a_field_twice_or_missing_or_of_another_kind_and_the_line_is_refused() {
        for (kind, body) in bodies() {
            let fields = body.as_object().unwrap();
            let text = body.to_string();
            assert!(Line::read(with(kind, &text).as_bytes()).is_ok());
            for (field, value) in fields {
                let twice = format!(r#"{},"{field}":{value}}}"#, &text[..text.len() - 1]);
                assert_eq!(code(&with(kind, &twice)), "malformed", "{twice}");
                let mut less = fields.clone();
                less.remove(field);
                let less = json!(less).to_string();
                assert_eq!(code(&with(kind, &less)), "malformed", "{less}");
                let mut other = fields.clone();
                other[field] = json!({ "secret": 1 });
                let other = json!(other).to_string();
                assert_eq!(code(&with(kind, &other)), "malformed", "{other}");
            }
            // The values in the order of the fields. serde would take them.
            let list: Vec<_> = fields.values().collect();
            for bad in [
                json!(list),
                json!([]),
                json!(null),
                json!(true),
                json!("secret"),
            ] {
                assert_eq!(
                    code(&with(kind, &bad.to_string())),
                    "malformed",
                    "{kind} {bad}"
                );
            }
            // The whole line a second time in the same object.
            let twice = with(kind, &format!(r#"{text},"{kind}":{text}"#));
            assert_eq!(code(&twice), "malformed", "{twice}");
        }
        let id = n("1");
        for bad in [
            format!(r#"{{"move":{{"id":"{id}","id":"{id}","open":{{}}}}}}"#),
            format!(r#"{{"move":{{"id":"{id}","open":{{}},"how":{{}}}}}}"#),
            format!(r#"{{"move":{{"id":"{id}","open":{{}}}},"move":{{}}}}"#),
            format!(r#"{{"move":{{"id":"{id}","open":{{}}}},"later":1}}"#),
            format!(r#"{{"move":["{id}",{{}}]}}"#),
            format!(r#"[{{"id":"{id}","open":{{}}}}]"#),
            format!(r#"{{"move":{{"id":"{id}","open":{{}}}}}} x"#),
            format!(r#"{{"move":{{"id":"{id}","open":{{}}"#),
            r#"{"move":{"open":{}}}"#.into(),
            String::new(),
        ] {
            assert_eq!(code(&bad), "malformed", "{bad}");
        }
    }

    #[test]
    fn a_mac_in_the_list_is_read_as_strictly() {
        let id = key("a");
        let given = |mac: &str| {
            with(
                "given",
                &format!(r#"{{"copy":"{}","macs":[{mac}]}}"#, n("2")),
            )
        };
        let mac = |text: &str| Line::read(given(text).as_bytes());
        // What another version keeps about a Mac does not come along.
        let l = mac(&format!(
            r#"{{"id":"{id}","name":"Laptop","later":{{"a":1}}}}"#
        ))
        .unwrap();
        let What::Given(g) = l.what else { panic!() };
        assert_eq!((&*g.macs[0].id, &*g.macs[0].name), (&*id, "Laptop"));
        assert!(!g.macs[0].sign_off && g.macs[0].more.is_empty());
        for bad in [
            format!(r#"["{id}","Laptop",true]"#),
            format!(r#"{{"id":"{id}"}}"#),
            r#"{"id":"secret","name":"Laptop"}"#.into(),
            format!(r#"{{"id":"{id}","name":"Laptop","sign_off":false,"sign_off":true}}"#),
            format!(r#"{{"id":"{id}","name":"Laptop","sign_off":1}}"#),
        ] {
            assert_eq!(code(&given(&bad)), "malformed", "{bad}");
        }
    }

    #[test]
    fn a_mac_that_is_in_the_list_twice_is_there_once() {
        let mac = |id: &str, name: &str, sign_off| json!({ "id": key(id), "name": name, "sign_off": sign_off });
        let (yes, no) = (mac("a", "Laptop", true), mac("a", "Other", false));
        let studio = mac("b", "Studio", true);
        for (macs, may) in [
            (json!([yes, studio, no]), false),
            (json!([no, studio, yes]), false),
            (json!([yes, studio, yes]), true),
        ] {
            let body = json!({ "copy": n("2"), "macs": macs }).to_string();
            let What::Given(g) = Line::read(with("given", &body).as_bytes()).unwrap().what else {
                panic!("{body}")
            };
            let all: Vec<_> = g.macs.iter().map(|m| (&*m.id, m.sign_off)).collect();
            assert_eq!(all, [(&*key("a"), may), (&*key("b"), true)], "{body}");
        }
    }

    /// Whatever New would refuse for good, Old finds first.
    #[test]
    fn old_knows_whether_its_list_will_be_read() {
        let (good, id) = (given_of("2"), n("1"));
        assert!(good.arrives(&id));
        let with = |f: &dyn Fn(&mut Given)| {
            let mut g = good.clone();
            f(&mut g);
            g.arrives(&id)
        };
        // A name is no reason, and what only this Mac knows about another one is not said.
        assert!(with(&|g| g.macs[0].name = "\"\n\u{202e}".into()));
        assert!(with(&|g| {
            g.macs[0].more.insert("new".into(), json!(1));
        }));
        assert!(with(&|g| g.macs.clear()));
        assert!(!with(&|g| g.macs[0].id = "x".into()));
        assert!(!with(&|g| g.copy = "../x".into()));
        assert!(!with(&|g| g.macs.push(g.macs[0].clone())));
        assert!(!with(&|g| g.macs[0].name = "a".repeat(LINE)));
        assert!(!good.arrives("../x"));
    }

    #[test]
    fn a_wrong_number_or_sum_is_refused() {
        let bad_name = [
            "",
            "../1",
            &n("A"),
            &n("1")[1..],
            &format!("{}1", n("1")),
            &n("g"),
        ];
        let bad_sum = ["", &key("A"), &key("1")[1..], &n("1")];
        for (kind, body) in bodies() {
            for bad in bad_name {
                let l = json!({ "move": { "id": bad, kind: body } }).to_string();
                assert_eq!(code(&l), "malformed", "{l}");
            }
            for (field, all) in [("copy", &bad_name[..]), ("sha256", &bad_sum[..])] {
                for bad in all.iter().filter(|_| body.get(field).is_some()) {
                    let mut body = body.clone();
                    body[field] = json!(bad);
                    let l = with(kind, &body.to_string());
                    assert_eq!(code(&l), "malformed", "{l}");
                }
            }
        }
    }

    #[test]
    fn a_line_that_is_not_known_here_is_said_to_be_so() {
        for later in ["where", "two", "pick", "picked", "secret"] {
            assert_eq!(code(&with(later, "{}")), "unknown_kind");
        }
        // It names no move.
        assert_eq!(code(r#"{"move":{"where":{}}}"#), "unknown_kind");
        assert_eq!(code(r#"{"call":{}}"#), "unknown_kind");
    }

    #[test]
    fn a_line_has_an_end() {
        let mut l = line(What::Open).text();
        l.push_str(&" ".repeat(LINE - l.len()));
        assert!(Line::read(l.as_bytes()).is_ok());
        l.push(' ');
        assert_eq!(code(&l), "too_large");
        let yes = |more: usize| format!("{{\"still\":true}}{}", " ".repeat(LINE - 14 + more));
        let still = What::Still(whole("2", "5"));
        assert_eq!(
            Answer::read(&still, yes(0).as_bytes()),
            Some(Answer::Still(true))
        );
        assert_eq!(Answer::read(&still, yes(1).as_bytes()), None);
    }

    /// Something is wrong in every file, and what New says about it still fits into a line. It never becomes "nothing is wrong".
    #[test]
    fn many_sentences_become_few_and_never_none() {
        let wrong: Vec<_> = (0..5000).map(|_| "\"é\u{1b}[2J".repeat(500)).collect();
        let checked = |wrong| Checked {
            copy: n("2"),
            wrong,
            bytes: 0,
        };
        let text = line(What::Checked(checked(wrong.clone()))).text();
        let What::Checked(c) = Line::read(text.as_bytes()).unwrap().what else {
            panic!()
        };
        assert_eq!(c.wrong.len(), 101);
        assert_eq!(c.wrong[100], "And 4900 more");
        assert_eq!(c.wrong[0].chars().count(), 1000);
        assert!(!text.contains("\\u001b"));
        let said = Answer::Checked { wrong }.text();
        let heard = Answer::read(&What::Checked(c.clone()), said.as_bytes());
        assert_eq!(
            heard,
            Some(Answer::Checked {
                wrong: c.wrong.clone()
            })
        );
        // Nothing follows, because the copy never became whole. Old hears it all the same.
        let old = Standing::Of {
            other: key("c"),
            at: At::OldOpen { copy: Some(n("2")) },
        };
        let said = may(&line(What::Checked(c)), &key("c"), &old);
        assert_eq!(said, May::Do(Todo::Compare { decides: true }));
        // Nothing of it can be shown, and it still counts.
        let text = line(What::Checked(checked(vec!["\u{1b}".into()]))).text();
        let What::Checked(c) = Line::read(text.as_bytes()).unwrap().what else {
            panic!()
        };
        assert_eq!(c.wrong, [""]);
    }

    // ------------------------------------------------------------ the answers

    fn is_given(done: bool) -> IsGiven {
        let given = given_of("2");
        IsGiven { given, done }
    }

    fn every_word() -> Vec<Word> {
        let all = vec![
            Word::Open,
            Word::Over { undone: None },
            Word::Over {
                undone: Some(false),
            },
            Word::Over { undone: Some(true) },
            Word::Given(is_given(false)),
            Word::Given(is_given(true)),
            Word::Taking,
            Word::Done(done()),
            Word::GaveUp,
            Word::Waiting { copy: n("2") },
            Word::Unknown,
        ];
        // A new one does not compile here.
        for w in &all {
            match w {
                Word::Open | Word::Over { .. } | Word::Given(_) | Word::Taking | Word::Done(_) => {}
                Word::GaveUp | Word::Waiting { .. } | Word::Unknown => {}
            }
        }
        all
    }

    /// The good answers to a line.
    fn answers(to: &What) -> Vec<Answer> {
        match to {
            What::Open => vec![Answer::Open {
                host: "tower.local".into(),
            }],
            What::Offer(_) => vec![Answer::Offer],
            What::Fetch(_) => vec![Answer::Fetch { bytes: 7 }],
            What::Checked(_) => vec![
                Answer::Checked { wrong: vec![] },
                Answer::Checked {
                    wrong: vec!["A row is missing".into()],
                },
            ],
            What::Still(_) => vec![Answer::Still(true), Answer::Still(false)],
            What::Given(_) => vec![Answer::Given(true), Answer::Given(false)],
            What::How => every_word().into_iter().map(Answer::How).collect(),
        }
    }

    #[test]
    fn an_answer_counts_only_for_its_own_line() {
        let no = Answer::Refused {
            code: "no_copy".into(),
            text: "There is none. Nothing was done.".into(),
        };
        for to in every_line("2") {
            assert_eq!(Answer::read(&to, no.text().as_bytes()), Some(no.clone()));
            for other in every_line("2") {
                for a in answers(&other) {
                    let heard = Answer::read(&to, a.text().as_bytes());
                    let own = name(&to) == name(&other);
                    assert_eq!(heard, own.then_some(a), "{} {}", name(&to), name(&other));
                }
            }
        }
        // The words of a refusal are the same on both sides.
        let r = Refused::new(Code::NoCopy, "There is none");
        assert_eq!(Answer::read(&What::How, r.line().as_bytes()), Some(no));
    }

    #[test]
    fn old_says_that_it_is_done_only_to_how_and_only_once_it_has_written_it() {
        let said = |at| {
            let other = key("c");
            match may(&line(What::How), &key("c"), &Standing::Of { other, at }) {
                May::Say(a) => a.text(),
                no => panic!("{no:?}"),
            }
        };
        let read = |text: &str| Answer::read(&What::How, text.as_bytes());
        let is = |done| Some(Answer::How(Word::Given(is_given(done))));
        // Not yet: the field is missing, and that is how it is read.
        let not_yet = said(At::OldGiven(given_of("2")));
        assert!(!not_yet.contains("done"), "{not_yet}");
        assert_eq!(read(&not_yet), is(false));
        let done = said(At::OldDone(given_of("2")));
        assert!(done.contains(r#""done":true"#), "{done}");
        assert_eq!(read(&done), is(true));
        let no = done.replace(r#""done":true"#, r#""done":false"#);
        assert_eq!(read(&no), is(false));

        // The line `given` never has it, and there it means nothing.
        let given = line(What::Given(given_of("2")));
        assert!(!given.text().contains("done"));
        let with = given.text().replace(r#""copy""#, r#""done":true,"copy""#);
        assert!(with.contains("done"));
        assert_eq!(Line::read(with.as_bytes()).unwrap(), given);
    }

    #[test]
    fn what_was_not_agreed_is_a_silence() {
        let [open, _, offer, still, given, fetch, checked, how] =
            <[What; 8]>::try_from(every_line("2")).unwrap();
        let g = given_of("2");
        let (copy, mac) = (&g.copy, key("a"));
        for (to, bad) in [
            (&open, r#"{"open":{}}"#.into()),
            (&open, r#"{"open":["tower.local"]}"#.into()),
            (
                &open,
                r#"{"open":{"host":"tower.local","host":"b.local"}}"#.into(),
            ),
            (&open, r#"{"open":{"host":"example.com"}}"#.into()),
            (&offer, r#"{"offer":false}"#.into()),
            (&fetch, r#"{"fetch":{"bytes":-1}}"#.into()),
            (&checked, r#"{"checked":{}}"#.into()),
            (&checked, r#"{"checked":{"wrong":"no"}}"#.into()),
            (&still, r#"{"still":1}"#.into()),
            (&still, r#"{"still":true,"still":false}"#.into()),
            (&still, r#"{"still":true,"later":1}"#.into()),
            (&given, r#"{"given":null}"#.into()),
            (&given, r#"{"given":"true"}"#.into()),
            (&given, r#"{"given":tru"#.into()),
            (&given, r#"{"refused":["no_copy","x"]}"#.into()),
            (&given, r#"{"refused":{"code":"no_copy"}}"#.into()),
            (&how, r#"{"how":"over"}"#.into()),
            (&how, r#"{"how":{}}"#.into()),
            (&how, r#"{"how":{"over":null}}"#.into()),
            (&how, r#"{"how":{"over":[]}}"#.into()),
            (&how, r#"{"how":{"open":{},"over":{}}}"#.into()),
            (&how, r#"{"how":{"taken_back":{}}}"#.into()),
            (&how, r#"{"how":{"moved":{}}}"#.into()),
            (&how, r#"{"how":{"waiting":{}}}"#.into()),
            (&how, r#"{"how":{"waiting":{"copy":"../x"}}}"#.into()),
            (&how, r#"{"how":{"done":{}}}"#.into()),
            (
                &how,
                r#"{"how":{"done":{"tools":[["floor",null]],"macs":[]}}}"#.into(),
            ),
            (&how, r#"{"how":{"done":{"tools":[],"macs":["x"]}}}"#.into()),
            (&how, r#"{"how":{"given":{"copy":"x","macs":[]}}}"#.into()),
            (
                &how,
                format!(r#"{{"how":{{"given":{{"copy":"{copy}"}}}}}}"#),
            ),
            (
                &how,
                format!(r#"{{"how":{{"given":{{"copy":"{copy}","macs":[],"done":1}}}}}}"#),
            ),
            (
                &how,
                format!(r#"{{"how":{{"given":{{"copy":"{copy}","macs":[["{mac}","a",true]]}}}}}}"#),
            ),
            (
                &how,
                format!(
                    r#"{{"how":{{"given":{{"copy":"{copy}","macs":[{{"id":"x","name":"a"}}]}}}}}}"#
                ),
            ),
        ] as [(&What, String); 33]
        {
            assert_eq!(Answer::read(to, bad.as_bytes()), None, "{bad}");
        }
        // What a newer Millryte says besides is passed over.
        let more = Answer::read(&how, br#"{"how":{"over":{"later":1}}}"#);
        assert_eq!(more, Some(Answer::How(Word::Over { undone: None })));
        for (undone, text) in [
            (None, r#"{"how":{"over":{}}}"#),
            (Some(false), r#"{"how":{"over":{"undone":false}}}"#),
            (Some(true), r#"{"how":{"over":{"undone":true}}}"#),
        ] {
            let over = Answer::How(Word::Over { undone });
            assert_eq!(over.text(), text);
            assert_eq!(Answer::read(&how, text.as_bytes()), Some(over));
        }
        // Nothing that a terminal obeys.
        let no = Answer::read(&how, br#"{"refused":{"code":"x\u001b","text":"a\nb"}}"#);
        let is = |code: &str, text: &str| Answer::Refused {
            code: code.into(),
            text: text.into(),
        };
        assert_eq!(no, Some(is("x", "a b")));
    }
}
