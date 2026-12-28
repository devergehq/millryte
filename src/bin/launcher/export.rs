//! Writes on this Mac what an export has written on the one with the records: "Out." in part 6 of docs/mac-agreement.md.
//!
//! **This Mac alone decides whether and where.** The place in the repository is from the list that this app was built with, and the repository is
//! the one that the user named. That path is sent nowhere. The folder has the name of the session or project that the user named, and one with
//! another name is no export. From the other Mac comes only what is in it.
//!
//! A new folder is written beside the old one, and then both are exchanged in one step. So at every moment the old one is there, or the new one,
//! and each is whole.
//!
//! **An agent's connection runs outside the sandbox that the agent may have.** So it writes only into the root of a git repository and follows no
//! link in it, as Drafting Desk does it for a tool. It looks before anything is sent, and again directly before the exchange. A command has the
//! rights of whoever typed it, and follows links as it does without another Mac.

use super::asks::one_folder;
use super::far::Export;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{Error, ErrorKind, Result as Io, Write};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// How many exports this process has begun. An agent's connection can write many, also two at once.
static BEGUN: AtomicU64 = AtomicU64::new(0);

/// Where an export goes.
#[derive(Debug)]
pub struct Place {
    /// As the user wrote it, for messages here.
    named: String,
    /// The same without links.
    real: PathBuf,
    repo: File,
    /// `docs` and `desk`.
    parts: Vec<String>,
    /// The session or project that was named. Drafting Desk finds it by exactly this, and calls the folder so. `None` if no folder can be called so.
    name: Option<String>,
    /// It is written for an agent's tool.
    for_a_tool: bool,
}

/// What there is of a name. A link is a link, wherever it leads.
#[derive(Clone, Copy, PartialEq)]
enum Is {
    Nothing,
    Folder,
    Link,
    Other,
}

fn nothing(why: String) -> String {
    format!("{why}. Nothing was done.")
}

