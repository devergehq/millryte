//! What a line of a tool's MCP server is, read while it comes in. **It never takes more than a few hundred bytes**, however long or deep the
//! line is: a line can have 64 MB, and 50 calls of each Mac can run at once.
//!
//! It sees to the structure only. What is inside a text or a number is passed on to the agent as the tool wrote it.

use serde_json::Value;

/// So much of one text or word is looked at. The names and the ids that count are shorter.
const TEXT: usize = 256;
/// As deep as serde_json goes, too.
const DEEP: u32 = 127;

/// A line, as far as Millryte needs to know it. One that is no JSON is like one that says nothing.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Reply {
    pub id: Value,
    /// It has a `method`: the server says or asks something by itself.
    pub asks: bool,
    error: bool,
    is_error: bool,
}

impl Reply {
    /// The tool ran, and says that it did not work.
    pub fn failed(&self) -> bool {
        self.error || self.is_error
    }
    pub fn answers(&self, id: &str) -> bool {
        !self.asks && self.id == id
    }
}

/// What may come next, outside of a text or a word.
#[derive(Clone, Copy, PartialEq, Default)]
enum Next {
    #[default]
    Value,
    ValueOrEnd,
    Name,
    NameOrEnd,
    Colon,
    MoreOrEnd,
    /// The value is whole.
    Nothing,
    /// It is no JSON, whatever follows.
    Bad,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Within {
    #[default]
    None,
    Text,
    /// A text, right behind a `\`.
    Escape,
    /// A number, `true`, `false` or `null`.
    Word,
}

/// The fields of the line itself that count.
#[derive(Clone, Copy, PartialEq, Default)]
enum Field {
    #[default]
    Other,
    Id,
    Method,
    Error,
    Result,
}

enum Is<'a> {
    Scalar(&'a Value),
    /// An object or a list.
    More,
}

#[derive(Default)]
pub(super) struct Reader {
    next: Next,
    within: Within,
    /// How many objects and lists are open, and which of them are objects: a bit for each.
    depth: u32,
    objects: u128,
    /// The text or word that is being read, and whether it is longer than this.
    text: Vec<u8>,
    long: bool,
    /// In which field of the line this is, and whether that of `result` is `isError`.
    field: Field,
    flag: bool,
    reply: Reply,
}

impl Reader {
    /// The next part of the line, cut anywhere.
    pub fn take(&mut self, mut some: &[u8]) {
        while let Some((&b, rest)) = some.split_first() {
            if self.within == Within::Text && self.long {
                // Nearly all of a large answer is one long text.
                let end = some.iter().position(|b| matches!(b, b'"' | b'\\'));
                let Some(end) = end else { return };
                if end > 0 {
                    some = &some[end..];
                    continue;
                }
            }
            self.byte(b);
            some = rest;
        }
    }

    /// The line has ended.
    pub fn end(mut self) -> Reply {
        if self.within == Within::Word {
            self.word();
        }
        if self.next == Next::Nothing && self.within == Within::None {
            self.reply
        } else {
            Reply::default()
        }
    }

    fn byte(&mut self, b: u8) {
        match self.within {
            Within::Text | Within::Escape => {
                self.keep(b);
                self.within = match (self.within, b) {
                    (Within::Text, b'\\') => Within::Escape,
                    (Within::Text, b'"') => return self.text(),
                    _ => Within::Text,
                };
                return;
            }
            Within::Word if b.is_ascii_alphanumeric() || b"+-.".contains(&b) => {
                return self.keep(b)
            }
            Within::Word => self.word(),
            Within::None => {}
        }
        if b" \t\r\n".contains(&b) {
            return;
        }
        let (value, name) = (
            matches!(self.next, Next::Value | Next::ValueOrEnd),
            matches!(self.next, Next::Name | Next::NameOrEnd),
        );
        let ends = matches!(
            self.next,
            Next::ValueOrEnd | Next::NameOrEnd | Next::MoreOrEnd
        );
        let object = self.is_object(self.depth);
        match b {
            b'"' if value || name => self.begin(b, Within::Text),
            b'{' | b'[' if value => self.open(b == b'{'),
            b'}' if ends && object => self.close(),
            b']' if ends && !object => self.close(),
            b',' if self.next == Next::MoreOrEnd => {
                self.next = if object { Next::Name } else { Next::Value }
            }
            b':' if self.next == Next::Colon => self.next = Next::Value,
            b'-' | b'0'..=b'9' | b't' | b'f' | b'n' if value => self.begin(b, Within::Word),
            _ => self.next = Next::Bad,
        }
    }

