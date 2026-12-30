//! `millryte-helper --home <folder> --app <identifier> --place <Millryte.app>`: the job that finishes an update, or takes it
//! back. macOS starts it. What it does is in `update::helper`; here is how it gets the update, and what is real.

use millryte::config::Config;
use millryte::control::{ask, Ask};
use millryte::health;
use millryte::status::{State as Tool, Status};
use millryte::update::begin::HANDED;
use millryte::update::handover::receive;
use millryte::update::healthy::{self, Seen, Time};
use millryte::update::helper::{self, From, Helper, Limits, Plan, Told};
use millryte::update::jobs::{Found, Jobs, Launchd};
use millryte::update::journal::{self, Owner, State};
use millryte::update::lock::Alone;
use millryte::update::look::{self, Looker};
use millryte::update::message::{self, Need, AFTER};
use millryte::update::{helper_job, sessions, started, swap};
use std::io::{Error, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn main() {
    // A thread that panics would leave the update with nobody. macOS starts a program that crashed again.
    millryte::app::end_on_panic();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["--home", home, "--app", app, "--place", place] => {
            update(Path::new(home), app, Path::new(place))
        }
        // It asks macOS who has a store open with a program of its own, as the app does.
        ["store-holders", ..] => {
            let stores: Vec<PathBuf> = args[1..].iter().map(PathBuf::from).collect();
            if look::store_holders(&stores, &mut std::io::stdout()).is_err() {
                std::process::exit(1);
            }
        }
        ["whose", ref rest @ ..] => {
            if sessions::say_whose(rest, &mut std::io::stdout()).is_err() {
                std::process::exit(1);
            }
        }
        #[cfg(debug_assertions)]
        ["show-a-test-message"] => match message::show_a_test() {
            Ok(()) => millryte::answer!("macOS took the message"),
            Err(e) => millryte::answer!("{e}"),
        },
        // 0, or macOS would start it again and again.
        _ => millryte::tell!("millryte-helper: this program is only for Millryte itself"),
    }
}

fn update(home: &Path, app: &str, place: &Path) {
    let me = helper_job(app);
    let jobs = jobs();
    let program = std::env::current_exe().unwrap_or_else(|_| "/nowhere".into());
    let looker = Looker::new(&program);
    let sealed = |p: &Path| millryte::seal::ours(p, app).ok();
    // Of the version that is checked. It is read once.
    let table = Mutex::new(None);
    let last = Arc::new(Mutex::new(None::<Told>));
    message_if_needed(home, app, last.clone());
    let before = Mutex::new(String::new());
    let helper = Helper {
        home,
        app,
        me: &me,
        jobs: &jobs,
        exchange: &swap::exchange,
        sealed: &sealed,
        foreign: &|p| millryte::seal::foreign(p, app),
        seen: &|plan, pid| {
            let mut table = table.lock().unwrap();
            if table.is_none() {
                *table = swap::table(place, &sealed);
            }
            seen(home, table.as_ref(), plan, pid)
        },
        put: &|r| r.put(home),
        end_tools: &|| {
            if !started::end(home, Duration::from_secs(7)) {
                log(home, "a tool of the new version could not be ended");
            }
        },
        looker: &looker,
        limits: limits(),
        place,
        stores: &|| stores(swap::table(place, &sealed)),
        waits: &|told: Option<&Told>| {
            helper::tell(home, told);
            let mut last = last.lock().unwrap();
            if last.as_ref() != told {
                log(home, told.map_or("it goes on", |t| &t.text));
                *last = told.cloned();
            }
        },
        log: &|what| log(home, what),
        step: &|s| {
            // Not again at every try.
            if std::mem::replace(&mut *before.lock().unwrap(), s.to_owned()) != s {
                log(home, s);
            }
            millryte::kill_here("helper", s, || {});
            millryte::kill_here("both", s, || {
                if let Found::There(Some(pid)) = jobs.find(app) {
                    unsafe { libc::kill(pid, libc::SIGKILL) };
                }
            });
        },
    };
    let from = taken(home);
    if let Err(e) = helper.run(from) {
        log(home, &format!("it ends with an error: {e}"));
        std::process::exit(1);
    }
}

