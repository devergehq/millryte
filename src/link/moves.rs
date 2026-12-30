//! `moves.json`: one line for each step of a move of the records that this Mac has given or taken. Part 11 of docs/mac-agreement.md.
//!
//! **Its last line alone decides who has the records.** `mac.json` is what the programs read, and it follows from that line. A Mac that never
//! moved has no such file, and nothing here makes one.
//!
//! | | What is there | Then |
//! |---|---|---|
//! | 1 | It cannot be read, or has a kind of line that this version does not know | Nothing is given out |
//! | 2 | It is missing, but `mac.json` names a line, or an archive has the mark of a move | The same |
//! | 3 | `mac.json` names a line that is not in it: it is the older one of the two | The same |
//!
//! Only lines of this Mac count, by the id of its key. A copy on another Mac, or a Mac with a new key, has none.

use super::keep::{self, Book, Mac, Role, Said};
use super::wire::unhex;
use super::words;
use crate::old_records::Moved;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::io::{Error, Result};
use std::path::{Path, PathBuf};

const FORMAT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// This Mac begins to give its records away. Every stop leads back.
    Gives,
    /// They are the other Mac's. Every stop leads on.
    Given,
    /// The other one has said that it has them, and has tried its tools.
    Done,
    /// This Mac has gone back, and all is in its place.
    Undone,
    /// The records are this Mac's, and it is putting them in their places.
    Takes,
    /// This Mac will never take them. It ends one move and changes no role.
    GaveUp,
    /// This Mac has joined another one, without a move.
    Joined,
    /// This Mac uses its own records again, without a move.
    Records,
}

/// The other Mac of a line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub host: String,
}

/// A field that is not known here is passed over.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    /// The Mac that it belongs to.
    pub mac: String,
    pub kind: Kind,
    /// The id of the move.
    #[serde(rename = "move")]
    pub id: String,
    pub other: Peer,
    /// Which copy. The one of the trial has the same `id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<String>,
    /// Of the list of that copy, over its bytes as they are sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// The approved Macs. They do not stand in `mac.json`, because a joined Mac has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macs: Option<Vec<Mac>>,
    /// `gives`: where the records go. `takes`: where this Mac's own old ones are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    /// `undone`: the records that came back are those of the copy, each file of them. **Without it nobody has compared them, or they are not**, and
    /// then the copy on New can be the only good one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fits: bool,
}

/// For a move, a copy, or a change of the role. Never used again.
pub fn new_id() -> String {
    super::wire::hex(&super::number::random()[..16])
}

impl Line {
    /// Whether all is there that a line of this kind needs.
    fn is_whole(&self) -> bool {
        let copy = self.copy.is_some()
            && self.sha256.as_deref().is_some_and(|s| unhex(s).is_some())
            && self.macs.is_some();
        let needs = match self.kind {
            Kind::Gives | Kind::Takes => copy && self.archive.is_some(),
            Kind::Given => copy,
            Kind::GaveUp => self.copy.is_some(),
            Kind::Done | Kind::Undone | Kind::Joined | Kind::Records => true,
        };
        let ids = self.macs.iter().flatten().all(|m| unhex(&m.id).is_some());
        needs && ids && !self.id.is_empty() && unhex(&self.other.id).is_some()
    }
}

/// The field `line` in `mac.json`: the last line when that was written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Named {
    pub kind: Kind,
    #[serde(rename = "move")]
    pub id: String,
}

/// See `Moves::may_say`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Says {
    /// Each line of a move. Which one counts, `move_lines::may` decides.
    Lines,
    /// Its records are here now, and the user has taken it off the list. Or this Mac has given that move up. It may ask `how` that move stands,
    /// and nothing else, until it has confirmed the answer: without it, it would wait for good. See `At::NewWithoutOld`.
    OnlyHow,
}

/// The lines of this Mac, oldest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Moves {
    lines: Vec<Line>,
    /// This Mac has a new key, or none, and with the old one it had not finished a move, or nobody can tell. **Lines of the old id give no
    /// right, but they still forbid**: the folders can be half moved.
    unfinished: bool,
}

pub fn file(home: &Path) -> PathBuf {
    home.join("moves.json")
}

fn stop(why: &str) -> Error {
    keep::named(file(Path::new("")))(keep::bad(why))
}

/// The whole file, with what this version does not know: other fields, and lines of other Macs. `None`: there is no such file.
struct Whole {
    lines: Vec<Value>,
    /// All beside the lines.
    more: Map<String, Value>,
}

fn whole(home: &Path) -> Result<Option<Whole>> {
    let at = file(home);
    let Some(text) = keep::read(&at).map_err(keep::named(at))? else {
        return Ok(None);
    };
    let mut more: Map<String, Value> =
        serde_json::from_slice(&text).map_err(|e| stop(&e.to_string()))?;
    let format = more.get("format").and_then(Value::as_u64);
    if format.ok_or_else(|| stop("it does not say its format"))? != u64::from(FORMAT) {
        return Err(stop("it is from another version of Millryte"));
    }
    let Some(Value::Array(lines)) = more.remove("lines") else {
        return Err(stop("it has no lines"));
    };
    Ok(Some(Whole { lines, more }))
}

