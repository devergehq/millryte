//! What an app does at its start, with or without a menu.

use crate::commands;
use crate::config::{Config, Timing, ToolConfig};
use crate::control;
use crate::names;
use crate::status::{self, Notice, ToolStatus};
use crate::supervisor::Supervisor;
use crate::update::again::{Again, Seen, Went, NO_PROCESS};
use crate::update::begin::Begin;
use crate::update::jobs::Launchd;
use crate::update::journal::{self, Owner, State};
use crate::update::news;
use crate::update::offers::{Offers, With};
use crate::update::release::Releases;
use crate::update::{self, Helper, Patience, Start};
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A running app. Its lock is let go of when the process ends, however it ends.
pub struct App {
    pub tools: Arc<Supervisor>,
    _only_one: File,
}

/// The user reads this, so it says where, and not what macOS calls the error. That is for the log.
fn no_folder(home: &Path, e: &Error) -> Error {
    if e.raw_os_error().is_none() {
        return Error::new(e.kind(), e.to_string());
    }
    crate::tell!("millryte: {}: {e}", home.display());
    if e.kind() == ErrorKind::StorageFull {
        return Error::new(e.kind(), "the disk is full");
    }
    let short = match home.strip_prefix(crate::env::home()) {
        Ok(rest) => Path::new("~").join(rest),
        Err(_) => home.into(),
    };
    let text = format!("Millryte cannot write to its folder {}", short.display());
    Error::new(e.kind(), text)
}

