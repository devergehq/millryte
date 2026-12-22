//! What an app does at its start, with or without a menu.

use crate::config::{Config, Timing};
use crate::control;
use crate::supervisor::Supervisor;
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::unix::fs::DirBuilderExt;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A running app. Its lock is let go of when the process ends, however it ends.
pub struct App {
    pub tools: Arc<Supervisor>,
    _only_one: File,
}

pub fn start(config: &Config, timing: Timing) -> Result<App> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&config.home)?;
    // Not `lock`, which belongs to updates and commands (part 4).
    let only_one = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(config.home.join("app.lock"))?;
    // An app that is just ending may still have it.
    let until = Instant::now() + Duration::from_secs(5);
    while only_one.try_lock().is_err() {
        if Instant::now() > until {
            return Err(Error::new(
                ErrorKind::AddrInUse,
                "Millryte is already running",
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // DEV-1647: the journal is read here, before any port, tool or menu.
    let tools = Arc::new(Supervisor::start(config, timing)?);
    control::serve(&config.home, tools.clone())?;
    Ok(App {
        tools,
        _only_one: only_one,
    })
}

/// A thread that panics would leave its tool with nobody looking after it. End the whole app instead: macOS
/// starts it again, and the tools with it.
pub fn end_on_panic() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        usual(p);
        std::process::abort();
    }));
}