/// Wait until the update is the helper's, or is none any more. While the journal is the app's, only the app changes anything.
fn taken(home: &Path) -> From {
    let mut lock: Option<Option<Alone>> = None;
    loop {
        match journal::read(home) {
            Ok(j) if j.owner == Owner::Helper || j.state == State::None => {
                return match lock {
                    Some(l) if j.owner == Owner::Helper => {
                        millryte::kill_here("helper", "taken", || {});
                        From::App(l)
                    }
                    _ => From::CutOff,
                };
            }
            Ok(j) if lock.is_none() => {
                let id = j.update.unwrap_or_default();
                let fine = |l: Option<&Alone>| {
                    millryte::kill_here("helper", "handed", || {});
                    match Plan::read(home, Some(&id)) {
                        Some(p) if l.is_some() != p.stores.is_empty() => Ok(()),
                        _ => Err(Error::other("the plan does not fit what the app sent")),
                    }
                };
                // Also fails while the app is not ready for it, or is gone. Then the journal says how it goes on.
                lock = receive(home, &id, HANDED, fine).ok();
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// How the new version is. Asked about once a second.
fn seen(home: &Path, table: Option<&Config>, plan: &Plan, pid: i32) -> Seen {
    let journal = journal::read(home);
    let known = || {
        let Some(config) = table else {
            let why = "The new version's table of tools cannot be read";
            return Err(Seen::Later(why.into()));
        };
        match &journal {
            Ok(j) => Ok((config, j)),
            Err(e) => Err(Seen::Later(format!("A file cannot be read: {e}"))),
        }
    };
    let tools = || {
        let status = match ask(home, &Ask::Status) {
            Ok(s) => s,
            Err(e) => return Err(Seen::Bad(format!("The new version does not answer: {e}"))),
        };
        if status.version != plan.new.version {
            return Err(Seen::Bad(format!(
                "Version {} runs instead",
                status.version
            )));
        }
        known()?;
        plan.tools.iter().map(|name| runs(&status, name)).collect()
    };
    let check = || {
        let (config, journal) = known()?;
        for name in &plan.tools {
            let change = journal.stores.iter().find(|c| &c.tool == name);
            answers(config, name, change.map(|c| c.to))?;
        }
        Ok(())
    };
    let seen = healthy::look(pid, tools, check);
    if matches!(seen, Seen::Good(_)) {
        slow_look();
    }
    seen
}

/// The title and the process of a tool that runs.
fn runs(status: &Status, name: &str) -> Result<(String, i32), Seen> {
    let Some(shown) = status.tools.iter().find(|t| t.name == name) else {
        return Err(Seen::Bad(format!("The new version has no {name}")));
    };
    let why = format!("{}: {}", shown.title, shown.summary);
    match (shown.state, shown.pid) {
        (Tool::PortTaken, _) => Err(Seen::Later(why)),
        (Tool::Running, Some(pid)) => Ok((shown.title.clone(), pid)),
        (Tool::Running, None) => Err(Seen::Bad(format!("{why}, but its process is not known"))),
        _ => Err(Seen::Bad(match &shown.reason {
            Some(reason) => format!("{why}: {reason}"),
            None => why,
        })),
    }
}

/// Whether a tool is well, with the version of its store that the trial had, if that changes.
fn answers(config: &Config, name: &str, store: Option<i64>) -> Result<(), Seen> {
    let Some(tool) = config.tools.iter().find(|t| t.name == name) else {
        return Err(Seen::Bad(format!("The new version has no {name}")));
    };
    let health = health::check(tool, Duration::from_secs(5))
        .map_err(|why| Seen::Bad(format!("{}: {why}", tool.title)))?;
    if store.is_some() && health.store.map(|s| s.version) != store {
        return Err(Seen::Bad(format!(
            "{}: its store has another version than in the trial",
            tool.title
        )));
    }
    Ok(())
}

/// For tests, in debug builds only: a look that found everything well takes so many milliseconds longer, as on a busy Mac.
fn slow_look() {
    #[cfg(debug_assertions)]
    if let Ok(ms) = std::env::var("MILLRYTE_TEST_SLOW_LOOK") {
        std::thread::sleep(Duration::from_millis(ms.parse().unwrap()));
    }
}

/// Looks every two seconds, beside the work, while the helper waits for something.
fn message_if_needed(home: &Path, app: &str, told: Arc<Mutex<Option<Told>>>) {
    let (home, app) = (home.to_owned(), app.to_owned());
    std::thread::spawn(move || {
        let fast = cfg!(debug_assertions) && std::env::var_os("MILLRYTE_TEST_FAST").is_some();
        // Longer than macOS takes to scan a new program on a busy Mac.
        let after = if fast { Duration::from_secs(8) } else { AFTER };
        let mut need = Need::new(after);
        loop {
            std::thread::sleep(after / 30);
            let pid = || match jobs().find(&app) {
                Found::There(Some(pid)) => ask(&home, &Ask::Status).is_ok().then_some(pid),
                _ => None,
            };
            if let Some(m) = need.check(&home, Time::now().awake, &told, pid) {
                log(&home, "it shows a message, because no Millryte can");
                if let Err(e) = message::show(&m, &home.join("logs/message.log")) {
                    log(&home, &e);
                }
            }
        }
    });
}

fn jobs() -> Launchd {
    Launchd {
        files: millryte::env::home().join("Library/LaunchAgents"),
    }
}

fn stores(table: Option<Config>) -> Vec<(String, PathBuf)> {
    let tools = table.map(|c| c.tools).unwrap_or_default();
    let place = |t: &millryte::config::ToolConfig| Some((t.name.clone(), t.store_path().ok()?));
    tools.iter().filter_map(place).collect()
}

fn limits() -> Limits {
    #[cfg(debug_assertions)]
    if std::env::var_os("MILLRYTE_TEST_FAST").is_some() {
        let ms = Duration::from_millis;
        return Limits {
            quit: ms(8000),
            term: ms(4000),
            quiet: ms(3000),
            whole: ms(1500),
            // On a busy Mac the new app can take five seconds to answer.
            healthy: ms(8000),
            between: ms(200),
            again: ms(300),
            by_hand: ms(15_000),
            copying: ms(3000),
            settled: ms(500),
            late: ms(1000),
        };
    }
    Limits::default()
}

/// macOS keeps nothing of what a job like this one prints.
fn log(home: &Path, what: &str) {
    let mut now: libc::timeval = unsafe { std::mem::zeroed() };
    unsafe { libc::gettimeofday(&mut now, std::ptr::null_mut()) };
    let logs = home.join("logs");
    let _ = std::fs::create_dir_all(&logs);
    let f = std::fs::File::options()
        .append(true)
        .create(true)
        .open(logs.join("helper.log"));
    let _ = f.and_then(|mut f| writeln!(f, "{} {what}", now.tv_sec));
}