impl Whole {
    /// The lines of this Mac.
    fn of(&self, me: &str) -> Result<Moves> {
        let mut mine = vec![];
        for line in &self.lines {
            let mac = line.get("mac").and_then(Value::as_str);
            // Without it nobody knows whose it is, so it is not taken for another Mac's.
            if mac.ok_or_else(|| stop("a line does not say which Mac it belongs to"))? != me {
                continue;
            }
            let line = Line::deserialize(line).map_err(|e| stop(&e.to_string()))?;
            if !line.is_whole() {
                return Err(stop("a line is not as Millryte writes it"));
            }
            mine.push(line);
        }
        Ok(Moves {
            lines: mine,
            unfinished: false,
        })
    }

    /// Whether all further lines of a move fit in, too. **Asked before the first one**: once the records are given, no line may fail for its size.
    fn has_room(&self) -> Result<()> {
        let lines = serde_json::to_vec(&self.lines)?.len();
        let more = serde_json::to_vec(&self.more)?.len();
        match lines + more + ROOM > keep::LIMIT {
            true => Err(stop("it would be too large")),
            false => Ok(()),
        }
    }

    fn write(mut self, home: &Path) -> Result<()> {
        self.more.insert("lines".into(), Value::Array(self.lines));
        let text = serde_json::to_vec(&self.more)?;
        // What cannot be read again must not take the place of what can.
        if text.len() > keep::LIMIT {
            return Err(stop("it would be too large"));
        }
        let at = file(home);
        keep::write(&at, &text).map_err(keep::named(at))
    }
}

fn read(home: &Path, me: &str) -> Result<Option<Moves>> {
    whole(home)?.map(|w| w.of(me)).transpose()
}

// ---------------------------------------------------------------- one more line

/// Why a line is not certain to be on the disk.
#[derive(Debug)]
pub enum NotAdded {
    /// It is not there, and all is as before.
    No(Error),
    /// It can be there or not. **Nothing is given out and nobody hears of it**, until `make_sure` has an answer.
    Unsure(Error),
}

/// One list of Macs, which is no longer than a line to the other Mac, and some short lines.
const ROOM: usize = crate::across::asks::LINE + (64 << 10);

/// Whether a move can begin here. New asks it before it says yes to anything.
pub(super) fn has_room(home: &Path) -> Result<()> {
    whole(home)?.map_or(Ok(()), |w| w.has_room())
}

/// Adds `line` after all that is there, and reads it back. `known`: the lines that this app knows of. **If the file does not have just these,
/// nothing is written**: somebody has put another one there, and the new one would hide that.
pub(super) fn add(home: &Path, known: &Moves, line: &Line) -> std::result::Result<Moves, NotAdded> {
    let no = |why: &str| NotAdded::No(stop(why));
    if !line.is_whole() || known.lines.iter().any(|l| l.mac != line.mac) {
        return Err(no("the new line is not whole"));
    }
    let there = match whole(home).map_err(NotAdded::No)? {
        Some(w) => w,
        None if known.lines.is_empty() => Whole {
            lines: vec![],
            more: Map::from_iter([("format".into(), FORMAT.into())]),
        },
        None => return Err(no("it is missing")),
    };
    if there.of(&line.mac).map_err(NotAdded::No)?.lines != known.lines {
        return Err(no("it does not have the lines that this app knows"));
    }
    let mut there = there;
    let mut new = serde_json::to_value(line).map_err(|e| NotAdded::No(e.into()))?;
    // Only here, and no field of `Line`, so that nothing can send it or show it.
    if let Some(on) = keep::made_on(&line.mac) {
        new["made_on"] = on.into();
    }
    there.lines.push(new);
    if line.kind == Kind::Gives {
        there.has_room().map_err(NotAdded::No)?;
    }
    let written = there.write(home);
    let now = read(home, &line.mac).map(Option::unwrap_or_default);
    match (written, now) {
        (Ok(()), Ok(now)) if known.with(line) == now.lines => Ok(now),
        (Ok(()), Ok(_)) => Err(NotAdded::Unsure(stop("the new line is not in it"))),
        (Err(e), Ok(now)) if now.lines == known.lines => Err(NotAdded::No(e)),
        (Err(e), _) | (Ok(()), Err(e)) => Err(NotAdded::Unsure(e)),
    }
}

/// After `NotAdded::Unsure`, again and again until it is no error. `Some`: the line is on the disk now. `None`: it was never written.
pub(super) fn make_sure(home: &Path, known: &Moves, line: &Line) -> Result<Option<Moves>> {
    let there = whole(home)?;
    let now = match &there {
        Some(w) => w.of(&line.mac)?,
        None => Moves::default(),
    };
    if now.lines == known.lines {
        return Ok(None);
    }
    if now.lines != known.with(line) {
        return Err(stop("it does not have the lines that this app knows"));
    }
    // What can be read may only be in memory.
    there.map_or(Ok(()), |w| w.write(home))?;
    match read(home, &line.mac)? {
        Some(m) if m == now => Ok(Some(m)),
        _ => Err(stop("the new line is not in it")),
    }
}

/// Also if it cannot be read, or is a link.
pub fn is_there(home: &Path) -> Result<bool> {
    let at = file(home);
    let there = crate::old_records::there(&at).map_err(keep::named(at))?;
    Ok(there.is_some())
}

