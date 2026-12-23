//! The local names against a proxy, a Docker and addresses that the test plays (D-63). Nothing here asks this Mac's own.

mod budget;

use budget::Budget;
use millryte::config::{Config, Timing, ToolConfig};
use millryte::http;
use millryte::names::{self, Here, Look, Place};
use millryte::status::{State, ToolStatus};
use millryte::supervisor::{Act, Supervisor};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MS: fn(u64) -> Duration = Duration::from_millis;
const NAME: &str = "app.floor.local";
const V4: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const V6: IpAddr = IpAddr::V6(Ipv6Addr::LOCALHOST);
const YEARS: Duration = Duration::from_secs(10 * 365 * 24 * 3600);

/// What one of this Mac's addresses does with a connection.
#[derive(Clone, Copy, PartialEq)]
enum Does {
    /// As OrbStack does while the proxy is closed.
    Drops,
    Page(&'static str),
    /// Refuses the handshake, which is an answer too.
    Alert,
    Nothing,
}

/// Plays an address for as long as the test runs. `secure`: what is asked there has to be a handshake.
fn address(at: IpAddr, secure: bool, does: Does) -> Place {
    let l = TcpListener::bind((at, 0)).unwrap();
    let place = Place {
        at: l.local_addr().unwrap(),
        secure,
    };
    std::thread::spawn(move || {
        let mut kept = vec![];
        for c in l.incoming() {
            let mut c = c.unwrap();
            if does == Does::Drops {
                continue;
            }
            let mut asked = [0; 1024];
            let n = c.read(&mut asked).unwrap_or(0);
            let right = match secure {
                true => asked[0] == 22 && asked[5] == 1,
                false => asked.starts_with(b"GET / HTTP/1.1\r\n"),
            };
            let all = String::from_utf8_lossy(&asked[..n]);
            assert!(right && all.contains(NAME), "asked: {all}");
            let _ = match does {
                Does::Page(p) => c.write_all(p.as_bytes()),
                Does::Alert => c.write_all(&[21, 3, 1, 0, 2, 2, 40]),
                _ => {
                    kept.push(c);
                    Ok(())
                }
            };
        }
    });
    place
}

fn refuses() -> Place {
    let l = TcpListener::bind((V4, 0)).unwrap();
    Place {
        at: l.local_addr().unwrap(),
        secure: true,
    }
}

/// Never gets as far as a connection, like the address of a VPN: its queue is full, and nobody takes from it.
fn never_connects() -> Place {
    let l = TcpListener::bind((V4, 0)).unwrap();
    unsafe { libc::listen(l.as_raw_fd(), 1) };
    let at = l.local_addr().unwrap();
    let mut queue = vec![];
    while let Ok(c) = TcpStream::connect_timeout(&at, MS(300)) {
        queue.push(c);
        assert!(queue.len() < 1000, "the queue never fills");
    }
    std::mem::forget((l, queue));
    Place { at, secure: true }
}

const CLOSED: &str =
    r#"[{"Ports":[{"IP":"127.0.0.1","PublicPort":80},{"IP":"127.0.0.1","PublicPort":443}]}]"#;
const PUBLISHED: &str =
    r#"[{"Ports":[{"IP":"127.0.0.1","PublicPort":80},{"IP":"0.0.0.0","PublicPort":443}]}]"#;

/// What the test plays now.
struct World {
    docker: String,
    /// How many times more Docker cannot be read.
    garbled: usize,
    /// Where the proxy sends a name on to, if not to the name itself.
    sends_to: Option<&'static str>,
    places: Vec<Place>,
    /// The names that the proxy knows.
    leads_to: Vec<&'static str>,
    /// Where this Mac finds them.
    here: Here,
}

struct Run {
    tools: Arc<Supervisor>,
    world: Arc<Mutex<World>>,
    /// All that is there while the proxy is closed.
    closed: Vec<Place>,
    port: u16,
    socket: PathBuf,
    _dir: tempfile::TempDir,
    _budget: Budget,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.tools.quit();
    }
}

