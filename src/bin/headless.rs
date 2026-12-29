//! Plays the app without a menu, a bundle or launchd: `headless <table.json> [--open <file>]`.
//!
//! `--open` clicks each tool once, when it runs, and writes what the app would open to the file, a line each. macOS
//! gives the sign-in links only to a launchd job that names the service: see tests/links.rs.
//!
//! A line in the file `test-link` in the app's folder is a click in the menu about other Macs: `let`, `stop`, `approve <number>`,
//! `refuse <number>`, `remove <name>`, `may <name>` and `may-not <name>` for the right to sign off, `join localhost:<port>`, `yes`, `no` or `leave`. `MILLRYTE_LINK_PORT` is the port to listen on.
//!
//! `open <tool>` there is a click on a tool, with `--open` or with `MILLRYTE_TEST_LINKS=<folder>`. With the second, what the app would open goes to the
//! file `opened` in that folder, a line each. The links do not come from macOS then, which gives them only to a signed job: whoever
//! connects to `links.sock` there brings one, as the ticket, the tool and the link, a line each. With a file `panics` there, the app
//! panics with the address in its hands.
//!
//! For tests, and for trying a tool against the app before there is a release. The table has the form of
//! resources/millryte.json. Use ports and a `home` of your own. It is not part of the bundle.
//!
//! `headless <table.json> --update-when <file>` begins the update to the app in the update's folder once the file is there, and
//! takes it away. A name in each line of it is a broken tool whose store may change. It must run in a bundle. Why an update was called off is then in `<file>.why`.
//!
//! `headless <table.json> --try <new table.json> [--stop-at <step>]` also tries the tools of the new table on copies, once
//! its own tools run, and holds everything for a moment if a store changes version. It prints what came of it, and goes on
//! running. Nothing is swapped. With `--stop-at` it prints the step and goes no further, so that it can be killed there.

#[path = "../click.rs"]
mod click;

