//! As much HTTP as the app needs: one small request or answer per connection.

use std::io::{Error, ErrorKind, Read, Result, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// A health answer is well under this. Anything larger is not one.
const LIMIT: usize = 64 * 1024;

pub struct Message {
    /// The request line, or the status line.
    pub first: String,
    /// Names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Message {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// The number in a status line.
    pub fn code(&self) -> Option<u16> {
        self.first.split(' ').nth(1)?.parse().ok()
    }
}

/// Read one message, all of it before `until`. A sender that drips bytes does not get longer. `to_end`: without a
/// length, the body goes on until the other side closes, which is true of an answer and not of a request.
pub fn read(c: &mut TcpStream, until: Instant, to_end: bool) -> Result<Message> {
    let mut all = Vec::new();
    let mut head: Option<(Message, usize, Option<usize>)> = None;
    loop {
        if head.is_none() {
            if let Some(end) = all.windows(4).position(|w| w == b"\r\n\r\n") {
                let m = parse(&String::from_utf8_lossy(&all[..end]));
                let length = match m.header("content-length").map(str::parse::<usize>) {
                    Some(Ok(n)) if n <= LIMIT => Some(n),
                    Some(_) => return Err(ErrorKind::InvalidData.into()),
                    None if to_end => None,
                    None => Some(0),
                };
                head = Some((m, end + 4, length));
            }
        }
        if let Some((_, start, Some(n))) = &head {
            if all.len() >= start + n {
                let (mut m, start, _) = head.unwrap();
                m.body = all[start..].to_vec();
                return Ok(m);
            }
        }
        if all.len() > LIMIT {
            return Err(Error::new(ErrorKind::InvalidData, "too long"));
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        c.set_read_timeout(Some(left))?;
        let mut some = [0u8; 4096];
        match c.read(&mut some) {
            Ok(0) => {
                return match head {
                    Some((mut m, start, None)) => {
                        m.body = all[start..].to_vec();
                        Ok(m)
                    }
                    _ => Err(ErrorKind::UnexpectedEof.into()),
                }
            }
            Ok(n) => all.extend_from_slice(&some[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock => return Err(ErrorKind::TimedOut.into()),
            Err(e) => return Err(e),
        }
    }
}

pub(crate) fn parse(head: &str) -> Message {
    let mut lines = head.split("\r\n");
    Message {
        first: lines.next().unwrap_or_default().to_owned(),
        headers: lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
            .collect(),
        body: Vec::new(),
    }
}

/// Send one request and read the answer, all within `limit`.
pub fn ask(at: SocketAddr, request: &str, limit: Duration) -> Result<Message> {
    let until = Instant::now() + limit;
    let mut c = TcpStream::connect_timeout(&at, limit)?;
    c.set_write_timeout(Some(limit))?;
    c.write_all(request.as_bytes())?;
    read(&mut c, until, true)
}

pub fn get(at: SocketAddr, host: &str, path: &str, limit: Duration) -> Result<Message> {
    ask(
        at,
        &format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
        limit,
    )
}

/// Write an answer and close. `headers` are whole lines, each with its line end.
pub fn answer(c: &mut TcpStream, code: &str, headers: &str, body: &str) -> Result<()> {
    c.set_write_timeout(Some(Duration::from_secs(1)))?;
    write!(
        c,
        "HTTP/1.1 {code}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}
