//! What happens when the user's disk is full. On a small disk of its own, which nobody sees in the Finder.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct Disk {
    dir: tempfile::TempDir,
    device: String,
}

impl Disk {
    fn new() -> Disk {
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
                "create", "-size", "8m", "-fs", "HFS+", "-volname", "full", image,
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
        let options = ["mount", "-mountOptions", "nobrowse", "-mountPoint", at];
        ok(
            "/usr/sbin/diskutil",
            &[&options[..], &[&disk.device]].concat(),
        );
        disk
    }
    fn at(&self) -> PathBuf {
        self.dir.path().join("d")
    }
    /// Not one byte more, in no file that is there already.
    fn fill(&self) {
        let mut f = std::fs::File::create(self.at().join("filler")).unwrap();
        for size in [1 << 16, 512, 1] {
            while f.write_all(&vec![b'x'; size]).is_ok() {}
        }
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = Command::new("/usr/bin/hdiutil")
            .args(["detach", "-force", &self.device])
            .output();
    }
}

fn log(at: &Path) -> std::fs::File {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::File::options()
        .append(true)
        .create(true)
        .open(at)
        .unwrap()
}

#[test]
#[ignore = "attaches a small disk image, which a stopped run would leave behind: cargo test --test full -- --ignored"]
fn on_a_full_disk_the_app_and_its_tools_go_on() {
    let d = Disk::new();
    let home = d.at().join("home");
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let table = serde_json::json!({ "identifier": "test", "home": home, "tools": [
        { "name": "floor", "title": "Floor", "port": port.local_addr().unwrap().port(),
          "program": env!("CARGO_BIN_EXE_stand-in") }] });
    drop(port);
    let file = d.dir.path().join("table.json");
    std::fs::write(&file, table.to_string()).unwrap();
    let at = home.join("logs/app.log");
    // The app sends its own messages there, too.
    let mut app = Command::new(env!("CARGO_BIN_EXE_headless"))
        .arg(&file)
        .stdin(Stdio::null())
        .stderr(log(&at))
        .spawn()
        .unwrap();
    let millryte = |args: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_millryte"));
        c.args(args).env("MILLRYTE_SAFE_MODE", "1");
        let o = c.env("MILLRYTE_HOME", &home).output().unwrap();
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let end = Instant::now() + Duration::from_secs(60);
    while !millryte(&["status"]).contains("Running") {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(100));
    }
    d.fill();
    // It can still have room in its last block.
    let mut l = log(&at);
    while l.write_all(b"x").is_ok() {}
    let said = millryte(&["restart", "floor"]);
    let ended = app.try_wait().unwrap();
    unsafe { libc::kill(app.id() as i32, libc::SIGTERM) };
    app.wait().unwrap();
    // One that starts only now says what is wrong.
    std::fs::remove_dir_all(&home).unwrap();
    d.fill();
    let o = Command::new(env!("CARGO_BIN_EXE_headless"))
        .arg(&file)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let why = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(
        o.status.code() == Some(1) && why.contains("the disk is full"),
        "{o:?}"
    );
    assert_eq!((said.as_str(), ended), ("floor: Running\n", None));
}
