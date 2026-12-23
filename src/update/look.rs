//! Who has a store open. Asking macOS about a program that is stuck in the kernel gets the one who asks stuck too, and no
//! signal ends that. So each look is a program of its own, the asker: `millryte store-holders <store>...`.

use super::lock::Alone;
use super::sessions::{self, Holding};
use crate::spawn::{self, Program as Start};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Error, ErrorKind, Result, Write};
use std::marker::PhantomData;
use std::mem::size_of;
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long one look may take.
pub const LIMIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    pub pid: i32,
    pub name: String,
}

impl std::fmt::Display for Program {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let name = if self.name.is_empty() {
            "a program"
        } else {
            &self.name
        };
        write!(f, "{name} (pid {})", self.pid)
    }
}

/// A look that did not find everything closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotQuiet {
    /// Each program, with a store it has open.
    Open(Vec<(Program, PathBuf)>),
    /// macOS did not answer. **This never means "nobody".** With the program that was asked about, if there was one yet.
    NoAnswer(Option<Program>),
}

impl std::fmt::Display for NotQuiet {
    /// With numbers only, for the log.
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            NotQuiet::Open(all) => {
                let mut names: Vec<String> = all.iter().map(|(p, _)| p.to_string()).collect();
                names.dedup();
                let have = if names.len() == 1 { "has" } else { "have" };
                write!(f, "{} still {have} a tool's data open", names.join(", "))
            }
            NotQuiet::NoAnswer(Some(p)) => write!(f, "macOS gave no answer about {p}"),
            NotQuiet::NoAnswer(None) => {
                f.write_str("macOS did not say which programs have a tool's data open")
            }
        }
    }
}

/// Whom to name while one look follows the other. A program that is just starting has for a moment all that its parent has
/// open, so one that the look before did not find is left out. **Only for the text:** for the check, each one counts.
#[derive(Debug, Default)]
pub(super) struct Named {
    before: Option<Vec<(Program, PathBuf)>>,
}

impl Named {
    /// `None` after the first look that found one: nobody can say yet which of them stay. If all are new, all are named.
    pub(super) fn of(&mut self, e: &NotQuiet) -> Option<NotQuiet> {
        let NotQuiet::Open(now) = e else {
            return Some(e.clone());
        };
        let before = self.before.replace(now.clone())?;
        let there = |p: &Program| before.iter().any(|(b, _)| b.pid == p.pid);
        let mut stay = now.clone();
        stay.retain(|(p, _)| there(p));
        Some(if stay.is_empty() {
            e.clone()
        } else {
            NotQuiet::Open(stay)
        })
    }
}

/// The proof that a look found these stores closed, while the lock was held alone. It ends when the lock is let go of.
#[derive(Debug)]
pub struct Quiet<'a> {
    stores: Vec<PathBuf>,
    _lock: PhantomData<&'a Alone>,
}

impl Quiet<'_> {
    pub(super) fn covers(&self, store: &Path) -> Result<()> {
        if self.stores.iter().any(|s| s == store) {
            return Ok(());
        }
        let what = format!("nobody looked who has {} open", store.display());
        Err(Error::new(ErrorKind::InvalidInput, what))
    }
}

/// Looks, one at a time: while an asker that got no answer has not ended, there is no second one.
#[derive(Debug, Clone)]
pub struct Looker {
    /// The `millryte` command.
    helper: PathBuf,
    /// Where the agents' sessions are written down.
    records: PathBuf,
    /// Set until the last asker has really ended: what it was asking about.
    busy: Arc<Mutex<Option<Option<Program>>>>,
}

impl Looker {
    pub fn new(helper: &Path) -> Looker {
        Looker {
            helper: helper.into(),
            records: sessions::records(),
            busy: Arc::default(),
        }
    }

    /// The same with other records, for a test.
    pub fn with_records(helper: &Path, records: &Path) -> Looker {
        Looker {
            records: records.into(),
            ..Looker::new(helper)
        }
    }

