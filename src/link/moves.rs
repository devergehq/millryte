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

use super::keep::{self, Book, Mac, Role};
use super::wire::unhex;
use super::words;
use crate::old_records::Moved;
use serde::{Deserialize, Serialize};
use serde_json::Value;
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
    /// Its records are here now, and the user has taken it off the list. It may ask `how` that move stands, and nothing else: without the answer
    /// it would wait for good. See `At::NewWithoutOld`.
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

/// `None`: there is no such file.
fn read(home: &Path, me: &str) -> Result<Option<Moves>> {
    #[derive(Deserialize)]
    struct Lines {
        format: u32,
        lines: Vec<Value>,
    }
    let at = file(home);
    let Some(text) = keep::read(&at).map_err(keep::named(at))? else {
        return Ok(None);
    };
    let all: Lines = serde_json::from_slice(&text).map_err(|e| stop(&e.to_string()))?;
    if all.format != FORMAT {
        return Err(stop("it is from another version of Millryte"));
    }
    let mut mine = vec![];
    for line in all.lines {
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
    Ok(Some(Moves {
        lines: mine,
        unfinished: false,
    }))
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
            Kind::Done | Kind::Undone | Kind::GaveUp | Kind::Joined | Kind::Records => false,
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
        if !self.lines.iter().any(from) {
            return None;
        }
        let approved = b.role == Role::Records && b.macs.iter().any(|m| m.id == mac);
        Some(if approved { Says::Lines } else { Says::OnlyHow })
    }

    /// The Macs that this one has to tell how a move ended although nothing else connects the two any more: the id of the move, and Old. Once for
    /// each of them, and for its newest line. **Never the Mac that this one has joined**: that one hears it on the usual connection, and a second
    /// one from here would end it.
    pub fn to_tell(&self, b: &Book) -> Vec<(String, Peer)> {
        let mut seen = vec![];
        let mut all = vec![];
        for l in self.lines.iter().rev() {
            let old = l.other.id.as_str();
            if old.is_empty() || seen.contains(&old) {
                continue;
            }
            seen.push(old);
            let joined = b.records.as_ref().is_some_and(|r| r.id == old);
            let off = b.role == Role::Records && b.macs.iter().all(|m| m.id != old);
            let tells = match l.kind {
                Kind::GaveUp => true,
                Kind::Takes => off,
                _ => false,
            };
            if tells && !joined {
                all.push((l.id.clone(), l.other.clone()));
            }
        }
        all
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
        b.is_some_and(|b| self.is_open(b))
            .then_some(words::NOT_WHILE_MOVING)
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
        };
        let marked = |mac| of_old_id(dir.path(), &id("a"), None, &[mark(mac)]);
        assert!(marked("a").is_unfinished() && !marked("c").is_unfinished());
        let gave_up = Some(named(Kind::GaveUp, "2"));
        assert!(!old(&[line("a", "gave_up", "2")], gave_up).is_unfinished());
    }
}
