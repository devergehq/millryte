//! What an app that was killed has left running: part 8.
//!
//! A tool does not end with the app. One that waits for messages would take the next one and mark it as read, and nobody would get it.
//! So the next app ends those first, and answers no other Mac before they are gone.

use crate::spawn;
use crate::update::started::about;
use std::path::Path;
use std::time::{Duration, Instant};

/// Known by its number, by when it began and by its program, because numbers are used again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: i32,
    /// Microseconds since 1970.
    pub began: i64,
    /// The name of its file. The folder can have another name after an update.
    pub program: String,
}

impl Process {
    /// `None` if it does not run.
    pub fn of(pid: i32) -> Option<Process> {
        let i = about(pid)?;
        Some(Process {
            pid,
            began: (i.pbi_start_tvsec * 1_000_000 + i.pbi_start_tvusec) as i64,
            program: program(pid)?,
        })
    }

    pub fn runs(&self) -> bool {
        Process::of(self.pid).as_ref() == Some(self)
    }
}

fn program(pid: i32) -> Option<String> {
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let n = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    let path = path.get(..usize::try_from(n).ok()?)?;
    let name = path.rsplit(|b| *b == b'/').next()?;
    (!name.is_empty()).then(|| String::from_utf8_lossy(name).into_owned())
}

/// SIGTERM, and SIGKILL after `patience`. Gives those that still run a moment after that.
pub fn end(mut all: Vec<Process>, patience: Duration) -> Vec<Process> {
    let last = Duration::from_secs(2);
    for (signal, wait) in [(libc::SIGTERM, patience), (libc::SIGKILL, last)] {
        all.retain(Process::runs);
        for p in &all {
            spawn::signal(p.pid, signal);
        }
        let until = Instant::now() + wait;
        while !all.is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
            all.retain(Process::runs);
        }
    }
    all
}

/// Those that an app has started and that never began, because it was killed before it had noted them. They hold the lock. Each is one of
/// `tools`, was started for a call, is paused, and has no parent any more. Those in `noted` are not among them: they may have begun.
pub fn never_began(tools: &[&Path], noted: &[Process]) -> Vec<Process> {
    let mut pids = vec![0i32; 1 << 16];
    let room = size_of_val(&pids[..]) as i32;
    // The number of programs, not of bytes.
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), room) };
    pids.truncate(n.max(0) as usize);
    let ours = |p: &Process| !noted.contains(p) && for_a_call(p.pid, tools);
    let paused = pids
        .into_iter()
        .filter(|pid| about(*pid).is_some_and(|i| i.pbi_ppid == 1 && i.pbi_status == libc::SSTOP));
    paused.filter_map(Process::of).filter(ours).collect()
}

/// By the words and the environment that it was started with.
fn for_a_call(pid: i32, tools: &[&Path]) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut all = vec![0u8; 1 << 20];
    let mut n = all.len();
    let r = unsafe {
        let to = all.as_mut_ptr().cast();
        libc::sysctl(mib.as_mut_ptr(), 3, to, &mut n, std::ptr::null_mut(), 0)
    };
    // First the number of words, then the path, the words and the environment.
    let Some(all) = all.get(size_of::<i32>()..n).filter(|_| r == 0) else {
        return false;
    };
    let mut words = all.split(|b| *b == 0);
    let tool = |w: &[u8]| tools.iter().any(|t| t.as_os_str().as_bytes() == w);
    words.clone().any(tool) && words.any(|w| w.starts_with(b"MILLRYTE_CALLER="))
}
