//! What is kept about other Macs, in the app's folder.
//!
//! | File | What | Who reads it |
//! |---|---|---|
//! | `mac.json` | Which mode this Mac is in, its id, and the Macs that are approved | The app, and the launcher before every command |
//! | `mac.key` | This Mac's secret key | The app only |
//! | `moves.json` | Each step of a move of the records: see `moves` | The app only |
//!
//! **No `mac.json`: this Mac has never joined another one and let none in.** Everything is as if this module were not there. The file is
//! never deleted once it is there, because a joined Mac without it would quietly write to a store of its own.
//!
//! The key is in a file and not in the keychain. A program that can read the user's files can already change the four stores and this
//! list, so the keychain would add little, and it asks questions when an app is signed in another way. The id of the hardware beside the
//! key is **no protection against an attacker**, who can write another one there. It is for copies made in good faith: after a move to
//! a new Mac, the copy has to know that it is not the old one.

use super::moves::{self, Moves, Named};
use super::net::Key;
use super::speaks::Between;
use super::wire::{hex, unhex};
use crate::old_records;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

const FORMAT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// This Mac uses its own records. Others may have joined it.
    Records,
    Joined,
}

/// A Mac that may use the records of this one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mac {
    pub id: String,
    /// As it was on the screen when the user approved it.
    pub name: String,
    #[serde(default)]
    pub sign_off: bool,
    #[serde(flatten)]
    pub more: Map<String, Value>,
}

/// The Mac that this one has joined.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Records {
    pub id: String,
    pub name: String,
    /// Its name on the network.
    pub host: String,
    /// Where it was the last time, for when its name has changed.
    #[serde(default)]
    pub last: Option<std::net::SocketAddr>,
    /// It does not let this Mac in any more.
    #[serde(default)]
    pub removed: bool,
    #[serde(flatten)]
    pub more: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Book {
    pub format: u32,
    pub role: Role,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub records: Option<Records>,
    #[serde(default)]
    pub macs: Vec<Mac>,
    /// What another version keeps here stays.
    #[serde(flatten)]
    pub more: Map<String, Value>,
}

/// The last line of `moves.json` when this file was written: see `moves`.
const LINE: &str = "line";

/// The name of the folder with this Mac's own records, while it has joined another one: see `old_records`.
const ARCHIVE: &str = "old_records";

/// See `Promised`.
const PROMISED: &str = "promised";

/// See `Told`.
const TOLD: &str = "told";

/// This Mac has said that it still has the copy, and from then on the other one may have given its records away. **So it neither joins another
/// one nor leaves, also after a start and without the copy**, until it knows how that ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Promised {
    #[serde(rename = "move")]
    pub id: String,
    pub copy: String,
    /// The id of the Mac that the copy came from.
    pub other: String,
}

/// The other Mac has confirmed that it knows how that move ended here, so it need not be told again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Said {
    GaveUp,
    Done,
    /// This one is no word to the other Mac: that one has said `over`, and nothing is written here about the move.
    Over,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Told {
    #[serde(rename = "move")]
    pub id: String,
    pub said: Said,
    /// What came with `over`, see `Word::Over`. With `true` the copy here goes. **Written before it is deleted**, so that a start can finish
    /// that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undone: Option<bool>,
}

impl Book {
    pub fn archive(&self) -> Option<&str> {
        self.more.get(ARCHIVE)?.as_str()
    }

    /// An error is no "none": then a line of `moves.json` could be missing without a word.
    pub fn line(&self) -> Result<Option<Named>> {
        let Some(v) = self.more.get(LINE) else {
            return Ok(None);
        };
        let line = Named::deserialize(v).map(Some);
        line.map_err(|_| bad("`line` is not as this version of Millryte writes it"))
    }

    /// Whenever this Mac gets another id. The lines of the old one count for nothing, so naming one would stop this Mac for good.
    pub(super) fn has_id(&mut self, id: String) {
        if self.id != id {
            for of_old_id in [LINE, PROMISED, TOLD] {
                self.more.remove(of_old_id);
            }
        }
        self.id = id;
    }

    /// Without a list, which a joined Mac never has.
    pub(super) fn is_joined_to(&mut self, to: &moves::Peer) {
        self.role = Role::Joined;
        self.macs = vec![];
        self.records = Some(Records {
            id: to.id.clone(),
            name: to.name.clone(),
            host: to.host.clone(),
            last: None,
            removed: false,
            more: Map::new(),
        });
        self.no_promise();
    }

    pub(super) fn has_records(&mut self, mut macs: Vec<Mac>) {
        macs.retain(|m| m.id != self.id);
        self.role = Role::Records;
        self.records = None;
        self.macs = macs;
        self.no_archive();
        self.no_promise();
    }

    pub(super) fn set_line(&mut self, line: &Named) {
        self.more.insert(LINE.into(), json(line));
    }

    /// **It binds only as long as this Mac is joined to just the one that it was given to.** An older app keeps the field when it leaves.
    pub fn promised(&self) -> Result<Option<Promised>> {
        let Some(v) = self.more.get(PROMISED) else {
            return Ok(None);
        };
        let p = Promised::deserialize(v)
            .map_err(|_| bad("`promised` is not as this version of Millryte writes it"))?;
        let to = self.records.as_ref().filter(|_| self.role == Role::Joined);
        Ok(Some(p).filter(|p| to.is_some_and(|r| r.id == p.other)))
    }

    pub(super) fn set_promised(&mut self, p: &Promised) {
        self.more.insert(PROMISED.into(), json(p));
    }

    pub(super) fn no_promise(&mut self) {
        self.more.remove(PROMISED);
    }

    /// Whether the other Mac of that move has confirmed just this word. An entry that this version cannot read counts for nothing.
    pub fn has_told(&self, id: &str, said: Said) -> bool {
        let all = self.more.get(TOLD).and_then(Value::as_array);
        let is = |v: &Value| Told::deserialize(v).is_ok_and(|t| t.id == id && t.said == said);
        all.is_some_and(|all| all.iter().any(is))
    }

