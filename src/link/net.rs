//! QUIC between two Macs, where the key of each is its name. The only place that decides who is at the other end.
//!
//! There are no certificates. Each end shows its Ed25519 key as it is (RFC 7250) and signs the handshake with it. `rustls` checks that
//! signature. What is ours is only which key may be there: `Who`. Nothing is resumed from an earlier connection, because that would go
//! past this check.

use super::asked;
use super::wire::{self, hex};
use quinn::crypto::rustls::{HandshakeData, QuicClientConfig, QuicServerConfig};
use quinn::{
    Connection, ConnectionError, EndpointConfig, Incoming, TokioRuntime, TransportConfig,
    TransportErrorCode,
};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{ring, verify_tls13_signature_with_raw_key, CryptoProvider};
use rustls::pki_types::{
    CertificateDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime,
};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::sign::CertifiedKey;
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, Error, PeerIncompatible,
    SignatureScheme,
};
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

/// Before the 32 bytes of an Ed25519 key: which kind it is (RFC 8410).
const KIND: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];
/// The same for the secret one, as PKCS 8.
const SECRET: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

/// A Mac: its public key.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Id([u8; 32]);

impl Id {
    pub fn from_bytes(b: [u8; 32]) -> Id {
        Id(b)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Nothing but an Ed25519 key of the right length.
    fn shown(key: &[u8]) -> Option<Id> {
        Some(Id(key.strip_prefix(&KIND)?.try_into().ok()?))
    }
}

impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex(&self.0))
    }
}

/// This Mac's own.
#[derive(Clone)]
pub struct Key {
    secret: [u8; 32],
    id: Id,
}

impl Key {
    pub fn generate() -> Key {
        Key::from_bytes(&super::number::random()).expect("any 32 bytes are a key")
    }

    pub fn from_bytes(secret: &[u8; 32]) -> Option<Key> {
        let signs = signs(secret)?;
        let id = Id::shown(signs.public_key()?.as_ref())?;
        let secret = *secret;
        Some(Key { secret, id })
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        self.secret
    }

    pub fn public(&self) -> Id {
        self.id
    }

    fn shows(&self) -> Result<Arc<CertifiedKey>, String> {
        let signs = signs(&self.secret).ok_or("the key cannot be used")?;
        let key = [&KIND[..], &self.id.0].concat();
        Ok(Arc::new(CertifiedKey::new(vec![key.into()], signs)))
    }
}

fn signs(secret: &[u8; 32]) -> Option<Arc<dyn rustls::sign::SigningKey>> {
    let der = [&SECRET[..], secret].concat();
    ring::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(der)).ok()
}

/// Whether a key may be at the other end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lets {
    In,
    /// It is not on the list. A Mac that was approved takes this to mean that it was removed, so it is only said by one that knows its list.
    NotApproved,
    /// This Mac cannot tell now, for example because it is quitting. The other one tries again.
    NotNow,
}

type May = Arc<dyn Fn(&Id) -> Lets + Send + Sync>;

struct Who {
    may: May,
    with: Arc<CryptoProvider>,
}

impl fmt::Debug for Who {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Who")
    }
}

impl Who {
    fn key(&self, key: &CertificateDer<'_>, more: &[CertificateDer<'_>]) -> Result<(), Error> {
        // Neither of the first two is `REFUSED` at the other end.
        let id = Id::shown(key).filter(|_| more.is_empty());
        let id = id.ok_or(CertificateError::BadEncoding)?;
        match (self.may)(&id) {
            Lets::In => Ok(()),
            Lets::NotNow => Err(CertificateError::UnknownIssuer.into()),
            Lets::NotApproved => Err(CertificateError::ApplicationVerificationFailure.into()),
        }
    }

    /// That the other end has the secret of the key that it shows, and not only the key.
    fn signed(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        by: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        if by.scheme != SignatureScheme::ED25519 {
            return Err(PeerIncompatible::NoSignatureSchemesInCommon.into());
        }
        let key = SubjectPublicKeyInfoDer::from(key.as_ref());
        let known = &self.with.signature_verification_algorithms;
        verify_tls13_signature_with_raw_key(message, &key, by, known)
    }
}

/// For the goodbye to be sent, also a second time.
const GOODBYE: Duration = Duration::from_millis(300);

/// `access_denied` of TLS, as an error of QUIC.
const REFUSED: u64 = 0x100 + 49;

