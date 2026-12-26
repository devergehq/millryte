//! Whether the app is somewhere that it can stay.
//!
//! macOS may run an app that was downloaded and not moved from a temporary, read-only path. What the app writes down
//! there (its start at login, its place for the commands) points nowhere later, and an update cannot replace it. The
//! same goes for a disk image. So the app has to be in Applications, and does nothing anywhere else.

use std::ffi::CString;
use std::io::{Error, ErrorKind, Result};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What is said to the user.
pub const MOVE_IT: &str = "Millryte needs to be in your Applications folder.";
pub const IS_THERE: &str = "Millryte is already in your Applications folder.";
/// Why a move failed, for an account that is not an administrator's.
pub const NOT_ALLOWED: &str = "your account may not change the Applications folder";

const NAME: &str = "Millryte.app";
/// A copy that is not finished. The number of the process that makes it follows, and then `.app`.
const UNFINISHED: &str = ".Millryte-moving-";

/// `real`: the user's own app. A test copy may be in any folder that can be written to.
pub fn can_stay(bundle: &Path, real: bool) -> Result<bool> {
    let ok = !read_only(bundle)? && !is_temporary(bundle);
    Ok(ok && (!real || is_in(bundle, &applications())))
}

/// What has the app's name in the Applications folders.
#[derive(Debug, Clone, PartialEq)]
pub enum There {
    Nothing,
    /// One that is signed by us and whole, of whatever version.
    Installed(PathBuf),
    /// Anything else, in the way of a move.
    Other(PathBuf),
}

#[derive(Debug, PartialEq)]
pub enum Moved {
    To(PathBuf),
    /// Something was there first. Nothing was changed.
    Not(There),
    /// Why it did not work. Nothing is left of it.
    Failed(String),
    /// The copy is not as we signed it. Nothing is left of it either.
    Damaged,
}

#[derive(Debug, PartialEq)]
pub enum Opened {
    Yes,
    /// There is no good one any more. Nothing was started.
    Gone,
    /// macOS would run it from a temporary path, and it would only ask the same again. Nothing was started.
    Marked,
    /// macOS did not start it.
    Failed,
}

/// The one for everybody, where a move goes to, and the user's own.
pub fn applications() -> Vec<PathBuf> {
    vec![
        "/Applications".into(),
        crate::env::home().join("Applications"),
    ]
}

/// `ours` says whether a bundle is signed by us and whole.
pub fn there(folders: &[PathBuf], ours: impl Fn(&Path) -> bool) -> There {
    let mut all = folders.iter().map(|f| f.join(NAME));
    // One that `can_stay` would send here again is no way out: a link to one elsewhere, or a disk that is read-only.
    let stays =
        |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_dir()) && read_only(p).is_ok_and(|r| !r);
    if let Some(p) = all.clone().find(|p| stays(p) && ours(p)) {
        return There::Installed(p);
    }
    // Also a link that leads nowhere. In the user's own folder it is in nobody's way.
    match all.next().filter(|p| p.symlink_metadata().is_ok()) {
        Some(p) => There::Other(p),
        None => There::Nothing,
    }
}

/// Puts a copy of this bundle in the first folder, and never in the place of anything. The one that was opened stays
/// where it is: macOS may not even say where that is.
pub fn move_in(bundle: &Path, folders: &[PathBuf], ours: impl Fn(&Path) -> bool) -> Moved {
    match there(folders, &ours) {
        There::Nothing => {}
        other => return Moved::Not(other),
    }
    let Some(folder) = folders.first() else {
        return Moved::Failed("there is no Applications folder".into());
    };
    clean_up(folder);
    let copy = folder.join(format!("{UNFINISHED}{}.app", std::process::id()));
    let mut damaged = false;
    let done = copy_to(bundle, &copy).and_then(|()| {
        // Looked at after it was copied, so that this is what will run.
        damaged = !ours(&copy);
        if damaged {
            return Err(Error::other("damaged"));
        }
        let to = folder.join(NAME);
        rename_to_new(&copy, &to).map(|()| to)
    });
    if done.is_err() {
        let _ = std::fs::remove_dir_all(&copy);
    }
    match done {
        Ok(to) => Moved::To(to),
        Err(_) if damaged => Moved::Damaged,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Moved::Not(there(folders, ours)),
        // Not for EPERM: then it is macOS that does not allow it, whatever the account may do.
        Err(e) if e.raw_os_error() == Some(libc::EACCES) => Moved::Failed(NOT_ALLOWED.into()),
        // Without "(os error 28)".
        Err(e) => {
            let why = e.to_string();
            Moved::Failed(why.split(" (os error").next().unwrap_or(&why).into())
        }
    }
}

