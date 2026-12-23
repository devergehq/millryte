//! The menu-bar app.
//!
//! macOS runs it as a launch agent from inside its own bundle, starts it at login, and starts it again when it
//! fails. Opened by hand, it only asks macOS to do that, and ends.

mod ask;
mod icon;
mod layout;
mod menu;
mod service;

use millryte::config::{Config, Timing};
use millryte::links::Links;
use millryte::update::offers;
use millryte::update::release::{self, Releases};
use millryte::{place, seal};
use std::time::Duration;

/// Whether this app looks for new versions and takes one from a file. Only `scripts/bundle-mac.sh` can say so, for a release: an
/// app that somebody builds for themselves is never replaced.
const UPDATES: bool = option_env!("MILLRYTE_UPDATES").is_some();

/// Where to look for new versions, when for the first time, and how often after that.
fn releases(config: &Config, _bundle: &std::path::Path) -> Option<(Releases, Duration, Duration)> {
    #[cfg(debug_assertions)]
    if !config.real {
        let some = Duration::from_secs(3);
        return Releases::for_a_test(_bundle).map(|r| (r, some, some));
    }
    (UPDATES && config.real).then(|| (Releases::real(), offers::FIRST, offers::EVERY))
}

/// In a test copy, this file is a click on the version that waits. Its lines are the tools for which the user has agreed.
#[cfg(debug_assertions)]
fn click_by_file(
    tools: std::sync::Arc<millryte::supervisor::Supervisor>,
    offers: std::sync::Arc<offers::Offers>,
    file: std::path::PathBuf,
) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(200));
        let agreed = std::fs::read_to_string(&file).unwrap_or_default();
        if std::fs::remove_file(&file).is_ok() {
            if let Some(o) = tools.status().offer {
                offers.install(&o.version, agreed.lines().map(str::to_owned).collect());
            }
        }
    });
}

fn fail(why: &str) -> ! {
    eprintln!("millryte: {why}");
    // Not 0: macOS then tries again, at most every 10 seconds.
    std::process::exit(1)
}

/// The updater's own check, for a Millryte older than any: how much newer a file is depends on who takes it. Also needs a new and
/// empty folder to unpack into.
fn accepts(at: Vec<std::path::PathBuf>) {
    let [zip, into] = at.as_slice() else {
        fail("--accepts <zip> <empty folder>")
    };
    let app = table().identifier;
    let files = release::Files::of(zip.clone());
    let version = Some(env!("CARGO_PKG_VERSION"));
    if let Err(why) = release::accept(&files, into, "0.0.0", version, &|p| {
        seal::ours(p, &app).ok()
    }) {
        fail(&format!("this file is not accepted: {why}"))
    }
}

fn table() -> Config {
    Config::built_in().unwrap_or_else(|e| fail(&format!("no table of tools: {e}")))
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
        // For the check of a bundle.
        Some("--updates-itself") => return println!("{UPDATES}"),
        // For the script that packs a release: the name of the file, and whether an older Millryte would take the finished one.
        Some("--zip-name") => return println!("{}", release::zip_name(env!("CARGO_PKG_VERSION"))),
        Some("--accepts") => return accepts(std::env::args_os().skip(2).map(Into::into).collect()),
        // For comparing the icon with its design.
        Some("--draw-icon") => return icon::write_png(std::env::args().nth(2)),
        // For looking at the windows without showing them.
        Some("--draw-windows") => return ask::draw(std::env::args().nth(2)),
        _ => {}
    }
    let config = table();
    let bundle = Config::bundle().unwrap_or_else(|e| fail(&e.to_string()));
    let rule = seal::requirement(&config.identifier);
    // First of all, and without a log: nothing may be left of a start from the wrong place.
    match place::can_stay(&bundle, config.real) {
        Ok(true) => {}
        Ok(false) if config.real => {
            return ask::ask(&bundle, |b| seal::check(b, &rule));
        }
        Ok(false) => fail(place::MOVE_IT),
        Err(e) => fail(&format!("cannot tell where it is: {e}")),
    }
    // Before a tool is started, macOS is told about this copy, or it can be sent a link.
    if let Err(e) = seal::check(&bundle, &rule) {
        // For a person at a terminal, and then for the log.
        eprintln!("millryte: {e}");
        log_to_file(&config);
        fail(&e.to_string());
    }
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
    let offers = releases(&config, &bundle).map(|(releases, first, every)| {
        let offers = millryte::app::offers(&config, &bundle, &app.tools, releases, |_| {});
        offers.clone().run(first, every);
        #[cfg(debug_assertions)]
        if !config.real {
            click_by_file(
                app.tools.clone(),
                offers.clone(),
                config.home.join("test-click"),
            );
        }
        offers
    });
    menu::run(app.tools.clone(), offers, links)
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