impl Place {
    /// `which` is as in the list of this app: `docs/desk/*`.
    fn new(
        named: &str,
        real: PathBuf,
        which: &str,
        name: Option<&str>,
        for_a_tool: bool,
    ) -> Io<Place> {
        let repo = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&real)?;
        let parts = which.trim_end_matches("/*").split('/');
        let name = name.filter(|n| one_folder(&[&format!("{n}/x")]) == Some(*n));
        Ok(Place {
            named: named.replace(char::is_control, "?"),
            real,
            repo,
            parts: parts.map(Into::into).collect(),
            name: name.map(Into::into),
            for_a_tool,
        })
    }

    /// `name` is the session or project of the export.
    pub fn of_a_command(named: &str, which: &str, name: Option<&str>) -> Result<Place, String> {
        let real = Path::new(named).canonicalize();
        let place = real.and_then(|real| Place::new(named, real, which, name, false));
        place.map_err(|e| {
            let named = named.replace(char::is_control, "?");
            nothing(match e.kind() {
                ErrorKind::PermissionDenied => format!("`{named}` cannot be opened: {e}"),
                _ => {
                    format!("`{named}` is no folder on this Mac, and the export is written into it")
                }
            })
        })
    }

    pub fn of_a_tool(named: &str, which: &str, name: Option<&str>) -> Result<Place, String> {
        let shown = named.replace(char::is_control, "?");
        if !Path::new(named).is_absolute() {
            return Err(nothing(format!("`{shown}` is not a full path")));
        }
        let real = Path::new(named)
            .canonicalize()
            .map_err(|e| nothing(format!("cannot find `{shown}`: {e}")))?;
        let no_repository = || {
            format!("`{shown}` is not the root of a git repository, and a package is written nowhere else")
        };
        let place = Place::new(named, real, which, name, true).map_err(|e| {
            nothing(match e.kind() {
                ErrorKind::NotADirectory => no_repository(),
                _ => format!("cannot open `{shown}`: {e}"),
            })
        })?;
        if !place.is_a_repository() {
            return Err(nothing(no_repository()));
        }
        // What is not there yet is made later.
        let mut at = place.repo.try_clone();
        let mut path = place.named.trim_end_matches('/').to_owned();
        for part in place.parts.iter().chain(&place.name) {
            path = format!("{path}/{part}");
            let Ok(folder) = &at else { break };
            if is(folder, part).is_ok_and(|is| is == Is::Link) {
                return Err(nothing(format!(
                    "`{path}` is a link. A package is written only into the repository itself"
                )));
            }
            at = open(folder, part, false);
        }
        Ok(place)
    }

    /// What stands before `docs/` in a path of the export on this Mac.
    pub fn before(&self) -> String {
        let real = self.real.to_string_lossy();
        format!("{}/", real.trim_end_matches('/'))
    }

    /// Writes what has come. If that does not work, the text says so, and that the tool did its part all the same.
    /// If it does, there can be something to say, too: what is left of an old package.
    pub fn keep(&self, export: Export, there: &str) -> Result<Option<String>, String> {
        let too_large = matches!(export, Export::TooLarge(_));
        let why = match export {
            Export::Files(files) => {
                let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
                // Whatever has another name stays, whoever says that this is the export.
                match one_folder(&names).filter(|n| self.name.as_deref() == Some(*n)) {
                    Some(name) => {
                        match self.write(name, &files, &mut || {}) {
                            Ok(left) => return Ok(self.says_left(&left)),
                            Err(e) => {
                                let (named, parts) =
                                    (self.named.trim_end_matches('/'), self.parts.join("/"));
                                format!("but its files cannot be written to `{named}/{parts}/{name}`: {e}")
                            }
                        }
                    }
                    None => "but what it wrote there is no export".into(),
                }
            }
            Export::Gone => "but the link broke before its files arrived".into(),
            Export::TooLarge(bytes) => {
                format!("but its files are too large to send: {bytes} bytes")
            }
            Export::Nothing => "but what it wrote there is no export".into(),
        };
        // Only an export of a session is noted there.
        let noted = self.parts.last().is_some_and(|p| p == "desk");
        let shows =
            "Drafting Desk shows the session as exported although the files are not there. ";
        let shows = if noted { shows } else { "" };
        let then = match (too_large, noted) {
            (true, _) => format!(
                "At most 64 MB can be sent: export it on {there} itself, or with smaller pictures."
            ),
            (_, true) => "Export again, and that is settled.".into(),
            (_, false) => "Export again.".into(),
        };
        Err(format!(
            "This ran on {there}, {why}. What was there before is unchanged. {shows}{then}"
        ))
    }

    /// Something of the user's can be in it, so this never says just to delete it.
    fn says_left(&self, left: &[String]) -> Option<String> {
        let place = format!("{}{}", self.before(), self.parts.join("/"));
        let left: Vec<_> = left.iter().map(|n| format!("`{place}/{n}`")).collect();
        (!left.is_empty()).then(|| {
            format!(
                "The export is written, but not all of an older one could be deleted. The rest is in {}. Look into it before you delete it.",
                left.join(" and ")
            )
        })
    }

    /// A folder, or a file in a worktree.
    fn is_a_repository(&self) -> bool {
        is(&self.repo, ".git").is_ok_and(|is| is != Is::Nothing)
    }

    /// The folder that the export's own folder is in. Made if it is not there.
    fn desk(&self) -> Io<File> {
        let mut at = self.repo.try_clone()?;
        for (n, part) in self.parts.iter().enumerate() {
            match is(&at, part)? {
                Is::Nothing => make(&at, part)?,
                Is::Link if self.for_a_tool => {
                    let path = self.parts[..=n].join("/");
                    return Err(Error::other(format!("`{path}` is a link")));
                }
                _ => {}
            }
            at = open(&at, part, !self.for_a_tool)?;
        }
        Ok(at)
    }

    /// Whether an export may take the place of this. Anything else stays.
    fn may_go(&self, desk: &File, name: &str) -> Io<()> {
        match is(desk, name)? {
            Is::Nothing | Is::Folder => Ok(()),
            // As without another Mac: the link goes, and what it leads to stays.
            Is::Link if !self.for_a_tool => match open(desk, name, true) {
                Ok(_) => Ok(()),
                Err(e) => Err(Error::other(format!(
                    "a link is there that leads to no folder: {e}"
                ))),
            },
            Is::Link => Err(Error::other("a link is there")),
            Is::Other => Err(Error::other("something else than a folder is there")),
        }
    }

    /// Whole, or not at all. A test can do something `between` the writing and the second look. Gives the names of what is left of older ones
    /// and cannot be deleted.
    fn write(
        &self,
        name: &str,
        files: &[(String, Vec<u8>)],
        between: &mut dyn FnMut(),
    ) -> Io<Vec<String>> {
        let desk = self.desk()?;
        self.may_go(&desk, name)?;
        let begins = format!(".{name}.millryte-");
        let mut left = remove_left(&desk, &begins);
        // One that is there already is not touched: it can be left from before, or another export of this process writes it.
        let (new, made) = loop {
            let n = BEGUN.fetch_add(1, Ordering::Relaxed);
            let new = format!("{begins}{}-{n}", std::process::id());
            match make(&desk, &new) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                made => break (new, made),
            }
        };
        let written = made.and_then(|()| {
            let to = open(&desk, &new, false)?;
            files.iter().try_for_each(|(name, all)| put(&to, name, all))
        });
        let done = written.and_then(|()| {
            between();
            self.is_still(&desk)?;
            self.exchange(&desk, name, &new)
        });
        // The old one, or what was begun. If it is neither, it stays.
        if self.may_go(&desk, &new).is_ok() && remove(&desk, &new).is_err() {
            left.push(new);
        }
        done.map(|()| left)
    }

    /// The second look, at all that was looked at before anything was sent.
    fn is_still(&self, desk: &File) -> Io<()> {
        let moved = || Error::other("another program moved a folder on the way there meanwhile");
        let named = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&self.real);
        if !same(&named.map_err(|_| moved())?, &self.repo)? {
            return Err(moved());
        }
        if self.for_a_tool && !self.is_a_repository() {
            return Err(Error::other(
                "this is not the root of a git repository any more",
            ));
        }
        if !same(&self.desk()?, desk)? {
            return Err(moved());
        }
        Ok(())
    }

    fn exchange(&self, desk: &File, name: &str, new: &str) -> Io<()> {
        self.may_go(desk, name)?;
        if is(desk, name)? != Is::Nothing {
            return self.swap(desk, name, new);
        }
        match rename(desk, new, name, libc::RENAME_EXCL) {
            // Then this takes nothing's place but an empty folder's.
            Err(e) if in_two_steps_only(&e) => rename(desk, new, name, 0),
            done => done,
        }
    }

    /// What is there can have become something else after the look. Then it gets its place back.
    fn swap(&self, desk: &File, name: &str, new: &str) -> Io<()> {
        rename(desk, new, name, libc::RENAME_SWAP).map_err(why_no_swap)?;
        self.may_go(desk, new).or_else(|e| {
            rename(desk, new, name, libc::RENAME_SWAP)?;
            Err(e)
        })
    }
}

