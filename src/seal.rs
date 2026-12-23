//! Whether this bundle is ours, and still as it was signed, resources included.
//!
//! A tool has macOS check the app's signature before it hands over a sign-in link (part 7). For a running program
//! that covers the program and not the files beside it. So the app itself checks the rest, by the same requirement.

use std::ffi::{c_char, c_void, CString};
use std::path::Path;

type Ref = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFURLCreateFromFileSystemRepresentation(a: Ref, path: *const u8, n: isize, dir: u8) -> Ref;
    fn CFStringCreateWithCString(a: Ref, text: *const c_char, encoding: u32) -> Ref;
    fn CFRelease(o: Ref);
    fn CFDictionaryGetValue(d: Ref, key: Ref) -> Ref;
    fn CFDataGetLength(d: Ref) -> isize;
    fn CFDataGetBytePtr(d: Ref) -> *const u8;
}
#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecStaticCodeCreateWithPath(url: Ref, flags: u32, code: *mut Ref) -> i32;
    fn SecRequirementCreateWithString(text: Ref, flags: u32, requirement: *mut Ref) -> i32;
    fn SecStaticCodeCheckValidity(code: Ref, flags: u32, requirement: Ref) -> i32;
    fn SecCodeCopySigningInformation(code: Ref, flags: u32, info: *mut Ref) -> i32;
    static kSecCodeInfoUnique: Ref;
}

/// Every architecture, the programs inside, strictly, and no link that leads out of the bundle.
const FLAGS: u32 = 1 | 1 << 3 | 1 << 4 | 1 << 7;

/// Whole, but its signature is not the one that was asked for.
const NOT_THE_RULE: i32 = -67050;
const NOT_SIGNED: i32 = -67062;
const UTF8: u32 = 0x0800_0100;

/// The requirement in the agreement, for an app with this identifier.
pub fn requirement(app: &str) -> String {
    format!(
        "anchor apple generic and identifier \"{app}\" \
         and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
         and certificate leaf[subject.OU] = \"X5QKPRCC72\""
    )
}

/// Why a bundle does not run. Its text is for a log.
#[derive(Debug)]
pub struct Bad {
    /// It is somebody else's, and not one of ours that was changed.
    pub foreign: bool,
    says: String,
}

impl Bad {
    pub fn new(foreign: bool, says: impl Into<String>) -> Self {
        let says = says.into();
        Self { foreign, says }
    }
}

impl std::fmt::Display for Bad {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.says)
    }
}

/// `rule` is what its signature has to be.
pub fn check(bundle: &Path, rule: &str) -> Result<(), Bad> {
    sealed(bundle, rule).map(|_| ())
}

/// Whether it is the app with this identifier, or, if it is no folder, a copy of its helper. For updates: gives its hash.
pub fn ours(what: &Path, app: &str) -> Result<String, Bad> {
    let name = if what.is_dir() {
        app.to_owned()
    } else {
        format!("{app}.helper")
    };
    #[cfg(debug_assertions)]
    if std::env::var_os("MILLRYTE_TEST_NO_CERTIFICATE").is_some() {
        return sealed(what, &format!("identifier \"{name}\""));
    }
    sealed(what, &requirement(&name))
}

/// Whole, but signed by somebody else or as another app.
pub fn foreign(what: &Path, app: &str) -> bool {
    ours(what, app).is_err() && sealed(what, "always").is_ok()
}

/// The hash of its signed code, if it is still as it was signed and fits `rule`. Two apps with the same one, both checked here,
/// are copies of each other. **The hash alone says nothing** about the files beside the program, nor about the programs inside.
pub fn sealed(bundle: &Path, rule: &str) -> Result<String, Bad> {
    let (status, hash) = status(bundle, rule).map_err(|e| Bad::new(false, e))?;
    let at = bundle.display();
    match status {
        0 if !hash.is_empty() => Ok(hash),
        NOT_THE_RULE | NOT_SIGNED => Err(Bad::new(
            true,
            format!(
                "{at} is not signed by Deverge, so it does not run. If you built it yourself, use `headless`: see \
                 \"Building it yourself\" in README.md. If not, install Millryte again"
            ),
        )),
        _ => Err(Bad::new(
            false,
            format!("{at} is not as it was signed (macOS error {status}). Install Millryte again"),
        )),
    }
}

/// What macOS says about it, and the hash. 0 is good.
fn status(bundle: &Path, rule: &str) -> Result<(i32, String), String> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = bundle.as_os_str().as_bytes();
    let path = CString::new(bytes).map_err(|e| e.to_string())?;
    let mut hash = String::new();
    let text = CString::new(rule).map_err(|e| e.to_string())?;
    let status = unsafe {
        let mut rule = std::ptr::null();
        let string = CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8);
        if string.is_null() {
            return Err("the requirement cannot be read".into());
        }
        let parsed = SecRequirementCreateWithString(string, 0, &mut rule);
        CFRelease(string);
        // Without it, any signature would do.
        if parsed != 0 || rule.is_null() {
            return Err(format!(
                "the requirement cannot be read (macOS error {parsed})"
            ));
        }
        let url = CFURLCreateFromFileSystemRepresentation(
            std::ptr::null(),
            path.as_ptr().cast(),
            bytes.len() as isize,
            1,
        );
        if url.is_null() {
            CFRelease(rule);
            return Err("its path cannot be read".into());
        }
        let mut code = std::ptr::null();
        let mut status = SecStaticCodeCreateWithPath(url, 0, &mut code);
        CFRelease(url);
        if status == 0 {
            status = SecStaticCodeCheckValidity(code, FLAGS, rule);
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
        CFRelease(rule);
        status
    };
    Ok((status, hash))
}

