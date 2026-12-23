//! Which agent session a program belongs to, only to name it in the menu. **Nothing is decided by this:** whether an update
//! goes ahead is known before anybody asks, and without an answer the program is named by its number.
//!
//! Claude Code keeps a record of each session that runs, `~/.claude/sessions/<pid>.json`. Nobody promises that it stays as
//! it is, so all that does not fit means "no session". It is asked for by a program of its own, `millryte whose`, because
//! macOS can keep the one who asks about a stuck program for ever. See look.rs.

use super::look::Program;
use super::started;
use crate::{env, spawn};
use serde::{Deserialize, Serialize};
use std::io::{Read, Result, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long the update's end may wait for names.
pub const LIMIT: Duration = Duration::from_secs(1);
/// More than any chain of programs that somebody works in.
const PARENTS: usize = 32;
const LONGEST_RECORD: u64 = 64 * 1024;
const LONGEST_NAME: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// Of the session itself. Two can have the same name.
    pub pid: i32,
    pub name: String,
    /// The folder it works in. A session that was renamed in Allele can have its old name here, and is found by this.
    pub project: Option<String>,
}

/// What is known about a program that somebody has to close.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Whose {
    pub pid: i32,
    pub session: Option<Session>,
    /// Started again in the same way, it comes through the launcher. If not, it would be the same old program again.
    pub restart: bool,
}

/// Who has the data of tools open, and so holds up an update.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holding {
    /// By name, each once.
    pub tools: Vec<String>,
    pub by: Vec<Holder>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    pub program: Program,
    pub session: Option<Session>,
    pub restart: bool,
}

impl Holding {
    pub fn new(
        open: &[(Program, PathBuf)],
        stores: &[(String, PathBuf)],
        whose: &[Whose],
    ) -> Holding {
        let mut all = Holding::default();
        for (tool, at) in stores {
            if open.iter().any(|(_, s)| s == at) && !all.tools.contains(tool) {
                all.tools.push(tool.clone());
            }
        }
        for (p, _) in open {
            if all.by.iter().any(|h| h.program.pid == p.pid) {
                continue;
            }
            let known = whose.iter().find(|w| w.pid == p.pid);
            all.by.push(Holder {
                program: p.clone(),
                session: known.and_then(|w| w.session.clone()),
                restart: known.is_some_and(|w| w.restart),
            });
        }
        all
    }
}

pub fn records() -> PathBuf {
    env::home().join(".claude/sessions")
}

/// Ask about these programs. One that is missing in the answer is not known. `helper` is the `millryte` command or the
/// helper, and `home` is Millryte's folder.
pub fn whose(
    helper: &Path,
    records: &Path,
    home: &Path,
    pids: &[i32],
    limit: Duration,
) -> Vec<Whose> {
    let launcher = home.join("launcher");
    let (Some(records), Some(launcher)) = (records.to_str(), launcher.to_str()) else {
        return vec![];
    };
    let pids: Vec<String> = pids.iter().map(i32::to_string).collect();
    let mut args = vec!["whose", records, launcher];
    args.extend(pids.iter().map(String::as_str));
    let said = spawn::output(helper, &args, limit).unwrap_or_default();
    said.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

// ---------------------------------------------------------------- the asker

/// What `millryte whose <records> <launcher> <pid>...` does. Never call this in the app or the helper.
pub fn say_whose(args: &[&str], to: &mut impl Write) -> Result<()> {
    let [records, launcher, pids @ ..] = args else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    for pid in pids.iter().filter_map(|p| p.parse().ok()) {
        let w = Whose {
            pid,
            session: session(Path::new(records), pid),
            restart: leads_to(pid, Path::new(launcher)),
        };
        writeln!(to, "{}", serde_json::to_string(&w)?)?;
    }
    to.flush()
}

/// The nearest one among the programs that started this one.
fn session(records: &Path, mut pid: i32) -> Option<Session> {
    for _ in 0..PARENTS {
        if pid <= 1 {
            return None;
        }
        let about = started::about(pid)?;
        if let Some(s) = record(records, pid, about.pbi_start_tvsec) {
            return Some(s);
        }
        pid = about.pbi_ppid as i32;
    }
    None
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    pid: i32,
    name: String,
    /// In UTC, as in `Wed Dec 23 11:32:16 2026`.
    proc_start: String,
    cwd: Option<PathBuf>,
}

/// `began`: a record that was left behind can have the number of a program that began later.
fn record(records: &Path, pid: i32, began: u64) -> Option<Session> {
    let at = records.join(format!("{pid}.json"));
    // Anything else could keep the one who reads it.
    if !std::fs::metadata(&at).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    let f = std::fs::File::open(&at).ok()?;
    f.take(LONGEST_RECORD).read_to_string(&mut text).ok()?;
    let r: Record = serde_json::from_str(&text).ok()?;
    let start: Vec<&str> = r.proc_start.split_whitespace().collect();
    if r.pid != pid || start.join(" ") != utc(began)? {
        return None;
    }
    Some(Session {
        pid,
        name: plain(&r.name)?,
        project: r.cwd.as_deref().and_then(|c| project(c, &env::home())),
    })
}

fn utc(seconds: u64) -> Option<String> {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let at = libc::time_t::try_from(seconds).ok()?;
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::gmtime_r(&at, &mut t) }.is_null() {
        return None;
    }
    let (day, month) = (DAYS[t.tm_wday as usize], MONTHS[t.tm_mon as usize]);
    Some(format!(
        "{day} {month} {} {:02}:{:02}:{:02} {}",
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec,
        t.tm_year + 1900
    ))
}

