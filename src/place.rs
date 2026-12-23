//! Whether the app is somewhere that it can stay.
//!
//! macOS may run an app that was downloaded and not moved from a temporary, read-only path. What the app writes down
//! there (its start at login, its place for the commands) points nowhere later, and an update cannot replace it. The
//! same goes for a disk image. So the app has to be in Applications, and does nothing anywhere else.

use std::ffi::CString;
use std::io::{Error, ErrorKind, Result};
use std::os::unix::ffi::OsStrExt;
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
    if let Some(p) = all.clone().find(|p| ours(p)) {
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
    let done = copy_to(bundle, &copy).and_then(|()| {
        // Looked at after it was copied, so that this is what will run.
        if !ours(&copy) {
            return Err(Error::other("it is not as we signed it. Download it again"));
        }
        let to = folder.join(NAME);
        rename_to_new(&copy, &to).map(|()| to)
    });
    if done.is_err() {
        let _ = std::fs::remove_dir_all(&copy);
    }
    match done {
        Ok(to) => Moved::To(to),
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

/// What is left of a move that was cut off.
fn clean_up(folder: &Path) {
    for f in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = f.file_name();
        let pid = name.to_str().and_then(|n| {
            let pid = n.strip_prefix(UNFINISHED)?.strip_suffix(".app")?;
            pid.parse::<i32>().ok().filter(|p| *p > 0)
        });
        if pid.is_some_and(|p| unsafe { libc::kill(p, 0) } != 0) {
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
        .map(|_| ())
        .ok_or_else(|| Error::other("it could not be copied"))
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
            for args in [
                "create -quiet -srcfolder in -format UDZO a.dmg",
                "attach -quiet -nobrowse -mountpoint disk a.dmg",
            ] {
                let mut c = Command::new("/usr/bin/hdiutil");
                c.args(args.split(' ')).current_dir(d.path());
                assert!(c.status().unwrap().success(), "{args}");
            }
            let disk = Mounted(at("disk"));
            let can_stay = can_stay(&disk.0.join("Millryte.app"), false).unwrap();
            let can_write = std::fs::write(disk.0.join("x"), "").is_ok();
            assert_eq!(can_stay, can_write);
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
        assert!(why(&m).contains("not as we signed it"));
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
