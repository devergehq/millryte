//! What is kept about other Macs, in the app's folder.
//!
//! | File | What | Who reads it |
//! |---|---|---|
//! | `mac.json` | Which mode this Mac is in, its id, and the Macs that are approved | The app, and the launcher before every command |
//! | `mac.key` | This Mac's secret key | The app only |
//!
//! **No `mac.json`: this Mac has never joined another one and let none in.** Everything is as if this module were not there. The file is
//! never deleted once it is there, because a joined Mac without it would quietly write to a store of its own.
//!
//! The key is in a file and not in the keychain. A program that can read the user's files can already change the four stores and this
//! list, so the keychain would add little, and it asks questions when an app is signed in another way. The id of the hardware beside the
//! key is **no protection against an attacker**, who can write another one there. It is for copies made in good faith: after a move to
//! a new Mac, the copy has to know that it is not the old one.

use super::net::Key;
use super::speaks::Between;
use super::wire::{hex, unhex};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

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

/// The name of the folder with this Mac's own records, while it has joined another one: see `old_records`.
const ARCHIVE: &str = "old_records";

impl Book {
    pub fn archive(&self) -> Option<&str> {
        self.more.get(ARCHIVE)?.as_str()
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
    let b = book(home).map_err(named(file(home)))?;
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

fn bad(why: &str) -> Error {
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

/// Never through a link, and never a file that somebody else can read or has put there. `None` if there is none.
fn read(at: &Path) -> Result<Option<Vec<u8>>> {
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
    f.take(4 << 20).read_to_end(&mut all)?;
    Ok(Some(all))
}

/// Whole or not at all, on the disk when this returns, and from its first moment for this user only.
fn write(at: &Path, text: &[u8]) -> Result<()> {
    let folder = at.parent().ok_or_else(|| bad("no folder"))?;
    safe_folder(folder)?;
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
    let b = book(home).map_err(named(file(home)))?;
    Ok(b.map(|b| (b.role, b.id)))
}

/// The same with the name of this Mac, last.
pub fn me(home: &Path) -> Result<Option<(Role, String, String)>> {
    let b = book(home).map_err(named(file(home)))?;
    Ok(b.map(|b| (b.role, b.id, b.name)))
}

/// With the name of the file. The user reads it.
fn named(at: PathBuf) -> impl Fn(Error) -> Error {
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
            save(home, &mine)?;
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
    let Some(b) = book(home).map_err(named(file(home)))? else {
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
    Ok(Some(ThisMac {
        joined: b.away(),
        id: b.id,
        name: b.name,
    }))
}

/// Whether the file says exactly this.
pub(super) fn is_saved(home: &Path, b: &Book) -> bool {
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

    /// As when the disk fails just after the new file is in its place.
    pub fn here() -> std::io::Result<()> {
        match NEXT.take() {
            true => Err(std::io::ErrorKind::StorageFull.into()),
            false => Ok(()),
        }
    }
}

pub fn save(home: &Path, b: &Book) -> Result<()> {
    let mut text = serde_json::to_vec_pretty(b)?;
    text.push(b'\n');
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
}