    /// The moves that the other Mac has gone back from with the records of the copy, and has said so.
    pub(super) fn undone(&self) -> Vec<String> {
        let all = self.more.get(TOLD).and_then(Value::as_array);
        let all = all.into_iter().flatten();
        let all = all.filter_map(|v| Told::deserialize(v).ok());
        all.filter(|t| t.undone == Some(true))
            .map(|t| t.id)
            .collect()
    }

    /// **Added, and nothing taken out:** with one entry only, a Mac that gave up two moves would ask both other Macs in turn for ever.
    /// `undone`: that came with `over`.
    pub(super) fn add_told(&mut self, id: &str, said: Said, undone: Option<bool>) {
        if self.has_told(id, said) {
            return;
        }
        let new = json(&Told {
            id: id.into(),
            said,
            undone,
        });
        match self.more.get_mut(TOLD) {
            Some(Value::Array(all)) => all.push(new),
            _ => {
                self.more.insert(TOLD.into(), Value::Array(vec![new]));
            }
        }
    }

    fn away(&self) -> Option<Away> {
        if self.role != Role::Joined {
            return None;
        }
        // Joined is joined, also if the file does not say to whom.
        let r = self.records.as_ref();
        let [id, to] = r.map(|r| [&*r.id, &*r.name]).unwrap_or_default();
        // Each joining makes a folder of its own.
        let archive = self.archive();
        let one = format!("{id}/{}", archive.unwrap_or_default());
        let joining = hex(&Sha256::digest(one));
        Some(Away {
            to: to.into(),
            between: Between {
                this: self.id.clone(),
                records: id.into(),
            },
            joining: joining[..16].into(),
            archive: archive.map(Into::into),
        })
    }

    pub(super) fn set_archive(&mut self, name: &str) {
        self.more.insert(ARCHIVE.into(), name.into());
    }

    pub(super) fn no_archive(&mut self) {
        self.more.remove(ARCHIVE);
    }
}

/// The Mac that this one has joined, and where its own records are meanwhile.
#[derive(Debug, Clone, PartialEq)]
pub struct Away {
    pub to: String,
    /// Nothing for the other Mac may go to any other.
    pub between: Between,
    /// The same for as long as this joining lasts, and another one with another Mac, or after leaving and joining again. The cookies of the
    /// other Mac are named by it in the browser, so it gives away nothing about either.
    pub joining: String,
    /// `None`: nobody has set them aside yet.
    pub archive: Option<String>,
}

/// What the file says at this moment. `None`: this Mac uses its own records.
pub fn away(home: &Path) -> Result<Option<Away>> {
    let _files = reading();
    let b = book(home).map_err(named(file(home)))?;
    moves_of(home, b.as_ref())?;
    Ok(b.and_then(|b| b.away()))
}

/// Whether this Mac is joined at this moment, and still by the same `Away::joining`. A file that cannot be read is no yes.
pub fn still(home: &Path, joining: &str) -> bool {
    matches!(away(home), Ok(Some(a)) if a.joining == joining)
}

/// What a start finds.
// There is one of it at a time.
#[allow(clippy::large_enum_variant)]
pub enum Found {
    /// Never joined, and nobody let in.
    Nothing,
    Good(Box<Book>, Key),
    /// Joined, but the key belongs to another Mac, or is gone. This Mac has to join again, and until then it uses nothing.
    JoinAgain(Box<Book>),
}

pub fn file(home: &Path) -> PathBuf {
    home.join("mac.json")
}

fn key_file(home: &Path) -> PathBuf {
    home.join("mac.key")
}

fn json(of: &impl Serialize) -> Value {
    serde_json::to_value(of).expect("plain texts")
}

/// `moves.json` and `mac.json` together. Whoever reads both in between two writes would find that they do not fit, and stop a tool for good.
///
/// **Every function here that is open to others takes it itself, and none of them calls another one that does**: a second time in the same thread
/// can wait for ever. After `state`, never before it.
static FILES: RwLock<()> = RwLock::new(());

fn reading() -> RwLockReadGuard<'static, ()> {
    FILES.read().unwrap_or_else(|e| e.into_inner())
}

