//! The fixed lists of part 7: which commands, arguments and agent tools may come from another Mac.
//!
//! **One line that cannot be read, and there is no list.** A reader that skipped it could take a mark such as "a file" for nothing, and
//! let the argument through as text.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

const COMMANDS: &str = include_str!("../../resources/mac-commands.txt");
const AGENT_TOOLS: &str = include_str!("../../resources/agent-tools.txt");

/// The arguments of agent tools that are a list of plain values, or, with `[]` at the end, one such list for each item.
///
/// `agent-tools.txt` has only their name, as if they took one value. For one that is missing here, a list is refused. The test with the real
/// tools compares it with what they say themselves.
const LISTS: [&str; 23] = [
    "drafting_read items",
    "drafting_add decisions[].req",
    "drafting_add points[].req",
    "drafting_add sheets[].req",
    "drafting_change changes[].req",
    "drafting_say touches",
    "floor_join follow",
    "floor_change affects",
    "rulebook_propose evidence",
    "rulebook_propose stages",
    "rulebook_reword stages",
    "review_brief brief.blind_pass.questions",
    "review_brief brief.parts[].fixes",
    "review_brief brief.problems[].detail_after",
    "review_brief brief.problems[].detail_before",
    "review_brief brief.support_table.columns",
    "review_brief brief.support_table.rows",
    "review_brief brief.support_table.rows[]",
    "review_findings add[].evidence_ids",
    "review_findings add[].fix_references",
    "review_findings change[].evidence_ids",
    "review_message answer.activity",
    "review_message answer.cites",
];

/// What marks messages as read, and whether it asks for an inbox: part 8. Commands and agent tools.
pub const READS: [(&str, &str, bool); 6] = [
    ("floor", "inbox", true),
    ("floor", "read", false),
    ("floor", "floor_inbox", true),
    ("floor", "floor_read", false),
    ("drafting-desk", "inbox", true),
    ("drafting-desk", "drafting_inbox", true),
];

/// Each tool, how the names of its agent tools begin, and whether all its commands take `--json`.
const TOOLS: [(&str, &str, bool); 4] = [
    ("drafting-desk", "drafting_", false),
    ("review-desk", "review_", true),
    ("floor", "floor_", true),
    ("rulebook", "rulebook_", true),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Read,
    Write,
    /// On the joined Mac itself. It is never sent.
    Here,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Takes {
    Nothing,
    Text,
    /// A file to send.
    File {
        /// Or `-`, for standard input.
        stdin: bool,
        /// The command is allowed only with it.
        needed: bool,
    },
    /// A folder to send files from: which ones.
    Folder(String),
    /// A folder to write to: which one may come out.
    Out(String),
}

impl Takes {
    /// Whether it reads or writes the same files as this one.
    pub fn opens_the_same(&self, other: &Takes) -> bool {
        match (self, other) {
            (Takes::File { stdin: a, .. }, Takes::File { stdin: b, .. }) => a == b,
            _ => self == other,
        }
    }
}

/// A command that may be run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub how: How,
    pub tool: &'static str,
    pub words: String,
    /// How many values without a name it needs, and how many it takes.
    pub values: (usize, usize),
    pub options: BTreeMap<String, Takes>,
    /// With this argument it waits.
    pub waits: Option<String>,
}

/// A change on a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub sign_off: bool,
    pub tool: &'static str,
    pub method: String,
    pub path: String,
    /// `sign-off` if the body has this field and it is not `false`.
    pub unless: Option<String>,
}

/// What an argument of an agent tool may have as its value.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Holds {
    Any,
    /// One of these.
    Of(Vec<String>),
    /// The path of a file that is read. From another Mac the file itself is sent.
    Read,
    /// The path of a folder that is read. None is sent for an agent tool: its own Mac looks at it.
    Folder,
    /// The path of a folder to write to, and which one may come out. Without it the tool may take the folder that the agent works in.
    Written(String),
}

/// In the place of a folder to write to. **Only a program that writes there itself what comes back may say this**, and it does so for the user's
/// path, which stays on its Mac.
pub fn out() -> Value {
    json!({ "out": true })
}

/// Each argument of an agent tool.
type Arguments = BTreeMap<String, Holds>;

#[derive(Debug)]
pub struct Lists {
    pub commands: Vec<Command>,
    pub pages: Vec<Page>,
    agent_tools: BTreeMap<String, Arguments>,
}

