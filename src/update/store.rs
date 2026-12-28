//! A tool's store, read, copied, backed up and put back. Always through SQLite, and never by opening the file: closing it
//! would drop the locks that SQLite holds in the same process.

use super::look::Quiet;
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, ErrorCode, OpenFlags};
use std::collections::BTreeMap;
use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io::ErrorKind;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How many backups are kept (D-32).
const KEEP: usize = 5;
/// A file in a backup's folder.
const PROTECTED: &str = "protected";
/// In the name of a backup that was made when this Mac left another one: see `old_records::back_up`.
const LEAVING: &str = "-before-leaving-";
/// How long to wait for a program that is writing.
pub(super) const PATIENCE: Duration = Duration::from_secs(10);
/// Left free on the disk, whatever is copied.
const SPARE: u64 = 100 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// A write was cut off, and only a program that may write to the store can put that right. Its tool does so the next
    /// time it opens it.
    NeedsRecovery,
    NoSpace {
        need: u64,
        free: u64,
    },
    /// SQLite says so of what is in the file: it is no database, or not a whole one.
    Damaged(String),
    /// SQLite will not work with the file as it is, which says nothing about what is in it: not there, not to be opened, or not to be
    /// written to.
    Refused(String),
    /// The backup is damaged or gone. The store was not touched.
    NoBackup(String),
    /// The store is empty, and nothing that was in it is left anywhere.
    NothingLeft,
    Other(String),
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Problem::NeedsRecovery => {
                f.write_str("its store needs recovery first, which happens when the tool opens it")
            }
            Problem::NoSpace { need, free } => {
                let mb = |b: &u64| b.div_ceil(1_000_000);
                let (need, free) = (mb(need), free / 1_000_000);
                write!(f, "the disk needs {need} MB free, and has {free} MB")
            }
            Problem::Damaged(s) | Problem::Refused(s) | Problem::Other(s) => f.write_str(s),
            Problem::NothingLeft => {
                f.write_str("its data is gone, from its own place and from the backup")
            }
            Problem::NoBackup(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for Problem {}

impl From<rusqlite::Error> for Problem {
    fn from(e: rusqlite::Error) -> Problem {
        // SQLITE_READONLY_ROLLBACK and SQLITE_READONLY_RECOVERY.
        match e.sqlite_error().map(|e| e.extended_code) {
            Some(776 | 264) => Problem::NeedsRecovery,
            _ => match e.sqlite_error_code() {
                Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) => {
                    Problem::Damaged(e.to_string())
                }
                // The last one is also the answer for another page size in WAL mode.
                Some(ErrorCode::CannotOpen | ErrorCode::ReadOnly) => {
                    Problem::Refused(e.to_string())
                }
                _ => Problem::Other(e.to_string()),
            },
        }
    }
}

impl From<std::io::Error> for Problem {
    fn from(e: std::io::Error) -> Problem {
        Problem::Other(e.to_string())
    }
}

type Result<T> = std::result::Result<T, Problem>;

fn open(path: &Path, how: OpenFlags) -> Result<Connection> {
    // No SQLITE_OPEN_URI: a name that begins with `file:` is only a name.
    let c = Connection::open_with_flags(path, how | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    c.busy_timeout(PATIENCE)?;
    Ok(c)
}

fn number(c: &Connection, what: &str) -> Result<i64> {
    Ok(c.query_row(&format!("PRAGMA {what}"), [], |r| r.get(0))?)
}

/// The store's version, and how many bytes a copy of it takes. Nothing of the store is written.
pub fn about(store: &Path) -> Result<(i64, u64)> {
    let c = open(store, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let size = number(&c, "page_count")? * number(&c, "page_size")?;
    Ok((number(&c, "user_version")?, size.max(0) as u64))
}

/// Whether there is no table and no version in it. Nothing of the store is written.
pub fn holds_nothing(store: &Path) -> Result<bool> {
    nothing_in(&open(store, OpenFlags::SQLITE_OPEN_READ_ONLY)?)
}

fn nothing_in(c: &Connection) -> Result<bool> {
    let n: i64 = c.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))?;
    Ok(n == 0 && number(c, "user_version")? == 0)
}

