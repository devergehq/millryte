//! The program behind `drafting-desk`, `review-desk`, `floor` and `rulebook`: it becomes that tool, in the version that
//! is in the app now, and keeps it out of an update's way until then. See "The launcher" in docs/tool-agreement.md.
//!
//! It lives outside the app, so it may be one version older or newer than the app. It starts with every command, so it
//! takes in only the few files it needs, and neither SQLite nor AppKit.
//!
//! Behind `millryte` it is an agent's connection to all of them, or becomes the app's own command.
//!
//! On a Mac that has joined another one it sends the command there: `launcher/joined.rs`, and docs/mac-agreement.md. On every other Mac all
//! that is new is one look for `mac.json`.

#[path = "../across/asks.rs"]
mod asks;
#[path = "launcher/export.rs"]
mod export;
#[path = "launcher/far.rs"]
mod far;
#[path = "launcher/figures.rs"]
mod figures;
#[path = "launcher/files.rs"]
mod files;
#[path = "launcher/joined.rs"]
mod joined;
#[allow(dead_code)]
#[path = "../update/journal.rs"]
mod journal;
#[allow(dead_code)]
#[path = "../across/list.rs"]
mod list;
#[allow(dead_code)]
#[path = "../update/lock.rs"]
mod lock;
#[path = "launcher/mac.rs"]
mod mac;
#[path = "launcher/mcp.rs"]
mod mcp;
#[path = "../say.rs"]
mod say;
#[path = "../across/socket.rs"]
mod socket;
#[allow(dead_code)]
#[path = "../link/speaks.rs"]
mod speaks;
#[path = "launcher/theirs.rs"]
mod theirs;
#[path = "launcher/words.rs"]
mod words;

