//! The only way this app starts a program.
//!
//! macOS makes a pipe and marks it close-on-exec in two steps, so a program started from another thread in
//! between would get the write end of a tool's pipe, and that tool would then not notice the app dying (part 2).
//! `POSIX_SPAWN_CLOEXEC_DEFAULT` closes everything that is not named here, whatever its mark. The standard
//! library's `Command` does not set it, so `Command` must not be used anywhere in the app.

use std::ffi::{CString, OsStr, OsString};
use std::io::{Error, Read, Result};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null_mut;
use std::time::{Duration, Instant};

pub struct Program<'a> {
    pub path: &'a Path,
    pub args: &'a [&'a str],
    pub env: &'a [(OsString, OsString)],
    pub dir: Option<&'a Path>,
    /// What the program gets, and as which number. 0, 1 and 2 are `/dev/null` unless given. Nothing else is open.
    pub fds: &'a [(BorrowedFd<'a>, i32)],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    Signal(i32),
}

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Exit::Code(c) => write!(f, "it ended with code {c}"),
            Exit::Signal(s) => write!(f, "it was ended by signal {s}"),
        }
    }
}

fn c(s: &OsStr) -> Result<CString> {
    CString::new(s.as_bytes()).map_err(|_| Error::from_raw_os_error(libc::EINVAL))
}

/// posix_spawn and its helpers return the error instead of setting errno.
fn ok(r: i32) -> Result<()> {
    if r == 0 {
        Ok(())
    } else {
        Err(Error::from_raw_os_error(r))
    }
}

/// Start a program, in this app's process group, and give its process id. The caller must `reap` it.
pub fn start(p: &Program) -> Result<i32> {
    start_as(p, 0)
}

/// The same, but it does nothing before it gets SIGCONT. If this app ends before that, it stays there, paused.
pub fn start_paused(p: &Program) -> Result<i32> {
    start_as(p, libc::POSIX_SPAWN_START_SUSPENDED)
}

fn start_as(p: &Program, more: i32) -> Result<i32> {
    let null = std::fs::File::options()
        .read(true)
        .write(true)
        .open("/dev/null")?;
    let mut wanted: Vec<(i32, i32)> = (0..3)
        .filter(|n| !p.fds.iter().any(|(_, to)| to == n))
        .map(|n| (null.as_raw_fd(), n))
        .collect();
    wanted.extend(p.fds.iter().map(|(from, to)| (from.as_raw_fd(), *to)));
    // Copies first, well out of the way, so that no copy lands on a number that is still to be copied from.
    let copies: Vec<(OwnedFd, i32)> = wanted
        .into_iter()
        .map(|(from, to)| {
            let n = unsafe { libc::fcntl(from, libc::F_DUPFD_CLOEXEC, 64) };
            if n < 0 {
                return Err(Error::last_os_error());
            }
            Ok((unsafe { OwnedFd::from_raw_fd(n) }, to))
        })
        .collect::<Result<_>>()?;

    let path = c(p.path.as_os_str())?;
    let mut args = vec![path.clone()];
    for a in p.args {
        args.push(c(OsStr::new(a))?);
    }
    let mut env = Vec::new();
    for (k, v) in p.env {
        let mut line = k.clone();
        line.push("=");
        line.push(v);
        env.push(c(&line)?);
    }
    let list = |v: &[CString]| -> Vec<*mut libc::c_char> {
        v.iter()
            .map(|s| s.as_ptr().cast_mut())
            .chain([null_mut()])
            .collect()
    };
    let (argv, envp) = (list(&args), list(&env));
    let dir = p.dir.map(|d| c(d.as_os_str())).transpose()?;

    unsafe {
        let mut files: libc::posix_spawn_file_actions_t = std::mem::zeroed();
        let mut attr: libc::posix_spawnattr_t = std::mem::zeroed();
        ok(libc::posix_spawn_file_actions_init(&mut files))?;
        if let Err(e) = ok(libc::posix_spawnattr_init(&mut attr)) {
            libc::posix_spawn_file_actions_destroy(&mut files);
            return Err(e);
        }
        let r = (|| {
            for (from, to) in &copies {
                ok(libc::posix_spawn_file_actions_adddup2(
                    &mut files,
                    from.as_raw_fd(),
                    *to,
                ))?;
            }
            if let Some(d) = &dir {
                ok(libc::posix_spawn_file_actions_addchdir_np(
                    &mut files,
                    d.as_ptr(),
                ))?;
            }
            // The app blocks the signals it waits for, and Rust ignores SIGPIPE. A tool must get neither habit.
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            ok(libc::posix_spawnattr_setsigmask(&mut attr, &set))?;
            for s in [libc::SIGPIPE, libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
                libc::sigaddset(&mut set, s);
            }
            ok(libc::posix_spawnattr_setsigdefault(&mut attr, &set))?;
            let flags = libc::POSIX_SPAWN_CLOEXEC_DEFAULT
                | libc::POSIX_SPAWN_SETSIGMASK
                | libc::POSIX_SPAWN_SETSIGDEF
                | more;
            ok(libc::posix_spawnattr_setflags(
                &mut attr,
                flags as libc::c_short,
            ))?;
            let mut pid = 0;
            ok(libc::posix_spawn(
                &mut pid,
                path.as_ptr(),
                &files,
                &attr,
                argv.as_ptr(),
                envp.as_ptr(),
            ))?;
            Ok(pid)
        })();
        libc::posix_spawnattr_destroy(&mut attr);
        libc::posix_spawn_file_actions_destroy(&mut files);
        r
    }
}