/// Starts the installed one, if it is good now: the question about it can have been open for hours.
pub fn open_installed(
    folders: &[PathBuf],
    ours: impl Fn(&Path) -> bool,
    start: impl Fn(&Path) -> bool,
) -> Opened {
    match there(folders, ours) {
        There::Installed(p) if !runs_here(&p) => Opened::Marked,
        There::Installed(p) if start(&p) => Opened::Yes,
        There::Installed(_) => Opened::Failed,
        _ => Opened::Gone,
    }
}

/// What is left of a move that was cut off.
fn clean_up(folder: &Path) {
    for f in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = f.file_name();
        let pid = name.to_str().and_then(|n| {
            let pid = n.strip_prefix(UNFINISHED)?.strip_suffix(".app")?;
            pid.parse::<i32>().ok().filter(|p| *p > 0)
        });
        // Another account's program may not be asked, but it runs.
        let gone = |p| {
            let r = unsafe { libc::kill(p, 0) };
            r != 0 && Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        };
        if pid.is_some_and(gone) {
            let _ = std::fs::remove_dir_all(f.path());
        }
    }
}

fn copy_to(bundle: &Path, to: &Path) -> Result<()> {
    // For its error, which is clearer than that of `ditto`.
    std::fs::create_dir(to)?;
    let (Some(from), Some(into)) = (bundle.to_str(), to.to_str()) else {
        return Err(Error::other("its path cannot be read"));
    };
    // Without the mark of a download. The user has said yes to macOS already, and with the mark macOS could go on
    // running it from a temporary path. The mark is an attribute, and `--noqtn` alone leaves it there. The signature is
    // checked afterwards, so nothing that matters can be lost with the others.
    let args = ["--noextattr", "--noqtn", from, into];
    crate::spawn::output(Path::new("/usr/bin/ditto"), &args, Duration::from_secs(120))
        .ok_or_else(|| Error::other("it could not be copied"))?;
    // `ditto` leaves a folder that is there as it is, and other accounts have to be able to open the app. What cannot be
    // written to could not be removed either, if the move fails.
    let mode = std::fs::metadata(bundle)?.permissions().mode();
    std::fs::set_permissions(to, PermissionsExt::from_mode(mode | 0o700))
}

const MARK: &std::ffi::CStr = c"com.apple.quarantine";

/// See to it that macOS runs this app from where it is. With the mark of a download it uses a temporary path, unless the
/// app was moved in Finder: also when `mv` has put it in Applications. False if the mark cannot be taken off.
fn runs_here(app: &Path) -> bool {
    if runs_elsewhere(app) {
        take_off(app);
    }
    !runs_elsewhere(app)
}

fn runs_elsewhere(app: &Path) -> bool {
    // After a move in Finder. Measured with `SecTranslocateURLShouldRunTranslocated` (macOS 26).
    const MOVED: u32 = 0x0100;
    mark(app).is_some_and(|m| {
        let flags = m.split(';').next().unwrap_or_default();
        u32::from_str_radix(flags, 16).map_or(true, |f| f & MOVED == 0)
    })
}

fn mark(at: &Path) -> Option<String> {
    let path = CString::new(at.as_os_str().as_bytes()).ok()?;
    let mut b = [0u8; 1024];
    let (to, room) = (b.as_mut_ptr().cast(), b.len());
    let n = unsafe {
        libc::getxattr(
            path.as_ptr(),
            MARK.as_ptr(),
            to,
            room,
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    (n >= 0).then(|| String::from_utf8_lossy(&b[..n as usize]).into_owned())
}

/// Best effort, with all that is inside. The app itself comes last: while it has the mark, this is not done.
pub(crate) fn take_off(at: &Path) {
    if at.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        for f in std::fs::read_dir(at).into_iter().flatten().flatten() {
            take_off(&f.path());
        }
    }
    if let Ok(path) = CString::new(at.as_os_str().as_bytes()) {
        unsafe { libc::removexattr(path.as_ptr(), MARK.as_ptr(), libc::XATTR_NOFOLLOW) };
    }
}

/// Fails with `AlreadyExists` when anything has that name.
fn rename_to_new(from: &Path, to: &Path) -> Result<()> {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes());
    let (from, to) = (c(from)?, c(to)?);
    match unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } {
        0 => Ok(()),
        _ => Err(Error::last_os_error()),
    }
}

