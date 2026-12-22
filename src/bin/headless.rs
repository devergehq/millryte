//! Plays the app without a menu, a bundle or launchd: `headless <table.json>`.
//!
//! For tests, and for trying a tool against the app before there is a release. The table has the form of
//! resources/millryte.json. Use ports and a `home` of your own. It is not part of the bundle.
//!
//! `headless <table.json> --try <new table.json> [--stop-at <step>]` also tries the tools of the new table on copies, once
//! its own tools run, and holds everything for a moment if a store changes version. It prints what came of it, and goes on
//! running. Nothing is swapped. With `--stop-at` it prints the step and goes no further, so that it can be killed there.

use millryte::config::{Config, Timing};
use millryte::status::State;
use millryte::supervisor::Supervisor;
use millryte::update::{hold, look::Looker, trial, CalledOff, Patience};
use std::path::Path;
use std::time::{Duration, Instant};

fn main() {
    millryte::signals::block();
    millryte::app::end_on_panic();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (file, new, at) = match args[..] {
        [file] => (file, None, ""),
        [file, "--try", new] => (file, Some(new), ""),
        [file, "--try", new, "--stop-at", at] => (file, Some(new), at),
        _ => {
            eprintln!("usage: headless <table.json> [--try <new table.json> [--stop-at <step>]]");
            std::process::exit(64);
        }
    };
    let fail = |e: std::io::Error| -> ! {
        eprintln!("headless: {e}");
        std::process::exit(1)
    };
    let load = |f: &str| Config::load(Path::new(f)).unwrap_or_else(|e| fail(e));
    let config = load(file);
    let app = millryte::app::start(&config, Timing::default()).unwrap_or_else(|e| fail(e));
    let tools = app.tools.clone();
    millryte::signals::on_stop(move || {
        tools.quit();
        std::process::exit(0);
    });
    if let Some(new) = new {
        match update(&config, &load(new), &app.tools, at) {
            Ok(what) => println!("{what}"),
            Err(why) => println!("called off: {why}"),
        }
    }
    loop {
        std::thread::park();
    }
}

fn update(now: &Config, new: &Config, tools: &Supervisor, at: &str) -> Result<String, CalledOff> {
    let until = Instant::now() + Duration::from_secs(60);
    let healthy = loop {
        let all = tools.status().tools;
        let runs = |s: State| s == State::Running;
        if all.iter().all(|t| runs(t.state)) || Instant::now() > until {
            break all
                .into_iter()
                .filter(|t| runs(t.state))
                .map(|t| t.name)
                .collect::<Vec<_>>();
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let step = |s: &str| {
        println!("step: {s}");
        if s == at {
            loop {
                std::thread::park();
            }
        }
    };
    let patience = Patience::default();
    let tried = trial::run(&trial::Attempt {
        now,
        new,
        from: "now",
        to: "new",
        healthy: &healthy,
        patience,
        step: &step,
    })?;
    if tried.changes.is_empty() {
        tried.end();
        return Ok("tried: no store changes".into());
    }
    let looker = Looker::new(&now.helper);
    let held = hold::hold(tried, &now.home, tools, &looker, &patience, &step)?;
    let what: Vec<String> = held
        .changes
        .iter()
        .map(|c| format!("{} {} to {}", c.tool, c.from, c.to))
        .collect();
    held.let_go();
    step("let go");
    Ok(format!("held: {}", what.join(", ")))
}