    /// Whether the one that was opened at this depth is an object. The first has the depth 1.
    fn is_object(&self, depth: u32) -> bool {
        depth > 0 && self.objects >> depth & 1 == 1
    }

    fn begin(&mut self, b: u8, what: Within) {
        self.text.clear();
        self.long = false;
        self.within = what;
        self.keep(b);
    }

    fn keep(&mut self, b: u8) {
        if self.text.len() < TEXT {
            self.text.push(b);
        } else {
            self.long = true;
        }
    }

    fn open(&mut self, object: bool) {
        self.found(Is::More);
        if self.depth == DEEP {
            self.next = Next::Bad;
            return;
        }
        self.depth += 1;
        let bit = 1 << self.depth;
        self.objects = if object {
            self.objects | bit
        } else {
            self.objects & !bit
        };
        self.next = if object {
            Next::NameOrEnd
        } else {
            Next::ValueOrEnd
        };
    }

    fn close(&mut self) {
        self.depth -= 1;
        self.behind_a_value();
    }

    fn behind_a_value(&mut self) {
        self.next = if self.depth == 0 {
            Next::Nothing
        } else {
            Next::MoreOrEnd
        };
    }

    /// A text is over: a name or a value.
    fn text(&mut self) {
        self.within = Within::None;
        // An escape in it can stand for a plain letter.
        let read = || serde_json::from_slice(&self.text).unwrap_or_default();
        let text = if self.long { Value::Null } else { read() };
        if matches!(self.next, Next::Name | Next::NameOrEnd) {
            match self.depth {
                1 => {
                    self.field = match text.as_str() {
                        Some("id") => Field::Id,
                        Some("method") => Field::Method,
                        Some("error") => Field::Error,
                        Some("result") => Field::Result,
                        _ => Field::Other,
                    }
                }
                2 => self.flag = text == "isError",
                _ => {}
            }
            self.next = Next::Colon;
            return;
        }
        // One that is too long to be looked at is there all the same.
        let there = if text.is_null() { "".into() } else { text };
        self.found(Is::Scalar(&there));
        self.behind_a_value();
    }

    fn word(&mut self) {
        self.within = Within::None;
        let number = matches!(self.text[0], b'-' | b'0'..=b'9');
        let word = serde_json::from_slice(&self.text).ok();
        match word.or_else(|| (self.long && number).then(|| 0.into())) {
            Some(word) => {
                self.found(Is::Scalar(&word));
                self.behind_a_value();
            }
            None => self.next = Next::Bad,
        }
    }

