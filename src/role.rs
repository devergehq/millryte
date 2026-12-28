//! Changing what this Mac is to other Macs, with everything held still.
//!
//! As when an update changes a store: commands wait, the tools stop, the lock is held alone, `mac.json` is written, and all go on. A tool
//! learns its Mac from its start line, so one that ran on would write rows without it, or with an old one. See "Changing the role" in
//! docs/app.md.

use crate::supervisor::Supervisor;
use crate::update::hold::alone;
use crate::update::journal::{Change, Owner, Pen};
use crate::update::lock::Lock;
use crate::update::{clear, Patience};
use std::io::{Error, ErrorKind};
use std::path::Path;
use std::time::Instant;

const WHY: &str = "Stopped for a moment, for the link to another Mac";

/// Why nothing was done, for the user.
fn text(e: &Error) -> String {
    match e.kind() {
        // The journal is still the helper's.
        ErrorKind::PermissionDenied => "an update is not finished yet".into(),
        _ => e.to_string(),
    }
}

/// Runs `write` while nothing else can use the tools' data. **It writes `mac.json`, and all four tools start after it**, with what the
/// file says then. An error means that `write` was not run and that all is as before, but for the tools, which have started again.
///
/// It can take `patience.stop` and `patience.hold` together. Killed anywhere, the next start of the app clears the journal, as it does
/// for an update that had not changed anything yet, and the tools start with what is in `mac.json`.
pub fn change(
    home: &Path,
    tools: &Supervisor,
    patience: &Patience,
    write: impl FnOnce(),
) -> Result<(), String> {
    let step = |s: &str| crate::kill_here("role", s, || {});
    let pen = Pen::take(home, Owner::App).map_err(|e| text(&e))?;
    let lock = Lock::open(home).map_err(|e| text(&e))?;
    // All of them, so that every command waits. No version of a store changes, and nobody reads it here.
    let of = |tool: String| Change {
        tool,
        from: 0,
        to: 0,
    };
    let names = tools.status().tools.into_iter().map(|t| of(t.name));
    // Before the lock is asked for, or new commands would keep it out.
    if let Err(e) = pen.begin_role(&names.collect::<Vec<_>>()) {
        // Refused, because somebody else has it. What is there is theirs, also if that is another change of the role.
        let theirs = matches!(
            e.kind(),
            ErrorKind::ResourceBusy | ErrorKind::PermissionDenied | ErrorKind::InvalidData
        );
        // After any other error it can have been written all the same.
        if !theirs && pen.clear_role().is_err() {
            later(pen);
        }
        return Err(text(&e));
    }
    step("holding");
    let held = if tools.hold(patience.stop, WHY) {
        step("tools stopped");
        let l = alone(lock, Instant::now() + patience.hold);
        l.ok_or("a command was still running after 30 seconds")
    } else {
        Err("a tool could not be stopped")
    };
    if held.is_ok() {
        step("locked");
        write();
        step("written");
    }
    let cleared = pen.clear();
    step("cleared");
    let done = held.map(|lock| drop(lock.unlock()));
    tools.release();
    if let Err(e) = cleared {
        crate::tell!("millryte: the journal could not be cleared, trying again: {e}");
        later(pen);
    }
    done.map_err(Into::into)
}

/// The tools are of use meanwhile, and whoever waits for the change is told. Only the commands wait.
fn later(pen: Pen) {
    std::thread::spawn(move || clear(&pen));
}
