//! The link's UDP socket, which answers from the address that was asked.
//!
//! A Mac with a cable and Wi-Fi can have two addresses in one network. If it is asked at the second and answers from the first, the other
//! Mac drops the answer, and nobody hears why. `quinn` knows the address that a packet came to and wants to answer from it. But `quinn-udp`
//! 0.5.16 tells macOS with `IP_RECVDSTADDR`, which macOS does not look at when it sends. It does look at `IP_PKTINFO`. **Once `quinn-udp`
//! uses that on macOS, this file can go**: without it, the tests below fail.

use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, Runtime, TokioRuntime, UdpPoller};
use std::io::{Error, IoSliceMut, Result};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::os::fd::AsRawFd;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

/// Everything but the address is the library's.
#[derive(Debug)]
struct Asked {
    all: Arc<dyn AsyncUdpSocket>,
    /// The same socket.
    own: UdpSocket,
}

/// In a runtime.
pub fn socket(own: UdpSocket) -> Result<Arc<dyn AsyncUdpSocket>> {
    let all = TokioRuntime.wrap_udp_socket(own.try_clone()?)?;
    Ok(Arc::new(Asked { all, own }))
}

impl AsyncUdpSocket for Asked {
    fn try_send(&self, t: &Transmit) -> Result<()> {
        // One packet, and it is known where it has to come from. Whoever begins a connection has none: macOS chooses it, by the way there.
        let one = t.segment_size.is_none_or(|s| s >= t.contents.len());
        if let (Some(IpAddr::V4(from)), SocketAddr::V4(to), true) = (t.src_ip, t.destination, one) {
            if send(&self.own, from, to, t).is_ok() {
                return Ok(());
            }
        }
        // Also if that has failed: the address can be gone, or the packet too large, or there is no room now. The library knows what each means.
        self.all.try_send(t)
    }

    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        self.all.clone().create_io_poller()
    }

    fn poll_recv(
        &self,
        cx: &mut Context,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<Result<usize>> {
        self.all.poll_recv(cx, bufs, meta)
    }

    fn local_addr(&self) -> Result<SocketAddr> {
        self.all.local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        self.all.max_transmit_segments()
    }

    fn max_receive_segments(&self) -> usize {
        self.all.max_receive_segments()
    }

    fn may_fragment(&self) -> bool {
        self.all.may_fragment()
    }
}

/// What the system is told beside a packet, at an address that fits it.
#[repr(align(8))]
struct Beside([u8; 64]);