impl Lists {
    /// Those that this app was built with.
    pub fn built_in() -> &'static Lists {
        static LISTS: OnceLock<Lists> = OnceLock::new();
        LISTS.get_or_init(|| Lists::read(COMMANDS, AGENT_TOOLS).expect("a test reads them"))
    }

    pub fn read(commands: &str, agent_tools: &str) -> Result<Lists, String> {
        let mut all = Lists {
            commands: vec![],
            pages: vec![],
            agent_tools: BTreeMap::new(),
        };
        for (line, parts) in lines(commands) {
            all.add(&parts)
                .map_err(|why| format!("line {line} of the commands: {why}"))?;
        }
        for (line, parts) in lines(agent_tools) {
            let name = parts[0];
            let known = TOOLS.iter().any(|(_, begins, _)| name.starts_with(begins));
            let mut arguments = Arguments::new();
            let mut twice = false;
            for part in &parts[1..] {
                let (path, value) = part
                    .split_once('=')
                    .map_or((*part, Some(Holds::Any)), |(p, v)| (p, value(v)));
                let value = value
                    .ok_or_else(|| format!("line {line} of the agent tools: {part} is no value"))?;
                twice |= arguments.insert(path.into(), value).is_some();
            }
            if !known || twice || all.agent_tools.insert(name.into(), arguments).is_some() {
                return Err(format!(
                    "line {line} of the agent tools: no tool's, or something twice"
                ));
            }
        }
        Ok(all)
    }

    fn add(&mut self, parts: &[&str]) -> Result<(), String> {
        let [first, tool, rest @ ..] = parts else {
            return Err("too short".into());
        };
        let tool = tool_named(tool).ok_or("no such tool")?;
        let how = match *first {
            "read" => How::Read,
            "write" => How::Write,
            "here" => How::Here,
            "free" | "sign-off" => {
                let page = page(*first == "sign-off", tool, rest)?;
                let same =
                    |p: &Page| (p.tool, &p.method, &p.path) == (tool, &page.method, &page.path);
                if self.pages.iter().any(same) {
                    return Err("it is there twice".into());
                }
                self.pages.push(page);
                return Ok(());
            }
            other => return Err(format!("it begins with {other}")),
        };
        let command = command(how, tool, rest)?;
        if self.command(tool, &command.words).is_some() {
            return Err("it is there twice".into());
        }
        self.commands.push(command);
        Ok(())
    }

    pub fn command(&self, tool: &str, words: &str) -> Option<&Command> {
        self.commands
            .iter()
            .find(|c| c.tool == tool && c.words == words)
    }

    /// The change that a request would make. **A `{…}` stands for exactly one part of the path**, as it was sent and not decoded. `path` is
    /// without what stands after its `?`.
    pub fn page(&self, tool: &str, method: &str, path: &str) -> Option<&Page> {
        let mut of = self
            .pages
            .iter()
            .filter(|p| p.tool == tool && p.method == method);
        of.find(|p| {
            let (mut listed, mut asked) = (p.path.split('/'), path.split('/'));
            loop {
                match (listed.next(), asked.next()) {
                    (None, None) => return true,
                    (Some(l), Some(a)) if l == a || (l.starts_with('{') && !a.is_empty()) => {}
                    _ => return false,
                }
            }
        })
    }

    /// The names of the agent tools that belong to one of the four.
    pub fn agent_tools_of(&self, tool: &str) -> Vec<&str> {
        let begins = TOOLS.iter().find(|t| t.0 == tool).map(|t| t.1);
        let of = |n: &&str| begins.is_some_and(|b| n.starts_with(b));
        self.agent_tools
            .keys()
            .map(String::as_str)
            .filter(of)
            .collect()
    }

    /// The text of the commands and that of the changes on pages, for the other Mac.
    pub fn texts() -> (String, String) {
        let (mut commands, mut pages) = (String::new(), String::new());
        for (_, parts) in lines(COMMANDS) {
            let to = match parts[0] {
                "free" | "sign-off" => &mut pages,
                _ => &mut commands,
            };
            to.push_str(&parts.join(" "));
            to.push('\n');
        }
        (commands, pages)
    }

    /// Whether an agent tool may be called with this. An error is the argument that is not on the list. What stands for a file is not looked
    /// at here, only that it is no path.
    pub fn agent_tool(&self, tool: &str, name: &str, with: &Value) -> Result<(), Unlisted> {
        let begins = TOOLS.iter().find(|t| t.0 == tool).map(|t| t.1);
        let listed = self
            .agent_tools
            .get(name)
            .filter(|_| begins.is_some_and(|b| name.starts_with(b)))
            .ok_or(Unlisted::Tool)?;
        inside(name, listed, "", with)?;
        let written = listed
            .iter()
            .filter(|(_, v)| matches!(v, Holds::Written(_)));
        for (at, _) in written {
            if with[at.as_str()].is_null() {
                return Err(Unlisted::Folder);
            }
        }
        Ok(())
    }

    /// The argument of an agent tool that is a folder to write to: its name, and which folder may come out.
    pub fn out_of(&self, name: &str) -> Option<(&str, &str)> {
        let mut all = self.agent_tools.get(name)?.iter();
        all.find_map(|(at, v)| match v {
            Holds::Written(which) => Some((at.as_str(), which.as_str())),
            _ => None,
        })
    }

    /// Whether this call of an agent tool is for the Mac that the agent works on: it names a folder to look at, and needs no store.
    pub fn is_here(&self, name: &str, with: &Value) -> bool {
        let all = self.agent_tools.get(name).into_iter().flatten();
        let mut folders = all.filter(|(_, v)| **v == Holds::Folder);
        folders.any(|(at, _)| !with[at.as_str()].is_null())
    }

    /// Whether this command or agent tool writes a folder.
    pub fn exports(&self, tool: &str, name: &str) -> bool {
        let writes = |c: &Command| c.options.values().any(|t| matches!(t, Takes::Out(_)));
        self.command(tool, name).is_some_and(writes) || self.out_of(name).is_some()
    }

    /// The arguments of an agent tool that are a file to read, in their order. **Both Macs find them by this**, so that what one sends is
    /// what the other one puts in its place.
    pub fn files_of<'a>(&self, name: &str, with: &'a mut Value) -> Vec<&'a mut Value> {
        let mut all = vec![];
        if let Some(listed) = self.agent_tools.get(name) {
            files_in(listed, "", with, &mut all);
        }
        all
    }
}

