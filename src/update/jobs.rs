//! What an update needs from macOS's service manager, launchd: the app is a job of it, and so is the helper. Behind a trait,
//! so that tests can play it.

use crate::spawn::{self, Exit};
use std::io::{Error, ErrorKind, Result, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// launchd says this for a job that it does not have. It has other codes for what it could not find out.
const NO_SUCH_JOB: i32 = 113;
const PATIENCE: Duration = Duration::from_secs(5);
const AGAIN: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// There is no such job, so no process of it either.
    Gone,
    /// There is one, with its process if it runs. **Also said of a job whose program was deleted**, so a job without a
    /// process may never get one.
    There(Option<i32>),
    /// No clear answer. Never taken for `Gone`: a helper may be taking the journal over at this moment.
    Unknown,
}

/// A program that runs at once and at every login, and again when it ends with anything but 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub label: String,
    pub program: PathBuf,
    pub args: Vec<String>,
}

pub trait Jobs: Sync {
    fn find(&self, label: &str) -> Found;
    /// An error if there is a job with this label already, or if the user has switched it off.
    fn add(&self, job: &Job) -> Result<()>;
    /// Start it, and end it first if it runs. An error if there is no such job.
    fn restart(&self, label: &str) -> Result<()>;
    /// Its file first and then the job, so that it is not back at the next login. The job's process is ended. No error if
    /// there is no such job. The job can be there a little longer: `removed` waits for that.
    fn remove(&self, label: &str) -> Result<()>;
    /// Whether macOS says that the user has switched it off. False also when it does not say.
    fn off(&self, _label: &str) -> bool {
        false
    }
}

/// Remove it, and wait until macOS says that it is gone.
pub fn removed(jobs: &dyn Jobs, label: &str, limit: Duration) -> Result<()> {
    let end = Instant::now() + limit;
    jobs.remove(label)?;
    loop {
        match jobs.find(label) {
            Found::Gone => return Ok(()),
            _ if Instant::now() >= end => {
                let text = format!("macOS does not say that {label} is gone");
                return Err(Error::new(ErrorKind::TimedOut, text));
            }
            _ => std::thread::sleep(AGAIN),
        }
    }
}

/// The real one, for the user who is logged in.
pub struct Launchd {
    /// Where the files of added jobs go. `~/Library/LaunchAgents`, or they are not there after the next login.
    pub files: PathBuf,
}

impl Launchd {
    fn file(&self, label: &str) -> PathBuf {
        self.files.join(format!("{label}.plist"))
    }
}

/// In a list with lines such as `"au.com.deverge.millryte" => disabled`. Older ones say `true`.
fn says_off(list: &str, label: &str) -> bool {
    let start = format!("\"{label}\" => ");
    let said = list.lines().find_map(|l| l.trim().strip_prefix(&start));
    matches!(said, Some("disabled" | "true"))
}

fn domain() -> String {
    format!("gui/{}", unsafe { libc::getuid() })
}

fn launchctl(args: &[&str]) -> Option<(Exit, String)> {
    #[cfg(debug_assertions)]
    if let Some(played) = std::env::var_os("MILLRYTE_TEST_LAUNCHCTL") {
        return spawn::run(Path::new(&played), args, PATIENCE, || {});
    }
    spawn::run(Path::new("/bin/launchctl"), args, PATIENCE, || {})
}

/// macOS itself said no. Anything else, such as a file that cannot be written, is another error.
#[derive(Debug)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

pub fn refused(e: &Error) -> bool {
    e.get_ref().is_some_and(|e| e.is::<Refused>())
}

fn asked(args: &[&str]) -> Result<()> {
    match launchctl(args) {
        Some((Exit::Code(0), _)) => Ok(()),
        Some((Exit::Code(NO_SUCH_JOB), _)) => {
            Err(Error::new(ErrorKind::NotFound, "macOS has no such job"))
        }
        Some((e, _)) => Err(Error::other(Refused(format!(
            "launchctl {} did not work: {e:?}",
            args[0]
        )))),
        None => Err(Error::new(
            ErrorKind::TimedOut,
            format!("launchctl {} gave no answer", args[0]),
        )),
    }
}

/// Only the job's own line. What is nested deeper belongs to something else.
fn pid(about: &str) -> Option<i32> {
    about
        .lines()
        .find_map(|l| l.strip_prefix("\tpid = "))?
        .trim()
        .parse()
        .ok()
}

