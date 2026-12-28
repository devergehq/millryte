//! A Mac that joins another one sets its own records aside, untouched: `~/.millryte/old-records/<time>/<tool>`.
//!
//! Each tool's whole folder is exchanged with a small one, the placeholder, in one step of the disk. The placeholder stays where the
//! records were. It can only be read, so a tool that was started by hand finds no store there and cannot make one.
//!
//! **`mac.json` decides, and nothing here does.** The records are out of their place only while it says `joined`, and it names the folder.
//! So `put_aside` can be called again after any stop, and does what is left to do. See "Old records" in docs/app.md.

use crate::config::Config;
use crate::update::look::Quiet;
use crate::update::release::sha256;
use crate::update::store;
use crate::update::swap::exchange;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::{CString, OsStr, OsString};
use std::fs::{File, Permissions};
use std::io::{Error, ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

const FORMAT: u32 = 1;
const ABOUT: &str = "about.json";
/// The only file in a placeholder.
const NOTE: &str = "Where these records are.txt";
/// What SQLite can have beside a store, and what belongs to the records. `-shm` does not: it is made anew.
const PARTS: [&str; 3] = ["", "-wal", "-journal"];

type Result<T> = std::result::Result<T, String>;

/// Where one tool has its records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub tool: String,
    pub title: String,
    pub folder: PathBuf,
    /// The store's name in it.
    pub store: OsString,
}

impl Place {
    pub fn store(&self) -> PathBuf {
        self.folder.join(&self.store)
    }
}

/// What is known about one tool's records in the archive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub tool: String,
    /// Where the folder was, and where it goes when this Mac leaves the other one.
    pub from: PathBuf,
    /// This Mac may have had no such tool before.
    pub had_folder: bool,
    /// How many rows each table has. Empty without a store.
    pub rows: BTreeMap<String, u64>,
    /// The files of the store with their SHA-256.
    pub files: BTreeMap<String, String>,
    /// They were not the same after they had been set aside. Nothing was changed then, and nothing is.
    #[serde(default)]
    pub differs: Option<String>,
}

/// `about.json`, for the user and for the way back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct About {
    pub format: u32,
    pub made: String,
    /// All of them are here, and were compared.
    pub finished: bool,
    pub tools: Vec<Kept>,
}

fn all(home: &Path) -> PathBuf {
    home.join("old-records")
}

/// The folder with this name, as `mac.json` has it. The name is only a name, and leads nowhere else.
pub fn folder(home: &Path, name: &str) -> Result<PathBuf> {
    let plain = !name.is_empty() && !name.starts_with('.') && !name.contains('/');
    if plain {
        Ok(all(home).join(name))
    } else {
        Err(format!(
            "mac.json names a folder for the old records that cannot be: {name}"
        ))
    }
}

pub fn about(archive: &Path) -> Result<About> {
    let at = archive.join(ABOUT);
    let bad = |e: String| format!("{}: {e}", at.display());
    let text = std::fs::read(&at).map_err(|e| bad(e.to_string()))?;
    let a: About = serde_json::from_slice(&text).map_err(|e| bad(e.to_string()))?;
    if a.format != FORMAT {
        return Err(bad("it is from another version of Millryte".into()));
    }
    Ok(a)
}

fn save(archive: &Path, a: &About) -> std::io::Result<()> {
    let (at, new) = (archive.join(ABOUT), archive.join("about.json.new"));
    let mut f = File::create(&new)?;
    f.write_all(&serde_json::to_vec_pretty(a)?)?;
    f.sync_all()?;
    std::fs::rename(&new, &at)?;
    File::open(archive)?.sync_all()
}

// ---------------------------------------------------------------- before anything is asked of the other Mac

