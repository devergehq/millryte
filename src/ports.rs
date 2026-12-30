//! A tool's port, held by the app on both loopback addresses for as long as it runs (part 1).

use crate::http;
use std::io::{Result, Write};
use std::mem::size_of;
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub type Listeners = [TcpListener; 2];

/// Both addresses or neither: when the second one fails, the first is let go of.
pub fn hold(port: u16) -> Result<Listeners> {
    Ok([
        TcpListener::bind((Ipv4Addr::LOCALHOST, port))?,
        TcpListener::bind((Ipv6Addr::LOCALHOST, port))?,
    ])
}

/// Who has the port, such as `node (pid 812)`. `None` when it is another user's program, which macOS does not show.
///
/// Never call this in the app. A question about a program that is stuck in the kernel gets the one who asks stuck
/// too, and then not even SIGKILL ends it. `lsof` has the same fault, and also looks at every mounted disk. So the
/// `millryte` command calls this, as a process of its own, and the app uses `ask_holder`.
pub fn holder(port: u16) -> Option<String> {
    let mut pids = vec![0i32; 4096];
    let room = (pids.len() * size_of::<i32>()) as i32;
    // The number of programs, not of bytes.
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), room) };
    pids.truncate(n.max(0) as usize);
    let all: Vec<_> = pids
        .into_iter()
        .filter_map(|pid| Some((pid, listens(pid, port)?)))
        .collect();
    let pid = first(&all, parent)?;
    let mut name = [0u8; 64];
    let n = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
    let name = String::from_utf8_lossy(&name[..n.max(0) as usize]).into_owned();
    Some(format!("{name} (pid {pid})"))
}

/// Of the programs that listen, each with whether it does so on a loopback address: one on this Mac's own address before
/// one on every address, and a program before those it has started. While a program starts, it has for a moment all
/// that its parent has open, and macOS names no parent for it yet. Its number says nothing: after 99999 macOS begins
/// again with low ones.
fn first(all: &[(i32, bool)], parent: impl Fn(i32) -> Option<i32>) -> Option<i32> {
    let started_by_one = |pid| parent(pid).is_none_or(|p| all.iter().any(|(a, _)| *a == p));
    all.iter()
        .min_by_key(|(pid, loopback)| (!loopback, started_by_one(*pid), *pid))
        .map(|(pid, _)| *pid)
}

fn parent(pid: i32) -> Option<i32> {
    let mut i: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    let to = (&raw mut i).cast();
    let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, to, size) };
    (n == size).then_some(i.pbi_ppid as i32)
}

/// Have the command `helper` look up who has the port, and give the answer to `then` on another thread: `None` if
/// there is none within `limit`. `busy` stays set until the helper has really ended, and while it is set nobody
/// is asked, so that helpers which are stuck do not pile up. False when that is so.
pub fn ask_holder(
    helper: &Path,
    port: u16,
    limit: Duration,
    busy: &Arc<AtomicBool>,
    then: impl FnOnce(Option<String>) + Send + 'static,
) -> bool {
    if busy.swap(true, SeqCst) {
        return false;
    }
    let (helper, busy) = (helper.to_owned(), busy.clone());
    std::thread::spawn(move || {
        let ended = move || busy.store(false, SeqCst);
        let args = ["port-holder", &port.to_string()];
        let out = crate::spawn::output_then(&helper, &args, limit, ended);
        then(out.map(|o| o.trim().to_owned()).filter(|o| !o.is_empty()));
    });
    true
}

