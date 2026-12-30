//! The files of a copy of the records on their way to another Mac: part 11 of docs/mac-agreement.md (DEV-2006). "Old" gives them, "New"
//! fetches them.
//!
//! **Nothing here says that a copy is whole.** Only `moving::check_arrived` does, which hashes everything again and forces it to the disk.
//! So nothing is forced to the disk here, and before the first byte is written, the word of an earlier check is taken back.
//!
//! Nothing here knows who may fetch, or when. Whoever reads the first line of a stream looks at that, and hands the rest to `take_offer` or
//! `give`. Nobody does yet.

use crate::across::asks::{can_be_a_name, shown, LINE};
use crate::across::check::{Code, Refused};
use crate::across::folder::is_name;
use crate::across::link::Stream;
use crate::link::wire::unhex;
use crate::moving::{self, Seen, Sent, CALLS};
use crate::old_records::{clone, remove, there};
use crate::place::rename_to_new;
use crate::update::release::{sha256, sha256_of};
use crate::update::store;
use objc2_foundation::NSString;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Display;
use std::fs::{DirBuilder, File, OpenOptions, TryLockError};
use std::io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The most that one exchange brings: of a file, of the list, or of what New found. Part 1 has the same limit.
pub(crate) const PIECE: u64 = 64 << 20;
/// More than any disk has. Below it, no sum of sizes runs over.
const MOST: u64 = 1 << 60;
/// Files and folders of one copy, together. **Chosen, not measured.** Old looks at it, too, before it offers a copy.
const MANY: usize = 100_000;
/// If nothing arrives for so long, New asks again.
pub(crate) const STILL: Duration = Duration::from_secs(30);
/// The folder in a copy for files that are not whole yet, each named by its SHA-256. No tool has this name, so whoever looks at the records
/// in the copy never sees one.
const PARTS: &str = ".parts";
/// In there, for a moment: each name of the list with nothing in it.
const NAMES: &str = "names";
/// The longest part of a name, in UTF-16, as APFS counts, and the longest path in bytes. Both tried on macOS 26.
const PART: usize = 255;
const PATH: usize = 1023;

/// Why it did not go on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The link broke, or nothing came for too long. What has arrived stays, and the next `run` goes on there.
    Cut(String),
    /// This Mac could not write or read, as with a full disk. What was written stays, and the next `run` goes on there.
    Disk(String),
    /// Somebody else holds this copy, see `hold`. For a moment, or as long as another one fetches it.
    Busy,
    /// **The same would come again, so nobody tries it again by itself.** The other Mac said no or something that was not agreed, the link
    /// does not lead there any more, or this Mac cannot have such a list.
    Refused { code: String, text: String },
    /// This file is not the one in the list, also after it was fetched a second time, from its first byte on. It is deleted. The name is
    /// cleaned for showing.
    Wrong(String),
}

type Result<T> = std::result::Result<T, Stop>;

fn cut(e: impl Display) -> Stop {
    Stop::Cut(e.to_string())
}

fn disk(e: impl Display) -> Stop {
    Stop::Disk(e.to_string())
}

fn not_agreed() -> Stop {
    malformed("The other Mac said something that was not agreed")
}

fn malformed(why: impl Into<String>) -> Stop {
    Stop::Refused {
        code: "malformed".into(),
        text: why.into(),
    }
}

fn too_large() -> Stop {
    Stop::Refused {
        code: "too_large".into(),
        text: "The list of the files is too large".into(),
    }
}

/// The link gives no stream. Only `Unavailable` can be over by itself: the other Mac sleeps, or too much is on its way.
pub(crate) fn no_stream(no: Refused) -> Stop {
    match no.code {
        Code::Unavailable => cut(no.text),
        code => Stop::Refused {
            code: json!(code).as_str().unwrap_or_default().into(),
            text: no.text,
        },
    }
}

/// What stands under `offer`. The list follows the line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub copy: String,
    pub trial: bool,
    /// Of the list.
    pub bytes: u64,
    pub sha256: String,
}

/// What stands under `fetch`: a file by its number in the list, from this byte on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fetch {
    pub copy: String,
    pub file: usize,
    pub from: u64,
}

// ---------------------------------------------------------------- the list

/// What is in a copy. **There is none that was not checked**, on either Mac, so its names can only lead into the folder of the copy.
#[derive(Debug, Clone, PartialEq)]
pub struct List {
    sent: Sent,
    /// As it goes over the link. `ready.json` names the SHA-256 of the same bytes.
    text: Vec<u8>,
    /// By number, with the path from the folder of the copy.
    files: Vec<(String, Seen)>,
}

impl List {
    /// `tools` are those of this Mac. Both Macs have the same, so each has to be in the list, once. **One bad name, and there is no list.**
    pub fn new(sent: Sent, tools: &[&str]) -> std::result::Result<List, String> {
        if !is_name(&sent.id) || !is_name(&sent.copy) {
            return Err("The move or its copy has no proper number".into());
        }
        let mut has: Vec<_> = sent.records.iter().map(|r| r.tool.as_str()).collect();
        let mut tools = tools.to_vec();
        has.sort_unstable();
        tools.sort_unstable();
        if has != tools || sent.calls.tool != CALLS {
            return Err("The list does not have each tool once".into());
        }
        let (mut files, mut bytes, mut many) = (vec![], 0u64, 0);
        for r in sent.records.iter().chain([&sent.calls]) {
            let bad = |name: &str, why| format!("{}: the file {name:?} {why}", r.tool);
            // By the name that macOS compares: each folder as it is spelled, and `None` for a file.
            let mut all: BTreeMap<String, Option<&str>> = BTreeMap::new();
            for (name, seen) in &r.files {
                if !can_be_a_name(name) {
                    return Err(bad(name, "has a name that cannot be used"));
                }
                if name.split('/').any(|p| p.encode_utf16().count() > PART) {
                    return Err(bad(name, "has a name that is too long for macOS"));
                }
                let twice = || bad(name, "has the name of another one for macOS");
                for (end, _) in name.match_indices('/') {
                    let folder = Some(&name[..end]);
                    if *all.entry(for_macos(&name[..end])).or_insert(folder) != folder {
                        return Err(twice());
                    }
                }
                if all.insert(for_macos(name), None).is_some() {
                    return Err(twice());
                }
                // It becomes the name of a file, too.
                if unhex(&seen.sha256).is_none() {
                    return Err(bad(name, "has no proper SHA-256"));
                }
                let sum = bytes.checked_add(seen.bytes).filter(|s| *s <= MOST);
                bytes = sum.ok_or_else(|| bad(name, "is too large"))?;
                files.push((format!("{}/{name}", r.tool), seen.clone()));
                if many + all.len() > MANY {
                    let why = "The records have more files and folders than can be moved";
                    return Err(format!("{why}. The most is {MANY}"));
                }
            }
            many += all.len();
        }
        let text = serde_json::to_vec(&sent).map_err(|e| e.to_string())?;
        Ok(List { sent, text, files })
    }

    /// Old reads its own list from its disk again, after a restart. **It cannot be made anew**: it has what the running tools said. `sha256`
    /// is what was written down when the move was decided. If the file is not exactly that one, there is no list, for good.
    pub fn read(at: &Path, (id, copy): (&str, &str), sha256: &str, tools: &[&str]) -> Result<List> {
        let mut text = vec![];
        open_plain(OpenOptions::new().read(true), at)
            .and_then(|f| f.take(PIECE + 1).read_to_end(&mut text))
            .map_err(disk)?;
        if text.len() as u64 > PIECE {
            return Err(too_large());
        }
        List::from_text(text, (id, copy), sha256, tools).map_err(malformed)
    }

    /// The one place that reads a list, from the link or from the disk.
    fn from_text(
        text: Vec<u8>,
        (id, copy): (&str, &str),
        sha256: &str,
        tools: &[&str],
    ) -> std::result::Result<List, String> {
        let bad = |why: &str| Err(format!("The list of the files {why}"));
        if sha256_of(&*text).ok().as_deref() != Some(sha256) {
            return bad("is not the one that was offered");
        }
        let Ok(sent) = serde_json::from_slice::<Sent>(&text) else {
            return bad("cannot be read");
        };
        if sent.id != id || sent.copy != copy {
            return bad("is that of another copy");
        }
        let list = List::new(sent, tools)?;
        // Otherwise `ready.json` would name another SHA-256 than Old does, and something in the list would have been left out here.
        if list.text != text {
            return bad("is not written as agreed");
        }
        Ok(list)
    }

    /// As it goes over the link, and as Old writes it to its disk for `read`.
    pub fn text(&self) -> &[u8] {
        &self.text
    }

    /// Of `text`.
    pub fn sha256(&self) -> std::io::Result<String> {
        sha256_of(&*self.text)
    }

    pub fn sent(&self) -> &Sent {
        &self.sent
    }

    /// Where New puts this copy.
    pub fn folder(&self, home: &Path) -> PathBuf {
        home.join("incoming").join(&self.sent.copy)
    }
}

/// Two names that differ only in capitals, or in how an accent is written, are the same here. For names in ASCII that is all that macOS's
/// disks do. **They know more**, such as `\u{df}` and `ss`: that New asks its disk, see `different`.
fn for_macos(name: &str) -> String {
    let low = name.to_lowercase();
    if low.is_ascii() {
        return low;
    }
    let one_way = NSString::from_str(&low).decomposedStringWithCanonicalMapping();
    one_way.to_string()
}

// ---------------------------------------------------------------- what is said

fn say(to: &mut dyn Stream, line: &Value) -> std::io::Result<()> {
    to.write_all(format!("{line}\n").as_bytes())
}

/// What the other Mac answers under `kind`.
fn heard(from: &mut impl BufRead, kind: &str) -> Result<Value> {
    let mut line = vec![];
    let most = LINE as u64 + 1;
    Read::take(&mut *from, most)
        .read_until(b'\n', &mut line)
        .map_err(cut)?;
    if line.last() != Some(&b'\n') {
        return Err(match line.len() > LINE {
            true => not_agreed(),
            false => cut("The other Mac ended before it had answered"),
        });
    }
    let mut said: Value = serde_json::from_slice(&line).map_err(|_| not_agreed())?;
    if let Some(no) = said.get("refused") {
        let word = |w: &str| shown(no[w].as_str().unwrap_or_default());
        let (code, text) = (word("code"), word("text"));
        // As from the link: this one can be over by itself.
        return Err(match code == "unavailable" {
            true => cut(text),
            false => Stop::Refused { code, text },
        });
    }
    said.get_mut(kind).map(Value::take).ok_or_else(not_agreed)
}