/// Where the tools have their records. `variable` reads the environment of the user.
///
/// **An error if one is somewhere else than Millryte says.** Its records would be left behind without a word.
pub fn places(config: &Config, variable: impl Fn(&str) -> Option<OsString>) -> Result<Vec<Place>> {
    let mut all: Vec<Place> = vec![];
    for t in &config.tools {
        let of = |e: &str| format!("{}: {e}", t.title);
        let store = t.store_path().map_err(of)?;
        let v = t.store.as_ref().map(|s| s.variable.clone());
        let v = v.unwrap_or_default();
        if let Some(other) = variable(&v).filter(|o| !o.is_empty() && Path::new(o) != store) {
            return Err(of(&format!(
                "{v} says that its records are in {}, and Millryte cannot set those aside",
                Path::new(&other).display()
            )));
        }
        let (Some(folder), Some(name)) = (store.parent(), store.file_name()) else {
            return Err(of("the path of its store is not one"));
        };
        // Everything in the folder goes along, so it has to be the tool's own.
        let shared = |p: &Place| p.folder.starts_with(folder) || folder.starts_with(&p.folder);
        let ours = config.home.starts_with(folder) || folder.starts_with(&config.home);
        if ours || crate::env::home().starts_with(folder) || all.iter().any(shared) {
            return Err(of(&format!(
                "its records are in {}, which is not a folder of its own",
                folder.display()
            )));
        }
        all.push(Place {
            tool: t.name.clone(),
            title: t.title.clone(),
            folder: folder.into(),
            store: name.into(),
        });
    }
    Ok(all)
}

/// `None` if there is nothing.
fn there(at: &Path) -> std::io::Result<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(at) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}

/// Whether the folders can be exchanged. Nothing is changed. Known before the user is asked anything, and looked at again before `mac.json`
/// is written, because after that this Mac has joined.
pub fn check(home: &Path, places: &[Place]) -> Result<()> {
    let disk = std::fs::metadata(home).map_err(|e| e.to_string())?.dev();
    let mut bytes = 0;
    for p in places {
        let of = |e: &str| format!("{}: {} {e}", p.title, p.folder.display());
        let io = |e: Error| of(&format!("cannot be read: {e}"));
        let parent = p.folder.parent().unwrap_or(Path::new("/"));
        if std::fs::metadata(parent).map_err(io)?.dev() != disk {
            return Err(of("is on another disk than Millryte's folder"));
        }
        let Some(m) = there(&p.folder).map_err(io)? else {
            continue;
        };
        if m.is_symlink() {
            return Err(of("is a link to another folder"));
        }
        if !m.is_dir() {
            return Err(of("is not a folder"));
        }
        if m.dev() != disk {
            return Err(of("is on another disk than Millryte's folder"));
        }
        if is_placeholder(&p.folder).map_err(io)? {
            return Err(of("holds no records. They were set aside before"));
        }
        use std::os::macos::fs::MetadataExt as _;
        let locked = libc::UF_IMMUTABLE | libc::UF_APPEND | libc::SF_IMMUTABLE | libc::SF_APPEND;
        if m.st_flags() & locked != 0 || m.uid() != unsafe { libc::geteuid() } {
            return Err(of(
                "cannot be moved. It is locked, or belongs to another user",
            ));
        }
        if m.mode() & 0o300 != 0o300 {
            return Err(of("cannot be moved, because it can only be read"));
        }
        for part in PARTS {
            let at = beside(&p.store(), part);
            match there(&at).map_err(io)? {
                Some(m) if !m.is_file() => return Err(of("has a store that is a link")),
                // The copy that is counted takes none, but SQLite may write as much as is in the log.
                Some(m) if !part.is_empty() => bytes += m.len(),
                _ => {}
            }
        }
    }
    store::room(home, bytes).map_err(|e| e.to_string())
}

fn beside(store: &Path, part: &str) -> PathBuf {
    let mut at = store.as_os_str().to_owned();
    at.push(part);
    at.into()
}

// ---------------------------------------------------------------- the archive, not in use yet

/// Counts, and prepares a folder with a placeholder for each tool. Gives its name, which belongs into `mac.json`. The records are still in
/// their places. Until `mac.json` names it, the folder is of no use, and `clear_unused` deletes it.
pub fn prepare(home: &Path, places: &[Place], quiet: &Quiet) -> Result<String> {
    check(home, places)?;
    let made = store::now();
    let archive = folder(home, &made)?;
    let cannot = |e: Error| format!("The folder for the old records could not be made: {e}");
    let mut tools = vec![];
    for p in places {
        quiet.covers(&p.store()).map_err(|e| e.to_string())?;
        let had_folder = there(&p.folder).map_err(cannot)?.is_some();
        let (rows, files) = contents(home, &p.store()).map_err(|e| format!("{}: {e}", p.title))?;
        tools.push(Kept {
            tool: p.tool.clone(),
            from: p.folder.clone(),
            had_folder,
            rows,
            files,
            differs: None,
        });
    }
    let make = || {
        store::folder(&all(home))?;
        std::fs::create_dir(&archive)?;
        store::folder(&archive)?;
        for p in places {
            placeholder(&archive.join(&p.tool), &p.title, &archive)?;
        }
        let a = About {
            format: FORMAT,
            made: made.clone(),
            finished: false,
            tools,
        };
        save(&archive, &a)?;
        File::open(all(home))?.sync_all()?;
        File::open(home)?.sync_all()
    };
    match make() {
        Ok(()) => Ok(made),
        Err(e) => {
            // Only what was made here. With this name there could have been one before.
            if only_ours(&archive).unwrap_or(false) {
                let _ = std::fs::remove_dir_all(&archive);
            }
            Err(cannot(e))
        }
    }
}

