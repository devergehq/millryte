//! What an app does at its start, with or without a menu.

use crate::config::{Config, Timing};
use crate::control;
use crate::spawn;
use crate::supervisor::Supervisor;
use crate::update::{self, Start};
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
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
    // Before any port, tool or menu (part 4).
    let job = format!(
        "gui/{}/{}",
        unsafe { libc::getuid() },
        update::helper_job(&config.identifier)
    );
    let working = move || {
        let ctl = Path::new("/bin/launchctl");
        spawn::output(ctl, &["print", &job], Duration::from_secs(5)).is_some()
    };
    let tools = Arc::new(match update::at_start(&config.home, &working)? {
        Start::Go => Supervisor::start(config, timing)?,
        Start::Stay(why) => {
            let home = config.home.clone();
            // Once nothing is in the way any more, end with 1, and macOS starts the app afresh.
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(1));
                if update::stay(&home, || true).is_none() {
                    std::process::exit(1);
                }
            });
            Supervisor::idle(config, why)
        }
    });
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
