//! The `millryte` command: what the menu shows and does, for agents and for a terminal.

use millryte::config::Config;
use millryte::control::{self, ask, hand_over, Ask};
use millryte::status::{State, Status};
use millryte::supervisor::Act;
use millryte::update::release::{Files, Not};
use millryte::update::{offers, words};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const HELP: &str = "\
Usage: millryte <command>

  status [--json]    What every tool is doing, as the menu shows it
  start <tool>       Start a tool, also one the app has stopped trying to start
  stop <tool>        Stop a tool until it is started again, or the app is
  restart <tool>
  check              Look for a new version of Millryte now. If there is one, it waits in the menu
  update <file>      Give Millryte a new version of itself from a file. It waits in the menu
  mcp                For an agent's settings: a connection to the tools, for as long as its session lives
  version

<tool> is drafting-desk, review-desk, floor or rulebook.

Exit codes: 0 done, 1 the tool did not get there, the file was not accepted, or the check did not work, 64 wrong use, 69 Millryte is not running.
";

fn fail(code: i32, why: &str) -> ! {
    millryte::tell!("millryte: {why}");
    std::process::exit(code)
}

/// The folder of the app this command belongs to. `MILLRYTE_HOME` moves it in safe mode only (part 4).
fn home() -> PathBuf {
    let safe = std::env::var("MILLRYTE_SAFE_MODE").is_ok_and(|v| !v.is_empty() && v != "0");
    if let (true, Some(h)) = (safe, std::env::var_os("MILLRYTE_HOME")) {
        return h.into();
    }
    match Config::built_in() {
        Ok(c) => c.home,
        Err(e) => fail(69, &format!("this command is not inside the app: {e}")),
    }
}

fn say(a: &Ask) -> Status {
    ask(&home(), a).unwrap_or_else(|e| match e.kind() {
        std::io::ErrorKind::InvalidInput => fail(64, &e.to_string()),
        _ => fail(69, &e.to_string()),
    })
}

fn act(act: Act, tool: &str) {
    let mut now = say(&Ask::Act {
        act,
        tool: tool.into(),
    });
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        let Some(t) = now.tools.iter().find(|t| t.name == tool) else {
            fail(64, &format!("there is no tool named {tool}"))
        };
        let settled = !matches!(t.state, State::Starting | State::Stopping);
        if settled || Instant::now() > until {
            let why = t
                .reason
                .as_ref()
                .map(|r| format!(": {r}"))
                .unwrap_or_default();
            millryte::answer!("{}: {}{why}", t.name, t.summary);
            let want = if act == Act::Stop {
                State::Stopped
            } else {
                State::Running
            };
            std::process::exit(i32::from(t.state != want));
        }
        std::thread::sleep(Duration::from_millis(100));
        now = say(&Ask::Status);
    }
}

/// The app may not read every folder that this terminal may, so it gets a copy.
fn update(file: &str) -> ! {
    let home = home();
    // Before anything is copied.
    say(&Ask::Status);
    let from = Files::of(file.into());
    let not = |why: &str| -> ! {
        millryte::answer!("{}", words::not_accepted(why));
        std::process::exit(1)
    };
    let unread = |e: std::io::Error| format!("it could not be read: {e}");
    let at = offers::make_handed(&home).unwrap_or_else(|e| not(&unread(e)));
    let to = Files::of(at.join(offers::HANDED));
    let copied =
        std::fs::copy(&from.zip, &to.zip)
            .map_err(unread)
            .and_then(|_| match std::fs::copy(&from.sum, &to.sum) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(Not::NoSum.to_string()),
                r => r.map(|_| ()).map_err(unread),
            });
    let name = at.file_name().unwrap_or_default().to_string_lossy();
    let said = copied.map(|()| hand_over(&home, &name));
    let _ = std::fs::remove_dir_all(&at);
    match said {
        Err(why) => not(&why),
        Ok(Ok((accepted, text))) => {
            millryte::answer!("{text}");
            std::process::exit(i32::from(!accepted))
        }
        Ok(Err(_)) => fail(69, words::NO_ANSWER),
    }
}

fn check() -> ! {
    match control::check(&home()) {
        Ok((good, text)) => {
            millryte::answer!("{text}");
            std::process::exit(i32::from(!good))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotConnected => fail(69, &e.to_string()),
        Err(_) => fail(69, words::NO_ANSWER_TO_CHECK),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["status"] => millryte::answer!("{}", say(&Ask::Status).text().trim_end()),
        ["status", "--json"] => match serde_json::to_string_pretty(&say(&Ask::Status)) {
            Ok(s) => millryte::answer!("{s}"),
            Err(e) => fail(1, &e.to_string()),
        },
        ["start", tool] => act(Act::Start, tool),
        ["stop", tool] => act(Act::Stop, tool),
        ["update", file] => update(file),
        ["check"] => check(),
        ["restart", tool] => act(Act::Restart, tool),
        // For the app, which must not ask macOS this itself. Not in the help.
        ["port-holder", port] => match port.parse().ok().and_then(millryte::ports::holder) {
            Some(who) => millryte::answer!("{who}"),
            None => std::process::exit(1),
        },
        // Where the app looks for Allele: `scripts/trial.sh check` asks a test copy.
        ["allele-socket"] => match Config::built_in() {
            Ok(c) => millryte::answer!("{}", millryte::across::allele::socket(&c).display()),
            Err(e) => fail(69, &format!("this command is not inside the app: {e}")),
        },
        // The same, about the stores (part 4). Without its last line, there was no answer.
        ["store-holders", ref stores @ ..] => {
            let stores: Vec<PathBuf> = stores.iter().map(PathBuf::from).collect();
            if let Err(e) = millryte::update::look::store_holders(&stores, &mut std::io::stdout()) {
                fail(1, &e.to_string());
            }
        }
        // Whose programs these are, only to name them.
        ["whose", ref rest @ ..] => {
            if let Err(e) = millryte::update::sessions::say_whose(rest, &mut std::io::stdout()) {
                fail(1, &e.to_string());
            }
        }
        ["version" | "--version" | "-V"] => {
            millryte::answer!("millryte {}", env!("CARGO_PKG_VERSION"))
        }
        ["help" | "--help" | "-h"] => millryte::answer!("{}", HELP.trim_end()),
        _ => {
            millryte::tell!("{}", HELP.trim_end());
            std::process::exit(64)
        }
    }
}
