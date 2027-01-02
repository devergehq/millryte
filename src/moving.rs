//! The records of the four tools as they go to another Mac: a copy, what is in it, and whether two Macs have the same (DEV-2006).
//!
//! **Each Mac counts for itself, and only then are the two compared.** Nobody compares a number with itself.
//!
//! Nothing here decides which Mac has the records, and nothing changes them. An older program can still write to a store, because it knows
//! nothing of Millryte's lock. So each store is hashed, cloned and hashed again, and all three have to be equal. What is written after that
//! is found by `written_since`.

use crate::config::ToolConfig;
use crate::old_records::{self, beside, clone, remove, there, Place, PARTS};
use crate::update::look::Quiet;
use crate::update::release::{sha256, sha256_of};
use crate::update::store::{self, Problem};
use crate::update::trial::{on_copies, Says};
use crate::update::{Patience, Step};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

/// What belongs to a tool's records and is not in its store: files, and folders with everything in them, by their path from the store's
/// folder.
const BESIDE: [(&str, &str); 2] = [("floor", "lessons.json"), ("review-desk", "evidence-files")];
/// How often a store is copied again because somebody has written to it meanwhile.
const TRIES: usize = 3;

type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub bytes: u64,
    pub sha256: String,
}

/// What one Mac has found in the copy of one tool's records.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Records {
    pub tool: String,
    pub title: String,
    /// The version of the store. `None`: the tool has no store. **Whoever moves records compares that with `/health` of the running tool**:
    /// one that counts rows there has a store, and this copy is not whole.
    pub version: Option<i64>,
    /// How many rows each table has.
    pub rows: BTreeMap<String, u64>,
    /// Every file of the copy, the store too, by its path from the tool's folder.
    pub files: BTreeMap<String, Seen>,
}

/// A copy that was made here, and what it was made from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Copied {
    /// Of the copy. The rows are those of the original.
    pub records: Records,
    /// The files of the original store with their SHA-256, for `written_since`.
    pub store: BTreeMap<String, String>,
}

// ---------------------------------------------------------------- the copy

/// Copies the records of each tool to `<to>/<tool>`, a new folder. `quiet` is the proof that nobody had the stores open. `home` is
/// Millryte's folder. Records that were set aside are refused, and so is what is left of a store that is gone.
///
/// If it fails, `to` is gone again. `step` hears of each step once it is done.
pub fn copy(
    home: &Path,
    places: &[Place],
    to: &Path,
    quiet: &Quiet,
    step: Step,
) -> Result<Vec<Copied>> {
    new_copy(home, places, to, |p, to, work| {
        quiet.covers(&p.store())?;
        one(p, to, work, step)
    })
}

/// The same for the trial, **while the tools are at work**. SQLite makes the copies, each as its store was at one moment. The numbers are
/// those of the copy, because a store goes on changing. So this is never the copy that a Mac takes over with.
pub fn copy_while_used(home: &Path, places: &[Place], to: &Path) -> Result<Vec<Records>> {
    new_copy(home, places, to, |p, to, work| {
        store::folder(to)?;
        not_gone(&p.store(), &also(&p.tool, &p.folder)?)?;
        if there(&p.store())?.is_some() {
            store::room(to, store::about(&p.store())?.1)?;
            store::copy(&p.store(), &to.join(&p.store))?;
        }
        for file in also(&p.tool, &p.folder)? {
            let at = to.join(&file);
            store::folder(at.parent().unwrap_or(&at))?;
            clone(&p.folder.join(&file), &at).map_err(|e| match e.kind() {
                ErrorKind::NotFound => other(&format!("{file} has changed meanwhile")),
                _ => e.into(),
            })?;
        }
        looked(p, to, work)
    })
}