impl Run {
    fn new(quiet: Duration, change: impl FnOnce(&mut World)) -> Run {
        let budget = Budget::take(1);
        // Short, because the path of a socket has to be.
        let dir = tempfile::tempdir_in(budget::short()).unwrap();
        let closed = vec![
            address(V4, false, Does::Drops),
            address(V4, true, Does::Drops),
            address(V6, true, Does::Drops),
            refuses(),
            never_connects(),
        ];
        let mut world = World {
            docker: CLOSED.into(),
            garbled: 0,
            sends_to: None,
            places: closed.clone(),
            leads_to: vec![NAME],
            here: Here::Only,
        };
        change(&mut world);
        let world = Arc::new(Mutex::new(world));

        let socket = dir.path().join("docker.sock");
        play_docker(&socket, &world);
        let l = TcpListener::bind((V4, 0)).unwrap();
        let proxy = l.local_addr().unwrap();
        let w = world.clone();
        std::thread::spawn(move || {
            for c in l.incoming() {
                let mut c = c.unwrap();
                let Ok(m) = http::read(&mut c, Instant::now() + MS(5000), false) else {
                    continue;
                };
                let host = m.header("host").unwrap_or_default();
                let known = w.lock().unwrap().leads_to.contains(&host);
                let host = w.lock().unwrap().sends_to.unwrap_or(host);
                let _ = match known {
                    true => {
                        let to = format!("Location: https://{host}/\r\n");
                        http::answer(&mut c, "301 Moved Permanently", &to, "")
                    }
                    false => http::answer(&mut c, "404 Not Found", "", "no such page"),
                };
            }
        });

        let port = loop {
            let a = TcpListener::bind((V4, 0)).unwrap();
            let port = a.local_addr().unwrap().port();
            if TcpListener::bind((V6, port)).is_ok() {
                break port;
            }
        };
        let config = Config {
            identifier: "test".into(),
            home: dir.path().into(),
            tools: vec![ToolConfig {
                name: "floor".into(),
                title: "Floor".into(),
                port,
                program: env!("CARGO_BIN_EXE_stand-in").into(),
                version: None,
                store: None,
                env: BTreeMap::new(),
            }],
            real: false,
            helper: env!("CARGO_BIN_EXE_millryte").into(),
        };
        let timing = Timing {
            health_every: MS(100),
            health_wait: MS(10_000),
            ..Timing::default()
        };
        let tools = Arc::new(Supervisor::start(&config, timing).unwrap());
        let (w, w2) = (world.clone(), world.clone());
        let look = Look {
            docker: vec![dir.path().join("no-such.sock"), socket.clone()],
            places: Box::new(move || Ok(w.lock().unwrap().places.clone())),
            proxy,
            here: Box::new(move |_| w2.lock().unwrap().here),
            every: MS(150),
            pause: MS(50),
            connect: MS(1000),
            silence: MS(1500),
            quiet,
        };
        names::watch(look, &tools);
        Run {
            tools,
            world,
            closed,
            port,
            socket,
            _dir: dir,
            _budget: budget,
        }
    }

    fn play(&self, docker: &str, more: Option<Place>) {
        let mut w = self.world.lock().unwrap();
        w.docker = docker.into();
        w.places = self.closed.iter().copied().chain(more).collect();
    }

    fn now(&self) -> ToolStatus {
        self.tools.status().tools.remove(0)
    }

    fn says(&self) -> String {
        self.tools.status().names.join(" | ")
    }

    #[track_caller]
    fn until(&self, what: &str, is: impl Fn(&ToolStatus) -> bool) {
        let end = Instant::now() + Duration::from_secs(40);
        while !is(&self.now()) {
            let now = (self.now(), self.says());
            assert!(Instant::now() < end, "{what}: {now:?}");
            std::thread::sleep(MS(5));
        }
    }

    #[track_caller]
    fn until_on(&self) {
        self.until("the name is on", |t| {
            t.state == State::Running && t.hostname.as_deref() == Some(NAME)
        });
        assert_eq!(self.now().page(), format!("https://{NAME}"));
        assert_eq!(self.code(NAME, "GET", None), 200);
    }

    /// The tool answers at its own address, and not at the name.
    #[track_caller]
    fn is_off(&self) {
        let own = format!("floor.localhost:{}", self.port);
        assert_eq!(self.now().page(), format!("http://{own}"));
        assert_eq!(self.code(&own, "GET", None), 200);
        assert_eq!(self.code(NAME, "GET", None), 403);
    }

    #[track_caller]
    fn until_off(&self) {
        self.until("the name is off", |t| {
            t.state == State::Running && t.hostname.is_none()
        });
        self.is_off();
    }