/// `bundle` has no links in it: see `Config::bundle`.
fn is_in(bundle: &Path, folders: &[PathBuf]) -> bool {
    folders.iter().any(|a| {
        let a = a.canonicalize().unwrap_or(a.clone());
        bundle != a && bundle.starts_with(a)
    })
}

/// Where macOS puts such an app. It is read-only too, as far as we know, and that is what counts most.
fn is_temporary(bundle: &Path) -> bool {
    bundle.iter().any(|p| p == "AppTranslocation")
}

/// Whether nothing at all can be written on the disk that this is on.
fn read_only(at: &Path) -> Result<bool> {
    let path = CString::new(at.as_os_str().as_bytes())?;
    let mut disk: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(path.as_ptr(), &mut disk) } != 0 {
        return Err(Error::last_os_error());
    }
    Ok(disk.f_flags & libc::MNT_RDONLY as u32 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn the_real_app_has_to_be_in_applications() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().canonicalize().unwrap();
        let own = home.join("Applications");
        std::fs::create_dir(&own).unwrap();
        let folders = ["/Applications".into(), own.clone()];
        let is = |p: PathBuf| is_in(&p, &folders);
        assert!(is("/Applications/Millryte.app".into()));
        assert!(is("/Applications/Tools/Millryte.app".into()));
        assert!(is(own.join("Millryte.app")));
        assert!(!is(home.join("Downloads/Millryte.app")));
        for other in [
            "/Applications",
            "/Applications2/Millryte.app",
            "/Volumes/Millryte/Millryte.app",
            "/Volumes/Millryte/Applications/Millryte.app",
            "/private/var/folders/a/b/T/AppTranslocation/C-D/d/Millryte.app",
        ] {
            assert!(!is(other.into()), "{other}");
        }
    }

    #[test]
    fn a_test_copy_may_be_anywhere_that_can_be_written_to() {
        let d = tempfile::tempdir().unwrap();
        assert!(can_stay(d.path(), false).unwrap());
        assert!(!can_stay(d.path(), true).unwrap(), "the real one may not");
        // The disk that macOS itself is on.
        assert!(!can_stay(Path::new("/System/Library"), false).unwrap());
        let temporary = d.path().join("AppTranslocation/C-D/d/Millryte.app");
        std::fs::create_dir_all(&temporary).unwrap();
        assert!(!can_stay(&temporary, false).unwrap());
        assert!(can_stay(&d.path().join("gone"), false).is_err());
    }

    /// `cargo test --lib place -- --ignored`. The disk image is its own, and Finder does not show it.
    #[test]
    #[ignore = "makes a disk image and mounts it for a moment"]
    fn a_disk_image_is_no_place_to_stay() {
        struct Mounted(PathBuf);
        impl Drop for Mounted {
            fn drop(&mut self) {
                let mut c = Command::new("/usr/bin/hdiutil");
                c.args(["detach", "-quiet"]).arg(&self.0);
                // Something may still be looking through the new disk.
                let gone = (0..20).any(|_| {
                    std::thread::sleep(Duration::from_millis(500));
                    c.status().is_ok_and(|s| s.success())
                });
                if !gone {
                    eprintln!("still mounted: {}", self.0.display());
                }
            }
        }
        // About one in six of these images can be written to, whatever its format says (macOS 26).
        let refused = (0..8).any(|_| {
            let d = tempfile::tempdir().unwrap();
            let at = |p: &str| d.path().join(p);
            std::fs::create_dir_all(at("in/Millryte.app")).unwrap();
            std::fs::create_dir(at("disk")).unwrap();
            // In two steps: `hdiutil` mounts nothing in a folder on an external drive. The volume is on the last line.
            let make = "hdiutil create -quiet -srcfolder in -fs HFS+ -format UDZO a.dmg \
                && hdiutil attach -nomount a.dmg | awk 'END { print $1 }'";
            let mut c = Command::new("/bin/bash");
            let o = c.args(["-c", make]).current_dir(d.path()).output().unwrap();
            let device = String::from_utf8(o.stdout).unwrap();
            assert!(device.starts_with("/dev/"), "{:?}", o.stderr);
            let _attached = Mounted(device.trim().into());
            let disk = at("disk");
            let mount = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/mount-disk.sh");
            let mut c = Command::new(mount);
            c.args(["hfs", device.trim()]).arg(&disk).arg("rdonly");
            assert!(c.status().unwrap().success());
            let can_stay = can_stay(&disk.join("Millryte.app"), false).unwrap();
            let can_write = std::fs::write(disk.join("x"), "").is_ok();
            assert_eq!(can_stay, can_write);
            // As in an Applications folder on such a disk: opening it would only ask again.
            let installed = matches!(
                there(std::slice::from_ref(&disk), |_| true),
                There::Installed(_)
            );
            assert_eq!(installed, can_write);
            !can_stay
        });
        assert!(refused, "none of the images was read-only");
    }

    /// Two Applications folders and a download. Whether a bundle is ours is what its file `signed` says.
    struct Mac(tempfile::TempDir, Vec<PathBuf>);

    fn ours(p: &Path) -> bool {
        std::fs::read(p.join("signed")).is_ok_and(|s| s == b"yes")
    }

    impl Mac {
        fn new() -> Mac {
            let d = tempfile::tempdir().unwrap();
            let folders = ["all", "own"].map(|f| d.path().join(f)).to_vec();
            let m = Mac(d, folders);
            m.1.iter().for_each(|f| std::fs::create_dir(f).unwrap());
            m.put("Downloads/Millryte.app", "yes");
            m
        }

        fn put(&self, at: &str, signed: &str) -> PathBuf {
            let p = self.0.path().join(at);
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join("signed"), signed).unwrap();
            p
        }

        fn go(&self) -> Moved {
            move_in(&self.0.path().join("Downloads/Millryte.app"), &self.1, ours)
        }

        fn names(&self, folder: &str) -> Vec<String> {
            let all = std::fs::read_dir(self.0.path().join(folder)).unwrap();
            let name = |f: Result<std::fs::DirEntry>| f.unwrap().file_name().into_string().unwrap();
            all.map(name).collect()
        }
    }

    #[test]
    fn it_is_copied_whole_and_without_the_mark_of_a_download() {
        let m = Mac::new();
        let from = m.0.path().join("Downloads/Millryte.app");
        let marked = Command::new("/usr/bin/xattr")
            .args(["-w", "-r", "com.apple.quarantine", "0083;0;Safari;"])
            .arg(&from)
            .status()
            .unwrap();
        assert!(marked.success());
        std::os::unix::fs::symlink("signed", from.join("link")).unwrap();
        // One that was cut off, whose process is gone, and one of a process that runs.
        let gone = Command::new("/usr/bin/true").spawn().unwrap();
        let pid = gone.id();
        gone.wait_with_output().unwrap();
        m.put(&format!("all/{UNFINISHED}{pid}.app"), "");
        let runs = format!("{UNFINISHED}{}.app", unsafe { libc::getppid() });
        m.put(&format!("all/{runs}"), "");

        let to = m.0.path().join("all/Millryte.app");
        assert_eq!(m.go(), Moved::To(to.clone()));
        assert!(ours(&to) && ours(&from), "the first one stays");
        assert!(to.join("link").symlink_metadata().unwrap().is_symlink());
        let mut left = m.names("all");
        left.sort();
        assert_eq!(left, [runs, "Millryte.app".into()]);
        let marks = Command::new("/usr/bin/xattr").arg("-r").arg(&to).output();
        let marks = String::from_utf8(marks.unwrap().stdout).unwrap();
        assert!(!marks.contains("quarantine"), "{marks}");
    }

    #[test]
    fn one_that_is_there_is_never_replaced() {
        for at in ["all/Millryte.app", "own/Millryte.app"] {
            let m = Mac::new();
            let p = m.put(at, "yes");
            std::fs::write(p.join("old"), "").unwrap();
            assert_eq!(m.go(), Moved::Not(There::Installed(p.clone())));
            assert!(p.join("old").exists());
        }
        // Something else with the name: a folder, a file, a link that leads nowhere.
        for kind in 0..3 {
            let m = Mac::new();
            let p = m.0.path().join("all/Millryte.app");
            match kind {
                0 => drop(m.put("all/Millryte.app", "no")),
                1 => std::fs::write(&p, "a file").unwrap(),
                _ => std::os::unix::fs::symlink("nowhere", &p).unwrap(),
            }
            assert_eq!(m.go(), Moved::Not(There::Other(p.clone())));
            assert_eq!(m.names("all"), ["Millryte.app"]);
            // The user's own one is still found behind it.
            let own = m.put("own/Millryte.app", "yes");
            assert_eq!(m.go(), Moved::Not(There::Installed(own)));
        }
        let m = Mac::new();
        m.put("own/Millryte.app", "no");
        assert!(matches!(m.go(), Moved::To(_)), "in nobody's way");
    }

    #[test]
    fn what_would_send_the_user_here_again_does_not_count_as_installed() {
        let m = Mac::new();
        let link = m.0.path().join("all/Millryte.app");
        std::os::unix::fs::symlink(m.0.path().join("Downloads/Millryte.app"), &link).unwrap();
        assert!(ours(&link), "what it leads to is ours");
        assert_eq!(m.go(), Moved::Not(There::Other(link)));
        // The same in the user's own folder is in nobody's way.
        let m = Mac::new();
        let link = m.0.path().join("own/Millryte.app");
        std::os::unix::fs::symlink(m.0.path().join("Downloads/Millryte.app"), &link).unwrap();
        assert!(matches!(m.go(), Moved::To(_)));
    }

    #[test]
    fn a_move_of_another_account_is_left_alone() {
        let m = Mac::new();
        // Process 1 runs, and may not be asked.
        let theirs = format!("{UNFINISHED}1.app");
        m.put(&format!("all/{theirs}"), "");
        assert!(matches!(m.go(), Moved::To(_)));
        assert!(m.names("all").contains(&theirs));
    }

    #[test]
    fn the_copy_can_be_opened_by_whom_the_original_can() {
        use std::os::unix::fs::PermissionsExt;
        for mode in [0o755, 0o700, 0o775] {
            let m = Mac::new();
            let from = m.0.path().join("Downloads/Millryte.app");
            std::fs::set_permissions(&from, PermissionsExt::from_mode(mode)).unwrap();
            let Moved::To(to) = m.go() else { panic!() };
            let is = to.metadata().unwrap().permissions().mode() & 0o7777;
            assert_eq!(is, mode, "{is:o}");
        }
    }

    #[test]
    fn a_failed_move_of_one_that_is_read_only_leaves_nothing() {
        let m = Mac::new();
        let from = m.0.path().join("Downloads/Millryte.app");
        let mode = |m| std::fs::set_permissions(&from, PermissionsExt::from_mode(m)).unwrap();
        std::fs::write(from.join("signed"), "no").unwrap();
        mode(0o555);
        assert_eq!(m.go(), Moved::Damaged);
        assert!(m.names("all").is_empty(), "{:?}", m.names("all"));
        mode(0o755);
        std::fs::write(from.join("signed"), "yes").unwrap();
        mode(0o555);
        let Moved::To(to) = m.go() else { panic!() };
        assert_eq!(to.metadata().unwrap().permissions().mode() & 0o777, 0o755);
        mode(0o755);
    }

    #[test]
    fn the_mark_of_a_download_is_taken_off_an_installed_one() {
        use std::os::unix::fs::PermissionsExt;
        let m = Mac::new();
        let p = m.put("all/Millryte.app", "yes");
        std::fs::create_dir(p.join("Contents")).unwrap();
        std::os::unix::fs::symlink("signed", p.join("link")).unwrap();
        let put = |flags: &str| {
            let v = format!("{flags};6b2b6b41;Safari;");
            let mut c = Command::new("/usr/bin/xattr");
            c.args(["-w", "-r", "com.apple.quarantine", &v]).arg(&p);
            assert!(c.status().unwrap().success());
        };
        assert!(runs_here(&p), "without a mark");
        for flags in ["0081", "0083", "00c1", "what"] {
            put(flags);
            assert!(runs_elsewhere(&p), "{flags}");
            assert!(runs_here(&p), "{flags}");
            let all = [p.clone(), p.join("Contents"), p.join("signed")];
            assert!(all.iter().all(|f| mark(f).is_none()), "{flags}");
        }
        // Moved in Finder: it runs from there, and nothing is changed.
        put("01c1");
        assert!(runs_here(&p));
        assert!(mark(&p).unwrap().starts_with("01c1"));
        // Not allowed: for the owner that is a file without the right to write.
        put("0083");
        let mode = |m| std::fs::set_permissions(&p, PermissionsExt::from_mode(m)).unwrap();
        mode(0o500);
        assert!(!runs_here(&p));
        mode(0o700);
        assert!(runs_here(&p));
    }

    #[test]
    fn the_installed_one_is_started_only_when_it_will_not_ask_again() {
        use std::os::unix::fs::PermissionsExt;
        let m = Mac::new();
        let folders = [m.0.path().join("all"), m.0.path().join("own")];
        let started = std::cell::RefCell::new(vec![]);
        let open = |works| {
            open_installed(&folders, ours, |p| {
                assert!(!runs_elsewhere(p));
                started.borrow_mut().push(p.to_owned());
                works
            })
        };
        assert_eq!(open(true), Opened::Gone);
        let p = m.put("all/Millryte.app", "no");
        assert_eq!(open(true), Opened::Gone, "changed since");
        std::fs::remove_dir_all(&p).unwrap();
        m.put("all/Millryte.app", "yes");
        let mode = |m| std::fs::set_permissions(&p, PermissionsExt::from_mode(m)).unwrap();
        let mut c = Command::new("/usr/bin/xattr");
        c.args(["-w", "com.apple.quarantine", "0083;6b2b6b41;Safari;"]);
        assert!(c.arg(&p).status().unwrap().success());
        mode(0o500);
        assert_eq!(open(true), Opened::Marked);
        assert!(started.borrow().is_empty());
        mode(0o700);
        assert_eq!(open(true), Opened::Yes);
        assert_eq!(open(false), Opened::Failed);
        assert_eq!(*started.borrow(), [p.clone(), p]);
    }

    #[test]
    fn one_that_appears_during_the_move_stays() {
        for signed in ["yes", "no"] {
            let m = Mac::new();
            let p = m.0.path().join("all/Millryte.app");
            // It comes when the copy is looked at, which is the last thing before the rename.
            let r = move_in(&m.0.path().join("Downloads/Millryte.app"), &m.1, |b| {
                if b.to_string_lossy().contains(UNFINISHED) {
                    m.put("all/Millryte.app", signed);
                    std::fs::write(p.join("new"), "").unwrap();
                }
                ours(b)
            });
            let is = match signed {
                "yes" => There::Installed(p.clone()),
                _ => There::Other(p.clone()),
            };
            assert_eq!(r, Moved::Not(is));
            assert!(p.join("new").exists());
            assert_eq!(m.names("all"), ["Millryte.app"], "no half copy");
        }
    }

    #[test]
    fn a_move_that_fails_leaves_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let why = |m: &Mac| match m.go() {
            Moved::Failed(why) => why,
            other => panic!("{other:?}"),
        };
        let m = Mac::new();
        m.put("Downloads/Millryte.app", "changed");
        assert_eq!(m.go(), Moved::Damaged);
        assert!(m.names("all").is_empty());

        let m = Mac::new();
        let secret = m.0.path().join("Downloads/Millryte.app/secret");
        std::fs::write(&secret, "").unwrap();
        std::fs::set_permissions(&secret, PermissionsExt::from_mode(0o0)).unwrap();
        assert_eq!(why(&m), "it could not be copied");
        assert!(m.names("all").is_empty());

        let m = Mac::new();
        std::fs::set_permissions(&m.1[0], PermissionsExt::from_mode(0o500)).unwrap();
        assert_eq!(why(&m), NOT_ALLOWED);
        std::fs::set_permissions(&m.1[0], PermissionsExt::from_mode(0o700)).unwrap();
        assert!(m.names("all").is_empty());

        let m = Mac::new();
        std::fs::remove_dir(&m.1[0]).unwrap();
        assert_eq!(why(&m), "No such file or directory");
    }
}