/// `None` if it cannot be read. A mark for a file that was taken for a word would let a path through.
fn value(s: &str) -> Option<Holds> {
    if let Some(which) = s.strip_prefix('>') {
        return which.ends_with("/*").then(|| Holds::Written(which.into()));
    }
    if s == "<" {
        return Some(Holds::Read);
    }
    if s.starts_with('<') {
        return Some(Holds::Folder);
    }
    let is_value = |v: &str| {
        !v.is_empty()
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    let all: Vec<&str> = s.split('|').collect();
    all.iter()
        .all(|v| is_value(v))
        .then(|| Holds::Of(all.iter().map(|v| v.to_string()).collect()))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Unlisted {
    Tool,
    Argument(String),
    /// It writes a folder, and here is a path in the place of what a program says that can take one, or nothing.
    Folder,
    /// It looks at a folder, which is on the Mac of the agent.
    Here,
    /// It is a file that is read, and here is its path in place of the file.
    Path,
}

/// What an argument has to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Object,
    List,
    /// A text, a number, or yes or no.
    Plain,
}

fn shape(name: &str, listed: &Arguments, at: &str) -> Shape {
    let goes_on = |with: &str| {
        listed.keys().any(|k| {
            k.strip_prefix(at)
                .is_some_and(|rest| rest.starts_with(with))
        })
    };
    if at.is_empty() || goes_on(".") {
        Shape::Object
    } else if goes_on("[]") || LISTS.iter().any(|l| l.split_once(' ') == Some((name, at))) {
        Shape::List
    } else {
        Shape::Plain
    }
}

/// Every name at every depth has to be there, with a value of its shape, and one that is one of a few has to be one of them. A tool could
/// otherwise read a list in an object's place by position, and take what no name was looked at for.
fn inside(name: &str, listed: &Arguments, at: &str, v: &Value) -> Result<(), Unlisted> {
    let shape = shape(name, listed, at);
    match (v, shape) {
        // As if it was left out.
        (Value::Null, _) => Ok(()),
        (Value::String(_), _) if listed.get(at) == Some(&Holds::Read) => Err(Unlisted::Path),
        _ if listed.get(at) == Some(&Holds::Read) => Ok(()),
        _ if listed.get(at) == Some(&Holds::Folder) => Err(Unlisted::Here),
        (v, _) if matches!(listed.get(at), Some(Holds::Written(_))) => match v {
            Value::String(_) => Err(Unlisted::Folder),
            v if *v == out() => Ok(()),
            _ => Err(Unlisted::Argument(at.into())),
        },
        (Value::Object(fields), Shape::Object) => fields.iter().try_for_each(|(field, v)| {
            let path = below(at, field);
            if !is_field(field) || !listed.contains_key(&path) {
                return Err(Unlisted::Argument(path));
            }
            inside(name, listed, &path, v)
        }),
        (Value::Array(items), Shape::List) => {
            let each = format!("{at}[]");
            items
                .iter()
                .try_for_each(|v| inside(name, listed, &each, v))
        }
        (Value::String(_) | Value::Number(_) | Value::Bool(_), Shape::Plain) => {
            match listed.get(at) {
                Some(Holds::Of(only))
                    if !v.as_str().is_some_and(|v| only.iter().any(|o| o == v)) =>
                {
                    Err(Unlisted::Argument(at.into()))
                }
                _ => Ok(()),
            }
        }
        _ => Err(Unlisted::Argument(at.into())),
    }
}

/// A name such as "brief.headline" would look like a listed argument inside another one.
fn is_field(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn below(at: &str, field: &str) -> String {
    if at.is_empty() {
        field.into()
    } else {
        format!("{at}.{field}")
    }
}

/// See [`Lists::files_of`].
fn files_in<'a>(listed: &Arguments, at: &str, v: &'a mut Value, all: &mut Vec<&'a mut Value>) {
    match v {
        Value::Null => {}
        v if listed.get(at) == Some(&Holds::Read) => all.push(v),
        Value::Object(fields) => {
            for (field, v) in fields.iter_mut().filter(|(f, _)| is_field(f)) {
                files_in(listed, &below(at, field), v, all);
            }
        }
        Value::Array(items) => {
            let each = format!("{at}[]");
            for v in items {
                files_in(listed, &each, v, all);
            }
        }
        _ => {}
    }
}

/// Without notes and empty ones, each with its number.
fn lines(text: &str) -> impl Iterator<Item = (usize, Vec<&str>)> {
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.starts_with('#'))
        .map(|(i, l)| (i + 1, l.split_whitespace().collect::<Vec<_>>()))
        .filter(|(_, parts)| !parts.is_empty())
}

pub fn tool_named(name: &str) -> Option<&'static str> {
    TOOLS.iter().find(|t| t.0 == name).map(|t| t.0)
}

/// `floor serve`, or `review` of `review-desk review open`.
fn is_word(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
}

fn is_option(s: &str) -> bool {
    s.strip_prefix("--").is_some_and(is_word)
}

fn command(how: How, tool: &'static str, parts: &[&str]) -> Result<Command, String> {
    let n = parts.iter().take_while(|p| is_word(p)).count();
    let mut c = Command {
        how,
        tool,
        words: parts[..n].join(" "),
        values: (0, 0),
        options: BTreeMap::new(),
        waits: None,
    };
    if n == 0 {
        return Err("no command".into());
    }
    let is_name = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_uppercase());
    let between = |s: &str, a, b| {
        let name = s.strip_prefix(a).and_then(|s| s.strip_suffix(b));
        name.is_some_and(is_name)
    };
    for part in &parts[n..] {
        if between(part, '<', '>') {
            if c.values.0 != c.values.1 {
                return Err(format!("{part} after one that is not needed"));
            }
            c.values = (c.values.0 + 1, c.values.1 + 1);
        } else if between(part, '[', ']') {
            c.values.1 += 1;
        } else if let Some(option) = part.strip_prefix("waits:") {
            if c.waits.replace(option.into()).is_some() {
                return Err("two times waits:".into());
            }
        } else {
            let (name, mark) = match part.split_once('=') {
                Some((name, mark)) => (name, Some(mark)),
                None => (*part, None),
            };
            let takes = mark
                .map_or(Some(Takes::Nothing), marked)
                .filter(|_| is_option(name))
                .ok_or(format!("{part} means nothing"))?;
            if c.options.insert(name.into(), takes).is_some() {
                return Err(format!("{name} is there twice"));
            }
        }
    }
    if let Some(w) = c.waits.as_ref().filter(|w| !c.options.contains_key(*w)) {
        return Err(format!("it waits with {w}, which it does not take"));
    }
    if TOOLS.iter().any(|t| t.0 == tool && t.2) {
        c.options.insert("--json".into(), Takes::Nothing);
    }
    Ok(c)
}

/// What stands after the `=` of an argument.
fn marked(mark: &str) -> Option<Takes> {
    let file = |stdin, needed| Some(Takes::File { stdin, needed });
    match mark {
        "" => Some(Takes::Text),
        "<" => file(false, false),
        "<-" => file(true, false),
        "<!" => file(false, true),
        _ => match (mark.strip_prefix('<'), mark.strip_prefix('>')) {
            (Some(which), _) if which.starts_with(['*', '@']) => Some(Takes::Folder(which.into())),
            (_, Some(which)) if which.ends_with("/*") => Some(Takes::Out(which.into())),
            _ => None,
        },
    }
}