/// The numbers and answers of calls, `calls.db`, as part of the copy in `to`. **Without them a call that is asked for again could run
/// twice.** The app has this store open all the time, so SQLite makes the copy, and the numbers are those of the copy. For the copy that
/// decides, no call may run any more.
pub fn copy_calls(home: &Path, to: &Path) -> Result<Records> {
    let (p, folder) = (calls_of(home), to.join(CALLS));
    let cannot = |e: Problem| format!("{} could not be copied: {e}", p.title);
    if there(&folder).map_err(|e| cannot(e.into()))?.is_some() {
        return Err(format!(
            "There is something in {} already",
            folder.display()
        ));
    }
    let work = beside(to, ".counting");
    let one = || {
        if there(&p.store())?.is_none() {
            return Err(other("calls.db is not there"));
        }
        store::folder(&folder)?;
        store::room(&folder, store::about(&p.store())?.1)?;
        store::copy(&p.store(), &folder.join(&p.store))?;
        File::open(&folder)?.sync_all()?;
        File::open(to)?.sync_all()?;
        looked(&p, &folder, &work)
    };
    let done = one();
    let _ = remove(&work);
    if done.is_err() {
        let _ = remove(&folder);
    }
    done.map_err(cannot)
}

/// Whether a copy of these records would be the one that was sent, file by file. **The stores themselves cannot be compared**: what SQLite has beside
/// one can differ, and the rows be the same. It makes that copy in `to`, and deletes it again. The records are only read.
pub fn is_still(places: &[Place], sent: &Sent, to: &Path) -> Result<bool> {
    let work = beside(to, ".counting");
    let clean = || remove(to).and_then(|()| remove(&work));
    let all = || -> Result<bool> {
        clean().map_err(|e| e.to_string())?;
        store::folder(to).map_err(|e| e.to_string())?;
        for p in places {
            let now = one(p, &to.join(&p.tool), &work, &|_| {});
            let now = now.map_err(|e| format!("{}: {e}", p.title))?;
            crate::kill_here("move", "compares", || {});
            let then = sent.records.iter().find(|r| r.tool == p.tool);
            if then.is_none_or(|r| r.files != now.records.files) {
                return Ok(false);
            }
        }
        Ok(true)
    };
    let done = all();
    let _ = clean();
    done
}

/// Makes a copy again from the archive that its records went into, with the code that made it the first time: so its files are the same. `calls` is
/// the copy of `calls.db` in there. **The archive is only read.** Whether it is the same copy, the list says.
pub fn copy_again(places: &[Place], archive: &Path, calls: &Path, to: &Path) -> Result<()> {
    let text = |e: std::io::Error| format!("The copy could not be made again: {e}");
    let work = beside(to, ".counting");
    let all = || {
        for folder in [to, &to.join(CALLS)] {
            store::folder(folder).map_err(text)?;
        }
        for p in places {
            let of = |e: Problem| format!("The copy of {} could not be made again: {e}", p.title);
            let from = Place {
                folder: archive.join(&p.tool),
                ..p.clone()
            };
            one(&from, &to.join(&p.tool), &work, &|_| {}).map_err(of)?;
        }
        let at = to.join(CALLS).join("calls.db");
        clone(calls, &at).map_err(text)?;
        for part in [&at, &to.join(CALLS), to] {
            File::open(part).and_then(|f| f.sync_all()).map_err(text)?;
        }
        Ok(())
    };
    remove(to).map_err(text)?;
    let done = all();
    let _ = remove(&work);
    done
}

/// The folder of `calls.db` in a copy. No tool has this name.
pub(crate) const CALLS: &str = "calls";

fn calls_of(folder: &Path) -> Place {
    Place {
        tool: CALLS.into(),
        title: "The answers to calls".into(),
        folder: folder.into(),
        store: "calls.db".into(),
    }
}

/// Makes the folder `to` with a copy of each tool's records in it. If one fails, all of it is gone again.
fn new_copy<T>(
    home: &Path,
    places: &[Place],
    to: &Path,
    one: impl Fn(&Place, &Path, &Path) -> std::result::Result<T, Problem>,
) -> Result<Vec<T>> {
    old_records::check(home, places)?;
    let cannot = |e: std::io::Error| format!("The copies could not be made: {e}");
    if there(to).map_err(cannot)?.is_some() {
        return Err(format!("There is something in {} already", to.display()));
    }
    let work = beside(to, ".counting");
    let all = || {
        remove(&work).map_err(cannot)?;
        store::folder(to).map_err(cannot)?;
        let mut all = vec![];
        for p in places {
            let of = |e: Problem| format!("The records of {} could not be copied: {e}", p.title);
            all.push(one(p, &to.join(&p.tool), &work).map_err(of)?);
        }
        File::open(to).and_then(|f| f.sync_all()).map_err(cannot)?;
        Ok(all)
    };
    let done = all();
    let _ = remove(&work);
    if done.is_err() {
        let _ = remove(to);
    }
    done
}