/// Rules 1 to 3. `me` is the id of this Mac's key, `named` the field `line` of its `mac.json`, and `marks` what its archives say. **An error means
/// that nobody knows whether this Mac has the records, so nothing is given out.**
pub fn load(home: &Path, me: &str, named: Option<&Named>, marks: &[Moved]) -> Result<Moves> {
    let Some(moves) = read(home, me)? else {
        if named.is_some() {
            return Err(stop("it is missing, and mac.json names a line of it"));
        }
        if marks.iter().any(|m| m.mac == me) {
            return Err(stop("it is missing, and records of this Mac have moved"));
        }
        return Ok(Moves::default());
    };
    match named {
        Some(n) if !moves.has(n) => Err(stop("it is older than mac.json")),
        _ => Ok(moves),
    }
}

/// For a joined Mac whose key is not the one of `old`, the id in its `mac.json`: what its lines still forbid.
pub fn of_old_id(home: &Path, old: &str, named: Option<Named>, marks: &[Moved]) -> Moves {
    let settled = load(home, old, named.as_ref(), marks).is_ok_and(|m| {
        m.last()
            .is_none_or(|l| matches!(l.kind, Kind::Done | Kind::Joined))
    });
    Moves {
        lines: vec![],
        unfinished: !settled,
    }
}

impl Moves {
    /// See the field. The way out is in a later version, so this is no reason against an update.
    pub fn is_unfinished(&self) -> bool {
        self.unfinished
    }

    fn with(&self, line: &Line) -> Vec<Line> {
        let mut all = self.lines.clone();
        all.push(line.clone());
        all
    }

    /// The newest line of that move. It says how the move stands here.
    pub fn of(&self, id: &str) -> Option<&Line> {
        self.lines.iter().rev().find(|l| l.id == id)
    }

    /// The line `given` of that move, also once it is done.
    pub fn given(&self, id: &str) -> Option<&Line> {
        let is = |l: &&Line| l.id == id && l.kind == Kind::Given;
        self.lines.iter().find(is)
    }

    /// Where Old's records went in that move.
    pub fn archive_of(&self, id: &str) -> Option<&str> {
        let is = |l: &&Line| l.id == id && l.kind == Kind::Gives;
        self.lines.iter().find(is)?.archive.as_deref()
    }

    /// The copies of moves that went back without it being known whether the records are still those of the copy. See `Line::fits`.
    pub fn unlike(&self) -> Vec<&str> {
        let back = |l: &&Line| l.kind == Kind::Undone && !l.fits;
        let gives = |id: &str| {
            let mut all = self.lines.iter();
            let l = all.find(|l| l.id == id && l.kind == Kind::Gives)?;
            l.copy.as_deref()
        };
        let all = self.lines.iter().filter(back);
        all.filter_map(|l| gives(&l.id)).collect()
    }

    /// The newest line in which that Mac was to give its records to this one.
    pub fn newest_with(&self, mac: &str) -> Option<&Line> {
        let came = |l: &&Line| matches!(l.kind, Kind::GaveUp | Kind::Takes) && l.other.id == mac;
        self.lines.iter().rev().find(came)
    }

    /// What `mac.json` has to say after the last line. `None`: it says that already. **Every step of a move and every start writes it with this, and
    /// nothing else decides it**, but for the end of `takes`: that one needs the folders in their places first.
    ///
    /// A list or a promise that is there stays as long as the role does.
    pub fn follows(&self, b: &Book) -> Option<Book> {
        let last = self.last()?;
        let mut new = b.clone();
        let named = b.line().ok().flatten() == Some(last.named());
        match last.kind {
            Kind::Takes if named && b.role == Role::Records => return None,
            Kind::Gives | Kind::Given | Kind::Done | Kind::Takes | Kind::Joined => {
                let to = b.records.as_ref().filter(|_| b.role == Role::Joined);
                if to.is_none_or(|r| r.id != last.other.id) {
                    new.is_joined_to(&last.other);
                }
                // `given` and `done` have none of their own.
                let of = |l: &&Line| l.id == last.id && l.archive.is_some();
                let with = self.lines.iter().rev().find(of);
                if let Some(a) = with.and_then(|l| l.archive.as_deref()) {
                    new.set_archive(a);
                }
            }
            Kind::Undone | Kind::Records => {
                if b.role == Role::Joined {
                    let of = |l: &&Line| l.id == last.id && l.kind == Kind::Gives;
                    let gave = self.lines.iter().rev().find(of);
                    new.has_records(gave.and_then(|l| l.macs.clone()).unwrap_or_default());
                }
            }
            Kind::GaveUp => return None,
        }
        new.set_line(&last.named());
        (new != *b).then_some(new)
    }

    /// This Mac has said that it still has a copy, and does not know yet what became of it: see `keep::Promised`. **One that cannot be read binds
    /// as well.** One of a move that has ended here is from an older `mac.json`.
    pub fn binds(&self, b: &Book) -> bool {
        match b.promised() {
            Ok(None) => false,
            Ok(Some(p)) => {
                let over = |l: &Line| matches!(l.kind, Kind::GaveUp | Kind::Takes);
                !self.lines.iter().any(|l| l.id == p.id && over(l))
            }
            Err(_) => b.role == Role::Joined,
        }
    }