impl ServerCertVerifier for Who {
    fn verify_server_cert(
        &self,
        key: &CertificateDer<'_>,
        more: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.key(key, more)
            .map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(PeerIncompatible::Tls12NotOffered.into())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        by: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.signed(message, key, by)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for Who {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        key: &CertificateDer<'_>,
        more: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.key(key, more)
            .map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(PeerIncompatible::Tls12NotOffered.into())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        by: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.signed(message, key, by)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// Why there is no connection.
#[derive(Debug, PartialEq)]
pub enum Not {
    /// Somebody answered, with another key. This Mac finds that out itself, before it sends anything about itself.
    AnotherMac,
    /// Somebody answered, and takes no connection now: it is just closing its socket, or has too many of them.
    NotNow,
    Nobody,
}

/// How much of one stream may wait here unread. More makes a large output faster on a slow network, because so much is under way at once.
pub const UNREAD: u32 = 512 << 10;
/// And of all streams of a connection. `quinn` sets no end for that, and hundreds of streams could take hundreds of megabytes. It is as much
/// as 128 streams that nobody reads on, so a few of them hold up no other.
pub const UNREAD_IN_ALL: u32 = 64 << 20;

/// A socket for the link. IPv4 only.
pub struct Endpoint {
    ep: quinn::Endpoint,
    key: Key,
    quic: Arc<TransportConfig>,
    with: Arc<CryptoProvider>,
}

impl Endpoint {
    #[cfg(test)]
    pub fn port(&self) -> u16 {
        self.ep.local_addr().unwrap().port()
    }

    /// In a runtime. `lets`: whom it lets in, with which protocols. `None` takes no connection at all.
    pub fn new(
        key: Key,
        port: u16,
        silence: Duration,
        lets: Option<(&[&[u8]], May)>,
    ) -> Result<Endpoint, String> {
        let text = |e: &dyn fmt::Display| e.to_string();
        let mut quic = TransportConfig::default();
        quic.max_concurrent_uni_streams(0u32.into())
            // One for the hello, which comes from the Mac that has connected. Whoever answers more raises it once the hello has fitted.
            .max_concurrent_bidi_streams(u32::from(lets.is_some()).into())
            .stream_receive_window(UNREAD.into())
            .receive_window(UNREAD_IN_ALL.into())
            .datagram_receive_buffer_size(None)
            // Before it is measured. The usual third of a second is for the whole world, and a closed socket keeps its port for ten of them.
            .initial_rtt(Duration::from_millis(50))
            .max_idle_timeout(Some(silence.try_into().map_err(|e| text(&e))?))
            .keep_alive_interval(Some((silence / 4).min(Duration::from_secs(5))));
        let quic = Arc::new(quic);
        // Marked as deprecated because it has no key exchange that also holds against a quantum computer. The other one that rustls offers
        // needs a C library of its own.
        #[allow(deprecated)]
        let with = Arc::new(ring::default_provider());
        let at = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port));
        let server = match lets {
            None => None,
            Some((protocols, may)) => {
                let who = Arc::new(Who {
                    may,
                    with: with.clone(),
                });
                let shows = rustls::server::AlwaysResolvesServerRawPublicKeys::new(key.shows()?);
                let mut tls = rustls::ServerConfig::builder_with_provider(with.clone())
                    .with_protocol_versions(&[&rustls::version::TLS13])
                    .map_err(|e| text(&e))?
                    .with_client_cert_verifier(who)
                    .with_cert_resolver(Arc::new(shows));
                tls.alpn_protocols = protocols.iter().map(|p| p.to_vec()).collect();
                tls.send_tls13_tickets = 0;
                tls.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
                let tls = QuicServerConfig::try_from(tls).map_err(|e| text(&e))?;
                let mut server = quinn::ServerConfig::with_crypto(Arc::new(tls));
                // A connection stays with the address that it was made from. A Mac whose address changes connects anew.
                server.migration(false).transport_config(quic.clone());
                Some(server)
            }
        };
        let ep = std::net::UdpSocket::bind(at)
            .and_then(asked::socket)
            .and_then(|s| {
                let (with, runtime) = (EndpointConfig::default(), Arc::new(TokioRuntime));
                quinn::Endpoint::new_with_abstract_socket(with, server, s, runtime)
            })
            .map_err(|e| text(&e))?;
        Ok(Endpoint {
            ep,
            key,
            quic,
            with,
        })
    }

    /// The first of these addresses where the Mac with this key answers.
    pub async fn connect(
        &self,
        id: Id,
        at: &[SocketAddr],
        protocol: &[u8],
        limit: Duration,
    ) -> Result<Connection, Not> {
        let mut not = Not::Nobody;
        for at in at {
            let Some(to) = self.asks(id, protocol) else {
                break;
            };
            // Nobody sees this name, and nobody checks it: the key is what counts.
            let Ok(c) = self.ep.connect_with(to, *at, "mac.invalid") else {
                continue;
            };
            match tokio::time::timeout(limit, c).await {
                Ok(Ok(c)) => return Ok(c),
                // A TLS error of our own. One that the other end reports is `ConnectionClosed`.
                Ok(Err(ConnectionError::TransportError(e))) if u64::from(e.code) == REFUSED => {
                    not = Not::AnotherMac;
                }
                Ok(Err(ConnectionError::ConnectionClosed(e)))
                    if e.error_code == TransportErrorCode::CONNECTION_REFUSED
                        && not == Not::Nobody =>
                {
                    not = Not::NotNow;
                }
                _ => {}
            }
        }
        Err(not)
    }

    fn asks(&self, id: Id, protocol: &[u8]) -> Option<quinn::ClientConfig> {
        let who = Arc::new(Who {
            may: Arc::new(move |k| {
                if *k == id {
                    Lets::In
                } else {
                    Lets::NotApproved
                }
            }),
            with: self.with.clone(),
        });
        let shows = rustls::client::AlwaysResolvesClientRawPublicKeys::new(self.key.shows().ok()?);
        let mut tls = rustls::ClientConfig::builder_with_provider(self.with.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .ok()?
            .dangerous()
            .with_custom_certificate_verifier(who)
            .with_client_cert_resolver(Arc::new(shows));
        tls.alpn_protocols = vec![protocol.to_vec()];
        tls.resumption = rustls::client::Resumption::disabled();
        tls.enable_sni = false;
        let tls = QuicClientConfig::try_from(tls).ok()?;
        let mut to = quinn::ClientConfig::new(Arc::new(tls));
        to.transport_config(self.quic.clone());
        Some(to)
    }

    pub async fn accept(&self) -> Option<Incoming> {
        self.ep.accept().await
    }

    /// After the Mac has slept: its addresses can be others now.
    pub fn network_change(&self) {
        let new = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0));
        if let Err(e) = new.and_then(|s| self.ep.rebind_abstract(asked::socket(s)?)) {
            crate::tell!("millryte: the link has no new socket: {e}");
        }
    }

