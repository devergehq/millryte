//! A small disk of a test's own, which nobody sees in the Finder. Only scripts/mount-disk.sh mounts it.
#![allow(dead_code)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub struct Disk {
    pub dir: tempfile::TempDir,
    pub device: String,
}

impl Disk {
    pub fn new(size: &str) -> Disk {
        Disk::of(size, "HFS+")
    }
    /// Of one of the kinds that `hdiutil` knows.
    pub fn of(size: &str, kind: &str) -> Disk {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("small.dmg");
        let ok = |program: &str, args: &[&str]| {
            let o = Command::new(program).args(args).output().unwrap();
            assert!(o.status.success(), "{o:?}");
            String::from_utf8(o.stdout).unwrap()
        };
        let hdiutil = "/usr/bin/hdiutil";
        let image = image.to_str().unwrap();
        ok(
            hdiutil,
            &[
                "create", "-size", size, "-fs", kind, "-volname", "full", image,
            ],
        );
        // In two steps: `hdiutil` mounts nothing in a folder on an external drive. The volume is on the last line.
        let said = ok(hdiutil, &["attach", "-nomount", image]);
        let device = said.lines().last().unwrap().split_whitespace().next();
        let device = device.unwrap().to_owned();
        let disk = Disk { dir, device };
        let at = disk.at();
        std::fs::create_dir(&at).unwrap();
        let at = at.to_str().unwrap();
        let mount = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/mount-disk.sh");
        let mounts = if kind == "APFS" { "apfs" } else { "hfs" };
        ok(mount, &[mounts, &disk.device, at]);
        disk
    }
    pub fn at(&self) -> PathBuf {
        self.dir.path().join("d")
    }
    /// Not one byte more, in no file that is there already.
    pub fn fill(&self) {
        let mut f = std::fs::File::create(self.at().join("filler")).unwrap();
        for size in [1 << 16, 512, 1] {
            while f.write_all(&vec![b'x'; size]).is_ok() {}
        }
    }
    pub fn fill_but(&self, free: u64) {
        self.fill();
        let filler = self.at().join("filler");
        let size = filler.metadata().unwrap().len();
        let f = std::fs::File::options().write(true).open(filler).unwrap();
        f.set_len(size - free).unwrap();
        f.sync_all().unwrap();
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = Command::new("/usr/bin/hdiutil")
            .args(["detach", "-force", &self.device])
            .output();
    }
}
