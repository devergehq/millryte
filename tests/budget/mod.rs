//! No more than 40 test processes may run at once, whichever test files run side by side. A test takes as many as it needs before it
//! starts programs, and gives them back when they have ended.

use std::cell::Cell;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Fewer than 40, because the test programs themselves count, too. On a small Mac it is less, or everything there is late.
fn all() -> usize {
    let cores = std::thread::available_parallelism().map_or(4, usize::from);
    (cores * 4).clamp(16, 30)
}

/// Where tests put their folders. The path of a socket must be short, and the usual temporary folder is not. `scripts/test.sh` names
/// another disk here.
#[allow(dead_code)]
pub fn short() -> PathBuf {
    std::env::var_os("MILLRYTE_TEST_DIR").map_or("/tmp".into(), PathBuf::from)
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
        assert!(n <= 12, "a small Mac has no more");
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
            for i in 0..all() {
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