#[cfg(test)]
mod tests {
    use super::{requirement, sealed};
    use std::path::Path;
    use std::process::Command;

    fn sign(what: &Path) {
        sign_as("-", what);
    }

    fn sign_as(who: &str, what: &Path) {
        let done = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", who, "--timestamp=none"])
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
        let hash = sealed(&app, "identifier \"test.a\"").unwrap();
        assert!(hash.len() >= 40, "{hash}");
        let copy = d.path().join("B.app");
        let done = Command::new("/usr/bin/ditto").args([&app, &copy]).status();
        assert!(done.unwrap().success());
        assert_eq!(sealed(&copy, "identifier \"test.a\"").unwrap(), hash);
        std::fs::write(copy.join("Contents/Resources/r"), "2").unwrap();
        assert!(
            sealed(&copy, "identifier \"test.a\"").is_err(),
            "a copy with another resource"
        );
        // Signed afresh with that, it is another app.
        sign(&copy);
        assert_ne!(sealed(&copy, "identifier \"test.a\"").unwrap(), hash);
        assert!(
            super::foreign(&copy, "test.a"),
            "whole, with no certificate"
        );
        std::fs::write(copy.join("Contents/Resources/r"), "3").unwrap();
        assert!(!super::foreign(&copy, "test.a"), "damaged");
    }

    fn bundle(app: &Path) {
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
    }

    /// `cargo test --lib seal -- --ignored`. It signs a folder of its own, and starts nothing.
    #[test]
    #[ignore = "needs the company's certificate"]
    fn only_our_certificate_and_the_apps_identifier_will_do() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("A.app");
        let ours = requirement("test.seal");
        bundle(&app);
        for (who, good) in [("Developer ID Application", true), ("-", false)] {
            sign_as(who, &app.join("Contents/Helpers/tool"));
            sign_as(who, &app);
            assert_eq!(super::check(&app, &ours).is_ok(), good, "{who}");
            assert!(super::check(&app, &requirement("test.other")).is_err());
            assert_eq!(super::ours(&app, "test.seal").is_ok(), good, "{who}");
            // The helper of an update runs from a copy outside the bundle.
            let helper = d.path().join("helper");
            std::fs::copy("/usr/bin/true", &helper).unwrap();
            for (name, is) in [("test.seal.helper", good), ("test.seal.command", false)] {
                let done = Command::new("/usr/bin/codesign")
                    .args([
                        "--force",
                        "--sign",
                        who,
                        "--timestamp=none",
                        "--identifier",
                        name,
                    ])
                    .arg(&helper)
                    .output();
                assert!(done.unwrap().status.success());
                let copy = d.path().join("copy");
                std::fs::copy(&helper, &copy).unwrap();
                assert_eq!(super::ours(&copy, "test.seal").is_ok(), is, "{who} {name}");
            }
        }
    }

    /// Other tests have no certificate, so they only ask for the identifier.
    const RULE: &str = "identifier \"test.seal\"";

    fn check(app: &Path) -> Result<(), String> {
        super::check(app, RULE).map_err(|e| e.to_string())
    }

    #[test]
    fn a_bundle_with_any_file_changed_is_noticed() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("A.app");
        let at = |p: &str| app.join("Contents").join(p);
        bundle(&app);
        let foreign = |rule: &str| super::check(&app, rule).unwrap_err().foreign;
        assert!(foreign(RULE), "not signed as a bundle yet");
        let program = std::fs::read_dir(at("MacOS")).unwrap().next().unwrap();
        let program = program.unwrap().path();
        let was = std::fs::read(&program).unwrap();
        std::fs::write(&program, "#!/bin/sh\n").unwrap();
        assert!(foreign(RULE), "nothing is signed");
        std::fs::write(&program, was).unwrap();
        sign(&at("Helpers/tool"));
        sign(&app);
        assert_eq!(check(&app), Ok(()));
        for other in [
            &requirement("test.seal"),
            "identifier \"test.other\"",
            "?",
            "",
        ] {
            assert!(super::check(&app, other).is_err(), "{other}");
        }
        let said = super::check(&app, &requirement("test.seal")).unwrap_err();
        assert!(said.to_string().contains("use `headless`"), "{said}");
        assert!(said.foreign);

        for p in ["Resources/millryte.json", "Helpers/tool", "Info.plist"] {
            let was = std::fs::read(at(p)).unwrap();
            let mut now = was.clone();
            now.push(b' ');
            std::fs::write(at(p), now).unwrap();
            let said = check(&app).unwrap_err();
            assert!(said.contains("not as it was signed"), "{p}: {said}");
            assert!(!foreign(RULE), "{p}");
            std::fs::write(at(p), was).unwrap();
            assert_eq!(check(&app), Ok(()), "{p} is back");
        }
        std::fs::write(at("Resources/more"), "").unwrap();
        assert!(check(&app).is_err(), "a file was added");
    }
}
