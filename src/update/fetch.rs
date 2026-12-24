//! Gets a file from the internet, **and only from the hosts it is told**. It needs nothing else from this app but
//! `spawn`, so that another program can take it over.
//!
//! macOS's own `curl` does the work. It is never told to follow a redirect: `--proto-redir` limits the protocol of the next
//! address and not its host. So each address is asked for by itself, and looked at before anything is sent there.

use crate::spawn::{self, Exit};
use std::path::Path;
use std::time::Duration;

/// GitHub needs one. More than a few is a circle.
const HOPS: usize = 5;

pub struct Fetch {
    /// Such as `https://github.com`: protocol, host, and the port if it is not the usual one. Nothing else is ever contacted.
    pub origins: Vec<String>,
    /// All that a request says about who asks.
    pub agent: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// No connection. The server knows nothing of this request.
    Offline(String),
    /// The server was reached, but gave no whole answer or none of use.
    Other(String),
    /// This Mac could not take it, for example because its disk is full.
    Here(String),
    /// An address that is not at one of the hosts. Nothing was sent there.
    Elsewhere(String),
    /// The server said something other than 200.
    Status(u16),
    Circle,
    /// More than was allowed.
    TooBig,
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Why::Offline(e) | Why::Other(e) | Why::Here(e) => f.write_str(e),
            Why::Elsewhere(at) => write!(f, "it leads to {at}, which is not one of the hosts"),
            Why::Status(s) => write!(f, "the server answered {s}"),
            Why::Circle => f.write_str("it leads from one address to the next and never ends"),
            Why::TooBig => f.write_str("it is larger than it can be"),
        }
    }
}

impl Fetch {
    /// Where this address redirects to. Nothing is sent to that one.
    pub fn redirect(&self, url: &str) -> Result<Option<String>, Why> {
        let (status, next) = self.once(
            url,
            Path::new("/dev/null"),
            1 << 20,
            Duration::from_secs(30),
        )?;
        match status {
            300..=399 => Ok(next),
            200 => Ok(None),
            s => Err(Why::Status(s)),
        }
    }

    /// Writes what is there to `to`, which must be in a folder that only this program writes to. After an error, `to` can
    /// hold anything.
    pub fn get(&self, url: &str, to: &Path, most: u64, limit: Duration) -> Result<(), Why> {
        let mut url = url.to_owned();
        for _ in 0..=HOPS {
            let (status, next) = self.once(&url, to, most, limit)?;
            match (status, next) {
                (200, _) => {
                    let size = std::fs::metadata(to).map(|m| m.len());
                    return match size {
                        Ok(n) if n <= most => Ok(()),
                        Ok(_) => Err(Why::TooBig),
                        Err(e) => Err(Why::Here(e.to_string())),
                    };
                }
                (300..=399, Some(next)) => url = next,
                (s, _) => return Err(Why::Status(s)),
            }
        }
        Err(Why::Circle)
    }

    /// One request to one address.
    fn once(
        &self,
        url: &str,
        to: &Path,
        most: u64,
        limit: Duration,
    ) -> Result<(u16, Option<String>), Why> {
        let plain = url.bytes().all(|b| b.is_ascii_graphic() && b != b'\\');
        let origin = self
            .origins
            .iter()
            .find(|o| plain && url.starts_with(&format!("{o}/")));
        let origin = origin.ok_or_else(|| Why::Elsewhere(host(url)))?;
        let protocol = format!("={}", origin.split(':').next().unwrap_or("https"));
        let to = to
            .to_str()
            .ok_or_else(|| Why::Here("a path that is not UTF-8".into()))?;
        let (most, seconds) = (most.to_string(), limit.as_secs().max(1).to_string());
        // `-q` first, or the user's own settings for curl count.
        #[rustfmt::skip]
        let args = [
            "-q", "--silent", "--show-error", "--globoff", "--proto", &protocol, "--noproxy", "*",
            "--user-agent", &self.agent, "--header", "Accept:",
            "--connect-timeout", "20", "--max-time", &seconds, "--max-filesize", &most,
            "--output", to, "--write-out", "%{http_code} %{redirect_url}", url,
        ];
        let over = limit + Duration::from_secs(5);
        match spawn::run(Path::new("/usr/bin/curl"), &args, over, || {}) {
            Some((Exit::Code(0), said)) => {
                let (status, next) = said.trim().split_once(' ').unwrap_or((said.trim(), ""));
                let status = status.parse().unwrap_or(0);
                Ok((status, (!next.is_empty()).then(|| next.to_owned())))
            }
            Some((Exit::Code(63), _)) => Err(Why::TooBig),
            Some((Exit::Code(23), _)) => Err(Why::Here("the file could not be written".into())),
            // No address, no connection, too slow, or no HTTPS: a network that wants a login first answers in the host's place.
            Some((e @ Exit::Code(6 | 7 | 28 | 35 | 60), _)) => Err(Why::Offline(format!(
                "no connection to {}: curl: {e}",
                host(url)
            ))),
            Some((e, _)) => Err(Why::Other(format!(
                "no whole answer from {}: curl: {e}",
                host(url)
            ))),
            None => Err(Why::Other(format!("no answer from {}", host(url)))),
        }
    }
}