fn send(s: &UdpSocket, from: Ipv4Addr, to: SocketAddrV4, t: &Transmit) -> Result<()> {
    let addr = |ip: Ipv4Addr| libc::in_addr {
        s_addr: u32::from_ne_bytes(ip.octets()),
    };
    let mut name: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    name.sin_len = size_of::<libc::sockaddr_in>() as u8;
    name.sin_family = libc::AF_INET as u8;
    name.sin_port = to.port().to_be();
    name.sin_addr = addr(*to.ip());
    let mut part = libc::iovec {
        iov_base: t.contents.as_ptr().cast_mut().cast(),
        iov_len: t.contents.len(),
    };
    let info = libc::in_pktinfo {
        ipi_ifindex: 0,
        ipi_spec_dst: addr(from),
        ipi_addr: addr(Ipv4Addr::UNSPECIFIED),
    };
    // For the network to say that it is congested.
    let mark = t.ecn.map_or(0, |e| e as libc::c_int);
    let (info_size, mark_size) = (size_of_val(&info) as u32, size_of_val(&mark) as u32);
    let mut beside = Beside([0; 64]);
    let mut m: libc::msghdr = unsafe { std::mem::zeroed() };
    m.msg_name = (&raw mut name).cast();
    m.msg_namelen = size_of_val(&name) as u32;
    m.msg_iov = &mut part;
    m.msg_iovlen = 1;
    m.msg_control = beside.0.as_mut_ptr().cast();
    // SAFETY: both fit in `beside`, and all that `m` points to lives until the end.
    let sent = unsafe {
        m.msg_controllen = libc::CMSG_SPACE(info_size) + libc::CMSG_SPACE(mark_size);
        let h = libc::CMSG_FIRSTHDR(&m);
        (*h).cmsg_level = libc::IPPROTO_IP;
        (*h).cmsg_type = libc::IP_PKTINFO;
        (*h).cmsg_len = libc::CMSG_LEN(info_size);
        libc::CMSG_DATA(h)
            .cast::<libc::in_pktinfo>()
            .write_unaligned(info);
        let h = libc::CMSG_NXTHDR(&m, h);
        (*h).cmsg_level = libc::IPPROTO_IP;
        (*h).cmsg_type = libc::IP_TOS;
        (*h).cmsg_len = libc::CMSG_LEN(mark_size);
        libc::CMSG_DATA(h)
            .cast::<libc::c_int>()
            .write_unaligned(mark);
        libc::sendmsg(s.as_raw_fd(), &m, libc::MSG_DONTWAIT)
    };
    if sent < 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use quinn::udp::{EcnCodepoint, UdpSocketState};
    use std::io::Write;
    use std::time::Duration;

    /// An address of this Mac that is not `localhost`. A client at 127.0.0.1 that asks there is a Mac asked at its second address: macOS would
    /// answer from 127.0.0.1. No packet is sent for it.
    pub fn second() -> Option<Ipv4Addr> {
        let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let at = s
            .connect((Ipv4Addr::new(192, 0, 2, 1), 9))
            .and_then(|()| s.local_addr());
        match at.map(|a| a.ip()) {
            Ok(IpAddr::V4(ip)) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
            _ => {
                // Past what `cargo test` keeps to itself, and not green on GitHub, whose Macs are in a network.
                let _ = writeln!(
                    std::io::stderr(),
                    "NOT TESTED: this Mac is in no network, so it has no second address"
                );
                assert!(
                    std::env::var_os("GITHUB_ACTIONS").is_none(),
                    "nothing was tested"
                );
                None
            }
        }
    }

    /// Where a packet comes from, how it is marked, and what is in it.
    async fn arrives(from: Ipv4Addr, size: usize) -> (IpAddr, Option<EcnCodepoint>, Vec<u8>) {
        let s = socket(UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap()).unwrap();
        let c = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let state = UdpSocketState::new((&c).into()).unwrap();
        c.set_nonblocking(false).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let contents = vec![7; size];
        let packet = Transmit {
            destination: c.local_addr().unwrap(),
            ecn: Some(EcnCodepoint::Ect0),
            contents: &contents,
            segment_size: None,
            src_ip: Some(from.into()),
        };
        // As `quinn` does it.
        let mut may = s.clone().create_io_poller();
        while let Err(e) = s.try_send(&packet) {
            assert_eq!(
                e.kind(),
                std::io::ErrorKind::WouldBlock,
                "it would end the connection"
            );
            std::future::poll_fn(|cx| may.as_mut().poll_writable(cx))
                .await
                .unwrap();
        }
        let mut b = vec![0; 2000];
        let mut meta = [RecvMeta::default()];
        state
            .recv((&c).into(), &mut [IoSliceMut::new(&mut b)], &mut meta)
            .unwrap();
        b.truncate(meta[0].len);
        (meta[0].addr.ip(), meta[0].ecn, b)
    }

    #[tokio::test]
    async fn a_packet_leaves_from_the_address_that_was_asked_with_its_mark() {
        let Some(second) = second() else { return };
        for size in [1, 1200] {
            let (from, mark, what) = arrives(second, size).await;
            assert_eq!(from, second);
            assert_eq!((mark, what), (Some(EcnCodepoint::Ect0), vec![7; size]));
        }
    }

    #[tokio::test]
    async fn an_address_that_is_gone_ends_nothing() {
        // One that no Mac has.
        let gone = Ipv4Addr::new(192, 0, 2, 7);
        let (from, mark, what) = arrives(gone, 1200).await;
        assert_eq!(from, Ipv4Addr::LOCALHOST);
        assert_eq!((mark, what), (Some(EcnCodepoint::Ect0), vec![7; 1200]));
    }
}
