//! Finds another Mac on the home network by its name, and asks macOS what this one is called.

use objc2::rc::Retained;
use objc2_foundation::NSString;
use std::ffi::{c_char, c_void, CString};
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotFound {
    /// Nobody answers to this name. With the number that macOS gave as the reason, or 0 when it said nothing.
    Nobody(i32),
    /// macOS does not let Millryte look at the local network.
    NotAllowed,
}

/// Only the home network: whatever a name leads to, and whoever calls.
pub fn at_home(a: Ipv4Addr) -> bool {
    a.is_private() || a.is_link_local() || a.is_loopback()
}

/// As typed, to the name that is asked for. A Mac's name on the network is one word, with or without `.local`.
pub fn host(typed: &str) -> Result<String, &'static str> {
    let typed = typed.trim().to_ascii_lowercase();
    let name = typed.strip_suffix(".local").unwrap_or(&typed);
    let known = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
    if name.is_empty() {
        return Err("Enter the other Mac's name");
    }
    if name.len() > 63
        || !name.bytes().all(known)
        || name.starts_with('-')
        || name.ends_with('-')
        || name.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("Use the local hostname, such as my-mac.local. It is in System Settings, General, Sharing");
    }
    Ok(format!("{name}.local"))
}

type Reply = extern "C" fn(
    *mut c_void,
    u32,
    u32,
    i32,
    *const c_char,
    *const libc::sockaddr,
    u32,
    *mut c_void,
);