    /// As the proxy passes a request on: with the name that the browser asked for.
    fn code(&self, host: &str, method: &str, origin: Option<&str>) -> u16 {
        let origin = origin.map_or(String::new(), |o| format!("Origin: {o}\r\n"));
        let path = if method == "GET" {
            "/health"
        } else {
            "/change"
        };
        let at = SocketAddr::from((V4, self.port));
        let ask = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\n{origin}\r\n");
        let m = http::ask(at, &ask, Duration::from_secs(5)).unwrap();
        m.code().unwrap()
    }
}

fn play_docker(socket: &PathBuf, world: &Arc<Mutex<World>>) {
    let l = UnixListener::bind(socket).unwrap();
    let w = world.clone();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let mut c = c.unwrap();
            let _ = c.read(&mut [0; 1024]);
            let body = {
                let mut w = w.lock().unwrap();
                let garbled = w.garbled > 0;
                w.garbled -= usize::from(garbled);
                if garbled {
                    "what".into()
                } else {
                    w.docker.clone()
                }
            };
            // In two chunks, as Docker sends a long list.
            let (a, b) = body.split_at(body.len() / 2);
            let _ = write!(
                c,
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{a}\r\n{:x}\r\n{b}\r\n0\r\n\r\n",
                a.len(),
                b.len()
            );
        }
    });
}

#[test]
fn a_name_is_on_while_the_proxy_is_closed_and_changes_need_the_sign_in_there_too() {
    let r = Run::new(Duration::ZERO, |_| {});
    r.until_on();
    assert_eq!(r.says(), "");
    let own = format!("floor.localhost:{}", r.port);
    assert_eq!(r.code(&own, "GET", None), 200, "its own address stays");
    let own = format!("http://{own}");
    let name = format!("https://{NAME}");
    assert_eq!(r.code(NAME, "POST", Some(&name)), 401, "no sign-in");
    assert_eq!(r.code(NAME, "POST", Some(&own)), 403, "another page");
    assert_eq!(r.code(NAME, "POST", None), 403);
    // It stays on: nothing is restarted while nothing changes.
    let pid = r.now().pid;
    std::thread::sleep(MS(1500));
    assert_eq!(r.now().pid, pid);
}