use journal::Commands;
use lock::Lock;
use mac::Role;
use std::ffi::{CString, OsStr, OsString};
use std::fs::File;
use std::io::{Error, ErrorKind, IsTerminal};
use std::os::fd::{AsFd, AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const TOOLS: [&str; 4] = ["drafting-desk", "review-desk", "floor", "rulebook"];

/// The app's own command, and the connection to every tool. No tool itself.
const OURS: &str = "millryte";

/// Who calls, for a tool on the Mac with the records: part 2 of docs/mac-agreement.md.
const CALLER: &str = "MILLRYTE_CALLER";

const WRONG_USE: i32 = 64;
const NO_APP: i32 = 69;
const TRY_AGAIN: i32 = 75;

fn fail(name: &str, code: i32, why: &str) -> ! {
    crate::tell!("{name}: {why}");
    std::process::exit(code)
}

fn main() {
    let start = Instant::now();
    let home = home();
    // Before any file is opened, or one could land on a stale number and match.
    let handed = lock::handed_on(&home).then(|| {
        let fd = std::env::var(lock::FD).ok().and_then(|v| v.parse().ok());
        unsafe { File::from_raw_fd(fd.expect("it was just looked at")) }
    });
    let name = name();
    if is_mcp(name) {
        // Closed and never unlocked. Open for as long as the session lives, it would keep every update out.
        drop(handed);
        mcp::serve(name, home)
    }
    let asks = name == OURS && std::env::args_os().nth(1).is_some_and(|a| a == "call");
    // Then there is no update either, and nothing to wait for.
    if app(&home).is_err() {
        let mut why = never_opened(&home);
        if asks {
            // That would be heard about the call, which can have been done.
            why = why.replace(" Nothing was done.", "");
        }
        fail(name, NO_APP, &why)
    }
    if name == OURS {
        // It opens no store, and `millryte status` is what one asks during an update.
        drop(handed);
        if asks {
            if let Ok(Role::Joined(there)) = mac::role(&home, name) {
                joined::look_up(&home, &there)
            }
        }
        become_it(name, &home, None)
    }
    let (lock, swaps, handed) = wait(name, &home, handed);
    // Under the lock: the role changes only while nobody has it.
    match mac::role(&home, name) {
        // One that was handed the lock was started by a tool, which says for whom.
        Ok(Role::Normal) if handed => {}
        Ok(Role::Normal) => std::env::remove_var(CALLER),
        Ok(Role::Records(_)) if handed && std::env::var_os(CALLER).is_some() => {}
        Ok(Role::Records(this)) => std::env::set_var(CALLER, this.caller()),
        Ok(Role::Joined(there)) => joined::run(name, &home, &there, (lock, swaps), start),
        Err(why) => {
            let args: Vec<_> = std::env::args_os().skip(1).collect();
            let args: Vec<_> = args.iter().map(|a| a.to_string_lossy().into()).collect();
            joined::fail(name, &args, &far::no_role(why))
        }
    }
    become_it(name, &home, Some((lock, swaps)))
}

/// Where the app is. It writes this link at its start.
fn app(home: &Path) -> std::io::Result<PathBuf> {
    let start = std::time::Instant::now();
    loop {
        match std::fs::read_link(home.join("app")) {
            // On macOS this can fail with "Invalid argument" at the moment when the app puts a new link in its place.
            Err(e) if e.kind() != std::io::ErrorKind::NotFound && start.elapsed().as_secs() < 1 => {
                std::thread::sleep(std::time::Duration::from_millis(5))
            }
            other => return other,
        }
    }
}

/// An agent's connection to a tool, which lives as long as its session.
fn is_mcp(name: &str) -> bool {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    // Every other option goes to the server. Help would not be an answer that a session can read.
    ["floor", "rulebook", OURS].contains(&name)
        && first.is_some_and(|a| a == "mcp")
        && !args.any(|a| a == "--help" || a == "-h")
}

fn never_opened(home: &Path) -> String {
    format!(
        "Millryte has not been opened yet, or HOME is another folder here: nothing in {}. Nothing was done. Open Millryte once.",
        home.display()
    )
}

fn lock_cannot_be_opened(home: &Path, e: &Error) -> String {
    let at = home.join("lock");
    let at = at.display();
    format!("{at} cannot be opened: {e}. Nothing was done.")
}

/// Why commands still had to wait when the time was up.
fn waited(home: &Path) -> String {
    match journal::read(home) {
        Ok(_) => "The update of Millryte is not finished. Nothing was done. Open Millryte, then try again.",
        Err(_) => "Millryte cannot tell whether an update is running. Nothing was done. Open Millryte: its menu says what to do.",
    }
    .into()
}

fn cannot_be_started(app: &Path, program: &Path, e: &Error) -> String {
    if app.is_dir() {
        let at = program.display();
        format!("{at} cannot be started: {e}. Nothing was done. Install Millryte again.")
    } else {
        let at = app.display();
        format!(
            "Millryte is not at {at}. Nothing was done. Open Millryte once, or install it again."
        )
    }
}

/// `MILLRYTE_HOME` moves the folder, in safe mode only.
fn home() -> PathBuf {
    let set = std::env::var_os("MILLRYTE_HOME").filter(|v| !v.is_empty());
    match set.filter(|_| safe_mode()) {
        Some(h) => h.into(),
        None => std::env::home_dir().unwrap_or_default().join(".millryte"),
    }
}

fn safe_mode() -> bool {
    std::env::var_os("MILLRYTE_SAFE_MODE").is_some_and(|v| !v.is_empty() && v != "0")
}

/// The name of the link it was started by, from macOS. The caller can set the first argument to anything.
fn name() -> &'static str {
    let me = std::env::current_exe().unwrap_or_default();
    let me = me.file_name().unwrap_or(OsStr::new("launcher"));
    match TOOLS
        .into_iter()
        .chain([OURS])
        .find(|t| me.eq_ignore_ascii_case(t))
    {
        Some(t) => t,
        None => {
            let why = format!(
                "this starts what its link is named after, and that can only be {} or {OURS}",
                TOOLS.join(", ")
            );
            fail(&me.to_string_lossy(), WRONG_USE, &why)
        }
    }
}