fn page(sign_off: bool, tool: &'static str, parts: &[&str]) -> Result<Page, String> {
    let (method, path, unless) = match parts {
        [method, path] => (method, path, None),
        [method, path, last] => {
            let field = last.strip_prefix("unless:").filter(|_| !sign_off);
            (
                method,
                path,
                Some(field.ok_or("the end means nothing")?.into()),
            )
        }
        _ => return Err("not a method and a path".into()),
    };
    if !["POST", "PUT", "PATCH", "DELETE"].contains(method) || !path.starts_with('/') {
        return Err("not a method and a path".into());
    }
    Ok(Page {
        sign_off,
        tool,
        method: (*method).into(),
        path: (*path).into(),
        unless,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use std::process::{Output, Stdio};

    #[test]
    fn the_lists_of_this_app_can_be_read() {
        let l = Lists::built_in();
        assert_eq!(l.commands.len(), 129);
        assert_eq!(l.pages.len(), 49);
        assert_eq!(l.agent_tools.len(), 46);
        let refresh = l.command("drafting-desk", "linear refresh").unwrap();
        let needed = Takes::File {
            stdin: false,
            needed: true,
        };
        assert_eq!(refresh.options["--file"], needed);
        let export = l.command("drafting-desk", "export").unwrap();
        assert_eq!(export.options["--repo"], Takes::Out("docs/desk/*".into()));
        assert!(!export.options.contains_key("--json"));
        let inbox = l.command("floor", "inbox").unwrap();
        assert_eq!(inbox.waits.as_deref(), Some("--wait"));
        assert!(inbox.options.contains_key("--json"));
        assert_eq!(l.command("drafting-desk", "say").unwrap().values, (0, 1));
        let stands = l.pages.iter().filter(|p| p.unless.is_some());
        assert_eq!(stands.count(), 1);
    }

    /// As a command that writes, an agent would be told to look before it repeats a search. And `--rule` alone is enough for Review Desk.
    #[test]
    fn a_search_over_findings_only_reads_and_needs_no_words() {
        let l = Lists::built_in();
        let search = l.command("review-desk", "finding search").unwrap();
        assert_eq!((search.how, search.values), (How::Read, (0, 1)));
        let all = json!({ "words": "a", "repo": "shop/api", "rule": "R7", "from": 1 });
        assert_eq!(l.agent_tool("review-desk", "review_search", &all), Ok(()));
    }

    #[test]
    fn a_change_is_found_by_the_exact_parts_of_its_path() {
        let l = Lists::built_in();
        let found = |tool, method, path| l.page(tool, method, path).map(|p| p.path.as_str());
        let one = "/api/v1/reviews/{id}";
        assert_eq!(
            found("review-desk", "DELETE", "/api/v1/reviews/7"),
            Some(one)
        );
        assert_eq!(found("floor", "POST", "/close"), Some("/close"));
        for (tool, method, path) in [
            ("review-desk", "DELETE", "/api/v1/reviews/"),
            ("review-desk", "DELETE", "/api/v1/reviews"),
            ("review-desk", "DELETE", "/api/v1/reviews/7/"),
            ("review-desk", "DELETE", "/api/v1/reviews/7/draft"),
            ("review-desk", "POST", "/api/v1/reviews/7"),
            ("floor", "DELETE", "/api/v1/reviews/7"),
            ("floor", "POST", "/Close"),
            ("floor", "POST", "/clos%65"),
            ("floor", "POST", "close"),
            ("floor", "POST", ""),
        ] {
            assert_eq!(found(tool, method, path), None, "{tool} {method} {path}");
        }
    }

    /// Otherwise the first one would decide whether it is a sign-off, and the tool could take the other.
    #[test]
    fn no_change_is_on_two_lines() {
        let pages = &Lists::built_in().pages;
        for (i, a) in pages.iter().enumerate() {
            for b in &pages[i + 1..] {
                let (of_a, of_b) = (a.path.split('/'), b.path.split('/'));
                let same =
                    |(a, b): (&str, &str)| a == b || a.starts_with('{') || b.starts_with('{');
                let both = (a.tool, &a.method) == (b.tool, &b.method)
                    && of_a.clone().count() == of_b.clone().count()
                    && of_a.zip(of_b).all(same);
                assert!(!both, "{} {} and {}", a.tool, a.path, b.path);
            }
        }
    }

    /// **What a mark says is lost without a sound when the mark is.** An argument for a file would be text, and the tool would open that path
    /// on this Mac. So each mark is here a second time, and a change of one needs both.
    #[test]
    fn no_mark_is_lost_and_none_is_new() {
        let same = |have: Vec<String>, want: &str| {
            let want: Vec<&str> = want
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            assert_eq!(have, want);
        };
        let lines = || lines(COMMANDS).map(|(_, parts)| parts);
        let of = |wanted: fn(&str) -> bool| {
            let of_line = |parts: Vec<&str>| {
                let words = parts[2..].iter().take_while(|p| is_word(p));
                let words: Vec<&str> = [parts[1]].into_iter().chain(words.copied()).collect();
                let marks = parts[2..].iter().filter(|p| wanted(p));
                marks
                    .map(|m| format!("{} {m}", words.join(" ")))
                    .collect::<Vec<_>>()
            };
            lines().flat_map(of_line).collect::<Vec<_>>()
        };
        same(
            of(|p| p.split_once('=').is_some_and(|(_, mark)| !mark.is_empty())),
            "
            review-desk brief put --file=<-
            review-desk draft put --file=<-
            review-desk draft put --sections=<-
            review-desk draft put --lint=<-
            review-desk evidence put --file=<-
            review-desk evidence put --dir=<@--file:evidence[].file,evidence[].thumb
            review-desk finding add --file=<-
            review-desk provenance sources --file=<-
            review-desk provenance criteria --file=<-
            review-desk provenance changes --file=<-
            review-desk provenance lint --file=<-
            review-desk post --go-ahead-file=<-
            review-desk message reply --answer=<-
            drafting-desk session new --source-file=<-
            drafting-desk sheet add --body-file=<-
            drafting-desk sheet add --mermaid-file=<-
            drafting-desk sheet revise --body-file=<-
            drafting-desk sheet revise --mermaid-file=<-
            drafting-desk point add --options-file=<-
            drafting-desk figure add --png=<
            drafting-desk project export --repo=>docs/solution/*
            drafting-desk linear import --dir=<*/linear-links.jsonl
            drafting-desk linear import --file=<-
            drafting-desk linear refresh --file=<!
            drafting-desk import --file=<-
            drafting-desk say --body-file=<-
            drafting-desk export --repo=>docs/desk/*",
        );
        same(
            of(|p| p.starts_with("waits:")),
            "
            floor inbox waits:--wait
            floor report waits:--in
            drafting-desk inbox waits:--wait",
        );
        let free = lines().filter(|l| l[0] == "free").map(|l| l[1..].join(" "));
        same(
            free.collect(),
            "
            drafting-desk POST /use
            drafting-desk POST /api/auth
            drafting-desk POST /api/projects/{slug}/questions
            drafting-desk POST /api/sessions/{slug}/messages unless:stands
            review-desk POST /use
            review-desk POST /api/v1/developer/sign-in
            review-desk POST /api/v1/reviews
            review-desk POST /api/v1/reviews/{id}/messages
            review-desk POST /api/v1/reviews/{id}/fresh-session
            floor POST /sign-in
            floor POST /use
            floor POST /close
            floor POST /reopen
            rulebook POST /use",
        );
        // And the reader makes of them what they say.
        let l = Lists::built_in();
        let special = |c: &Command| {
            let marked = |t: &&Takes| !matches!(t, Takes::Nothing | Takes::Text);
            c.options.values().filter(marked).count()
        };
        assert_eq!(l.commands.iter().map(special).sum::<usize>(), 27);
        assert_eq!(l.commands.iter().filter(|c| c.waits.is_some()).count(), 3);
        assert_eq!(l.pages.iter().filter(|p| !p.sign_off).count(), 14);
    }

    /// What a command hears about the right can be some milliseconds old when its tool begins. So none may sign off by it: only a change on
    /// a page is looked at in one step with its start. `review-desk post` and `review_post` act on it, and it gives them no approval: without
    /// the right, they post only what the user has approved.
    #[test]
    fn no_command_and_no_agent_tool_signs_off() {
        assert!(Lists::read("sign-off review-desk post", "").is_err());
        assert!(Lists::read("", "sign-off floor_say").is_err());
        // What the lists of the pages say with that word.
        // Not `reopen`: any agent may do that to a thread of the Floor.
        const DECIDE: [&str; 12] = [
            "approve", "choose", "confirm", "decide", "defer", "dismiss", "promote", "release",
            "restore", "retire", "setup", "unlock",
        ];
        // This one gives back only what the same Mac took: Review Desk refuses it for a review that another Mac has. The user's own release
        // is a change on a page, and needs the right.
        const GIVES_BACK: (&str, &str) = ("review-desk", "review release");
        let l = Lists::built_in();
        assert!(l.command(GIVES_BACK.0, GIVES_BACK.1).is_some());
        let commands = l
            .commands
            .iter()
            .filter(|c| (c.tool, c.words.as_str()) != GIVES_BACK)
            .flat_map(|c| c.words.split(' '));
        let tools = l.agent_tools.keys().flat_map(|n| n.split('_'));
        for word in commands.chain(tools) {
            assert!(!DECIDE.contains(&word), "{word}: does it need the right?");
        }
    }

    /// `serve`, a store by its path, and what only the user does.
    #[test]
    fn what_was_left_off_is_not_there() {
        let l = Lists::built_in();
        for (tool, words) in [
            ("drafting-desk", "serve"),
            ("review-desk", "serve"),
            ("floor", "serve"),
            ("rulebook", "serve"),
            ("floor", "mcp"),
            ("rulebook", "mcp"),
            ("review-desk", "mcp"),
            ("review-desk", "db path"),
            ("review-desk", "db version"),
        ] {
            assert_eq!(l.command(tool, words), None, "{tool} {words}");
        }
        for c in &l.commands {
            for never in ["--db", "--help", "--out", "--workspace"] {
                assert!(!c.options.contains_key(never), "{} {never}", c.words);
            }
        }
        let harvest = l.command("review-desk", "harvest").unwrap();
        assert!(!harvest.options.contains_key("--from"));
    }

    #[test]
    fn one_line_that_cannot_be_read_and_there_is_no_list() {
        let good = "read floor who --project=\n";
        assert!(Lists::read(good, "").is_ok());
        for bad in [
            "floor who",
            "maybe floor who",
            "read shop who",
            "read floor",
            "read floor --project=",
            "read floor topic <name>",
            "read floor topic [ONE] <TWO>",
            "read floor topic --file=?",
            "read floor topic --file=<x",
            "read floor topic --repo=>docs",
            "read floor topic --File=",
            "read floor topic -f",
            "read floor topic --in= --in=",
            "read floor topic waits:--wait",
            "read floor who",
            "free floor GET /wall",
            "free floor POST wall",
            "free floor POST /a b",
            "sign-off floor POST /a unless:stands",
            "free floor POST /a\nsign-off floor POST /a",
        ] {
            let said = Lists::read(&format!("{good}{bad}\n"), "");
            assert!(said.is_err(), "{bad}");
        }
        for bad in [
            "shop_add",
            "floor_say a a",
            "floor_say\nfloor_say",
            "floor_say a=",
            "floor_say a=b||c",
            "floor_say a=b|<",
            "floor_say a=!<",
            "floor_say a=>",
            "floor_say a=>docs",
        ] {
            assert!(Lists::read(good, bad).is_err(), "{bad}");
        }
    }

    /// By their marks, so a new one is refused too. The marks themselves are held by a test in tests/mcp.rs.
    #[test]
    fn an_agent_tool_names_no_path_and_no_folder_from_another_mac() {
        let listed = "floor_say body shots shots[].png=< dir=<*\nfloor_ask body to=>docs/*";
        let l = Lists::read("", listed).unwrap();
        let ask = |name, with: Value| l.agent_tool("floor", name, &with);
        for path in ["/etc/hosts", ""] {
            let with = json!({ "shots": [{ "png": path }] });
            assert_eq!(ask("floor_say", with), Err(Unlisted::Path), "{path}");
        }
        for folder in [json!("/etc"), json!(["x"]), json!({ "files": [0] })] {
            let with = json!({ "dir": folder });
            assert_eq!(ask("floor_say", with), Err(Unlisted::Here), "{folder}");
        }
        for good in [
            json!({ "body": "x", "dir": null, "shots": [{ "png": null }] }),
            json!({ "shots": [{ "png": { "file": 0 } }] }),
        ] {
            assert_eq!(ask("floor_say", good), Ok(()));
        }
        // It would write into the folder that it is started in.
        for with in [
            json!({ "body": "x" }),
            json!({ "to": null }),
            json!({ "to": "/a" }),
            json!({ "to": "" }),
        ] {
            assert_eq!(ask("floor_ask", with), Err(Unlisted::Folder));
        }
        // Only exactly this is said by a program that can take a folder.
        assert_eq!(ask("floor_ask", json!({ "to": { "out": true } })), Ok(()));
        for with in [
            json!({ "out": false }),
            json!({ "out": 1 }),
            json!({ "out": true, "at": "/a" }),
            json!({ "out": "/a" }),
            json!({}),
            json!([true]),
            json!(true),
        ] {
            let bad = Err(Unlisted::Argument("to".into()));
            assert_eq!(ask("floor_ask", json!({ "to": with })), bad, "{with}");
        }
        assert_eq!(l.out_of("floor_ask"), Some(("to", "docs/*")));
        assert_eq!(l.out_of("floor_say"), None);
        assert!(l.is_here("floor_say", &json!({ "dir": "/a" })));
        assert!(!l.is_here("floor_say", &json!({ "dir": null, "body": "dir" })));
        assert!(!l.is_here("floor_ask", &json!({ "dir": "/a" })));
        assert!(l.exports("floor", "floor_ask") && !l.exports("floor", "floor_say"));
        let own = Lists::built_in();
        assert!(own.exports("drafting-desk", "export"));
        assert!(own.exports("drafting-desk", "project export"));
        assert!(own.exports("drafting-desk", "drafting_export"));
        assert!(!own.exports("drafting-desk", "verify"));
    }

    #[test]
    fn the_files_of_an_agent_tool_are_found_by_their_marks() {
        let listed = "floor_say body one=< shots shots[].png=< dir=<*";
        let l = Lists::read("", listed).unwrap();
        let mut with = json!({ "body": "/b", "one": "/1", "dir": "/d", "shots[].png": "/no", "png": "/no",
            "shots": [{ "png": "/2", "note": "/no" }, { "png": null }, "/no", { "png": "/3" }] });
        let found: Vec<Value> = l
            .files_of("floor_say", &mut with)
            .into_iter()
            .map(|v| v.clone())
            .collect();
        assert_eq!(found, ["/1", "/2", "/3"]);
        assert!(l.files_of("floor_ask", &mut with).is_empty());
    }

    #[test]
    fn an_agent_tool_is_checked_down_to_its_last_argument() {
        let listed =
            "floor_say body answer answer.kind=yes|no parts parts[]=a|b flow flow[][].note";
        let l = Lists::read("", listed).unwrap();
        let ask = |with: Value| l.agent_tool("floor", "floor_say", &with);
        for good in [
            json!({}),
            json!({ "body": "x", "answer": { "kind": "yes" }, "parts": ["a", "b"], "flow": [[{ "note": "x" }]] }),
            json!({ "answer": null, "parts": null }),
        ] {
            assert_eq!(ask(good.clone()), Ok(()), "{good}");
        }
        for (bad, at) in [
            (json!({ "db": "x" }), "db"),
            (json!({ "body": { "x": 1 } }), "body"),
            (json!({ "answer": { "kind": "maybe" } }), "answer.kind"),
            (json!({ "answer": { "kind": 1 } }), "answer.kind"),
            (json!({ "answer.kind": "yes" }), "answer.kind"),
            (json!({ "parts": ["a", "c"] }), "parts[]"),
            (
                json!({ "flow": [[{ "note": "x", "path": "x" }]] }),
                "flow[][].path",
            ),
            // Something else than what belongs there. A tool could read a list by position.
            (json!({ "flow": [{ "note": "x" }] }), "flow[]"),
            (json!({ "flow": [["x"]] }), "flow[][]"),
            (json!({ "answer": ["maybe"] }), "answer"),
            (json!({ "answer": "x" }), "answer"),
            (json!({ "answer": { "kind": ["maybe"] } }), "answer.kind"),
            (json!({ "answer": { "kind": { "yes": 1 } } }), "answer.kind"),
            (json!({ "parts": "c" }), "parts"),
            (json!({ "parts": [["c"]] }), "parts[]"),
            (json!({ "body": ["x"] }), "body"),
        ] {
            assert_eq!(
                ask(bad.clone()),
                Err(Unlisted::Argument(at.into())),
                "{bad}"
            );
        }
        for (tool, name) in [
            ("rulebook", "floor_say"),
            ("floor", "floor_close"),
            ("shop", "floor_say"),
        ] {
            assert_eq!(l.agent_tool(tool, name, &json!({})), Err(Unlisted::Tool));
        }
    }

    #[test]
    fn the_other_mac_reads_the_same_list() {
        let (commands, pages) = Lists::texts();
        let l = Lists::read(&(commands + &pages), AGENT_TOOLS).unwrap();
        let ours = Lists::built_in();
        assert_eq!((&l.commands, &l.pages), (&ours.commands, &ours.pages));
    }

    #[test]
    fn a_list_of_texts_is_one_and_nothing_deeper() {
        let ask = |name, with: Value| Lists::built_in().agent_tool(tool_of(name), name, &with);
        assert_eq!(
            ask("floor_change", json!({ "affects": ["a", "b"] })),
            Ok(())
        );
        for bad in [json!("a"), json!([["a"]]), json!([{ "a": 1 }])] {
            assert!(
                ask("floor_change", json!({ "affects": bad })).is_err(),
                "{bad}"
            );
        }
        let rows = |rows: Value| {
            let brief = json!({ "support_table": { "rows": rows } });
            ask("review_brief", json!({ "brief": brief }))
        };
        assert_eq!(rows(json!([["a", "b"], []])), Ok(()));
        assert!(rows(json!(["a"])).is_err());
        assert!(rows(json!([[["a"]]])).is_err());
        for good in [
            ("drafting_read", json!({ "items": ["R1"] })),
            ("drafting_say", json!({ "touches": ["R1"] })),
            ("drafting_change", json!({ "changes": [{ "req": ["R1"] }] })),
            (
                "drafting_add",
                json!({ "decisions": [{ "req": ["R1"] }], "points": [{ "req": ["R1"] }], "sheets": [{ "req": ["R1"] }] }),
            ),
        ] {
            assert_eq!(ask(good.0, good.1), Ok(()), "{}", good.0);
        }
        for l in LISTS {
            let (name, at) = l.split_once(' ').unwrap();
            let listed = &Lists::built_in().agent_tools[name];
            assert!(listed.contains_key(at.trim_end_matches("[]")), "{l}");
        }
    }

    fn tool_of(name: &str) -> &'static str {
        TOOLS.iter().find(|t| name.starts_with(t.1)).unwrap().0
    }

    /// The folder is from scripts/real-tools.sh. Made-up homes, and no store of the user's.
    fn real(tool: &str, home: &Path, caller: Option<&str>, args: &[&str]) -> Output {
        real_command(tool, home, caller, args).output().unwrap()
    }

    fn real_command(
        tool: &str,
        home: &Path,
        caller: Option<&str>,
        args: &[&str],
    ) -> std::process::Command {
        let from = PathBuf::from(std::env::var_os("MILLRYTE_TEST_REAL").expect("the folder"));
        let mut c = std::process::Command::new(from.join("old").join(tool));
        c.args(args).env_clear().env("HOME", home).current_dir(home);
        c.env("MILLRYTE_SAFE_MODE", "1").env("COLUMNS", "400");
        for t in ["FLOOR", "RULEBOOK", "DRAFTING_DESK", "REVIEW_DESK"] {
            c.env(format!("{t}_DB"), home.join(format!("{t}.db")));
        }
        if let Some(caller) = caller {
            c.env("MILLRYTE_CALLER", caller);
        }
        c.stdin(Stdio::null());
        c
    }

    /// Whether the name of a value says that it is a path: `<PATH>`, `<BODY_FILE>`, but not `<OWNER/REPO>`.
    fn is_path(value: &str) -> bool {
        let name = value.trim_matches(['<', '>', '[', ']', '.']);
        let last = name.rsplit('_').next().unwrap_or(name);
        [
            "PATH", "PATHS", "DIR", "FILE", "FILES", "FOLDER", "PNG", "REPO",
        ]
        .contains(&last)
    }

    /// Every command of a tool, with its arguments written as in the list. One that takes a file has `=<`, whichever mark that is there.
    fn help(tool: &str, home: &Path, words: &str, all: &mut BTreeMap<String, BTreeSet<String>>) {
        let mut args: Vec<&str> = words.split_whitespace().collect();
        args.push("--help");
        let text = String::from_utf8(real(tool, home, None, &args).stdout).unwrap();
        let mut part = "";
        let mut has = BTreeSet::new();
        let mut leaf = true;
        for l in text.lines() {
            if !l.starts_with(' ') && l.ends_with(':') {
                part = l;
                continue;
            }
            let mut of_line = l.split_whitespace();
            // What begins further in goes on with the explanation of the line before.
            let deep = l.len() - l.trim_start().len();
            let Some(first) = of_line.next() else {
                continue;
            };
            match part {
                "Commands:" if deep == 2 => {
                    leaf = false;
                    if first != "help" {
                        help(tool, home, format!("{words} {first}").trim(), all);
                    }
                }
                "Arguments:" if deep == 2 => {
                    has.insert(if first.starts_with('[') { "[]" } else { "<>" }.to_owned() + first);
                }
                "Options:" if deep <= 6 => {
                    let name = if first.starts_with("--") {
                        Some(first)
                    } else {
                        of_line.next()
                    };
                    let value = of_line.next().filter(|v| v.starts_with('<'));
                    if let Some(name) = name.filter(|n| n.starts_with("--")) {
                        let mark = value.map_or("", |v| if is_path(v) { "=<" } else { "=" });
                        has.insert(format!("{name}{mark}"));
                    }
                }
                _ => {}
            }
        }
        if leaf {
            assert!(!text.is_empty(), "{tool} {words}: no help");
            all.insert(words.into(), has);
        }
    }

    #[test]
    #[ignore = "needs the real tools, see docs/app.md"]
    fn real_tools_have_the_commands_on_the_list_and_no_others() {
        let left_off = [
            ("drafting-desk", "serve"),
            ("review-desk", "serve"),
            ("floor", "serve"),
            ("rulebook", "serve"),
            ("floor", "mcp"),
            ("rulebook", "mcp"),
            ("review-desk", "mcp"),
            ("drafting-desk", "mcp"),
            ("review-desk", "db path"),
            ("review-desk", "db version"),
            // It copies files that are on the Mac with the records, beside its store.
            ("review-desk", "evidence gather"),
        ];
        let arguments_left_off = [
            ("review-desk", "harvest", "--from=<"),
            ("drafting-desk", "linear refresh", "--out="),
            ("drafting-desk", "linear refresh", "--workspace="),
        ];
        // Its value is called like a path, and is a name: a text that Drafting Desk keeps and shows.
        let names = [("drafting-desk", "decision add", "--repo")];
        let home = tempfile::tempdir().unwrap();
        let mut wrong = vec![];
        for (tool, ..) in TOOLS {
            let mut has = BTreeMap::new();
            help(tool, home.path(), "", &mut has);
            for (words, mut args) in has.clone() {
                let Some(c) = Lists::built_in().command(tool, &words) else {
                    if !left_off.contains(&(tool, &words)) {
                        wrong.push(format!("{tool} {words}: not on the list"));
                    }
                    continue;
                };
                // `--version` is an option of the program, and on the list only where it takes a value.
                args.retain(|a| !["--help", "--db=", "--version"].contains(&a.as_str()));
                args.retain(|a| !arguments_left_off.contains(&(tool, &words, a)));
                let values = args.iter().filter(|a| !a.starts_with("--"));
                let needed = values.clone().filter(|a| a.starts_with("<>")).count();
                if c.values != (needed, values.count()) {
                    wrong.push(format!("{tool} {words}: values without a name {args:?}"));
                }
                args.retain(|a| a.starts_with("--"));
                let listed = c.options.iter().map(|(name, takes)| {
                    let mark = match takes {
                        Takes::Nothing => "",
                        Takes::Text if names.contains(&(tool, &words, name)) => "=<",
                        Takes::Text => "=",
                        _ => "=<",
                    };
                    format!("{name}{mark}")
                });
                let listed: BTreeSet<String> = listed.collect();
                for a in args.symmetric_difference(&listed) {
                    wrong.push(format!("{tool} {words}: {a} is only in one of the two"));
                }
            }
            for c in Lists::built_in().commands.iter().filter(|c| c.tool == tool) {
                if !has.contains_key(&c.words) {
                    wrong.push(format!("{tool} {}: the tool does not have it", c.words));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// An argument that is an object, a list or a plain value for the tool has to be the same for the check.
    #[test]
    #[ignore = "needs the real tools, see docs/app.md"]
    fn real_tools_say_the_same_of_what_an_argument_is() {
        /// Each argument, and all that it may be.
        fn shapes(s: &Value, root: &Value, at: &str, all: &mut BTreeMap<String, Vec<Shape>>) {
            if let Some(to) = s["$ref"].as_str() {
                let to = root.pointer(to.trim_start_matches('#')).unwrap();
                return shapes(to, root, at, all);
            }
            for s in ["anyOf", "oneOf", "allOf"]
                .iter()
                .flat_map(|k| s[k].as_array())
                .flatten()
            {
                shapes(s, root, at, all);
            }
            let types = match &s["type"] {
                Value::Array(several) => several.clone(),
                one => vec![one.clone()],
            };
            for t in types
                .iter()
                .filter_map(Value::as_str)
                .filter(|t| *t != "null")
            {
                let shape = match t {
                    "object" => Shape::Object,
                    "array" => Shape::List,
                    _ => Shape::Plain,
                };
                let of = all.entry(at.into()).or_default();
                if !of.contains(&shape) {
                    of.push(shape);
                }
            }
            for (name, s) in s["properties"].as_object().into_iter().flatten() {
                let dot = if at.is_empty() { "" } else { "." };
                shapes(s, root, &format!("{at}{dot}{name}"), all);
            }
            if s["items"].is_object() {
                shapes(&s["items"], root, &format!("{at}[]"), all);
            }
        }
        let l = Lists::built_in();
        let (mut wrong, mut seen) = (vec![], 0);
        for (tool, begins, _) in TOOLS {
            if !l.agent_tools.keys().any(|n| n.starts_with(begins)) {
                continue;
            }
            let home = tempfile::tempdir().unwrap();
            let me = json!({ "name": "test", "version": "1" });
            let hello =
                json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": me });
            let ask = [
                json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": hello }),
                json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
                json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            ];
            let input = home.path().join("input");
            std::fs::write(&input, ask.map(|l| format!("{l}\n")).concat()).unwrap();
            let mut c = real_command(tool, home.path(), None, &["mcp"]);
            let said = c
                .stdin(std::fs::File::open(input).unwrap())
                .output()
                .unwrap();
            let said = String::from_utf8(said.stdout).unwrap();
            let mut lines = said
                .lines()
                .map(|l| serde_json::from_str::<Value>(l).unwrap());
            let list = lines.find(|m| m["id"] == 2).expect(tool);
            for t in list["result"]["tools"].as_array().unwrap() {
                let name = t["name"].as_str().unwrap();
                let mut has = BTreeMap::new();
                shapes(&t["inputSchema"], &t["inputSchema"], "", &mut has);
                for (at, has) in has {
                    seen += 1;
                    let ours = shape(name, &l.agent_tools[name], &at);
                    if has != [ours] {
                        wrong.push(format!("{name} {at}: {has:?} there, {ours:?} here"));
                    }
                }
            }
        }
        assert!(seen > 200, "{seen}");
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// An older tool would take the folder of the call for the agent's. So none is given out with this list before it follows part 2.
    #[test]
    #[ignore = "needs the real tools, see docs/app.md"]
    fn real_tools_refuse_a_caller_that_cannot_be_read() {
        let mut wrong = vec![];
        for (tool, args) in [
            ("drafting-desk", ["session", "list"].as_slice()),
            ("review-desk", &["work", "list"]),
            ("floor", &["brief"]),
            ("rulebook", &["list"]),
        ] {
            for caller in ["", "{", r#"{"format":1}"#, r#"{"format":999,"mac":"x"}"#] {
                let home = tempfile::tempdir().unwrap();
                let code = real(tool, home.path(), Some(caller), args).status.code();
                let left = std::fs::read_dir(home.path()).unwrap().count();
                if (code, left) != (Some(78), 0) {
                    wrong.push(format!(
                        "{tool} with {caller:?}: {code:?}, {left} new files"
                    ));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