use millryte::config::{Config, Timing};
use millryte::link::Joining;
use millryte::links::Links;
use millryte::status::State;
use millryte::supervisor::Supervisor;
use millryte::update::begin::Begin;
use millryte::update::jobs::Launchd;
use millryte::update::release::Releases;
use millryte::update::{hold, look::Looker, trial, words, CalledOff, Patience};
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn main() {
    millryte::signals::block();
    millryte::app::end_on_panic();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut when = None;
    let (file, opened, new, at) = match args[..] {
        [file, "--update-when", f] => {
            when = Some(Path::new(f).to_owned());
            (file, None, None, "")
        }
        [file] => (file, None, None, ""),
        [file, "--open", to] => (file, Some(to.to_owned()), None, ""),
        [file, "--try", new] => (file, None, Some(new), ""),
        [file, "--try", new, "--stop-at", at] => (file, None, Some(new), at),
        _ => {
            millryte::tell!(
                "usage: headless <table.json> [--open <file> | --try <new table.json> [--stop-at <step>]]"
            );
            std::process::exit(64);
        }
    };
    let fail = |e: std::io::Error| -> ! {
        millryte::tell!("headless: {e}");
        std::process::exit(1)
    };
    let load = |f: &str| Config::load(Path::new(f)).unwrap_or_else(|e| fail(e));
    let config = load(file);
    // For tests: an app that refuses to start. It ends with this code, or stays and answers nobody, as with a message on the screen.
    let refuses = Config::bundle().map(|b| b.join("Contents/Resources/test-refuses"));
    if let Some(how) = refuses.ok().and_then(|f| std::fs::read_to_string(f).ok()) {
        match how.parse() {
            Ok(code) => std::process::exit(code),
            Err(_) => loop {
                std::thread::park();
            },
        }
    }
    // For tests: macOS checks a new program at its first start, before it runs.
    let slow = Config::bundle().map(|b| b.join("Contents/Resources/test-slow"));
    if let Some(ms) = slow
        .ok()
        .and_then(|f| std::fs::read_to_string(f).ok()?.parse().ok())
    {
        std::thread::sleep(Duration::from_millis(ms));
    }
    let app = millryte::app::start(&config, Timing::default()).unwrap_or_else(|e| fail(e));
    let tools = app.tools.clone();
    millryte::signals::on_stop(move || {
        tools.quit();
        std::process::exit(0);
    });
    // It has no way to show anything.
    let (tools, home) = (app.tools.clone(), config.home.clone());
    std::thread::spawn(move || loop {
        if let Some(n) = tools.news() {
            n.write_down(&home);
            tools.told(&n);
        }
        std::thread::sleep(Duration::from_millis(200));
    });
    let links = match (opened, std::env::var_os("MILLRYTE_TEST_LINKS")) {
        (Some(file), _) => {
            let service = format!("{}.links", config.identifier);
            Some(click_each(&app.tools, &service, file))
        }
        (_, Some(d)) => Some(made_up(&app.tools, Path::new(&d)).unwrap_or_else(|e| fail(e))),
        _ => None,
    };
    let (tools, clicked) = (app.tools.clone(), config.home.join("test-link"));
    std::thread::spawn(move || loop {
        if let Some(clicks) = click::click_in(&clicked) {
            for c in clicks.lines() {
                match (c.strip_prefix("open "), &links) {
                    (Some(tool), Some(links)) => links.open(tool),
                    _ => click_link(&tools, c),
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    });
    if let Some(new) = new {
        match update(&config, &load(new), &app.tools, at) {
            Ok(what) => millryte::answer!("{what}"),
            Err(why) => millryte::answer!("called off: {why}"),
        }
    }
    // For tests: the address of a server that plays GitHub. This app then looks for new versions each second, and the file is
    // the user's click.
    let releases = Config::bundle().ok().and_then(|b| Releases::for_a_test(&b));
    let offers = releases.map(|releases| {
        let place = Config::bundle().unwrap_or_else(|e| fail(e));
        let step = |s: &str| {
            millryte::kill_here("app", s, || {});
            quit_here(s);
        };
        let offers = millryte::app::offers(&config, &place, &app.tools, releases, step);
        offers.clone().run(Duration::ZERO, Duration::from_secs(1));
        offers
    });
    while let Some(when) = &when {
        std::thread::sleep(Duration::from_millis(50));
        if let Some(agreed) = click::click_in(when) {
            let agreed: Vec<String> = agreed.lines().map(str::to_owned).collect();
            if let Some(o) = &offers {
                if let Some(waits) = app.tools.status().offer {
                    o.install(&waits.version, agreed);
                }
                continue;
            }
            match really(&config, &app.tools, &agreed) {
                Ok(()) => {
                    app.tools.quit();
                    std::process::exit(0);
                }
                Err(e) => {
                    let to = "the new version";
                    let said = words::called_off(to, &e, |t| app.tools.title(t));
                    app.tools.update(Some(said));
                    let _ = std::fs::write(when.with_extension("why"), e.to_string());
                }
            }
        }
    }
    loop {
        std::thread::park();
    }
}

fn made_up(tools: &Arc<Supervisor>, dir: &Path) -> std::io::Result<Links> {
    let (opened, panics) = (dir.join("opened"), dir.join("panics"));
    let open = move |address: &str| {
        assert!(!panics.exists(), "told to panic");
        note(&opened, address)
    };
    let links = Links::without_macos(tools.clone(), Box::new(open));
    let at = dir.join("links.sock");
    let _ = std::fs::remove_file(&at);
    let l = UnixListener::bind(at)?;
    let brought = links.clone();
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
            let mut said = String::new();
            let _ = (&c).read_to_string(&mut said);
            if let [ticket, tool, link] = said.lines().collect::<Vec<_>>()[..] {
                brought.brought(tool, ticket, link);
            }
        }
    });
    Ok(links)
}

fn note(file: &Path, address: &str) {
    let f = std::fs::File::options()
        .append(true)
        .create(true)
        .open(file);
    let _ = f.and_then(|mut f| f.write_all(format!("{address}\n").as_bytes()));
}

