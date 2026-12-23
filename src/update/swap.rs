//! Exchanging two apps, and which of them is in place. **Nothing else exchanges or decides that**, so that another way, such as
//! exchanging only what is inside them, would change this file alone.

use crate::spawn::{self, Exit};
use std::ffi::CString;
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

/// Exchange the two folders in one step. After an error, ask `in_place` before anything else.
pub type Exchange<'a> = &'a (dyn Fn(&Path, &Path) -> Result<()> + Sync);

/// The real one. Both must be on one disk. macOS can refuse it, see `refused`.
pub fn exchange(a: &Path, b: &Path) -> Result<()> {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(Error::other);
    let (from, to) = (c(a)?, c(b)?);
    let at = libc::AT_FDCWD;
    if unsafe { libc::renameatx_np(at, from.as_ptr(), at, to.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(Error::last_os_error());
    }
    for p in [a, b] {
        if let Some(folder) = p.parent() {
            File::open(folder)?.sync_all()?;
        }
    }
    Ok(())
}

/// Whether this error is macOS, or the rights of the folder, saying no. Trying again does not help until the user has done
/// something.
pub fn refused(e: &Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::EPERM | libc::EACCES))
}

/// How the plan names an app. The inode stays with the folder when it is exchanged. The device number is left out, because
/// it changes from one start of the Mac to the next.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct App {
    pub version: String,
    pub inode: u64,
}

