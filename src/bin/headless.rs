//! Plays the app without a menu, a bundle or launchd: `headless <table.json>`.
//!
//! For tests, and for trying a tool against the app before there is a release. The table has the form of
//! resources/millryte.json. Use ports and a `home` of your own. It is not part of the bundle.

use millryte::config::{Config, Timing};
use std::path::Path;

fn main() {
    millryte::signals::block();
    millryte::app::end_on_panic();
    let Some(file) = std::env::args().nth(1) else {
        eprintln!("usage: headless <table.json>");
        std::process::exit(64);
    };
    let app = Config::load(Path::new(&file))
        .and_then(|c| millryte::app::start(&c, Timing::default()))
        .unwrap_or_else(|e| {
            eprintln!("headless: {e}");
            std::process::exit(1);
        });
    millryte::signals::on_stop(move || {
        app.tools.quit();
        std::process::exit(0);
    });
    loop {
        std::thread::park();
    }
}