/// Not every disk can exchange two folders, or say that a name must be free.
fn in_two_steps_only(e: &Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::ENOTSUP | libc::EINVAL | libc::ENOSYS)
    )
}

/// An agent does what this says, and something of the user's can be in the old folder. So it never says to delete it.
fn why_no_swap(e: Error) -> Error {
    match in_two_steps_only(&e) {
        true => Error::other(
            "this disk cannot exchange two folders in one step, so move the old one away first, or rename it",
        ),
        false => e,
    }
}

fn c(name: &str) -> Io<CString> {
    CString::new(name).map_err(|_| ErrorKind::InvalidInput.into())
}

fn done(result: libc::c_int) -> Io<()> {
    match result {
        0 => Ok(()),
        _ => Err(Error::last_os_error()),
    }
}

fn is(folder: &File, name: &str) -> Io<Is> {
    let (name, mut about) = (c(name)?, unsafe { std::mem::zeroed::<libc::stat>() });
    let (fd, no) = (folder.as_raw_fd(), libc::AT_SYMLINK_NOFOLLOW);
    match done(unsafe { libc::fstatat(fd, name.as_ptr(), &mut about, no) }) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Is::Nothing),
        Err(e) => Err(e),
        Ok(()) => Ok(match about.st_mode & libc::S_IFMT {
            libc::S_IFDIR => Is::Folder,
            libc::S_IFLNK => Is::Link,
            _ => Is::Other,
        }),
    }
}

