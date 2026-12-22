//! A tool's store, read, copied, backed up and put back. Always through SQLite, and never by opening the file: closing it
//! would drop the locks that SQLite holds in the same process.

use super::look::Quiet;
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, ErrorCode, OpenFlags};
use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How many backups are kept (D-32).
const KEEP: usize = 5;
/// How long to wait for a program that is writing.
pub(super) const PATIENCE: Duration = Duration::from_secs(10);
/// Left free on the disk, whatever is copied.
const SPARE: u64 = 100 << 20;

#[derive(Debug, PartialEq, Eq)]
pub enum Problem {
    /// A write was cut off, and only a program that may write to the store can put that right. Its tool does so the next
    /// time it opens it.
    NeedsRecovery,
    NoSpace {
        need: u64,
        free: u64,
    },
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
            Problem::Other(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for Problem {}

impl From<rusqlite::Error> for Problem {
    fn from(e: rusqlite::Error) -> Problem {
        // SQLITE_READONLY_ROLLBACK and SQLITE_READONLY_RECOVERY.
        match e.sqlite_error().map(|e| e.extended_code) {
            Some(776 | 264) => Problem::NeedsRecovery,
            _ => Problem::Other(e.to_string()),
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
pub(super) fn folder(at: &Path) -> std::io::Result<()> {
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
    Err(Problem::Other(format!("the copy is damaged: {says}")))
}

/// Back up these stores, each a tool's name with its path, into a new folder under `~/.millryte/backups`. The folder has
/// its name only when everything in it is whole and on the disk. The last five are kept.
///
/// `label` says which update it is for, such as `1.2.0-to-1.3.0`.
pub fn back_up(
    home: &Path,
    label: &str,
    stores: &[(String, PathBuf)],
    quiet: &Quiet,
) -> Result<PathBuf> {
    let all = home.join("backups");
    folder(&all)?;
    for unfinished in list(&all, true)? {
        std::fs::remove_dir_all(unfinished)?;
    }
    let mut bytes = 0;
    for (_, store) in stores {
        quiet.covers(store)?;
        recover(store)?;
        bytes += about(store)?.1;
    }
    room(&all, bytes)?;
    let name = format!("{}-{label}", now());
    let (part, whole) = (all.join(format!("{name}.part")), all.join(&name));
    folder(&part)?;
    for (tool, store) in stores {
        copy(store, &part.join(format!("{tool}.db")))?;
    }
    File::open(&part)?.sync_all()?;
    std::fs::rename(&part, &whole)?;
    File::open(&all)?.sync_all()?;

    // The one just made is not counted by its name: the clock may have been set back.
    let mut old = list(&all, false)?;
    old.retain(|p| *p != whole);
    old.sort();
    let spare = (old.len() + 1).saturating_sub(KEEP);
    for p in &old[..spare] {
        std::fs::remove_dir_all(p)?;
    }
    Ok(whole)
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

/// The version of a copy that nobody uses any more. A tool that had to be killed can leave it in need of recovery.
pub(super) fn version_of_copy(copy: &Path) -> Result<i64> {
    recover(copy)?;
    Ok(about(copy)?.0)
}

/// Put a backup back into the store, through SQLite and in one transaction. Never by replacing the file: a program that
/// has it open would go on writing to the old one, and be told that it worked.
pub fn put_back(backup: &Path, store: &Path, quiet: &Quiet) -> Result<()> {
    quiet.covers(store)?;
    // Opened to write, because reading alone would leave a -wal and a -shm beside the backup.
    let from = open(backup, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    check(&from)?;
    let mut to = open(store, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    all_pages(&from, &mut to)?;
    let want = number(&from, "user_version")?;
    let got = number(&to, "user_version")?;
    if want != got {
        let what = format!("the store is version {got} after putting back version {want}");
        return Err(Problem::Other(what));
    }
    check(&to)
}

/// The time in a form that sorts, such as `20261223T101500.123Z`.
fn now() -> String {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let mut text = [0u8; 32];
    let n = unsafe {
        let s = t.as_secs() as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::gmtime_r(&s, &mut tm);
        let to = text.as_mut_ptr().cast();
        libc::strftime(to, text.len(), c"%Y%m%dT%H%M%S".as_ptr(), &tm)
    };
    let s = String::from_utf8_lossy(&text[..n]).into_owned();
    format!("{s}.{:03}Z", t.subsec_millis())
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
