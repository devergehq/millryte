//! Changing what this Mac is to other Macs, with everything held still.
//!
//! As when an update changes a store: commands wait, the tools stop, the lock is held alone, `mac.json` is written, and all go on. A tool
//! learns its Mac from its start line, so one that ran on would write rows without it, or with an old one. See "Changing the role" in
//! docs/app.md.

use crate::supervisor::Supervisor;
use crate::update::hold::alone;
use crate::update::journal::{Change, Owner, Pen};
use crate::update::lock::{Alone, Lock};
use crate::update::{clear, Patience};
use std::io::{Error, ErrorKind};
use std::path::Path;
use std::time::Instant;

pub(crate) const WHY: &str = "Stopped for a moment, for the link to another Mac";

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
    let until = Instant::now() + patience.stop + patience.hold;
    held(home, tools, patience, until, |_| {
        write();
        Ok(())
    })
}

/// The same for whoever needs the lock while all is still, such as to look who has a store open: see `own`. An error of `f` is passed on.
/// Not begun any more after `until`. How long `f` takes is up to it.
pub(crate) fn held<T>(
    home: &Path,
    tools: &Supervisor,
    patience: &Patience,
    until: Instant,
    f: impl FnOnce(&Alone) -> Result<T, String>,
) -> Result<T, String> {
    let left = || until.saturating_duration_since(Instant::now());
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
        // It can have been written all the same. If it was refused, what is there is somebody else's, and stays.
        if pen.clear_mine().is_err() {
            later(pen);
        }
        return Err(text(&e));
    }
    step("holding");
    let held = if tools.hold(patience.stop.min(left()), WHY) {
        step("tools stopped");
        let l = alone(lock, Instant::now() + patience.hold.min(left()));
        l.ok_or("a command was still running after 30 seconds")
    } else {
        Err("a tool could not be stopped")
    };
    let done = held.map(|lock| {
        step("locked");
        let done = f(&lock);
        step("written");
        (lock, done)
    });
    // Before the journal is clear. From then on an update can hold them, and this would let them go in the middle of it.
    tools.release();
    let cleared = pen.clear_mine();
    step("cleared");
    let done = done.map(|(lock, done)| {
        drop(lock.unlock());
        done
    });
    if let Err(e) = cleared {
        crate::tell!("millryte: the journal could not be cleared, trying again: {e}");
        later(pen);
    }
    done?
}

/// The tools are of use meanwhile, and whoever waits for the change is told. Only the commands wait.
fn later(pen: Pen) {
    std::thread::spawn(move || clear(&pen));
}
