//! Which tools this app has started: `~/.millryte/started.json`. When an update is taken back, the helper ends those of the new
//! version that are left, and no other program. A tool that an agent started from the same app is not in here.

use super::store;
use serde::{Deserialize, Serialize};
use std::io::{Result, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Known by its number and by when it began, because numbers are used again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Process {
    pid: i32,
    /// Microseconds since 1970.
    began: u64,
}

impl Process {
    fn of(pid: i32) -> Option<Process> {
        let i = about(pid)?;
        let began = i.pbi_start_tvsec * 1_000_000 + i.pbi_start_tvusec;
        Some(Process { pid, began })
    }

    fn runs(&self) -> bool {
        Process::of(self.pid) == Some(*self)
    }
}

/// What macOS says about a program, if it still runs and is not another user's.
pub(super) fn about(pid: i32) -> Option<libc::proc_bsdinfo> {
    let mut i: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    let to = (&raw mut i).cast();
    let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, to, size) };
    (n == size).then_some(i)
}

/// When it began, if it still runs.
pub(super) fn began(pid: i32) -> Option<std::time::SystemTime> {
    let p = Process::of(pid)?;
    Some(std::time::UNIX_EPOCH + Duration::from_micros(p.began))
}

static TURN: Mutex<()> = Mutex::new(());

fn file(home: &Path) -> PathBuf {
    home.join("started.json")
}

fn read(home: &Path) -> Vec<Process> {
    let text = std::fs::read(file(home)).unwrap_or_default();
    serde_json::from_slice(&text).unwrap_or_default()
}

/// Best effort: without it, a tool of a version that is taken back can only be left alone.
pub fn add(home: &Path, pid: i32) {
    let _turn = TURN.lock().unwrap();
    let mut all = read(home);
    // Those that an app before this one started, and that still run, stay in it.
    all.retain(Process::runs);
    // It has ended already, or macOS does not say.
    let Some(p) = Process::of(pid) else { return };
    all.push(p);
    if let Err(e) = write(home, &all) {
        crate::tell!("millryte: a tool that was started could not be noted: {e}");
    }
}

fn write(home: &Path, all: &[Process]) -> Result<()> {
    store::folder(home)?;
    let new = home.join("started.new");
    let mut f = std::fs::File::create(&new)?;
    f.write_all(&serde_json::to_vec(all)?)?;
    std::fs::rename(new, file(home))
}

/// End those that still run: SIGTERM, and SIGKILL after `patience`. False if one is left a moment after that.
pub fn end(home: &Path, patience: Duration) -> bool {
    let all = read(home);
    for (signal, wait) in [
        (libc::SIGTERM, patience),
        (libc::SIGKILL, Duration::from_secs(2)),
    ] {
        for p in all.iter().filter(|p| p.runs()) {
            unsafe { libc::kill(p.pid, signal) };
        }
        let until = Instant::now() + wait;
        while all.iter().any(Process::runs) {
            if Instant::now() > until {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    !all.iter().any(Process::runs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command};

    fn sleeper(stubborn: bool) -> Child {
        let text = if stubborn {
            "trap '' TERM; echo; while :; do sleep 0.1; done"
        } else {
            "echo; exec sleep 600"
        };
        let mut c = Command::new("/bin/sh")
            .args(["-c", text])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // It runs, and its trap is set.
        std::io::Read::read_exact(c.stdout.as_mut().unwrap(), &mut [0]).unwrap();
        c
    }

    #[test]
    fn it_ends_what_was_started_and_nothing_else() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        let (mut mine, mut stubborn, mut other) = (sleeper(false), sleeper(true), sleeper(false));
        add(home, mine.id() as i32);
        add(home, stubborn.id() as i32);
        // The number of another program that runs now, from one that ended long ago.
        let mut all = read(home);
        assert_eq!(all.len(), 2);
        let old = Process {
            pid: other.id() as i32,
            began: 5,
        };
        all.push(old);
        write(home, &all).unwrap();
        assert!(end(home, Duration::from_millis(300)));
        assert!(!mine.wait().unwrap().success() && !stubborn.wait().unwrap().success());
        assert!(other.try_wait().unwrap().is_none(), "not ours");
        // The next one that is added clears the list.
        add(home, other.id() as i32);
        assert_eq!(read(home).len(), 1);
        other.kill().unwrap();
        other.wait().unwrap();
        assert!(end(home, Duration::ZERO));
    }

    #[test]
    fn a_file_that_cannot_be_read_ends_nobody() {
        let d = tempfile::tempdir().unwrap();
        assert!(end(d.path(), Duration::ZERO));
        std::fs::write(file(d.path()), "[{\"pid\":1").unwrap();
        assert!(end(d.path(), Duration::ZERO));
    }
}
