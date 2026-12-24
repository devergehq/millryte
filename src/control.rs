//! How the `millryte` command talks to the app: one line of JSON each way, over a socket in the app's folder that
//! only this user can open.

use crate::status::Status;
use crate::supervisor::{Act, Supervisor};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Result, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "do")]
pub enum Ask {
    Status,
    Act {
        act: Act,
        tool: String,
    },
    /// A new version, in this folder of `update::offers`.
    Update {
        folder: String,
    },
    /// Look for a new version now.
    Check,
}

/// Every request is answered with the state of all tools, or with why not.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Status(Box<Status>),
    Error(String),
    /// About a new version.
    Said {
        accepted: bool,
        text: String,
    },
}

fn socket(home: &Path) -> PathBuf {
    home.join("app.sock")
}

/// Answer from now on. The caller must be the only app in this folder.
pub fn serve(home: &Path, s: Arc<Supervisor>) -> Result<()> {
    let at = socket(home);
    match std::fs::remove_file(&at) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let l = UnixListener::bind(&at)?;
    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o600))?;
    std::thread::spawn(move || {
        for c in l.incoming() {
            match c {
                Ok(c) => {
                    let s = s.clone();
                    std::thread::spawn(move || one(c, &s));
                }
                // Out of files, for example. Do not spin.
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    });
    Ok(())
}

fn one(mut c: UnixStream, s: &Supervisor) {
    let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = c.set_write_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    if BufReader::new(&c).take(4096).read_line(&mut line).is_err() {
        return;
    }
    let a = match serde_json::from_str(&line) {
        Ok(Ask::Status) => Answer::Status(Box::new(s.status())),
        Ok(Ask::Act { act, tool }) => {
            if s.act(&tool, act) {
                Answer::Status(Box::new(s.status()))
            } else {
                Answer::Error(format!("there is no tool named {tool}"))
            }
        }
        Ok(Ask::Update { folder }) => said(s.file(&folder)),
        Ok(Ask::Check) => said(s.check()),
        Err(e) => Answer::Error(format!("not understood: {e}")),
    };
    let _ = writeln!(c, "{}", serde_json::to_string(&a).unwrap_or_default());
}

fn said(s: std::result::Result<String, String>) -> Answer {
    let accepted = s.is_ok();
    let (Ok(text) | Err(text)) = s;
    Answer::Said { accepted, text }
}

/// Ask the app that runs in this folder.
pub fn ask(home: &Path, a: &Ask) -> Result<Status> {
    match exchange(home, a, Duration::from_secs(10))? {
        Answer::Status(s) => Ok(*s),
        Answer::Error(e) => Err(Error::new(ErrorKind::InvalidInput, e)),
        Answer::Said { text, .. } => Err(Error::other(text)),
    }
}

/// Hand it a new version. The app checks it first, and an update that is being tried has to end, which can take minutes.
pub fn hand_over(home: &Path, folder: &str) -> Result<(bool, String)> {
    let folder = folder.into();
    long(home, &Ask::Update { folder }, 15)
}

/// Have it look for a new version. A download can take half an hour, and a look that is going on ends first.
pub fn check(home: &Path) -> Result<(bool, String)> {
    long(home, &Ask::Check, 65)
}

fn long(home: &Path, a: &Ask, minutes: u64) -> Result<(bool, String)> {
    match exchange(home, a, Duration::from_secs(minutes * 60))? {
        Answer::Said { accepted, text } => Ok((accepted, text)),
        _ => Err(Error::other("another answer than expected")),
    }
}

fn exchange(home: &Path, a: &Ask, limit: Duration) -> Result<Answer> {
    let mut c = UnixStream::connect(socket(home)).map_err(|e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
            Error::new(ErrorKind::NotConnected, "Millryte is not running")
        }
        _ => e,
    })?;
    c.set_read_timeout(Some(limit))?;
    writeln!(c, "{}", serde_json::to_string(a)?)?;
    let mut line = String::new();
    BufReader::new(c).read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}