/// In Allele the last folder is only a number, and the project is the one above it.
fn project(cwd: &Path, home: &Path) -> Option<String> {
    if cwd == home {
        return None;
    }
    let inside = cwd.strip_prefix(home.join(".allele/sessions"));
    let name = match inside.ok().and_then(|p| p.iter().next()) {
        Some(project) => project,
        None => cwd.file_name()?,
    };
    plain(&name.to_string_lossy())
}

/// Text from outside, as one short line. Nothing in it can break the line or turn the text around it.
fn plain(text: &str) -> Option<String> {
    let unseen = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let text = text.replace(unseen, " ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let short = match text.char_indices().nth(LONGEST_NAME) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text,
    };
    (!short.is_empty()).then_some(short)
}

/// Whether the path that a program was started from is the launcher now.
fn leads_to(pid: i32, launcher: &Path) -> bool {
    let id = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
    let from = started_from(pid).filter(|p| p.is_absolute());
    from.and_then(|p| id(&p))
        .is_some_and(|f| Some(f) == id(launcher))
}

/// The path as it was given then. macOS keeps it, also when another file is there now.
fn started_from(pid: i32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    // As long as arguments can be. With less room macOS gives only their end.
    let mut all = vec![0u8; 1 << 20];
    let mut n = all.len();
    let r = unsafe {
        let to = all.as_mut_ptr().cast();
        libc::sysctl(mib.as_mut_ptr(), 3, to, &mut n, std::ptr::null_mut(), 0)
    };
    if r != 0 {
        return None;
    }
    // First the number of arguments, then the path.
    let path = all.get(size_of::<i32>()..n)?.split(|b| *b == 0).next()?;
    (!path.is_empty()).then(|| std::ffi::OsString::from_vec(path.to_vec()).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_one_short_line() {
        assert_eq!(plain("Fix the login").unwrap(), "Fix the login");
        assert_eq!(plain(" Fix\n\n the\tlogin\u{7} ").unwrap(), "Fix the login");
        assert_eq!(plain("a\u{202e}b\u{2028}c\u{200b}d").unwrap(), "a b c d");
        for nothing in ["", " \n", "\u{202e}"] {
            assert_eq!(plain(nothing), None);
        }
        let long = plain(&"ä".repeat(5000)).unwrap();
        assert_eq!(long, format!("{}…", "ä".repeat(60)));
        assert_eq!(plain(&"ä".repeat(60)).unwrap(), "ä".repeat(60));
    }

    #[test]
    fn the_project_is_the_folder_or_alleles() {
        let of = |p: &str| project(Path::new(p), Path::new("/Users/a"));
        assert_eq!(of("/Users/a/code/website").unwrap(), "website");
        let allele = "/Users/a/.allele/sessions/shop/12ab34cd";
        assert_eq!(of(allele).unwrap(), "shop");
        assert_eq!(of(&format!("{allele}/src")).unwrap(), "shop");
        assert_eq!(of("/Users/a"), None);
        assert_eq!(of("/"), None);
    }

    #[test]
    fn the_time_is_written_as_in_a_record() {
        assert_eq!(utc(0).unwrap(), "Thu Jan 1 00:00:00 1970");
        assert_eq!(utc(1_709_210_096).unwrap(), "Thu Feb 29 12:34:56 2024");
    }
}