/// Whether a program listens on this port, and if so, whether on a loopback address.
fn listens(pid: i32, port: u16) -> Option<bool> {
    let none = libc::proc_fdinfo {
        proc_fd: 0,
        proc_fdtype: 0,
    };
    let mut fds = vec![none; 1024];
    let n = loop {
        let room = (fds.len() * size_of::<libc::proc_fdinfo>()) as i32;
        let to = fds.as_mut_ptr().cast();
        let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, to, room) };
        // Full: there may be more.
        if n < room || fds.len() > 1 << 20 {
            break n.max(0) as usize / size_of::<libc::proc_fdinfo>();
        }
        fds.resize(fds.len() * 4, none);
    };
    fds[..n]
        .iter()
        .filter(|f| f.proc_fdtype == libc::PROX_FDTYPE_SOCKET as u32)
        .filter_map(|f| {
            let mut s = [0u8; SOCKET];
            let to = s.as_mut_ptr().cast();
            let n = unsafe {
                libc::proc_pidfdinfo(pid, f.proc_fd, PROC_PIDFDSOCKETINFO, to, SOCKET as i32)
            };
            (n == SOCKET as i32).then(|| loopback(&s, port)).flatten()
        })
        .max()
}

// `struct socket_fdinfo` of <sys/proc_info.h>, which the libc crate does not have: its size, and where in it the
// fields are that are read here. macOS says how much it wrote, so another size is noticed.
const PROC_PIDFDSOCKETINFO: i32 = 3;
const SOCKET: usize = 792;
const KIND: usize = 256;
const PORT: usize = 268;
const FAMILY: usize = 288;
const V6: usize = 312;
const V4: usize = 324;
const STATE: usize = 344;

/// For a TCP socket that listens on this port: whether its address is a loopback one.
fn loopback(s: &[u8; SOCKET], port: u16) -> Option<bool> {
    let number = |at: usize| i32::from_ne_bytes([s[at], s[at + 1], s[at + 2], s[at + 3]]);
    let (tcp, listening) = (number(KIND) == 2, number(STATE) == 1);
    if !tcp || !listening || [s[PORT], s[PORT + 1]] != port.to_be_bytes() {
        return None;
    }
    let v4 = s[FAMILY] & 1 != 0 && s[V4..V4 + 4] == Ipv4Addr::LOCALHOST.octets();
    let v6 = s[FAMILY] & 2 != 0 && s[V6..V6 + 16] == Ipv6Addr::LOCALHOST.octets();
    Some(v4 || v6)
}

/// Take a connection without asking who is calling. For one that has died in the queue macOS can give an empty
/// address, on which the standard library's `accept` panics.
pub fn accept(l: &TcpListener) -> Result<TcpStream> {
    unsafe {
        let fd = libc::accept(l.as_raw_fd(), std::ptr::null_mut(), std::ptr::null_mut());
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let c = TcpStream::from_raw_fd(fd);
        libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        Ok(c)
    }
}

/// What answers on a tool's port while the tool is not there: `503`, and why.
pub struct Placeholder {
    wake: UnixStream,
    thread: Option<JoinHandle<()>>,
}

impl Placeholder {
    pub fn start(on: &Listeners, body: String) -> Result<Placeholder> {
        Placeholder::with(on, move |mut c| {
            let _ = http::read(&mut c, Instant::now() + Duration::from_millis(500), false);
            let head = "Content-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\n";
            let _ = http::answer(&mut c, "503 Service Unavailable", head, &body);
        })
    }

    /// Gives each connection to `one`, one after the other. Whoever needs longer for it takes a thread of its own.
    pub fn with(on: &Listeners, one: impl Fn(TcpStream) + Send + 'static) -> Result<Placeholder> {
        let mine = [on[0].try_clone()?, on[1].try_clone()?];
        for l in &mine {
            // Every time: the mode belongs to the socket, and the tool may have changed it.
            l.set_nonblocking(true)?;
        }
        let (wake, woken) = UnixStream::pair()?;
        let thread = std::thread::spawn(move || {
            let watch = |fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let mut p = [
                watch(mine[0].as_raw_fd()),
                watch(mine[1].as_raw_fd()),
                watch(woken.as_raw_fd()),
            ];
            loop {
                if unsafe { libc::poll(p.as_mut_ptr(), 3, -1) } < 0 {
                    continue;
                }
                if p[2].revents != 0 {
                    return;
                }
                for l in &mine {
                    let Ok(c) = accept(l) else { continue };
                    // An accepted connection copies the listener's mode.
                    let _ = c.set_nonblocking(false);
                    one(c);
                }
            }
        });
        Ok(Placeholder {
            wake,
            thread: Some(thread),
        })
    }
}