    /// Says goodbye and lets go of the port. `quinn` would keep that until the last packet of every connection could have arrived, which
    /// is seconds on a busy Mac, and meanwhile it refuses everybody. So the rest of that happens on another socket. The second time makes
    /// it forget the first one, which it keeps for packets that are still on their way.
    pub async fn close(&self) {
        self.ep.close(wire::code(wire::why::DONE), b"");
        if tokio::time::timeout(GOODBYE, self.ep.wait_idle())
            .await
            .is_err()
        {
            self.network_change();
            self.network_change();
        }
    }
}

/// The key at the other end, which was checked.
pub fn id(c: &Connection) -> Option<Id> {
    let key = c.peer_identity()?;
    let key = key.downcast_ref::<Vec<CertificateDer<'static>>>()?;
    Id::shown(key.first()?)
}

pub fn protocol(c: &Connection) -> Option<Vec<u8>> {
    let d = c.handshake_data()?;
    d.downcast_ref::<HandshakeData>()?.protocol.clone()
}

/// The same, for one that has just broken off. Its last words can come a moment after the end of its stream.
pub async fn last_words(c: &Connection) -> Option<u32> {
    let _ = tokio::time::timeout(Duration::from_secs(1), c.closed()).await;
    closed(c)
}

/// Why the other end has closed it, if it has said so. Only for a connection that was made: before that, anybody could have said it.
pub fn closed(c: &Connection) -> Option<u32> {
    match c.close_reason()? {
        ConnectionError::ApplicationClosed(c) => c.error_code.into_inner().try_into().ok(),
        // It has refused this Mac's key, which it sees last.
        ConnectionError::ConnectionClosed(c) if u64::from(c.error_code) == REFUSED => {
            Some(wire::why::NOT_APPROVED)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SILENCE: Duration = Duration::from_secs(5);

    fn all() -> May {
        Arc::new(|_| Lets::In)
    }

    async fn pair(
        server: &Endpoint,
        client: &Endpoint,
        id: Id,
    ) -> (Option<Connection>, Result<Connection, Not>) {
        let at = [SocketAddr::from((Ipv4Addr::LOCALHOST, server.port()))];
        let take = async {
            let c = tokio::time::timeout(Duration::from_secs(2), server.accept()).await;
            c.ok()??.accept().ok()?.await.ok()
        };
        tokio::join!(take, client.connect(id, &at, b"p", Duration::from_secs(2)))
    }

    #[tokio::test]
    async fn both_ends_know_the_key_of_the_other() {
        let (a, b) = (Key::generate(), Key::generate());
        let server = Endpoint::new(a.clone(), 0, SILENCE, Some((&[b"p"], all()))).unwrap();
        let client = Endpoint::new(b.clone(), 0, SILENCE, None).unwrap();
        let (s, c) = pair(&server, &client, a.public()).await;
        assert_eq!(id(&s.unwrap()), Some(b.public()));
        assert_eq!(id(&c.unwrap()), Some(a.public()));
    }

    #[tokio::test]
    async fn another_key_than_the_one_asked_for_is_no_connection() {
        let server = Endpoint::new(Key::generate(), 0, SILENCE, Some((&[b"p"], all()))).unwrap();
        let client = Endpoint::new(Key::generate(), 0, SILENCE, None).unwrap();
        let (s, c) = pair(&server, &client, Key::generate().public()).await;
        assert!(s.is_none());
        assert_eq!(c.unwrap_err(), Not::AnotherMac);
    }

    /// The classic fault: a key that is shown, and a signature that nobody checks. Here each end shows the key of another Mac, and signs
    /// with its own.
    #[tokio::test]
    async fn showing_the_key_of_another_mac_is_not_enough() {
        let real = Key::generate();
        let thief = Key {
            secret: Key::generate().secret,
            id: real.id,
        };
        let honest = Key::generate();
        // As the one who joins.
        let server = Endpoint::new(honest.clone(), 0, SILENCE, Some((&[b"p"], all()))).unwrap();
        let client = Endpoint::new(thief.clone(), 0, SILENCE, None).unwrap();
        let (s, _) = pair(&server, &client, honest.public()).await;
        assert!(s.is_none(), "the Mac with the records let it in");
        // And as the one with the records.
        let server = Endpoint::new(thief, 0, SILENCE, Some((&[b"p"], all()))).unwrap();
        let client = Endpoint::new(honest, 0, SILENCE, None).unwrap();
        let (_, c) = pair(&server, &client, real.public()).await;
        assert!(c.is_err(), "the joined Mac took it for the real one");
    }

    #[tokio::test]
    async fn a_key_that_may_not_come_in_is_refused_in_the_handshake() {
        let a = Key::generate();
        let nobody: May = Arc::new(|_| Lets::NotApproved);
        let server = Endpoint::new(a.clone(), 0, SILENCE, Some((&[b"p"], nobody))).unwrap();
        let client = Endpoint::new(Key::generate(), 0, SILENCE, None).unwrap();
        let (s, c) = pair(&server, &client, a.public()).await;
        assert!(s.is_none());
        let c = c.unwrap();
        let end = tokio::time::timeout(2 * SILENCE, c.closed()).await;
        end.expect("it stays open");
        assert_eq!(closed(&c), Some(wire::why::NOT_APPROVED));
    }

    #[test]
    fn only_an_ed25519_key_is_one() {
        let k = Key::generate();
        let good = [&KIND[..], k.id.as_bytes()].concat();
        assert_eq!(Id::shown(&good), Some(k.id));
        assert_eq!(Id::shown(&good[..43]), None);
        assert_eq!(Id::shown(&[&good[..], &[0]].concat()), None);
        let mut other = good.clone();
        other[8] = 0x6e; // X25519
        assert_eq!(Id::shown(&other), None);
        // The first of the examples in RFC 8032.
        let secret =
            wire::unhex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60");
        let id = Key::from_bytes(&secret.unwrap()).unwrap().public();
        let is = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
        assert_eq!(hex(id.as_bytes()), is);
    }

    #[test]
    fn one_key_and_no_more() {
        let k = Key::generate();
        let who = Who {
            may: all(),
            #[allow(deprecated)]
            with: Arc::new(ring::default_provider()),
        };
        let shown = CertificateDer::from([&KIND[..], k.id.as_bytes()].concat());
        assert!(who.key(&shown, &[]).is_ok());
        assert!(who.key(&shown, std::slice::from_ref(&shown)).is_err());
    }

    /// Whoever would come back with a ticket would not be asked for a key again. This one keeps tickets and would like to.
    /// As a Mac with a cable and Wi-Fi in one network, of which the other one knows the second address.
    #[tokio::test]
    async fn a_mac_that_is_asked_at_its_second_address_is_connected() {
        let Some(second) = asked::tests::second() else {
            return;
        };
        let a = Key::generate();
        let server = Endpoint::new(a.clone(), 0, SILENCE, Some((&[b"p"], all()))).unwrap();
        let client = Endpoint::new(Key::generate(), 0, SILENCE, None).unwrap();
        // Otherwise macOS would give it the address that it asks.
        let own = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        client.ep.rebind(own).unwrap();
        for again in [false, true] {
            if again {
                // On a new socket, as after a sleep. The port is another one then.
                server.network_change();
            }
            let at = [SocketAddr::from((second, server.port()))];
            let take = async {
                let c = tokio::time::timeout(Duration::from_secs(5), server.accept()).await;
                let c = c.ok()??.accept().ok()?.await.ok()?;
                let (mut to, mut from) = c.accept_bi().await.ok()?;
                let all = from.read_to_end(1 << 20).await.ok()?;
                to.write_all(&all).await.ok()?;
                to.finish().ok()?;
                c.closed().await;
                Some(())
            };
            let ask = async {
                let c = client.connect(a.public(), &at, b"p", Duration::from_secs(3));
                let c = c.await.expect("no connection");
                let (mut to, mut from) = c.open_bi().await.unwrap();
                let all = vec![5; 300_000];
                to.write_all(&all).await.unwrap();
                to.finish().unwrap();
                assert!(from.read_to_end(1 << 20).await.unwrap() == all);
                c.close(0u32.into(), b"");
            };
            tokio::join!(take, ask);
        }
        let port = server.port();
        server.close().await;
        drop(server);
        let free = || std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok();
        for _ in 0..200 {
            if free() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("it keeps the port");
    }

    #[tokio::test]
    async fn no_connection_is_taken_up_again() {
        let a = Key::generate();
        let checks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counts = checks.clone();
        let may: May = Arc::new(move |_| {
            counts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Lets::In
        });
        let server = Endpoint::new(a, 0, SILENCE, Some((&[b"p"], may))).unwrap();
        let client = Endpoint::new(Key::generate(), 0, SILENCE, None).unwrap();
        #[allow(deprecated)]
        let with = Arc::new(ring::default_provider());
        let who = Who {
            may: all(),
            with: with.clone(),
        };
        let shows =
            rustls::client::AlwaysResolvesClientRawPublicKeys::new(client.key.shows().unwrap());
        let mut tls = rustls::ClientConfig::builder_with_provider(with)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(who))
            .with_client_cert_resolver(Arc::new(shows));
        tls.alpn_protocols = vec![b"p".to_vec()];
        tls.enable_early_data = true;
        let to = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls).unwrap()));
        let at = SocketAddr::from((Ipv4Addr::LOCALHOST, server.port()));
        for n in 0..3 {
            let c = client
                .ep
                .connect_with(to.clone(), at, "mac.invalid")
                .unwrap();
            let c = c.into_0rtt().err();
            let c = c.unwrap_or_else(|| panic!("the {n}. one has a ticket"));
            let take = async { server.accept().await.unwrap().accept().unwrap().await };
            let both = async { tokio::join!(take, c) };
            let both = tokio::time::timeout(2 * SILENCE, both).await;
            let (s, c) = both.expect("the two do not connect");
            let (s, _c) = (s.unwrap(), c.unwrap());
            assert!(id(&s).is_some());
            let checks = checks.load(std::sync::atomic::Ordering::SeqCst);
            assert_eq!(checks, n + 1, "it came in without its key");
            // For a ticket to arrive.
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}
