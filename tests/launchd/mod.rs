//! A folder for a real launchd job, with everything that the job reads and writes. It is in the home folder, not in TMPDIR:
//! launchd gives a job no access to an external drive, and a program that asks for it brings up a question on the screen.

use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// `scripts/job-folder.sh` makes it, and waits until this is dropped or the test has ended, however that ended: a test that
/// is killed drops nothing. Then it ends the job, if it is still there, and removes the folder.
pub struct JobFolder {
    pub path: PathBuf,
    pub label: String,
    keeper: Child,
}

impl JobFolder {
    pub fn new(what: &str, which: &str) -> JobFolder {
        let home = millryte::env::home();
        JobFolder::at(&home, Path::new("/bin/launchctl"), what, which)
    }

    /// The number of the test's process is in the name, so the folder is new and the job is the test's own.
    pub fn at(parent: &Path, launchctl: &Path, what: &str, which: &str) -> JobFolder {
        let which = if which.is_empty() {
            String::new()
        } else {
            format!("-{which}")
        };
        let name = format!("{what}-{}{which}", std::process::id());
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/job-folder.sh");
        let mut keeper = Command::new(script)
            .arg("keep")
            .args([parent, launchctl])
            .arg(&name)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Ctrl-C goes to the whole group of the test.
            .process_group(0)
            .spawn()
            .unwrap();
        let mut said = String::new();
        let out = keeper.stdout.take().unwrap();
        BufReader::new(out).read_line(&mut said).unwrap();
        assert_eq!(said, "made\n", "no folder for {name}");
        JobFolder {
            path: parent.join(format!("millryte-test-job-file.{name}")),
            label: format!("test.millryte.{name}"),
            keeper,
        }
    }
}

impl Drop for JobFolder {
    fn drop(&mut self) {
        drop(self.keeper.stdin.take());
        let _ = self.keeper.wait();
    }
}
