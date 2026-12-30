//! No more than 40 test processes may run at once, whichever test files run side by side. A test takes as many as it needs before it
//! starts programs, and gives them back when they have ended.

use std::cell::Cell;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Fewer than 40, because the test programs themselves count, too. It is the same on a small Mac: most of these programs wait, and with
/// half as many, GitHub's Mac with three cores needed much longer.
const ALL: usize = 30;

/// Where tests put their folders: on the disk that `scripts/test.sh` names, or in TMPDIR, or in /tmp if that is not set.
///
/// macOS allows 103 bytes for the path of a socket. The longest here is `<this>/.tmpXXXXXX/.millryte/test-allele.sock`, and `scripts/test.sh`
/// makes a folder of 64 in the TMPDIR of macOS.
#[allow(dead_code)]
pub fn short() -> PathBuf {
    let set = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    let at = set("MILLRYTE_TEST_DIR").or_else(|| set("TMPDIR"));
    let at = at.map_or("/tmp".into(), PathBuf::from);
    let long = at.as_os_str().len();
    assert!(
        long <= 65,
        "{} has {long} bytes, and the sockets of the tests allow 65. Set TMPDIR to a shorter folder.",
        at.display()
    );
    at
}

/// In a terminal, a program may have 256 files open. The tests in one file, side by side, come close to that.
fn many_files() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let mut l: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) == 0 && l.rlim_cur < 2048 {
            l.rlim_cur = l.rlim_max.min(2048);
            libc::setrlimit(libc::RLIMIT_NOFILE, &l);
        }
    });
}

thread_local! { static HAS: Cell<bool> = const { Cell::new(false) }; }

/// Each is a locked file. The lock ends with the process, however that ends.
pub struct Budget {
    files: Vec<File>,
}

impl Budget {
    /// Waits until so many are free. A test that has some gets no more, and what it starts next runs on those: two tests that each have
    /// half of what they need would wait for each other.
    pub fn take(n: usize) -> Budget {
        assert!(n <= 12, "too much for one test");
        if HAS.replace(true) {
            return Budget { files: vec![] };
        }
        many_files();
        let at = Path::new(env!("CARGO_TARGET_TMPDIR")).join("budget");
        std::fs::create_dir_all(&at).unwrap();
        let open = |name: String| {
            let mut how = File::options();
            how.create(true).truncate(false).write(true);
            how.open(at.join(name)).unwrap()
        };
        // One after the other: two that each have half of what they need would wait for ever.
        let door = open("door".into());
        door.lock().unwrap();
        let mut files = vec![];
        loop {
            for i in 0..ALL {
                if files.len() == n {
                    return Budget { files };
                }
                let f = open(i.to_string());
                // A second lock on one that is ours is refused, too.
                if f.try_lock().is_ok() {
                    files.push(f);
                }
            }
            if files.len() < n {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

impl Drop for Budget {
    fn drop(&mut self) {
        if !self.files.is_empty() {
            HAS.set(false);
        }
    }
}

/// The homes whose `GoesOn` is gone. A test can fail before its other thread is at the pipe, and then none may be made any more: that
/// thread would wait for ever, and the test with it.
#[allow(dead_code)]
static GONE_ON: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

/// From here on whoever writes the journal waits, until a `GoesOn` is dropped. For a look at what is so just before that: opening a pipe
/// to write waits until somebody reads it.
#[allow(dead_code)]
pub fn the_journal_waits(home: &std::path::Path) {
    use std::os::unix::ffi::OsStrExt;
    let gone_on = GONE_ON.lock().unwrap_or_else(|e| e.into_inner());
    if gone_on.iter().any(|h| h == home) {
        return;
    }
    let at = home.join("journal.new");
    let at = std::ffi::CString::new(at.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(at.as_ptr(), 0o600) }, 0);
}

/// Whether the pipe is there. An ordinary `journal.new` is there for a moment at each write.
#[allow(dead_code)]
pub fn the_journal_is_stuck(home: &std::path::Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    let at = std::fs::symlink_metadata(home.join("journal.new"));
    at.is_ok_and(|m| m.file_type().is_fifo())
}

#[allow(dead_code)]
pub struct GoesOn<'a>(pub &'a std::path::Path);

impl Drop for GoesOn<'_> {
    /// Also when a test fails, or that thread would wait for ever. The write that has waited fails, and the next one works.
    fn drop(&mut self) {
        use std::os::unix::fs::OpenOptionsExt;
        let mut gone_on = GONE_ON.lock().unwrap_or_else(|e| e.into_inner());
        gone_on.push(self.0.into());
        // Away first: a pipe must never take the journal's place.
        let away = self.0.join("journal.pipe");
        if the_journal_is_stuck(self.0)
            && std::fs::rename(self.0.join("journal.new"), &away).is_ok()
        {
            let mut read = std::fs::File::options();
            let pipe = read.read(true).custom_flags(libc::O_NONBLOCK).open(&away);
            // Open for good: closed again, it could be missed by a thread that wakes late.
            std::mem::forget(pipe);
        }
    }
}
