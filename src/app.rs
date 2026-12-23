//! What an app does at its start, with or without a menu.

use crate::commands;
use crate::config::{Config, Timing};
use crate::control;
use crate::status::Notice;
use crate::supervisor::Supervisor;
use crate::update::{self, Start};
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
    // Only the one app of this folder may, and before the journal is written. The tools do not need it.
    let written = commands::write(config);
    // Before any port, tool or menu (part 4).
    let id = config.identifier.clone();
    let helper = move || update::helper(&id);
    let leftovers = || update::end_leftovers(config);
    let start = update::at_start(&config.home, &helper, leftovers)?;
    let tools = Arc::new(match &start {
        Start::Go => Supervisor::start(config, timing)?,
        Start::Check => Supervisor::checking(config, timing)?,
        Start::Stay(why) => Supervisor::idle(config, why.clone()),
    });
    let home = config.home.clone();
    match start {
        Start::Go => {}
        Start::Check => {
            let tools = tools.clone();
            std::thread::spawn(move || {
                update::verdict(&home, |t| {
                    let (text, wrong) = (t.text, true);
                    tools.say(Some(Notice { text, wrong }));
                });
                tools.accept_changes();
            });
        }
        Start::Stay(why) => {
            let tools = tools.clone();
            // Once nothing is in the way any more, end with 1, and macOS starts the app afresh.
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(1));
                if !update::in_the_way(&home, &helper) {
                    std::process::exit(1);
                }
                // What the helper waits for says more than that it is there.
                let told = update::helper::told(&home).map(|t| Notice {
                    text: t.text,
                    wrong: true,
                });
                tools.say(Some(told.unwrap_or_else(|| why.clone())));
            });
        }
    }
    commands::watch(config, written, &tools);
    match control::serve(&config.home, tools.clone()) {
        // The tools and the menu do not need it. Only the `millryte` command has to wait for room.
        Err(e) if e.kind() == ErrorKind::StorageFull => {
            eprintln!("millryte: the command cannot reach the app yet, trying again: {e}");
            let (home, tools) = (config.home.clone(), tools.clone());
            std::thread::spawn(move || {
                while control::serve(&home, tools.clone()).is_err() {
                    std::thread::sleep(Duration::from_secs(1));
                }
            });
        }
        other => other?,
    }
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