    /// How the newest move ended here in which that Mac was to give its records to this one, if it still has to hear that. **Not the newest line
    /// of all:** one that has left it since has a line `records` with its name.
    fn owes(&self, b: &Book, mac: &str) -> Option<(&Line, Said)> {
        let came = |l: &&Line| matches!(l.kind, Kind::GaveUp | Kind::Takes) && l.other.id == mac;
        let last = self.lines.iter().rev().find(came)?;
        let said = match last.kind {
            Kind::GaveUp => Said::GaveUp,
            _ => Said::Done,
        };
        // One that is approved here is a joined Mac, and hears it as such.
        let approved = b.role == Role::Records && b.macs.iter().any(|m| m.id == mac)
            || self.macs().iter().any(|m| m.id == mac);
        let hears = said == Said::Done && approved;
        (!hears && !b.has_told(&last.id, said)).then_some((last, said))
    }

    /// The Macs that this one connects to only to tell them how a move ended, each with the id of that move. **Not the one that it has joined
    /// now**: that one hears it on the usual connection, and a second one from here would end the first.
    pub fn to_tell(&self, b: &Book) -> Vec<(String, Peer)> {
        let joined = b.records.as_ref().filter(|_| b.role == Role::Joined);
        let mut all: Vec<(String, Peer)> = vec![];
        for l in self.lines.iter().rev() {
            let to = &l.other;
            if joined.is_some_and(|r| r.id == to.id) || all.iter().any(|(_, p)| p.id == to.id) {
                continue;
            }
            if let Some((l, _)) = self.owes(b, &to.id) {
                all.push((l.id.clone(), l.other.clone()));
            }
        }
        all
    }

    /// The word that the other Mac of this move has to confirm, if it is still to hear one.
    pub fn still_to_say(&self, b: &Book, id: &str) -> Option<Said> {
        let mac = &self.of(id)?.other.id;
        let (line, said) = self.owes(b, mac)?;
        (line.id == id).then_some(said)
    }

    fn has(&self, n: &Named) -> bool {
        self.lines.iter().any(|l| l.kind == n.kind && l.id == n.id)
    }

    /// Whether `mac.json` says what follows from the last line. If not, it is an older one, or lost.
    pub fn fit(&self, b: Option<&Book>) -> Result<()> {
        let Some(last) = self.last() else {
            return Ok(());
        };
        let records = b.is_some_and(|b| b.role == Role::Records);
        let to = b.and_then(|b| b.records.as_ref());
        let joined = to.is_some_and(|r| r.id == last.other.id);
        let named = b.and_then(|b| b.line().ok()?) == Some(last.named());
        let fits = match last.kind {
            // Not before `mac.json` names it: an older `moves.json` would not be noticed.
            Kind::Given => joined && named,
            Kind::Gives | Kind::Done | Kind::Joined => joined,
            Kind::Takes => joined || records && named,
            Kind::Undone | Kind::Records => records,
            Kind::GaveUp => true,
        };
        if fits {
            Ok(())
        } else {
            Err(stop(
                "mac.json does not say what follows from its last line",
            ))
        }
    }

    /// The one that decides.
    pub fn last(&self) -> Option<&Line> {
        self.lines.iter().rev().find(|l| l.kind != Kind::GaveUp)
    }

    /// The records are being moved from or to this Mac. **Whoever acts on `joined` looks at this first:** the folders and answers here are not
    /// those of a Mac that has only joined another one.
    pub fn is_open(&self, b: &Book) -> bool {
        self.unfinished || self.open_with(b).is_some()
    }

    /// The other Mac of the move that is not over. **Old is `joined` from the line `gives` on**, so a question that asks for the role `records`
    /// would shut out the one Mac that it still has to talk to.
    pub fn open_with(&self, b: &Book) -> Option<&Peer> {
        let last = self.last()?;
        let open = match last.kind {
            Kind::Gives | Kind::Given => true,
            // Over only when `mac.json` was written after this line. An older one can say `records` too.
            Kind::Takes => b.role != Role::Records || b.line().ok().flatten() != Some(last.named()),
            // All is in its place, and `mac.json` could not be written: whoever joins another Mac now would leave the only records behind.
            Kind::Undone => b.role != Role::Records,
            Kind::Done | Kind::GaveUp | Kind::Joined | Kind::Records => false,
        };
        open.then_some(&last.other)
    }

    /// What that Mac may say here because of a move, **beside what it may as an approved Mac or as the one that this Mac has joined**. It gives no
    /// right to the records: that is `State::approved`.
    pub fn may_say(&self, b: &Book, mac: &str) -> Option<Says> {
        if self.open_with(b).is_some_and(|p| p.id == mac) {
            return Some(Says::Lines);
        }
        // Also after other moves since: that Mac may have been away all the time.
        let from = |l: &Line| l.kind == Kind::Takes && l.other.id == mac;
        let approved = b.role == Role::Records && b.macs.iter().any(|m| m.id == mac);
        if approved && self.lines.iter().any(from) {
            return Some(Says::Lines);
        }
        self.owes(b, mac).map(|_| Says::OnlyHow)
    }

    /// The Mac that this one gave its records to, if it has not had any since. Those in its archive are old.
    pub fn has_given(&self) -> Option<&Peer> {
        let last = self.last()?;
        matches!(last.kind, Kind::Given | Kind::Done).then_some(&last.other)
    }

