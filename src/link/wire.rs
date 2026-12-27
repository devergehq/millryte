//! What two Macs say to each other before the first call. One line of JSON at a time.

use iroh::endpoint::{RecvStream, SendStream, VarInt};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// For a Mac that wants to be let in. It leads to a number on two screens, and to nothing else.
pub const JOIN: &[u8] = b"millryte-join";
/// For a Mac that is approved. No version in either: Macs that do not fit have to be able to say so.
pub const LINK: &[u8] = b"millryte-link";

/// A line of the joining step, and the hello of the link.
pub const SHORT: usize = 4 << 10;
pub const HELLO: usize = 16 << 10;

/// Why a connection was closed. The numbers are part of the agreement: a new reason gets a new number.
pub mod why {
    pub const DONE: u32 = 0;
    pub const NOT_APPROVED: u32 = 1;
    pub const REMOVED: u32 = 2;
    /// Nobody lets a Mac join there at the moment.
    pub const NOT_JOINING: u32 = 3;
    /// The same Mac has connected again.
    pub const REPLACED: u32 = 4;
    pub const VERSIONS: u32 = 5;
    /// Something that was not agreed.
    pub const WRONG: u32 = 6;
    /// The user said no.
    pub const REFUSED: u32 = 7;
    /// The joined Mac goes back to normal, and need not be on the list any more.
    pub const LEFT: u32 = 8;
    /// It could not be saved there.
    pub const NOT_SAVED: u32 = 9;
}

pub fn code(n: u32) -> VarInt {
    VarInt::from_u32(n)
}

/// Which versions of the agreement between Macs a Millryte can follow: `link` is the newest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Speaks {
    // Missing is 0, and 0 fits nobody.
    #[serde(default)]
    pub link: u32,
    #[serde(default)]
    pub oldest: u32,
}

pub const SPEAKS: Speaks = Speaks { link: 1, oldest: 1 };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Both use this one.
    Fits(u32),
    UpdateThis,
    UpdateOther,
    /// What the other one said makes no sense, so nobody knows which one is too old.
    Unknown,
}

/// The one rule, for joining and for the link, on both Macs.
pub fn fits(mine: Speaks, theirs: Speaks) -> Fit {
    if theirs.oldest == 0 || theirs.oldest > theirs.link {
        Fit::Unknown
    } else if mine.link < theirs.oldest {
        Fit::UpdateThis
    } else if theirs.link < mine.oldest {
        Fit::UpdateOther
    } else {
        Fit::Fits(mine.link.min(theirs.link))
    }
}

/// The first line on an approved connection, in both directions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    #[serde(flatten)]
    pub speaks: Speaks,
    pub millryte: String,
    /// For messages to people, and never for a decision.
    #[serde(default)]
    pub tools: BTreeMap<String, String>,
    /// Only from the Mac with the records: its name on the network now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Line {
    Hello(Hello),
    /// Joining, 1: from the Mac that joins. The commitment is in number.rs.
    Join {
        #[serde(flatten)]
        speaks: Speaks,
        millryte: String,
        name: String,
        commitment: String,
    },
    /// 2: the answer.
    Meet {
        #[serde(flatten)]
        speaks: Speaks,
        millryte: String,
        name: String,
        value: String,
    },
    /// 3: what was committed to. Both now know the number.
    Value(String),
    /// 4: the user of the joining Mac says that the numbers are the same.
    Same,
    /// 5: the user of the Mac with the records has approved it, and that is saved.
    Approved,
}

