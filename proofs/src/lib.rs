//! What the three proofs share: a line per check, and a failing exit if any check fails.
use std::cell::Cell;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Checks {
    failed: Cell<u32>,
    run: Cell<u32>,
}

impl Checks {
    pub fn that(&self, what: &str, ok: bool) {
        self.run.set(self.run.get() + 1);
        if !ok {
            self.failed.set(self.failed.get() + 1);
        }
        println!("{}  {what}", if ok { "ok  " } else { "FAIL" });
    }

    pub fn finish(&self) -> ! {
        println!("\n{} checks, {} failed", self.run.get(), self.failed.get());
        std::process::exit(i32::from(self.failed.get() > 0))
    }
}

/// Wait up to `limit` for something to become true.
pub fn soon(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if f() {
            return true;
        }
        if start.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether a process is still running (not counting one that has ended and waits to be collected).
pub fn alive(pid: i32) -> bool {
    let out = std::process::Command::new("/bin/ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output();
    out.is_ok_and(|o| {
        let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
        !s.is_empty() && !s.starts_with('Z')
    })
}

pub fn close_on_exec(fd: i32, on: bool) {
    let r = unsafe { libc::fcntl(fd, libc::F_SETFD, if on { libc::FD_CLOEXEC } else { 0 }) };
    assert_eq!(r, 0, "fd {fd}: {}", std::io::Error::last_os_error());
}