/// Only for a text: the rest of an address can hold a key.
fn host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    host.chars().filter(|c| !c.is_control()).take(100).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// A server that gives each path its answer, and keeps what it was asked.
    fn server(
        answer: impl Fn(&str) -> String + Send + 'static,
    ) -> (String, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(vec![]));
        let all = asked.clone();
        std::thread::spawn(move || {
            for c in l.incoming() {
                let mut c = c.unwrap();
                let lines = BufReader::new(&c).lines().map_while(Result::ok);
                let head: Vec<String> = lines.take_while(|l| !l.is_empty()).collect();
                let Some(first) = head.first().cloned() else {
                    continue;
                };
                all.lock().unwrap().push(head.join("\n"));
                let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
                let _ = c.write_all(answer(&path).as_bytes());
            }
        });
        (at, asked)
    }

    fn ok(body: &str) -> String {
        let n = body.len();
        format!("HTTP/1.1 200 OK\r\nContent-Length: {n}\r\nConnection: close\r\n\r\n{body}")
    }

    fn to(url: &str) -> String {
        format!("HTTP/1.1 302 Found\r\nLocation: {url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    }

    fn fetch(origins: &[&str]) -> Fetch {
        Fetch {
            origins: origins.iter().map(|s| s.to_string()).collect(),
            agent: "Millryte".into(),
        }
    }

    const S: Duration = Duration::from_secs(10);

    #[test]
    fn what_this_mac_cannot_write_is_not_the_servers_fault() {
        let (at, _) = server(|_| ok("abc"));
        let d = tempfile::tempdir().unwrap();
        // A folder is in the place of the file.
        let e = fetch(&[&at]).get(&format!("{at}/x"), d.path(), 100, S);
        assert!(matches!(e, Err(Why::Here(_))), "{e:?}");
    }

    #[test]
    fn a_redirect_is_followed_only_to_a_host_that_is_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        let (other, asked_other) = server(|_| ok("the file"));
        let next = other.clone();
        let (first, asked) = server(move |_| to(&format!("{next}/file?key=secret")));
        let url = format!("{first}/a");
        fetch(&[&first, &other]).get(&url, &file, 100, S).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "the file");
        let n = asked_other.lock().unwrap().len();
        let e = fetch(&[&first]).get(&url, &file, 100, S).unwrap_err();
        assert!(matches!(&e, Why::Elsewhere(h) if other.ends_with(h.as_str())));
        assert!(!e.to_string().contains("secret"));
        assert_eq!(
            asked_other.lock().unwrap().len(),
            n,
            "nothing was sent there"
        );
        // Only the redirect is read.
        let got = fetch(&[&first]).redirect(&url).unwrap().unwrap();
        assert!(got.starts_with(&other));
        assert_eq!(asked_other.lock().unwrap().len(), n);
        // Nothing about the user, nor about this version.
        for head in asked.lock().unwrap().iter() {
            let mut names: Vec<_> = head.lines().skip(1).collect();
            names.retain(|l| !l.starts_with("Host: "));
            assert_eq!(names, ["User-Agent: Millryte"]);
        }
    }

    #[test]
    fn an_address_that_only_looks_allowed_is_not_contacted() {
        let f = fetch(&["https://github.com"]);
        for url in [
            "http://github.com/a",
            "https://github.com.example.test/a",
            "https://github.com@example.test/a",
            "https://github.com:444/a",
            "https://github.com",
            "HTTPS://github.com/a",
            "https://github.com/a\\@example.test",
            "https://github.com/a b",
            "file:///etc/passwd",
            "-o/tmp/x",
            "",
        ] {
            let e = f.redirect(url).unwrap_err();
            assert!(matches!(e, Why::Elsewhere(_)), "{url}: {e:?}");
        }
    }

    #[test]
    fn a_circle_ends() {
        let dir = tempfile::tempdir().unwrap();
        // curl makes the whole address of a relative one.
        let (at, asked) = server(|p| to(if p == "/a" { "/b" } else { "/a" }));
        let e = fetch(&[&at]).get(&format!("{at}/a"), &dir.path().join("f"), 100, S);
        assert_eq!(e, Err(Why::Circle));
        assert_eq!(asked.lock().unwrap().len(), HOPS + 1);
    }

    #[test]
    fn what_is_too_big_missing_or_down_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        let (at, _) = server(|p| match p {
            "/big" => ok(&"x".repeat(101)),
            // It does not say how much is coming.
            "/open" => format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{}",
                "x".repeat(101)
            ),
            // It hangs up.
            "/cut" => String::new(),
            _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
        });
        let f = fetch(&[&at, "http://127.0.0.1:1"]);
        let get = |url: String| f.get(&url, &file, 100, S);
        assert_eq!(get(format!("{at}/big")), Err(Why::TooBig));
        assert_eq!(get(format!("{at}/open")), Err(Why::TooBig));
        assert_eq!(get(format!("{at}/none")), Err(Why::Status(404)));
        assert!(matches!(get(format!("{at}/cut")), Err(Why::Other(_))));
        assert!(matches!(
            get("http://127.0.0.1:1/".into()),
            Err(Why::Offline(_))
        ));
    }
}