    /// Why this Mac can neither join another one nor leave the one that it has joined.
    pub fn in_the_way(&self, b: Option<&Book>) -> Option<&'static str> {
        if self.unfinished {
            return Some(words::NOT_FINISHED);
        }
        b.is_some_and(|b| self.is_open(b) || self.binds(b))
            .then_some(words::NOT_WHILE_MOVING)
    }

    /// Whoever may connect to a joined Mac that gives its records to the one that it has joined, or gave them: its own Macs, and **the other one
    /// itself, whatever the list says**. Otherwise it could never hear `given`.
    pub fn let_in(&self) -> Vec<Mac> {
        let mut all = self.macs().to_vec();
        let Some(last) = self.last() else { return all };
        let gives = matches!(last.kind, Kind::Gives | Kind::Given | Kind::Done);
        if gives && all.iter().all(|m| m.id != last.other.id) {
            all.push(Mac {
                id: last.other.id.clone(),
                name: last.other.name.clone(),
                sign_off: false,
                more: Map::new(),
            });
        }
        all
    }

    /// The Macs that were approved here when the records began to move away. They ask here where the records are.
    pub fn macs(&self) -> &[Mac] {
        let Some(last) = self.last() else { return &[] };
        if !matches!(last.kind, Kind::Gives | Kind::Given | Kind::Done) {
            return &[];
        }
        // `done` has no list of its own.
        let of = |l: &&Line| l.id == last.id && l.macs.is_some();
        let with = self.lines.iter().rev().find(of);
        with.and_then(|l| l.macs.as_deref()).unwrap_or_default()
    }
}

impl Line {
    /// For a change of the role without a move: `b` is how it will be, and `was` how it is. **It names the Mac that is joined, or that is left.**
    pub fn of_role(b: &Book, was: Option<&Book>) -> Result<Line> {
        let (kind, to) = match b.role {
            Role::Joined => (Kind::Joined, b.records.as_ref()),
            Role::Records => (Kind::Records, was.and_then(|w| w.records.as_ref())),
        };
        let to = to.ok_or_else(|| keep::bad("no other Mac belongs to this change"))?;
        Ok(Line {
            mac: b.id.clone(),
            kind,
            id: new_id(),
            other: Peer {
                id: to.id.clone(),
                name: to.name.clone(),
                host: to.host.clone(),
            },
            copy: None,
            sha256: None,
            macs: None,
            archive: b.archive().map(Into::into),
            fits: false,
        })
    }

    pub fn named(&self) -> Named {
        Named {
            kind: self.kind,
            id: self.id.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn id(c: &str) -> String {
        c.repeat(64)
    }

    fn line(mac: &str, kind: &str, of: &str) -> Value {
        json!({ "mac": id(mac), "kind": kind, "move": of, "other": { "id": id("b"), "name": "Tower", "host": "tower.example" },
            "copy": "c1", "sha256": id("5"), "macs": [{ "id": id("b"), "name": "Tower" }], "archive": "20261229T000000.000Z" })
    }

    fn write(home: &Path, text: &str) {
        std::fs::write(file(home), text).unwrap();
        std::fs::set_permissions(file(home), PermissionsExt::from_mode(0o600)).unwrap();
    }

    fn with(lines: &[Value]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            &json!({ "format": 1, "lines": lines }).to_string(),
        );
        dir
    }

    fn named(kind: Kind, of: &str) -> Named {
        Named {
            kind,
            id: of.into(),
        }
    }

    fn why(home: &Path, n: Option<&Named>) -> String {
        load(home, &id("a"), n, &[]).unwrap_err().to_string()
    }

    #[test]
    fn a_mac_that_never_moved_has_no_file_and_gets_none() {
        let dir = tempfile::tempdir().unwrap();
        let moves = load(dir.path(), &id("a"), None, &[]).unwrap();
        assert_eq!((moves.last(), moves.macs()), (None, &[][..]));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn what_cannot_be_read_is_never_taken_for_no_move() {
        let good = json!({ "format": 1, "lines": [line("a", "given", "1")] }).to_string();
        let mut half = line("a", "given", "1");
        half.as_object_mut().unwrap().remove("macs");
        let mut nobodys = line("a", "given", "1");
        nobodys.as_object_mut().unwrap().remove("mac");
        let of = |l: Value| json!({ "format": 1, "lines": [l] }).to_string();
        for wrong in [
            String::new(),
            "{}".into(),
            good[..good.len() - 1].into(),
            good.replace("\"format\":1", "\"format\":2"),
            of(line("a", "takes_back", "1")),
            of(half),
            of(nobodys),
        ] {
            let dir = tempfile::tempdir().unwrap();
            write(dir.path(), &wrong);
            assert!(why(dir.path(), None).starts_with("moves.json: "), "{wrong}");
        }
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), &good);
        assert!(load(dir.path(), &id("a"), None, &[]).is_ok());
        std::fs::set_permissions(file(dir.path()), PermissionsExt::from_mode(0o644)).unwrap();
        assert!(why(dir.path(), None).contains("other users"));
    }

    #[test]
    fn a_lost_or_older_file_is_noticed_by_what_mac_json_names() {
        let given = named(Kind::Given, "1");
        let dir = tempfile::tempdir().unwrap();
        assert!(why(dir.path(), Some(&given)).contains("missing"));
        let dir = with(&[line("a", "gives", "1")]);
        assert!(why(dir.path(), Some(&given)).contains("older"));
        // The same kind of another move, and the same move with another kind, are other lines.
        let dir = with(&[line("a", "gives", "1"), line("a", "given", "2")]);
        assert!(why(dir.path(), Some(&given)).contains("older"));
        let dir = with(&[line("a", "gives", "1"), line("a", "given", "1")]);
        assert!(load(dir.path(), &id("a"), Some(&given), &[]).is_ok());
    }

