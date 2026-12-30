//! A Mac that joins another one sets its own records aside, untouched: `~/.millryte/old-records/<time>/<tool>`.
//!
//! Each tool's whole folder is exchanged with a small one, the placeholder, in one step of the disk. The placeholder stays where the
//! records were. It can only be read, so a tool that was started by hand finds no store there and cannot make one.
//!
//! **`mac.json` decides, and nothing here does.** The records are out of their place only while it says `joined`, and it names the folder.
//! So `put_aside` can be called again after any stop, and does what is left to do. `put_back` comes before `mac.json` says otherwise, and
//! after a stop in the middle of it `put_aside` undoes it. See "Old records" in docs/app.md.

use crate::config::{Config, ToolConfig};
use crate::update::look::Quiet;
use crate::update::store::{self, Problem};
use crate::update::swap::exchange;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::{CString, OsStr, OsString};
use std::fs::{File, Permissions};
use std::io::{Error, ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

const FORMAT: u32 = 1;
const ABOUT: &str = "about.json";
/// 1 December 2026, in seconds since 1970. No Millryte could join a Mac before that.
const NO_MILLRYTE_BEFORE: u64 = 1_796_083_200;
/// The only file in a placeholder.
const NOTE: &str = "Where these records are.txt";
/// What SQLite can have beside a store, and what belongs to the records. `-shm` does not: it is made anew.
pub(crate) const PARTS: [&str; 3] = ["", "-wal", "-journal"];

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
    /// The Millryte whose tools used the records last. `None`: nobody knows.
    #[serde(default)]
    pub millryte: Option<String>,
    /// All of them are here, and were compared.
    pub finished: bool,
    /// They were set aside to move to another Mac, and not because this one joined it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<Moved>,
    pub tools: Vec<Kept>,
}

/// The mark of a move. It decides nothing. **But records with it are never put back by a person:** then two Macs could have them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Moved {
    /// This Mac's id. The mark counts also in a copy on another one: there the records are no better.
    pub mac: String,
    /// The id of the move.
    pub id: String,
    /// What the other Mac is called.
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made_on: Option<MadeOn>,
}

/// The hardware that a mark was made on: see `keep::made_on`. **It stands in the file and nowhere else**, so it does not print itself.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MadeOn(pub String);

impl std::fmt::Debug for MadeOn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MadeOn(..)")
    }
}

impl About {
    /// When they were set aside, in seconds since 1970. `None`: it does not say, or this Mac's clock was wrong then or is wrong now.
    pub fn set_aside(&self) -> Option<u64> {
        let now = store::seconds(&store::now())?;
        store::seconds(&self.made).filter(|at| (NO_MILLRYTE_BEFORE..=now).contains(at))
    }
}

/// What the menu and `millryte status` say about them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Old {
    pub folder: PathBuf,
    /// Why they are not all set aside yet. This Mac has joined all the same.
    pub waits: Option<String>,
    /// The titles of the tools whose records were not the same after they had been set aside.
    pub differs: Vec<String>,
    /// Why leaving stopped after some had come back, until all are set aside again. This Mac is still joined.
    #[serde(default)]
    pub not_left: Option<String>,
    /// When they were set aside for the first time, in seconds since 1970. Joining again, also another Mac, does not change it. `None`:
    /// nobody knows.
    #[serde(default)]
    pub set_aside: Option<u64>,
    /// Not all are, as after the app was killed in the middle of it, and the first try to finish it has not ended yet.
    #[serde(default)]
    pub not_yet: bool,
}

impl Old {
    /// They are not all in one place.
    pub fn is_unfinished(&self) -> bool {
        self.waits.is_some() || self.not_left.is_some()
    }

    /// They are all set aside, and they were the same then as when they were counted.
    pub fn is_as_counted(&self) -> bool {
        !self.is_unfinished() && !self.not_yet && self.differs.is_empty()
    }
}

pub(crate) fn all(home: &Path) -> PathBuf {
    home.join("old-records")
}

