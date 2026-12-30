//! The environment a tool gets: the user's own `PATH`, and none of the variables that mean something to a tool.
//!
//! A program that macOS starts at login gets a short `PATH`, without `gh` or `floor`, which Review Desk and the
//! rulebook run. The fix is Allele's: ask the user's login shell once. The subtlety is telling a short `PATH` from
//! a terminal's. macOS builds it from `/etc/paths` and `/etc/paths.d`, so only an entry that is in neither shows
//! that a shell's own settings were read.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Removed before the app adds the ones it means (see "The environment" in the agreement).
pub const NOT_FOR_TOOLS: [&str; 8] = [
    "MILLRYTE_LOCK_FD",
    "MILLRYTE_SAFE_MODE",
    // Who made a call from another Mac. The app says so itself, for each call.
    "MILLRYTE_CALLER",
    "DRAFTING_DESK_DB",
    "REVIEW_DESK_DB",
    "FLOOR_DB",
    "RULEBOOK_DB",
    // launchd's name for this app. A program that has it can take itself for the app.
    "XPC_SERVICE_NAME",
];

/// Used only when /etc/paths cannot be read. Too long a list costs one needless question to the shell.
const STOCK: &str = "/usr/local/bin\n/System/Cryptexes/App/usr/bin\n/usr/bin\n/bin\n/usr/sbin\n/sbin\n/Library/Apple/usr/bin";

/// The user's entry in the system's list. launchd does not promise `HOME` or `SHELL`.
fn user(field: impl Fn(&libc::passwd) -> *mut libc::c_char) -> Option<OsString> {
    // getpwuid's answer is shared by the whole program.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap();
    unsafe {
        let p = libc::getpwuid(libc::getuid()).as_ref()?;
        let s = field(p);
        (!s.is_null()).then(|| OsStr::from_bytes(CStr::from_ptr(s).to_bytes()).to_owned())
    }
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .or_else(|| user(|p| p.pw_dir))
        .map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

fn shell() -> PathBuf {
    std::env::var_os("SHELL")
        .filter(|h| !h.is_empty())
        .or_else(|| user(|p| p.pw_shell))
        .map_or_else(|| PathBuf::from("/bin/zsh"), PathBuf::from)
}

fn stock() -> BTreeSet<String> {
    let mut text = std::fs::read_to_string("/etc/paths").unwrap_or_else(|_| STOCK.into());
    for f in std::fs::read_dir("/etc/paths.d")
        .into_iter()
        .flatten()
        .flatten()
    {
        text.push('\n');
        text.push_str(&std::fs::read_to_string(f.path()).unwrap_or_default());
    }
    let mut all: BTreeSet<String> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    // What launchd gives when nothing was configured.
    all.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(str::to_owned));
    all
}

/// Whether nothing in this `PATH` came from the user's own settings.
fn is_short(path: &str, stock: &BTreeSet<String>) -> bool {
    path.split(':')
        .filter(|e| !e.is_empty())
        .all(|e| stock.contains(e))
}

