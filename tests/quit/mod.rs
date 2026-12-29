//! An app that a test asks to end. One that hangs then is a fault that the user would meet, so it fails the test and is not waited for
//! without end.
//!
//! What such an app has logged is printed, and on GitHub everybody can read that. See `masked`.

// Not every test program uses all of it.
#![allow(dead_code)]

use std::io::Read;
use std::os::fd::AsRawFd;
use std::process::{Child, ExitStatus};
use std::time::{Duration, Instant};

/// Much more than it needs: it gives its tools 5 seconds, and other Macs a few more.
const LIMIT: Duration = Duration::from_secs(30);

/// Asks it to end, as at a logout. `said` is asked for what it has logged, once it has ended.
///
/// The error is for `fails`, after everything else is cleaned up.
pub fn ask(app: &mut Child, said: impl FnOnce(&mut Child) -> String) -> Result<ExitStatus, String> {
    ask_within(LIMIT, app, said)
}

pub fn ask_within(
    limit: Duration,
    app: &mut Child,
    said: impl FnOnce(&mut Child) -> String,
) -> Result<ExitStatus, String> {
    // If it has ended already, its number may be somebody else's by now.
    if let Some(s) = app.try_wait().unwrap() {
        return Ok(s);
    }
    for signal in [libc::SIGTERM, libc::SIGCONT] {
        // The second is for one that a test has stopped.
        unsafe { libc::kill(app.id() as i32, signal) };
    }
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if let Some(s) = app.try_wait().unwrap() {
            return Ok(s);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    app.kill().unwrap();
    app.wait().unwrap();
    let said = said(app);
    // Only lines of the app's own. A backtrace, or what a tool says, can have anything in it.
    let own = |l: &&str| l.starts_with("millryte: ") || l.starts_with("headless: ");
    let (lines, others): (Vec<_>, Vec<_>) = said.lines().partition(own);
    let last = masked(&lines[lines.len().saturating_sub(20)..].join("\n"));
    let others = others.len();
    let thread = std::thread::current();
    let test = thread.name().unwrap_or("a thread of a test");
    Err(format!(
        "{test}: the app was asked to end and still ran after {limit:?}. The last that it logged, without {others} \
         lines of another kind:\n{last}"
    ))
}

/// For a `Drop`. A second failure on the way out would end the whole program, so it is only said then.
#[track_caller]
pub fn fails(asked: Result<ExitStatus, String>) {
    match asked {
        Err(why) if std::thread::panicking() => millryte::tell!("{why}"),
        Err(why) => panic!("{why}"),
        Ok(_) => {}
    }
}

/// `ask`, in the middle of a test.
#[track_caller]
pub fn quits(app: &mut Child, said: impl FnOnce(&mut Child) -> String) -> ExitStatus {
    match ask(app, said) {
        Ok(s) => s,
        Err(why) => panic!("{why}"),
    }
}

/// What it has said on its error output, if that is a pipe. For one that has ended.
pub fn piped(app: &mut Child) -> String {
    let mut said = vec![];
    if let Some(mut e) = app.stderr.take() {
        // What it started can still have the other end.
        unsafe { libc::fcntl(e.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
        let _ = e.read_to_end(&mut said);
    }
    String::from_utf8_lossy(&said).into_owned()
}

/// Without folders, keys, tickets and the numbers that two people compare: `…` stands for each.
pub fn masked(text: &str) -> String {
    let mut text = text.to_owned();
    // Whole, because a folder's name can have a space.
    for name in ["TMPDIR", "MILLRYTE_TEST_DIR", "HOME"] {
        let at = std::env::var(name).unwrap_or_default();
        let at = at.trim_end_matches('/');
        if at.len() > 1 {
            text = text.replace(at, "/…");
        }
    }
    let lines = text.lines().map(|l| {
        let words: Vec<_> = l.split(' ').map(word).collect();
        let three = |w: &str| {
            let w = w.trim_matches(|c: char| !c.is_alphanumeric());
            w.len() == 3 && w.bytes().all(|b| b.is_ascii_digit())
        };
        let code = |i: usize| three(&words[i]) && words.get(i + 1).is_some_and(|w| three(w));
        let shown = (0..words.len()).map(|i| {
            let hide = code(i) || i > 0 && code(i - 1);
            if hide {
                "…"
            } else {
                words[i].as_str()
            }
        });
        shown.collect::<Vec<_>>().join(" ")
    });
    lines.collect::<Vec<_>>().join("\n")
}

fn word(w: &str) -> String {
    // A path from the top, also after a quote or a bracket: only its last name. `src/app.rs` stays.
    let top = w
        .find('/')
        .filter(|i| !w[..*i].ends_with(char::is_alphanumeric));
    let w = match top {
        Some(i) => format!("{}…{}", &w[..i], &w[w.rfind('/').unwrap()..]),
        None => w.to_owned(),
    };
    // Keys and tickets are long, and a number can also be written in one piece.
    let mut out = String::new();
    for part in w.split_inclusive(|c: char| !c.is_ascii_alphanumeric()) {
        let run = part.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
        let digits = run.bytes().filter(u8::is_ascii_digit).count();
        let secret = run.len() >= 16 && digits > 0 || run.len() >= 6 && digits == run.len();
        out += if secret { "…" } else { run };
        out += &part[run.len()..];
    }
    out
}