    /// Whose the programs are that a look has found, for the text. Only after everything is decided.
    pub fn holding(
        &self,
        open: &[(Program, PathBuf)],
        home: &Path,
        stores: &[(String, PathBuf)],
    ) -> Holding {
        let pids: Vec<i32> = open.iter().map(|(p, _)| p.pid).collect();
        let limit = sessions::LIMIT;
        let whose = sessions::whose(&self.helper, &self.records, home, &pids, limit);
        Holding::new(open, stores, &whose)
    }

    /// One look. One is not enough for an update: a program without the lock may be just closing its store.
    pub fn look<'a>(
        &self,
        _lock: &'a Alone,
        stores: &[PathBuf],
        limit: Duration,
    ) -> std::result::Result<Quiet<'a>, NotQuiet> {
        let open = self.who(stores, limit).map_err(NotQuiet::NoAnswer)?;
        if !open.is_empty() {
            return Err(NotQuiet::Open(open));
        }
        Ok(Quiet {
            stores: stores.to_vec(),
            _lock: PhantomData,
        })
    }

    /// The same question without the lock, only to name programs in the menu. The error is as in `NoAnswer`.
    pub fn who(
        &self,
        stores: &[PathBuf],
        limit: Duration,
    ) -> std::result::Result<Vec<(Program, PathBuf)>, Option<Program>> {
        {
            let mut busy = self.busy.lock().unwrap();
            if let Some(asked) = &*busy {
                return Err(asked.clone());
            }
            *busy = Some(None);
        }
        let mut asking = None;
        let answer = self.ask(stores, Instant::now() + limit, &mut asking);
        // `ask` may have ended the asker already. If not, this is what the next look says.
        if let Some(asked) = &mut *self.busy.lock().unwrap() {
            *asked = asking.clone();
        }
        answer.ok_or(asking)
    }

    fn ask(
        &self,
        stores: &[PathBuf],
        until: Instant,
        asking: &mut Option<Program>,
    ) -> Option<Vec<(Program, PathBuf)>> {
        let busy = self.busy.clone();
        let free = move || *busy.lock().unwrap() = None;
        let names: Option<Vec<&str>> = stores.iter().map(|s| s.to_str()).collect();
        let started = names
            .ok_or(Error::from(ErrorKind::InvalidInput))
            .and_then(|n| {
                let (read, write) = std::io::pipe()?;
                let args: Vec<&str> = ["store-holders"].into_iter().chain(n).collect();
                // It gets no other file, and so not the lock: stuck, it would keep commands out until the Mac restarts.
                let pid = spawn::start(&Start {
                    path: &self.helper,
                    args: &args,
                    env: &[],
                    dir: None,
                    fds: &[(write.as_fd(), 1)],
                })?;
                Ok((pid, read))
            });
        let (pid, read) = match started {
            Ok(x) => x,
            Err(e) => {
                crate::tell!("millryte: cannot look who has a store open: {e}");
                free();
                return None;
            }
        };
        let (tell, told) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(read).lines().map_while(Result::ok) {
                let _ = tell.send(line);
            }
        });
        let mut open = vec![];
        let left = || until.saturating_duration_since(Instant::now());
        let whole = loop {
            // Out of time, or it ended without having asked about them all.
            let Ok(line) = told.recv_timeout(left()) else {
                break false;
            };
            let mut words = line.splitn(3, ' ');
            let (what, pid) = (words.next(), words.next().and_then(|p| p.parse().ok()));
            let rest = words.next().unwrap_or_default();
            match (what, pid) {
                (Some("ask"), Some(pid)) => {
                    let name = String::new();
                    *asking = Some(Program { pid, name });
                }
                (Some("name"), Some(_)) => {
                    if let Some(p) = asking {
                        p.name = rest.into();
                    }
                }
                (Some("open"), Some(_)) => {
                    let store = rest.parse().ok().and_then(|i: usize| stores.get(i));
                    match (&*asking, store) {
                        (Some(p), Some(s)) => open.push((p.clone(), s.clone())),
                        _ => break false,
                    }
                }
                (Some("end"), None) => break true,
                _ => break false,
            }
        };
        let (done, ended) = channel();
        std::thread::spawn(move || {
            spawn::wait_until_ended(pid);
            let _ = done.send(());
        });
        // After its last word it ends by itself. One that is only paused must not block every later look.
        let grace = if whole { left() } else { Duration::ZERO };
        if ended.recv_timeout(grace).is_err() {
            spawn::signal(pid, libc::SIGKILL);
        }
        // Not waited for: one that is stuck in the kernel does not end even so.
        let (tell, freed) = channel();
        std::thread::spawn(move || {
            spawn::reap(pid);
            free();
            let _ = tell.send(());
        });
        let _ = freed.recv_timeout(Duration::from_millis(100));
        whole.then_some(open)
    }
}