    #[test]
    fn lines_of_another_mac_count_for_nothing_also_of_a_kind_that_is_not_known() {
        let dir = with(&[line("c", "given", "1"), line("c", "takes_back", "2")]);
        assert_eq!(
            load(dir.path(), &id("a"), None, &[]).unwrap(),
            Moves::default()
        );
    }

    #[test]
    fn a_move_that_was_given_up_is_passed_over() {
        let dir = with(&[line("a", "done", "1"), line("a", "gave_up", "2")]);
        let moves = load(dir.path(), &id("a"), None, &[]).unwrap();
        assert_eq!(moves.last().unwrap().named(), named(Kind::Done, "1"));
        assert_eq!(moves.has_given().unwrap().name, "Tower");
    }

    #[test]
    fn the_approved_macs_are_those_of_the_same_move() {
        let mut done = line("a", "done", "2");
        done.as_object_mut().unwrap().remove("macs");
        let mut given = line("a", "given", "2");
        given["macs"][0]["name"] = "Studio".into();
        let dir = with(&[line("a", "given", "1"), given, done]);
        let moves = load(dir.path(), &id("a"), None, &[]).unwrap();
        assert_eq!(moves.macs()[0].name, "Studio");
        let dir = with(&[line("a", "given", "1"), line("a", "takes", "2")]);
        assert!(load(dir.path(), &id("a"), None, &[])
            .unwrap()
            .macs()
            .is_empty());
    }

    #[test]
    fn the_other_mac_of_a_move_may_speak_about_it_and_one_that_was_taken_off_may_only_ask() {
        let says = |kinds: &[&str], role: &str, macs: Value, who: &str| {
            let lines: Vec<_> = kinds.iter().map(|k| line("a", k, "1")).collect();
            let moves = load(with(&lines).path(), &id("a"), None, &[]).unwrap();
            let mut b = json!({ "format": 1, "role": role, "id": id("a"), "name": "This", "macs": macs,
                "line": { "kind": kinds.last(), "move": "1" } });
            if role == "joined" {
                b["records"] = json!({ "id": id("b"), "name": "Tower", "host": "tower.example" });
            }
            moves.may_say(&serde_json::from_value(b).unwrap(), &id(who))
        };
        let old = json!([{ "id": id("b"), "name": "Tower" }]);
        for kinds in [&["gives"][..], &["gives", "given"], &["takes"]] {
            assert_eq!(says(kinds, "joined", json!([]), "b"), Some(Says::Lines));
            assert_eq!(says(kinds, "joined", json!([]), "c"), None);
        }
        // Finished on New: Old is on its list, or was taken off it.
        assert_eq!(says(&["takes"], "records", old, "b"), Some(Says::Lines));
        let off = json!([]);
        assert_eq!(
            says(&["takes"], "records", off.clone(), "b"),
            Some(Says::OnlyHow)
        );
        assert_eq!(says(&["takes"], "records", off, "c"), None);
        // Finished on Old: it has joined New, and that is enough.
        assert_eq!(
            says(&["gives", "given", "done"], "joined", json!([]), "b"),
            None
        );
    }