fn patience(seconds: u64) -> Duration {
    // Shorter in a test. Not in the program that ships.
    if cfg!(debug_assertions) {
        if let Some(ms) = std::env::var("LAUNCHER_PATIENCE_MS")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            return Duration::from_millis(ms);
        }
    }
    Duration::from_secs(seconds)
}

/// The shared lock, how often the app had been swapped when it was taken, and whether one that holds it had handed it on.
fn wait(name: &str, home: &Path, mut handed: Option<File>) -> (Lock, u64, bool) {
    let lock =
        Lock::open(home).unwrap_or_else(|e| fail(name, NO_APP, &lock_cannot_be_opened(home, &e)));
    // Time that the Mac sleeps does not count.
    let start = Instant::now();
    let mut told = !std::io::stderr().is_terminal();
    loop {
        // Not even a try while the journal says no, or many waiting commands would be in the updater's way.
        if handed.is_some() || matches!(journal::commands(home), Commands::Run(_)) {
            let mine = lock.try_shared();
            // Its own now, or the handed one is not held either. Closed and never unlocked: that would take the lock from
            // the one that handed it on. Left open, the tool would not know of it, and a program that the tool leaves
            // behind would keep updates out.
            let was_handed = handed.take().is_some();
            if mine {
                // Read under the lock. Before it, the answer could be out of date by now.
                match journal::commands(home) {
                    Commands::Run(swaps) => return (lock, swaps, was_handed),
                    Commands::Wait => {
                        if let Some(swaps) = was_handed.then(|| known(home)).flatten() {
                            return (lock, swaps, true);
                        }
                    }
                }
                lock.unlock();
            }
        }
        if start.elapsed() >= patience(60) {
            fail(name, TRY_AGAIN, &waited(home))
        }
        if !told && start.elapsed() >= Duration::from_secs(1) {
            // For a person only. An agent often reads both outputs as one, and expects JSON.
            crate::tell!("{name}: waiting for an update of Millryte, for up to a minute");
            told = true;
        }
        std::thread::sleep(lock::TRY);
    }
}

/// The number of swaps for a command that runs although others wait: the journal's, or that of the one that started it.
fn known(home: &Path) -> Option<u64> {
    let read = journal::read(home).ok().map(|j| j.swaps);
    read.or_else(|| std::env::var("MILLRYTE_SWAPS").ok()?.parse().ok())
}

fn become_it(name: &str, home: &Path, held: Option<(Lock, u64)>) -> ! {
    let fd = held.as_ref().map(|(lock, _)| lock.as_fd().as_raw_fd());
    if let (Some(fd), Some((_, swaps))) = (fd, &held) {
        std::env::set_var(lock::FD, fd.to_string());
        std::env::set_var("MILLRYTE_SWAPS", swaps.to_string());
    } else {
        std::env::remove_var(lock::FD);
        std::env::remove_var("MILLRYTE_SWAPS");
    }
    let text = |s: OsString| CString::new(s.into_vec()).expect("no NUL in what macOS gave");
    let args: Vec<CString> = std::env::args_os().map(text).collect();
    let mut args: Vec<_> = args.iter().map(|a| a.as_ptr()).collect();
    args.push(std::ptr::null());
    let start = Instant::now();
    loop {
        // Under the lock: another app may have been opened while this waited.
        let Ok(app) = app(home) else {
            fail(name, NO_APP, &never_opened(home))
        };
        let program = app.join("Contents/Helpers").join(name);
        let path = text(program.clone().into());
        // One call with a full path, so it is wholly the one version or the other while the app is exchanged. Not
        // std's exec, which also changes which signals are blocked.
        let e = unsafe {
            if let Some(fd) = fd {
                libc::fcntl(fd, libc::F_SETFD, 0);
            }
            libc::execv(path.as_ptr(), args.as_ptr());
            Error::last_os_error()
        };
        // The app may just be changing places.
        if e.kind() != ErrorKind::NotFound || start.elapsed() > Duration::from_secs(1) {
            fail(name, NO_APP, &cannot_be_started(&app, &program, &e))
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