fn one(p: &Place, to: &Path, work: &Path, step: Step) -> std::result::Result<Copied, Problem> {
    let step = |s: &str| step(&format!("{} {s}", p.tool));
    store::folder(to)?;
    let name = p
        .store
        .to_str()
        .ok_or_else(|| other("a name that cannot be read"))?;
    not_gone(&p.store(), &also(&p.tool, &p.folder)?)?;
    let (store, clone_of) = (cloned(&p.store(), work, &step)?, work.join(name));
    let (mut version, mut rows) = (None, BTreeMap::new());
    if store.contains_key(name) {
        // First, because it finishes or undoes what a kill has cut off. The copy can only read.
        rows = store::rows_of_copy(&clone_of)?;
        version = Some(store::about(&clone_of)?.0);
        store::room(to, store::about(&clone_of)?.1)?;
        step("counted");
        store::copy(&clone_of, &to.join(name))?;
        step("copied");
    }
    // Listed only now: a row that is in the copy has its files already.
    for file in also(&p.tool, &p.folder)? {
        let (from, to) = (p.folder.join(&file), to.join(&file));
        store::folder(to.parent().unwrap_or(&to))?;
        let before = sha256(&from)?;
        clone(&from, &to)?;
        step("a file cloned");
        if sha256(&to)? != before || sha256(&from)? != before {
            return Err(other(&format!("{file} has changed meanwhile")));
        }
        File::open(&to)?.sync_all()?;
    }
    let files = seen(to)?;
    for folder in folders(to)? {
        File::open(folder)?.sync_all()?;
    }
    Ok(Copied {
        records: Records {
            tool: p.tool.clone(),
            title: p.title.clone(),
            version,
            rows,
            files,
        },
        store,
    })
}

fn other(why: &str) -> Problem {
    Problem::Other(why.into())
}

/// The files of a tool's records that are not in its store, by their path from the store's folder.
fn also(tool: &str, folder: &Path) -> std::result::Result<Vec<String>, Problem> {
    let mut all = vec![];
    for (_, name) in BESIDE.iter().filter(|(t, _)| *t == tool) {
        all.extend(inside(folder, name)?);
    }
    Ok(all)
}

/// **A store that is not there may be one that nobody has used yet, or one that is gone.** With something of it left, it is gone, and a
/// copy without it would look whole on both Macs.
fn not_gone(store: &Path, more: &[String]) -> std::result::Result<(), Problem> {
    if there(store)?.is_some() {
        return Ok(());
    }
    let mut left = more.first().cloned();
    for part in ["-wal", "-journal", "-shm"] {
        let at = beside(store, part);
        if there(&at)?.is_some() {
            left = at.file_name().map(|n| n.to_string_lossy().into_owned());
        }
    }
    match left {
        None => Ok(()),
        Some(left) => Err(other(&format!(
            "the store is gone, and {left} is still there"
        ))),
    }
}

/// Clones a store with what SQLite has beside it into `work`, and gives the SHA-256 of each file. **In this order: hash, clone, hash.** The
/// other way round, a row that is written in between would be in the hash and not in the copy, and nothing would ever differ.
pub(crate) fn cloned(
    store: &Path,
    work: &Path,
    step: &dyn Fn(&str),
) -> std::result::Result<BTreeMap<String, String>, Problem> {
    let name = store.file_name().unwrap_or_default();
    for _ in 0..TRIES {
        remove(work)?;
        store::folder(work)?;
        let before = hashes(store)?;
        step("hashed");
        for part in PARTS {
            let from = beside(store, part);
            if there(&from)?.is_some() {
                clone(&from, &beside(&work.join(name), part))?;
            }
            step("a part cloned");
        }
        // Before SQLite opens the clone: that can change it.
        let clone = hashes(&work.join(name))?;
        let after = hashes(store)?;
        step("hashed again");
        if before == clone && before == after {
            return Ok(before);
        }
    }
    Err(other("another program keeps writing to them"))
}