impl Jobs for Launchd {
    fn find(&self, label: &str) -> Found {
        match launchctl(&["print", &format!("{}/{label}", domain())]) {
            Some((Exit::Code(0), about)) => Found::There(pid(&about)),
            Some((Exit::Code(NO_SUCH_JOB), _)) => Found::Gone,
            _ => Found::Unknown,
        }
    }

    fn add(&self, job: &Job) -> Result<()> {
        // Its file is the running job's own, and is not written over.
        if self.find(&job.label) != Found::Gone {
            let text = format!("macOS may still have a job {}", job.label);
            return Err(Error::new(ErrorKind::AlreadyExists, text));
        }
        std::fs::create_dir_all(&self.files)?;
        let (file, new) = (
            self.file(&job.label),
            self.files.join(format!(".{}.new", job.label)),
        );
        let mut f = std::fs::File::create(&new)?;
        f.write_all(plist(job)?.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&new, &file)?;
        std::fs::File::open(&self.files)?.sync_all()?;
        let path = file
            .to_str()
            .ok_or_else(|| Error::other("a path that is not UTF-8"))?;
        asked(&["bootstrap", &domain(), path])
    }

    fn off(&self, label: &str) -> bool {
        match launchctl(&["print-disabled", &domain()]) {
            Some((Exit::Code(0), text)) => says_off(&text, label),
            _ => false,
        }
    }

    fn restart(&self, label: &str) -> Result<()> {
        asked(&["kickstart", "-k", &format!("{}/{label}", domain())])
    }

    fn remove(&self, label: &str) -> Result<()> {
        match std::fs::remove_file(self.file(label)) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        match self.find(label) {
            Found::Gone => Ok(()),
            // What it answers does not say whether the job is gone. `removed` asks for that.
            _ => {
                let _ = launchctl(&["bootout", &format!("{}/{label}", domain())]);
                Ok(())
            }
        }
    }
}

fn plist(job: &Job) -> Result<String> {
    let program = job
        .program
        .to_str()
        .ok_or_else(|| Error::other("a path that is not UTF-8"))?;
    let xml = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let all: String = std::iter::once(program)
        .chain(job.args.iter().map(String::as_str))
        .map(|a| format!("<string>{}</string>", xml(a)))
        .collect();
    // So that macOS lists the helper under the app's name.
    let app = job
        .label
        .strip_suffix(".helper")
        .map_or(String::new(), |a| {
            format!(
                "<key>AssociatedBundleIdentifiers</key><string>{}</string>\n",
                xml(a)
            )
        });
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{}</string>
<key>ProgramArguments</key><array>{all}</array>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
<key>ThrottleInterval</key><integer>1</integer>
{app}</dict></plist>
"#,
        xml(&job.label)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_job_that_macos_lists_as_off_is_off() {
        let list = "disabled services = {\n\t\"a.b\" => disabled\n\t\"a.b.c\" => enabled\n\t\"old\" => true\n}\n";
        assert!(says_off(list, "a.b") && says_off(list, "old"));
        assert!(!says_off(list, "a.b.c") && !says_off(list, "a") && !says_off("", "a.b"));
    }

    #[test]
    fn the_process_is_the_jobs_own() {
        let about =
            "gui/501/x = {\n\tstate = running\n\tspawn = {\n\t\tpid = 7\n\t}\n\tpid = 42\n}\n";
        assert_eq!(pid(about), Some(42));
        assert_eq!(
            pid("gui/501/x = {\n\tstate = waiting\n\t\tpid = 7\n}"),
            None
        );
    }

    #[test]
    fn a_job_file_is_one_that_macos_reads() {
        let d = tempfile::tempdir().unwrap();
        let job = Job {
            label: "test.a".into(),
            program: "/a & b/<helper>".into(),
            args: vec!["--home".into(), "/x y".into()],
        };
        let f = d.path().join("a.plist");
        std::fs::write(&f, plist(&job).unwrap()).unwrap();
        let args = ["-extract", "ProgramArguments", "json", "-o", "-"];
        let mut all = args.to_vec();
        all.push(f.to_str().unwrap());
        let (e, out) = spawn::run(Path::new("/usr/bin/plutil"), &all, PATIENCE, || {}).unwrap();
        assert_eq!(e, Exit::Code(0));
        let got: Vec<String> = serde_json::from_str(&out).unwrap();
        assert_eq!(got, ["/a & b/<helper>", "--home", "/x y"]);
    }
}
