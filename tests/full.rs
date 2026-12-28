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
    fn new(size: &str) -> Disk {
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
                "create", "-size", size, "-fs", "HFS+", "-volname", "full", image,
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
        ok(mount, &["hfs", &disk.device, at]);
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
    fn fill_but(&self, free: u64) {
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
    let d = Disk::new("8m");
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

struct All;
impl millryte::across::check::Approved for All {
    fn while_approved<T>(
        &self,
        _: &str,
        f: impl FnOnce(&millryte::across::check::Mac) -> T,
    ) -> Option<T> {
        let (name, sign_off) = ("Laptop".into(), false);
        Some(f(&millryte::across::check::Mac { name, sign_off }))
    }
}

/// A call of another Mac that says more than the disk can hold has run, and that is what it is answered. So has a small one.
#[test]
#[ignore = "attaches a small disk image, which a stopped run would leave behind: cargo test --test full -- --ignored"]
fn a_command_that_fills_the_disk_is_said_to_have_run() {
    use millryte::across::{calls::Calls, link::Socket, run::Runner, run::Tool, serve::Records};
    use std::{io::Read, os::unix::net::UnixStream, sync::Arc};
    const LAPTOP: &str = "3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a";
    const TOWER: &str = "c01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01d";
    let d = Disk::new("115m");
    let program = d.dir.path().join("floor");
    let tool = concat!(env!("CARGO_MANIFEST_DIR"), "/src/across/stand-in.sh");
    std::os::unix::fs::symlink(tool, &program).unwrap();
    let place = d.dir.path().to_str().unwrap().to_owned();
    let env = [("PLACE".into(), place)].into();
    let tools = [("floor".into(), Tool { program, env })].into();
    let home = d.at().join("home");
    std::fs::create_dir(&home).unwrap();
    let calls = Arc::new(Calls::open(&home).unwrap());
    let runner = Runner::new(home.clone(), tools, calls.clone());
    let records = Records::new(runner, All, TOWER.into());
    records.connected(1);
    let send = |n: u32, command: &str, args: serde_json::Value| {
        let line = serde_json::json!({ "call": { "number": format!("{n:032x}"), "tool": "floor", "start_within": 41,
            "from": { "project": "bakery", "session": "a" }, "kind": "command", "command": command, "args": args } });
        let (ours, theirs) = UnixStream::pair().unwrap();
        (&ours).write_all(format!("{line}\n").as_bytes()).unwrap();
        let mut all = vec![];
        // At the same time: a socket holds only a few KB.
        std::thread::scope(|s| {
            s.spawn(|| records.serve(LAPTOP, 1, Box::new(Socket(theirs))));
            Socket(&ours).read_to_end(&mut all).unwrap();
        });
        let at = all.iter().position(|b| *b == b'\n').unwrap();
        let line: serde_json::Value = serde_json::from_slice(&all[..at]).unwrap();
        (line, all.len() - at - 1)
    };
    let said = |n: u32, does: &str| send(n, "say", serde_json::json!([["", does]]));
    let (line, more) = said(1, "head -c 20000000 /dev/zero; echo x >> ran; exit 3");
    let a = &line["answer"];
    assert_eq!(
        (&a["state"], &a["exit"]),
        (&"ended".into(), &3.into()),
        "{line}"
    );
    assert_eq!(
        (&a["no_room"], &a["stdout"], more),
        (&true.into(), &20_000_000.into(), 0),
        "{line}"
    );
    // 100 MB stay free, and what it had said is gone.
    let (line, more) = said(2, "head -c 1000000 /dev/zero; echo x >> ran");
    assert_eq!(
        (&line["answer"]["exit"], more),
        (&0.into(), 1_000_000),
        "{line}"
    );
    // With less than 100 MB left, only an output of 64 KB or more is lost, and an inbox is like any other.
    d.fill_but(50 << 20);
    std::fs::write(d.dir.path().join("inbox"), "cat message").unwrap();
    for (n, size, kept) in [(10, 3, true), (11, 65_535, true), (12, 65_536, false)] {
        std::fs::write(d.dir.path().join("message"), vec![b'x'; size]).unwrap();
        let (line, more) = send(n, "inbox", serde_json::json!([]));
        assert_eq!(line["answer"]["exit"], 0, "{line}");
        assert_eq!(line["answer"]["no_room"] == true, !kept, "{line}");
        assert_eq!(more, if kept { size } else { 0 }, "{line}");
    }
    assert_eq!(said(13, "echo hi").1, 3);
    d.fill();
    let (line, _) = said(3, "echo hi; echo x >> ran");
    // Either it could be noted and has run, or it was refused and has not.
    let refused = !line["refused"].is_null();
    let ran = std::fs::read_to_string(d.dir.path().join("ran")).unwrap();
    assert_eq!(ran.lines().count(), if refused { 2 } else { 3 }, "{line}");
    assert_ne!(line["answer"]["state"], "never", "{line}");
    std::fs::remove_file(d.at().join("filler")).unwrap();
    calls.tick().unwrap();
    assert_eq!(said(4, "echo hi").1, 3);
}

/// An app that was killed has left more behind than there is room for. The next one can use the store all the same, and makes the room.
#[test]
#[ignore = "attaches a small disk image, which a stopped run would leave behind: cargo test --test full -- --ignored"]
fn a_store_that_fills_the_disk_can_be_opened_again() {
    use millryte::across::calls::Calls;
    let d = Disk::new("8m");
    let home = d.at().join("home");
    std::fs::create_dir(&home).unwrap();
    drop(Calls::open(&home).unwrap());
    let db = rusqlite::Connection::open(home.join("calls.db")).unwrap();
    // The log stays small, or the disk would be full already now.
    db.execute_batch(
        "PRAGMA wal_autocheckpoint = 50;
         INSERT INTO calls (id, mac, number, at, state) VALUES (1, 'a', 'b', 1, 'started');",
    )
    .unwrap();
    for n in 0..64 {
        db.execute("INSERT INTO said VALUES (1, 0, ?1, randomblob(65536))", [n])
            .unwrap();
    }
    drop(db);
    // Four times as much has to go.
    d.fill_but(1 << 20);
    let calls = Calls::open(&home).unwrap();
    calls.tick().unwrap();
    drop(calls);
    let left = home.join("calls.db").metadata().unwrap().len();
    assert!(left < 1 << 20, "{left}");
}

/// An app that was killed has left a log that the store has no room to take in. That is no reason to refuse every call.
#[test]
#[ignore = "attaches a small disk image, which a stopped run would leave behind: cargo test --test full -- --ignored"]
fn a_store_whose_log_cannot_be_emptied_can_be_opened_all_the_same() {
    use millryte::across::calls::Calls;
    let d = Disk::new("8m");
    let home = d.at().join("home");
    std::fs::create_dir(&home).unwrap();
    drop(Calls::open(&home).unwrap());
    let db = rusqlite::Connection::open(home.join("calls.db")).unwrap();
    db.execute_batch(
        "PRAGMA wal_autocheckpoint = 0;
         INSERT INTO calls (id, mac, number, at, state) VALUES (1, 'a', 'b', 1, 'started');",
    )
    .unwrap();
    for n in 0..48 {
        db.execute("INSERT INTO said VALUES (1, 0, ?1, randomblob(65536))", [n])
            .unwrap();
    }
    // Closing it would empty the log.
    std::mem::forget(db);
    let size = |name: &str| home.join(name).metadata().unwrap().len();
    d.fill_but(1 << 18);
    let calls = Calls::open(&home).unwrap();
    assert!(size("calls.db-wal") > 3 << 20, "the log was emptied");
    std::fs::remove_file(d.at().join("filler")).unwrap();
    calls.tick().unwrap();
    let left = (size("calls.db"), size("calls.db-wal"));
    assert!(left.0 < 1 << 20 && left.1 == 0, "{left:?}");
}