/// The files of a store with their SHA-256. `-shm` is not one of them: it is made anew.
fn hashes(store: &Path) -> std::io::Result<BTreeMap<String, String>> {
    let mut all = BTreeMap::new();
    for part in PARTS {
        let at = beside(store, part);
        if there(&at)?.is_some() {
            let name = at.file_name().unwrap_or_default().to_string_lossy();
            all.insert(name.into_owned(), sha256(&at)?);
        }
    }
    Ok(all)
}

/// Whether somebody has written to a tool's records since they were copied: to the store, or to the files beside it. All of them may be in
/// another folder by now.
pub fn written_since(copied: &Copied, store: &Path) -> std::result::Result<bool, Problem> {
    let folder = store.parent().unwrap_or(store);
    let mut now = BTreeMap::new();
    for file in also(&copied.records.tool, folder)? {
        now.insert(file.clone(), sha256(&folder.join(&file))?);
    }
    let name = store.file_name().unwrap_or_default().to_string_lossy();
    let files = copied.records.files.iter().filter(|(f, _)| **f != name);
    let then: BTreeMap<_, _> = files.map(|(f, s)| (f.clone(), s.sha256.clone())).collect();
    Ok(now != then || hashes(store)? != copied.store)
}

/// The tools that came without a store, a sentence each. Not a fault, and the user has to see it before anything moves.
pub fn without_records(all: &[Records]) -> Vec<String> {
    let none = all.iter().filter(|r| r.version.is_none());
    none.map(|r| format!("{} has no records yet", r.title))
        .collect()
}

// ---------------------------------------------------------------- what is in a copy

/// The files under `root/name`, by their path from `root`. A link is refused: what it leads to would not come along.
fn inside(root: &Path, name: &str) -> std::result::Result<Vec<String>, Problem> {
    let at = root.join(name);
    let Some(m) = there(&at)? else {
        return Ok(vec![]);
    };
    if m.is_file() {
        return Ok(vec![name.into()]);
    }
    if !m.is_dir() {
        return Err(other(&format!("{name} is neither a file nor a folder")));
    }
    let mut all = vec![];
    for e in std::fs::read_dir(&at)? {
        let e = e?.file_name();
        let e = e
            .to_str()
            .ok_or_else(|| other(&format!("a file in {name} has a name that cannot be read")))?;
        all.extend(inside(root, &format!("{name}/{e}"))?);
    }
    Ok(all)
}

fn folders(at: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut all = vec![at.to_path_buf()];
    for e in std::fs::read_dir(at)? {
        let e = e?;
        if e.file_type()?.is_dir() {
            all.extend(folders(&e.path())?);
        }
    }
    Ok(all)
}

/// Every file in a tool's folder of a copy.
fn seen(at: &Path) -> std::result::Result<BTreeMap<String, Seen>, Problem> {
    let mut all = BTreeMap::new();
    for e in std::fs::read_dir(at)? {
        let name = e?.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| other("a name that cannot be read"))?;
        for file in inside(at, name)? {
            let path = at.join(&file);
            let seen = Seen {
                bytes: std::fs::metadata(&path)?.len(),
                sha256: sha256(&path)?,
            };
            all.insert(file, seen);
        }
    }
    Ok(all)
}

/// Looks at a copy that has come from another Mac, in `<at>/<tool>`, and counts it anew. The copy itself is only read: SQLite sees a clone.
pub fn look(places: &[Place], at: &Path) -> Result<Vec<Records>> {
    let work = beside(at, ".counting");
    let of = |p: &Place, e: Problem| format!("The copy of {} could not be read: {e}", p.title);
    let all = places
        .iter()
        .map(|p| looked(p, &at.join(&p.tool), &work).map_err(|e| of(p, e)))
        .collect();
    let _ = remove(&work);
    all
}