// dns_sd.h. macOS's own lookup, because it is the only one that says when the user has not allowed it.
extern "C" {
    fn DNSServiceGetAddrInfo(
        sd: *mut *mut c_void,
        flags: u32,
        interface: u32,
        protocol: u32,
        host: *const c_char,
        reply: Reply,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceRefSockFD(sd: *mut c_void) -> i32;
    fn DNSServiceProcessResult(sd: *mut c_void) -> i32;
    fn DNSServiceRefDeallocate(sd: *mut c_void);
}

const IPV4: u32 = 1;
const MORE_COMING: u32 = 1;
/// kDNSServiceFlagsForceMulticast: ask the home network, and never a DNS server, whatever this network makes of `.local`.
const ONLY_HERE: u32 = 0x400;
const POLICY_DENIED: i32 = -65570;

#[derive(Default)]
struct Heard {
    at: Vec<Ipv4Addr>,
    denied: bool,
    error: i32,
    done: bool,
}

extern "C" fn heard(
    _: *mut c_void,
    flags: u32,
    _: u32,
    error: i32,
    _: *const c_char,
    address: *const libc::sockaddr,
    _: u32,
    context: *mut c_void,
) {
    // SAFETY: `look` passes a `Heard` that lives until after the last call of this.
    let h = unsafe { &mut *context.cast::<Heard>() };
    h.denied |= error == POLICY_DENIED;
    h.error = error;
    if error == 0 && !address.is_null() {
        // SAFETY: with no error, dns_sd gives a whole address of the family that it names.
        unsafe {
            if i32::from((*address).sa_family) == libc::AF_INET {
                let a = (*address.cast::<libc::sockaddr_in>()).sin_addr.s_addr;
                h.at.push(Ipv4Addr::from(u32::from_be(a)));
            }
        }
    }
    h.done = h.denied || !h.at.is_empty() && flags & MORE_COMING == 0;
}

/// How long a search that nobody waits for any more goes on at most.
const ENDS: Duration = Duration::from_millis(200);

/// Waits for the answer, up to `limit`, or until `over`. Not on a thread that others need.
/// Only addresses that are `near` count.
pub fn look(
    host: &str,
    limit: Duration,
    near: fn(Ipv4Addr) -> bool,
    over: &AtomicBool,
) -> Result<Vec<Ipv4Addr>, NotFound> {
    let name = CString::new(host).map_err(|_| NotFound::Nobody(0))?;
    let mut h = Heard::default();
    let mut sd = std::ptr::null_mut();
    let to = (&raw mut h).cast();
    // SAFETY: `h` outlives `sd`, which is given back below. The callback runs only in DNSServiceProcessResult, on this thread.
    let begun =
        unsafe { DNSServiceGetAddrInfo(&mut sd, ONLY_HERE, 0, IPV4, name.as_ptr(), heard, to) };
    if begun != 0 {
        return Err(if begun == POLICY_DENIED {
            NotFound::NotAllowed
        } else {
            NotFound::Nobody(begun)
        });
    }
    let until = Instant::now() + limit;
    loop {
        // SAFETY: as above. `heard` has written through the pointer only.
        if unsafe { (*to.cast::<Heard>()).done } {
            break;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || over.load(SeqCst) {
            break;
        }
        let mut p = libc::pollfd {
            fd: unsafe { DNSServiceRefSockFD(sd) },
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut p, 1, left.min(ENDS).as_millis() as i32 + 1) };
        if ready > 0 && unsafe { DNSServiceProcessResult(sd) } != 0 {
            break;
        }
    }
    unsafe { DNSServiceRefDeallocate(sd) };
    h.at.retain(|a| near(*a));
    match (h.denied, h.at.is_empty()) {
        (true, _) => Err(NotFound::NotAllowed),
        (_, true) => Err(NotFound::Nobody(h.error)),
        _ => Ok(h.at),
    }
}

#[link(name = "SystemConfiguration", kind = "framework")]
extern "C" {
    fn SCDynamicStoreCopyLocalHostName(store: *const c_void) -> *mut NSString;
    fn SCDynamicStoreCopyComputerName(store: *const c_void, encoding: *mut u32) -> *mut NSString;
}

/// This Mac's name on the network, as another one has to enter it.
pub fn my_host() -> Option<String> {
    // SAFETY: "Copy" gives a string that is ours, or null. A CFString is an NSString.
    let s = unsafe { Retained::from_raw(SCDynamicStoreCopyLocalHostName(std::ptr::null())) };
    s.map(|s| format!("{}.local", s.to_string().to_ascii_lowercase()))
}

/// What the user calls this Mac.
pub fn my_name() -> String {
    // SAFETY: as above. The encoding may be left out.
    let s = unsafe {
        let none = std::ptr::null_mut();
        Retained::from_raw(SCDynamicStoreCopyComputerName(std::ptr::null(), none))
    };
    super::wire::clean(&s.map(|s| s.to_string()).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_name_on_the_home_network_is_taken() {
        for (typed, is) in [
            ("My-Mac", "my-mac.local"),
            (" my-mac.local ", "my-mac.local"),
            ("mac2", "mac2.local"),
        ] {
            assert_eq!(host(typed).unwrap(), is);
        }
        for typed in [
            "",
            ".local",
            "example.com",
            "my mac",
            "192.168.1.2",
            "12",
            "a/b",
            "-a",
            "a:1",
        ] {
            assert!(host(typed).is_err(), "{typed}");
        }
    }

    #[test]
    fn only_addresses_of_the_home_network_count() {
        for (a, is) in [
            ("192.168.1.20", true),
            ("10.0.0.2", true),
            ("172.16.0.1", true),
            ("169.254.3.4", true),
            ("127.0.0.1", true),
            ("8.8.8.8", false),
            ("172.32.0.1", false),
            ("100.64.0.1", false),
        ] {
            assert_eq!(at_home(a.parse().unwrap()), is, "{a}");
        }
    }

    /// This name never leaves the Mac, so macOS has nothing to ask the user about.
    #[test]
    fn macos_answers_for_a_name() {
        let go = AtomicBool::new(false);
        let at = look("localhost", Duration::from_secs(10), at_home, &go).unwrap();
        assert_eq!(at, [Ipv4Addr::LOCALHOST]);
        let none = look("localhost", Duration::from_secs(10), |_| false, &go);
        assert_eq!(none, Err(NotFound::Nobody(0)));
        let over = look(
            "localhost",
            Duration::from_secs(10),
            at_home,
            &AtomicBool::new(true),
        );
        assert_eq!(over, Err(NotFound::Nobody(0)), "nobody waits for it");
        assert!(!my_name().is_empty());
    }
}