/// Old says that there is a copy, and sends its list. `stream` is a new one.
pub fn offer(list: &List, trial: bool, stream: &mut dyn Stream) -> Result<()> {
    let offer = Offer {
        copy: list.sent.copy.clone(),
        trial,
        bytes: list.text.len() as u64,
        sha256: list.sha256().map_err(disk)?,
    };
    if offer.bytes > PIECE {
        return Err(too_large());
    }
    stream.limit(Some(STILL)).map_err(cut)?;
    // New may say no before it has read all of it, and then this fails. What it said counts.
    let line = json!({ "move": { "id": list.sent.id, "offer": offer } });
    let _ = say(stream, &line)
        .and_then(|()| stream.write_all(&list.text))
        .and_then(|()| stream.finish());
    match heard(&mut BufReader::new(stream), "offer")? {
        Value::Bool(true) => Ok(()),
        _ => Err(not_agreed()),
    }
}

/// New reads the list behind the line of an `offer`, and answers. **Nothing is written to the disk.** `id` is what the line says.
pub fn take_offer(
    id: &str,
    offer: &Offer,
    tools: &[&str],
    stream: &mut BufReader<Box<dyn Stream>>,
) -> std::result::Result<List, Refused> {
    // Also for the answer.
    let limited = stream.get_mut().limit(Some(STILL));
    let taken = limited
        .map_err(|_| not_arrived())
        .and_then(|()| read_list(id, offer, tools, stream));
    let to = stream.get_mut();
    // If this does not arrive, Old offers it again.
    let _ = match &taken {
        Ok(_) => say(&mut **to, &json!({ "offer": true })),
        Err(no) => to.write_all(format!("{}\n", no.line()).as_bytes()),
    }
    .and_then(|()| to.finish());
    taken
}

fn not_arrived() -> Refused {
    Refused::new(Code::Unavailable, "The list of the files did not arrive")
}

fn read_list(
    id: &str,
    offer: &Offer,
    tools: &[&str],
    from: &mut impl Read,
) -> std::result::Result<List, Refused> {
    let bad = |why: &str| Refused::new(Code::Malformed, why);
    if offer.bytes > PIECE {
        let why = "The list of the files is too large";
        return Err(Refused::new(Code::TooLarge, why));
    }
    let mut text = vec![];
    let read = from.take(offer.bytes).read_to_end(&mut text);
    if read.is_err() || text.len() as u64 != offer.bytes {
        return Err(not_arrived());
    }
    List::from_text(text, (id, &offer.copy), &offer.sha256, tools).map_err(|why| bad(&why))
}

// ---------------------------------------------------------------- Old gives a file

/// Old answers a `fetch` from the copy in `at`. **New names a number and never a path.** An error means that New did not get all of it, and
/// it will ask again. `false`: the copy is gone or has changed. Then New hears `no_copy`, which is for good, or `unavailable` if Old makes the
/// same copy `again`.
pub fn give(
    list: &List,
    at: &Path,
    ask: &Fetch,
    again: bool,
    stream: &mut dyn Stream,
) -> std::io::Result<bool> {
    give_piece(list, at, (ask, again), stream, PIECE)
}

fn give_piece(
    list: &List,
    at: &Path,
    (ask, again): (&Fetch, bool),
    to: &mut dyn Stream,
    piece: u64,
) -> std::io::Result<bool> {
    to.limit(Some(STILL))?;
    let whole = Cell::new(true);
    let not_whole = || {
        whole.set(false);
        match again {
            true => Code::Unavailable,
            false => Code::NoCopy,
        }
    };
    let open = || {
        let asked = list.files.get(ask.file);
        let asked = asked.filter(|(_, f)| ask.copy == list.sent.copy && ask.from < f.bytes);
        let why = "There is nothing like that in this copy";
        let (name, seen) = asked.ok_or_else(|| Refused::new(Code::Malformed, why))?;
        let no = |code, why| Refused::new(code, format!("The copy of {} {why}", shown(name)));
        let not_read = |e: std::io::Error| {
            // Gone, or no plain file any more. Anything else, such as too many open files, can be over by itself.
            let code = match e.raw_os_error() {
                Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP) => not_whole(),
                _ => Code::Unavailable,
            };
            no(code, format!("cannot be read there: {e}"))
        };
        let mut file =
            open_plain(OpenOptions::new().read(true), &at.join(name)).map_err(not_read)?;
        if file.metadata().map_err(not_read)?.len() != seen.bytes {
            return Err(no(not_whole(), "has changed there".into()));
        }
        file.seek(SeekFrom::Start(ask.from)).map_err(not_read)?;
        Ok((file, piece.min(seen.bytes - ask.from)))
    };
    match open() {
        Err(no) => to.write_all(format!("{}\n", no.line()).as_bytes())?,
        Ok((file, bytes)) => {
            say(to, &json!({ "fetch": { "bytes": bytes } }))?;
            if std::io::copy(&mut file.take(bytes), to)? != bytes {
                return Err(ErrorKind::UnexpectedEof.into());
            }
        }
    }
    to.finish()?;
    Ok(whole.get())
}

/// Never through a link.
fn open_plain(how: &mut OpenOptions, at: &Path) -> std::io::Result<File> {
    how.mode(0o600).custom_flags(libc::O_NOFOLLOW).open(at)
}

// ---------------------------------------------------------------- New fetches them

/// Hears of each step once it is done. For the tests, in which one can also fail.
type Step<'a> = &'a dyn Fn(&str) -> std::io::Result<()>;

/// Gives a new stream to Old, or says why there is none now.
type Open<'a> = &'a mut dyn FnMut() -> std::result::Result<Box<dyn Stream>, Refused>;

/// The lock on one copy, on New. It is on the folder of the copy, which stays as long as the copy does, and ends with this or with the app.
pub struct Held(File);

impl Drop for Held {
    fn drop(&mut self) {
        // Closing it is not enough: a program that another thread starts just now has it open, too, for a moment.
        let _ = self.0.unlock();
    }
}

/// Takes the lock on the copy in `at`, or says at once that somebody has it. **While it is held, nobody else fetches into this copy or
/// takes its `ready.json` away.** So whoever takes over the records holds it from the look at `ready.json` until that is on the disk.
/// `moving::check_arrived` does not take it: whoever calls that holds it, too.
pub fn hold(at: &Path) -> Result<Held> {
    let folder = open_plain(OpenOptions::new().read(true), at).map_err(disk)?;
    lock(folder, at)
}

/// `folder` was opened at `at`.
fn lock(folder: File, at: &Path) -> Result<Held> {
    folder.try_lock().map_err(|e| match e {
        TryLockError::WouldBlock => Stop::Busy,
        TryLockError::Error(e) => disk(e),
    })?;
    let held = Held(folder);
    // It can have been deleted between the two, and made anew.
    let mine = held.0.metadata().map_err(disk)?;
    match there(at).map_err(disk)? {
        Some(m) if (m.dev(), m.ino()) == (mine.dev(), mine.ino()) => Ok(held),
        _ => Err(Stop::Busy),
    }
}

/// The list of a copy on New, and beside it what was offered.
const LIST: &str = "list.json";
pub(crate) const OFFERED: &str = "offer.json";

/// What New has written down about a copy that it was offered, in the folder of that copy. **It says nothing about what has arrived.**
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offered {
    /// The move.
    pub id: String,
    pub copy: String,
    pub trial: bool,
    /// Of the list.
    pub sha256: String,
}

impl Offered {
    /// The list that belongs to it, from the disk.
    pub fn list(&self, at: &Path, tools: &[&str]) -> Result<List> {
        List::read(&at.join(LIST), (&self.id, &self.copy), &self.sha256, tools)
    }
}

/// `None`: nothing is written there, or it is damaged. **Then the copy counts as the trial's**, and nobody takes over with it. That is never a
/// reason to delete it: it can be the only one. An error means that it cannot be read just now, so nobody knows.
pub fn offered(at: &Path) -> std::io::Result<Option<Offered>> {
    let mut text = vec![];
    let file = match open_plain(OpenOptions::new().read(true), &at.join(OFFERED)) {
        Ok(file) => file,
        Err(e) => {
            return match e.raw_os_error() {
                Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP) => Ok(None),
                _ => Err(e),
            }
        }
    };
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    file.take(LINE as u64).read_to_end(&mut text)?;
    let said = serde_json::from_slice::<Offered>(&text).ok();
    // Not that of another copy, should somebody have moved the folder.
    Ok(said.filter(|o| at.file_name().is_some_and(|name| name == o.copy.as_str())))
}

/// Writes down on New what was offered: the list first, and what it is last. Both are on the disk when this returns.
///
/// **The same offer can come again while its files are being fetched.** Then all of it is there already, and nothing is touched or waited for.
pub fn note(home: &Path, list: &List, trial: bool) -> Result<()> {
    let at = list.folder(home);
    let new = Offered {
        id: list.sent.id.clone(),
        copy: list.sent.copy.clone(),
        trial,
        sha256: list.sha256().map_err(disk)?,
    };
    if let Some(was) = offered(&at).map_err(disk)? {
        if was != new {
            return Err(malformed("This copy was offered before as another one"));
        }
        if is_list(&at, &new.sha256) {
            return Ok(());
        }
    }
    for folder in [home.join("incoming"), at.clone()] {
        if there(&folder).map_err(disk)?.is_some_and(|m| !m.is_dir()) {
            let folder = shown(&folder.to_string_lossy());
            return Err(disk(format!("{folder} is not a folder")));
        }
    }
    store::folder(&at).map_err(disk)?;
    let _held = hold(&at)?;
    let text = serde_json::to_vec(&new).map_err(disk)?;
    write_whole(&at, LIST, &list.text).map_err(disk)?;
    write_whole(&at, OFFERED, &text).map_err(disk)
}

fn is_list(at: &Path, sum: &str) -> bool {
    let at = at.join(LIST);
    matches!(length(&at), Ok(Some(_))) && sha256(&at).is_ok_and(|s| s == sum)
}

/// All of it or nothing, and on the disk.
fn write_whole(folder: &Path, name: &str, text: &[u8]) -> std::io::Result<()> {
    let new = folder.join(format!("{name}.new"));
    // Left by an app that was killed.
    remove(&new)?;
    let mut file = open_plain(OpenOptions::new().write(true).create_new(true), &new)?;
    file.write_all(text)?;
    file.sync_all()?;
    std::fs::rename(&new, folder.join(name))?;
    File::open(folder)?.sync_all()
}

/// The other copies of this move on New, for `Fetching::begin`. One that cannot be read is left out: its files are fetched again.
pub fn earlier(home: &Path, of: &Offered) -> Vec<PathBuf> {
    let all = std::fs::read_dir(home.join("incoming"));
    let all = all.into_iter().flatten().flatten().map(|e| e.path());
    all.filter(|at| {
        let other = offered(at).ok().flatten();
        other.is_some_and(|o| o.id == of.id && o.copy != of.copy)
    })
    .collect()
}

