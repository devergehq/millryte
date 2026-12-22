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
    Act { act: Act, tool: String },
}

/// Every request is answered with the state of all tools, or with why not.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Status(Status),
    Error(String),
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
        Ok(Ask::Status) => Answer::Status(s.status()),
        Ok(Ask::Act { act, tool }) => {
            if s.act(&tool, act) {
                Answer::Status(s.status())
            } else {
                Answer::Error(format!("there is no tool named {tool}"))
            }
        }
        Err(e) => Answer::Error(format!("not understood: {e}")),
    };
    let _ = writeln!(c, "{}", serde_json::to_string(&a).unwrap_or_default());
}

/// Ask the app that runs in this folder.
pub fn ask(home: &Path, a: &Ask) -> Result<Status> {
    let mut c = UnixStream::connect(socket(home)).map_err(|e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
            Error::new(ErrorKind::NotConnected, "Millryte is not running")
        }
        _ => e,
    })?;
    c.set_read_timeout(Some(Duration::from_secs(10)))?;
    writeln!(c, "{}", serde_json::to_string(a)?)?;
    let mut line = String::new();
    BufReader::new(c).read_line(&mut line)?;
    match serde_json::from_str(&line)? {
        Answer::Status(s) => Ok(s),
        Answer::Error(e) => Err(Error::new(ErrorKind::InvalidInput, e)),
    }
}