#[test]
fn either_sign_turns_the_names_off_and_the_menu_says_why() {
    let r = Run::new(Duration::ZERO, |_| {});
    let page = Does::Page("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
    let reach = "other devices can reach the proxy";
    let answers = "It answers at 127.0.0.1";
    for (what, docker, more, says) in [
        (
            "Docker says open",
            PUBLISHED,
            None,
            "its port 443 on 0.0.0.0",
        ),
        ("no proxy in Docker", "[]", None, "Docker shows no proxy"),
        ("not a list", "{}", None, "Docker cannot be read"),
        ("an error page", CLOSED, Some((V4, false, page)), answers),
        (
            "a refused handshake",
            CLOSED,
            Some((V4, true, Does::Alert)),
            answers,
        ),
        (
            "on IPv6 only",
            CLOSED,
            Some((V6, true, Does::Alert)),
            "It answers at ::1",
        ),
        (
            "silence",
            CLOSED,
            Some((V4, true, Does::Nothing)),
            "said nothing",
        ),
    ] {
        r.play(CLOSED, None);
        r.until_on();
        r.play(
            docker,
            more.map(|(at, secure, does)| address(at, secure, does)),
        );
        r.until_off();
        let said = r.says();
        assert!(said.contains(says), "{what}: {said}");
        assert_eq!(said.contains(reach), said.contains("To close it"), "{said}");
        assert_eq!(
            said.contains(reach),
            more.is_some_and(|m| m.2 != Does::Nothing) || docker == PUBLISHED
        );
        let pid = r.now().pid;
        std::thread::sleep(MS(500));
        assert_eq!(r.now().pid, pid, "{what}: off is off");
    }
}

#[test]
fn while_the_proxy_is_open_no_tool_ever_gets_a_name() {
    let r = Run::new(Duration::ZERO, |w| w.docker = PUBLISHED.into());
    r.until("why is said", |_| r.says().contains("Docker publishes"));
    r.until_off();
    let pid = r.now().pid;
    std::thread::sleep(MS(1000));
    assert_eq!(r.now().pid, pid, "it was not restarted");

    // One that is stopped when the proxy is opened starts without the name that it had.
    r.play(CLOSED, None);
    r.until_on();
    r.tools.act("floor", Act::Stop);
    r.until("it is stopped", |t| t.state == State::Stopped);
    assert!(r.now().hostname.is_none(), "nobody answers there");
    r.play(PUBLISHED, None);
    r.until("why is said", |_| r.says().contains("Docker publishes"));
    r.tools.act("floor", Act::Start);
    r.until("it runs", |t| t.state == State::Running);
    r.is_off();
}

#[test]
fn with_docker_stopped_each_page_opens_at_its_own_address() {
    let r = Run::new(Duration::ZERO, |_| {});
    r.until_on();
    std::fs::remove_file(&r.socket).unwrap();
    r.until_off();
    assert_eq!(r.says(), "Local names are off: Docker is not running");
    play_docker(&r.socket, &r.world);
    r.until_on();
}

#[test]
fn the_names_go_off_at_once_and_come_back_only_at_a_quiet_moment() {
    let r = Run::new(YEARS, |_| {});
    r.until_on();
    let at = SocketAddr::from((V4, r.port));
    let body = r#"{"unsent":false}"#;
    let ask = format!("POST /use HTTP/1.1\r\nHost: {NAME}\r\nOrigin: https://{NAME}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    let m = http::ask(at, &ask, Duration::from_secs(5)).unwrap();
    assert_eq!(m.code(), Some(204));
    r.until("the use is known", |t| t.last_use.is_some());
    r.play(PUBLISHED, None);
    r.until_off();
    r.play(CLOSED, None);
    r.until("why is said", |_| {
        r.says() == "Local names come on once no page was used for ten minutes"
    });
    std::thread::sleep(MS(1000));
    r.is_off();
}

#[test]
fn when_macos_keeps_the_app_from_looking_the_menu_says_where_to_allow_it() {
    const WHERE: &str = "Check System Settings > Privacy & Security > Local Network";
    let r = Run::new(Duration::ZERO, |_| {});
    r.until_on();
    // This gives the error that macOS gives then: a local address without the network it is on. Nothing is sent.
    let at = SocketAddr::from((Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1), 443));
    let e = TcpStream::connect_timeout(&at, MS(1000)).unwrap_err();
    assert_eq!(e.raw_os_error(), Some(libc::EHOSTUNREACH));
    r.play(CLOSED, Some(Place { at, secure: true }));
    r.until_off();
    assert_eq!(
        r.says(),
        format!("Local names are off: macOS may not let Millryte look at the network | {WHERE}")
    );
    r.play(CLOSED, None);
    r.until_on();
    assert_eq!(r.says(), "");

    // It cannot find a name then either.
    r.world.lock().unwrap().here = Here::NotFound;
    r.until_off();
    assert_eq!(
        r.says(),
        format!("Local names are off: this Mac does not find them | {WHERE}")
    );
    r.world.lock().unwrap().here = Here::Elsewhere;
    r.until("why is said", |_| {
        r.says() == "Local names are off: other devices could answer to them"
    });
    r.is_off();
}

#[test]
fn a_name_that_the_proxy_does_not_know_stays_off() {
    let r = Run::new(Duration::ZERO, |w| w.leads_to = vec!["app.another.local"]);
    r.until("why is said", |_| {
        r.says().contains("does not lead to them")
    });
    r.until_off();
    r.world.lock().unwrap().leads_to.push(NAME);
    r.until_on();
    r.world.lock().unwrap().leads_to.pop();
    r.until_off();

    // It knows the name, and sends it on to somebody else.
    r.world.lock().unwrap().leads_to.push(NAME);
    r.until_on();
    r.world.lock().unwrap().sends_to = Some("app.another.local");
    r.until_off();
    assert!(r.says().contains("does not lead to them"));
}

#[test]
fn one_look_that_is_not_clear_is_tried_again_and_changes_nothing() {
    let r = Run::new(Duration::ZERO, |_| {});
    r.until_on();
    let pid = r.now().pid;
    for _ in 0..2 {
        r.world.lock().unwrap().garbled = 1;
        let end = Instant::now() + Duration::from_secs(20);
        while r.world.lock().unwrap().garbled > 0 {
            assert!(Instant::now() < end, "Docker is not asked");
            std::thread::sleep(MS(5));
        }
        // Both tries, each with the second that the address without a connection takes. Before that, the next one would
        // spoil the second try.
        std::thread::sleep(MS(2600));
        assert_eq!((r.now().pid, r.says()), (pid, String::new()));
    }
    r.world.lock().unwrap().garbled = usize::MAX;
    r.until_off();
    assert!(r.says().contains("Docker cannot be read"), "{}", r.says());
}