/// Whether a file of the list belongs to one of these tools. `None`: to all of the copy.
fn wanted(only: Option<&[String]>, name: &str) -> bool {
    let tool = name.split('/').next().unwrap_or_default();
    only.is_none_or(|tools| tools.iter().any(|t| t == tool))
}

/// Asks the disk whether each name of the list is one of its own there: makes them all in `at`, empty, and deletes them again.
fn different(list: &List, only: Option<&[String]>, at: &Path) -> Result<()> {
    // From an app that was killed.
    remove(at).map_err(disk)?;
    // `List::new` has compared these as the disk does.
    if list.files.iter().all(|(name, _)| name.is_ascii()) {
        return Ok(());
    }
    store::folder(at).map_err(disk)?;
    let mut folders = HashSet::new();
    for (name, _) in list.files.iter().filter(|(name, _)| wanted(only, name)) {
        let new = |made: std::io::Result<()>| match made {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(one_for_macos(name)),
            made => made.map_err(disk),
        };
        for (end, _) in name.match_indices('/') {
            if folders.insert(&name[..end]) {
                new(DirBuilder::new().create(at.join(&name[..end])))?;
            }
        }
        new(File::create_new(at.join(name)).map(drop))?;
    }
    remove(at).map_err(disk)
}

fn one_for_macos(name: &str) -> Stop {
    let name = shown(name);
    malformed(format!("{name} has the name of another file for this Mac"))
}

/// New's side of one copy, while it arrives. **Only one at a time for each copy**: after a break, the one before could still be writing.
pub struct Fetching<'a> {
    list: &'a List,
    at: PathBuf,
    earlier: &'a [PathBuf],
    /// Only the files of these tools.
    only: Option<&'a [String]>,
    /// The files before this one are in their places.
    next: usize,
    /// Those files, by their numbers on the disk.
    placed: HashSet<u64>,
    piece: u64,
    step: Step<'a>,
    _held: Held,
}

/// Whether this is a plain file with this content.
fn is(at: &Path, seen: &Seen) -> std::io::Result<bool> {
    Ok(length(at)? == Some(seen.bytes) && sha256(at)? == seen.sha256)
}

/// Of a plain file.
fn length(at: &Path) -> std::io::Result<Option<u64>> {
    Ok(there(at)?.filter(|m| m.is_file()).map(|m| m.len()))
}

/// How many bytes of a file still need room. By the lengths alone, so it is a guess: **whether a file counts, its SHA-256 says.**
fn to_come(at: &Path, earlier: &[PathBuf], name: &str, seen: &Seen) -> std::io::Result<u64> {
    for folder in earlier.iter().map(PathBuf::as_path).chain([at]) {
        if length(&folder.join(name))? == Some(seen.bytes) {
            return Ok(0);
        }
    }
    let has = length(&at.join(PARTS).join(&seen.sha256))?.unwrap_or(0);
    Ok(seen.bytes.saturating_sub(has))
}

impl<'a> Fetching<'a> {
    /// `home` is Millryte's folder. `earlier` are the folders of earlier copies of the same move: a file that one of them has in the same
    /// place with the same SHA-256 is not fetched again.
    ///
    /// From here on the copy does not count as checked. It is held until this ends, see `hold`.
    pub fn begin(home: &Path, list: &'a List, earlier: &'a [PathBuf]) -> Result<Fetching<'a>> {
        Fetching::with(home, list, (earlier, None), PIECE, &|_| Ok(()))
    }

    /// Fetches only the folders of these tools, or `CALLS`, again, once this Mac has taken the records. **The others are in their places already**, and what
    /// lies in the copy instead of them is no part of it any more, so nothing there is looked at or changed.
    ///
    /// `ready.json` stays: it says what was checked before the records were taken, and `moving::check_arrived` does not fit any more. Whoever
    /// asked for these looks at the files.
    pub fn only(home: &Path, list: &'a List, tools: &'a [String]) -> Result<Fetching<'a>> {
        // `calls.db` is no tool, and its rows can be the part that is missing.
        let has = |t: &String| t == CALLS || list.sent.records.iter().any(|r| r.tool == *t);
        if tools.is_empty() || !tools.iter().all(has) {
            return Err(malformed("The list does not have these tools"));
        }
        Fetching::with(home, list, (&[], Some(tools)), PIECE, &|_| Ok(()))
    }

    fn with(
        home: &Path,
        list: &'a List,
        (earlier, only): (&'a [PathBuf], Option<&'a [String]>),
        piece: u64,
        step: Step<'a>,
    ) -> Result<Fetching<'a>> {
        let at = list.folder(home);
        let files = || list.files.iter().filter(|(name, _)| wanted(only, name));
        let names = files().map(|(name, _)| name.as_str());
        for name in names.chain([PARTS]) {
            let mut on_the_way = home.to_path_buf();
            for part in ["incoming", &list.sent.copy]
                .into_iter()
                .chain(name.split('/'))
            {
                on_the_way.push(part);
                match there(&on_the_way).map_err(disk)? {
                    None => break,
                    Some(m) if m.is_symlink() => {
                        let link = shown(&on_the_way.to_string_lossy());
                        return Err(disk(format!("{link} is a link")));
                    }
                    _ => {}
                }
            }
            // The longest that is ever made of it, for a moment, in `different`.
            let longest = at.join(PARTS).join(NAMES).join(name);
            if longest.as_os_str().len() > PATH {
                let name = shown(name);
                return Err(malformed(format!("The path of {name} is too long here")));
            }
        }
        let mut missing = 0;
        for (name, seen) in files() {
            missing += to_come(&at, earlier, name, seen).map_err(disk)?;
        }
        if missing > 0 {
            store::room(home, missing).map_err(disk)?;
        }
        store::folder(&at).map_err(disk)?;
        step("folder").map_err(disk)?;
        let held = hold(&at)?;
        if only.is_none() {
            moving::not_ready(&at).map_err(disk)?;
            step("not ready").map_err(disk)?;
        }
        let parts = at.join(PARTS);
        store::folder(&parts).map_err(disk)?;
        different(list, only, &parts.join(NAMES))?;
        step("names").map_err(disk)?;
        // Also for a tool without records: whoever looks at the copy opens the folder of each.
        let all = list.sent.records.iter().chain([&list.sent.calls]);
        for r in all.filter(|r| wanted(only, &r.tool)) {
            store::folder(&at.join(&r.tool)).map_err(disk)?;
        }
        Ok(Fetching {
            list,
            at,
            earlier,
            only,
            next: 0,
            placed: HashSet::new(),
            piece,
            step,
            _held: held,
        })
    }

    /// Fetches what is missing. **After an error it can be called again and goes on**, at the byte that it has: with this, or with a new one
    /// after a restart. If it ends well, each file is there with its SHA-256.
    pub fn run(&mut self, open: Open) -> Result<()> {
        let list = self.list;
        while let Some((name, seen)) = list.files.get(self.next) {
            // Its number stays the one in the list: Old knows no other.
            if wanted(self.only, name) {
                let placed = self.one(name, seen, open)?;
                self.placed.insert(placed);
            }
            self.next += 1;
        }
        remove(&self.at.join(PARTS)).map_err(disk)?;
        self.did("all there")
    }

    fn did(&self, step: &str) -> Result<()> {
        (self.step)(step).map_err(disk)
    }

    /// Gives the number that the file has on the disk.
    fn one(&self, name: &str, seen: &Seen, open: Open) -> Result<u64> {
        let to = self.at.join(name);
        let part = self.at.join(PARTS).join(&seen.sha256);
        if let Some(m) = there(&to).map_err(disk)? {
            // Whatever the disk has said to the names before.
            if self.placed.contains(&m.ino()) {
                return Err(one_for_macos(name));
            }
            if is(&to, seen).map_err(disk)? {
                return Ok(m.ino());
            }
            std::fs::remove_file(&to).map_err(disk)?;
        }
        if there(&part).map_err(disk)?.is_none() {
            for from in self.earlier.iter().map(|e| e.join(name)) {
                // If it cannot be read or cloned, it is fetched.
                if is(&from, seen).unwrap_or(false) && clone(&from, &part).is_ok() {
                    break;
                }
            }
            self.did("looked at earlier copies")?;
        }
        // After a power cut, a part can have its length and not its content. So a wrong one gets a second try, from the first byte on.
        if !self.whole(&part, seen, open)? && !self.whole(&part, seen, open)? {
            return Err(Stop::Wrong(shown(name)));
        }
        self.did("compared")?;
        store::folder(to.parent().unwrap_or(&self.at)).map_err(disk)?;
        rename_to_new(&part, &to).map_err(disk)?;
        self.did("in its place")?;
        Ok(std::fs::symlink_metadata(&to).map_err(disk)?.ino())
    }

    /// Fetches what is missing in `part`. If it is not the right file then, it is deleted.
    fn whole(&self, part: &Path, seen: &Seen, open: Open) -> Result<bool> {
        let mut file =
            open_plain(OpenOptions::new().append(true).create(true), part).map_err(disk)?;
        self.did("part open")?;
        let mut has = file.metadata().map_err(disk)?.len();
        while has < seen.bytes {
            let most = self.piece.min(seen.bytes - has);
            // Other programs fill the disk, too.
            store::room(&self.at, most).map_err(disk)?;
            has += self.piece_of((has, most), &mut file, open)?;
            self.did("piece")?;
        }
        let right = is(part, seen).map_err(disk)?;
        if !right {
            std::fs::remove_file(part).map_err(disk)?;
        }
        Ok(right)
    }

    /// One exchange: at most `most` bytes from the byte `from` on, to the end of `file`. Gives how many came.
    fn piece_of(&self, (from, most): (u64, u64), file: &mut File, open: Open) -> Result<u64> {
        let mut stream = open().map_err(no_stream)?;
        stream.limit(Some(STILL)).map_err(cut)?;
        let ask = Fetch {
            copy: self.list.sent.copy.clone(),
            file: self.next,
            from,
        };
        // If this fails, Old can have said why.
        let line = json!({ "move": { "id": self.list.sent.id, "fetch": ask } });
        let _ = say(&mut *stream, &line).and_then(|()| stream.finish());
        let mut stream = BufReader::new(stream);
        let bytes = heard(&mut stream, "fetch")?["bytes"].as_u64();
        let bytes = bytes
            .filter(|b| (1..=most).contains(b))
            .ok_or_else(not_agreed)?;
        let (mut left, mut some) = (bytes, vec![0; 1 << 16]);
        while left > 0 {
            let most = some.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            match stream.read(&mut some[..most]) {
                Ok(0) => return Err(cut("The other Mac ended in the middle of a file")),
                Ok(n) => {
                    file.write_all(&some[..n]).map_err(disk)?;
                    self.did("some written")?;
                    left -= n as u64;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(cut(e)),
            }
        }
        Ok(bytes)
    }
}

