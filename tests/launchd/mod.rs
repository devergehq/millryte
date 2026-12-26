//! A folder for the file of a real launchd job. It is in the home folder, not in TMPDIR: launchd refuses a job file on a drive
//! that is mounted without owners, as external ones often are, and says only "Input/output error".

use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// Only the job's file belongs in here. What the job runs and writes stays in TMPDIR.
///
/// A process of its own makes the folder and waits until this is dropped or the test has ended, however that ended: a test that is
/// killed drops nothing. Then it removes the file, the job with this label if it is still there, and the folder.
pub struct JobFolder {
    pub path: PathBuf,
    keeper: Child,
}

// <label> <folder> <launchctl>. `rmdir`, so that nothing goes that is not known here.
const KEEPER: &str = r#"
trap '' INT TERM HUP
mkdir "${2:?}" || exit 1
echo made
read -r _
rm -f "${2:?}/${1:?}.plist" "${2:?}/.${1:?}.new"
job="gui/$(id -u)/${1:?}"
"$3" bootout "$job" >/dev/null 2>&1
n=0
while [ $n -lt 100 ] && "$3" print "$job" >/dev/null 2>&1; do n=$((n + 1)); sleep 0.2; done
rmdir "${2:?}"
"#;

impl JobFolder {
    pub fn new(label: &str) -> JobFolder {
        JobFolder::at(&millryte::env::home(), label, Path::new("/bin/launchctl"))
    }

    /// `label` has the number of the test's process in it, so the folder is new and the job is the test's own.
    pub fn at(parent: &Path, label: &str, launchctl: &Path) -> JobFolder {
        assert!(label.starts_with("test.millryte."), "{label}");
        let path = parent.join(format!("millryte-test-job-file.{label}"));
        let mut keeper = Command::new("/bin/sh")
            .args(["-c", KEEPER, "keeper", label])
            .args([&path, launchctl])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Ctrl-C goes to the whole group of the test.
            .process_group(0)
            .spawn()
            .unwrap();
        let mut said = String::new();
        let out = keeper.stdout.take().unwrap();
        BufReader::new(out).read_line(&mut said).unwrap();
        assert_eq!(said, "made\n", "no folder {}", path.display());
        JobFolder { path, keeper }
    }
}

impl Drop for JobFolder {
    fn drop(&mut self) {
        drop(self.keeper.stdin.take());
        let _ = self.keeper.wait();
    }
}
