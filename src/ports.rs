//! A tool's port, held by the app on both loopback addresses for as long as it runs (part 1).

use crate::http;
use std::io::{Result, Write};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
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

/// Who has the port, such as `node (pid 812)`.
pub fn holder(port: u16) -> Option<String> {
    let out = crate::spawn::output(
        Path::new("/usr/sbin/lsof"),
        &["-nP", &format!("-iTCP:{port}"), "-sTCP:LISTEN", "-Fpcn"],
        Duration::from_secs(5),
    )?;
    parse_holder(&out)
}

/// lsof -F: a `p` line and a `c` line for each program, then an `n` line for each address.
fn parse_holder(out: &str) -> Option<String> {
    let (mut pid, mut name) = ("", "");
    let mut other = None;
    for l in out.lines().filter(|l| l.is_ascii() && !l.is_empty()) {
        let (kind, rest) = l.split_at(1);
        match kind {
            "p" => pid = rest,
            "c" => name = rest,
            "n" => {
                let who = format!("{name} (pid {pid})");
                if rest.starts_with("127.0.0.1:") || rest.starts_with("[::1]:") {
                    return Some(who);
                }
                other.get_or_insert(who);
            }
            _ => {}
        }
    }
    other
}

/// What answers on a tool's port while the tool is not there: `503` and "not running".
pub struct Placeholder {
    wake: UnixStream,
    thread: Option<JoinHandle<()>>,
}

impl Placeholder {
    pub fn start(on: &Listeners, title: &str) -> Result<Placeholder> {
        let mine = [on[0].try_clone()?, on[1].try_clone()?];
        for l in &mine {
            // Every time: the mode belongs to the socket, and the tool may have changed it.
            l.set_nonblocking(true)?;
        }
        let (wake, woken) = UnixStream::pair()?;
        let body = format!("{title} is not running. Start it from the Millryte menu.\n");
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
                    let Ok((mut c, _)) = l.accept() else { continue };
                    // An accepted connection copies the listener's mode.
                    let _ = c.set_nonblocking(false);
                    let _ = http::read(&mut c, Instant::now() + Duration::from_millis(500), false);
                    let head =
                        "Content-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\n";
                    let _ = http::answer(&mut c, "503 Service Unavailable", head, &body);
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
mod tests {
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
        let port = free();
        let _l = TcpListener::bind((Ipv6Addr::LOCALHOST, port)).unwrap();
        let who = holder(port).unwrap();
        assert!(
            who.ends_with(&format!("(pid {})", std::process::id())),
            "{who}"
        );
    }

    #[test]
    fn a_program_on_this_macs_own_address_is_named_first() {
        let out = "p1\ncwide\nf3\nn*:80\np812\ncnode\nf4\nn[::1]:80\n";
        assert_eq!(parse_holder(out).as_deref(), Some("node (pid 812)"));
        assert_eq!(
            parse_holder("p1\ncwide\nf3\nn*:80\n").as_deref(),
            Some("wide (pid 1)")
        );
        assert_eq!(parse_holder(""), None);
    }

    #[test]
    fn not_running_is_said_on_both_addresses() {
        let mut l = None;
        assert!(soon(|| {
            l = hold(free()).ok();
            l.is_some()
        }));
        let l = l.unwrap();
        let p = Placeholder::start(&l, "Floor").unwrap();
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
