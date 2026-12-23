//! The menu-bar app.
//!
//! macOS runs it as a launch agent from inside its own bundle, starts it at login, and starts it again when it
//! fails. Opened by hand, it only asks macOS to do that, and ends.

mod icon;
mod layout;
mod menu;
mod service;

use millryte::config::{Config, Timing};
use millryte::links::Links;
use millryte::seal;

fn fail(why: &str) -> ! {
    eprintln!("millryte: {why}");
    // Not 0: macOS then tries again, at most every 10 seconds.
    std::process::exit(1)
}

fn table() -> Config {
    Config::in_bundle().unwrap_or_else(|e| fail(&format!("no table of tools: {e}")))
}

fn main() {
    // Before any thread, so that all of them leave these signals to the one that waits for them.
    millryte::signals::block();
    match std::env::args().nth(1).as_deref() {
        // For removing the app, and for tests.
        Some("--unregister") => match service::unregister(&table().identifier) {
            Ok(()) => return,
            Err(e) => fail(&e),
        },
        // For comparing the icon with its design.
        Some("--draw-icon") => return icon::write_png(std::env::args().nth(2)),
        _ => {}
    }
    // Before the table is read, macOS is told about this copy, or it can be sent a link: a changed table could name
    // any program.
    if let Err(e) = Config::bundle().map_or_else(|e| Err(e.to_string()), |b| seal::check(&b)) {
        // The table is only for finding the log here. It may be what was changed.
        if let Ok(config) = Config::in_bundle() {
            // For a person at a terminal, and then for the log.
            eprintln!("millryte: {e}");
            log_to_file(&config);
        }
        fail(&e);
    }
    let config = table();
    if !service::is_job(&config.identifier) {
        match service::hand_over(&config.identifier) {
            Ok(()) => return,
            Err(e) => fail(&e),
        }
    }
    millryte::app::end_on_panic();
    log_to_file(&config);
    let app = millryte::app::start(&config, Timing::default())
        .unwrap_or_else(|e| fail(&format!("could not start: {e}")));
    let tools = app.tools.clone();
    millryte::signals::on_stop(move || {
        tools.quit();
        std::process::exit(0);
    });
    let service = format!("{}.links", config.identifier);
    let links = Links::listen(&service, app.tools.clone(), Box::new(menu::open_in_browser));
    menu::run(app.tools.clone(), links)
}

/// launchd gives a job nowhere to write. Best effort: the app is worth more than its log.
fn log_to_file(config: &Config) {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::DirBuilderExt;
    let logs = config.home.join("logs");
    let _ = std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&logs);
    let open = std::fs::File::options()
        .append(true)
        .create(true)
        .open(logs.join("app.log"));
    if let Ok(f) = open {
        unsafe { libc::dup2(f.as_raw_fd(), 2) };
    }
}