/// A link that breaks after any byte, in place of the one between two Macs. For every exchange in which one side says something and the
/// other one answers.
#[cfg(test)]
pub(crate) mod stand_in {
    use crate::across::link::Stream;
    use std::io::{Cursor, ErrorKind, Read, Result, Write};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// What one read brings at most.
    const READ: usize = 37;

    /// One end of a stream without another one: what can be read from it, and what was written.
    /// Who reads or writes has to have set a limit before.
    pub struct End {
        hears: Cursor<Vec<u8>>,
        pub said: Arc<Mutex<Vec<u8>>>,
        limited: bool,
    }

    impl End {
        pub fn new(hears: &[u8]) -> End {
            End {
                hears: Cursor::new(hears.into()),
                said: Arc::default(),
                limited: false,
            }
        }
    }

    impl Read for End {
        fn read(&mut self, to: &mut [u8]) -> Result<usize> {
            assert!(self.limited, "it could wait for good");
            self.hears.read(to)
        }
    }
    impl Write for End {
        fn write(&mut self, some: &[u8]) -> Result<usize> {
            assert!(self.limited, "it could wait for good");
            self.said.lock().unwrap().write(some)
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }
    impl Stream for End {
        fn finish(&mut self) -> Result<()> {
            Ok(())
        }
        fn limit(&mut self, limit: Option<Duration>) -> Result<()> {
            self.limited = limit.is_some();
            Ok(())
        }
        fn gone(&mut self) -> bool {
            false
        }
    }

    /// What has passed. Shared by all streams of one link.
    #[derive(Debug, Default)]
    pub struct Passed {
        /// Bytes until it breaks, in both directions together. `None`: never.
        pub left: Option<usize>,
        /// Where a message began or ended, in bytes from the start.
        pub edges: Vec<usize>,
        pub all: usize,
        /// Bytes behind the first line of an answer.
        pub behind: usize,
    }

    #[derive(Debug, Default)]
    pub struct Link(pub Mutex<Passed>);

    impl Link {
        /// From now on, it breaks after so many bytes, and counts anew.
        pub fn breaks_after(&self, left: Option<usize>) {
            *self.0.lock().unwrap() = Passed {
                left,
                ..Passed::default()
            };
        }
        /// How many of so many bytes still pass.
        fn pass(&self, n: usize) -> Result<usize> {
            let mut link = self.0.lock().unwrap();
            let n = link.left.map_or(n, |left| left.min(n));
            if n == 0 {
                return Err(ErrorKind::ConnectionReset.into());
            }
            link.left = link.left.map(|left| left - n);
            link.all += n;
            Ok(n)
        }
        fn edge(&self) {
            let mut link = self.0.lock().unwrap();
            let at = link.all;
            link.edges.push(at);
        }
    }

    /// What the other side says to all that was said to it. `None`: that was not whole yet.
    pub type Answers = Arc<dyn Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync>;

    /// This side's end of a stream. The other side answers as soon as this one reads.
    pub struct Wire {
        link: Arc<Link>,
        answers: Answers,
        said: Vec<u8>,
        /// The answer, and how long its first line is.
        hears: Option<(Cursor<Vec<u8>>, usize)>,
    }

    impl Wire {
        pub fn new(link: Arc<Link>, answers: Answers) -> Wire {
            Wire {
                link,
                answers,
                said: vec![],
                hears: None,
            }
        }
    }

    impl Write for Wire {
        fn write(&mut self, some: &[u8]) -> Result<usize> {
            let n = self.link.pass(some.len())?;
            self.said.extend(&some[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }
    impl Read for Wire {
        fn read(&mut self, to: &mut [u8]) -> Result<usize> {
            if self.hears.is_none() {
                let hears = (self.answers)(&self.said).ok_or(ErrorKind::ConnectionReset)?;
                let line = hears.iter().position(|b| *b == b'\n');
                self.link.edge();
                self.hears = Some((Cursor::new(hears), line.map_or(0, |n| n + 1)));
            }
            let (hears, line) = self.hears.as_mut().unwrap();
            let (at, line) = (hears.position() as usize, *line);
            let left = hears.get_ref().len() - at;
            if left == 0 {
                self.link.edge();
                return Ok(0);
            }
            // The line comes by itself.
            let here = if at < line { line - at } else { left };
            let n = self.link.pass(here.min(READ).min(to.len()))?;
            if at < line && at + n == line {
                self.link.edge();
            }
            if at >= line {
                self.link.0.lock().unwrap().behind += n;
            }
            hears.read(&mut to[..n])
        }
    }
    impl Stream for Wire {
        fn finish(&mut self) -> Result<()> {
            Ok(())
        }
        fn limit(&mut self, limit: Option<Duration>) -> Result<()> {
            assert!(limit.is_some(), "it could wait for good");
            Ok(())
        }
        fn gone(&mut self) -> bool {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::stand_in::*;
    use super::*;
    use crate::across::link::Socket;
    use crate::moving::Records;
    use std::cell::RefCell;
    use std::fs::Permissions;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::os::unix::net::UnixStream;
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};

    const TOOLS: [&str; 2] = ["floor", "rulebook"];
    /// Small, so that the largest file needs four.
    const SMALL: u64 = 100;

    fn bytes(n: usize, seed: u8) -> Vec<u8> {
        (0..n).map(|i| (i * 7 + i / 251) as u8 ^ seed).collect()
    }

    /// What Old has. The Rulebook has no records, and so an empty folder.
    fn records() -> BTreeMap<String, Vec<u8>> {
        let all = [
            ("floor/store.db", bytes(350, 1)),
            ("floor/lessons.json", vec![]),
            ("floor/files/run-1/\u{fc}.png", bytes(100, 2)),
            ("floor/files/run-1/same.png", bytes(100, 2)),
            ("calls/calls.db", bytes(120, 3)),
        ];
        all.map(|(n, b)| (n.to_owned(), b)).into()
    }

    /// The numbers of a move or a copy.
    fn number(n: u8) -> String {
        format!("{n:032x}")
    }

    fn sent(copy: u8, all: &BTreeMap<String, Vec<u8>>) -> Sent {
        let of = |tool: &str| Records {
            tool: tool.into(),
            title: tool.into(),
            version: None,
            rows: BTreeMap::new(),
            files: all
                .iter()
                .filter_map(|(name, b)| {
                    let name = name.strip_prefix(&format!("{tool}/"))?.to_owned();
                    let sha256 = sha256_of(&**b).unwrap();
                    Some((
                        name,
                        Seen {
                            bytes: b.len() as u64,
                            sha256,
                        },
                    ))
                })
                .collect(),
        };
        Sent {
            id: number(1),
            copy: number(copy),
            records: TOOLS.map(of).into(),
            calls: of(CALLS),
            says: vec![],
        }
    }

    /// Every file below, with what is in it.
    fn tree(at: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(root: &Path, at: &Path, all: &mut BTreeMap<String, Vec<u8>>) {
            for e in std::fs::read_dir(at).into_iter().flatten() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(root, &p, all);
                } else {
                    let name = p.strip_prefix(root).unwrap().to_str().unwrap();
                    all.insert(name.into(), std::fs::read(&p).unwrap());
                }
            }
        }
        let mut all = BTreeMap::new();
        walk(at, at, &mut all);
        all
    }

    type Changes = fn(&Fetch, Vec<u8>) -> Vec<u8>;

    struct Old {
        list: List,
        at: PathBuf,
        link: Arc<Link>,
        asked: Mutex<Vec<Fetch>>,
        /// What becomes of an answer on its way.
        changes: Changes,
    }

    impl Old {
        fn at(dir: &Path, copy: u8, all: &BTreeMap<String, Vec<u8>>) -> Old {
            let at = dir.join("old").join(number(copy));
            for (name, b) in all {
                let to = at.join(name);
                std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                std::fs::write(to, b).unwrap();
            }
            Old {
                list: List::new(sent(copy, all), &TOOLS).unwrap(),
                at,
                link: Arc::default(),
                asked: Mutex::default(),
                changes: |_, says| says,
            }
        }
        fn breaks_after(&self, left: Option<usize>) {
            self.asked.lock().unwrap().clear();
            self.link.breaks_after(left);
        }
        fn asked(&self) -> Vec<Fetch> {
            self.asked.lock().unwrap().clone()
        }
        /// Bytes of files that New has read.
        fn came(&self) -> usize {
            self.link.0.lock().unwrap().behind
        }
        fn answer(&self, said: &[u8]) -> Option<Vec<u8>> {
            let line: Value = serde_json::from_slice(said).ok()?;
            assert_eq!(line["move"]["id"], *self.list.sent.id);
            let ask: Fetch = serde_json::from_value(line["move"]["fetch"].clone()).unwrap();
            let mut to = End::new(b"");
            give_piece(&self.list, &self.at, (&ask, false), &mut to, SMALL).unwrap();
            let hears = (self.changes)(&ask, to.said.lock().unwrap().clone());
            self.asked.lock().unwrap().push(ask);
            Some(hears)
        }
    }

    fn fetch(old: &Arc<Old>, home: &Path, earlier: &[PathBuf], step: Step) -> Result<()> {
        let mut open = to(old);
        Fetching::with(home, &old.list, (earlier, None), SMALL, step)?.run(&mut open)
    }

    /// Opens streams to it.
    fn to(old: &Arc<Old>) -> impl FnMut() -> std::result::Result<Box<dyn Stream>, Refused> {
        let old = old.clone();
        move || {
            let (link, old) = (old.link.clone(), old.clone());
            let answers = Arc::new(move |said: &[u8]| old.answer(said));
            Ok(Box::new(Wire::new(link, answers)))
        }
    }

    const FINE: Step = &|_| Ok(());

    fn world() -> (tempfile::TempDir, PathBuf, Arc<Old>) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let old = Arc::new(Old::at(dir.path(), 2, &records()));
        (dir, home, old)
    }

    /// Whatever stopped it: what has a name of the list has its content, too, and nothing says that the copy was checked. Gives the bytes
    /// that it has, whole files and parts.
    fn nothing_looks_whole(at: &Path) -> usize {
        let all = records();
        let mut has = 0;
        for (name, b) in tree(at) {
            has += b.len();
            if !name.starts_with(PARTS) {
                assert_eq!(all.get(&name), Some(&b), "{name}");
            }
        }
        has
    }

    fn whole(at: &Path) {
        assert_eq!(tree(at), records());
        assert!(at.join("rulebook").is_dir() && !at.join(PARTS).exists());
    }

    fn all_bytes() -> usize {
        records().values().map(Vec::len).sum()
    }

    // ------------------------------------------------------------ the list