/// Wait until a program has ended, without collecting it. Its id stays its own until `reap`, so a signal sent
/// meanwhile cannot reach another program that was given the same number.
///
/// On macOS `waitid` also returns for a program that was only paused, and again at once each time it is asked. So
/// it is only asked, and the waiting is done with kqueue.
pub fn wait_until_ended(pid: i32) {
    let queue = unsafe { libc::kqueue() };
    let queue = (queue >= 0).then(|| unsafe { OwnedFd::from_raw_fd(queue) });
    while !has_ended(pid) {
        let quiet = queue.as_ref().is_some_and(|q| {
            let mut e: libc::kevent = unsafe { std::mem::zeroed() };
            e.ident = pid as usize;
            e.filter = libc::EVFILT_PROC;
            e.flags = libc::EV_ADD | libc::EV_ONESHOT;
            e.fflags = libc::NOTE_EXIT;
            let mut got = e;
            // The limit is for news that was missed. One that has just ended gives an error instead of news.
            let limit = libc::timespec {
                tv_sec: 5,
                tv_nsec: 0,
            };
            unsafe { libc::kevent(q.as_raw_fd(), &e, 1, &mut got, 1, &limit) == 0 }
        });
        if !quiet {
            // The news can come a moment before the program can be collected.
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// Also true when there is no such child.
pub fn has_ended(pid: i32) -> bool {
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let how = libc::WEXITED | libc::WNOWAIT | libc::WNOHANG;
    let r = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, how) };
    if r != 0 {
        return Error::last_os_error().raw_os_error() != Some(libc::EINTR);
    }
    let end = [libc::CLD_EXITED, libc::CLD_KILLED, libc::CLD_DUMPED];
    info.si_pid == pid && end.contains(&info.si_code)
}

/// Collect a program that has ended. Waits if it has not.
pub fn reap(pid: i32) -> Exit {
    let mut s = 0;
    while unsafe { libc::waitpid(pid, &mut s, 0) } < 0 {
        if Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return Exit::Code(-1);
        }
    }
    if libc::WIFSIGNALED(s) {
        Exit::Signal(libc::WTERMSIG(s))
    } else {
        Exit::Code(libc::WEXITSTATUS(s))
    }
}

/// Signal a program that has not been reaped yet. Only ever by id, never by name or group (D-44).
pub fn signal(pid: i32, signal: i32) {
    if pid > 0 {
        unsafe { libc::kill(pid, signal) };
    }
}

/// Run a short program and give what it printed, or `None` if it failed or took longer than `limit`.
pub fn output(path: &Path, args: &[&str], limit: Duration) -> Option<String> {
    output_then(path, args, limit, || {})
}

/// The same, and calls `collected` once the program has really ended, which can be long after this has returned.
pub fn output_then(
    path: &Path,
    args: &[&str],
    limit: Duration,
    collected: impl FnOnce() + Send + 'static,
) -> Option<String> {
    let (exit, text) = run(path, args, limit, collected)?;
    (exit == Exit::Code(0)).then_some(text)
}