/// Whether a store that an update may have changed is still at this version. Then it keeps what was written since. One that
/// a return has emptied is not, and neither is one that cannot be read or is damaged, because its backup is whole.
pub fn is_still(store: &Path, version: i64, quiet: &Quiet) -> Result<bool> {
    quiet.covers(store)?;
    if !store.exists() || recover(store).is_err() || is_empty(store) {
        return Ok(false);
    }
    // The version and the names of the tables can be read while the rows cannot.
    let whole = || check(&open(store, OpenFlags::SQLITE_OPEN_READ_ONLY)?);
    Ok(about(store).is_ok_and(|(v, _)| v == version) && whole().is_ok())
}

/// Whether the disk of this folder has room for copies of this many bytes. Twice that is asked for: a tool that upgrades
/// its copy can write every page again.
pub fn room(folder: &Path, bytes: u64) -> Result<()> {
    let name = std::ffi::CString::new(folder.as_os_str().as_bytes())
        .map_err(|e| Problem::Other(e.to_string()))?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(name.as_ptr(), &mut s) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let free = u64::from(s.f_bavail) * s.f_frsize;
    let need = bytes * 2 + SPARE;
    if free < need {
        return Err(Problem::NoSpace { need, free });
    }
    Ok(())
}

/// A folder that only the user can open, also when it was there already.
pub(crate) fn folder(at: &Path) -> std::io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(at)?;
    std::fs::set_permissions(at, Permissions::from_mode(0o700))
}

/// Copy a store that programs may be using, to a new file that only the user can read. The store is only read.
pub fn copy(store: &Path, to: &Path) -> Result<()> {
    copy_from(&open(store, OpenFlags::SQLITE_OPEN_READ_ONLY)?, to)
}