fn open_with(folder: &File, name: &str, flags: libc::c_int) -> Io<File> {
    let (fd, name) = (folder.as_raw_fd(), c(name)?);
    let mode: libc::c_uint = 0o666;
    let new = unsafe { libc::openat(fd, name.as_ptr(), flags | libc::O_CLOEXEC, mode) };
    if new < 0 {
        return Err(Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(new) })
}

/// A folder in this one.
fn open(folder: &File, name: &str, follow: bool) -> Io<File> {
    let no = if follow { 0 } else { libc::O_NOFOLLOW };
    open_with(folder, name, libc::O_RDONLY | libc::O_DIRECTORY | no)
}

fn make(folder: &File, name: &str) -> Io<()> {
    let name = c(name)?;
    done(unsafe { libc::mkdirat(folder.as_raw_fd(), name.as_ptr(), 0o777) })
}

fn same(a: &File, b: &File) -> Io<bool> {
    let (a, b) = (a.metadata()?, b.metadata()?);
    Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
}

/// Both in this folder. Neither is followed if it is a link.
fn rename(folder: &File, from: &str, to: &str, how: libc::c_uint) -> Io<()> {
    let (fd, from, to) = (folder.as_raw_fd(), c(from)?, c(to)?);
    done(unsafe {
        match how {
            0 => libc::renameat(fd, from.as_ptr(), fd, to.as_ptr()),
            _ => libc::renameatx_np(fd, from.as_ptr(), fd, to.as_ptr(), how),
        }
    })
}

/// A new file, with the folders that it is in below this one: `name` still begins with the name of that.
fn put(to: &File, name: &str, all: &[u8]) -> Io<()> {
    let mut parts: Vec<&str> = name.split('/').skip(1).collect();
    let last = parts.pop().ok_or(ErrorKind::InvalidInput)?;
    let mut at = to.try_clone()?;
    for part in parts {
        if is(&at, part)? == Is::Nothing {
            make(&at, part)?;
        }
        at = open(&at, part, false)?;
    }
    let new = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW;
    let mut file = open_with(&at, last, new)?;
    file.write_all(all)?;
    // Some disks say only now that they are full.
    done(unsafe { libc::fsync(file.as_raw_fd()) })
}

fn entries(folder: &File) -> Io<Vec<String>> {
    // Its own, because reading moves it on.
    let own = open(folder, ".", false)?;
    let dir = unsafe { libc::fdopendir(own.as_raw_fd()) };
    if dir.is_null() {
        return Err(Error::last_os_error());
    }
    // Closed with the other from here on.
    let _ = own.into_raw_fd();
    let mut all = vec![];
    loop {
        let entry = unsafe { libc::readdir(dir) };
        if entry.is_null() {
            break;
        }
        let name = unsafe { CStr::from_ptr((&raw const (*entry).d_name).cast()) };
        // This app writes no other names.
        all.extend(
            name.to_str()
                .ok()
                .filter(|n| ![".", ".."].contains(n))
                .map(String::from),
        );
    }
    unsafe { libc::closedir(dir) };
    Ok(all)
}

/// With all that is in it. A link goes, and not what it leads to.
fn remove(folder: &File, name: &str) -> Io<()> {
    let flags = match is(folder, name)? {
        Is::Nothing => return Ok(()),
        Is::Folder => {
            let inside = open(folder, name, false)?;
            for entry in entries(&inside)? {
                remove(&inside, &entry)?;
            }
            libc::AT_REMOVEDIR
        }
        _ => 0,
    };
    let name = c(name)?;
    done(unsafe { libc::unlinkat(folder.as_raw_fd(), name.as_ptr(), flags) })
}

