//! What a request for a page may say, and an answer to one: part 3, "What a page request may say".
//!
//! Method, path and headers are text from another Mac. A line break in one of them would begin a second request, which nobody has checked.
//! **So only this file makes an [`Asked`], and only an `Asked` is ever written to a tool.**

use std::io::{BufRead, Error, ErrorKind, Read, Result as Io};

/// Its name and its value.
pub type Header = (String, String);

/// What a `page` may be. Everything else changes something, and is a call.
pub const READS: [&str; 2] = ["GET", "HEAD"];

/// What a call of kind `page` may be.
pub const CHANGES: [&str; 4] = ["POST", "PUT", "PATCH", "DELETE"];

/// The most that the first line and all headers may take together. The tools take no more either.
pub const HEAD: usize = 64 << 10;

/// Set anew by Millryte, or only about one connection. And those that begin with `proxy-` or `millryte-`: a later Millryte can have more of
/// its own, and this one must not pass them on from another Mac.
const OURS: [&str; 10] = [
    "host",
    "origin",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "expect",
    "te",
    "trailer",
];

/// A request that may be written to a tool.
#[derive(Clone, PartialEq, Eq)]
pub struct Asked {
    method: &'static str,
    path: String,
    headers: Vec<Header>,
    /// It named the page that it comes from. Whether that was the right one is for the Mac with the browser to say.
    origin: bool,
}

/// Without the headers, and without what stands after the `?`: these can hold a sign-in.
impl std::fmt::Debug for Asked {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} {}", self.method, compared(&self.path))
    }
}

impl Asked {
    /// The error says what is wrong, and nothing of what was sent.
    pub fn of(
        methods: &[&'static str],
        method: &str,
        path: String,
        headers: Vec<Header>,
    ) -> Result<Asked, &'static str> {
        let method = methods
            .iter()
            .find(|m| **m == method)
            .ok_or("The method of this request is not one that may be used here")?;
        if !good_path(&path) {
            return Err("The path of this request cannot be passed on");
        }
        if !headers.iter().all(good_header) {
            return Err("A header of this request cannot be passed on");
        }
        let has = |name: &str| headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name));
        let origin = has("origin");
        let headers = headers.into_iter().filter(|(n, _)| !is_ours(n)).collect();
        Ok(Asked {
            method,
            path,
            headers,
            origin,
        })
    }

    pub fn method(&self) -> &'static str {
        self.method
    }

    /// What is held against the fixed list: all before the `?`.
    pub fn compared(&self) -> &str {
        compared(&self.path)
    }

    /// The first line and all headers, for the tool at `host`. `body` is the size of the one that has really come.
    pub fn head(&self, host: &str, caller: &str, body: Option<usize>) -> String {
        let mut all = format!("{} {} HTTP/1.1\r\nHost: {host}\r\n", self.method, self.path);
        if self.origin {
            all += &format!("Origin: http://{host}\r\n");
        }
        for (name, value) in &self.headers {
            all += &format!("{name}: {value}\r\n");
        }
        if let Some(size) = body {
            all += &format!("Content-Length: {size}\r\n");
        }
        all + &format!(
            "Millryte-Caller: {}\r\nConnection: close\r\n\r\n",
            ascii(caller)
        )
    }
}

/// Whether these headers announce a body. Said in a way that nobody understands, they do.
pub fn announces_a_body(headers: &[Header]) -> bool {
    headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("transfer-encoding")
            || name.eq_ignore_ascii_case("content-length") && value.trim() != "0"
    })
}

/// It is thrown away, in any spelling, and Millryte writes its own if there has to be one.
pub fn is_ours(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    OURS.contains(&name.as_str()) || ["proxy-", "millryte-"].iter().any(|p| name.starts_with(p))
}

fn compared(path: &str) -> &str {
    path.split('?').next().unwrap_or_default()
}

fn good_path(path: &str) -> bool {
    let plain = |b: u8| (0x21..=0x7e).contains(&b) && b != b'\\' && b != b'#';
    let Some(rest) = compared(path).strip_prefix('/') else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    let last = parts.len() - 1;
    let good = |(i, part): (usize, &&str)| {
        (i == last || !part.is_empty()) && *part != "." && *part != ".." && !hides(part)
    };
    path.bytes().all(plain) && parts.iter().enumerate().all(good)
}

/// Whether a character is written as `%…` that would divide the path in another way, or end its line.
fn hides(part: &str) -> bool {
    let hex = |b: Option<&u8>| char::from(*b?).to_digit(16);
    part.as_bytes().split(|b| *b == b'%').skip(1).any(|after| {
        let (Some(a), Some(b)) = (hex(after.first()), hex(after.get(1))) else {
            return false;
        };
        let c = (a * 16 + b) as u8;
        c.is_ascii_control() || matches!(c, b'/' | b'\\' | b'.')
    })
}