/// The same with how it ended, also when it failed. `None` only when it could not be run, or took too long.
pub fn run(
    path: &Path,
    args: &[&str],
    limit: Duration,
    collected: impl FnOnce() + Send + 'static,
) -> Option<(Exit, String)> {
    let Ok((mut read, write)) = std::io::pipe() else {
        collected();
        return None;
    };
    let env: Vec<_> = std::env::vars_os().collect();
    use std::os::fd::AsFd;
    let started = start(&Program {
        path,
        args,
        env: &env,
        dir: None,
        fds: &[(write.as_fd(), 1)],
    });
    let Ok(pid) = started else {
        collected();
        return None;
    };
    drop(write);
    // Read on another thread: a program that prints more than a pipe holds would otherwise never end.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let _ = read.read_to_end(&mut all);
        let _ = tx.send(all);
    });
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        wait_until_ended(pid);
        let _ = done.send(());
    });
    let until = Instant::now() + limit;
    let in_time = ended.recv_timeout(limit).is_ok();
    if !in_time {
        signal(pid, libc::SIGKILL);
        // Not here: one that is stuck in the kernel, on a network disk for example, does not end even so.
        std::thread::spawn(move || {
            reap(pid);
            collected();
        });
        return None;
    }
    let exit = reap(pid);
    collected();
    // Something it left behind may hold the pipe open, so this wait has the same end.
    let rest = until
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(200));
    let all = rx.recv_timeout(rest).ok()?;
    Some((exit, String::from_utf8_lossy(&all).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

    const S: Duration = Duration::from_secs(5);

    #[test]
    fn a_program_gets_only_the_files_it_is_given() {
        // Open and not close-on-exec: the case that a mark alone would miss.
        let leak = std::fs::File::open("/etc/hosts").unwrap();
        unsafe { libc::fcntl(leak.as_raw_fd(), libc::F_SETFD, 0) };
        let (mut read, write) = std::io::pipe().unwrap();
        let given = std::fs::File::open("/etc/hosts").unwrap();
        let pid = start(&Program {
            path: Path::new("/bin/ls"),
            args: &["/dev/fd"],
            env: &[],
            dir: None,
            fds: &[(write.as_fd(), 1), (given.as_fd(), 3)],
        })
        .unwrap();
        drop(write);
        let mut s = String::new();
        read.read_to_string(&mut s).unwrap();
        assert_eq!(reap(pid), Exit::Code(0));
        // 4 is the folder that `ls` itself has open.
        let open: Vec<i32> = s
            .split_whitespace()
            .filter_map(|n| n.parse().ok())
            .collect();
        assert!(open.starts_with(&[0, 1, 2, 3]), "{open:?}");
        assert!(open.iter().all(|n| *n < 6), "{open:?}");
    }

    #[test]
    fn numbers_can_be_swapped() {
        // Give each of two files the number the other has now.
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a"), "a").unwrap();
        std::fs::write(d.path().join("b"), "b").unwrap();
        let a = std::fs::File::open(d.path().join("a")).unwrap();
        let b = std::fs::File::open(d.path().join("b")).unwrap();
        let (na, nb) = (a.as_raw_fd(), b.as_raw_fd());
        let (mut read, write) = std::io::pipe().unwrap();
        let pid = start(&Program {
            path: Path::new("/bin/sh"),
            args: &["-c", &format!("cat <&{nb} <&{nb}; cat <&{na}")],
            env: &[("PATH".into(), "/bin".into())],
            dir: None,
            fds: &[(write.as_fd(), 1), (a.as_fd(), nb), (b.as_fd(), na)],
        })
        .unwrap();
        drop(write);
        let mut s = String::new();
        read.read_to_string(&mut s).unwrap();
        reap(pid);
        assert_eq!(s, "ab");
    }

    #[test]
    fn output_is_read_and_a_slow_program_is_given_up_on() {
        let sh = Path::new("/bin/sh");
        assert_eq!(output(sh, &["-c", "echo hi"], S).as_deref(), Some("hi\n"));
        assert_eq!(output(sh, &["-c", "echo hi; exit 3"], S), None);
        assert_eq!(output(Path::new("/no/such/program"), &[], S), None);
        let t = Instant::now();
        assert_eq!(
            output(Path::new("/bin/sleep"), &["30"], Duration::from_millis(100)),
            None
        );
        assert!(t.elapsed() < S);
    }

    #[test]
    fn a_paused_program_has_not_ended() {
        let pid = start(&Program {
            path: Path::new("/bin/sleep"),
            args: &["60"],
            env: &[],
            dir: None,
            fds: &[],
        })
        .unwrap();
        // Paused before anybody watches it, so that the first look finds it so.
        signal(pid, libc::SIGSTOP);
        std::thread::sleep(Duration::from_millis(300));
        let (tx, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            wait_until_ended(pid);
            let _ = tx.send(());
        });
        assert!(ended.recv_timeout(Duration::from_secs(1)).is_err());
        signal(pid, libc::SIGKILL);
        assert!(ended.recv_timeout(Duration::from_secs(10)).is_ok());
        assert_eq!(reap(pid), Exit::Signal(libc::SIGKILL));
        // One that is gone already is not waited for.
        wait_until_ended(pid);
    }

    #[test]
    fn a_program_that_is_given_up_on_is_not_waited_for() {
        let t = Instant::now();
        let limit = Duration::from_millis(100);
        assert_eq!(output(Path::new("/bin/sleep"), &["60"], limit), None);
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn how_a_program_ended_is_told_apart() {
        let run = |s: &str| {
            reap(
                start(&Program {
                    path: Path::new("/bin/sh"),
                    args: &["-c", s],
                    env: &[],
                    dir: None,
                    fds: &[],
                })
                .unwrap(),
            )
        };
        assert_eq!(run("exit 64"), Exit::Code(64));
        assert_eq!(run("kill -9 $$"), Exit::Signal(9));
    }
}