    #[test]
    fn lines_of_an_old_key_still_forbid_what_a_move_forbids() {
        let old = |lines: &[Value], n| of_old_id(with(lines).path(), &id("a"), n, &[]);
        assert!(!old(&[], None).is_unfinished());
        for (kind, settled) in [
            ("gives", false),
            ("given", false),
            ("done", true),
            ("undone", false),
            ("takes", false),
            ("joined", true),
            ("records", false),
        ] {
            let m = old(&[line("a", kind, "1")], None);
            assert_eq!(!m.is_unfinished(), settled, "{kind}");
            assert_eq!(m.last(), None, "it gives no right: {kind}");
        }
        // One that was given up is passed over, or this Mac could never join again.
        let m = old(&[line("a", "joined", "1"), line("a", "gave_up", "2")], None);
        assert!(!m.is_unfinished());
        assert!(!old(&[line("a", "gave_up", "2")], None).is_unfinished());
        // It cannot be read, or is lost.
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "{");
        assert!(of_old_id(dir.path(), &id("a"), None, &[]).is_unfinished());
        let dir = tempfile::tempdir().unwrap();
        let done = Some(named(Kind::Done, "1"));
        assert!(of_old_id(dir.path(), &id("a"), done, &[]).is_unfinished());
        // The file is lost, and a folder says that this Mac's records were about to move. A line that is there and named is none that is missing.
        let mark = |mac: &str| Moved {
            mac: id(mac),
            id: "1".into(),
            to: "Tower".into(),
            made_on: None,
        };
        let marked = |mac| of_old_id(dir.path(), &id("a"), None, &[mark(mac)]);
        assert!(marked("a").is_unfinished() && !marked("c").is_unfinished());
        let gave_up = Some(named(Kind::GaveUp, "2"));
        assert!(!old(&[line("a", "gave_up", "2")], gave_up).is_unfinished());
    }

    // ------------------------------------------------------------ one more line

    fn new(kind: Kind, of: &str) -> Line {
        let name = serde_json::to_value(kind).unwrap();
        Line::deserialize(line("a", name.as_str().unwrap(), of)).unwrap()
    }

    fn text(home: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(file(home)).unwrap()).unwrap()
    }

    fn known(home: &Path) -> Moves {
        load(home, &id("a"), None, &[]).unwrap()
    }

    #[test]
    fn a_new_line_comes_after_all_others_and_changes_none() {
        let mut strange = line("a", "gives", "1");
        strange["from_later"] = json!({ "x": [1, null] });
        let others = line("c", "takes_back", "9");
        let dir = tempfile::tempdir().unwrap();
        let before = json!({ "format": 1, "lines": [strange, others], "also": "stays" });
        write(dir.path(), &before.to_string());
        let now = add(dir.path(), &known(dir.path()), &new(Kind::Given, "1")).unwrap();
        assert_eq!(now, known(dir.path()));
        assert_eq!(now.last().unwrap().kind, Kind::Given);
        let after = text(dir.path());
        assert_eq!(after["also"], "stays");
        assert_eq!(after["lines"][0], before["lines"][0]);
        assert_eq!(after["lines"][1], before["lines"][1]);
        assert_eq!(after["lines"].as_array().unwrap().len(), 3);
    }

    /// The hardware is named in the file, and in nothing that this app has in its hands.
    #[test]
    fn each_line_says_which_hardware_it_is_from_and_only_the_file_has_that() {
        let dir = tempfile::tempdir().unwrap();
        let one = add(dir.path(), &Moves::default(), &new(Kind::Gives, "1")).unwrap();
        let two = add(dir.path(), &one, &new(Kind::Given, "1")).unwrap();
        let on = keep::made_on(&id("a")).unwrap();
        assert_ne!(Some(&on), keep::made_on(&id("b")).as_ref());
        for l in text(dir.path())["lines"].as_array().unwrap() {
            assert_eq!(l["made_on"], *on);
        }
        assert!(!format!("{two:?}").contains(&on));
        assert!(!serde_json::to_string(two.last().unwrap())
            .unwrap()
            .contains(&on));
    }

    #[test]
    fn nothing_is_written_from_less_than_was_read() {
        let of = |lines: &[Value]| known(with(lines).path());
        let (one, two) = (line("a", "gives", "1"), line("a", "given", "1"));
        let both = of(&[one.clone(), two.clone()]);
        let next = new(Kind::Done, "1");
        // A line is gone, another one has come, and the file is lost or cannot be read.
        for there in [&[one.clone()][..], &[one.clone(), two.clone(), two.clone()]] {
            let dir = with(there);
            let before = std::fs::read(file(dir.path())).unwrap();
            assert!(matches!(
                add(dir.path(), &both, &next),
                Err(NotAdded::No(_))
            ));
            assert_eq!(std::fs::read(file(dir.path())).unwrap(), before);
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            add(dir.path(), &both, &next),
            Err(NotAdded::No(_))
        ));
        assert!(!file(dir.path()).exists());
        write(dir.path(), "{");
        assert!(matches!(
            add(dir.path(), &both, &next),
            Err(NotAdded::No(_))
        ));
        assert_eq!(std::fs::read(file(dir.path())).unwrap(), b"{");
    }

    #[test]
    fn a_line_that_could_not_be_read_again_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let mut half = new(Kind::Given, "1");
        half.macs = None;
        assert!(matches!(
            add(dir.path(), &Moves::default(), &half),
            Err(NotAdded::No(_))
        ));
        let mut large = new(Kind::Given, "1");
        large.archive = Some("x".repeat(keep::LIMIT));
        assert!(matches!(
            add(dir.path(), &Moves::default(), &large),
            Err(NotAdded::No(_))
        ));
        assert!(!file(dir.path()).exists());
    }

    /// The next line would fit in, and those after it would not. After `given` that would be too late.
    #[test]
    fn a_move_begins_only_if_all_its_lines_fit_in() {
        let dir = with(&[]);
        assert!(has_room(dir.path()).is_ok());
        let more = "x".repeat(keep::LIMIT - ROOM);
        let text = json!({ "format": 1, "lines": [], "more": more }).to_string();
        write(dir.path(), &text);
        assert!(has_room(dir.path()).is_err());
        let none = Moves::default();
        let gives = new(Kind::Gives, "1");
        assert!(matches!(
            add(dir.path(), &none, &gives),
            Err(NotAdded::No(_))
        ));
        assert_eq!(std::fs::read(file(dir.path())).unwrap(), text.as_bytes());
        assert!(add(dir.path(), &none, &new(Kind::Takes, "1")).is_ok());
        // Without a file there is all the room.
        assert!(has_room(tempfile::tempdir().unwrap().path()).is_ok());
    }

    /// Before the new file is in its place nothing has happened. After it nobody can tell, until it was written through.
    #[test]
    fn after_an_error_it_is_known_whether_the_line_is_there() {
        let dir = with(&[line("a", "gives", "1")]);
        let old = known(dir.path());
        let next = new(Kind::Given, "1");
        keep::fails::BEFORE.set(true);
        assert!(matches!(add(dir.path(), &old, &next), Err(NotAdded::No(_))));
        assert_eq!(known(dir.path()), old);
        let before = std::fs::read(file(dir.path())).unwrap();

        keep::fails::NEXT.set(true);
        assert!(matches!(
            add(dir.path(), &old, &next),
            Err(NotAdded::Unsure(_))
        ));
        // It fails once more, and then not.
        keep::fails::NEXT.set(true);
        assert!(make_sure(dir.path(), &old, &next).is_err());
        let now = make_sure(dir.path(), &old, &next).unwrap().unwrap();
        assert_eq!(now.last().unwrap().kind, Kind::Given);

        // The older file is back.
        std::fs::write(file(dir.path()), before).unwrap();
        assert_eq!(make_sure(dir.path(), &old, &next).unwrap(), None);
    }

    // ------------------------------------------------------------ what the other Mac still has to hear

    fn book(role: &str, to: &str, macs: &[&str]) -> Book {
        let macs: Vec<_> = macs
            .iter()
            .map(|m| json!({ "id": id(m), "name": "Mac" }))
            .collect();
        let mut b =
            json!({ "format": 1, "role": role, "id": id("a"), "name": "This", "macs": macs });
        if role == "joined" {
            b["records"] = json!({ "id": id(to), "name": "Mac", "host": "mac.example" });
        }
        serde_json::from_value(b).unwrap()
    }

    fn from(mac: &str, kind: &str, of: &str) -> Value {
        let mut l = line("a", kind, of);
        l["other"]["id"] = id(mac).into();
        l
    }

    fn to_tell(lines: &[Value], b: &Book) -> Vec<String> {
        let all = known(with(lines).path()).to_tell(b);
        all.into_iter().map(|(of, _)| of).collect()
    }

    #[test]
    fn one_that_gave_up_and_left_tells_the_other_mac_until_it_is_confirmed() {
        // Leaving has a line of its own, with the name of the Mac that was left.
        let lines = [from("b", "gave_up", "1"), from("b", "records", "x")];
        let mut b = book("records", "", &[]);
        assert_eq!(to_tell(&lines, &b), ["1"]);
        let m = known(with(&lines).path());
        assert_eq!(m.may_say(&b, &id("b")), Some(Says::OnlyHow));
        assert_eq!(m.may_say(&b, &id("c")), None);
        // Joined to it still, or again: the usual connection says it.
        assert!(to_tell(&lines, &book("joined", "b", &[])).is_empty());
        assert_eq!(to_tell(&lines, &book("joined", "c", &[])), ["1"]);
        b.add_told("1", Said::GaveUp, None);
        assert!(to_tell(&lines, &b).is_empty());
        assert_eq!(m.may_say(&b, &id("b")), None);
    }

    #[test]
    fn after_a_move_only_a_mac_that_was_taken_off_the_list_is_told() {
        let lines = [from("b", "takes", "1")];
        assert!(to_tell(&lines, &book("records", "", &["b"])).is_empty());
        assert_eq!(to_tell(&lines, &book("records", "", &["c"])), ["1"]);
        let mut b = book("records", "", &["c"]);
        b.add_told("1", Said::Done, None);
        assert!(to_tell(&lines, &b).is_empty());
    }

    #[test]
    fn a_word_that_was_confirmed_counts_only_while_this_mac_would_say_just_that() {
        let mut b = book("records", "", &[]);
        b.add_told("1", Said::GaveUp, None);
        assert_eq!(to_tell(&[from("b", "takes", "1")], &b), ["1"]);
        // A word from a later version, and a field that is no list.
        for told in [
            json!([{ "move": "1", "said": "later" }]),
            json!("1"),
            json!([7]),
        ] {
            let mut b = book("records", "", &[]);
            b.more.insert("told".into(), told);
            assert_eq!(to_tell(&[from("b", "gave_up", "1")], &b), ["1"]);
            b.add_told("1", Said::GaveUp, None);
            assert!(to_tell(&[from("b", "gave_up", "1")], &b).is_empty());
        }
    }

    #[test]
    fn two_moves_of_two_macs_are_both_told_and_both_end() {
        let lines = [from("b", "gave_up", "1"), from("c", "gave_up", "2")];
        let mut b = book("records", "", &[]);
        assert_eq!(to_tell(&lines, &b), ["2", "1"]);
        b.add_told("2", Said::GaveUp, None);
        assert_eq!(to_tell(&lines, &b), ["1"]);
        b.add_told("1", Said::GaveUp, None);
        assert!(to_tell(&lines, &b).is_empty());
        // Of one Mac only the newest move counts.
        let lines = [from("b", "gave_up", "1"), from("b", "gave_up", "2")];
        assert_eq!(to_tell(&lines, &book("records", "", &[])), ["2"]);
    }

    #[test]
    fn a_promise_binds_until_the_move_has_ended_here_and_only_to_its_own_mac() {
        let p = |of: &str| keep::Promised {
            id: of.into(),
            copy: "c1".into(),
            other: id("b"),
        };
        let none = Moves::default();
        let mut b = book("joined", "b", &[]);
        assert_eq!(none.in_the_way(Some(&b)), None);
        b.set_promised(&p("1"));
        assert_eq!(none.in_the_way(Some(&b)), Some(words::NOT_WHILE_MOVING));
        // It is from an older mac.json.
        for kind in ["takes", "gave_up"] {
            assert!(
                !known(with(&[from("b", kind, "1")]).path()).binds(&b),
                "{kind}"
            );
            assert!(
                known(with(&[from("b", kind, "2")]).path()).binds(&b),
                "{kind}"
            );
        }
        // It has joined another Mac since, or has left.
        for mut b in [book("joined", "c", &[]), book("records", "", &[])] {
            b.set_promised(&p("1"));
            assert!(!none.binds(&b));
        }
        b.more.insert("promised".into(), json!(1));
        assert!(none.binds(&b), "one that cannot be read is no none");
        b.has_id(id("d"));
        assert!(!none.binds(&b));
    }
}