/// Not read-only yet: macOS does not exchange such a folder.
fn placeholder(at: &Path, title: &str, archive: &Path) -> std::io::Result<()> {
    store::folder(at)?;
    let mut f = File::create(at.join(NOTE))?;
    let text = format!(
        "This Mac has joined another Mac, and {title} uses the records there.\n\n\
         The records that this Mac had before are set aside, unchanged, in\n{}\n\n\
         Please leave this folder as it is. It keeps an older {title} from starting new records here.\n",
        archive.display()
    );
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    File::open(at)?.sync_all()
}

/// Whether this folder is one of ours, with nothing else in it. The Finder may have left its own file.
fn is_placeholder(at: &Path) -> std::io::Result<bool> {
    if !there(at)?.is_some_and(|m| m.is_dir()) {
        return Ok(false);
    }
    let mut note = false;
    for e in std::fs::read_dir(at)? {
        let name = e?.file_name();
        if name == OsStr::new(NOTE) {
            note = true;
        } else if name != OsStr::new(".DS_Store") {
            return Ok(false);
        }
    }
    Ok(note)
}

/// The rows of each table and the hash of each file. The store itself is only read as a file, and SQLite sees a clone of it: opening the
/// store would change it.
#[allow(clippy::type_complexity)]
fn contents(home: &Path, at: &Path) -> Result<(BTreeMap<String, u64>, BTreeMap<String, String>)> {
    let copies = home.join("old-records.counting");
    let clean = || match std::fs::remove_dir_all(&copies) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    let io = |e: Error| format!("its records could not be counted: {e}");
    let name = at.file_name().unwrap_or_default();
    let mut files = BTreeMap::new();
    clean().map_err(io)?;
    store::folder(&copies).map_err(io)?;
    let mut count = || {
        for part in PARTS {
            let from = beside(at, part);
            if there(&from).map_err(io)?.is_none() {
                continue;
            }
            clone(&from, &beside(&copies.join(name), part)).map_err(io)?;
            let named = from.file_name().unwrap_or_default().to_string_lossy();
            files.insert(named.into_owned(), sha256(&from).map_err(io)?);
        }
        if there(at).map_err(io)?.is_none() {
            return Ok(BTreeMap::new());
        }
        let rows = store::rows_of_copy(&copies.join(name));
        rows.map_err(|e| format!("its records could not be counted: {e}"))
    };
    let rows = count();
    let _ = clean();
    Ok((rows?, files))
}

fn clone(from: &Path, to: &Path) -> std::io::Result<()> {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(Error::other);
    let (from, new) = (c(from)?, c(to)?);
    if unsafe { libc::clonefile(from.as_ptr(), new.as_ptr(), 0) } != 0 {
        return Err(Error::last_os_error());
    }
    std::fs::set_permissions(to, Permissions::from_mode(0o600))
}