    fn taken(id: &str, offer: &Offer, text: &[u8]) -> (std::result::Result<List, Refused>, Value) {
        let stream = End::new(text);
        let said = stream.said.clone();
        let stream: Box<dyn Stream> = Box::new(stream);
        let list = take_offer(id, offer, &TOOLS, &mut BufReader::new(stream));
        let said = serde_json::from_slice(&said.lock().unwrap()).unwrap();
        (list, said)
    }

    fn offer_of(sent: &Sent) -> (Offer, Vec<u8>) {
        let text = serde_json::to_vec(sent).unwrap();
        let offer = Offer {
            copy: sent.copy.clone(),
            trial: false,
            bytes: text.len() as u64,
            sha256: sha256_of(&*text).unwrap(),
        };
        (offer, text)
    }

    #[test]
    fn a_list_arrives_whole_or_not_at_all() {
        let good = sent(2, &records());
        let (offer, text) = offer_of(&good);
        let (list, said) = taken(&good.id, &offer, &text);
        let list = list.unwrap();
        assert_eq!((list.sent(), &list.text), (&good, &text));
        assert_eq!(said, json!({ "offer": true }));
        // The same bytes as in `ready.json`, see `Sent::sum`.
        assert_eq!(offer.sha256, sha256_of(&*list.text).unwrap());

        for n in (0..text.len()).step_by(17).chain([text.len() - 1]) {
            let (no, said) = taken(&good.id, &offer, &text[..n]);
            assert_eq!(no.unwrap_err().code, Code::Unavailable, "{n}");
            assert_eq!(said["refused"]["code"], "unavailable");
            let mut other = text.clone();
            other[n] ^= 1;
            assert!(taken(&good.id, &offer, &other).0.is_err(), "{n}");
        }
        let no = |id: &str, offer: &Offer, text: &[u8]| taken(id, offer, text).0.unwrap_err().code;
        assert_eq!(no(&number(9), &offer, &text), Code::Malformed);
        let other = Offer {
            copy: number(9),
            ..offer.clone()
        };
        assert_eq!(no(&good.id, &other, &text), Code::Malformed);
        let long = Offer {
            bytes: PIECE + 1,
            ..offer.clone()
        };
        assert_eq!(no(&good.id, &long, &text), Code::TooLarge);
        // Something that this version does not know.
        let more = String::from_utf8(text)
            .unwrap()
            .replacen('{', "{\"new\":1,", 1);
        let sha256 = sha256_of(more.as_bytes()).unwrap();
        let more_offer = Offer {
            bytes: more.len() as u64,
            sha256,
            ..offer
        };
        assert_eq!(no(&good.id, &more_offer, more.as_bytes()), Code::Malformed);
    }

    #[test]
    fn one_bad_name_and_the_whole_list_is_refused() {
        let with = |more: &[&str]| {
            let mut s = sent(2, &records());
            for name in more {
                let seen = Seen {
                    bytes: 1,
                    sha256: "a".repeat(64),
                };
                s.records[0].files.insert((*name).into(), seen);
            }
            s
        };
        let refused = |s: &Sent, what: &str| {
            assert!(List::new(s.clone(), &TOOLS).is_err(), "{what}");
            let (offer, text) = offer_of(s);
            assert!(taken(&s.id, &offer, &text).0.is_err(), "{what}");
        };
        for good in [
            "a.png",
            "files/run-1/b.png",
            "files/run-2/\u{fc}.png",
            "..a",
        ] {
            assert!(List::new(with(&[good]), &TOOLS).is_ok(), "{good}");
        }
        for bad in [
            "",
            "/etc/x",
            "..",
            "../x",
            "files/../../x",
            "./x",
            "files//x",
            "files/",
            "a\nb",
            // The same as one that is there: by capitals, by the way an accent is written, or as a file and a folder.
            "STORE.db",
            "files/run-1/u\u{308}.png",
            "files/run-1/\u{dc}.png",
            "Files/x",
            "files",
            "store.db/x",
        ] {
            refused(&with(&[bad]), bad);
        }
        refused(&with(&["a/b", "A"]), "a folder and a file");
        let long = "x/".repeat(16) + "x";
        refused(&with(&[&long]), "too many folders");
        // As long as this disk takes it, and no longer. One counts in UTF-16, and not in bytes.
        let dir = tempfile::tempdir().unwrap();
        for (one, most) in [
            ("a", 255),
            ("\u{e9}", 255),
            ("\u{6f22}", 255),
            ("\u{1f600}", 127),
        ] {
            for (n, fits) in [(most, true), (most + 1, false)] {
                let name = one.repeat(n);
                assert_eq!(
                    File::create(dir.path().join(&name)).is_ok(),
                    fits,
                    "{one} {n}"
                );
                assert_eq!(List::new(with(&[&name]), &TOOLS).is_ok(), fits, "{one} {n}");
                let folder = format!("{name}/x");
                assert_eq!(
                    List::new(with(&[&folder]), &TOOLS).is_ok(),
                    fits,
                    "{one} {n}"
                );
            }
        }

        type Change = fn(&mut Sent);
        let changes: [(&str, Change); 11] = [
            ("another tool", |s| s.records[1].tool = "../x".into()),
            ("a tool twice", |s| s.records[1].tool = "floor".into()),
            ("a tool more", |s| s.records.push(s.records[1].clone())),
            ("a tool less", |s| drop(s.records.pop())),
            ("no calls", |s| s.calls.tool = "floor".into()),
            ("no number of a copy", |s| s.copy = "../../x".into()),
            ("no number of a move", |s| s.id = "x".into()),
            ("a path as SHA-256", |s| {
                s.records[0].files.get_mut("store.db").unwrap().sha256 = "../../../x".into();
            }),
            ("a SHA-256 in capitals", |s| {
                s.records[0].files.get_mut("store.db").unwrap().sha256 = "A".repeat(64);
            }),
            ("too large", |s| {
                s.records[0].files.get_mut("store.db").unwrap().bytes = MOST;
            }),
            ("a sum that runs over", |s| {
                s.calls.files.get_mut("calls.db").unwrap().bytes = u64::MAX;
            }),
        ];
        for (what, change) in changes {
            let mut s = with(&[]);
            change(&mut s);
            refused(&s, what);
        }
    }

    #[test]
    fn a_list_of_too_many_files_is_refused() {
        // Each with a folder of its own, in two tools.
        let of = |n: usize| {
            let mut s = sent(2, &BTreeMap::new());
            let seen = Seen {
                bytes: 0,
                sha256: "a".repeat(64),
            };
            for i in 0..n {
                s.records[i % 2]
                    .files
                    .insert(format!("{i}/x"), seen.clone());
            }
            List::new(s, &TOOLS)
        };
        assert!(of(MANY / 2).is_ok());
        assert!(of(MANY / 2 + 1).is_err());
    }

    #[test]
    fn old_hears_what_new_says_to_its_offer() {
        let list = List::new(sent(2, &records()), &TOOLS).unwrap();
        let mut stream = End::new(b"{\"offer\":true}\n");
        assert_eq!(offer(&list, true, &mut stream), Ok(()));
        let said = stream.said.lock().unwrap().clone();
        let line = said.iter().position(|b| *b == b'\n').unwrap();
        let (line, text) = said.split_at(line + 1);
        let line: Value = serde_json::from_slice(line).unwrap();
        assert_eq!(line["move"]["id"], *list.sent.id);
        let said: Offer = serde_json::from_value(line["move"]["offer"].clone()).unwrap();
        assert!(said.trial);
        assert_eq!(taken(&list.sent.id, &said, text).0, Ok(list.clone()));

        let hears = |says: &[u8]| offer(&list, true, &mut End::new(says)).unwrap_err();
        for n in 0..14 {
            assert!(
                matches!(hears(&b"{\"offer\":true}\n"[..n]), Stop::Cut(_)),
                "{n}"
            );
        }
        for wrong in ["{\"offer\":false}\n", "{}\n", "x\n", &" ".repeat(LINE + 1)] {
            assert_eq!(hears(wrong.as_bytes()), not_agreed());
        }
        // It can be offered again.
        let no = b"{\"refused\":{\"code\":\"unavailable\",\"text\":\"Too many\"}}\n";
        assert_eq!(hears(no), cut("Too many"));
        // This one never can, and nothing is said.
        let long = List {
            text: vec![b' '; PIECE as usize + 1],
            ..list.clone()
        };
        let mut stream = End::new(b"{\"offer\":true}\n");
        assert_eq!(offer(&long, true, &mut stream), Err(too_large()));
        assert!(stream.said.lock().unwrap().is_empty());
        let no = "{\"refused\":{\"code\":\"moving\",\"text\":\"No\\u001b.\"}}\n";
        let (code, text) = ("moving".into(), "No.".into());
        assert_eq!(hears(no.as_bytes()), Stop::Refused { code, text });
    }

    // ------------------------------------------------------------ the files

    #[test]
    fn a_copy_arrives_in_pieces_and_a_second_time_nothing_is_fetched() {
        let (_dir, home, old) = world();
        fetch(&old, &home, &[], FINE).unwrap();
        let at = old.list.folder(&home);
        whole(&at);
        let store = |f: &&Fetch| old.list.files[f.file].0 == "floor/store.db";
        let from: Vec<_> = old.asked().iter().filter(store).map(|f| f.from).collect();
        assert_eq!(from, [0, 100, 200, 300]);

        old.breaks_after(None);
        fetch(&old, &home, &[], FINE).unwrap();
        whole(&at);
        assert_eq!(old.asked(), []);
        // One that is not right any more is not taken for it, also with the same length.
        std::fs::write(at.join("floor/store.db"), bytes(350, 9)).unwrap();
        fetch(&old, &home, &[], FINE).unwrap();
        whole(&at);
        assert_eq!(old.asked().len(), 4);
    }

    #[test]
    fn a_cut_anywhere_and_it_goes_on_at_the_byte_that_it_has() {
        let (_dir, home, old) = world();
        fetch(&old, &home, &[], FINE).unwrap();
        let (edges, total) = {
            let link = old.link.0.lock().unwrap();
            (link.edges.clone(), link.all)
        };
        // Eight exchanges, each with the end of the question and that of the line of the answer.
        assert_eq!(edges.len(), 16);
        let mut cuts: Vec<_> = (0..total).step_by(13).collect();
        cuts.extend(edges.iter().flat_map(|e| [e.saturating_sub(1), *e, e + 1]));
        cuts.retain(|c| *c < total);
        for cut in cuts {
            std::fs::remove_dir_all(home.join("incoming")).unwrap();
            old.breaks_after(Some(cut));
            let e = fetch(&old, &home, &[], FINE).unwrap_err();
            assert!(matches!(e, Stop::Cut(_)), "{cut}: {e:?}");
            let came = old.came();
            assert_eq!(nothing_looks_whole(&old.list.folder(&home)), came, "{cut}");
            old.breaks_after(None);
            fetch(&old, &home, &[], FINE).unwrap();
            whole(&old.list.folder(&home));
            // Not one byte twice.
            assert_eq!(came + old.came(), all_bytes(), "{cut}");
        }
    }