    /// A value, or the begin of one. Of two fields with the same name the last one counts, as everywhere in Millryte.
    fn found(&mut self, is: Is) {
        let null = matches!(is, Is::Scalar(Value::Null));
        if self.depth == 1 && self.is_object(1) {
            match self.field {
                Field::Id => {
                    self.reply.id = match is {
                        Is::Scalar(v) => v.clone(),
                        Is::More => Value::Null,
                    }
                }
                Field::Method => self.reply.asks = !null,
                Field::Error => self.reply.error = !null,
                Field::Result => self.reply.is_error = false,
                Field::Other => {}
            }
        } else if self.depth == 2
            && self.is_object(1)
            && self.is_object(2)
            && self.field == Field::Result
            && self.flag
        {
            self.reply.is_error = matches!(is, Is::Scalar(Value::Bool(true)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(parts: &[&[u8]]) -> Reply {
        let mut r = Reader::default();
        parts.iter().for_each(|p| r.take(p));
        r.end()
    }

    /// What serde_json makes of the same line.
    fn as_values(line: &[u8]) -> Reply {
        let v: Value = serde_json::from_slice(line).unwrap_or_default();
        let id = v["id"].clone();
        Reply {
            id: if id.is_object() || id.is_array() {
                Value::Null
            } else {
                id
            },
            asks: !v["method"].is_null(),
            error: !v["error"].is_null(),
            is_error: v["result"]["isError"] == true,
        }
    }

    const LINES: &[&str] = &[
        r#"{"jsonrpc":"2.0","id":"7","result":{"content":[{"type":"text","text":"a \"quoted\" \\ Brötchen 🥐 \u00e9\n"}],"isError":true}}"#,
        r#" { "id" : 7 , "result" : { "isError" : false , "x" : [ 1 , -2.5e+3 , null , true , { } , [ ] ] } } "#,
        r#"{"result":{"isError":true},"id":"7"}"#,
        r#"{"id":"7","error":{"code":-1,"message":"no"}}"#,
        r#"{"id":"7","error":null,"result":{}}"#,
        r#"{"id":9,"method":"sampling/createMessage","params":{"id":"7"}}"#,
        r#"{"\u0069d":"\u0037","r\u0065sult":{"is\u0045rror":true}}"#,
        // The same names, deeper, in a list, or as values.
        r#"{"id":"7","result":{"x":{"isError":true,"error":1,"method":"m","id":"8"},"y":[{"isError":true}]}}"#,
        r#"{"id":"7","result":{"isError":{"a":true}}}"#,
        r#"{"id":"7","result":{"isError":[true]}}"#,
        r#"{"id":"7","params":{"isError":true},"result":[{"isError":true}]}"#,
        r#"{"id":"7","result":{"x":"isError","y":true},"z":"error"}"#,
        r#"{"x":{"id":"7","method":"m","error":1,"result":{"isError":true}}}"#,
        r#"[{"id":"7","result":{"isError":true}},"id","7"]"#,
        // The last one counts.
        r#"{"id":"8","id":"7","result":{"isError":true},"result":{}}"#,
        r#"{"id":{"a":1},"result":"text"}"#,
        r#"{"id":[],"method":{}}"#,
        "7",
        "\"id\"",
        "{}",
        "[]",
        "null",
        // No JSON.
        "",
        "id",
        "{",
        r#"{"id":"7""#,
        r#"{"id":"7"]"#,
        r#"{"id" "7"}"#,
        r#"{"id":"7",}"#,
        r#"{"id":"7"}}"#,
        r#"{"id":"7"} {"#,
        r#"{"id":"7","x":nul}"#,
        r#"{"id":"7","x":[1,]}"#,
        r#"{"id":"7","x":[1 2]}"#,
        r#"{,"id":"7"}"#,
        r#"{"id":"7","x":-}"#,
        r#"{7:"id"}"#,
        "7 7",
        r#"{"id":"7","x":}"#,
    ];

    /// Also inside a text, an escape and a letter of several bytes.
    #[test]
    fn a_line_says_the_same_wherever_it_is_cut() {
        for line in LINES {
            let line = line.as_bytes();
            let want = as_values(line);
            assert_eq!(read(&[line]), want, "{}", String::from_utf8_lossy(line));
            for at in 0..=line.len() {
                let (a, b) = line.split_at(at);
                assert_eq!(
                    read(&[a, b]),
                    want,
                    "{at}: {}",
                    String::from_utf8_lossy(line)
                );
            }
            let each: Vec<&[u8]> = line.chunks(1).collect();
            assert_eq!(read(&each), want);
        }
    }

    #[test]
    fn a_line_that_breaks_off_says_nothing() {
        let line = LINES[0].as_bytes();
        for at in 0..line.len() {
            assert_eq!(read(&[&line[..at]]), Reply::default(), "{at}");
        }
        assert!(read(&[line]).answers("7"));
    }

    #[test]
    fn a_long_or_deep_line_takes_no_more_room() {
        let long = "x".repeat(1 << 20);
        let nines = "9".repeat(1 << 20);
        let deep = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        for (line, answers) in [
            (
                json!({ "id": "7", "result": { "text": long } }).to_string(),
                true,
            ),
            (json!({ "id": "7", long.as_str(): 1 }).to_string(), true),
            (json!({ "id": long }).to_string(), false),
            (format!(r#"{{"id":"7","x":{nines}}}"#), true),
            (format!(r#"{{"id":"7","x":{}}}"#, deep(126)), true),
            // Here serde_json gives up, too.
            (format!(r#"{{"id":"7","x":{}}}"#, deep(1 << 20)), false),
            (format!(r#"{{"id":"7","method":"{long}"}}"#), false),
        ] {
            let mut r = Reader::default();
            for part in line.as_bytes().chunks(1000) {
                r.take(part);
                assert!(r.text.capacity() <= TEXT);
            }
            assert_eq!(r.end().answers("7"), answers, "{}", &line[..40]);
        }
    }

    #[test]
    fn a_reply_with_the_same_words_deeper_has_not_failed() {
        let line = json!({ "id": "7", "result": { "a": { "isError": true, "error": 1 }, "b": [{ "isError": true }] } });
        assert!(!read(&[line.to_string().as_bytes()]).failed());
        let line = json!({ "id": "7", "result": { "a": { "isError": false }, "isError": true } });
        assert!(read(&[line.to_string().as_bytes()]).failed());
    }
}