/// Where the stores are copied to be counted.
fn copies(home: &Path) -> PathBuf {
    home.join("old-records.counting")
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
pub(crate) fn there(at: &Path) -> std::io::Result<Option<std::fs::Metadata>> {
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

pub(crate) fn beside(store: &Path, part: &str) -> PathBuf {
    let mut at = store.as_os_str().to_owned();
    at.push(part);
    at.into()
}

// ---------------------------------------------------------------- the archive, not in use yet

/// Counts, and prepares a folder with a placeholder for each tool. Gives its name, which belongs into `mac.json`. The records are still in
/// their places. Until `mac.json` names it, the folder is of no use, and `clear_unused` deletes it.
///
/// `millryte` is the version whose tools used the records last, if that is known.
pub fn prepare(
    home: &Path,
    places: &[Place],
    millryte: Option<String>,
    quiet: &Quiet,
) -> Result<String> {
    check(home, places)?;
    let made = store::now();
    let archive = folder(home, &made)?;
    let cannot = |e: Error| format!("The folder for the old records could not be made: {e}");
    let mut tools = vec![];
    for p in places {
        quiet.covers(&p.store()).map_err(|e| e.to_string())?;
        let had_folder = there(&p.folder).map_err(cannot)?.is_some();
        let (rows, files) = contents(home, &p.store()).map_err(|e| uncounted(p, &e))?;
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
            millryte,
            finished: false,
            moved: None,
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

/// The user reads this instead of having joined, so it says what to do.
fn uncounted(p: &Place, e: &Problem) -> String {
    let title = &p.title;
    match e {
        // The whole folder: a log of SQLite's that stays beside another store would spoil that one.
        Problem::Damaged(_) => format!(
            "The records of {title} could not be counted, because they are damaged: {e}. Nothing was changed. Stop {title} in the menu, and \
             move the folder {} to another place. Put a whole copy of that folder there, such as one from Time Machine, and join again",
            p.folder.display()
        ),
        _ => format!(
            "The records of {title} could not be counted: {e}. Nothing was changed. Try again in a minute"
        ),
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

/// The marks of all archives. One whose `about.json` cannot be read is left out: that is as it was before there were moves, and the mark decides
/// nothing. `left_behind` and leaving look at such an archive themselves.
pub fn marks(home: &Path) -> std::io::Result<Vec<Moved>> {
    let all = match std::fs::read_dir(all(home)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        other => other?.collect::<std::io::Result<Vec<_>>>()?,
    };
    Ok(all
        .iter()
        .filter_map(|e| about(&e.path()).ok()?.moved)
        .collect())
}

/// What the records in the archives of this Mac are, as far as that can be read.
enum Moves {
    None,
    To(String),
    /// Nobody knows about one of them.
    Unknown(String),
}

fn moves(archives: &[PathBuf]) -> Moves {
    let mut found = Moves::None;
    for a in archives {
        match about(a) {
            Ok(About { moved: Some(m), .. }) => return Moves::To(m.to),
            Ok(_) => {}
            Err(e) => found = Moves::Unknown(e),
        }
    }
    found
}

/// For a tool that is about to start on this Mac's own records: why it cannot, if they are still set aside. `mac.json` was lost, or an older
/// one was put in its place. Without this the tool would only say that it cannot open its store.
///
/// **It never says how to put records back that may have moved to another Mac**, and not either to delete the folder in their place: a tool
/// would begin with none there.
pub fn left_behind(home: &Path, tool: &ToolConfig) -> Option<String> {
    let (store, title) = (tool.store_path().ok()?, &tool.title);
    let folder = store.parent()?;
    if !is_placeholder(folder).unwrap_or(false) {
        return None;
    }
    let place = folder.display();
    let found =
        std::fs::read_dir(all(home)).and_then(|all| all.collect::<std::io::Result<Vec<_>>>());
    let archives: Vec<PathBuf> = match found {
        Ok(all) => all.iter().map(|e| e.path()).filter(|a| a.is_dir()).collect(),
        Err(e) if e.kind() == ErrorKind::NotFound => vec![],
        Err(e) => {
            return Some(format!(
                "The records of {title} are not in {place}, and the folder with the old records cannot be read: {e}. Change nothing there"
            ))
        }
    };
    match moves(&archives) {
        Moves::None => {}
        Moves::To(name) => {
            return Some(format!(
                "The records of {title} have moved to {name}, or were about to, and mac.json does not say that any more. {title} does not \
                 start here, so that no two Macs have them. What is still in {} is old: do not put it back",
                all(home).display()
            ))
        }
        Moves::Unknown(why) => {
            return Some(format!(
                "The records of {title} are not in {place}, and Millryte cannot tell whether they have moved to another Mac: {why}. \
                 Change nothing there"
            ))
        }
    }
    let kept = archives.iter().map(|a| a.join(&tool.name));
    let has_records = |k: &PathBuf| k.is_dir() && !is_placeholder(k).unwrap_or(true);
    Some(match kept.filter(has_records).max() {
        Some(kept) => format!(
            "This Mac's own records of {title} are in {}. They were set aside when this Mac joined another one, and mac.json does not say \
             that any more. To use them here, put that folder in the place of {place}, and start {title} again. \
             The commands for the Terminal are in Millryte's guide, docs/app.md",
            kept.display()
        ),
        None => format!(
            "{place} was made when this Mac joined another one, and mac.json does not say that any more. This Mac had no records of {title}. \
             Delete that folder, and start {title} again. The commands for the Terminal are in Millryte's guide, docs/app.md"
        ),
    })
}

/// The rows of each table and the hash of each file. The store itself is only read as a file, and SQLite sees a clone of it: opening the
/// store would change it.
#[allow(clippy::type_complexity)]
fn contents(
    home: &Path,
    at: &Path,
) -> std::result::Result<(BTreeMap<String, u64>, BTreeMap<String, String>), Problem> {
    let copies = copies(home);
    let count = || -> std::result::Result<_, Problem> {
        // The hashes are of what is counted. A write in between makes them differ from the store, and is found later.
        let files = crate::moving::cloned(at, &copies, &|_| {})?;
        let copy = copies.join(at.file_name().unwrap_or_default());
        let rows = match there(&copy)? {
            Some(_) => store::rows_of_copy(&copy)?,
            None => BTreeMap::new(),
        };
        Ok((rows, files))
    };
    let done = count();
    let _ = remove(&copies);
    done
}

pub(crate) fn remove(folder: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(folder) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

pub(crate) fn clone(from: &Path, to: &Path) -> std::io::Result<()> {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(Error::other);
    let (from, new) = (c(from)?, c(to)?);
    if unsafe { libc::clonefile(from.as_ptr(), new.as_ptr(), 0) } != 0 {
        return Err(Error::last_os_error());
    }
    std::fs::set_permissions(to, Permissions::from_mode(0o600))
}

/// Deletes the archives that were prepared and never used. `named` is the one in `mac.json`. **One with a folder of the user in it stays**,
/// whatever its `about.json` says. Not while one is being prepared.
pub fn clear_unused(home: &Path, named: Option<&str>) -> std::io::Result<()> {
    remove(&copies(home))?;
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
    if is_finished(&a, places, archive) {
        return Ok(a);
    }
    covered(places, archive, quiet)?;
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
                Err(e) => Some(format!("they could not be counted: {e}")),
            };
        }
        a.finished = true;
        save(archive, &a).map_err(|e| format!("{}: {e}", archive.join(ABOUT).display()))?;
        crate::kill_here("old-records", "finished", || {});
    }
    Ok(a)
}

// ---------------------------------------------------------------- they move to another Mac

/// Beside the four folders, from the line `gives` on: the list as it was sent, and `calls.db` as it was then. **With them the same copy can be made
/// again** if both Macs have lost theirs. `only_ours` knows neither, so an archive with one of them is never taken for an unused one.
pub fn list_of(archive: &Path) -> PathBuf {
    archive.join("list.json")
}

/// **It holds what calls have said**, so it goes as soon as the answers have to: see `forget_answers`.
pub fn calls_of(archive: &Path) -> PathBuf {
    archive.join("calls.db")
}

/// Marks an archive from `prepare` as one whose records move, after the line `gives` and before `mac.json`. `list` and `calls` are those of the
/// copy that was sent. **The mark comes last**, so where it is, both are whole and on the disk. It can be done again after a stop.
pub fn mark(archive: &Path, list: &Path, calls: &Path, moved: Moved) -> std::io::Result<()> {
    for (from, to) in [(list, list_of(archive)), (calls, calls_of(archive))] {
        remove_file(&to)?;
        clone(from, &to)?;
        File::open(&to)?.sync_all()?;
    }
    File::open(archive)?.sync_all()?;
    crate::kill_here("move", "beside", || {});
    let mut a = about(archive).map_err(Error::other)?;
    a.moved = Some(moved);
    save(archive, &a)
}

/// The move goes back, and the folders are in their places: the mark goes, and then what only a move needs. Before the line `undone`, or the
/// archive would be kept for good, and with it what calls have said.
pub fn unmark(archive: &Path) -> std::io::Result<()> {
    match there(&archive.join(ABOUT))? {
        Some(_) => {
            let mut a = about(archive).map_err(Error::other)?;
            if a.moved.take().is_some() {
                save(archive, &a)?;
            }
        }
        None if there(archive)?.is_none() => return Ok(()),
        None => {}
    }
    crate::kill_here("move", "unmarked", || {});
    forget_answers(archive)?;
    remove_file(&list_of(archive))?;
    File::open(archive)?.sync_all()
}

/// After the line `done`. The list stays: it has names, sizes and numbers, and nothing that a call has said.
pub fn forget_answers(archive: &Path) -> std::io::Result<()> {
    if there(archive)?.is_none() {
        return Ok(());
    }
    // First what SQLite may have put beside it, also what is not in `PARTS`: any file that is left would keep the archive for good.
    for part in ["-shm", "-journal", "-wal", ""] {
        remove_file(&beside(&calls_of(archive), part))?;
    }
    File::open(archive)?.sync_all()
}

fn remove_file(at: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(at) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// How one tool's records stand on the Mac that takes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrives {
    /// In their place.
    Is,
    /// The placeholder is there, and the records are in the copy.
    Comes,
    /// The placeholder is there, and the copy has nothing for it: the other Mac had none, or they were lost here.
    NotThere,
}

/// `from` is the tool's folder in the copy. **An error if there are records in both:** somebody has moved a folder by hand, and none of them is
/// ever overwritten.
pub fn arrives(p: &Place, from: &Path) -> Result<Arrives> {
    let of = |e: Error| format!("{}: {e}", p.title);
    let has = |at: &Path| -> std::io::Result<bool> {
        Ok(there(&at.join(&p.store))?.is_some() && !is_placeholder(at)?)
    };
    let ours = is_placeholder(&p.folder).map_err(of)?;
    let empty = there(&p.folder).map_err(of)?.is_none();
    match (ours || empty, has(from).map_err(of)?) {
        (true, true) => Ok(Arrives::Comes),
        (true, false) => Ok(Arrives::NotThere),
        (false, false) => Ok(Arrives::Is),
        (false, true) => Err(format!(
            "There are records of {} in {} and in the copy that has come. Nothing was moved",
            p.title,
            p.folder.display()
        )),
    }
}

/// Puts them in their place. Whoever calls it knows from the list that `NotThere` means that there never were any.
pub fn bring(p: &Place, from: &Path, way: Arrives) -> Result<()> {
    let go = || -> std::io::Result<()> {
        match way {
            Arrives::Is => Ok(()),
            Arrives::Comes if there(&p.folder)?.is_none() => put(from, &p.folder),
            Arrives::Comes => {
                // macOS does not move a folder that can only be read.
                mode(&p.folder, 0o700)?;
                exchange(&p.folder, from)
            }
            Arrives::NotThere if there(&p.folder)?.is_none() => Ok(()),
            Arrives::NotThere => {
                mode(&p.folder, 0o700)?;
                std::fs::remove_dir_all(&p.folder)?;
                File::open(p.folder.parent().unwrap_or(&p.folder))?.sync_all()
            }
        }
    };
    go().map_err(|e| format!("{} could not be put in its place: {e}", p.folder.display()))
}

/// Somebody has looked who has these stores open. One that is not there needs no look.
fn covered(places: &[Place], archive: &Path, quiet: &Quiet) -> Result<()> {
    for s in stores(places, archive) {
        if there(&s).map_err(|e| e.to_string())?.is_some() {
            quiet.covers(&s).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Whether nothing is left to do for `put_aside`.
pub fn is_finished(a: &About, places: &[Place], archive: &Path) -> bool {
    a.finished && places.iter().all(|p| is_done(p, archive))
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
            (false, false) => new_placeholder(p, archive)?,
            // Deleted, and then a tool has made new records. They are not the old ones, and nobody has said what is to become of them.
            (true, false) => {
                return Err(Error::other(
                    "there are new records in this folder, and the old ones are set aside already",
                ))
            }
        }
    }
    mode(&p.folder, 0o500)
}

fn new_placeholder(p: &Place, archive: &Path) -> std::io::Result<()> {
    let new = archive.join(format!("{}.new", p.tool));
    placeholder(&new, &p.title, archive)?;
    put(&new, &p.folder)
}

/// Of the folder that is there, and never of one that a link leads to.
fn mode(folder: &Path, to: u32) -> std::io::Result<()> {
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(folder)?;
    f.set_permissions(Permissions::from_mode(to))?;
    f.sync_all()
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

// ---------------------------------------------------------------- this Mac leaves the other one

enum Way {
    /// They are in their place, or there never were any.
    Nothing,
    Exchange,
    /// There were none, so only the placeholder goes.
    Remove,
}

/// Copies the records before their tools bring them up to date, as before an update that changes a store. Gives the backup's folder.
/// `None`: this is the Millryte that has set them aside, so its tools change nothing, or there are none.
///
/// **Before any folder comes back**, so that a refusal has nothing to undo. The records themselves are not opened, which would change them:
/// SQLite sees clones. If they cannot come back anyway, that is the error, and nothing is copied.
pub fn back_up(
    home: &Path,
    places: &[Place],
    archive: &Path,
    quiet: &Quiet,
) -> Result<Option<PathBuf>> {
    let now = crate::version();
    if about(archive).is_ok_and(|a| a.millryte.as_ref() == Some(&now)) {
        return Ok(None);
    }
    covered(places, archive, quiet)?;
    let mut from = vec![];
    for (p, way) in places.iter().zip(ways(places, archive)?) {
        let store = match way {
            Way::Exchange => archive.join(&p.tool).join(&p.store),
            Way::Nothing => p.store(),
            Way::Remove => continue,
        };
        if there(&store).map_err(|e| e.to_string())?.is_some() {
            from.push((p, store));
        }
    }
    if from.is_empty() {
        return Ok(None);
    }
    let copies = copies(home);
    let make = || -> std::result::Result<PathBuf, store::Failed> {
        remove(&copies)?;
        store::folder(&copies)?;
        let mut clones = vec![];
        for (p, store) in &from {
            let to = copies.join(format!("{}.db", p.tool));
            for part in PARTS {
                let file = beside(store, part);
                if there(&file)?.is_some() {
                    clone(&file, &beside(&to, part))?;
                }
            }
            clones.push((p.tool.clone(), to));
        }
        let name = archive.file_name().unwrap_or_default().to_string_lossy();
        store::back_up_leaving(home, &name, &clones)
    };
    let made = make();
    let _ = remove(&copies);
    made.map(Some).map_err(|e| {
        let whose = from.iter().find(|(p, _)| Some(&p.tool) == e.tool.as_ref());
        not_backed_up(whose.map(|(p, store)| (&*p.title, &**store)), &e.why)
    })
}

/// Whatever is wrong, the user must have a way to leave in the end.
fn not_backed_up(whose: Option<(&str, &Path)>, e: &Problem) -> String {
    let (why, help) = match (e, whose) {
        // The whole folder, as in `uncounted`.
        (Problem::Damaged(_), Some((title, store))) => (
            format!(", because the records of {title} are damaged: {e}"),
            format!(
                "Move the folder {} to another place. Put a whole copy of that folder there, such as one from Time Machine. Or put an \
                 empty folder with the same name there, and {title} begins with no records. Then leave again",
                store.parent().unwrap_or(store).display()
            ),
        ),
        (Problem::NoSpace { .. }, _) => (
            format!(": {e}"),
            "Make room on the disk, and leave again".into(),
        ),
        _ => (format!(": {e}"), "Try again in a minute".into()),
    };
    format!(
        "Millryte has changed since this Mac joined, so this Mac's own records need a backup before the tools use them again. The backup \
         could not be made{why}. This Mac is still joined, and nothing was changed. {help}"
    )
}

/// Puts each folder back into its place. **Before `mac.json` says `records`:** killed in between, this Mac is still joined, and `put_aside`
/// sets them aside again. After an error, too, that has to be called.
///
/// Every tool is looked at before the first one is moved. New records in an old place are never moved or overwritten.
pub fn put_back(places: &[Place], archive: &Path, quiet: &Quiet) -> Result<()> {
    covered(places, archive, quiet)?;
    for (p, way) in places.iter().zip(ways(places, archive)?) {
        let kept = archive.join(&p.tool);
        let go = || match way {
            Way::Nothing => Ok(()),
            Way::Exchange => {
                if there(&p.folder)?.is_none() {
                    new_placeholder(p, archive)?;
                }
                // macOS does not move a folder that can only be read.
                mode(&p.folder, 0o700)?;
                exchange(&p.folder, &kept)
            }
            Way::Remove => {
                mode(&p.folder, 0o700)?;
                put(&p.folder, &kept)
            }
        };
        go().map_err(|e| format!("{} could not be put back: {e}", p.folder.display()))?;
        crate::kill_here("records-back", &p.tool, || {});
    }
    Ok(())
}

/// Whether the records in this archive may be this Mac's again when it leaves. **Never with the mark of a move, of whatever id**: they are old. It
/// also holds when no line of `moves.json` counts any more, as after a new key.
///
/// Where records have ever moved, an `about.json` that cannot be read is no "no mark".
pub fn may_come_back(home: &Path, archive: &Path) -> Result<()> {
    match about(archive) {
        Ok(About { moved: Some(m), .. }) => Err(format!(
            "The records have moved to {}, or were about to. Those in {} are old, so they are not put back",
            m.to,
            archive.display()
        )),
        Ok(_) => Ok(()),
        Err(e) if crate::link::moves::is_there(home).map_err(|e| e.to_string())? => Err(format!(
            "Millryte cannot tell whether the records in {} have moved to another Mac, so they are not put back: {e}",
            archive.display()
        )),
        Err(_) => Ok(()),
    }
}

/// Where the records of each tool are at this moment, before or after `put_back`, or in the middle of it.
pub fn now_in(places: &[Place], archive: &Path) -> Result<Vec<Place>> {
    let all = places.iter().zip(ways(places, archive)?);
    let one = |(p, way): (&Place, Way)| Place {
        folder: match way {
            Way::Nothing => p.folder.clone(),
            // One that had no folder has none there either.
            Way::Exchange | Way::Remove => archive.join(&p.tool),
        },
        ..p.clone()
    };
    Ok(all.map(one).collect())
}

/// How each folder comes back, or why one of them cannot. Whether it may at all is up to `may_come_back`.
fn ways(places: &[Place], archive: &Path) -> Result<Vec<Way>> {
    let a = about(archive);
    // Without `about.json`, a folder that is missing counts as lost.
    let had = |p: &Place| match &a {
        Ok(a) => a.tools.iter().any(|k| k.tool == p.tool && k.had_folder),
        Err(_) => true,
    };
    places.iter().map(|p| way(p, archive, had(p))).collect()
}

fn way(p: &Place, archive: &Path, had: bool) -> Result<Way> {
    let kept = archive.join(&p.tool);
    let (title, folder) = (&p.title, p.folder.display());
    let io = |e: Error| format!("{title}: {folder} cannot be read: {e}");
    let here = there(&p.folder).map_err(io)?.is_some();
    let ours = is_placeholder(&p.folder).map_err(io)?;
    let aside = there(&kept).map_err(io)?.is_some_and(|m| m.is_dir())
        && !is_placeholder(&kept).map_err(io)?;
    match (here, ours, aside) {
        (_, true, true) | (false, _, true) => Ok(Way::Exchange),
        (_, true, false) if !had => Ok(Way::Remove),
        (_, true, false) => Err(format!(
            "The old records of {title} are not in {} any more. Put them back there. Or delete the folder {folder}, and {title} begins with \
             none. Then leave again",
            kept.display()
        )),
        // The user has deleted the placeholder as well, or put the records back.
        (_, false, false) => Ok(Way::Nothing),
        (true, false, true) => Err(format!(
            "{title} has new records in {folder}, and the old ones are in {}. Move the new ones to another place, and leave again",
            kept.display()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_that_cannot_be_is_not_known() {
        let set_aside = |made: &str| {
            let a = About {
                format: FORMAT,
                made: made.into(),
                millryte: None,
                finished: true,
                moved: None,
                tools: vec![],
            };
            a.set_aside()
        };
        assert_eq!(set_aside("20261228T144959.633Z"), Some(1_798_469_399));
        assert_eq!(set_aside("20261201T000000.000Z"), Some(NO_MILLRYTE_BEFORE));
        assert!(set_aside(&store::now()).is_some());
        for no in [
            "19700101T000000.000Z",
            "19700101T000500.000Z",
            "20261130T235959.999Z",
            "20990101T000000.000Z",
            "yesterday",
        ] {
            assert_eq!(set_aside(no), None, "{no}");
        }
    }

    #[test]
    fn a_full_disk_is_named_with_what_it_needs() {
        let e = Problem::NoSpace {
            need: 300_000_000,
            free: 120_000_000,
        };
        let e = not_backed_up(None, &e);
        let says = "could not be made: the disk needs 300 MB free, and has 120 MB. This Mac is still joined, and nothing was changed. \
                    Make room on the disk, and leave again";
        assert!(e.ends_with(says), "{e}");
    }

    /// Too many open files, for example. Nobody may be told to begin with no records because of that.
    #[test]
    fn a_store_that_cannot_be_opened_is_not_called_damaged() {
        let e = Problem::Refused("unable to open database file".into());
        let e = not_backed_up(Some(("Floor", Path::new("/m/floor/floor.db"))), &e);
        let says = "could not be made: unable to open database file. This Mac is still joined, and nothing was changed. \
                    Try again in a minute";
        assert!(e.ends_with(says), "{e}");
    }

    // ------------------------------------------------------------ they move to another Mac

    fn an_archive() -> (tempfile::TempDir, PathBuf, Moved) {
        let dir = tempfile::tempdir().unwrap();
        let archive = all(dir.path()).join("20261230T000000.000Z");
        std::fs::create_dir_all(&archive).unwrap();
        let a = About {
            format: FORMAT,
            made: "20261230T000000.000Z".into(),
            millryte: None,
            finished: false,
            moved: None,
            tools: vec![],
        };
        save(&archive, &a).unwrap();
        std::fs::write(dir.path().join("list"), "the list").unwrap();
        std::fs::write(dir.path().join("calls"), "what a call said").unwrap();
        let moved = Moved {
            mac: "a".repeat(64),
            id: "1".into(),
            to: "Tower".into(),
            made_on: Some(MadeOn("5e".repeat(32))),
        };
        (dir, archive, moved)
    }

    fn names(at: &Path) -> Vec<String> {
        let all = std::fs::read_dir(at).unwrap();
        let mut all: Vec<_> = all
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        all.sort();
        all
    }

    #[test]
    fn the_mark_proves_that_the_list_and_the_calls_are_there() {
        let (dir, archive, moved) = an_archive();
        let (list, calls) = (dir.path().join("list"), dir.path().join("calls"));
        // Without one of them there is no mark.
        let no = dir.path().join("none");
        assert!(mark(&archive, &list, &no, moved.clone()).is_err());
        assert_eq!(about(&archive).unwrap().moved, None);
        // Again after that stop, and once more.
        for _ in 0..2 {
            mark(&archive, &list, &calls, moved.clone()).unwrap();
            assert_eq!(about(&archive).unwrap().moved, Some(moved.clone()));
            assert_eq!(std::fs::read(list_of(&archive)).unwrap(), b"the list");
            assert_eq!(
                std::fs::read(calls_of(&archive)).unwrap(),
                b"what a call said"
            );
        }
        assert!(may_come_back(dir.path(), &archive).is_err());
        clear_unused(dir.path(), None).unwrap();
        assert!(archive.exists());
    }

    #[test]
    fn after_going_back_nothing_of_the_move_is_left_and_the_empty_archive_goes() {
        let (dir, archive, moved) = an_archive();
        let (list, calls) = (dir.path().join("list"), dir.path().join("calls"));
        mark(&archive, &list, &calls, moved).unwrap();
        for part in ["-wal", "-shm", "-journal"] {
            std::fs::write(beside(&calls_of(&archive), part), "more").unwrap();
        }
        for _ in 0..2 {
            unmark(&archive).unwrap();
            assert_eq!(names(&archive), ["about.json"]);
            assert_eq!(about(&archive).unwrap().moved, None);
        }
        assert!(may_come_back(dir.path(), &archive).is_ok());
        clear_unused(dir.path(), None).unwrap();
        assert!(!archive.exists());
        unmark(&archive).unwrap();
    }

    #[test]
    fn after_the_move_only_what_calls_have_said_goes() {
        let (dir, archive, moved) = an_archive();
        let (list, calls) = (dir.path().join("list"), dir.path().join("calls"));
        mark(&archive, &list, &calls, moved.clone()).unwrap();
        std::fs::write(beside(&calls_of(&archive), "-shm"), "more").unwrap();
        for _ in 0..2 {
            forget_answers(&archive).unwrap();
            assert_eq!(names(&archive), ["about.json", "list.json"]);
        }
        assert_eq!(about(&archive).unwrap().moved, Some(moved));
    }

    #[test]
    fn the_hardware_of_a_mark_is_in_the_file_and_is_never_printed() {
        let (dir, archive, moved) = an_archive();
        let (list, calls) = (dir.path().join("list"), dir.path().join("calls"));
        mark(&archive, &list, &calls, moved.clone()).unwrap();
        let on = "5e".repeat(32);
        assert!(std::fs::read_to_string(archive.join(ABOUT))
            .unwrap()
            .contains(&on));
        assert!(!format!("{moved:?}").contains(&on));
    }

    /// The table of a Mac that takes records, a folder at a time.
    #[test]
    fn records_that_arrive_are_never_put_over_others() {
        let has = |at: &Path, what: &str| {
            std::fs::create_dir_all(at).unwrap();
            std::fs::write(at.join("store.db"), what).unwrap();
        };
        let reads = |at: &Path| std::fs::read_to_string(at.join("store.db")).ok();
        for (ours, theirs, is) in [
            (None, Some("new"), Ok(Arrives::Comes)),
            (None, None, Ok(Arrives::NotThere)),
            (Some("here"), None, Ok(Arrives::Is)),
            (Some("here"), Some("new"), Err(())),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let p = Place {
                tool: "floor".into(),
                title: "Floor".into(),
                folder: dir.path().join("floor"),
                store: "store.db".into(),
            };
            let from = dir.path().join("copy");
            match ours {
                Some(what) => has(&p.folder, what),
                None => {
                    placeholder(&p.folder, "Floor", dir.path()).unwrap();
                    mode(&p.folder, 0o500).unwrap();
                }
            }
            if let Some(what) = theirs {
                has(&from, what);
            }
            let way = arrives(&p, &from);
            assert_eq!(way.clone().map_err(|_| ()), is, "{ours:?} {theirs:?}");
            if let Ok(way) = way {
                bring(&p, &from, way).unwrap();
                assert_eq!(reads(&p.folder).as_deref(), ours.or(theirs));
                // Done again after a stop, it changes nothing.
                let again = arrives(&p, &from).unwrap();
                bring(&p, &from, again).unwrap();
                assert_eq!(reads(&p.folder).as_deref(), ours.or(theirs));
            } else {
                assert_eq!(reads(&p.folder).as_deref(), ours);
                assert_eq!(reads(&from).as_deref(), theirs);
            }
        }
    }
}
