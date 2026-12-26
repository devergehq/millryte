//! How tests get a disk of their own: never in a way that can ask for a password.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn files(at: &Path, all: &mut Vec<PathBuf>) {
    for f in std::fs::read_dir(at).unwrap() {
        let f = f.unwrap().path();
        if f.is_dir() {
            files(&f, all);
        } else {
            all.push(f);
        }
    }
}

/// What is wrong with this text of a script or test.
fn asks(text: &str) -> Option<&'static str> {
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || "\"',;()[]&|".contains(c))
        .filter(|w| !w.is_empty())
        .collect();
    // The words after a program, also when they are the arguments of a `Command` on the next lines.
    let after = |program: &str, n: usize| {
        let ends = move |w: &str| w == program || w.ends_with(&format!("/{program}"));
        let at = words.iter().enumerate().filter(move |(_, w)| ends(w));
        at.map(|(i, _)| words[i + 1..words.len().min(i + 1 + n)].to_vec())
            .collect::<Vec<_>>()
    };
    let mounts = |w: &Vec<&str>| w.contains(&"mount") || w.contains(&"mountDisk");
    // The arguments can also stand before the program. Only the disk service and `hdiutil` know this one.
    let folder = words.iter().any(|w| w.eq_ignore_ascii_case("-mountpoint"));
    if folder || after("diskutil", 6).iter().any(mounts) {
        return Some("the disk service mounts, and can ask for a password");
    }
    // `mount` is another word for `attach`, and `create` can do it, too.
    let attach = |w: &Vec<&str>| {
        let does = ["attach", "mount", "mountvol"]
            .iter()
            .any(|a| w.contains(a));
        does && !w.contains(&"-nomount")
    };
    if words.contains(&"-attach") || after("hdiutil", 6).iter().any(attach) {
        return Some("an image is attached without -nomount");
    }
    None
}

#[test]
fn no_script_or_test_mounts_in_a_way_that_can_ask_for_a_password() {
    let mut all = vec![];
    for d in ["scripts", "src", "tests", ".github"] {
        files(&root().join(d), &mut all);
    }
    let mut looked = 0;
    for f in all.iter().filter(|f| !f.ends_with("tests/disks.rs")) {
        let Ok(text) = std::fs::read_to_string(f) else {
            continue;
        };
        looked += 1;
        assert_eq!(asks(&text), None, "{}", f.display());
    }
    assert!(looked > 50, "only {looked} files");
}

#[test]
fn and_it_would_be_noticed() {
    for bad in [
        "diskutil mount -mountPoint \"$dir\" \"$volume\"",
        "x || /usr/sbin/diskutil quiet mount disk9",
        "Command::new(\"/usr/sbin/diskutil\");\n c.args([\"quiet\", \"mount\"]);",
        "let o = [\"mount\", \"-mountPoint\", at]; ok(\"/usr/sbin/diskutil\", &o);",
        "diskutil mountDisk disk9",
        "hdiutil attach a.dmg",
        "hdiutil mount a.dmg",
        "hdiutil mountvol disk9s1",
        "hdiutil create -quiet -size 8m -fs HFS+ -volname a -attach a.dmg",
    ] {
        assert!(asks(bad).is_some(), "{bad}");
    }
    for good in [
        "diskutil apfs addVolume x APFS y -nomount",
        "hdiutil attach -nomount a.dmg",
        "scripts/mount-disk.sh apfs \"$device\" \"$dir\"",
    ] {
        assert_eq!(asks(good), None, "{good}");
    }
}

#[test]
fn a_command_that_gives_no_answer_is_ended_with_what_it_started() {
    let within = root().join("scripts/within.pl");
    let run = |script: &str| {
        let mut c = Command::new(&within);
        c.args(["2", "/bin/sh", "-c", script]).output().unwrap()
    };
    let began = Instant::now();
    // The answer comes only once nobody holds its output any more.
    let o = run("sleep 60 & echo $!; wait");
    assert!(began.elapsed() < Duration::from_secs(30));
    assert_eq!(o.status.code(), Some(124));
    assert!(String::from_utf8_lossy(&o.stderr).contains("no answer from /bin/sh after 2 seconds"));
    // One that answers is left alone.
    let o = run("echo yes; exit 7");
    assert_eq!((o.status.code(), &o.stdout[..]), (Some(7), &b"yes\n"[..]));
}

#[test]
fn a_disk_that_cannot_be_mounted_stops_the_test_and_says_why() {
    let d = tempfile::tempdir().unwrap();
    let run = |kind: &str, more: &[&str]| {
        let mut c = Command::new(root().join("scripts/mount-disk.sh"));
        let o = c
            .args([kind, "/dev/disk-of-nobody"])
            .arg(d.path())
            .args(more);
        let o = o.output().unwrap();
        let said = String::from_utf8_lossy(&o.stderr).into_owned();
        (o.status.code(), said)
    };
    // The answer is that of the program for this file system: macOS was really asked.
    for (kind, more) in [("apfs", &[][..]), ("hfs", &[]), ("hfs", &["rdonly"])] {
        let (code, said) = run(kind, more);
        assert_eq!(code, Some(1), "{said}");
        assert!(said.contains(&format!("mount_{kind}: ")), "{said}");
    }
    assert_eq!(run("something", &[]).0, Some(64));
    assert_eq!(run("hfs", &["something"]).0, Some(64));
    let (_, said) = run("apfs", &[]);
    assert!(
        said.contains("does not mount the disk of this test"),
        "{said}"
    );
    assert!(
        said.contains("Set TMPDIR to a folder on another drive"),
        "{said}"
    );
}