// ---------------------------------------------------------------- the asker

/// What `millryte store-holders` does. Never call this in the app or the helper.
///
/// It says which program it is about to ask about, before it does: `ask <pid>`, then `name <pid> <name>`, and
/// `open <pid> <n>` when that program has the n-th store open. `end` comes last. Without it, there was no answer.
pub fn store_holders(stores: &[PathBuf], to: &mut impl Write) -> Result<()> {
    let mut files = vec![];
    for (i, store) in stores.iter().enumerate() {
        // SQLite puts the other two beside the file that a link leads to.
        let real = match std::fs::canonicalize(store) {
            Err(e) if e.kind() == ErrorKind::NotFound => store.clone(),
            other => other?,
        };
        for end in ["", "-wal", "-shm"] {
            let mut p = real.clone().into_os_string();
            p.push(end);
            match std::fs::metadata(&p) {
                Ok(m) => files.push(((m.dev() as u32, m.ino()), i)),
                // Nobody has it open. After a clean close the last two are gone.
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
    }
    let mut pids = vec![0i32; 1 << 16];
    let room = size_of_val(&pids[..]) as i32;
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), room) };
    if n <= 0 {
        return Err(Error::last_os_error());
    }
    pids.truncate(n as usize);
    for pid in pids {
        writeln!(to, "ask {pid}")?;
        to.flush()?;
        let mut name = [0u8; 64];
        let n = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
        let name =
            String::from_utf8_lossy(&name[..n.max(0) as usize]).replace(char::is_control, " ");
        writeln!(to, "name {pid} {name}")?;
        to.flush()?;
        let mut open = has_open(pid, &files)?;
        open.sort_unstable();
        open.dedup();
        for i in open {
            writeln!(to, "open {pid} {i}")?;
        }
    }
    writeln!(to, "end")?;
    to.flush()
}

/// A program that has ended, or is another user's or the system's, which macOS does not show.
const PROGRAM: [i32; 2] = [libc::ESRCH, libc::EPERM];
/// A file that was closed meanwhile, or one that this program may not see. That is not the store: the asker has just read
/// the store's own device and inode.
const FILE: [i32; 5] = [
    libc::EBADF,
    libc::ENOENT,
    libc::ENOTSUP,
    libc::ESRCH,
    libc::EPERM,
];

/// The number of bytes macOS gave, or 0 for an error that means "go on to the next one". Any other error is no answer.
fn answer(n: i32, error: i32, go_on: &[i32]) -> Result<usize> {
    // macOS answers 0 both for an error and for a program with no files.
    if n > 0 || (n == 0 && error == 0) || go_on.contains(&error) {
        return Ok(n.max(0) as usize);
    }
    Err(Error::from_raw_os_error(error))
}

fn asked(go_on: &[i32], ask: impl FnOnce() -> i32) -> Result<usize> {
    unsafe { *libc::__error() = 0 };
    let n = ask();
    answer(n, unsafe { *libc::__error() }, go_on)
}