pub fn good_header((name, value): &Header) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && value
            .bytes()
            .all(|b| (0x20..=0x7e).contains(&b) || b == b'\t')
}

/// The same JSON, with every character that a header may not have written as `\uXXXX`. Outside its texts JSON has none of those.
fn ascii(json: &str) -> String {
    let mut all = String::with_capacity(json.len());
    for c in json.chars() {
        if (' '..='~').contains(&c) {
            all.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                all += &format!("\\u{unit:04x}");
            }
        }
    }
    all
}

fn wrong(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, what)
}

/// One line, without its end, which has to be the one that HTTP has. `left` is what all lines together may still take.
pub(super) fn line(from: &mut impl BufRead, left: &mut usize) -> Io<String> {
    let mut line = vec![];
    *left -= from.take(*left as u64).read_until(b'\n', &mut line)?;
    if line.is_empty() && *left > 0 {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    let line = line
        .strip_suffix(b"\r\n")
        .ok_or_else(|| wrong("a line is cut off or too long"))?;
    // A break in the middle of it is one of these.
    if !line
        .iter()
        .all(|b| (0x20..=0x7e).contains(b) || *b == b'\t')
    {
        return Err(wrong("a line has something that may not be there"));
    }
    Ok(String::from_utf8_lossy(line).into_owned())
}

/// The first line and the headers, up to the empty line. **A header that is not as agreed is an error**, and never left out.
pub fn read_head(from: &mut impl BufRead) -> Io<(String, Vec<Header>)> {
    let mut left = HEAD;
    let first = line(from, &mut left)?;
    let mut headers = vec![];
    loop {
        let line = line(from, &mut left)?;
        if line.is_empty() {
            return Ok((first, headers));
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| wrong("a header has no name"))?;
        let header = (name.to_owned(), value.trim_matches([' ', '\t']).to_owned());
        if !good_header(&header) {
            return Err(wrong("a header has a name that it may not have"));
        }
        headers.push(header);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(all: &[(&str, &str)]) -> Vec<Header> {
        let one = |(n, v): &(&str, &str)| (n.to_string(), v.to_string());
        all.iter().map(one).collect()
    }

    fn path(path: &str) -> bool {
        Asked::of(&READS, "GET", path.into(), vec![]).is_ok()
    }

    #[test]
    fn a_path_that_could_be_read_in_two_ways_is_refused() {
        for good in [
            "/",
            "/wall",
            "/api/sessions/",
            "/api/v1/reviews/7/evidence/1/files/shots%20of/login.png",
            "/a/...",
            "/a/.b",
            "/caf%C3%A9",
            "/a?b=/../c//d%2F%0D",
            "/a?",
            "/%zz/%",
            "/%252e",
        ] {
            assert!(path(good), "{good}");
        }
        for bad in [
            "",
            "wall",
            "?a",
            "*",
            "http://floor.localhost/wall",
            "//wall",
            "//",
            "/a//b",
            "/a//",
            "/.",
            "/..",
            "/a/../b",
            "/a/./b",
            "/a/..?b",
            "/a%2fb",
            "/a%2Fb",
            "/a%5cb",
            "/a%5Cb",
            "/%2e",
            "/a/%2E%2e/b",
            "/a%00",
            "/a%0a",
            "/a%0D%0A",
            "/a%7f",
            "/a%1F",
            "/a b",
            "/a\tb",
            "/a\\b",
            "/a#b",
            "/a?b#c",
            "/a?b\\c",
            "/a?b c",
            "/a\r\nX: y",
            "/a\nX: y",
            "/a?b\r\n\r\nPOST /close HTTP/1.1",
            "/a HTTP/1.1\r\n\r\nPOST /close",
            "/caf\u{e9}",
            "/a\0",
            "/a\u{7f}",
        ] {
            assert!(!path(bad), "{bad:?}");
        }
    }

    #[test]
    fn only_the_methods_that_are_named_are_taken_and_only_in_capitals() {
        let ok = |m: &str| Asked::of(&READS, m, "/".into(), vec![]).is_ok();
        assert!(ok("GET") && ok("HEAD"));
        for m in [
            "",
            "get",
            "Get",
            "POST",
            "OPTIONS",
            "TRACE",
            "CONNECT",
            "GET ",
            " GET",
            "GET / HTTP/1.1\r\n\r\nPOST",
        ] {
            assert!(!ok(m), "{m:?}");
        }
    }

    #[test]
    fn a_header_that_could_begin_another_line_is_refused() {
        let ok =
            |n: &str, v: &str| Asked::of(&READS, "GET", "/".into(), headers(&[(n, v)])).is_ok();
        assert!(ok("Accept", "text/html, */*;q=0.8") && ok("x-1", "") && ok("X", "a\tb c"));
        for name in [
            "", "a b", "a:", "a_b", "a\r\nb", "a\n", " a", "a\0", "\u{e9}",
        ] {
            assert!(!ok(name, "x"), "{name:?}");
        }
        for value in [
            "a\r\nb: c",
            "a\n",
            "\r",
            "a\0",
            "a\u{7f}",
            "\u{e9}",
            "\u{1b}",
        ] {
            assert!(!ok("a", value), "{value:?}");
            // Also in one that is thrown away.
            assert!(!ok("Host", value), "{value:?}");
        }
    }

    #[test]
    fn what_millryte_sets_itself_is_thrown_away_in_any_spelling() {
        let all = [
            ("hOST", "evil.example"),
            ("Origin", "https://evil.example"),
            ("Content-Length", "0"),
            ("Connection", "x-a, keep-alive"),
            ("Keep-Alive", "5"),
            ("Upgrade", "websocket"),
            ("EXPECT", "100-continue"),
            ("te", "trailers"),
            ("Trailer", "a"),
            ("Transfer-Encoding", "chunked"),
            ("Proxy-Authorization", "a"),
            ("proxy-anything", "a"),
            ("millryte-CALLER", "{\"sign_off\":true}"),
            // Of a version that comes after this one.
            ("Millryte-Later", "a"),
            ("Millryte-Says", "done"),
            ("Cookie", "a=1"),
            ("cookie", "b=2"),
        ];
        let a = Asked::of(&READS, "GET", "/wall?a=1".into(), headers(&all)).unwrap();
        let name = "{\"mac_name\":\"Caf\u{e9} \u{1f600}\u{7f}\"}";
        assert_eq!(
            a.head("floor.localhost:4777", name, None),
            "GET /wall?a=1 HTTP/1.1\r\nHost: floor.localhost:4777\r\nOrigin: http://floor.localhost:4777\r\n\
             Cookie: a=1\r\ncookie: b=2\r\n\
             Millryte-Caller: {\"mac_name\":\"Caf\\u00e9 \\ud83d\\ude00\\u007f\"}\r\nConnection: close\r\n\r\n"
        );
        // Without one, the tool sees that there was none. The size is that of the body that came.
        let a = Asked::of(&READS, "GET", "/".into(), vec![]).unwrap();
        assert_eq!(
            a.head("h:1", "{}", Some(3)),
            "GET / HTTP/1.1\r\nHost: h:1\r\nContent-Length: 3\r\nMillryte-Caller: {}\r\nConnection: close\r\n\r\n"
        );
    }

    #[test]
    fn what_can_hold_a_sign_in_is_not_in_a_message() {
        let secret = headers(&[("Cookie", "secret")]);
        let a = Asked::of(&READS, "GET", "/a?b=secret".into(), secret).unwrap();
        assert_eq!(format!("{a:?}"), "GET /a");
    }

    #[test]
    fn a_body_is_seen_however_it_is_announced() {
        let says = |all: &[(&str, &str)]| announces_a_body(&headers(all));
        assert!(!says(&[("Accept", "a")]) && !says(&[("content-length", "0")]));
        for one in [
            ("Content-Length", "1"),
            ("content-LENGTH", "00"),
            ("Content-Length", ""),
            ("Content-Length", "0, 5"),
            ("Transfer-Encoding", "chunked"),
            ("transfer-encoding", ""),
        ] {
            assert!(says(&[one]), "{one:?}");
        }
        assert!(says(&[("Content-Length", "0"), ("Content-Length", "5")]));
    }

    #[test]
    fn a_head_is_read_only_if_all_of_it_is_as_agreed() {
        let read = |s: &str| read_head(&mut s.as_bytes());
        let (first, all) = read("HTTP/1.1 200 OK\r\nA:  b c\t\r\nx-Y:\r\n\r\nrest").unwrap();
        assert_eq!(first, "HTTP/1.1 200 OK");
        assert_eq!(all, headers(&[("A", "b c"), ("x-Y", "")]));
        for bad in [
            "",
            "HTTP/1.1 200 OK",
            "HTTP/1.1 200 OK\r\n",
            "HTTP/1.1 200 OK\r\nA: b\r\n",
            "HTTP/1.1 200 OK\nA: b\n\n",
            "HTTP/1.1 200 OK\r\nA: b\n\r\n",
            "HTTP/1.1 200 OK\r\nA: b\rC: d\r\n\r\n",
            "HTTP/1.1 200 OK\r\nA\r\n\r\n",
            "HTTP/1.1 200 OK\r\nA : b\r\n\r\n",
            "HTTP/1.1 200 OK\r\nA: b\r\n c\r\n\r\n",
            "HTTP/1.1 200 OK\r\nA: \u{e9}\r\n\r\n",
        ] {
            assert!(read(bad).is_err(), "{bad:?}");
        }
        let long = |n| format!("HTTP/1.1 200 OK\r\nA: {}\r\n\r\n", "a".repeat(n));
        assert!(read(&long(HEAD - 24)).is_ok());
        assert!(read(&long(HEAD - 23)).is_err());
    }
}