/// Deletes the archives that were prepared and never used. `named` is the one in `mac.json`. **One with a folder of the user in it stays**,
/// whatever its `about.json` says.
pub fn clear_unused(home: &Path, named: Option<&str>) -> std::io::Result<()> {
    let found = match std::fs::read_dir(all(home)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    for e in found {
        let e = e?;
        let used = named.is_some_and(|n| e.file_name() == OsStr::new(n));
        if !used && e.file_type()?.is_dir() && only_ours(&e.path())? {
            std::fs::remove_dir_all(e.path())?;
        }
    }
    Ok(())
}

fn only_ours(archive: &Path) -> std::io::Result<bool> {
    let ours = ["about.json", "about.json.new", ".DS_Store"].map(OsStr::new);
    for e in std::fs::read_dir(archive)? {
        let e = e?;
        let half = || std::io::Result::Ok(std::fs::read_dir(e.path())?.next().is_none());
        if !ours.contains(&&*e.file_name())
            && !(e.file_type()?.is_dir() && (is_placeholder(&e.path())? || half()?))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

// ---------------------------------------------------------------- this Mac has joined

/// The stores to look at before `put_aside`: where they were, and where they go. Either can be open.
pub fn stores(places: &[Place], archive: &Path) -> Vec<PathBuf> {
    let both = |p: &Place| [p.store(), archive.join(&p.tool).join(&p.store)];
    places.iter().flat_map(both).collect()
}

/// Puts each folder into the archive that is not there yet, and compares what is in it with what was counted before. **Only when `mac.json`
/// says `joined` and names this archive.** Call it again after an error or a stop.
///
/// A difference is no error. It is in what this gives, and nothing is changed or put back because of it.
pub fn put_aside(home: &Path, places: &[Place], archive: &Path, quiet: &Quiet) -> Result<About> {
    let mut a = about(archive)?;
    if a.finished && places.iter().all(|p| is_done(p, archive)) {
        return Ok(a);
    }
    for s in stores(places, archive) {
        quiet.covers(&s).map_err(|e| e.to_string())?;
    }
    for p in places {
        let of = |e: Error| format!("{} could not be set aside: {e}", p.folder.display());
        one(p, archive).map_err(of)?;
        crate::kill_here("old-records", &p.tool, || {});
    }
    // Once compared, never again: the user may open the archive.
    if !a.finished {
        for k in &mut a.tools {
            let Some(p) = places.iter().find(|p| p.tool == k.tool) else {
                continue;
            };
            let now = contents(home, &archive.join(&p.tool).join(&p.store));
            k.differs = match now {
                Ok((rows, files)) if rows == k.rows && files == k.files => None,
                Ok((rows, _)) if rows != k.rows => Some("the numbers of rows are others".into()),
                Ok(_) => Some("the numbers of rows are the same, but not the files".into()),
                Err(e) => Some(e),
            };
        }
        a.finished = true;
        save(archive, &a).map_err(|e| format!("{}: {e}", archive.join(ABOUT).display()))?;
        crate::kill_here("old-records", "finished", || {});
    }
    Ok(a)
}

fn is_done(p: &Place, archive: &Path) -> bool {
    let read_only = || there(&p.folder).is_ok_and(|m| m.is_some_and(|m| m.mode() & 0o222 == 0));
    is_placeholder(&p.folder).unwrap_or(false)
        && read_only()
        && !is_placeholder(&archive.join(&p.tool)).unwrap_or(true)
}

/// One folder, from wherever an earlier try has left it.
fn one(p: &Place, archive: &Path) -> std::io::Result<()> {
    let kept = archive.join(&p.tool);
    if !is_placeholder(&p.folder)? {
        let (here, ours) = (there(&p.folder)?.is_some(), is_placeholder(&kept)?);
        match (here, ours) {
            (true, true) => exchange(&p.folder, &kept)?,
            (false, true) => put(&kept, &p.folder)?,
            // Somebody has deleted the placeholder. The records are in the archive, or there never were any.
            (false, false) => {
                let new = archive.join(format!("{}.new", p.tool));
                placeholder(&new, &p.title, archive)?;
                put(&new, &p.folder)?;
            }
            // Deleted, and then a tool has made new records. They are not the old ones, and nobody has said what is to become of them.
            (true, false) => {
                return Err(Error::other(
                    "there are new records in this folder, and the old ones are set aside already",
                ))
            }
        }
    }
    std::fs::set_permissions(&p.folder, Permissions::from_mode(0o500))?;
    File::open(&p.folder)?.sync_all()
}

/// Rename, but never over something.
fn put(from: &Path, to: &Path) -> std::io::Result<()> {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(Error::other);
    let (a, b) = (c(from)?, c(to)?);
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) } != 0 {
        return Err(Error::last_os_error());
    }
    for p in [from, to] {
        if let Some(folder) = p.parent() {
            File::open(folder)?.sync_all()?;
        }
    }
    Ok(())
}