/// Ask a shell for the `PATH` it gives the user: as a login shell and an interactive one, so that every file the
/// user may have set it in is read.
fn ask(shell: &Path, limit: Duration) -> Option<String> {
    let out = crate::spawn::output(shell, &["-ilc", r#"command printf '\n%s' "$PATH""#], limit)?;
    // Such a shell may print a greeting first.
    let path = out.lines().last()?.trim();
    path.contains(':').then(|| path.to_owned())
}

/// These variables as the user's own programs have them. The app has them itself if a terminal started it, and otherwise the login shell
/// is asked, which can take 10 seconds. One that is empty or not set is left out. `None`: the shell does not say.
pub fn of_user(names: &[&str]) -> Option<BTreeMap<String, OsString>> {
    let mine = std::env::var("PATH").unwrap_or_default();
    let mut all = if is_short(&mine, &stock()) {
        ask_for(&shell(), names, Duration::from_secs(10))?
    } else {
        BTreeMap::new()
    };
    let own = |n: &&str| Some((n.to_string(), std::env::var_os(n)?));
    all.extend(names.iter().filter_map(own));
    all.retain(|_, v| !v.is_empty());
    Some(all)
}

fn ask_for(shell: &Path, names: &[&str], limit: Duration) -> Option<BTreeMap<String, OsString>> {
    // A mark between them that no path has. They are on the last line, as in `ask`.
    let all: Vec<_> = names.iter().map(|n| format!("\"${n}\"")).collect();
    let command = format!(
        "command printf '\\n'; command printf '%s\\037' {}",
        all.join(" ")
    );
    let out = crate::spawn::output(shell, &["-ilc", &command], limit)?;
    let values: Vec<_> = out.lines().last()?.split('\u{1f}').collect();
    // Each value has a mark after it.
    (values.len() == names.len() + 1).then(|| {
        let each = names.iter().zip(values);
        each.map(|(n, v)| (n.to_string(), v.into())).collect()
    })
}

type Then = Box<dyn FnOnce(String) + Send>;

/// What is known of the user's `PATH`, and who waits for it.
struct Asked {
    known: Option<String>,
    asking: bool,
    waiting: Vec<Then>,
}

static ASKED: Mutex<Asked> = Mutex::new(Asked {
    known: None,
    asking: false,
    waiting: Vec::new(),
});

/// The user's own `PATH`, if a shell has given it.
pub fn known_path() -> Option<String> {
    ASKED.lock().unwrap().known.clone()
}

/// The user's own `PATH` as it is now. Can take 10 seconds. `None` when the shell does not say.
pub fn path_now() -> Option<String> {
    let mine = std::env::var("PATH").unwrap_or_default();
    if is_short(&mine, &stock()) {
        ask(&shell(), Duration::from_secs(10))
    } else {
        Some(mine)
    }
}

/// Give the user's own `PATH` to `then`, at once or on another thread: a shell can take long, and nobody may wait
/// for it who has something else to do. Everyone who asks meanwhile gets the same answer.
///
/// Asked for once, and again at the next start of a tool if there was no answer: right after a login the Mac is
/// busy, and a tool started then must not stay without `gh` for good.
pub fn user_path(then: impl FnOnce(String) + Send + 'static) {
    let mut a = ASKED.lock().unwrap();
    let mine = std::env::var("PATH").unwrap_or_default();
    if a.known.is_none() && !is_short(&mine, &stock()) {
        a.known = Some(mine.clone());
    }
    if let Some(p) = a.known.clone() {
        drop(a);
        return then(p);
    }
    a.waiting.push(Box::new(then));
    if std::mem::replace(&mut a.asking, true) {
        return;
    }
    drop(a);
    std::thread::spawn(move || {
        let answer = ask(&shell(), Duration::from_secs(10));
        if answer.is_none() {
            crate::tell!(
                "millryte: the login shell did not give a PATH, so tools may not find gh or floor"
            );
        }
        let mut a = ASKED.lock().unwrap();
        a.known = answer.clone();
        a.asking = false;
        let waiting = std::mem::take(&mut a.waiting);
        drop(a);
        let path = answer.unwrap_or(mine);
        for then in waiting {
            then(path.clone());
        }
    });
}

/// What a tool gets: `base` without the variables above, with `path`, and then `extra`.
pub fn for_tool(
    base: impl Iterator<Item = (OsString, OsString)>,
    path: &str,
    extra: &BTreeMap<String, String>,
) -> Vec<(OsString, OsString)> {
    let mut all: BTreeMap<OsString, OsString> = base
        .filter(|(k, _)| !NOT_FOR_TOOLS.iter().any(|n| k == n))
        .collect();
    all.insert("PATH".into(), path.into());
    all.extend(extra.iter().map(|(k, v)| (k.into(), v.into())));
    all.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_path_from_launchd_is_told_from_a_terminals() {
        let s = stock();
        assert!(is_short("/usr/bin:/bin:/usr/sbin:/sbin", &s));
        assert!(is_short("", &s));
        assert!(is_short("/usr/local/bin:/usr/bin:/bin", &s));
        assert!(!is_short("/Users/someone/.cargo/bin:/usr/bin:/bin", &s));
        assert!(!is_short("/usr/bin-extra:/usr/bin", &s));
    }

    fn fake_shell(dir: &Path, body: &str) -> PathBuf {
        let f = dir.join("shell");
        std::fs::write(&f, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        f
    }

    #[test]
    fn the_shells_answer_is_the_last_line() {
        let d = tempfile::tempdir().unwrap();
        let s = fake_shell(
            d.path(),
            "[ \"$1\" = -ilc ] || exit 1\nprintf 'Welcome!'\nPATH=/mine/bin:/bin\neval \"$2\"",
        );
        assert_eq!(
            ask(&s, Duration::from_secs(30)).as_deref(),
            Some("/mine/bin:/bin")
        );
    }

    #[test]
    fn the_shell_says_which_variables_it_sets() {
        let d = tempfile::tempdir().unwrap();
        let s = fake_shell(d.path(), "printf 'Welcome!'\nA_DB='/a b/x.db'\neval \"$2\"");
        let got = ask_for(&s, &["A_DB", "NOT_SET_DB"], Duration::from_secs(30)).unwrap();
        assert_eq!(got["A_DB"], "/a b/x.db");
        assert_eq!(got["NOT_SET_DB"], "");
        let s = fake_shell(d.path(), "echo no");
        assert_eq!(ask_for(&s, &["A_DB"], Duration::from_secs(30)), None);
    }

    #[test]
    fn a_shell_that_hangs_or_fails_gives_nothing() {
        let d = tempfile::tempdir().unwrap();
        let s = fake_shell(d.path(), "exec /bin/sleep 20");
        assert_eq!(ask(&s, Duration::from_millis(200)), None);
        let s = fake_shell(d.path(), "echo /a:/b; exit 1");
        assert_eq!(ask(&s, Duration::from_secs(5)), None);
    }

    #[test]
    fn a_tool_gets_none_of_the_variables_that_would_mislead_it() {
        assert!(NOT_FOR_TOOLS.contains(&"XPC_SERVICE_NAME"));
        let base = NOT_FOR_TOOLS
            .iter()
            .chain(&["LANG", "PATH"])
            .map(|k| (OsString::from(k), OsString::from("from outside")));
        let extra = BTreeMap::from([("FLOOR_DB".to_string(), "/copy.db".to_string())]);
        let got = for_tool(base, "/mine:/bin", &extra);
        let want: Vec<(OsString, OsString)> = [
            ("FLOOR_DB", "/copy.db"),
            ("LANG", "from outside"),
            ("PATH", "/mine:/bin"),
        ]
        .map(|(k, v)| (k.into(), v.into()))
        .to_vec();
        assert_eq!(got, want);
    }
}