impl App {
    pub fn at(bundle: &Path) -> Result<App> {
        let inode = std::fs::symlink_metadata(bundle)?.ino();
        let list = bundle.join("Contents/Info.plist");
        let list = list
            .to_str()
            .ok_or_else(|| Error::other("a path that is not UTF-8"))?;
        let args = ["-extract", "CFBundleShortVersionString", "raw", list];
        let wait = Duration::from_secs(5);
        match spawn::run(Path::new("/usr/bin/plutil"), &args, wait, || {}) {
            Some((Exit::Code(0), v)) => Ok(App {
                version: v.trim().into(),
                inode,
            }),
            Some((Exit::Code(_), _)) => Err(Error::new(
                ErrorKind::InvalidData,
                "its version could not be read",
            )),
            _ => Err(Error::other("macOS did not say which version it is")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InPlace {
    /// The old one, or a copy of it that the user put there.
    Old,
    New,
    /// There is no app. The Finder may be in the middle of replacing it.
    Nothing,
    /// Not as it was signed, or not an app. It may still be being copied.
    Damaged,
    /// Another one, whole, for example one that the user dragged in. It is not touched.
    Another,
}

/// Gives the hash of the signed code, if the app is as it was signed.
pub type Sealed<'a> = &'a dyn Fn(&Path) -> Option<String>;

/// Looked up after every restart and after every exchange that failed, in every state. `code` is the old app's hash.
/// An error means that it could not be found out, and then nothing is decided.
pub fn in_place(at: &Path, old: &App, code: &str, new: &App, sealed: Sealed) -> Result<InPlace> {
    if !at.try_exists()? {
        return Ok(InPlace::Nothing);
    }
    // The folder that this update brought, whatever has become of what is in it. So it can always be taken back.
    if std::fs::symlink_metadata(at)?.ino() == new.inode {
        return Ok(InPlace::New);
    }
    let app = match App::at(at) {
        Err(e) if e.kind() == ErrorKind::InvalidData => return Ok(InPlace::Damaged),
        other => other?,
    };
    let Some(hash) = sealed(at) else {
        return Ok(InPlace::Damaged);
    };
    let copy = app.version == old.version && hash == code;
    Ok(if app == *old || copy {
        InPlace::Old
    } else {
        InPlace::Another
    })
}

/// macOS lets a program of the same team change an app, unless the app in place says otherwise in its Info.plist. On the way
/// back that is the new one. So one with a policy of its own is not installed: it could not be taken back.
pub fn can_be_taken_back(new: &Path) -> Result<bool> {
    let list = new.join("Contents/Info.plist");
    let list = list
        .to_str()
        .ok_or_else(|| Error::other("a path that is not UTF-8"))?;
    let args = ["-convert", "json", "-o", "-", list];
    let wait = Duration::from_secs(5);
    let text = match spawn::run(Path::new("/usr/bin/plutil"), &args, wait, || {}) {
        Some((Exit::Code(0), t)) => t,
        _ => return Err(Error::other("its Info.plist could not be read")),
    };
    let v: serde_json::Value = serde_json::from_str(&text)?;
    Ok(v.get("NSUpdateSecurityPolicy").is_none())
}

/// The table of tools of this app, if the app is ours. **Never of another one:** the table says where the user's data is. It is
/// the same as the one built into the app: see scripts/check-bundle.sh.
pub fn table(app: &Path, sealed: Sealed) -> Option<crate::config::Config> {
    sealed(app)?;
    crate::config::Config::load(&app.join("Contents/Resources/millryte.json")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn app(folder: &Path, version: &str, more: &str) -> PathBuf {
        let at = folder.join("Millryte.app");
        std::fs::create_dir_all(at.join("Contents")).unwrap();
        let text = format!(
            "<plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key><string>{version}</string>{more}</dict></plist>"
        );
        std::fs::write(at.join("Contents/Info.plist"), text).unwrap();
        at
    }

    fn two() -> (tempfile::TempDir, PathBuf, PathBuf, App, App) {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        let (at, other) = (app(&a, "1.2.0", ""), app(&b, "1.3.0", ""));
        let (old, new) = (App::at(&at).unwrap(), App::at(&other).unwrap());
        (d, at, other, old, new)
    }

    #[test]
    fn it_goes_there_and_back_and_is_recognized() {
        let (_d, at, other, old, new) = two();
        let now = |code: Option<&str>| {
            in_place(&at, &old, "aa", &new, &|_| code.map(str::to_owned)).unwrap()
        };
        assert_eq!(now(Some("aa")), InPlace::Old);
        assert_eq!(now(None), InPlace::Damaged);
        exchange(&at, &other).unwrap();
        assert_eq!(now(Some("bb")), InPlace::New);
        assert_eq!(now(None), InPlace::New, "so that it can be taken back");
        assert_eq!(App::at(&other).unwrap(), old);
        exchange(&at, &other).unwrap();
        assert_eq!(now(Some("aa")), InPlace::Old);

        // Put there by the user.
        std::fs::rename(&at, at.with_extension("away")).unwrap();
        assert_eq!(now(Some("aa")), InPlace::Nothing);
        std::fs::create_dir(&at).unwrap();
        assert_eq!(now(Some("aa")), InPlace::Damaged, "only begun");
        app(at.parent().unwrap(), "1.2.0", "");
        assert_eq!(now(Some("aa")), InPlace::Old, "a copy of the old one");
        assert_eq!(now(Some("cc")), InPlace::Another, "only the same number");
        assert_eq!(now(None), InPlace::Damaged);
    }

    #[test]
    fn what_could_not_be_found_out_is_an_error() {
        let (_d, at, _, old, new) = two();
        // No program can be started, as when the Mac has no process left. In a process of its own, for the limit counts for
        // all of it.
        if std::env::var_os("NO_PROGRAMS").is_some() {
            let none = libc::rlimit {
                rlim_cur: 1,
                rlim_max: 1,
            };
            assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &none) }, 0);
            assert!(in_place(&at, &old, "aa", &new, &|_| Some("aa".into())).is_err());
            return;
        }
        let me = std::env::current_exe().unwrap();
        let name = "update::swap::tests::what_could_not_be_found_out_is_an_error";
        let done = std::process::Command::new(me)
            .args(["--exact", name, "--test-threads=1"])
            .env("NO_PROGRAMS", "1")
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }

    #[test]
    fn a_refusal_changes_nothing_and_is_told_from_other_errors() {
        use std::os::unix::fs::PermissionsExt;
        let (d, at, other, old, new) = two();
        let may = |m| {
            let p = std::fs::Permissions::from_mode(m);
            std::fs::set_permissions(d.path().join("a"), p).unwrap();
        };
        may(0o500);
        let e = exchange(&at, &other).unwrap_err();
        may(0o700);
        assert!(refused(&e), "{e}");
        let sealed = |_: &Path| Some("aa".to_owned());
        assert_eq!(
            in_place(&at, &old, "aa", &new, &sealed).unwrap(),
            InPlace::Old
        );
        let e = exchange(&at, &d.path().join("none")).unwrap_err();
        assert!(!refused(&e), "{e}");
    }

    #[test]
    fn a_version_that_could_not_be_taken_back_is_seen_before() {
        let d = tempfile::tempdir().unwrap();
        assert!(can_be_taken_back(&app(d.path(), "1", "")).unwrap());
        let policy = "<key>NSUpdateSecurityPolicy</key><dict/>";
        assert!(!can_be_taken_back(&app(d.path(), "1", policy)).unwrap());
        assert!(can_be_taken_back(&d.path().join("none")).is_err());
    }

    #[test]
    fn the_table_is_only_read_from_an_app_that_is_ours() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("A.app");
        std::fs::create_dir_all(app.join("Contents/Resources")).unwrap();
        let text = r#"{"identifier":"x","home":"/m","tools":[]}"#;
        std::fs::write(app.join("Contents/Resources/millryte.json"), text).unwrap();
        assert!(super::table(&app, &|_| Some("aa".into())).is_some());
        assert!(super::table(&app, &|_| None).is_none());
    }
}