/// When this returns, nothing of the app accepts on the port any more.
impl Drop for Placeholder {
    fn drop(&mut self) {
        let _ = self.wake.write_all(b"x");
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn free() -> u16 {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    /// A program that another thread is starting has a copy of every open socket until its own code runs. So a
    /// port that was just let go of can stay taken for a moment. The app tries again; so must a test.
    fn soon(mut f: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        while !f() {
            if Instant::now() > end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    /// `hold`, for a test that has just let go of the port to know its number.
    pub(crate) fn hold_again(port: u16) -> Listeners {
        let mut l = None;
        assert!(soon(|| {
            l = hold(port).ok();
            l.is_some()
        }));
        l.unwrap()
    }

    #[test]
    fn both_addresses_or_neither() {
        let port = free();
        let other = TcpListener::bind((Ipv6Addr::LOCALHOST, port)).unwrap();
        assert!(hold(port).is_err());
        assert!(
            soon(|| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()),
            "the first was let go of"
        );
        drop(other);
        assert!(soon(|| hold(port).is_ok()));
    }

    #[test]
    fn the_holder_is_named() {
        let me = format!("(pid {})", std::process::id());
        for ip in [
            Ipv4Addr::LOCALHOST.into(),
            Ipv6Addr::LOCALHOST.into(),
            std::net::IpAddr::from(Ipv4Addr::UNSPECIFIED),
        ] {
            let l = TcpListener::bind((ip, 0)).unwrap();
            let port = l.local_addr().unwrap().port();
            assert_eq!(
                listens(std::process::id() as i32, port),
                Some(ip.is_loopback())
            );
            let who = holder(port).unwrap();
            assert!(who.ends_with(&me) && !who.starts_with(' '), "{who}");
        }
        assert_eq!(holder(1), None);
    }

    #[test]
    fn a_program_is_named_before_those_it_has_started() {
        // 3622 has started 1861, after macOS began again with low numbers, and 4000 before that.
        let parent = |pid| match pid {
            1861 | 4000 => Some(3622),
            // Just starting.
            2810 => None,
            _ => Some(1),
        };
        assert_eq!(first(&[(1861, true), (3622, true)], parent), Some(3622));
        assert_eq!(first(&[(3622, true), (4000, true)], parent), Some(3622));
        assert_eq!(first(&[(2810, true), (3622, true)], parent), Some(3622));
        assert_eq!(first(&[(1861, true)], parent), Some(1861));
        assert_eq!(first(&[(2810, true)], parent), Some(2810));
        assert_eq!(first(&[(900, false), (3622, true)], parent), Some(3622));
        assert_eq!(first(&[], parent), None);
    }

    #[test]
    fn the_parent_of_a_program_is_known() {
        let mut c = std::process::Command::new("/bin/sleep")
            .arg("20")
            .spawn()
            .unwrap();
        assert_eq!(parent(c.id() as i32), Some(std::process::id() as i32));
        c.kill().unwrap();
        c.wait().unwrap();
    }

    #[test]
    fn not_running_is_said_on_both_addresses() {
        let mut l = None;
        assert!(soon(|| {
            l = hold(free()).ok();
            l.is_some()
        }));
        let l = l.unwrap();
        let p = Placeholder::start(
            &l,
            "Floor is not running. Start it from the Millryte menu.\n".into(),
        )
        .unwrap();
        for l in &l {
            let m = http::get(
                l.local_addr().unwrap(),
                "floor.localhost",
                "/",
                Duration::from_secs(2),
            )
            .unwrap();
            assert_eq!(m.code(), Some(503));
            assert!(String::from_utf8(m.body).unwrap().contains("not running"));
        }
        drop(p);
        // Nobody accepts any more, but the port is still held, so a visitor waits instead of being refused.
        let r = http::get(
            l[0].local_addr().unwrap(),
            "h",
            "/",
            Duration::from_millis(200),
        );
        assert_eq!(r.err().unwrap().kind(), std::io::ErrorKind::TimedOut);
    }
}