    #[test]
    fn after_a_cut_the_same_one_can_go_on() {
        let (_dir, home, old) = world();
        old.breaks_after(Some(400));
        let mut open = to(&old);
        let mut f = Fetching::with(&home, &old.list, (&[], None), SMALL, FINE).unwrap();
        assert!(matches!(f.run(&mut open), Err(Stop::Cut(_))));
        // Another one, while this one could still be writing.
        let second = Fetching::with(&home, &old.list, (&[], None), SMALL, FINE);
        assert_eq!(second.err(), Some(Stop::Busy));
        let mut none = || Err(Refused::new(Code::Unavailable, "No link"));
        assert!(matches!(f.run(&mut none), Err(Stop::Cut(_))));
        old.link.0.lock().unwrap().left = None;
        f.run(&mut open).unwrap();
        whole(&old.list.folder(&home));
        assert_eq!(old.came(), all_bytes());
        // As when a program was just started: it has the locked folder open for a moment longer.
        drop(f);
        let f = Fetching::with(&home, &old.list, (&[], None), SMALL, FINE).unwrap();
        let program = f._held.0.try_clone().unwrap();
        drop(f);
        let f = Fetching::with(&home, &old.list, (&[], None), SMALL, FINE);
        assert!(f.is_ok());
        drop(program);
    }

    /// A `Fetching` for a list with these files more, in the folder of the first tool.
    fn with_names(dir: &Path, more: &[&str]) -> (PathBuf, Arc<Old>) {
        let home = dir.join("home");
        let _ = std::fs::remove_dir_all(dir.join("old"));
        let _ = std::fs::remove_dir_all(home.join("incoming"));
        std::fs::create_dir_all(&home).unwrap();
        let mut old = Old::at(dir, 2, &records());
        for (n, name) in more.iter().enumerate() {
            let (bytes, sha256) = (1, format!("{n:064x}"));
            old.list
                .files
                .push((format!("floor/{name}"), Seen { bytes, sha256 }));
        }
        (home, Arc::new(old))
    }

    #[test]
    fn the_disk_says_which_names_are_one_before_anything_is_fetched() {
        let dir = tempfile::tempdir().unwrap();
        for (a, b) in [
            ("stra\u{df}e", "strasse"),
            ("\u{17f}tore", "store"),
            ("\u{3b1}\u{3c2}", "\u{3b1}\u{3c3}"),
            ("\u{b5}", "\u{3bc}"),
            ("\u{fb01}", "fi"),
            ("\u{1e9e}", "ss"),
            ("x\u{345}", "x\u{3b9}"),
        ] {
            let folder = |n: &str| format!("{n}/x");
            for [a, b] in [
                [a.to_owned(), b.to_owned()],
                [b.to_owned(), a.to_owned()],
                [folder(a), folder(b)],
                [folder(a), b.to_owned()],
                [a.to_owned(), folder(b)],
            ] {
                let (home, old) = with_names(dir.path(), &[&a, &b]);
                let e = fetch(&old, &home, &[], FINE).unwrap_err();
                assert!(e == one_for_macos(&format!("floor/{b}")), "{e:?}");
                assert_eq!(old.asked(), [], "{a}");
                nothing_looks_whole(&old.list.folder(&home));
            }
        }
        // The letter without a dot is one of its own. What an app that was killed has left is in nobody's way.
        let (home, old) = with_names(dir.path(), &["\u{131}", "i", "\u{131}s/x", "is/x"]);
        for _ in 0..2 {
            let f = Fetching::with(&home, &old.list, (&[], None), SMALL, FINE);
            assert!(f.is_ok(), "{:?}", f.err());
            let parts = old.list.folder(&home).join(PARTS);
            assert!(!parts.join(NAMES).exists());
            std::fs::create_dir_all(parts.join(NAMES).join("floor/i")).unwrap();
        }
    }

    #[test]
    fn two_files_never_end_as_one() {
        // As if neither the list nor the disk had said it.
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let all = [("floor/a", bytes(9, 1)), ("floor/b", bytes(9, 2))];
        let mut old = Old::at(dir.path(), 2, &all.map(|(n, b)| (n.into(), b)).into());
        old.list.files[1].0 = "floor/A".into();
        let old = Arc::new(old);
        // The second time, both are there from before.
        for _ in 0..2 {
            let e = fetch(&old, &home, &[], FINE).unwrap_err();
            assert_eq!(e, one_for_macos("floor/A"));
        }
        // And nothing that somebody else has put there is replaced.
        let (_dir, home, old) = world();
        let to = old.list.folder(&home).join("floor/store.db");
        let step = |name: &str| {
            if name == "compared" {
                std::fs::write(&to, "x")?;
            }
            Ok(())
        };
        assert!(matches!(fetch(&old, &home, &[], &step), Err(Stop::Disk(_))));
        assert_eq!(std::fs::read(&to).unwrap(), b"x");
    }

    #[test]
    fn a_path_that_is_too_long_here_is_refused_before_anything_is_written() {
        let dir = tempfile::tempdir().unwrap();
        // Links on the way to it count, too.
        let dir = dir.path().canonicalize().unwrap();
        let name = vec!["n".repeat(250); 4].join("/");
        let (home, old) = with_names(&dir, &[&name]);
        let e = fetch(&old, &home, &[], FINE).unwrap_err();
        assert!(matches!(&e, Stop::Refused { text, .. } if text.ends_with("too long here")));
        assert!(!home.join("incoming").exists());
        // The longest that is let through can be made, also where the disk is asked about it.
        let before = old.list.folder(&home).join(PARTS).join(NAMES);
        let left = PATH - before.as_os_str().len() - "/floor//\u{fc}".len();
        let mut name = vec!["n".repeat(100); left / 101].join("/");
        name += &"n".repeat(left - name.len());
        for (more, fits) in [("", true), ("n", false)] {
            let (home, old) = with_names(&dir, &[&format!("{name}{more}/\u{fc}")]);
            let f = Fetching::with(&home, &old.list, (&[], None), SMALL, FINE);
            assert_eq!(f.is_ok(), fits, "{:?}", f.err());
        }
    }

    #[test]
    fn whoever_holds_a_copy_keeps_the_others_out_and_its_ready_there() {
        let (_dir, home, old) = world();
        let at = old.list.folder(&home);
        assert!(matches!(hold(&at).err(), Some(Stop::Disk(_))));
        let mut f = Fetching::with(&home, &old.list, (&[], None), SMALL, FINE).unwrap();
        f.run(&mut to(&old)).unwrap();
        // Also after a good end, until it is dropped.
        assert_eq!(hold(&at).err(), Some(Stop::Busy));
        drop(f);
        let ready = at.join("ready.json");
        std::fs::write(&ready, "{}").unwrap();
        let held = hold(&at).unwrap();
        assert_eq!(fetch(&old, &home, &[], FINE), Err(Stop::Busy));
        assert!(ready.exists());
        whole_but(&at, "ready.json");
        // One that opened the folder before it was deleted holds nothing, also if there is a new one.
        let open = || File::open(&at).unwrap();
        let before = [open(), open()];
        std::fs::remove_dir_all(&at).unwrap();
        drop(held);
        let [one, two] = before;
        assert_eq!(lock(one, &at).err(), Some(Stop::Busy));
        std::fs::create_dir(&at).unwrap();
        assert_eq!(lock(two, &at).err(), Some(Stop::Busy));
        let held = hold(&at).unwrap();
        // Deleted and made anew: the old lock is on nothing, and the new folder can be held.
        std::fs::remove_dir_all(&at).unwrap();
        fetch(&old, &home, &[], FINE).unwrap();
        drop(held);
        whole(&at);
    }

    /// `whole`, with one file more.
    fn whole_but(at: &Path, more: &str) {
        let mut has = tree(at);
        assert!(has.remove(more).is_some());
        assert_eq!(has, records());
    }

    #[test]
    fn a_link_that_leads_nowhere_any_more_is_not_a_cut() {
        let (_dir, home, old) = world();
        let mut f = Fetching::with(&home, &old.list, (&[], None), SMALL, FINE).unwrap();
        for (code, says) in [
            (Code::NotApproved, "not_approved"),
            (Code::OtherMac, "other_mac"),
            (Code::Versions, "versions"),
        ] {
            let mut none = || Err(Refused::new(code, "No"));
            let text = "No. Nothing was done.".into();
            let code = says.into();
            assert_eq!(f.run(&mut none), Err(Stop::Refused { code, text }));
        }
        let mut none = || Err(Refused::new(Code::Unavailable, "No"));
        assert!(matches!(f.run(&mut none), Err(Stop::Cut(_))));
    }

    #[test]
    fn a_name_is_said_as_it_can_be_shown() {
        let (dir, home, _) = world();
        let mut all = records();
        all.insert("floor/a\u{202e}gnp.b".into(), bytes(9, 1));
        let mut old = Old::at(dir.path(), 3, &all);
        old.changes = |ask, mut says| {
            if ask.file == 0 {
                *says.last_mut().unwrap() ^= 1;
            }
            says
        };
        assert_eq!(old.list.files[0].0, "floor/a\u{202e}gnp.b");
        let e = fetch(&Arc::new(old), &home, &[], FINE).unwrap_err();
        assert_eq!(e, Stop::Wrong("floor/agnp.b".into()));
    }

    #[test]
    fn a_wrong_file_is_fetched_once_more_and_never_kept() {
        let (_dir, home, mut old) = world();
        let store = |old: &Old| old.list.files.iter().position(|f| f.0 == "floor/store.db");
        let n = store(&old).unwrap();
        assert_eq!(n, 3);
        // One changed byte in the last piece, each time.
        Arc::get_mut(&mut old).unwrap().changes = |ask, mut says| {
            if (ask.file, ask.from) == (3, 300) {
                *says.last_mut().unwrap() ^= 1;
            }
            says
        };
        let e = fetch(&old, &home, &[], FINE).unwrap_err();
        assert_eq!(e, Stop::Wrong("floor/store.db".into()));
        let from = |old: &Old| -> Vec<_> {
            let asked = old.asked();
            asked
                .iter()
                .filter(|f| f.file == n)
                .map(|f| f.from)
                .collect()
        };
        assert_eq!(from(&old), [0, 100, 200, 300, 0, 100, 200, 300]);
        let at = old.list.folder(&home);
        nothing_looks_whole(&at);
        assert!(!at.join("floor/store.db").exists());
        assert_eq!(tree(&at.join(PARTS)), BTreeMap::new());

        // As after a power cut: the right length and the wrong bytes. And one that is too long.
        Arc::get_mut(&mut old).unwrap().changes = |_, says| says;
        for len in [350, 351] {
            let part = at.join(PARTS).join(&old.list.files[n].1.sha256);
            std::fs::create_dir_all(part.parent().unwrap()).unwrap();
            std::fs::write(&part, vec![0; len]).unwrap();
            let _ = std::fs::remove_file(at.join("floor/store.db"));
            old.breaks_after(None);
            fetch(&old, &home, &[], FINE).unwrap();
            whole(&at);
            assert_eq!(from(&old), [0, 100, 200, 300]);
        }
    }

