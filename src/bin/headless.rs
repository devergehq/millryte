//! Plays the app without a menu, a bundle or launchd: `headless <table.json> [--open <file>]`.
//!
//! `--open` clicks each tool once, when it runs, and writes what the app would open to the file, a line each. macOS
//! gives the sign-in links only to a launchd job that names the service: see tests/links.rs.
//!
//! For tests, and for trying a tool against the app before there is a release. The table has the form of
//! resources/millryte.json. Use ports and a `home` of your own. It is not part of the bundle.

use millryte::config::{Config, Timing};
use millryte::links::Links;
use millryte::status::State;
use millryte::supervisor::Supervisor;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn main() {
    millryte::signals::block();
    millryte::app::end_on_panic();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (table, opened) = match &args[..] {
        [t] => (t, None),
        [t, o, f] if o == "--open" => (t, Some(f.clone())),
        _ => {
            eprintln!("usage: headless <table.json> [--open <file>]");
            std::process::exit(64);
        }
    };
    let (app, service) = Config::load(Path::new(table))
        .and_then(|c| {
            let app = millryte::app::start(&c, Timing::default())?;
            Ok((app, format!("{}.links", c.identifier)))
        })
        .unwrap_or_else(|e| {
            eprintln!("headless: {e}");
            std::process::exit(1);
        });
    let tools = app.tools.clone();
    millryte::signals::on_stop(move || {
        tools.quit();
        std::process::exit(0);
    });
    if let Some(file) = opened {
        click_each(&app.tools, &service, file);
    }
    loop {
        std::thread::park();
    }
}

fn click_each(tools: &Arc<Supervisor>, service: &str, file: String) {
    let write = move |address: &str| {
        let f = std::fs::File::options()
            .append(true)
            .create(true)
            .open(&file);
        let _ = f.and_then(|mut f| f.write_all(format!("{address}\n").as_bytes()));
    };
    let links = Links::listen(service, tools.clone(), Box::new(write));
    let mut left: Vec<String> = tools.status().tools.into_iter().map(|t| t.name).collect();
    while !left.is_empty() {
        for t in tools.status().tools {
            if t.state == State::Running && left.contains(&t.name) {
                links.open(&t.name);
                left.retain(|n| *n != t.name);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
