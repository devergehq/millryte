//! The folder of a call from another Mac: part 6. What came with the call is in it, and its tool works there.
//!
//! It is in `~/.millryte/calls`, with random letters for a name, and is deleted when its [`Folder`] is dropped, which is when the tool has
//! ended and its answer has been sent, or could not be. What an app that was killed has left there is deleted by the next one: [`Folders::tidy`]. **Only names that this file could have
//! made are ever deleted, and only there.**

use super::calls::steady;
use super::check::{Code, Incoming, Refused, Sent, FILES};
use crate::update::release::sha256_of;
use crate::update::store::{self, Problem};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{Error, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// Bytes of files that calls of one Mac may have here at once.
const HELD: u64 = 512 << 20;
/// And the folders that these files are in.
const FOLDERS: usize = 10_000;

#[derive(Debug, Default)]
struct All {
    /// The names of the folders whose calls are here.
    used: BTreeSet<String>,
    /// Bytes of files, and the folders that they are in, by their Mac.
    held: BTreeMap<String, (u64, usize)>,
    /// Bytes that all calls of all Macs may still write. They are not on the disk yet, and it has to have room for them.
    to_come: u64,
}

#[derive(Debug)]
pub struct Folders {
    at: PathBuf,
    all: Arc<Mutex<All>>,
    held: u64,
    /// Whether the disk has room for half as many bytes as this, and what has to stay free: [`store::room`].
    room: fn(&Path, u64) -> Result<(), Problem>,
}

/// Whether the disk has room for so many bytes, and 100 MB more.
fn has_room(folders: &Folders, bytes: u64) -> Result<(), Refused> {
    match (folders.room)(&folders.at, bytes.div_ceil(2)) {
        Err(Problem::NoSpace { .. }) => Err(full()),
        _ => Ok(()),
    }
}

/// Deleted when it is dropped.
#[derive(Debug)]
pub struct Folder {
    at: PathBuf,
    name: String,
    /// The SHA-256 of each file.
    sums: Vec<String>,
    mac: String,
    holds: (u64, usize),
    /// Of [`All::to_come`], what is still this one's.
    to_come: u64,
    all: Arc<Mutex<All>>,
}

fn unavailable(why: impl std::fmt::Display) -> Refused {
    Refused::new(Code::Unavailable, why)
}

fn full() -> Refused {
    unavailable("The disk there is too full to take files")
}

/// The time ran out, for all of it or for one read, or the other Mac has ended first.
fn not_there(until: i64, stood_still: bool) -> Refused {
    if stood_still || steady() >= until {
        let why = "The files took too long to arrive, so the command was not started";
        return Refused::new(Code::Updating, why);
    }
    unavailable("The files did not all arrive")
}

fn cannot_write(e: Error) -> Refused {
    match e.kind() {
        ErrorKind::StorageFull => full(),
        // Everything here is new. So it was another file of this call, by macOS's own rule for names.
        ErrorKind::AlreadyExists | ErrorKind::NotADirectory | ErrorKind::IsADirectory => {
            let why = "Two files of this call have the same name for macOS";
            Refused::new(Code::File, why)
        }
        _ => unavailable(format!("The files cannot be written there: {e}")),
    }
}

fn new_name() -> String {
    let mut b = [0u8; 16];
    unsafe { libc::arc4random_buf(b.as_mut_ptr().cast(), b.len()) };
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn is_name(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn make(at: &Path) -> std::io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(at)
}

impl Folders {
    pub fn new(home: &Path) -> Folders {
        Folders {
            at: home.join("calls"),
            all: Arc::default(),
            held: HELD,
            room: store::room,
        }
    }

    /// Where the folder of this name is, or was, as the tool saw it.
    pub fn path(&self, name: &str) -> PathBuf {
        let at = self.at.canonicalize();
        at.unwrap_or_else(|_| self.at.clone()).join(name)
    }

    /// A folder for a call, with its files, which are read from the stream. **Room is taken before anything is read**, and after an error
    /// nothing is left. `until` is when they have to be there, by [`steady`]. How long one read may take is up to the stream.
    pub fn bring(
        &self,
        mac: &str,
        all: &Incoming,
        from: &mut dyn Read,
        until: i64,
    ) -> Result<Folder, Refused> {
        store::folder(&self.at).map_err(cannot_write)?;
        let mut folder = self.take(mac, all)?;
        folder.at = self.path(&folder.name);
        let new = DirBuilder::new().mode(0o700).create(&folder.at);
        new.map_err(cannot_write)?;
        for name in &all.folders {
            make(&folder.at.join(name)).map_err(cannot_write)?;
        }
        for (at, file) in &all.files {
            // Something else than a call can have filled it meanwhile.
            has_room(self, file.size)?;
            let sum = write(&folder.at.join(at), file, from, until, |n| {
                let n = n.min(folder.to_come);
                folder.to_come -= n;
                folder.all.lock().unwrap().to_come -= n;
            })?;
            folder.sums.push(sum);
        }
        Ok(folder)
    }

    /// The name, and the room for its files. Nothing of it is on the disk yet, so **what others were promised counts, too, and all of this is
    /// one step.**
    fn take(&self, mac: &str, files: &Incoming) -> Result<Folder, Refused> {
        // What an export may write is taken before its tool starts: that notes the export, and it must not fail for room after that.
        let out = if files.out.is_some() { FILES.0 } else { 0 };
        let bytes = files.files.iter().map(|(_, f)| f.size).sum::<u64>() + out;
        let folders = files.many_folders();
        let mut all = self.all.lock().unwrap();
        let held = all.held.get(mac).copied().unwrap_or_default();
        let held = (held.0 + bytes, held.1 + folders);
        if bytes > 0 && held.0 > self.held || folders > 0 && held.1 > FOLDERS {
            let why =
                "Files of other calls of this Mac take all the room there. Try again in a minute";
            return Err(unavailable(why));
        }
        if bytes > 0 || !files.files.is_empty() {
            has_room(self, all.to_come + bytes)?;
        }
        let name = new_name();
        // Before it is there, or `tidy` could take it for one that was left.
        all.used.insert(name.clone());
        all.held.insert(mac.into(), held);
        all.to_come += bytes;
        Ok(Folder {
            at: self.at.join(&name),
            name,
            sums: vec![],
            mac: mac.into(),
            holds: (bytes, folders),
            to_come: bytes,
            all: self.all.clone(),
        })
    }

    /// Deletes what an app before this one has left, but for those to `keep`: their tools still run.
    pub fn tidy(&self, keep: &BTreeSet<String>) {
        for entry in std::fs::read_dir(&self.at).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let used = || self.all.lock().unwrap().used.contains(&name);
            if is_name(&name) && !keep.contains(&name) && !used() {
                // Tried again in a minute.
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

impl Folder {
    pub fn at(&self) -> &Path {
        &self.at
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn sums(&self) -> &[String] {
        &self.sums
    }

    /// One that is not there, for tests that run nothing.
    #[cfg(test)]
    pub fn none() -> Folder {
        let folders = Folders::new(Path::new("/nowhere"));
        folders.take("", &Incoming::default()).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        match std::fs::remove_dir_all(&self.at) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                crate::tell!("millryte: The folder of a call cannot be deleted yet: {e}");
            }
            _ => {}
        }
        let mut all = self.all.lock().unwrap();
        all.used.remove(&self.name);
        all.to_come -= self.to_come;
        if let Some(held) = all.held.get_mut(&self.mac) {
            *held = (held.0 - self.holds.0, held.1 - self.holds.1);
            if *held == (0, 0) {
                all.held.remove(&self.mac);
            }
        }
    }
}

/// What is read from it goes to the disk, too.
struct Copies<'a, R, F> {
    from: std::io::Take<R>,
    to: &'a File,
    /// Hears how many bytes have been written.
    wrote: F,
    until: i64,
    /// Why it stopped.
    wrong: Option<Refused>,
}

impl<R: Read, F: FnMut(u64)> Read for Copies<'_, R, F> {
    fn read(&mut self, some: &mut [u8]) -> std::io::Result<usize> {
        let n = match self.from.read(some) {
            Ok(n) if steady() < self.until => n,
            Err(e) if e.kind() == ErrorKind::Interrupted && steady() < self.until => return Err(e),
            other => {
                let still =
                    |e: Error| matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut);
                self.wrong = Some(not_there(self.until, other.is_err_and(still)));
                return Err(ErrorKind::Other.into());
            }
        };
        self.to.write_all(&some[..n]).map_err(|e| {
            self.wrong = Some(cannot_write(e));
            Error::from(ErrorKind::Other)
        })?;
        (self.wrote)(n as u64);
        Ok(n)
    }
}

/// Gives its SHA-256.
fn write(
    at: &Path,
    file: &Sent,
    from: &mut dyn Read,
    until: i64,
    wrote: impl FnMut(u64),
) -> Result<String, Refused> {
    if let Some(folder) = at.parent() {
        make(folder).map_err(cannot_write)?;
    }
    let to = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(at)
        .map_err(cannot_write)?;
    let mut copies = Copies {
        from: from.take(file.size),
        to: &to,
        wrote,
        until,
        wrong: None,
    };
    let sum = sha256_of(&mut copies);
    if let Some(why) = copies.wrong {
        return Err(why);
    }
    if copies.from.limit() > 0 {
        return Err(not_there(until, false));
    }
    // `drafting-desk linear refresh` takes it for the time at which the file was fetched.
    let away = Duration::from_secs(file.modified.unsigned_abs());
    let time = if file.modified < 0 {
        SystemTime::UNIX_EPOCH.checked_sub(away)
    } else {
        SystemTime::UNIX_EPOCH.checked_add(away)
    };
    let time = time.ok_or_else(|| cannot_write(ErrorKind::InvalidInput.into()))?;
    to.set_modified(time).map_err(cannot_write)?;
    sum.map_err(cannot_write)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    const LONG: i64 = 20_000;

    fn files(all: &[(&str, u64)]) -> Incoming {
        let file = |(at, size): &(&str, u64)| {
            let name = at.split_once('/').unwrap().1.to_string();
            let modified = 1_700_000_000;
            (
                at.to_string(),
                Sent {
                    name,
                    size: *size,
                    modified,
                },
            )
        };
        let mut some = Incoming::default();
        some.files = all.iter().map(file).collect();
        some
    }

    fn there(f: &Folders) -> usize {
        std::fs::read_dir(&f.at).map_or(0, |d| d.count())
    }

    #[test]
    fn files_are_there_with_their_names_and_times_and_then_gone() {
        let home = tempfile::tempdir().unwrap();
        let f = Folders::new(home.path());
        let mut all = files(&[("1/a.json", 3), ("2/shots/a.png", 2), ("2/empty", 0)]);
        all.folders = vec!["2".into(), "5".into()];
        let folder = f
            .bring("m", &all, &mut &b"abcde and more"[..], steady() + LONG)
            .unwrap();
        let at = folder.at().to_owned();
        assert_eq!(at, at.canonicalize().unwrap());
        assert_eq!(std::fs::read(at.join("1/a.json")).unwrap(), b"abc");
        assert_eq!(std::fs::read(at.join("2/shots/a.png")).unwrap(), b"de");
        assert_eq!(std::fs::read(at.join("2/empty")).unwrap(), b"");
        assert!(at.join("5").is_dir());
        assert_eq!(folder.sums()[0], sha256_of(&b"abc"[..]).unwrap());
        let of = |p: &str| std::fs::metadata(at.join(p)).unwrap();
        assert_eq!(of("1/a.json").mtime(), 1_700_000_000);
        for (p, mode) in [
            ("..", 0o700),
            ("", 0o700),
            ("2/shots", 0o700),
            ("1/a.json", 0o600),
        ] {
            assert_eq!(of(p).mode() & 0o777, mode, "{p}");
        }
        drop(folder);
        assert_eq!(there(&f), 0);
    }

    #[test]
    fn whatever_goes_wrong_leaves_nothing() {
        let home = tempfile::tempdir().unwrap();
        let f = Folders::new(home.path());
        let full = "é".repeat(300);
        for (all, code, says) in [
            (
                files(&[("0/a", 3), ("1/b", 9)]),
                Code::Unavailable,
                "did not all arrive",
            ),
            (files(&[("0/a", 1), ("0/A", 1)]), Code::File, "same name"),
            // One is written with an accent of its own.
            (
                files(&[("0/\u{e9}", 1), ("0/e\u{301}", 1)]),
                Code::File,
                "same name",
            ),
            (files(&[("0/a", 1), ("0/a/b", 1)]), Code::File, "same name"),
            (files(&[("0/a/b", 1), ("0/a", 1)]), Code::File, "same name"),
            (
                files(&[(&format!("0/{full}"), 1)]),
                Code::Unavailable,
                "cannot be written there",
            ),
        ] {
            let no = f
                .bring("m", &all, &mut &b"abcde"[..], steady() + LONG)
                .unwrap_err();
            assert_eq!(no.code, code, "{no:?}");
            assert!(no.text.contains(says), "{no:?}");
            assert_eq!(there(&f), 0);
        }
        let late = f.bring("m", &files(&[("0/a", 1)]), &mut &b"a"[..], steady());
        let late = late.unwrap_err();
        assert_eq!(late.code, Code::Updating);
        assert!(late.text.contains("took too long to arrive"), "{late:?}");
        // One that stands still.
        struct Still;
        impl Read for Still {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(ErrorKind::WouldBlock.into())
            }
        }
        let still = f.bring("m", &files(&[("0/a", 1)]), &mut Still, steady() + LONG);
        let still = still.unwrap_err();
        assert_eq!(still, late);
        assert_eq!(there(&f), 0);
        assert!(f.all.lock().unwrap().held.is_empty());
    }

    /// Whoever would read the stream first would have filled the disk by then.
    #[test]
    fn room_is_taken_before_anything_is_read_and_given_back() {
        struct Never;
        impl Read for Never {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                panic!("it was read")
            }
        }
        let home = tempfile::tempdir().unwrap();
        let mut f = Folders::new(home.path());
        assert_eq!(f.held, 512 << 20);
        f.held = 5;
        let bring = |mac, n| {
            f.bring(
                mac,
                &files(&[("0/a", n)]),
                &mut &b"abcde"[..],
                steady() + LONG,
            )
        };
        let first = bring("m", 3).unwrap();
        let no = f
            .bring("m", &files(&[("0/a", 3)]), &mut Never, steady() + LONG)
            .unwrap_err();
        assert!(no.text.contains("take all the room there"), "{no:?}");
        // It is for each Mac, and a call without files needs none.
        drop(bring("other", 5).unwrap());
        drop(
            f.bring("m", &files(&[]), &mut Never, steady() + LONG)
                .unwrap(),
        );
        drop(bring("m", 2).unwrap());
        drop(first);
        drop(bring("m", 5).unwrap());
        // More than any disk has free.
        f.held = u64::MAX;
        let no = f
            .bring(
                "m",
                &files(&[("0/a", 1 << 60)]),
                &mut Never,
                steady() + LONG,
            )
            .unwrap_err();
        assert!(no.text.contains("too full"), "{no:?}");
        assert_eq!(there(&f), 0);
    }

    /// Before its tool starts, and so before Drafting Desk notes the export.
    #[test]
    fn the_ninth_export_of_a_mac_is_refused_and_one_that_ended_makes_room() {
        let home = tempfile::tempdir().unwrap();
        let mut f = Folders::new(home.path());
        f.room = |_, _| Ok(());
        let mut export = files(&[]);
        export.out = Some(("0".into(), "docs/desk/*".into()));
        let bring = |mac| f.bring(mac, &export, &mut std::io::empty(), steady() + LONG);
        let mut all: Vec<_> = (0..8).map(|_| bring("m").unwrap()).collect();
        assert_eq!(f.all.lock().unwrap().to_come, 512 << 20);
        let no = bring("m").unwrap_err();
        assert!(no.text.contains("take all the room there"), "{no:?}");
        drop(bring("other").unwrap());
        all.pop();
        all.push(bring("m").unwrap());
        drop(all);
        let left = f.all.lock().unwrap();
        assert!(left.to_come == 0 && left.held.is_empty());
        drop(left);
        // And not if the disk could not take it.
        f.room = |_, half| match half {
            n if n < 32 << 20 => Ok(()),
            _ => Err(Problem::NoSpace { need: 0, free: 0 }),
        };
        let no = f.bring("m", &export, &mut std::io::empty(), steady() + LONG);
        assert!(no.unwrap_err().text.contains("too full"));
    }

    /// Whatever comes together, also from two Macs, what has to stay free on the disk stays free.
    #[test]
    fn room_on_the_disk_that_was_promised_to_another_call_is_not_given_again() {
        /// Gives what it has, and waits before the last byte until it may go on.
        struct Waits<'a>(&'a [u8], &'a std::sync::Barrier);
        impl Read for Waits<'_> {
            fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
                if self.0.len() == 1 {
                    self.1.wait();
                    self.1.wait();
                }
                let n = self.0.len().saturating_sub(1).max(1).min(self.0.len());
                to[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let home = tempfile::tempdir().unwrap();
        let mut f = Folders::new(home.path());
        // This disk has room for 16 bytes, however much is written.
        f.room = |_, half| match half {
            0..=8 => Ok(()),
            _ => Err(Problem::NoSpace { need: 0, free: 0 }),
        };
        let bring = |mac, n: u64, from: &mut dyn Read| {
            f.bring(mac, &files(&[("0/a", n)]), from, steady() + LONG)
        };
        let ten = b"abcdefghij and more";
        let wait = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            let first = s.spawn(|| bring("m", 10, &mut Waits(&ten[..10], &wait)));
            // Nine of ten are written, so one is still to come.
            wait.wait();
            let to_come = f.all.lock().unwrap().to_come;
            let too_many = bring("other", 16, &mut &ten[..]).map(drop);
            let fits = bring("other", 10, &mut &ten[..]).map(drop);
            // Looked at only once the first can end, or a test that fails would hang.
            wait.wait();
            drop(first.join().unwrap().unwrap());
            assert_eq!(to_come, 1);
            assert!(too_many.unwrap_err().text.contains("too full"));
            fits.unwrap();
        });
        // Before a byte of it has arrived, all of it counts.
        let all = files(&[("0/a", 10)]);
        let promised = f.take("m", &all).unwrap();
        assert!(bring("other", 10, &mut &ten[..]).is_err());
        drop(promised);
        drop(bring("other", 10, &mut &ten[..]).unwrap());
        // One that ends early gives the rest back.
        let no = bring("m", 16, &mut &ten[..10]).unwrap_err();
        assert!(no.text.contains("did not all arrive"), "{no:?}");
        assert_eq!(f.all.lock().unwrap().to_come, 0);
    }

    #[test]
    fn a_disk_that_something_else_fills_meanwhile_ends_the_call() {
        /// Something else fills the disk while this is read.
        struct Fills<'a>(&'a Path);
        impl Read for Fills<'_> {
            fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
                std::fs::write(self.0, "")?;
                to.fill(b'x');
                Ok(to.len())
            }
        }
        let home = tempfile::tempdir().unwrap();
        let mut f = Folders::new(home.path());
        f.room = |at, _| match at.with_file_name("full").exists() {
            false => Ok(()),
            true => Err(Problem::NoSpace { need: 0, free: 0 }),
        };
        let full = f.at.with_file_name("full");
        let all = files(&[("0/a", 3), ("0/b", 3)]);
        let no = f.bring("m", &all, &mut Fills(&full), steady() + LONG);
        assert!(no.unwrap_err().text.contains("too full"));
        assert_eq!(there(&f), 0);
    }

    #[test]
    fn the_folders_of_a_mac_are_counted_together() {
        let home = tempfile::tempdir().unwrap();
        let f = Folders::new(home.path());
        let names: Vec<String> = (0..FOLDERS / 2).map(|n| format!("0/{n}/a")).collect();
        let all: Vec<_> = names.iter().map(|n| (n.as_str(), 0)).collect();
        let all = files(&all);
        assert_eq!(all.many_folders(), FOLDERS / 2 + 1);
        // Taken only, and none is made here.
        let first = f.take("m", &all).unwrap();
        let no = f.take("m", &all).unwrap_err();
        assert!(no.text.contains("take all the room there"), "{no:?}");
        drop(f.take("other", &all).unwrap());
        drop(f.take("m", &Incoming::default()).unwrap());
        drop(first);
        drop(f.take("m", &all).unwrap());
    }

    #[test]
    fn only_what_was_left_by_an_app_before_is_tidied_up() {
        let home = tempfile::tempdir().unwrap();
        let f = Folders::new(home.path());
        let mine = f
            .bring("m", &files(&[("0/a", 1)]), &mut &b"a"[..], steady() + LONG)
            .unwrap();
        let (left, runs) = ("a".repeat(32), "b".repeat(32));
        let elsewhere = home.path().join("elsewhere");
        for d in [&left, &runs, "the user's own"] {
            make(&f.at.join(d)).unwrap();
        }
        make(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("kept"), "").unwrap();
        // It is deleted, and not what it points to.
        std::os::unix::fs::symlink(&elsewhere, f.at.join(&left).join("link")).unwrap();
        f.tidy(&[runs.clone()].into());
        assert!(!f.at.join(&left).exists());
        assert!(f.at.join(&runs).exists() && f.at.join("the user's own").exists());
        assert!(mine.at().join("0/a").exists() && elsewhere.join("kept").exists());
        f.tidy(&BTreeSet::new());
        assert!(!f.at.join(&runs).exists() && mine.at().exists());
    }
}