/// Which of these files a program has open, by device and inode.
fn has_open(pid: i32, files: &[((u32, u64), usize)]) -> Result<Vec<usize>> {
    // `struct vnode_fdinfo` of <sys/proc_info.h>, which the libc crate does not have.
    #[repr(C)]
    struct Found {
        file: [u64; 3],
        vnode: libc::vnode_info,
    }
    const PROC_PIDFDVNODEINFO: i32 = 1;

    let none = libc::proc_fdinfo {
        proc_fd: 0,
        proc_fdtype: 0,
    };
    let mut fds = vec![none; 1024];
    let n = loop {
        let room = size_of_val(&fds[..]);
        let to = fds.as_mut_ptr().cast();
        let n = asked(&PROGRAM, || unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, to, room as i32)
        })?;
        // Full: there may be more.
        if n < room {
            break n;
        }
        fds.resize(fds.len() * 4, none);
    };
    let mut open = vec![];
    for f in &fds[..n / size_of::<libc::proc_fdinfo>()] {
        if f.proc_fdtype != libc::PROX_FDTYPE_VNODE as u32 {
            continue;
        }
        let mut found: Found = unsafe { std::mem::zeroed() };
        let size = size_of::<Found>();
        let to = (&raw mut found).cast();
        let n = asked(&FILE, || unsafe {
            libc::proc_pidfdinfo(pid, f.proc_fd, PROC_PIDFDVNODEINFO, to, size as i32)
        })?;
        if n == 0 {
            continue;
        }
        if n != size {
            return Err(Error::other(format!("{n} bytes about a file, not {size}")));
        }
        let at = &found.vnode.vi_stat;
        let same = files
            .iter()
            .filter(|(id, _)| *id == (at.vst_dev, at.vst_ino));
        open.extend(same.map(|(_, i)| *i));
    }
    Ok(open)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_that_only_one_look_found_is_not_named() {
        let open = |pids: &[i32]| {
            let name = String::new();
            let p = |&pid| {
                (
                    Program {
                        pid,
                        name: name.clone(),
                    },
                    "/s".into(),
                )
            };
            NotQuiet::Open(pids.iter().map(p).collect())
        };
        let mut n = Named::default();
        assert_eq!(n.of(&open(&[1, 7])), None, "one look is not enough");
        assert_eq!(n.of(&open(&[2, 7])), Some(open(&[7])));
        let none = NotQuiet::NoAnswer(None);
        assert_eq!(n.of(&none), Some(none.clone()));
        assert_eq!(n.of(&open(&[2, 7])), Some(open(&[2, 7])), "both stay");
        // Somebody has it open, so somebody is named.
        assert_eq!(n.of(&open(&[8, 9])), Some(open(&[8, 9])));
    }

    #[test]
    fn the_table_of_errors() {
        for e in [libc::ESRCH, libc::EPERM] {
            assert_eq!(answer(0, e, &PROGRAM).unwrap(), 0);
            assert_eq!(answer(-1, e, &PROGRAM).unwrap(), 0);
        }
        for e in [
            libc::EBADF,
            libc::ENOENT,
            libc::ENOTSUP,
            libc::ESRCH,
            libc::EPERM,
        ] {
            assert_eq!(answer(0, e, &FILE).unwrap(), 0);
        }
        // Anything else is no answer.
        for e in [libc::EINVAL, libc::ENOMEM, libc::EIO, libc::EINTR] {
            assert!(answer(0, e, &PROGRAM).is_err() && answer(0, e, &FILE).is_err());
        }
        for e in [libc::EBADF, libc::ENOENT, libc::ENOTSUP] {
            assert!(answer(0, e, &PROGRAM).is_err());
        }
        assert!(answer(-1, 0, &FILE).is_err());
        assert_eq!(answer(0, 0, &PROGRAM).unwrap(), 0, "no files");
        assert_eq!(answer(8, libc::EIO, &PROGRAM).unwrap(), 8, "an old error");
    }

    #[test]
    fn there_is_no_second_asker_while_the_first_has_not_ended() {
        let l = Looker::new(Path::new("/no/such/helper"));
        let stuck = Program {
            pid: 812,
            name: "stuck".into(),
        };
        *l.busy.lock().unwrap() = Some(Some(stuck.clone()));
        assert_eq!(l.who(&[], LIMIT), Err(Some(stuck)));
        *l.busy.lock().unwrap() = None;
        assert_eq!(l.who(&[], LIMIT), Err(None), "it cannot be started");
        assert!(l.busy.lock().unwrap().is_none(), "and holds up nobody");
    }
}