    #[test]
    fn a_stream_that_ends_too_early_is_a_cut() {
        let (_dir, home, mut old) = world();
        // Without an error, as from an app that ends.
        Arc::get_mut(&mut old).unwrap().changes = |ask, mut says| {
            if (ask.file, ask.from) == (3, 100) {
                says.truncate(says.len() - 30);
            }
            says
        };
        let e = fetch(&old, &home, &[], FINE).unwrap_err();
        assert!(matches!(e, Stop::Cut(_)), "{e:?}");
        let came = old.came();
        assert_eq!(nothing_looks_whole(&old.list.folder(&home)), came);
        old.breaks_after(None);
        fetch(&old, &home, &[], FINE).unwrap();
        assert_eq!(old.asked()[0].from, 170);
        assert_eq!(came + old.came(), all_bytes());
        whole(&old.list.folder(&home));
    }

    #[test]
    fn a_wrong_size_is_refused() {
        let (_dir, home, mut old) = world();
        // Old says another size than it was asked for.
        let answers: [Changes; 4] = [
            |_, _| b"{\"fetch\":{\"bytes\":0}}\n".to_vec(),
            |_, _| [&b"{\"fetch\":{\"bytes\":101}}\n"[..], &[0; 101]].concat(),
            |_, _| b"{\"fetch\":{\"bytes\":-1}}\n".to_vec(),
            |_, _| b"{\"fetch\":true}\n".to_vec(),
        ];
        for changes in answers {
            Arc::get_mut(&mut old).unwrap().changes = changes;
            assert_eq!(fetch(&old, &home, &[], FINE), Err(not_agreed()));
            assert_eq!(nothing_looks_whole(&old.list.folder(&home)), 0);
        }
        // Its file is not the one in the list any more.
        Arc::get_mut(&mut old).unwrap().changes = |_, says| says;
        std::fs::write(old.at.join("floor/store.db"), bytes(349, 1)).unwrap();
        let Err(Stop::Refused { code, text }) = fetch(&old, &home, &[], FINE) else {
            panic!("not refused")
        };
        assert_eq!(code, "no_copy");
        assert!(text.contains("floor/store.db"), "{text}");
        nothing_looks_whole(&old.list.folder(&home));
    }

    #[test]
    fn old_gives_only_what_is_in_the_list() {
        let (dir, _home, old) = world();
        let copy = || old.list.sent.copy.clone();
        let (again, whole) = (Cell::new(false), Cell::new(true));
        let says = |ask: Fetch| {
            let mut to = End::new(b"");
            let gave = give_piece(&old.list, &old.at, (&ask, again.get()), &mut to, SMALL);
            whole.set(gave.unwrap());
            let said = to.said.lock().unwrap();
            String::from_utf8_lossy(&said).into_owned()
        };
        let good = Fetch {
            copy: copy(),
            file: 3,
            from: 349,
        };
        assert!(says(good.clone()).starts_with("{\"fetch\":{\"bytes\":1}}\n"));
        for bad in [
            Fetch {
                copy: number(9),
                ..good.clone()
            },
            Fetch {
                file: 5,
                ..good.clone()
            },
            Fetch {
                from: 350,
                ..good.clone()
            },
            Fetch {
                from: u64::MAX,
                ..good.clone()
            },
        ] {
            assert!(says(bad).contains("malformed"));
        }
        // Not whole any more: that is for good.
        let store = old.at.join("floor/store.db");
        let elsewhere = dir.path().join("elsewhere");
        let no_copy = |why: &str| {
            let said = says(good.clone());
            assert!(said.contains("\"no_copy\"") && said.contains(why), "{said}");
            assert!(!whole.get());
            // After `given`, Old makes the same one again.
            again.set(true);
            let said = says(good.clone());
            assert!(
                said.contains("\"unavailable\"") && said.contains(why),
                "{said}"
            );
            assert!(!whole.get());
            again.set(false);
        };
        std::fs::rename(&store, &elsewhere).unwrap();
        no_copy("cannot be read there");
        symlink(&elsewhere, &store).unwrap();
        no_copy("cannot be read there");
        std::fs::remove_file(&store).unwrap();
        std::fs::write(&store, "short").unwrap();
        no_copy("has changed there");
        // This can be over by itself.
        std::fs::set_permissions(&store, Permissions::from_mode(0o000)).unwrap();
        assert!(says(good.clone()).contains("\"unavailable\"") && whole.get());
        std::fs::set_permissions(&store, Permissions::from_mode(0o600)).unwrap();
        std::fs::remove_dir_all(old.at.join("floor")).unwrap();
        std::fs::write(old.at.join("floor"), "").unwrap();
        no_copy("cannot be read there");
    }

    #[test]
    fn what_an_earlier_copy_has_is_not_fetched_again() {
        let (dir, home, old) = world();
        fetch(&old, &home, &[], FINE).unwrap();
        let earlier = [
            home.join("incoming").join(number(7)),
            old.list.folder(&home),
        ];
        let mut now = records();
        now.insert("floor/lessons.json".into(), bytes(10, 4));
        now.insert("floor/store.db".into(), bytes(350, 5));
        let next = Arc::new(Old::at(dir.path(), 3, &now));
        // The same name and size, and something else in it: only its SHA-256 says so.
        fetch(&next, &home, &earlier, FINE).unwrap();
        assert_eq!(tree(&next.list.folder(&home)), now);
        assert_eq!(next.came(), 360);
        whole(&old.list.folder(&home));
    }

    #[test]
    fn the_copy_does_not_count_as_checked_before_anything_is_written() {
        let (_dir, home, old) = world();
        let at = old.list.folder(&home);
        std::fs::create_dir_all(&at).unwrap();
        let ready = at.join("ready.json");
        std::fs::write(&ready, "{}").unwrap();
        // Not even the folder for the parts is there then.
        let step = |name: &str| -> std::io::Result<()> {
            if name == "folder" {
                return Ok(());
            }
            assert_eq!(std::fs::read_dir(&at).unwrap().count(), 0);
            Err(ErrorKind::StorageFull.into())
        };
        assert!(matches!(fetch(&old, &home, &[], &step), Err(Stop::Disk(_))));
        assert!(!ready.exists());
    }

    #[test]
    fn old_reads_its_own_list_from_the_disk_or_none() {
        let dir = tempfile::tempdir().unwrap();
        let (list, at) = (
            List::new(sent(2, &records()), &TOOLS).unwrap(),
            dir.path().join("list.json"),
        );
        let sum = list.sha256().unwrap();
        let (id, copy) = (&*list.sent.id, &*list.sent.copy);
        let read = || List::read(&at, (id, copy), &sum, &TOOLS);
        // Not there: that is no other list, and no word of the other Mac.
        assert!(matches!(read(), Err(Stop::Disk(_))));
        std::fs::write(&at, list.text()).unwrap();
        assert_eq!(read(), Ok(list.clone()));

        let no = |got: Result<List>, why: &str| match got {
            Err(Stop::Refused { text, .. }) => assert!(text.ends_with(why), "{text}"),
            other => panic!("{why}: {other:?}"),
        };
        let other = number(9);
        let another = "is that of another copy";
        no(List::read(&at, (&other, copy), &sum, &TOOLS), another);
        no(List::read(&at, (id, &other), &sum, &TOOLS), another);
        let fewer = List::read(&at, (id, copy), &sum, &TOOLS[1..]);
        no(fewer, "does not have each tool once");
        // Cut off, longer, and one changed byte.
        let text = list.text();
        let mut changed = text.to_vec();
        *changed.last_mut().unwrap() ^= 1;
        for bad in [
            &text[..text.len() - 1],
            &[text, b" "].concat(),
            &changed,
            b"",
        ] {
            std::fs::write(&at, bad).unwrap();
            no(read(), "is not the one that was offered");
        }
        // The right sum, and written in another way.
        let spaced = [text, b" "].concat();
        std::fs::write(&at, &spaced).unwrap();
        let sum = sha256_of(&*spaced).unwrap();
        no(
            List::read(&at, (id, copy), &sum, &TOOLS),
            "is not written as agreed",
        );
        // More than ever goes over the link.
        File::create(&at).unwrap().set_len(PIECE + 1).unwrap();
        no(read(), "is too large");
        std::fs::remove_file(&at).unwrap();
        let real = dir.path().join("real");
        std::fs::write(&real, text).unwrap();
        symlink(real, &at).unwrap();
        assert!(matches!(read(), Err(Stop::Disk(_))));
    }

    // ------------------------------------------------------------ the note beside a copy

    #[test]
    fn what_was_offered_is_on_the_disk_and_the_same_offer_disturbs_no_fetch() {
        let (_dir, home, old) = world();
        let at = old.list.folder(&home);
        assert_eq!(offered(&at).unwrap(), None);
        note(&home, &old.list, false).unwrap();
        let said = offered(&at).unwrap().unwrap();
        assert_eq!((&*said.id, &*said.copy), (&*number(1), &*number(2)));
        assert!(!said.trial);
        assert_eq!(said.list(&at, &TOOLS).unwrap(), old.list);
        // Somebody fetches it, and the same offer comes again.
        let held = hold(&at).unwrap();
        note(&home, &old.list, false).unwrap();
        // The trial's is another one, and so is one whose list is gone while somebody holds it.
        assert!(matches!(
            note(&home, &old.list, true),
            Err(Stop::Refused { .. })
        ));
        std::fs::remove_file(at.join(LIST)).unwrap();
        assert_eq!(note(&home, &old.list, false), Err(Stop::Busy));
        drop(held);
        note(&home, &old.list, false).unwrap();
        assert_eq!(said.list(&at, &TOOLS).unwrap(), old.list);
    }

