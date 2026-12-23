//! Whether the app is somewhere that it can stay.
//!
//! macOS may run an app that was downloaded and not moved from a temporary, read-only path. What the app writes down
//! there (its start at login, its place for the commands) points nowhere later, and an update cannot replace it. The
//! same goes for a disk image. So the app has to be in Applications, and does nothing anywhere else.

use std::ffi::CString;
use std::io::{Error, Result};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// What is said to the user. One sentence.
pub const MOVE_IT: &str = "Millryte has to be in your Applications folder before you can use it.";

/// `real`: the user's own app. A test copy may be in any folder that can be written to.
pub fn can_stay(bundle: &Path, real: bool) -> Result<bool> {
    let ok = !read_only(bundle)? && !is_temporary(bundle);
    Ok(ok && (!real || in_applications(bundle, &crate::env::home())))
}

/// `bundle` has no links in it: see `Config::bundle`.
fn in_applications(bundle: &Path, home: &Path) -> bool {
    let all = [Path::new("/Applications").into(), home.join("Applications")];
    all.iter().any(|a| {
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
        std::fs::create_dir(home.join("Applications")).unwrap();
        let is = |p: &str| in_applications(Path::new(p), &home);
        assert!(is("/Applications/Millryte.app"));
        assert!(is("/Applications/Tools/Millryte.app"));
        assert!(in_applications(
            &home.join("Applications/Millryte.app"),
            &home
        ));
        assert!(!in_applications(
            &home.join("Downloads/Millryte.app"),
            &home
        ));
        for other in [
            "/Applications",
            "/Applications2/Millryte.app",
            "/Volumes/Millryte/Millryte.app",
            "/Volumes/Millryte/Applications/Millryte.app",
            "/private/var/folders/a/b/T/AppTranslocation/C-D/d/Millryte.app",
        ] {
            assert!(!is(other), "{other}");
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
        struct Mounted(std::path::PathBuf);
        impl Drop for Mounted {
            fn drop(&mut self) {
                let _ = Command::new("/usr/bin/hdiutil")
                    .args(["detach", "-quiet"])
                    .arg(&self.0)
                    .status();
            }
        }
        let d = tempfile::tempdir().unwrap();
        let at = |p: &str| d.path().join(p);
        std::fs::create_dir_all(at("in/Millryte.app")).unwrap();
        std::fs::create_dir(at("disk")).unwrap();
        let hdiutil = |args: &[&str]| {
            let mut c = Command::new("/usr/bin/hdiutil");
            assert!(c
                .args(args)
                .current_dir(d.path())
                .status()
                .unwrap()
                .success());
        };
        hdiutil(&[
            "create",
            "-quiet",
            "-srcfolder",
            "in",
            "-format",
            "UDZO",
            "a.dmg",
        ]);
        hdiutil(&[
            "attach",
            "-quiet",
            "-nobrowse",
            "-mountpoint",
            "disk",
            "a.dmg",
        ]);
        let disk = Mounted(at("disk"));
        assert!(!can_stay(&disk.0.join("Millryte.app"), false).unwrap());
    }
}