fn looked(p: &Place, folder: &Path, work: &Path) -> std::result::Result<Records, Problem> {
    let files = seen(folder)?;
    let (mut version, mut rows) = (None, BTreeMap::new());
    if there(&folder.join(&p.store))?.is_some() {
        cloned(&folder.join(&p.store), work, &|_| {})?;
        rows = store::rows_of_copy(&work.join(&p.store))?;
        version = Some(store::about(&work.join(&p.store))?.0);
    }
    Ok(Records {
        tool: p.tool.clone(),
        title: p.title.clone(),
        version,
        rows,
        files,
    })
}

// ---------------------------------------------------------------- the check on the Mac that it has come to

pub(crate) const FORMAT: u32 = 1;
const READY: &str = "ready.json";

/// What the Mac with the records says of a copy that it sends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sent {
    /// The move that the copy belongs to.
    pub id: String,
    /// This one copy. The trial's and the one that decides are two, also if nothing differs.
    pub copy: String,
    pub records: Vec<Records>,
    /// `calls.db`, see `copy_calls`.
    pub calls: Records,
    /// What **each** tool says there: the running one in `/health`, or in the trial one that runs on the copy. One without a store in the
    /// copy cannot run on it, so what the running one says stands here for it, in the trial too.
    pub says: Vec<(String, Says)>,
}

impl Sent {
    /// The SHA-256 of all of it, and so of every file of the copy, too.
    pub(crate) fn sum(&self) -> std::io::Result<String> {
        sha256_of(&*serde_json::to_vec(self)?)
    }
}

/// `ready.json` beside a copy: this Mac has checked it, with the numbers that it has found itself. **It gives no right to use the copy.**
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ready {
    pub format: u32,
    pub id: String,
    pub copy: String,
    /// Of the `Sent` that it was checked against.
    pub sent: String,
    pub records: Vec<Records>,
    pub calls: Records,
    pub says: Vec<(String, Says)>,
}

/// Checks the copy in `at` against what was sent, and runs each of `tools` on a copy of it. Only if nothing at all differs and everything
/// is on the disk does it write `ready.json`. Otherwise there is none afterwards, and it says what is wrong, a sentence each.
///
/// `mac` is this Mac's id and name. The copy itself is only read.
pub fn check_arrived(
    home: &Path,
    tools: &[ToolConfig],
    places: &[Place],
    at: &Path,
    sent: &Sent,
    mac: (&str, &str),
    patience: &Patience,
) -> std::result::Result<Ready, Vec<String>> {
    let one = |e: String| vec![e];
    let disk = |e: std::io::Error| vec![format!("The check could not be written down: {e}")];
    not_ready(at).map_err(disk)?;
    let look_at = || -> Result<_> { Ok((look(places, at)?, look_at_calls(at)?)) };
    let (arrived, calls) = look_at().map_err(one)?;
    let mut found = differences(&sent.records, &arrived);
    found.extend(differences(
        std::slice::from_ref(&sent.calls),
        std::slice::from_ref(&calls),
    ));
    if calls.version.is_none() {
        found.push(format!("{} have not arrived", calls.title));
    }
    if !found.is_empty() {
        return Err(found);
    }

    let none: BTreeSet<&str> = arrived
        .iter()
        .filter(|r| r.version.is_none())
        .map(|r| r.tool.as_str())
        .collect();
    // No store has come, and both Macs agree on that. So the tool itself has to say that it has none: a version is a store, whatever it
    // counts, because it does not count every table.
    for tool in &none {
        let mut said = sent.says.iter().filter(|(t, _)| t == tool).peekable();
        if said.peek().is_none() {
            found.push(format!("Nobody has asked {tool} whether it has records"));
        }
        if said.any(|(_, s)| s.version != 0 || s.counts.values().any(|n| *n != 0)) {
            found.push(format!("{tool} has records, and no store has arrived"));
        }
    }
    let mut run = vec![];
    for p in places.iter().filter(|p| !none.contains(p.tool.as_str())) {
        match tools.iter().find(|t| t.name == p.tool) {
            Some(t) => run.push((t.clone(), at.join(&p.tool).join(&p.store))),
            None => found.push(format!("{} is not on this Mac", p.title)),
        }
    }
    if !found.is_empty() {
        return Err(found);
    }
    let says = on_copies(home, &run, mac, patience).map_err(one)?;
    let with_store = |(t, _): &&(String, Says)| !none.contains(t.as_str());
    let theirs: Vec<_> = sent.says.iter().filter(with_store).cloned().collect();
    found = differences_said(&theirs, &says);
    if look_at().map_err(one)? != (arrived.clone(), calls.clone()) {
        found.push("The copy has changed while it was checked".into());
    }
    if !found.is_empty() {
        return Err(found);
    }

    let ready = Ready {
        format: FORMAT,
        id: sent.id.clone(),
        copy: sent.copy.clone(),
        sent: sent.sum().map_err(disk)?,
        records: arrived,
        calls,
        says,
    };
    let write = || {
        for r in ready.records.iter().chain([&ready.calls]) {
            let folder = at.join(&r.tool);
            for file in r.files.keys() {
                File::open(folder.join(file))?.sync_all()?;
            }
            for folder in folders(&folder)? {
                File::open(folder)?.sync_all()?;
            }
        }
        let new = at.join("ready.json.new");
        let mut f = File::create(&new)?;
        f.write_all(&serde_json::to_vec_pretty(&ready)?)?;
        f.sync_all()?;
        std::fs::rename(&new, at.join(READY))?;
        File::open(at)?.sync_all()
    };
    if let Err(e) = write() {
        // It may be there all the same.
        let _ = not_ready(at);
        return Err(disk(e));
    }
    Ok(ready)
}