pub fn start(config: &Config, timing: Timing) -> Result<App> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&config.home)
        .map_err(|e| no_folder(&config.home, &e))?;
    // Not `lock`, which belongs to updates and commands (part 4).
    let only_one = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(config.home.join("app.lock"))
        .map_err(|e| no_folder(&config.home, &e))?;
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
    // The lock can be opened in a folder that is closed, if it was there before. Without this, the tools would start first, and then
    // the app would fail. On a full disk it can go on.
    let probe = config.home.join("app.probe");
    match File::create(&probe).and_then(|_| std::fs::remove_file(&probe)) {
        Err(e) if e.kind() != ErrorKind::StorageFull => return Err(no_folder(&config.home, &e)),
        _ => {}
    }
    // Only the one app of this folder may, and before the journal is written. The tools do not need it.
    let written = commands::write(config);
    // Before any port, tool or menu (part 4).
    let id = config.identifier.clone();
    let helper = move || update::helper(&id);
    let leftovers = || update::end_leftovers(config);
    let watch = Watch::new(config);
    // First: with a helper, this app may be the one that is being checked.
    let went = watch.as_ref().map_or(Went::Fine, Watch::look);
    let start = update::at_start(&config.home, &helper, leftovers)
        .map_err(|e| no_folder(&config.home, &e))?;
    let start = match (start, update::no_helper(&went)) {
        (Start::Stay(_), Some(why)) => Start::Stay(why),
        (other, _) => other,
    };
    let tools = Arc::new(match &start {
        Start::Go => Supervisor::start(config, timing)?,
        Start::Check => Supervisor::checking(config, timing)?,
        Start::Stay(why) => Supervisor::idle(config, why.clone()),
    });
    let home = config.home.clone();
    let real = config.real;
    let table = config.tools.clone();
    match start {
        // The update is over but for its helper, which only has to go away.
        Start::Go => {
            say_the_end(&home, &table, &tools);
            begin_names(real, &home, &tools);
            if let Some(w) = watch {
                std::thread::spawn(move || {
                    while w.open() {
                        w.wait_and_look();
                    }
                    w.tidy();
                });
            }
        }
        Start::Check => {
            news::remember(&home);
            if let Some(w) = watch {
                let tools = tools.clone();
                std::thread::spawn(move || {
                    while w.open() {
                        if let Some(why) = w.missing(&w.wait_and_look()) {
                            tools.say(Some(why));
                        }
                    }
                    w.tidy();
                });
            }
            let tools = tools.clone();
            std::thread::spawn(move || {
                update::verdict(&home, |t| {
                    tools.say(Some(Notice::from_helper(t, |n| tools.title(n))));
                });
                tools.accept_changes();
                say_the_end(&home, &table, &tools);
                // Not before: a tool is started again when it gets its name, and the helper would find it down.
                begin_names(real, &home, &tools);
            });
        }
        Start::Stay(why) => {
            let tools = tools.clone();
            // Once nothing is in the way any more, end with 1, and macOS starts the app afresh.
            let mut missing = update::no_helper(&went);
            let mut next = Instant::now() + again_after();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(1));
                if let Some(w) = watch.as_ref().filter(|_| Instant::now() >= next) {
                    missing = w.missing(&w.look());
                    // The helper is about to check this version, and its tools have to run for that.
                    if update::checked(&home) && helper() == Helper::There {
                        std::process::exit(1);
                    }
                    next = Instant::now() + again_after();
                }
                if !update::in_the_way(&home, &helper) {
                    std::process::exit(1);
                }
                // What the helper waits for says more than that it is there.
                let told = update::helper::told(&home);
                let told = told.map(|t| Notice::from_helper(t, |n| tools.title(n)));
                // Without a helper, what it said last may not be so any more.
                let now = missing.clone().or(told);
                tools.say(Some(now.unwrap_or_else(|| why.clone())));
            });
        }
    }
    commands::watch(config, written, &tools);
    match control::serve(&config.home, tools.clone()) {
        // The tools and the menu do not need it. Only the `millryte` command has to wait for room.
        Err(e) if e.kind() == ErrorKind::StorageFull => {
            crate::tell!("millryte: the command cannot reach the app yet, trying again: {e}");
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

/// Offers new versions of this app, once it is told to `run`. `step` is for tests, as in `Begin`.
pub fn offers(
    config: &Config,
    place: &Path,
    tools: &Arc<Supervisor>,
    releases: Releases,
    step: impl Fn(&str) + Send + Sync + 'static,
) -> Arc<Offers> {
    let (id, home) = (config.identifier.clone(), config.home.clone());
    let (config, place, all) = (config.clone(), place.to_owned(), tools.clone());
    let begin = move |agreed: &[String]| {
        let runs = |t: &&ToolStatus| t.state == status::State::Running;
        let now = all.status().tools;
        let healthy: Vec<_> = now.iter().filter(runs).map(|t| t.name.clone()).collect();
        Begin {
            now: &config,
            place: &place,
            tools: &all,
            healthy: &healthy,
            agreed,
            jobs: &Launchd {
                files: crate::env::home().join("Library/LaunchAgents"),
            },
            sealed: &|p| crate::seal::ours(p, &config.identifier).ok(),
            patience: Patience::default(),
            step: &step,
        }
        .run()
    };
    let all = tools.clone();
    Offers::new(With {
        home,
        version: crate::version(),
        releases,
        sealed: Box::new(move |p| crate::seal::ours(p, &id).ok()),
        tools: tools.clone(),
        begin: Box::new(begin),
        leave: Box::new(move || {
            all.quit();
            // 0, or macOS would start this one again. The helper starts the new one.
            std::process::exit(0);
        }),
    })
}

/// How the last update ended. The helper can write that late, up to when it closes the update, and before that nobody can begin
/// another one.
fn say_the_end(home: &Path, table: &[ToolConfig], tools: &Arc<Supervisor>) {
    let table = table.to_owned();
    let last = move |home: &Path, tools: &Supervisor| {
        // Asked first: what is there after the end stays.
        let open = journal::read(home).is_ok_and(|j| j.owner == Owner::Helper);
        let said = update::last(home, |t| tools.title(t));
        let wait = open && said.is_none();
        if !wait {
            tools.update(said);
            if let Some(n) = news::due(home, &table, |t| tools.title(t)) {
                tools.tell(n);
            }
        }
        wait
    };
    if last(home, tools) {
        let (home, tools) = (home.to_owned(), tools.clone());
        std::thread::spawn(move || {
            while last(&home, &tools) {
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    }
}

fn begin_names(real: bool, home: &Path, tools: &Arc<Supervisor>) {
    #[cfg(debug_assertions)]
    if let Some(f) = std::env::var_os("MILLRYTE_TEST_NAMES") {
        use std::io::Write;
        let state = journal::read(home).map(|j| j.state);
        let f = File::options().append(true).create(true).open(f);
        let _ = f.and_then(|mut f| writeln!(f, "{} {state:?}", tools.status().version));
    }
    let _ = home;
    // Never for a test copy: the proxy sends these names to the real tools.
    if real {
        names::watch(names::Look::default(), tools);
    }
}

/// How often macOS is asked whether an open update still has its helper.
fn again_after() -> Duration {
    let fast = cfg!(debug_assertions) && std::env::var_os("MILLRYTE_TEST_FAST").is_some();
    Duration::from_secs(if fast { 1 } else { 10 })
}

/// Looks after the helper of an open update. Only in a bundle: elsewhere there is none to take.
struct Watch {
    home: PathBuf,
    identifier: String,
    place: PathBuf,
    seen: Mutex<Seen>,
}

impl Watch {
    fn new(config: &Config) -> Option<Watch> {
        let place = Config::bundle().ok()?;
        let has = place.join("Contents/Helpers/millryte-helper").exists();
        has.then(|| Watch {
            home: config.home.clone(),
            identifier: config.identifier.clone(),
            place,
            seen: Mutex::default(),
        })
    }

    fn look(&self) -> Went {
        let went = self.with(|a| a.look());
        if went != Went::Fine {
            crate::tell!("millryte: an update had no helper: {went:?}");
        }
        went
    }

    /// What to tell the user. Nothing once the update is decided: the tools run, and the helper only has to tidy up.
    fn missing(&self, went: &Went) -> Option<Notice> {
        let decided = journal::read(&self.home).is_ok_and(|j| j.state == State::Done);
        update::no_helper(went).filter(|_| !decided)
    }

    /// Returns when nothing is left of the helper.
    fn tidy(&self) {
        while !self.with(|a| a.tidy()) {
            std::thread::sleep(again_after());
        }
    }

    fn with<T>(&self, f: impl Fn(&mut Again) -> T) -> T {
        let mut seen = self.seen.lock().unwrap();
        let mut again = Again {
            home: &self.home,
            identifier: &self.identifier,
            place: &self.place,
            jobs: &Launchd {
                files: crate::env::home().join("Library/LaunchAgents"),
            },
            sealed: &|p| crate::seal::ours(p, &self.identifier).ok(),
            no_process: again_after().max(Duration::from_secs(2)).min(NO_PROCESS),
            seen: *seen,
        };
        let said = f(&mut again);
        *seen = again.seen;
        said
    }

    fn wait_and_look(&self) -> Went {
        std::thread::sleep(again_after());
        self.look()
    }

    /// Whether an update still belongs to a helper.
    fn open(&self) -> bool {
        journal::read(&self.home).is_ok_and(|j| j.owner == Owner::Helper)
    }
}

/// A thread that panics would leave its tool with nobody looking after it. End the whole app instead: macOS
/// starts it again, and the tools with it.
pub fn end_on_panic() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        usual(p);
        // macOS shows a window for a program that aborts, and a test must not put one on anybody's screen.
        #[cfg(debug_assertions)]
        {
            unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
            // The signal is for the process, and this thread could go on for a moment.
            loop {
                std::thread::park();
            }
        }
        #[cfg(not(debug_assertions))]
        std::process::abort();
    }));
}
