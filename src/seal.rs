//! Whether this bundle is still as it was signed, resources included.
//!
//! A tool has macOS check the app's signature before it hands over a sign-in link (part 7). For a running program
//! that covers the program and not the files beside it. So the app itself makes sure that its table of tools is
//! the one that was signed.

use std::ffi::{c_void, CString};
use std::path::Path;

type Ref = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFURLCreateFromFileSystemRepresentation(a: Ref, path: *const u8, n: isize, dir: u8) -> Ref;
    fn CFRelease(o: Ref);
    fn CFDictionaryGetValue(d: Ref, key: Ref) -> Ref;
    fn CFDataGetLength(d: Ref) -> isize;
    fn CFDataGetBytePtr(d: Ref) -> *const u8;
}
#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecStaticCodeCreateWithPath(url: Ref, flags: u32, code: *mut Ref) -> i32;
    fn SecStaticCodeCheckValidity(code: Ref, flags: u32, requirement: Ref) -> i32;
    fn SecCodeCopySigningInformation(code: Ref, flags: u32, info: *mut Ref) -> i32;
    static kSecCodeInfoUnique: Ref;
}

/// Every architecture, the programs inside, strictly, and no link that leads out of the bundle.
const FLAGS: u32 = 1 | 1 << 3 | 1 << 4 | 1 << 7;

/// `Err` says what is wrong, for a log.
pub fn check(bundle: &Path) -> Result<(), String> {
    sealed(bundle).map(|_| ())
}

/// The hash of its signed code, if it is still as it was signed. Two apps with the same one, both checked here, are copies
/// of each other. **The hash alone says nothing** about the files beside the program, nor about the programs inside.
pub fn sealed(bundle: &Path) -> Result<String, String> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = bundle.as_os_str().as_bytes();
    let path = CString::new(bytes).map_err(|e| e.to_string())?;
    let mut hash = String::new();
    let status = unsafe {
        let url = CFURLCreateFromFileSystemRepresentation(
            std::ptr::null(),
            path.as_ptr().cast(),
            bytes.len() as isize,
            1,
        );
        if url.is_null() {
            return Err("its path cannot be read".into());
        }
        let mut code = std::ptr::null();
        let mut status = SecStaticCodeCreateWithPath(url, 0, &mut code);
        CFRelease(url);
        if status == 0 {
            status = SecStaticCodeCheckValidity(code, FLAGS, std::ptr::null());
            let mut info = std::ptr::null();
            if status == 0 {
                status = SecCodeCopySigningInformation(code, 0, &mut info);
            }
            if status == 0 {
                let d = CFDictionaryGetValue(info, kSecCodeInfoUnique);
                if !d.is_null() {
                    let n = CFDataGetLength(d) as usize;
                    let bytes = std::slice::from_raw_parts(CFDataGetBytePtr(d), n);
                    hash = bytes.iter().map(|b| format!("{b:02x}")).collect();
                }
                CFRelease(info);
            }
            CFRelease(code);
        }
        status
    };
    if status == 0 && !hash.is_empty() {
        Ok(hash)
    } else {
        Err(format!(
            "{} is not as it was signed (macOS error {status}). Install Millryte again",
            bundle.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{check, sealed};
    use std::path::Path;
    use std::process::Command;

    fn sign(what: &Path) {
        let done = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(what)
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }

    #[test]
    fn a_copy_has_the_same_hash_and_a_changed_one_has_none() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("A.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::create_dir_all(app.join("Contents/Resources")).unwrap();
        std::fs::copy("/usr/bin/true", app.join("Contents/MacOS/A")).unwrap();
        std::fs::write(app.join("Contents/Resources/r"), "1").unwrap();
        let list = "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>A</string>\
                    <key>CFBundleIdentifier</key><string>test.a</string></dict></plist>";
        std::fs::write(app.join("Contents/Info.plist"), list).unwrap();
        sign(&app);
        let hash = sealed(&app).unwrap();
        assert!(hash.len() >= 40, "{hash}");
        let copy = d.path().join("B.app");
        let done = Command::new("/usr/bin/ditto").args([&app, &copy]).status();
        assert!(done.unwrap().success());
        assert_eq!(sealed(&copy).unwrap(), hash);
        std::fs::write(copy.join("Contents/Resources/r"), "2").unwrap();
        assert!(sealed(&copy).is_err(), "a copy with another resource");
        // Signed afresh with that, it is another app.
        sign(&copy);
        assert_ne!(sealed(&copy).unwrap(), hash);
    }

    #[test]
    fn a_bundle_with_any_file_changed_is_noticed() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("A.app");
        let at = |p: &str| app.join("Contents").join(p);
        for p in ["MacOS", "Helpers", "Resources"] {
            std::fs::create_dir_all(at(p)).unwrap();
        }
        let info = "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>A</string>\
            <key>CFBundleIdentifier</key><string>test.seal</string>\
            <key>CFBundlePackageType</key><string>APPL</string></dict></plist>";
        std::fs::write(at("Info.plist"), info).unwrap();
        std::fs::write(at("Resources/millryte.json"), "{}").unwrap();
        std::fs::copy("/usr/bin/true", at("MacOS/A")).unwrap();
        std::fs::copy("/usr/bin/true", at("Helpers/tool")).unwrap();
        assert!(check(&app).is_err(), "not signed as a bundle yet");
        sign(&at("Helpers/tool"));
        sign(&app);
        assert_eq!(check(&app), Ok(()));

        for p in ["Resources/millryte.json", "Helpers/tool", "Info.plist"] {
            let was = std::fs::read(at(p)).unwrap();
            let mut now = was.clone();
            now.push(b' ');
            std::fs::write(at(p), now).unwrap();
            assert!(check(&app).is_err(), "{p} was changed");
            std::fs::write(at(p), was).unwrap();
            assert_eq!(check(&app), Ok(()), "{p} is back");
        }
        std::fs::write(at("Resources/more"), "").unwrap();
        assert!(check(&app).is_err(), "a file was added");
    }
}