    #[test]
    fn a_damaged_note_is_none_and_one_that_cannot_be_read_now_is_an_error() {
        let (_dir, home, old) = world();
        let at = old.list.folder(&home);
        note(&home, &old.list, false).unwrap();
        let file = at.join(OFFERED);
        let good = std::fs::read(&file).unwrap();
        let mode = |m| std::fs::set_permissions(&file, Permissions::from_mode(m)).unwrap();
        mode(0o000);
        assert!(offered(&at).is_err());
        mode(0o600);
        let half = &good[..good.len() / 2];
        let other = String::from_utf8(good.clone()).unwrap();
        let other = other.replace(&number(2), &number(3));
        for bad in [half, b"", b"{}", other.as_bytes()] {
            std::fs::write(&file, bad).unwrap();
            assert_eq!(offered(&at).unwrap(), None);
        }
        std::fs::remove_file(&file).unwrap();
        symlink("nowhere", &file).unwrap();
        assert_eq!(offered(&at).unwrap(), None);
        // The next offer puts it right.
        std::fs::remove_file(&file).unwrap();
        note(&home, &old.list, false).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), good);
    }

    #[test]
    fn only_other_copies_of_the_same_move_are_earlier_ones() {
        let (dir, home, old) = world();
        let second = Old::at(&dir.path().join("second"), 3, &records());
        note(&home, &old.list, true).unwrap();
        note(&home, &second.list, false).unwrap();
        let mut foreign = sent(4, &records());
        foreign.id = number(9);
        note(&home, &List::new(foreign, &TOOLS).unwrap(), false).unwrap();
        std::fs::create_dir(home.join("incoming").join(number(5))).unwrap();
        let of = offered(&second.list.folder(&home)).unwrap().unwrap();
        assert_eq!(earlier(&home, &of), [old.list.folder(&home)]);
    }

    #[test]
    fn only_some_tools_leave_the_rest_and_what_was_checked_alone() {
        let (_dir, home, old) = world();
        let at = old.list.folder(&home);
        fetch(&old, &home, &[], FINE).unwrap();
        std::fs::write(at.join("ready.json"), "checked").unwrap();
        std::fs::write(at.join("floor/store.db"), "damaged").unwrap();
        std::fs::remove_dir_all(at.join("calls")).unwrap();
        old.asked.lock().unwrap().clear();
        let only = ["floor".to_owned()];
        let mut f = Fetching::only(&home, &old.list, &only).unwrap();
        f.run(&mut to(&old)).unwrap();
        drop(f);
        assert_eq!(
            tree(&at)["floor/store.db"],
            records()["floor/store.db"],
            "it was not fetched again"
        );
        assert!(!at.join("calls").exists());
        assert_eq!(tree(&at)["ready.json"], b"checked");
        // Old gives by the number in the whole list.
        assert!(!old.asked().is_empty());
        for only in [vec![CALLS.to_owned()], vec![CALLS.into(), "floor".into()]] {
            std::fs::remove_dir_all(at.join("floor")).unwrap();
            let _ = std::fs::remove_dir_all(at.join(CALLS));
            let mut f = Fetching::only(&home, &old.list, &only).unwrap();
            f.run(&mut to(&old)).unwrap();
            drop(f);
            let has = tree(&at);
            assert_eq!(has["calls/calls.db"], records()["calls/calls.db"]);
            assert_eq!(has.contains_key("floor/store.db"), only.len() == 2);
            assert_eq!(has["ready.json"], b"checked");
            std::fs::create_dir_all(at.join("floor")).unwrap();
        }
        for no in [vec![], vec!["other".to_owned()]] {
            assert!(Fetching::only(&home, &old.list, &no).is_err());
        }
    }

    #[test]
    fn a_link_in_the_way_or_a_disk_without_room_and_nothing_is_written() {
        let (dir, home, old) = world();
        let other = dir.path().join("other");
        let at = old.list.folder(&home);
        for (link, folder) in [
            (home.join("incoming"), true),
            (at.clone(), true),
            (at.join("floor"), true),
            (at.join(PARTS), true),
            (at.join("floor/store.db"), false),
        ] {
            std::fs::create_dir(&other).unwrap();
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            let to = if folder {
                other.clone()
            } else {
                other.join("x")
            };
            symlink(to, &link).unwrap();
            let e = fetch(&old, &home, &[], FINE).unwrap_err();
            let Stop::Disk(why) = e else { panic!("{e:?}") };
            assert!(why.ends_with("is a link"), "{why}");
            assert_eq!(std::fs::read_dir(&other).unwrap().count(), 0);
            assert_eq!(old.asked(), []);
            std::fs::remove_file(&link).unwrap();
            std::fs::remove_dir(&other).unwrap();
            let _ = std::fs::remove_dir_all(home.join("incoming"));
        }
        // More than any disk has.
        let mut s = sent(2, &records());
        s.records[0].files.get_mut("store.db").unwrap().bytes = MOST / 2;
        let list = List::new(s, &TOOLS).unwrap();
        let e = Fetching::begin(&home, &list, &[]).err();
        assert!(matches!(e, Some(Stop::Disk(_))), "{e:?}");
        assert!(!home.join("incoming").exists());
    }

    /// Each write is refused once, as on a full disk, and then it goes on.
    #[test]
    fn a_failure_at_any_step_leaves_nothing_that_looks_whole() {
        let (_dir, home, old) = world();
        let names = RefCell::new(vec![]);
        let at = old.list.folder(&home);
        for n in 0.. {
            let left = Cell::new(n);
            let step = |name: &str| {
                if left.get() == 0 {
                    names.borrow_mut().push(name.to_owned());
                    return Err(ErrorKind::StorageFull.into());
                }
                left.set(left.get() - 1);
                Ok(())
            };
            old.breaks_after(None);
            let done = fetch(&old, &home, &[], &step);
            if done.is_ok() {
                break;
            }
            assert!(matches!(done, Err(Stop::Disk(_))));
            let came = old.came();
            // What a read brought before the failure is written, all of it.
            assert_eq!(nothing_looks_whole(&at), came, "{n}");
            old.breaks_after(None);
            fetch(&old, &home, &[], FINE).unwrap();
            whole(&at);
            assert_eq!(came + old.came(), all_bytes(), "{n}");
            std::fs::remove_dir_all(home.join("incoming")).unwrap();
        }
        let names = names.into_inner();
        for step in [
            "folder",
            "not ready",
            "names",
            "looked at earlier copies",
            "part open",
            "some written",
            "piece",
            "compared",
            "in its place",
            "all there",
        ] {
            assert!(names.iter().any(|n| n == step), "{step}");
        }
    }

    // ------------------------------------------------------------ a program of its own

    const CHILD: &str = "MILLRYTE_TEST_FETCHES";

    /// Not a test by itself: the two below start it. It kills itself after so many steps, or may write no file longer than so many bytes.
    #[test]
    #[ignore = "started by other tests"]
    fn fetches() {
        let Some(dir) = std::env::var_os(CHILD).map(PathBuf::from) else {
            return;
        };
        let number_of = |name| std::env::var(name).ok().and_then(|n| n.parse::<u64>().ok());
        let old = Arc::new(Old::at(&dir, 2, &records()));
        if let Some(most) = number_of("MOST") {
            let l = libc::rlimit {
                rlim_cur: most,
                rlim_max: most,
            };
            unsafe {
                libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
                assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &l), 0);
            }
        }
        let left = Cell::new(number_of("STEPS").unwrap_or(u64::MAX));
        let step = |_: &str| {
            if left.get() == 0 {
                unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
                loop {
                    std::thread::park();
                }
            }
            left.set(left.get() - 1);
            Ok(())
        };
        let done = fetch(&old, &dir.join("home"), &[], &step);
        std::fs::write(dir.join("said"), format!("{done:?}")).unwrap();
    }

    /// Gives what it said. `None`: it was killed.
    fn child(dir: &Path, name: &str, n: u64) -> Option<String> {
        let _ = std::fs::remove_file(dir.join("said"));
        let ended = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "fetching::tests::fetches"])
            .env(CHILD, dir)
            .env(name, n.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        let said = std::fs::read_to_string(dir.join("said")).ok();
        assert_eq!(ended.success(), said.is_some(), "{ended}");
        said
    }

    #[test]
    fn killed_between_any_two_steps_it_goes_on() {
        let (dir, home, old) = world();
        let at = old.list.folder(&home);
        let mut killed = 0;
        while child(dir.path(), "STEPS", killed).is_none() {
            let has = nothing_looks_whole(&at);
            old.breaks_after(None);
            fetch(&old, &home, &[], FINE).unwrap();
            whole(&at);
            assert_eq!(has + old.came(), all_bytes(), "{killed}");
            std::fs::remove_dir_all(home.join("incoming")).unwrap();
            killed += 1;
        }
        whole(&at);
        assert!(killed > 30, "only {killed}");
    }

    /// macOS itself refuses in the middle of a write: some of its bytes are there, and the others are not.
    #[test]
    fn a_write_that_ends_in_the_middle_goes_on_there() {
        let (dir, home, old) = world();
        let said = child(dir.path(), "MOST", 210).unwrap();
        assert!(said.starts_with("Err(Disk("), "{said}");
        let at = old.list.folder(&home);
        nothing_looks_whole(&at);
        let part = at.join(PARTS).join(&old.list.files[3].1.sha256);
        assert_eq!(
            std::fs::read(part).unwrap(),
            records()["floor/store.db"][..210]
        );
        fetch(&old, &home, &[], FINE).unwrap();
        whole(&at);
        assert_eq!(old.asked()[0].from, 210);
    }

    // ------------------------------------------------------------ two sides at once

    #[test]
    fn over_a_real_stream_with_both_sides_at_work() {
        let (_dir, home, old) = world();
        std::thread::scope(|s| {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let offers = s.spawn(|| offer(&old.list, false, &mut Socket(ours)));
            let mut theirs: BufReader<Box<dyn Stream>> = BufReader::new(Box::new(Socket(theirs)));
            let line = |from: &mut BufReader<Box<dyn Stream>>| -> Value {
                let mut line = String::new();
                from.read_line(&mut line).unwrap();
                serde_json::from_str::<Value>(&line).unwrap()["move"].clone()
            };
            let said = line(&mut theirs);
            let offered: Offer = serde_json::from_value(said["offer"].clone()).unwrap();
            let id = said["id"].as_str().unwrap();
            let list = take_offer(id, &offered, &TOOLS, &mut theirs).unwrap();
            assert_eq!(offers.join().unwrap(), Ok(()));

            let old = &old;
            let mut open = || -> std::result::Result<Box<dyn Stream>, Refused> {
                let (ours, theirs) = UnixStream::pair().unwrap();
                s.spawn(move || {
                    let mut from: BufReader<Box<dyn Stream>> =
                        BufReader::new(Box::new(Socket(theirs)));
                    let ask = serde_json::from_value(line(&mut from)["fetch"].clone()).unwrap();
                    give(&old.list, &old.at, &ask, false, &mut **from.get_mut()).unwrap();
                });
                Ok(Box::new(Socket(ours)))
            };
            let mut f = Fetching::begin(&home, &list, &[]).unwrap();
            f.run(&mut open).unwrap();
            whole(&list.folder(&home));
        });
    }
}