/// Several writes that nobody sees one by one. See `FILES`.
pub(super) struct Writing(#[allow(dead_code)] RwLockWriteGuard<'static, ()>);

pub(super) fn writing() -> Writing {
    Writing(FILES.write().unwrap_or_else(|e| e.into_inner()))
}

impl Writing {
    pub fn save(&self, home: &Path, b: &Book) -> Result<()> {
        save_it(home, b)
    }

    /// The same, and sure of it. **After an error the new file can be there all the same, and only in memory**: then it is written once more, and
    /// an error of that one is an error.
    pub fn save_surely(&self, home: &Path, b: &Book) -> Result<()> {
        self.save(home, b).or_else(|e| match says(home, b) {
            true => self.save(home, b),
            false => Err(e),
        })
    }

    /// Whether the file says exactly this.
    pub fn is_saved(&self, home: &Path, b: &Book) -> bool {
        says(home, b)
    }

    /// One more line, on the disk when this returns. See `moves::add`.
    pub fn add(
        &self,
        home: &Path,
        known: &Moves,
        line: &moves::Line,
    ) -> std::result::Result<Moves, moves::NotAdded> {
        moves::add(home, known, line)
    }

    /// After `NotAdded::Unsure`. See `moves::make_sure`.
    pub fn make_sure(
        &self,
        home: &Path,
        known: &Moves,
        line: &moves::Line,
    ) -> Result<Option<Moves>> {
        moves::make_sure(home, known, line)
    }

    /// Both files once more, as they are. **What a start can read may only be in memory**, and after a power cut the older one could be back. So
    /// before another Mac hears of a line that this app has not written itself.
    pub fn once_more(&self, home: &Path) -> Result<()> {
        for at in [moves::file(home), file(home)] {
            let again = || match read(&at)? {
                Some(text) => write(&at, &text),
                None => Ok(()),
            };
            again().map_err(named(at.clone()))?;
        }
        Ok(())
    }
}

/// Which hardware a line was written on. **It never leaves this Mac**: in no line to another one, no log and no page. `None` if macOS does not say.
pub(super) fn made_on(mac: &str) -> Option<String> {
    let one = hardware().ok()? + mac;
    Some(hex(&Sha256::digest(one)))
}

pub(super) fn bad(why: &str) -> Error {
    Error::new(ErrorKind::InvalidData, why)
}

/// The hardware's own id.
fn hardware() -> Result<String> {
    let mut id = [0u8; 16];
    let wait = libc::timespec {
        tv_sec: 5,
        tv_nsec: 0,
    };
    if unsafe { libc::gethostuuid(id.as_mut_ptr(), &wait) } != 0 {
        return Err(Error::last_os_error());
    }
    Ok(hex(&id))
}

/// The folder belongs to this user, and nobody else can put a file into it.
fn safe_folder(home: &Path) -> Result<()> {
    let m = std::fs::metadata(home)?;
    if m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o022 == 0 {
        Ok(())
    } else {
        Err(bad("other users can write to Millryte's folder"))
    }
}

/// Nobody else has put it there, and nobody else can read or change it.
fn only_mine(owner: u32, mode: u32) -> bool {
    owner == unsafe { libc::geteuid() } && mode & 0o077 == 0
}

/// Of one of these files.
pub(super) const LIMIT: usize = 4 << 20;

/// Never through a link, and never a file that somebody else can read or has put there. `None` if there is none.
pub(super) fn read(at: &Path) -> Result<Option<Vec<u8>>> {
    let open = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(at);
    let f = match open {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let m = f.metadata()?;
    if !m.is_file() || !only_mine(m.uid(), m.mode()) {
        return Err(bad("other users can read or change it"));
    }
    let mut all = vec![];
    f.take(LIMIT as u64 + 1).read_to_end(&mut all)?;
    if all.len() > LIMIT {
        return Err(bad("it is too large"));
    }
    Ok(Some(all))
}

/// Whole or not at all, on the disk when this returns, and from its first moment for this user only.
pub(super) fn write(at: &Path, text: &[u8]) -> Result<()> {
    let folder = at.parent().ok_or_else(|| bad("no folder"))?;
    safe_folder(folder)?;
    #[cfg(test)]
    fails::before()?;
    let mut new = at.as_os_str().to_owned();
    new.push(".new");
    // Left by one that was killed. Whatever it is, a link too, it is not written to.
    match std::fs::remove_file(&new) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut f = File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&new)?;
    f.write_all(text)?;
    let done = || {
        f.sync_all()?;
        std::fs::rename(&new, at)?;
        #[cfg(test)]
        fails::here()?;
        File::open(folder)?.sync_all()
    };
    super::aside(done)
}

/// What a Mac has in its folder that has joined "Tower". `archive`: the folder with its own records.
#[cfg(test)]
pub(crate) fn has_joined(home: &Path, archive: &str) {
    let id = |c: &str| c.repeat(64);
    let b = serde_json::json!({ "format": FORMAT, "role": "joined", "id": id("a"), "name": "Laptop", ARCHIVE: archive,
        "records": { "id": id("b"), "name": "Tower", "host": "tower.example" } });
    write(&file(home), b.to_string().as_bytes()).unwrap();
}

#[derive(Serialize, Deserialize)]
struct KeyFile {
    key: String,
    hardware: String,
}

/// This Mac's key. `None` if there is none, or only one that was copied from another Mac. An error never holds anything of the file.
fn key(home: &Path) -> Result<Option<Key>> {
    let Some(text) = read(&key_file(home))? else {
        return Ok(None);
    };
    // serde's own error could quote the file.
    let k: KeyFile = serde_json::from_slice(&text).map_err(|_| bad("it is damaged"))?;
    let secret = unhex(&k.key).ok_or_else(|| bad("it is damaged"))?;
    if k.hardware != hardware()? {
        return Ok(None);
    }
    Key::from_bytes(&secret)
        .map(Some)
        .ok_or_else(|| bad("it is damaged"))
}

fn new_key(home: &Path) -> Result<Key> {
    let secret = Key::generate();
    let k = KeyFile {
        key: hex(&secret.to_bytes()),
        hardware: hardware()?,
    };
    write(&key_file(home), &serde_json::to_vec(&k)?)?;
    Ok(secret)
}

fn book(home: &Path) -> Result<Option<Book>> {
    let Some(text) = read(&file(home))? else {
        return Ok(None);
    };
    // Always as something wrong with the file, also if it only ends too early.
    let b: Book = serde_json::from_slice(&text).map_err(|e| bad(&e.to_string()))?;
    if b.format != FORMAT {
        return Err(bad("it is from another version of Millryte"));
    }
    let id = |s: &str| unhex(s).is_some();
    let fits = match b.role {
        Role::Joined => b.records.is_some() && b.macs.is_empty(),
        Role::Records => b.records.is_none(),
    };
    let ids = id(&b.id) && b.macs.iter().all(|m| id(&m.id)) && b.records.iter().all(|r| id(&r.id));
    // This Mac is never on its own list: whoever comes with its key is no other Mac.
    let itself = b.macs.iter().any(|m| m.id == b.id);
    if !fits || !ids || itself {
        return Err(bad("it is not as Millryte writes it"));
    }
    Ok(Some(b))
}

/// What the file says at this moment, and the id of this Mac. `None`: it has never joined one or let one in. An error is never that.
pub fn role(home: &Path) -> Result<Option<(Role, String)>> {
    Ok(me(home)?.map(|(role, id, _)| (role, id)))
}

/// The same with the name of this Mac, last.
pub fn me(home: &Path) -> Result<Option<(Role, String, String)>> {
    let _files = reading();
    let b = book(home).map_err(named(file(home)))?;
    moves_of(home, b.as_ref())?;
    Ok(b.map(|b| (b.role, b.id, b.name)))
}

/// The lines of `moves.json`, once they and `mac.json` fit together. **An error means that nobody knows whether this Mac has the records, so
/// nothing is given out.**
///
/// **Without a key, or with one of another Mac, no line gives this Mac anything**: see `moves::of_old_id`. A key that cannot be read is no missing
/// one, and an error.
pub fn moves(home: &Path) -> Result<Moves> {
    let _files = reading();
    moves_of(home, book(home).map_err(named(file(home)))?.as_ref())
}

fn moves_of(home: &Path, b: Option<&Book>) -> Result<Moves> {
    let all = lines_of(home, b)?;
    all.fit(b)?;
    Ok(all)
}

/// At the start of the app, before the first tool and before anything listens: `mac.json` can be older than the last line of `moves.json`, or lost,
/// and then it is written anew from that line. **Only the files.** What is left to do with the folders is done later, and until then this Mac is
/// joined and gives out nothing.
///
/// After `load`, because a new key comes first: the lines of the old one count for nothing.
pub fn put_right(home: &Path, name: &dyn Fn() -> String) -> Result<()> {
    let files = writing();
    let b = book(home).map_err(named(file(home)))?;
    let moves = lines_of(home, b.as_ref())?;
    if moves.last().is_none() {
        return Ok(());
    }
    let b = match b {
        Some(b) => b,
        // Lines count only for a key that is there.
        None => match key(home).map_err(named(key_file(home)))? {
            Some(k) => fresh(&k, &name()),
            None => return Ok(()),
        },
    };
    match moves.follows(&b) {
        Some(new) => {
            crate::tell!(
                "millryte: mac.json did not say what follows from moves.json, and was written anew"
            );
            files.save(home, &new)
        }
        None => Ok(()),
    }
}

fn lines_of(home: &Path, b: Option<&Book>) -> Result<Moves> {
    let line = b.map_or(Ok(None), Book::line).map_err(named(file(home)))?;
    let marks = old_records::marks(home).map_err(named(old_records::all(home)))?;
    // Nothing has ever moved here. Then not even the key is looked at.
    if line.is_none() && marks.is_empty() && !moves::is_there(home)? {
        return Ok(Moves::default());
    }
    let me = key(home).map_err(named(key_file(home)))?;
    let me = me.map(|k| hex(k.public().as_bytes()));
    if let Some(b) = b.filter(|b| me.as_ref() != Some(&b.id)) {
        // `load` gives one with the role `records` a new id. A joined one keeps the old one, until it has joined again.
        return Ok(match b.role {
            Role::Joined => moves::of_old_id(home, &b.id, line, &marks),
            Role::Records => Moves::default(),
        });
    }
    let Some(me) = me else {
        return Ok(Moves::default());
    };
    moves::load(home, &me, line.as_ref(), &marks)
}

/// Whether the records are being moved from or to this Mac, or a move was not finished under an old key.
pub fn is_moving(home: &Path) -> Result<bool> {
    let _files = reading();
    let b = book(home).map_err(named(file(home)))?;
    let m = moves_of(home, b.as_ref())?;
    Ok(b.is_some_and(|b| m.is_open(&b)))
}

/// Whether an update has to wait for a move. **Not where nobody can tell how one stands**: then nothing moves here, and a newer version can be
/// the only one that knows.
pub fn holds_up_an_update(home: &Path) -> bool {
    let _files = reading();
    let Ok(Some(b)) = book(home) else {
        return false;
    };
    moves_of(home, Some(&b)).is_ok_and(|m| (m.is_open(&b) || m.binds(&b)) && !m.is_unfinished())
}

/// For an update: whether the four stores in their places are none of its business. This Mac has joined another one, or nobody can tell whether
/// it still has the records. **Then none is backed up, and none is ever put back.**
pub fn leaves_stores_alone(home: &Path) -> Result<bool> {
    let _files = reading();
    let b = book(home).map_err(named(file(home)))?;
    let joined = b.as_ref().is_some_and(|b| b.role == Role::Joined);
    Ok(joined || moves_of(home, b.as_ref()).is_err())
}

/// With the name of the file. The user reads it.
pub(super) fn named(at: PathBuf) -> impl Fn(Error) -> Error {
    move |e| {
        let name = at.file_name().unwrap_or_default().to_string_lossy();
        Error::new(e.kind(), format!("{name}: {e}"))
    }
}

/// This Mac's key, if the list belongs to it.
fn key_of(home: &Path, b: &Book) -> Result<Option<Key>> {
    let k = key(home).map_err(named(key_file(home)))?;
    Ok(k.filter(|k| hex(k.public().as_bytes()) == b.id))
}

/// An error means: nobody knows whether this Mac has joined another. Then nothing may be opened, and nothing taken as normal.
/// `name` says what this Mac is called now. It is asked only for a list that is begun anew.
pub fn load(home: &Path, name: &dyn Fn() -> String) -> Result<Found> {
    // It can write a new list.
    let _files = writing();
    let Some(b) = book(home).map_err(named(file(home)))? else {
        return Ok(Found::Nothing);
    };
    match key_of(home, &b)? {
        Some(k) => Ok(Found::Good(Box::new(b), k)),
        None if b.role == Role::Joined => Ok(Found::JoinAgain(Box::new(b))),
        // Copied from the Mac with the records, or the key is lost. The approved Macs look for the other key, so none of them could get
        // in here. The list is kept beside it, and this Mac begins with none.
        None => {
            let aside = home.join("mac.json.from-another-mac");
            crate::tell!("millryte: the list of Macs belongs to another Mac or another key. It is kept as {}", aside.display());
            write(&aside, &serde_json::to_vec_pretty(&b)?)?;
            let k = new_key(home).map_err(named(key_file(home)))?;
            let mut mine = fresh(&k, &name());
            mine.more = b.more;
            for of_old_id in [LINE, PROMISED, TOLD] {
                mine.more.remove(of_old_id);
            }
            save_it(home, &mine)?;
            Ok(Found::Good(Box::new(mine), k))
        }
    }
}

/// This Mac as `mac.json` has it now.
#[derive(Debug, Clone, PartialEq)]
pub struct ThisMac {
    pub id: String,
    pub name: String,
    pub joined: Option<Away>,
}

/// This Mac as `mac.json` has it now. For the start line of a tool, which is made anew each time (A8 of the
/// agreement between two Macs). `None` in normal mode.
///
/// **Never the id of another Mac.** `load` gives a copied list a new one, and that can fail. A row with the wrong id keeps it for ever.
/// `InvalidData` means that the files themselves are wrong. Any other error can pass.
pub fn this_mac(home: &Path) -> Result<Option<ThisMac>> {
    let _files = reading();
    let Some(b) = book(home).map_err(named(file(home)))? else {
        moves_of(home, None)?;
        return Ok(None);
    };
    if key_of(home, &b)?.is_none() {
        let why = match b.role {
            Role::Records => "it is from another Mac, and this Mac could not get an id of its own",
            Role::Joined => {
                "it is from another Mac, or this Mac's key is gone. This Mac has to join again"
            }
        };
        return Err(named(file(home))(bad(why)));
    }
    moves_of(home, Some(&b))?;
    Ok(Some(ThisMac {
        joined: b.away(),
        id: b.id,
        name: b.name,
    }))
}

/// Whether the file says exactly this.
pub(super) fn is_saved(home: &Path, b: &Book) -> bool {
    let _files = reading();
    says(home, b)
}

fn says(home: &Path, b: &Book) -> bool {
    matches!(book(home), Ok(Some(there)) if there == *b)
}

fn fresh(key: &Key, name: &str) -> Book {
    Book {
        format: FORMAT,
        role: Role::Records,
        id: hex(key.public().as_bytes()),
        name: name.into(),
        records: None,
        macs: vec![],
        more: Map::new(),
    }
}

/// For the first time that this Mac lets one in or joins one. `mac.json` is written only when that comes to something.
pub fn begin(home: &Path, name: &str) -> Result<(Book, Key)> {
    safe_folder(home)?;
    let k = match key(home).map_err(named(key_file(home)))? {
        Some(k) => k,
        None => new_key(home).map_err(named(key_file(home)))?,
    };
    let b = fresh(&k, name);
    Ok((b, k))
}

#[cfg(test)]
pub(super) mod fails {
    thread_local!(pub static NEXT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    thread_local!(pub static BEFORE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

    // Not the next file but one after it, counted from 1.
    thread_local!(pub static ONLY: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) });

    /// As when there is no room for the new file at all.
    pub fn before() -> std::io::Result<()> {
        if let Some(n) = ONLY.take() {
            if n > 1 {
                ONLY.set(Some(n - 1));
            } else {
                return Err(std::io::ErrorKind::StorageFull.into());
            }
        }
        match BEFORE.take() {
            true => Err(std::io::ErrorKind::StorageFull.into()),
            false => Ok(()),
        }
    }

    /// As when the disk fails just after the new file is in its place.
    pub fn here() -> std::io::Result<()> {
        match NEXT.take() {
            true => Err(std::io::ErrorKind::StorageFull.into()),
            false => Ok(()),
        }
    }
}

pub fn save(home: &Path, b: &Book) -> Result<()> {
    writing().save(home, b)
}

fn save_it(home: &Path, b: &Book) -> Result<()> {
    let mut text = serde_json::to_vec_pretty(b)?;
    text.push(b'\n');
    // What cannot be read again must not take the place of what can.
    if text.len() > LIMIT {
        return Err(named(file(home))(bad("it would be too large")));
    }
    write(&file(home), &text).map_err(named(file(home)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn home() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn mode(p: &Path) -> u32 {
        p.symlink_metadata().unwrap().permissions().mode() & 0o777
    }

    fn good(h: &Path) -> (Book, Key) {
        match load(h, &|| "Now".into()).unwrap() {
            Found::Good(b, k) => (*b, k),
            _ => panic!("not good"),
        }
    }

    #[test]
    fn a_file_that_no_start_could_read_is_not_written() {
        let d = home();
        let (mut b, _) = begin(d.path(), "Mac").unwrap();
        save(d.path(), &b).unwrap();
        let before = std::fs::read(file(d.path())).unwrap();
        b.name = "x".repeat(LIMIT);
        assert!(save(d.path(), &b).is_err());
        assert_eq!(std::fs::read(file(d.path())).unwrap(), before);
    }

    fn mac() -> Mac {
        Mac {
            id: hex(Key::generate().public().as_bytes()),
            name: "Other".into(),
            sign_off: false,
            more: Map::new(),
        }
    }

    fn joined(b: &Book) -> Book {
        let m = mac();
        Book {
            role: Role::Joined,
            records: Some(Records {
                id: m.id,
                name: m.name,
                host: "other.local".into(),
                last: None,
                removed: false,
                more: Map::new(),
            }),
            ..b.clone()
        }
    }

    #[test]
    fn each_joining_has_a_mark_of_its_own_that_names_nobody() {
        let h = home();
        let mark = |archive: &str| {
            has_joined(h.path(), archive);
            let a = away(h.path()).unwrap().unwrap();
            assert_eq!((&*a.to, a.archive.as_deref()), ("Tower", Some(archive)));
            let b = book(h.path()).unwrap().unwrap();
            let ids = (b.id, b.records.unwrap().id);
            assert_eq!((a.between.this, a.between.records), ids);
            a.joining
        };
        let one = mark("20260101-000000");
        assert_eq!(one, mark("20260101-000000"));
        assert_ne!(
            one,
            mark("20260101-000001"),
            "joined again, to the same Mac"
        );
        assert!(one.len() == 16 && unhex(&one.repeat(4)).is_some(), "{one}");
        assert!(!still(h.path(), &one), "joined, and by another joining");
        assert!(still(h.path(), &mark("20260101-000000")));
        std::fs::write(file(h.path()), "{").unwrap();
        assert!(!still(h.path(), &one), "it cannot be read");
        std::fs::remove_file(file(h.path())).unwrap();
        assert!(!still(h.path(), &one), "not joined");
    }

    fn from_another_mac(h: &Path) {
        let at = key_file(h);
        let mut k: KeyFile = serde_json::from_slice(&std::fs::read(&at).unwrap()).unwrap();
        k.hardware = "00".repeat(16);
        std::fs::write(&at, serde_json::to_vec(&k).unwrap()).unwrap();
    }

    #[test]
    fn both_files_are_for_this_user_only_and_come_back_the_same() {
        let h = home();
        assert!(matches!(
            load(h.path(), &|| "Now".into()).unwrap(),
            Found::Nothing
        ));
        let (mut b, k) = begin(h.path(), "This").unwrap();
        assert!(!file(h.path()).exists(), "nothing has come of it yet");
        b.macs.push(mac());
        b.more.insert("later".into(), 1.into());
        save(h.path(), &b).unwrap();
        let (b2, k2) = good(h.path());
        assert_eq!((&b2, k2.to_bytes()), (&b, k.to_bytes()));
        assert_eq!(
            (mode(&file(h.path())), mode(&key_file(h.path()))),
            (0o600, 0o600)
        );
        let public = std::fs::read_to_string(file(h.path())).unwrap();
        assert!(
            !public.contains(&hex(&k.to_bytes())),
            "the secret is not in it"
        );
        assert_eq!(begin(h.path(), "This").unwrap().1.to_bytes(), k.to_bytes());
    }

    #[test]
    fn what_cannot_be_read_is_never_taken_as_never_joined() {
        let h = home();
        let (b, _) = begin(h.path(), "This").unwrap();
        let text = |b: &Book| serde_json::to_string(b).unwrap();
        let normal = text(&b);
        let mut both = joined(&b);
        both.macs.push(mac());
        let mut half = joined(&b);
        half.records = None;
        for wrong in [
            String::new(),
            "{".into(),
            "{}".into(),
            normal.replace("\"format\":1", "\"format\":2"),
            normal.replace("\"records\",", "\"both\","),
            normal.replace(&b.id, &b.id.to_uppercase()),
            text(&both),
            text(&half),
        ] {
            write(&file(h.path()), wrong.as_bytes()).unwrap();
            assert!(load(h.path(), &|| "Now".into()).is_err(), "{wrong}");
        }
        write(&file(h.path()), normal.as_bytes()).unwrap();
        good(h.path());
        write(&key_file(h.path()), b"{\"key\":\"secret").unwrap();
        let Err(e) = load(h.path(), &|| "Now".into()) else {
            panic!()
        };
        assert_eq!(e.to_string(), "mac.key: it is damaged");
    }

    #[test]
    fn a_file_that_somebody_else_could_have_written_is_not_read() {
        let h = home();
        let (b, _) = begin(h.path(), "This").unwrap();
        save(h.path(), &b).unwrap();
        let open = |p: &Path, m| std::fs::set_permissions(p, PermissionsExt::from_mode(m)).unwrap();
        for at in [file(h.path()), key_file(h.path())] {
            open(&at, 0o644);
            assert!(load(h.path(), &|| "Now".into()).is_err());
            open(&at, 0o600);
            let real = h.path().join("elsewhere");
            std::fs::rename(&at, &real).unwrap();
            symlink(&real, &at).unwrap();
            assert!(load(h.path(), &|| "Now".into()).is_err(), "through a link");
            std::fs::rename(&real, &at).unwrap();
        }
        good(h.path());
        open(h.path(), 0o777);
        assert!(save(h.path(), &b).is_err(), "a folder for everybody");
        open(h.path(), 0o700);
    }

    #[test]
    fn a_link_that_waits_in_the_way_of_the_key_is_not_followed() {
        let h = home();
        let trap = h.path().join("trap");
        std::fs::write(&trap, "mine").unwrap();
        symlink(&trap, h.path().join("mac.key.new")).unwrap();
        begin(h.path(), "This").unwrap();
        assert_eq!(std::fs::read_to_string(&trap).unwrap(), "mine");
        assert!(key_file(h.path()).symlink_metadata().unwrap().is_file());
    }

    #[test]
    fn a_copy_on_another_mac_does_not_believe_that_it_is_the_first() {
        // The Mac with the records: a new id, nobody approved, and the old list set aside.
        let h = home();
        let (mut b, k) = begin(h.path(), "This").unwrap();
        b.macs.push(mac());
        save(h.path(), &b).unwrap();
        from_another_mac(h.path());
        let (now, new) = good(h.path());
        assert_ne!(new.to_bytes(), k.to_bytes());
        assert_eq!((now.role, now.macs.len()), (Role::Records, 0));
        assert_eq!(now.id, hex(new.public().as_bytes()));
        assert_eq!(now.name, "Now", "two Macs with one name");
        assert!(h.path().join("mac.json.from-another-mac").exists());
        assert_eq!(good(h.path()).0, now, "and it stays so");

        // A joined Mac: it stays joined, or commands would write to its own records, and has to join again.
        let h = home();
        let (b, _) = begin(h.path(), "This").unwrap();
        save(h.path(), &joined(&b)).unwrap();
        good(h.path());
        from_another_mac(h.path());
        assert!(
            matches!(load(h.path(), &|| "Now".into()).unwrap(), Found::JoinAgain(b) if b.role == Role::Joined)
        );
        std::fs::remove_file(key_file(h.path())).unwrap();
        assert!(matches!(
            load(h.path(), &|| "Now".into()).unwrap(),
            Found::JoinAgain(_)
        ));
    }

    /// Giving a copied list a new id can fail in the middle, as on a full disk.
    #[test]
    fn a_tool_never_gets_the_id_of_another_mac() {
        let wrong = |h: &Path| {
            let e = this_mac(h).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::InvalidData, "{e}");
            e.to_string()
        };
        for stuck in ["mac.json.from-another-mac.new", "mac.json.new"] {
            let h = home();
            assert_eq!(this_mac(h.path()).unwrap(), None);
            let (b, _) = begin(h.path(), "Old").unwrap();
            save(h.path(), &b).unwrap();
            let mac = |id: &str, name: &str| {
                Some(ThisMac {
                    id: id.into(),
                    name: name.into(),
                    joined: None,
                })
            };
            let old = mac(&b.id, "Old");
            assert_eq!(this_mac(h.path()).unwrap(), old);
            from_another_mac(h.path());
            assert!(wrong(h.path()).contains("from another Mac"));
            let stuck = h.path().join(stuck);
            std::fs::create_dir(&stuck).unwrap();
            assert!(load(h.path(), &|| "Now".into()).is_err());
            assert!(wrong(h.path()).contains("from another Mac"));
            std::fs::remove_dir(&stuck).unwrap();
            let (now, _) = good(h.path());
            assert_ne!(now.id, b.id);
            assert_eq!(this_mac(h.path()).unwrap(), mac(&now.id, "Now"));
        }
        let h = home();
        let (b, _) = begin(h.path(), "Old").unwrap();
        save(h.path(), &joined(&b)).unwrap();
        let to = joined(&b).records.unwrap().name;
        let away = this_mac(h.path()).unwrap().unwrap().joined;
        assert_eq!(away.unwrap().to, to);
        write(&key_file(h.path()), b"{").unwrap();
        assert_eq!(wrong(h.path()), "mac.key: it is damaged");
        std::fs::remove_file(key_file(h.path())).unwrap();
        assert!(wrong(h.path()).contains("has to join again"));
        for text in ["", "{", "{}"] {
            write(&file(h.path()), text.as_bytes()).unwrap();
            assert!(wrong(h.path()).starts_with("mac.json: "));
        }
    }

    #[test]
    fn a_file_of_somebody_else_does_not_count() {
        let me = unsafe { libc::geteuid() };
        assert!(only_mine(me, 0o100600));
        assert!(!only_mine(me + 1, 0o100600));
        for mode in [0o100640, 0o100604, 0o100620, 0o100601] {
            assert!(!only_mine(me, mode), "{mode:o}");
        }
    }

    #[test]
    fn a_mac_on_its_own_list_is_refused_and_every_id_is_64_small_digits() {
        let h = home();
        let (mut b, _) = begin(h.path(), "Mac").unwrap();
        b.macs = vec![mac()];
        save(h.path(), &b).unwrap();
        assert!(load(h.path(), &|| "Mac".into()).is_ok());
        let text: Value = serde_json::from_slice(&std::fs::read(file(h.path())).unwrap()).unwrap();
        for id in [&text["id"], &text["macs"][0]["id"]] {
            let id = id.as_str().unwrap();
            assert_eq!(id.len(), 64);
            assert!(id.bytes().all(|b| b"0123456789abcdef".contains(&b)), "{id}");
        }
        let good = b.macs[0].id.clone();
        for wrong in [b.id.clone(), good.to_uppercase(), good[1..].into()] {
            b.macs[0].id = wrong;
            save(h.path(), &b).unwrap();
            assert!(load(h.path(), &|| "Mac".into()).is_err());
        }
    }

    /// The lines of this Mac in `moves.json`, all of one move with `other`.
    fn lines(h: &Path, b: &Book, kinds: &[&str]) {
        let other = b.records.as_ref().map_or("cd".repeat(32), |r| r.id.clone());
        let line = |kind: &&str| {
            serde_json::json!({ "mac": b.id, "kind": kind, "move": "1",
                "other": { "id": other, "name": "Studio", "host": "studio.example" }, "copy": "c1", "sha256": "5".repeat(64),
                "macs": [{ "id": "ef".repeat(32), "name": "Air" }], "archive": "20261229T000000.000Z" })
        };
        let all: Vec<_> = kinds.iter().map(line).collect();
        let text = serde_json::json!({ "format": 1, "lines": all }).to_string();
        write(&moves::file(h), text.as_bytes()).unwrap();
    }

    fn names(b: &mut Book, kind: &str) {
        let line = serde_json::json!({ "kind": kind, "move": "1" });
        b.more.insert(LINE.into(), line);
    }

    fn gives_out_nothing(h: &Path) -> String {
        let e = this_mac(h).unwrap_err();
        assert!(away(h).is_err() && role(h).is_err() && moves(h).is_err());
        assert!(is_moving(h).is_err(), "nobody can tell");
        assert!(leaves_stores_alone(h).unwrap(), "an update leaves them");
        assert!(!holds_up_an_update(h), "but it may be made");
        e.to_string()
    }

    /// Normal mode, and a Mac that has only joined another one. A key that cannot be read stops neither where it did not before.
    #[test]
    fn where_nothing_has_ever_moved_nothing_more_is_read() {
        let h = home();
        assert_eq!(moves(h.path()).unwrap(), Moves::default());
        assert!(!leaves_stores_alone(h.path()).unwrap());
        assert_eq!(std::fs::read_dir(h.path()).unwrap().count(), 0);
        has_joined(h.path(), "one");
        write(&key_file(h.path()), b"{").unwrap();
        assert!(away(h.path()).unwrap().is_some());
        assert_eq!(moves(h.path()).unwrap(), Moves::default());
        assert!(!is_moving(h.path()).unwrap() && leaves_stores_alone(h.path()).unwrap());
    }

    #[test]
    fn a_mac_whose_lines_are_not_clear_gives_out_nothing() {
        let h = home();
        let h = h.path();
        let (mut b, _) = begin(h, "This").unwrap();
        save(h, &b).unwrap();
        // 1: it cannot be read. Also without a `mac.json`, where it would count as a Mac on its own.
        write(&moves::file(h), b"{").unwrap();
        gives_out_nothing(h);
        std::fs::remove_file(file(h)).unwrap();
        gives_out_nothing(h);
        // 2: it is missing, and `mac.json` names a line, or an archive has a mark of this Mac.
        std::fs::remove_file(moves::file(h)).unwrap();
        names(&mut b, "records");
        save(h, &b).unwrap();
        assert!(gives_out_nothing(h).contains("missing"));
        b.more.remove(LINE);
        save(h, &b).unwrap();
        this_mac(h).unwrap();
        let archive = h.join("old-records/20261229T000000.000Z");
        std::fs::create_dir_all(&archive).unwrap();
        let marked = |mac: &str| {
            let about = serde_json::json!({ "format": 1, "made": "x", "finished": true, "tools": [],
                "moved": { "mac": mac, "id": "1", "to": "Studio" } });
            std::fs::write(archive.join("about.json"), about.to_string()).unwrap();
        };
        marked(&b.id);
        assert!(gives_out_nothing(h).contains("moved"));
        marked(&"cd".repeat(32));
        this_mac(h).unwrap();
        // A mark could be in a folder that cannot be read. The user hears which one it is.
        let may = |mode| {
            let to = std::os::unix::fs::PermissionsExt::from_mode(mode);
            std::fs::set_permissions(h.join("old-records"), to).unwrap()
        };
        may(0o000);
        let why = gives_out_nothing(h);
        may(0o700);
        assert!(why.contains("old-records"), "{why}");
        // 3: `mac.json` names a line that it does not have.
        lines(h, &b, &["takes"]);
        names(&mut b, "records");
        save(h, &b).unwrap();
        assert!(gives_out_nothing(h).contains("older"));
        // And both fit together.
        lines(h, &b, &["takes", "records"]);
        assert!(this_mac(h).unwrap().is_some());
        // A field that this version does not understand is no "no line".
        b.more.insert(LINE.into(), 1.into());
        save(h, &b).unwrap();
        gives_out_nothing(h);
    }

    /// The last line decides, and `mac.json` has to follow. Until a later version repairs that, nothing is given out.
    #[test]
    fn a_mac_json_that_did_not_follow_the_last_line_counts_for_nothing() {
        for (kind, fits_records, fits_joined) in [
            ("gives", false, true),
            ("done", false, true),
            ("joined", false, true),
            ("takes", false, true),
            ("undone", true, false),
            ("records", true, false),
        ] {
            let h = home();
            let h = h.path();
            let (b, _) = begin(h, "This").unwrap();
            for (b, fits) in [(joined(&b), fits_joined), (b, fits_records)] {
                save(h, &b).unwrap();
                lines(h, &b, &[kind]);
                assert_eq!(this_mac(h).is_ok(), fits, "{kind} {:?}", b.role);
            }
        }
        // `given` only once it is named: the other Mac hears of a line only when `mac.json` allows no more than that line.
        let h = home();
        let h = h.path();
        let (b, _) = begin(h, "This").unwrap();
        let mut b = joined(&b);
        lines(h, &b, &["gives", "given"]);
        for kind in ["gives", "given"] {
            names(&mut b, kind);
            save(h, &b).unwrap();
            assert_eq!(this_mac(h).is_ok(), kind == "given");
        }
        assert!(is_moving(h).unwrap() && holds_up_an_update(h));
    }

    /// "Missing" and "cannot be read" are two things. Only the first makes this Mac another one.
    #[test]
    fn a_key_that_cannot_be_read_is_not_a_missing_one() {
        let made = |h: &Path| {
            let (mut b, _) = begin(h, "This").unwrap();
            names(&mut b, "records");
            save(h, &b).unwrap();
            lines(h, &b, &["takes", "records"]);
            b
        };
        let all = |h: &Path| {
            let text = |p: PathBuf| std::fs::read(p).ok();
            (text(file(h)), text(moves::file(h)))
        };
        let h = home();
        let h = h.path();
        let b = made(h);
        let before = all(h);
        std::fs::set_permissions(key_file(h), PermissionsExt::from_mode(0o000)).unwrap();
        gives_out_nothing(h);
        assert!(load(h, &|| "Now".into()).is_err());
        assert_eq!(all(h), before, "nothing is changed, and the line stays");
        std::fs::set_permissions(key_file(h), PermissionsExt::from_mode(0o600)).unwrap();
        assert_eq!(good(h).0, b);

        // Lost, or in a home folder that was copied to another Mac: a new id, and the old line does not stop it for good.
        for lost in [true, false] {
            let h = home();
            let h = h.path();
            let b = made(h);
            match lost {
                true => std::fs::remove_file(key_file(h)).unwrap(),
                false => from_another_mac(h),
            }
            let now = good(h).0;
            assert!(now.id != b.id && !now.more.contains_key(LINE));
            assert_eq!(moves(h).unwrap(), Moves::default());
            assert!(this_mac(h).unwrap().is_some());
        }
    }

    /// `given` can only ever come to the old id, so that copy can never be taken. It would block this Mac for good.
    #[test]
    fn a_copy_that_was_never_decided_does_not_stop_a_mac_with_a_new_key() {
        let h = home();
        let h = h.path();
        let (b, _) = begin(h, "This").unwrap();
        save(h, &joined(&b)).unwrap();
        let copy = h.join("incoming/1/c1");
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::write(copy.join("records.json"), "{}").unwrap();
        for lines in [None, Some(r#"{ "format": 1, "lines": [] }"#)] {
            if let Some(text) = lines {
                write(&moves::file(h), text.as_bytes()).unwrap();
            }
            from_another_mac(h);
            assert!(matches!(load(h, &|| "Now".into()), Ok(Found::JoinAgain(_))));
            assert!(!moves(h).unwrap().is_unfinished() && !is_moving(h).unwrap());
            assert!(copy.join("records.json").exists());
        }
    }

    #[test]
    fn a_joined_mac_that_lost_its_key_in_the_middle_of_a_move_knows_that() {
        for (kinds, open) in [
            (&["takes"][..], true),
            (&["gives", "given"], true),
            (&["gives", "given", "done"], false),
            (&["joined", "gave_up"], false),
        ] {
            let h = home();
            let h = h.path();
            let (b, _) = begin(h, "This").unwrap();
            let b = joined(&b);
            save(h, &b).unwrap();
            lines(h, &b, kinds);
            from_another_mac(h);
            assert!(matches!(load(h, &|| "Now".into()), Ok(Found::JoinAgain(_))));
            assert_eq!(moves(h).unwrap().is_unfinished(), open, "{kinds:?}");
            assert_eq!(is_moving(h).unwrap(), open, "{kinds:?}");
            assert!(!holds_up_an_update(h), "{kinds:?}");
            assert!(away(h).unwrap().is_some(), "still joined: {kinds:?}");
        }
    }
}
