//! Which pictures an agent tool may send to the Mac with the records: part 6 of docs/mac-agreement.md.
//!
//! An agent's connection runs outside the sandbox that its commands may have, so it could read any file of the user. It reads a PNG from the
//! folder that the session works in, from a temporary folder, or from the home folder without what is hidden there, and nothing else.
//! **Drafting Desk has the same rule for a session on its own Mac.** The cases in tests/figures/cases.json are for both. Where they differ
//! about folders and links, the stricter one is right.

use std::fs::File;
use std::io::{Error, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// The most that Drafting Desk takes for one.
pub const MOST: usize = 8 << 20;

/// Where the session may take pictures from. All of them without a link in them.
#[derive(Debug, Clone)]
pub struct Places {
    pub folder: PathBuf,
    pub home: Option<PathBuf>,
    pub temporary: Vec<PathBuf>,
}

impl Places {
    /// Those of this process, which is the session's.
    pub fn here() -> Result<Places, Error> {
        let named = |k: &str| {
            let v = std::env::var_os(k).filter(|v| !v.is_empty());
            v.map(PathBuf::from)
        };
        let real = |p: PathBuf| p.is_absolute().then(|| p.canonicalize().ok()).flatten();
        let temporary = [
            Some(PathBuf::from("/tmp")),
            macos_temporary(),
            named("TMPDIR"),
            // Claude Code's own, when the user has moved it.
            named("CLAUDE_CODE_TMPDIR"),
        ];
        Ok(Places {
            folder: std::env::current_dir()?.canonicalize()?,
            home: named("HOME").and_then(real),
            temporary: temporary.into_iter().flatten().filter_map(real).collect(),
        })
    }

    /// For a path without a link in it.
    fn have(&self, file: &Path) -> bool {
        // Without it there is no telling what is hidden there.
        let Some(home) = self.home.as_deref() else {
            return false;
        };
        let above_home = |folder: &Path| home.starts_with(folder);
        let everything = |folder: &Path| folder.parent().is_none();
        let folder = &self.folder;
        // A session that works in `/` or above the home folder would open all of it.
        if file.starts_with(folder) && !above_home(folder) && !everything(folder) {
            return true;
        }
        let in_home = file.strip_prefix(home).ok();
        let temporary = self.temporary.iter().any(|t| {
            // A home folder inside a temporary one keeps its own rule.
            file.starts_with(t) && !everything(t) && !(in_home.is_some() && above_home(t))
        });
        if temporary {
            return true;
        }
        in_home.is_some_and(|below| {
            // macOS takes `~/library` for the same folder.
            let names: Vec<_> = below
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
                .collect();
            let folders = &names[..names.len().saturating_sub(1)];
            !folders.iter().any(|f| f.starts_with('.'))
                && folders.first().is_none_or(|f| f != "library")
        })
    }
}

/// The user's own temporary folder, which macOS makes. The variable for it can name another.
fn macos_temporary() -> Option<PathBuf> {
    let mut to = vec![0u8; 1024];
    let n = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            to.as_mut_ptr().cast(),
            to.len(),
        )
    };
    to.truncate(n.checked_sub(1)?);
    Some(std::ffi::OsString::from_vec(to).into())
}

/// The bytes of a picture, or why there are none, for the agent.
pub fn read(path: &str, places: &Places) -> Result<Vec<u8>, String> {
    read_while(path, places, |_| {})
}

/// The steps at which another program can put something else in the file's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The path was found to be allowed.
    Looked,
    /// The file is open, and not read yet.
    Opened,
}

/// The same, and a test can do something in between. **What was checked is what is sent**: the open file says itself where it is, and the
/// bytes that were found to be a picture are the ones that are given back. The path is not used again.
pub fn read_while(
    path: &str,
    places: &Places,
    mut at: impl FnMut(Step),
) -> Result<Vec<u8>, String> {
    let given = Path::new(path);
    if !given.is_absolute() {
        return Err(format!("`{path}` is not a full path"));
    }
    let cannot = |e: Error| format!("cannot read `{path}`: {e}");
    let nowhere = || {
        format!(
            "`{path}` is in no folder that figures are read from. Put it in your working folder, a temporary folder or the home folder, but \
             not in ~/Library or below a folder whose name begins with a dot"
        )
    };
    // Links are followed first: what counts is where the file really is.
    let real = given.canonicalize().map_err(cannot)?;
    if !places.have(&real) {
        return Err(nowhere());
    }
    at(Step::Looked);
    let file = File::options()
        .read(true)
        // No link in the last place, and no waiting for a pipe.
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&real)
        .map_err(cannot)?;
    // A folder on the way can have become a link meanwhile.
    if !places.have(&place(&file).map_err(cannot)?) {
        return Err(nowhere());
    }
    if !file.metadata().map_err(cannot)?.is_file() {
        return Err(format!("`{path}` is not a plain file"));
    }
    at(Step::Opened);
    let mut all = vec![];
    file.take(MOST as u64 + 1)
        .read_to_end(&mut all)
        .map_err(cannot)?;
    if all.len() > MOST {
        return Err(format!("`{path}` is larger than {} MiB", MOST >> 20));
    }
    if !is_png(&all) {
        return Err(format!("`{path}` is not a PNG"));
    }
    Ok(all)
}

/// Where an open file is, by macOS's own account.
fn place(file: &File) -> Result<PathBuf, Error> {
    let mut to = vec![0u8; libc::PATH_MAX as usize];
    // It writes at most so many bytes, with a zero at the end.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, to.as_mut_ptr()) } == -1 {
        return Err(Error::last_os_error());
    }
    to.truncate(to.iter().position(|b| *b == 0).unwrap_or(to.len()));
    Ok(std::ffi::OsString::from_vec(to).into())
}

/// Whether these are the parts of a PNG, from its header to its end. A name says nothing, and what is behind the end does not matter: some
/// programs put something there.
fn is_png(all: &[u8]) -> bool {
    let Some(mut rest) = all.strip_prefix(b"\x89PNG\r\n\x1a\n") else {
        return false;
    };
    let mut first = true;
    // Each part: its length, its name, that many bytes, and four to check them by.
    while let Some((head, after)) = rest.split_at_checked(8) {
        let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let name = &head[4..];
        if first && (name != b"IHDR" || length != 13) {
            return false;
        }
        first = false;
        let Some(next) = length.checked_add(4).and_then(|n| after.get(n..)) else {
            return false;
        };
        if name == b"IEND" {
            return true;
        }
        rest = next;
    }
    false
}