/// What processes that have ended have left there. Gives the names of what cannot be deleted.
fn remove_left(desk: &File, begins: &str) -> Vec<String> {
    let mut left = vec![];
    for name in entries(desk).unwrap_or_default() {
        let ours = name.strip_prefix(begins).and_then(|n| n.split_once('-'));
        let id = ours.filter(|(_, n)| n.parse::<u64>().is_ok());
        let id = id.and_then(|(id, _)| id.parse::<i32>().ok());
        let Some(id) = id.filter(|id| *id > 0) else {
            continue;
        };
        let gone = done(unsafe { libc::kill(id, 0) });
        let gone = gone.is_err_and(|e| e.raw_os_error() == Some(libc::ESRCH));
        if gone && remove(desk, &name).is_err() {
            left.push(name);
        }
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    const DESK: &str = "docs/desk/*";

    /// A repository, and a folder away from it.
    fn repo() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().canonicalize().unwrap();
        fs::create_dir_all(at.join("repo/.git")).unwrap();
        fs::create_dir_all(at.join("away/desk")).unwrap();
        (dir, at)
    }

    fn command(at: &Path) -> Place {
        Place::of_a_command(at.join("repo").to_str().unwrap(), DESK, Some("bread")).unwrap()
    }
    fn tool(at: &Path) -> Result<Place, String> {
        Place::of_a_tool(at.join("repo").to_str().unwrap(), DESK, Some("bread"))
    }

    fn files(all: &[(&str, &str)]) -> Vec<(String, Vec<u8>)> {
        let one = |(name, text): &(&str, &str)| (name.to_string(), text.as_bytes().to_vec());
        all.iter().map(one).collect()
    }
    fn new() -> Vec<(String, Vec<u8>)> {
        files(&[("bread/README.md", "new"), ("bread/sheets/S-1.md", "one")])
    }

    /// All names below it, and what the files say.
    fn all(at: &Path) -> Vec<String> {
        let mut found = vec![];
        for e in fs::read_dir(at).into_iter().flatten().flatten() {
            let (name, kind) = (e.file_name().into_string().unwrap(), e.file_type().unwrap());
            if kind.is_dir() {
                found.extend(all(&e.path()).iter().map(|n| format!("{name}/{n}")));
            } else if kind.is_symlink() {
                found.push(format!("{name} ->"));
            } else {
                found.push(format!("{name}: {}", fs::read_to_string(e.path()).unwrap()));
            }
        }
        found.sort();
        found
    }

    #[test]
    fn an_export_takes_the_place_of_the_old_one_whole() {
        let (_dir, at) = repo();
        let desk = at.join("repo/docs/desk");
        for place in [command(&at), tool(&at).unwrap()] {
            // Not even the folder `docs` is there.
            let _ = fs::remove_dir_all(at.join("repo/docs"));
            place.write("bread", &new(), &mut || {}).unwrap();
            let want = ["bread/README.md: new", "bread/sheets/S-1.md: one"];
            assert_eq!(all(&desk), want);
            // A file that the new one does not have is gone, and one beside it is not.
            fs::write(desk.join("bread/old"), "").unwrap();
            fs::create_dir_all(desk.join("oven")).unwrap();
            fs::write(desk.join("oven/a"), "mine").unwrap();
            place.write("bread", &new(), &mut || {}).unwrap();
            assert_eq!(all(&desk)[..2], want);
            assert_eq!(all(&desk)[2..], ["oven/a: mine"]);
        }
    }

    #[test]
    fn what_was_begun_goes_and_the_old_one_stays_if_it_cannot_be_written() {
        let (_dir, at) = repo();
        let desk = at.join("repo/docs/desk");
        command(&at).write("bread", &new(), &mut || {}).unwrap();
        let before = all(&desk);
        // The last name is longer than macOS takes.
        let long = format!("bread/{}", "x".repeat(300));
        let bad = files(&[("bread/README.md", "other"), (long.as_str(), "")]);
        assert!(command(&at).write("bread", &bad, &mut || {}).is_err());
        assert_eq!(all(&desk), before);
        let said = command(&at).keep(Export::Files(bad), "Tower").unwrap_err();
        let named = at.join("repo/docs/desk/bread");
        let begins = format!(
            "This ran on Tower, but its files cannot be written to `{}`: ",
            named.display()
        );
        assert!(said.starts_with(&begins), "{said}");
        assert!(said.ends_with(". What was there before is unchanged. Drafting Desk shows the session as exported although the files are not there. Export again, and that is settled."), "{said}");
    }

    #[test]
    fn what_a_killed_one_has_left_is_deleted_and_that_of_a_running_one_stays() {
        let (_dir, at) = repo();
        let desk = at.join("repo/docs/desk");
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap();
        let left = |id: u32| desk.join(format!(".bread.millryte-{id}-0"));
        let parent = std::os::unix::process::parent_id();
        // Not made by this app.
        let other = desk.join(format!(".bread.millryte-{gone}-x"));
        for folder in [&left(gone), &left(parent), &other] {
            fs::create_dir_all(folder.join("a")).unwrap();
        }
        command(&at).write("bread", &new(), &mut || {}).unwrap();
        assert!(!left(gone).exists());
        assert!(left(parent).exists() && other.exists());
    }

    /// The process stays the same, as with an agent's connection.
    #[test]
    fn what_cannot_be_deleted_is_said_and_holds_up_no_later_export() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, at) = repo();
        let desk = at.join("repo/docs/desk");
        let locked = |folder: &Path, mode| {
            fs::set_permissions(folder.join("mine"), fs::Permissions::from_mode(mode)).unwrap()
        };
        let place = tool(&at).unwrap();
        let keep = || place.keep(Export::Files(new()), "Tower").unwrap();
        assert_eq!(keep(), None);
        let mut said = vec![];
        for _ in 0..2 {
            fs::create_dir(desk.join("bread/mine")).unwrap();
            fs::write(desk.join("bread/mine/a"), "mine").unwrap();
            locked(&desk.join("bread"), 0o555);
            let text = keep().unwrap();
            let folder = PathBuf::from(text.split('`').nth(1).unwrap());
            assert_eq!(folder.parent(), Some(&*desk));
            assert!(all(&folder).contains(&"mine/a: mine".to_string()));
            assert!(text.ends_with("Look into it before you delete it."));
            assert_eq!(text.lines().count(), 1);
            said.push(folder);
            assert_eq!(
                all(&desk.join("bread")),
                ["README.md: new", "sheets/S-1.md: one"]
            );
            // Said once by this process.
            assert_eq!(keep(), None);
        }
        assert_ne!(said[0], said[1]);
        said.iter().for_each(|folder| locked(folder, 0o755));
    }

    #[test]
    fn a_tool_writes_only_into_a_repository_and_through_no_link() {
        let (_dir, at) = repo();
        let no = |named: &str, wants: &str| {
            let said = Place::of_a_tool(named, DESK, Some("bread")).unwrap_err();
            assert!(
                said.contains(wants) && said.ends_with(" Nothing was done."),
                "{said}"
            );
        };
        no("repo", "`repo` is not a full path.");
        no(at.join("none").to_str().unwrap(), "cannot find `");
        no(
            at.join("away").to_str().unwrap(),
            "is not the root of a git repository",
        );
        fs::write(at.join("file"), "").unwrap();
        no(
            at.join("file").to_str().unwrap(),
            "is not the root of a git repository",
        );
        // A link at each step of the way.
        let repo = at.join("repo");
        for link in ["docs", "docs/desk", "docs/desk/bread"] {
            let _ = fs::remove_file(repo.join("docs"));
            let _ = fs::remove_dir_all(repo.join("docs"));
            let link_at = repo.join(link);
            fs::create_dir_all(link_at.parent().unwrap()).unwrap();
            symlink(at.join("away"), &link_at).unwrap();
            let wants = format!(
                "/repo/{link}` is a link. A package is written only into the repository itself."
            );
            no(repo.to_str().unwrap(), &wants);
        }
        assert!(all(&at.join("away")).is_empty());
        // The folder of a worktree has a file there.
        fs::remove_dir_all(repo.join("docs")).unwrap();
        fs::remove_dir(repo.join(".git")).unwrap();
        fs::write(repo.join(".git"), "gitdir: x").unwrap();
        tool(&at).unwrap();
    }

    /// Between the first look and the exchange.
    #[test]
    fn a_link_that_is_planted_meanwhile_leads_nowhere() {
        type Does = fn(&Path);
        let cases: [(&str, Does); 5] = [
            ("docs", |at| {
                fs::rename(at.join("repo/docs"), at.join("was")).unwrap();
                symlink(at.join("away"), at.join("repo/docs")).unwrap();
            }),
            ("docs/desk", |at| {
                fs::rename(at.join("repo/docs/desk"), at.join("was")).unwrap();
                symlink(at.join("away/desk"), at.join("repo/docs/desk")).unwrap();
            }),
            ("the package", |at| {
                fs::rename(at.join("repo/docs/desk/bread"), at.join("was")).unwrap();
                symlink(at.join("away"), at.join("repo/docs/desk/bread")).unwrap();
            }),
            ("no repository any more", |at| {
                fs::remove_dir(at.join("repo/.git")).unwrap();
            }),
            ("the repository", |at| {
                fs::rename(at.join("repo"), at.join("was")).unwrap();
                symlink(at.join("away"), at.join("repo")).unwrap();
            }),
        ];
        for (what, does) in cases {
            let (_dir, at) = repo();
            let place = tool(&at).unwrap();
            let old = files(&[("bread/README.md", "old")]);
            place.write("bread", &old, &mut || {}).unwrap();
            let said = place.write("bread", &new(), &mut || does(&at));
            assert!(said.is_err(), "{what}");
            assert!(all(&at.join("away")).is_empty(), "{what}");
            let everything = all(&at);
            let has = |text: &str| everything.iter().filter(|f| f.ends_with(text)).count();
            assert_eq!(
                (has(": old"), has(": new"), has(": one")),
                (1, 0, 0),
                "{what}"
            );
        }
    }

    /// As Drafting Desk does it on one Mac.
    #[test]
    fn a_command_follows_links_and_replaces_nothing_but_a_folder() {
        let (_dir, at) = repo();
        let repo = at.join("repo");
        symlink(at.join("away"), repo.join("docs")).unwrap();
        command(&at).write("bread", &new(), &mut || {}).unwrap();
        let there = at.join("away/desk");
        assert_eq!(all(&there).len(), 2);
        // The link itself goes. What it leads to stays.
        fs::create_dir(at.join("other")).unwrap();
        fs::write(at.join("other/a"), "mine").unwrap();
        fs::remove_dir_all(there.join("bread")).unwrap();
        symlink(at.join("other"), there.join("bread")).unwrap();
        command(&at).write("bread", &new(), &mut || {}).unwrap();
        assert_eq!(all(&there).len(), 2);
        assert_eq!(all(&at.join("other")), ["a: mine"]);

        fs::remove_dir_all(there.join("bread")).unwrap();
        symlink(at.join("nowhere"), there.join("bread")).unwrap();
        assert!(command(&at).write("bread", &new(), &mut || {}).is_err());
        assert_eq!(all(&there), ["bread ->"]);
        fs::remove_file(there.join("bread")).unwrap();
        fs::write(there.join("bread"), "mine").unwrap();
        assert!(command(&at).write("bread", &new(), &mut || {}).is_err());
        assert_eq!(all(&there), ["bread: mine"]);
    }

    /// Between the last look and the exchange there is a moment in which another program can still be quicker.
    #[test]
    fn what_came_there_at_the_last_moment_gets_its_place_back() {
        let (_dir, at) = repo();
        let desk = at.join("repo/docs/desk");
        fs::create_dir_all(desk.join("new")).unwrap();
        fs::write(desk.join("new/a"), "new").unwrap();
        let place = tool(&at).unwrap();
        let open = place.desk().unwrap();
        fs::write(desk.join("bread"), "a note").unwrap();
        assert!(place.swap(&open, "bread", "new").is_err());
        assert_eq!(all(&desk), ["bread: a note", "new/a: new"]);
        fs::remove_file(desk.join("bread")).unwrap();
        symlink(at.join("away"), desk.join("bread")).unwrap();
        assert!(place.swap(&open, "bread", "new").is_err());
        assert_eq!(all(&desk), ["bread ->", "new/a: new"]);
    }

    #[test]
    fn a_disk_that_cannot_exchange_folders_says_to_move_the_old_one_and_never_to_delete_it() {
        for cannot in [libc::ENOTSUP, libc::EINVAL, libc::ENOSYS] {
            let says = why_no_swap(Error::from_raw_os_error(cannot)).to_string();
            assert!(says.contains("move the old one away first, or rename it"));
            assert!(!says.contains("delete") && !says.contains("remove"));
        }
        let full = why_no_swap(Error::from_raw_os_error(libc::ENOSPC));
        assert_eq!(full.raw_os_error(), Some(libc::ENOSPC));
    }

    #[test]
    fn names_that_lead_elsewhere_write_nothing() {
        let (_dir, at) = repo();
        for bad in ["../x", "bread/../../x", "/x/y", "x", "bread/.git/config"] {
            let export = Export::Files(files(&[("bread/a", ""), (bad, "")]));
            let said = command(&at).keep(export, "Tower").unwrap_err();
            let wants = "This ran on Tower, but what it wrote there is no export. What was there before is unchanged. ";
            assert!(said.starts_with(wants), "{said}");
        }
        assert_eq!(all(&at), Vec::<String>::new());
    }

    #[test]
    fn only_the_folder_that_was_named_is_written() {
        let (_dir, at) = repo();
        let desk = at.join("repo/docs/desk");
        fs::create_dir_all(desk.join("oven")).unwrap();
        fs::write(desk.join("oven/a"), "mine").unwrap();
        let repo = at.join("repo");
        let named = |name| Place::of_a_command(repo.to_str().unwrap(), DESK, name).unwrap();
        let oven = || Export::Files(files(&[("oven/a", "new")]));
        for place in [
            command(&at),
            tool(&at).unwrap(),
            named(None),
            named(Some("Oven")),
            named(Some("oven/")),
            named(Some("")),
        ] {
            let said = place.keep(oven(), "Tower").unwrap_err();
            assert!(
                said.contains("but what it wrote there is no export."),
                "{said}"
            );
            assert_eq!(all(&desk), ["oven/a: mine"]);
        }
        named(Some("oven")).keep(oven(), "Tower").unwrap();
        assert_eq!(all(&desk), ["oven/a: new"]);
    }

    #[test]
    fn each_text_says_what_to_do() {
        let (_dir, at) = repo();
        let named = at.join("repo");
        let project = named.to_str().unwrap();
        let project = Place::of_a_command(project, "docs/solution/*", Some("bread")).unwrap();
        let before = "What was there before is unchanged.";
        let shows = "Drafting Desk shows the session as exported although the files are not there.";
        let smaller =
            "At most 64 MB can be sent: export it on Tower itself, or with smaller pictures.";
        for (export, why, then) in [
            (
                Export::Gone,
                "the link broke before its files arrived",
                "Export again",
            ),
            (
                Export::Nothing,
                "what it wrote there is no export",
                "Export again",
            ),
            (
                Export::TooLarge(70_000_000),
                "its files are too large to send: 70000000 bytes",
                smaller,
            ),
        ] {
            let again = then != smaller;
            let copy = match &export {
                Export::TooLarge(n) => Export::TooLarge(*n),
                Export::Gone => Export::Gone,
                _ => Export::Nothing,
            };
            let end = if again { ", and that is settled." } else { "" };
            let want = format!("This ran on Tower, but {why}. {before} {shows} {then}{end}");
            assert_eq!(command(&at).keep(export, "Tower"), Err(want));
            let end = if again { "." } else { "" };
            let want = format!("This ran on Tower, but {why}. {before} {then}{end}");
            assert_eq!(project.keep(copy, "Tower"), Err(want));
        }
    }
}