/// Before joining there is no key to dial. The Mac with the records gives it to anybody who connects by TCP while it lets a Mac join.
/// Nothing vouches for it, and nothing has to: another key leads to another number.
#[derive(Debug, Serialize, Deserialize)]
pub struct Greeting {
    pub millryte: String,
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// Exactly 64 lowercase digits: whoever compares ids compares text.
pub fn unhex(s: &str) -> Option<[u8; 32]> {
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let mut to = [0; 32];
    if s.len() != 64 {
        return None;
    }
    for (t, two) in to.iter_mut().zip(s.as_bytes().chunks(2)) {
        *t = digit(two[0])? << 4 | digit(two[1])?;
    }
    Some(to)
}

/// A name from another Mac, fit for the menu: no control characters, nothing that turns the text around, and not too long.
pub fn clean(name: &str) -> String {
    let good = |c: &char| c.is_alphanumeric() || " -_.,'\u{2019}()&+".contains(*c);
    let name: String = name.chars().filter(good).take(40).collect();
    let words: Vec<_> = name.split_whitespace().collect();
    if words.is_empty() {
        "A Mac without a name".into()
    } else {
        words.join(" ")
    }
}

/// A name for beside the number, while nobody has compared that yet. Somebody in the middle knows the number of one screen before they
/// say what they are called to the other one. So it has letters and spaces only, and is short: no number, and no sentence around ours.
pub fn letters(name: &str) -> String {
    let letters = name.chars().map(|c| {
        if c.is_alphabetic() && !c.is_numeric() {
            c
        } else {
            ' '
        }
    });
    let words = letters.collect::<String>();
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = words.chars().take(24).collect();
    if short.is_empty() {
        "Another Mac".into()
    } else {
        short.trim_end().into()
    }
}

/// The connection has ended, or what came was not a line as agreed. Why is in the connection.
#[derive(Debug)]
pub struct Cut;

pub struct Lines {
    from: RecvStream,
    have: Vec<u8>,
    longest: usize,
}

impl Lines {
    pub fn new(from: RecvStream, longest: usize) -> Lines {
        Lines {
            from,
            have: vec![],
            longest,
        }
    }

    /// The next line. May be given up and called again: what has come is kept.
    pub async fn next(&mut self) -> Result<Line, Cut> {
        self.read().await
    }

    async fn read<T: DeserializeOwned>(&mut self) -> Result<T, Cut> {
        loop {
            if let Some(end) = self.have.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.have.drain(..=end).collect();
                return serde_json::from_slice(&line).map_err(|_| Cut);
            }
            if self.have.len() >= self.longest {
                return Err(Cut);
            }
            let mut some = [0; 1024];
            match self.from.read(&mut some).await {
                Ok(Some(n)) => self.have.extend_from_slice(&some[..n]),
                _ => return Err(Cut),
            }
        }
    }
}

pub async fn send(to: &mut SendStream, line: &Line) -> Result<(), Cut> {
    let mut text = serde_json::to_vec(line).map_err(|_| Cut)?;
    text.push(b'\n');
    to.write_all(&text).await.map_err(|_| Cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_fit_when_the_ranges_meet_and_otherwise_name_the_mac_to_update() {
        let s = |oldest, link| Speaks { link, oldest };
        for (mine, theirs, is) in [
            (s(1, 1), s(1, 1), Fit::Fits(1)),
            (s(1, 2), s(1, 1), Fit::Fits(1)),
            (s(1, 2), s(2, 3), Fit::Fits(2)),
            (s(1, 1), s(2, 3), Fit::UpdateThis),
            (s(2, 3), s(1, 1), Fit::UpdateOther),
            (s(1, 1), s(3, 2), Fit::Unknown),
            (s(1, 1), s(0, 1), Fit::Unknown),
            (s(1, 1), s(0, 0), Fit::Unknown),
        ] {
            assert_eq!(fits(mine, theirs), is, "{mine:?} {theirs:?}");
        }
    }

    #[test]
    fn the_hello_is_written_as_agreed() {
        let h = Line::Hello(Hello {
            speaks: SPEAKS,
            millryte: "0.18.0".into(),
            tools: [("floor".to_owned(), "0.7.0".to_owned())].into(),
            host: None,
        });
        let text =
            r#"{"hello":{"link":1,"oldest":1,"millryte":"0.18.0","tools":{"floor":"0.7.0"}}}"#;
        assert_eq!(serde_json::to_string(&h).unwrap(), text);
        let old = r#"{"hello":{"millryte":"9","later":true}}"#;
        let Line::Hello(h) = serde_json::from_str(old).unwrap() else {
            panic!()
        };
        assert_eq!(fits(SPEAKS, h.speaks), Fit::Unknown);
    }

    #[test]
    fn a_name_from_another_mac_cannot_disturb_the_menu() {
        assert_eq!(
            clean("Anna\u{2019}s MacBook Pro"),
            "Anna\u{2019}s MacBook Pro"
        );
        assert_eq!(clean("a\nb\u{202e}c\u{0}  d\t"), "abc d");
        assert_eq!(clean(" \n"), "A Mac without a name");
        assert_eq!(clean(&"x".repeat(500)).len(), 40);
    }

    #[test]
    fn an_id_has_one_way_to_be_written() {
        let id = [0xab; 32];
        assert_eq!(unhex(&hex(&id)), Some(id));
        assert_eq!(unhex(&hex(&id).to_uppercase()), None);
        assert_eq!(unhex(&hex(&id)[1..]), None);
        assert_eq!(unhex(&"\u{e4}".repeat(32)), None);
    }
}