fn look_at_calls(at: &Path) -> Result<Records> {
    let (p, work) = (calls_of(&at.join(CALLS)), beside(at, ".counting"));
    let done = looked(&p, &p.folder, &work);
    let _ = remove(&work);
    done.map_err(|e| format!("The copy of calls.db could not be read: {e}"))
}

/// Takes back that the copy in `at` was checked, on the disk. **Whoever fetches a copy calls this before anything of it is written there.**
pub fn not_ready(at: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(at.join(READY)) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(()) => File::open(at)?.sync_all(),
    }
}

/// What this Mac found when it checked this copy in `at`. `None`: it has not, or it was another one, also one of the same move. **An error is
/// not `None`**: then nobody knows.
pub fn ready(at: &Path, sent: &Sent) -> Result<Option<Ready>> {
    let file = at.join(READY);
    let bad = |e: String| format!("{}: {e}", file.display());
    let text = match std::fs::read(&file) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        other => other.map_err(|e| bad(e.to_string()))?,
    };
    let r: Ready = serde_json::from_slice(&text).map_err(|e| bad(e.to_string()))?;
    if r.format != FORMAT {
        return Err(bad("it is from another version of Millryte".into()));
    }
    let sum = sent.sum().map_err(|e| bad(e.to_string()))?;
    Ok(Some(r).filter(|r| r.id == sent.id && r.copy == sent.copy && r.sent == sum))
}

// ---------------------------------------------------------------- the comparison

/// What the other Mac has found in the copy and this one has not sent, a sentence each. For Old, once New has checked. **New has compared as
/// well**, and each of them counted for itself.
pub fn differs_from(sent: &Sent, found: &Ready) -> Vec<String> {
    let mut all = differences(&sent.records, &found.records);
    let one = std::slice::from_ref;
    all.extend(differences(one(&sent.calls), one(&found.calls)));
    // A tool that came without a store runs on none there, and so says nothing.
    let runs = |t: &str| {
        sent.records
            .iter()
            .any(|r| r.tool == t && r.version.is_some())
    };
    let says = sent.says.iter().filter(|(t, _)| runs(t)).cloned();
    all.extend(differences_said(&says.collect::<Vec<_>>(), &found.says));
    all
}