fn click_link(tools: &Supervisor, click: &str) {
    let (Some(l), Some(s)) = (tools.link(), tools.link().map(|l| l.status())) else {
        return millryte::tell!("headless: there is no link");
    };
    let s = s.unwrap_or_default();
    let (what, about) = click.split_once(' ').unwrap_or((click, ""));
    let ticket = s.asking.iter().find(|a| a.number == about);
    let done = match (what, ticket) {
        ("let", _) => {
            l.let_join();
            Ok(())
        }
        ("stop", _) => {
            l.stop_letting();
            Ok(())
        }
        ("approve" | "refuse", Some(a)) => {
            l.answer(a.ticket, what == "approve");
            Ok(())
        }
        ("remove", _) => {
            let all = s.macs.iter().filter(|m| m.name == about);
            all.for_each(|m| l.remove(&m.id));
            Ok(())
        }
        ("may" | "may-not", _) => {
            let all = s.macs.iter().filter(|m| m.name == about);
            all.for_each(|m| {
                l.set_sign_off(&m.id, m.approval, what == "may");
            });
            Ok(())
        }
        ("join", _) => l.join(about),
        ("yes" | "no", _) => {
            if let Some(Joining::Compare { number, .. }) = &s.joining {
                l.same_number(number, what == "yes");
            }
            Ok(())
        }
        ("leave", _) => l.leave(),
        _ => Err("not understood".into()),
    };
    if let Err(e) = done {
        millryte::tell!("headless: {click}: {e}");
    }
}

fn healthy(tools: &Supervisor) -> Vec<String> {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let all = tools.status().tools;
        let runs = |s: State| s == State::Running;
        // These do not come up by themselves any more.
        let gave_up = |s: State| {
            matches!(
                s,
                State::Refused | State::GaveUp | State::Missing | State::Elsewhere
            )
        };
        let settled = all.iter().all(|t| runs(t.state) || gave_up(t.state));
        if settled || Instant::now() > until {
            break all
                .into_iter()
                .filter(|t| runs(t.state))
                .map(|t| t.name)
                .collect::<Vec<_>>();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// For tests: the user quits, or the Mac shuts down, just when the update is at this step. `MILLRYTE_TEST_KILL` is then
/// `app-quits:<step>`. The update goes on meanwhile, as it would.
fn quit_here(step: &str) {
    let at = std::env::var("MILLRYTE_TEST_KILL").unwrap_or_default();
    let Some(done) = std::env::var_os("MILLRYTE_TEST_KILLED") else {
        return;
    };
    if at == format!("app-quits:{step}") && std::fs::File::create_new(done).is_ok() {
        unsafe { libc::kill(libc::getpid(), libc::SIGTERM) };
    }
}

fn really(config: &Config, tools: &Supervisor, agreed: &[String]) -> Result<(), CalledOff> {
    let place = Config::bundle().map_err(|e| CalledOff::Later(e.to_string()))?;
    Begin {
        now: config,
        place: &place,
        tools,
        healthy: &healthy(tools),
        agreed,
        jobs: &Launchd {
            files: millryte::env::home().join("Library/LaunchAgents"),
        },
        sealed: &|p| millryte::seal::ours(p, &config.identifier).ok(),
        patience: Patience::default(),
        step: &|s| {
            millryte::kill_here("app", s, || {});
            quit_here(s);
        },
    }
    .run()
}

fn update(now: &Config, new: &Config, tools: &Supervisor, at: &str) -> Result<String, CalledOff> {
    let healthy = healthy(tools);
    let step = |s: &str| {
        millryte::answer!("step: {s}");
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
        agreed: &[],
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

fn click_each(tools: &Arc<Supervisor>, service: &str, file: String) -> Links {
    let write = move |address: &str| note(Path::new(&file), address);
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
    links
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    /// One after the other, each as soon as the one before is gone, while somebody looks all the time.
    #[test]
    fn no_click_is_lost_whenever_it_comes() {
        const ALL: usize = 5000;
        let dir = tempfile::tempdir().unwrap();
        let (file, new) = (dir.path().join("click"), dir.path().join("new"));
        let end = Instant::now() + Duration::from_secs(40);
        let clicks = || {
            for n in 0..ALL {
                std::fs::write(&new, n.to_string()).unwrap();
                std::fs::rename(&new, &file).unwrap();
                while file.exists() {
                    assert!(Instant::now() < end, "nobody takes click {n}");
                }
            }
        };
        let got: Vec<String> = std::thread::scope(|s| {
            let clicks = s.spawn(clicks);
            let mut got = vec![];
            loop {
                // Before the look, or the last one could come after it.
                let last = clicks.is_finished();
                match super::click::click_in(&file) {
                    Some(click) => got.push(click),
                    None if last => break got,
                    None => {}
                }
            }
        });
        let lost = (0..ALL).filter(|n| got.get(*n) != Some(&n.to_string()));
        assert_eq!((lost.count(), got.len()), (0, ALL));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