fn copy_from(from: &Connection, to: &Path) -> Result<()> {
    // SQLite gives the files beside it the same mode.
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(to)?;
    let mut c = open(to, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    all_pages(from, &mut c)?;
    check(&c)?;
    c.close().map_err(|(_, e)| e)?;
    // Not a store that any program uses yet, so it may be opened as a file.
    File::open(to)?.sync_all()?;
    Ok(())
}

/// All of it in one step: one read of the source, and one transaction in the other. So whoever reads the other one sees
/// all of it or nothing, also after a power cut.
fn all_pages(from: &Connection, to: &mut Connection) -> Result<()> {
    to.execute_batch("PRAGMA synchronous=FULL; PRAGMA fullfsync=ON;")?;
    let until = Instant::now() + PATIENCE;
    let b = Backup::new(from, to)?;
    loop {
        match b.step(-1) {
            Ok(StepResult::Done) => return Ok(()),
            Ok(_) => {}
            Err(e) if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => {}
            Err(e) => return Err(e.into()),
        }
        if Instant::now() > until {
            return Err(Problem::Other("another program keeps writing to it".into()));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn check(c: &Connection) -> Result<()> {
    let says: String = c.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    if says == "ok" {
        return Ok(());
    }
    Err(Problem::Damaged(format!("it is damaged: {says}")))
}

/// Why there is no backup.
#[derive(Debug)]
pub(crate) struct Failed {
    /// The tool whose store could not be read or copied.
    pub tool: Option<String>,
    pub why: Problem,
}

impl Failed {
    fn of(tool: &str) -> impl Fn(Problem) -> Failed + '_ {
        move |why| Failed {
            tool: Some(tool.into()),
            why,
        }
    }
}

impl From<Problem> for Failed {
    fn from(why: Problem) -> Failed {
        Failed { tool: None, why }
    }
}

impl From<std::io::Error> for Failed {
    fn from(e: std::io::Error) -> Failed {
        Problem::from(e).into()
    }
}

/// Back up these stores, each a tool's name with its path, into a new folder under `~/.millryte/backups`. The folder has
/// its name only when everything in it is whole and on the disk. The last five are kept, and those that `protect` was called for, and those
/// that a tool may still need after leaving another Mac.
///
/// `id` is the update's: a backup is found by it, and never by being the newest, because the clock can be set back.
pub fn back_up(
    home: &Path,
    id: &str,
    stores: &[(String, PathBuf)],
    quiet: &Quiet,
) -> Result<PathBuf> {
    for (_, store) in stores {
        quiet.covers(store)?;
    }
    let name = format!("{}-{id}", now());
    make(home, &name, stores, None).map_err(|f| f.why)
}

/// The backup of a Mac that leaves another one. `copies` are clones of its records that nobody else uses, and `archive` is the name of the
/// folder that they are from. An earlier one of the same folder goes once this one is whole, so that trying again pushes out no other.
///
/// Until a tool has run with these records, a marker beside its copy says that it has not: see `before_leaving`.
pub(crate) fn back_up_leaving(
    home: &Path,
    archive: &str,
    copies: &[(String, PathBuf)],
) -> std::result::Result<PathBuf, Failed> {
    let end = format!("{LEAVING}{archive}");
    make(home, &format!("{}{end}", now()), copies, Some(&end))
}

/// `leaving`: how the name of an earlier one ends that this one takes the place of.
fn make(
    home: &Path,
    name: &str,
    stores: &[(String, PathBuf)],
    leaving: Option<&str>,
) -> std::result::Result<PathBuf, Failed> {
    let all = home.join("backups");
    folder(&all)?;
    for unfinished in list(&all, true)? {
        std::fs::remove_dir_all(unfinished)?;
    }
    let mut bytes = 0;
    for (tool, store) in stores {
        let size = recover(store).and_then(|()| about(store));
        bytes += size.map_err(Failed::of(tool))?.1;
    }
    room(&all, bytes)?;
    let (part, whole) = (all.join(format!("{name}.part")), all.join(name));
    let fill = || -> std::result::Result<(), Failed> {
        folder(&part)?;
        for (tool, store) in stores {
            copy(store, &part.join(format!("{tool}.db"))).map_err(Failed::of(tool))?;
            if leaving.is_some() {
                File::create(part.join(not_started(tool)))?.sync_all()?;
            }
        }
        File::open(&part)?.sync_all()?;
        crate::kill_here("backup", "copied", || {});
        Ok(std::fs::rename(&part, &whole)?)
    };
    if let Err(e) = fill() {
        // The disk may be full because of it.
        let _ = std::fs::remove_dir_all(&part);
        return Err(e);
    }
    File::open(&all)?.sync_all()?;

    match (drop_old(&all, &whole, leaving), leaving) {
        // It is whole, and that counts. The next one tries again.
        (Err(e), Some(_)) => crate::tell!("millryte: an old backup could not be deleted: {e}"),
        (deleted, _) => deleted?,
    }
    Ok(whole)
}

fn drop_old(all: &Path, whole: &Path, leaving: Option<&str>) -> std::io::Result<()> {
    // The one just made is not counted by its name: the clock may have been set back.
    let mut old = list(all, false)?;
    old.retain(|p| *p != whole);
    if let Some(end) = leaving {
        let is_same = |p: &PathBuf| p.to_str().is_some_and(|p| p.ends_with(end));
        for p in old.extract_if(.., |p| is_same(p)) {
            std::fs::remove_dir_all(p)?;
        }
    }
    old.retain(|p| !p.join(PROTECTED).exists() && !waits_for_a_tool(p));
    old.sort();
    let spare = (old.len() + 1).saturating_sub(KEEP);
    for p in &old[..spare] {
        std::fs::remove_dir_all(p)?;
    }
    Ok(())
}

const NOT_STARTED: &str = "not-started";

fn not_started(tool: &str) -> String {
    format!("{tool}.{NOT_STARTED}")
}

/// The menu may name it, so it is not deleted. One that cannot be read is kept.
fn waits_for_a_tool(backup: &Path) -> bool {
    let marks = |e: std::fs::DirEntry| e.path().extension().is_some_and(|x| x == NOT_STARTED);
    std::fs::read_dir(backup).map_or(true, |mut all| all.any(|e| e.map_or(true, marks)))
}

/// The backups of this tool's records from when this Mac left another one, if the tool has not run since. The oldest first.
fn not_run_since(home: &Path, tool: &str) -> Vec<PathBuf> {
    let mut all = list(&home.join("backups"), false).unwrap_or_default();
    all.retain(|p| p.to_str().is_some_and(|p| p.contains(LEAVING)));
    all.retain(|p| p.join(not_started(tool)).exists());
    all.sort();
    all
}

/// For a tool that does not start: what may help is the backup from when this Mac left another one.
pub fn before_leaving(home: &Path, tool: &str) -> Option<PathBuf> {
    let last = not_run_since(home, tool).pop()?;
    Some(last.join(format!("{tool}.db"))).filter(|p| p.exists())
}

/// The tool runs with its records. Best effort: a marker that stays only makes a later text longer.
pub(crate) fn has_started(home: &Path, tool: &str) {
    for b in not_run_since(home, tool) {
        let _ = std::fs::remove_file(b.join(not_started(tool)));
    }
}

/// A version stays that did not pass its check. Nobody knows yet whether its data are good, so the backup from before it is
/// not deleted until a later update has passed.
pub fn protect(home: &Path, id: &str) -> Result<()> {
    let marker = File::create(backup_of(home, id)?.join(PROTECTED))?;
    Ok(marker.sync_all()?)
}

/// An update has passed. Best effort: what cannot be unmarked is only kept longer.
pub fn protect_no_longer(home: &Path) {
    for b in list(&home.join("backups"), false).unwrap_or_default() {
        let _ = std::fs::remove_file(b.join(PROTECTED));
    }
}

/// What a store held just before it was put back, the last time.
pub fn last_kept(home: &Path, id: &str, tool: &str) -> Option<PathBuf> {
    let folder = backup_of(home, id).ok()?;
    let copy = |n: usize| folder.join(format!("{tool}.before-going-back-{n}.db"));
    (1..).map(copy).take_while(|p| p.exists()).last()
}

/// The folder of an update's backup, if it was finished.
pub fn backup_of(home: &Path, id: &str) -> Result<PathBuf> {
    let mut all = list(&home.join("backups"), false).unwrap_or_default();
    let end = format!("-{id}");
    all.retain(|p| p.to_str().is_some_and(|p| p.ends_with(&end)));
    all.pop()
        .ok_or_else(|| Problem::NoBackup("nothing is there any more".into()))
}

fn list(all: &Path, unfinished: bool) -> std::io::Result<Vec<PathBuf>> {
    let mut found = vec![];
    for e in std::fs::read_dir(all)? {
        let e = e?;
        let part = e.path().extension().is_some_and(|x| x == "part");
        if e.file_type()?.is_dir() && part == unfinished {
            found.push(e.path());
        }
    }
    Ok(found)
}

/// Let SQLite finish or undo a write that was cut off. Only with the store to ourselves.
fn recover(store: &Path) -> Result<()> {
    match about(store) {
        Err(Problem::NeedsRecovery) => {
            let c = open(store, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
            c.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))?;
            Ok(())
        }
        other => other.map(|_| ()),
    }
}

/// How many rows each table has. **Only for a copy that nobody uses:** SQLite finishes or undoes here what was cut off.
/// What a module of SQLite makes up is left out. The tables in which it keeps its rows are counted.
pub(crate) fn rows_of_copy(copy: &Path) -> Result<BTreeMap<String, u64>> {
    let c = open(copy, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    check(&c)?;
    let mut names = c.prepare(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND sql NOT LIKE 'CREATE VIRTUAL%'",
    )?;
    let names = names.query_map([], |r| r.get::<_, String>(0))?;
    let mut all = BTreeMap::new();
    for name in names {
        let name = name?;
        let ask = format!("SELECT count(*) FROM \"{}\"", name.replace('"', "\"\""));
        let n: i64 = c.query_row(&ask, [], |r| r.get(0))?;
        all.insert(name, n.max(0) as u64);
    }
    Ok(all)
}

/// The version of a copy that nobody uses any more. A tool that had to be killed can leave it in need of recovery.
pub(super) fn version_of_copy(copy: &Path) -> Result<i64> {
    recover(copy)?;
    Ok(about(copy)?.0)
}

/// The store as it was just before a backup is put back, on the disk. A program that knows nothing of the lock can have
/// written to it since the backup was made.
#[derive(Debug)]
pub struct Kept {
    store: PathBuf,
    /// The new copy. None if the store holds what the last copy or the backup holds, or is not there.
    pub at: Option<PathBuf>,
}

/// Copy a store beside its backup, before that is put back. A damaged store is copied file by file.
pub fn keep(backup: &Path, store: &Path, quiet: &Quiet) -> Result<Kept> {
    quiet.covers(store)?;
    let kept = |at| Kept {
        store: store.into(),
        at,
    };
    if !store.exists() {
        return Ok(kept(None));
    }
    let folder = backup.parent().unwrap_or(Path::new("."));
    let tool = backup.file_stem().unwrap_or_default().to_string_lossy();
    let numbered = |n: usize| folder.join(format!("{tool}.before-going-back-{n}.db"));
    let next = (1..).find(|n| !numbered(*n).exists()).unwrap_or(1);
    let part = folder.join(format!("{tool}.before-going-back.part"));
    remove_store(&part)?;
    let mut size = std::fs::metadata(store)?.len();
    size += std::fs::metadata(beside(store, "-wal")).map_or(0, |m| m.len());
    room(folder, size)?;
    let mut nothing_new = false;
    match recover(store).and_then(|()| copy(store, &part)) {
        // An empty one is what a return that was cut off leaves.
        Ok(()) => nothing_new = is_empty(&part),
        Err(Problem::Damaged(_) | Problem::Refused(_) | Problem::NeedsRecovery) => {
            remove_store(&part)?;
            // Nobody has it open, this process included, so the files themselves may be opened.
            for end in ["-wal", "-journal", ""] {
                let from = beside(store, end);
                if from.exists() {
                    let to = beside(&part, end);
                    std::fs::copy(from, &to)?;
                    std::fs::set_permissions(&to, Permissions::from_mode(0o600))?;
                    File::open(&to)?.sync_all()?;
                }
            }
        }
        Err(e) => return Err(e),
    }
    nothing_new = nothing_new || same(&part, backup)?;
    if !nothing_new && next > 1 {
        nothing_new = same(&part, &numbered(next - 1))?;
    }
    if nothing_new {
        remove_store(&part)?;
        return Ok(kept(None));
    }
    // The store itself comes last: a number is taken once it is there. So one that was cut off can have left a -wal.
    remove_store(&numbered(next))?;
    for end in ["-wal", "-journal", ""] {
        let from = beside(&part, end);
        if from.exists() {
            std::fs::rename(from, beside(&numbered(next), end))?;
        }
    }
    File::open(folder)?.sync_all()?;
    Ok(kept(Some(numbered(next))))
}

/// Whether there is no database in this file: nothing in it, or no table and no version. Opened to write, because reading
/// alone would leave a -wal and a -shm beside it.
fn is_empty(store: &Path) -> bool {
    open(store, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .and_then(|c| nothing_in(&c))
        .unwrap_or(false)
}

/// For an update that is given up because its backup is damaged or gone. A store that was emptied to put the backup back
/// gets again what was in it, file by file, as it was kept. Otherwise its tool would make a new and empty one. A store with
/// anything in it is left alone.
///
/// **Cut off, it can be done again:** the first page is written last and is zeros until then, which no store begins with. Not
/// if there is nothing to put back: only the user can decide that a tool begins with an empty store.
pub fn put_kept_back(home: &Path, id: &str, tool: &str, store: &Path, quiet: &Quiet) -> Result<()> {
    quiet.covers(store)?;
    let begun = match File::open(store) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        other => first_page_is_zero(&mut other?)?,
    };
    if !begun {
        // A write that was cut off is undone first: it may be all there is.
        let _ = recover(store);
        if !is_empty(store) {
            return Ok(());
        }
    }
    let from = last_kept(home, id, tool).ok_or(Problem::NothingLeft)?;
    make_empty(store)?;
    for end in ["-wal", "-journal"] {
        let side = beside(&from, end);
        if side.exists() {
            put_file(&side, &beside(store, end), "half a side file")?;
        }
    }
    put_file(&from, store, "half put back")
}

const FIRST: usize = 4096;

fn first_page_is_zero(f: &mut File) -> std::io::Result<bool> {
    let mut page = vec![];
    f.take(FIRST as u64).read_to_end(&mut page)?;
    Ok(page.iter().all(|b| *b == 0))
}

/// The first page last, when the rest is safely there.
fn put_file(from: &Path, to: &Path, cut: &str) -> Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    let mut from = File::open(from)?;
    let mut to = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(to)?;
    let mut first = vec![];
    (&mut from).take(FIRST as u64).read_to_end(&mut first)?;
    to.write_all(&vec![0; first.len()])?;
    std::io::copy(&mut from, &mut to)?;
    to.sync_all()?;
    cut_here(cut);
    to.seek(SeekFrom::Start(0))?;
    to.write_all(&first)?;
    to.sync_all()?;
    Ok(())
}

/// For tests that kill the program here, where no step is told.
fn cut_here(_at: &str) {
    #[cfg(debug_assertions)]
    if std::env::var("MILLRYTE_TEST_CUT").is_ok_and(|at| at == _at) {
        unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
        // The signal is for the process, and this thread could go on for a moment.
        loop {
            std::thread::park();
        }
    }
}

/// In place, and never as another file. Made if it is not there.
fn make_empty(store: &Path) -> Result<()> {
    // What is beside the store belongs to what was in it. SQLite drops it by itself when the store is empty, so this only
    // makes sure.
    for end in ["-wal", "-shm", "-journal"] {
        gone(std::fs::remove_file(beside(store, end)))?;
    }
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(store)?
        .sync_all()?;
    cut_here("emptied");
    if let Some(folder) = store.parent() {
        File::open(folder)?.sync_all()?;
    }
    Ok(())
}

fn beside(store: &Path, end: &str) -> PathBuf {
    let mut name = store.as_os_str().to_owned();
    name.push(end);
    name.into()
}

fn gone(r: std::io::Result<()>) -> std::io::Result<()> {
    match r {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn remove_store(at: &Path) -> std::io::Result<()> {
    for end in ["-wal", "-shm", "-journal", ""] {
        gone(std::fs::remove_file(beside(at, end)))?;
    }
    Ok(())
}

/// Whether two copies hold the same. Each is made the same way in a new file, so the same content gives the same bytes, however
/// often the store was written.
fn same(a: &Path, b: &Path) -> std::io::Result<bool> {
    for end in ["-wal", "-journal", ""] {
        let (mut x, mut y) = (vec![], vec![]);
        for (bytes, of) in [(&mut x, a), (&mut y, b)] {
            let file = beside(of, end);
            if file.exists() {
                *bytes = std::fs::read(file)?;
            }
        }
        if x != y {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Put a backup back into the store, through SQLite and in one transaction. Never by replacing the file: a program that
/// has it open would go on writing to the old one, and be told that it worked.
///
/// A store that SQLite refuses is emptied first, in place, and made again if it is not there. That is not one step, so the
/// journal must say `going_back` until this has returned. What was in the store is in `kept`.
pub fn put_back(backup: &Path, store: &Path, quiet: &Quiet, kept: &Kept) -> Result<()> {
    quiet.covers(store)?;
    if kept.store != store {
        let what = format!("nothing was kept of {}", store.display());
        return Err(Problem::Other(what));
    }
    // Opened to write, because reading alone would leave a -wal and a -shm beside the backup. If the backup is what is
    // damaged, the store must not be touched.
    let from = open(backup, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .and_then(|c| check(&c).map(|()| c))
        .map_err(|e| Problem::NoBackup(e.to_string()))?;
    match write_all(&from, store) {
        Err(Problem::Damaged(_) | Problem::Refused(_) | Problem::NeedsRecovery) => {}
        other => return other,
    }
    make_empty(store)?;
    write_all(&from, store)
}

fn write_all(from: &Connection, store: &Path) -> Result<()> {
    let mut to = open(store, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    all_pages(from, &mut to)?;
    let want = number(from, "user_version")?;
    let got = number(&to, "user_version")?;
    if want != got {
        let what = format!("the store is version {got} after putting back version {want}");
        return Err(Problem::Refused(what));
    }
    // A -wal that does not belong to the store turns this on.
    let mode = |c: &Connection| -> Result<String> {
        Ok(c.query_row("PRAGMA journal_mode", [], |r| r.get(0))?)
    };
    let (want, got) = (mode(from)?, mode(&to)?);
    if want != got {
        let what = format!("the store works in {got} mode after putting back one in {want} mode");
        return Err(Problem::Refused(what));
    }
    check(&to)
}

/// The time in a form that sorts, such as `20261223T101500.123Z`.
/// The time in UTC, for the name of a folder. Names sort by it.
pub(crate) fn now() -> String {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let s = second(t.as_secs() as libc::time_t);
    format!("{s}.{:03}Z", t.subsec_millis())
}

/// UTC, such as `20261228T144959`.
fn second(at: libc::time_t) -> String {
    let mut text = [0u8; 32];
    let n = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::gmtime_r(&at, &mut tm);
        let to = text.as_mut_ptr().cast();
        libc::strftime(to, text.len(), c"%Y%m%dT%H%M%S".as_ptr(), &tm)
    };
    String::from_utf8_lossy(&text[..n]).into_owned()
}

/// What `now` has written, in seconds since 1970. `None` if it is not a time, such as one in month 13, or the one of a Mac without a clock.
pub(crate) fn seconds(now: &str) -> Option<u64> {
    let (s, _) = now.split_once('.')?;
    let part = |from: usize, to: usize| s.get(from..to)?.parse::<i32>().ok();
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    (tm.tm_year, tm.tm_mon) = (part(0, 4)? - 1900, part(4, 6)? - 1);
    (tm.tm_mday, tm.tm_hour) = (part(6, 8)?, part(9, 11)?);
    (tm.tm_min, tm.tm_sec) = (part(11, 13)?, part(13, 15)?);
    // It makes a day in January of month 13, so the way back has to give the same.
    let at = unsafe { libc::timegm(&mut tm) };
    (at > 0 && second(at) == s).then_some(at as u64)
}

/// Delete a folder that a program which is just ending may still be writing in.
pub(super) fn remove(folder: &Path, patience: Duration) -> std::io::Result<()> {
    let until = Instant::now() + patience;
    loop {
        match std::fs::remove_dir_all(folder) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) if e.kind() == ErrorKind::DirectoryNotEmpty && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(50));
            }
            other => return other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_real_time_is_read_back() {
        assert_eq!(seconds("20261228T144959.633Z"), Some(1_798_469_399));
        let before = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let read = seconds(&now()).unwrap();
        assert!((before..before + 60).contains(&read), "{read}, {before}");
        for no in [
            "",
            "yesterday",
            "20261228",
            "20261228T144959",
            "20261328T144959.633Z",
            "20260230T144959.633Z",
            "20261228T254959.633Z",
            "2026+228T144959.633Z",
            "20261228 144959.633Z",
            "20261228T14495é.633Z",
            // What `now` gives if this Mac's clock is before 1970.
            "19700101T000000.000Z",
        ] {
            assert_eq!(seconds(no), None, "{no}");
        }
    }

    #[test]
    fn only_what_is_in_a_file_makes_it_damaged() {
        let d = tempfile::tempdir().unwrap();
        // As with too many open files.
        let cannot_open = about(&d.path().join("not there"));
        assert!(matches!(cannot_open, Err(Problem::Refused(_))));
        let at = d.path().join("s.db");
        std::fs::write(&at, "no store at all, but long enough").unwrap();
        assert!(matches!(about(&at), Err(Problem::Damaged(_))));
    }
}