/// What differs between the copy as it was made and as it has arrived, a sentence each. **Only an empty list means that both are the
/// same.**
pub fn differences(made: &[Records], arrived: &[Records]) -> Vec<String> {
    let mut all = vec![];
    let by_tool = |r: &[Records]| -> BTreeMap<String, Records> {
        r.iter().map(|r| (r.tool.clone(), r.clone())).collect()
    };
    let (a, b) = (by_tool(made), by_tool(arrived));
    if a.is_empty() || a.len() != made.len() || b.len() != arrived.len() {
        all.push("The lists of the tools are not whole".into());
    }
    for tool in keys(&a, &b) {
        let (Some(a), Some(b)) = (a.get(tool), b.get(tool)) else {
            all.push(format!("{tool} is on one of the two Macs only"));
            continue;
        };
        let title = &a.title;
        if a.version != b.version {
            let v = |v: Option<i64>| v.map_or("no store".into(), |v| format!("version {v}"));
            let (a, b) = (v(a.version), v(b.version));
            all.push(format!("{title}: the store was {a}, and {b} has arrived"));
        }
        each(&mut all, title, "rows in", &a.rows, &b.rows, |n| {
            n.to_string()
        });
        for (file, how) in changed(&a.files, &b.files) {
            all.push(format!("{title}: the file {file} {how}"));
        }
    }
    all
}

/// The same for what each tool says of the records: `old` where they are now, `new` on a copy of what has arrived.
///
/// Each tool has to know which Mac its old rows belong to. Otherwise the new one would be noted, and they would show the wrong Mac.
pub fn differences_said(old: &[(String, Says)], new: &[(String, Says)]) -> Vec<String> {
    let mut all = vec![];
    let map = |s: &[(String, Says)]| -> BTreeMap<String, Says> { s.iter().cloned().collect() };
    let (a, b) = (map(old), map(new));
    if a.is_empty() || a.len() != old.len() || b.len() != new.len() {
        all.push("The lists of the tools are not whole".into());
    }
    for tool in keys(&a, &b) {
        let (Some(a), Some(b)) = (a.get(tool), b.get(tool)) else {
            all.push(format!("{tool} is on one of the two Macs only"));
            continue;
        };
        if a.version != b.version {
            let (a, b) = (a.version, b.version);
            all.push(format!("{tool}: its store was version {a}, and is {b}"));
        }
        each(&mut all, tool, "", &a.counts, &b.counts, |n| n.to_string());
        match (&a.old_rows_mac, &b.old_rows_mac) {
            (Some(a), Some(b)) if a == b && !a.is_empty() => {}
            (None, _) => all.push(format!(
                "{tool} does not say which Mac its old rows belong to"
            )),
            _ => all.push(format!("{tool}: its old rows would show another Mac")),
        }
    }
    all
}

fn keys<'a, T, U>(a: &'a BTreeMap<String, T>, b: &'a BTreeMap<String, U>) -> BTreeSet<&'a String> {
    a.keys().chain(b.keys()).collect()
}

fn each<T: PartialEq>(
    all: &mut Vec<String>,
    title: &str,
    of: &str,
    a: &BTreeMap<String, T>,
    b: &BTreeMap<String, T>,
    show: impl Fn(&T) -> String,
) {
    let show = |v: Option<&T>| v.map_or("nothing".into(), &show);
    for k in keys(a, b) {
        let (a, b) = (a.get(k), b.get(k));
        if a != b {
            let what = format!("{of} {k}");
            let (what, a, b) = (what.trim(), show(a), show(b));
            all.push(format!(
                "{title}: {what}: there were {a}, and there are {b}"
            ));
        }
    }
}

fn changed(a: &BTreeMap<String, Seen>, b: &BTreeMap<String, Seen>) -> Vec<(String, &'static str)> {
    let how = |k: &String| match (a.get(k), b.get(k)) {
        (Some(_), None) => Some("is missing"),
        (None, Some(_)) => Some("was not in the copy"),
        (a, b) => (a != b).then_some("is not the same"),
    };
    let one = |k: &String| Some((k.clone(), how(k)?));
    keys(a, b).into_iter().filter_map(one).collect()
}
