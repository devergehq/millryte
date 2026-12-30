//! The files that a command or an agent tool names, for the Mac with the records: part 6 of docs/mac-agreement.md.
//!
//! **Only what the fixed list marks is opened**, by this process, with the rights of the agent that started it. All of it is read before
//! anything is sent, and what was read is what is sent. An error is for the agent, and then nothing was done.
//!
//! For an agent tool these are pictures, and `figures.rs` says which.

use super::export::Place;
use super::far::is_number;
use super::figures;
use super::list::{out, Lists, Takes};
use super::words::Sent;
use serde::de::IgnoredAny;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

/// The files of one call: how many bytes together, and how many files.
const BYTES: u64 = 64 << 20;
const MANY: usize = 1000;
/// How many bytes longer an answer may become with the paths of the agent.
const GROWS: usize = 8 << 20;

pub struct Files {
    /// What the line says of each.
    pub list: Vec<Value>,
    pub contents: Vec<Vec<u8>>,
    /// Which of them is standard input.
    pub stdin: Option<usize>,
    pub places: Places,
    /// Where what comes back is written.
    pub export: Option<Place>,
    left: u64,
    there: String,
}

/// What the agent wrote before the name of a file, by the place of its argument, or for an agent tool by its place among the files: `run/` of `run/evidence.json`, and of `--dir run`.
#[derive(Clone, Default)]
pub struct Places(BTreeMap<usize, String>);

type Not = String;

fn nothing(why: String) -> Not {
    format!("{why}. Nothing was done.")
}

/// A path for a message, which is one line.
fn shown(path: &str) -> String {
    path.replace(char::is_control, "?")
}

fn cannot_be_read(path: &str, e: std::io::Error) -> Not {
    nothing(format!("`{}` cannot be read: {e}", shown(path)))
}

impl Files {
    fn none(there: &str) -> Files {
        Files {
            list: vec![],
            contents: vec![],
            stdin: None,
            places: Places::default(),
            export: None,
            left: BYTES,
            there: there.into(),
        }
    }

    /// The same for an agent tool. This process runs outside the sandbox that the agent may have, so it reads pictures only, and not from
    /// everywhere.
    pub fn of_a_tool(name: &str, arguments: &mut Value, there: &str) -> Result<Files, Not> {
        let mut all = Files::none(there);
        let lists = Lists::built_in();
        // Only this program says this, below. An agent that does would get files for a place that nobody has looked at. The other Mac can have a
        // tool that this list does not, so it is looked for in all of them.
        let marks = arguments.as_object().into_iter().flatten();
        if let Some((at, _)) = marks.into_iter().find(|(_, v)| v.get("out").is_some()) {
            return Err(nothing(format!("`{}` cannot be used like this", shown(at))));
        }
        let export = match lists.out_of(name) {
            Some((at, which)) => Some((at, of_an_export(arguments, at, which)?)),
            None => None,
        };
        if let Some((at, place)) = export {
            // Behind those of its files, as the other Mac counts them.
            let many = lists.files_of(name, arguments).len();
            all.places.0.insert(many, place.before());
            all.export = Some(place);
            arguments[at] = out();
        }
        let marked = lists.files_of(name, arguments);
        if marked.is_empty() {
            return Ok(all);
        }
        let places = figures::Places::here()
            .map_err(|e| nothing(format!("The folder of this session cannot be read: {e}")))?;
        for (n, v) in marked.into_iter().enumerate() {
            // Whatever else stands there is for the other Mac to refuse.
            let Some(path) = v.as_str().map(String::from) else {
                continue;
            };
            let picture = figures::read(&path, &places).map_err(nothing)?;
            let name = Path::new(&path).file_name().unwrap_or_default();
            let i = all.list.len();
            all.take(&name.to_string_lossy(), &path, picture, now())?;
            all.places.0.insert(n, before_name(&path));
            *v = json!({ "file": i });
        }
        Ok(all)
    }

    /// Puts the numbers of the files in the place of their paths. `input` is what was read from standard input, for the next time.
    pub fn of(sent: &mut Sent, there: &str, input: &mut Option<Vec<u8>>) -> Result<Files, Not> {
        let mut all = Files::none(there);
        let text = |args: &[Value], n: usize| args[n][1].as_str().unwrap_or_default().to_string();
        let is_input = |takes: &Takes, path: &str| {
            matches!(takes, Takes::File { stdin: true, .. }) && path == "-"
        };
        let input_of = sent.marked.iter();
        let input_of = input_of.filter(|(n, takes)| is_input(takes, &text(&sent.args, *n)));
        if input_of.count() > 1 {
            let why = "Only one argument can be `-`: there is one standard input";
            return Err(nothing(why.into()));
        }
        // The contents of a file by the name of its argument, for those that name others.
        let mut texts: BTreeMap<String, usize> = BTreeMap::new();
        let mut folders = vec![];
        for (n, takes) in &sent.marked {
            let path = text(&sent.args, *n);
            match takes {
                Takes::File { .. } => {
                    let i = all.list.len();
                    if is_input(takes, &path) {
                        all.standard_input(input)?;
                    } else {
                        let name = Path::new(&path).file_name();
                        let name = name.map(|n| n.to_string_lossy().into_owned());
                        all.add(&name.unwrap_or_default(), &path, Path::new(&path))?;
                        all.places.0.insert(*n, before_name(&path));
                        sent.args[*n][1] = json!({ "file": i });
                    }
                    let name = sent.args[*n][0].as_str().unwrap_or_default();
                    texts.insert(name.into(), i);
                }
                Takes::Folder(which) => folders.push((*n, path, which.clone())),
                // `which` is that of this app's own list, or `apart` would have said no. The path itself goes nowhere.
                Takes::Out(which) => {
                    let place = Place::of_a_command(&path, which, exported(&sent.args))?;
                    all.places.0.insert(*n, place.before());
                    all.export = Some(place);
                    sent.args[*n][1] = out();
                }
                _ => {}
            }
        }
        for (name, which) in &sent.left_out {
            // As the tool does it. It has its own words for a folder that is missing.
            let beside = which.strip_prefix('@').and_then(|w| w.split_once(':'));
            let place = beside.and_then(|(file, _)| {
                let is_it = |(n, _): &&(usize, Takes)| sent.args[*n][0] == file;
                let (n, _) = sent.marked.iter().find(is_it)?;
                all.places.0.get(n)
            });
            if let Some(place) = place {
                let n = sent.args.len();
                folders.push((n, place.clone(), which.clone()));
                sent.args.push(json!([name, null]));
            }
        }
        for (n, folder, which) in folders {
            let first = all.list.len();
            let place = if folder.is_empty() || folder.ends_with('/') {
                folder
            } else {
                format!("{folder}/")
            };
            match which.strip_prefix('@') {
                Some(which) => all.named(&place, which, &texts)?,
                None => all.each_folder(&place, which.trim_start_matches("*/"))?,
            }
            all.places.0.insert(n, place);
            let which: Vec<usize> = (first..all.list.len()).collect();
            sent.args[n][1] = json!({ "files": which });
        }
        Ok(all)
    }

    /// Those that the JSON of another argument names: `--file:evidence[].file,evidence[].thumb`.
    fn named(
        &mut self,
        place: &str,
        which: &str,
        texts: &BTreeMap<String, usize>,
    ) -> Result<(), Not> {
        let Some((file, fields)) = which.split_once(':') else {
            return Ok(());
        };
        let text = texts.get(file).map(|i| &self.contents[*i]);
        // If it cannot be read, the tool says what is wrong with it.
        let Some(v) = text.and_then(|t| serde_json::from_slice::<Value>(t).ok()) else {
            return Ok(());
        };
        let mut names = BTreeSet::new();
        for field in fields.split(',') {
            let parts: Vec<_> = field.split('.').collect();
            collect(&v, &parts, &mut names);
        }
        let mut seen = BTreeSet::new();
        for name in &names {
            let Some(plain) = plain(name) else {
                return Err(outside(name, place));
            };
            let real = self.inside(place, &plain, name)?;
            // For macOS `A.png` and `a.png` are nearly always one file, and the tool finds it by both.
            if seen.insert((real.clone(), plain.to_lowercase())) {
                self.add(&plain, &format!("{place}{plain}"), &real)?;
            }
        }
        Ok(())
    }

    /// The file of this name in each folder of this one.
    fn each_folder(&mut self, place: &str, file: &str) -> Result<(), Not> {
        let folder = if place.is_empty() { "." } else { place };
        let all = std::fs::read_dir(folder).and_then(|all| {
            let names = all.map(|e| Ok(e?.file_name()));
            names.collect::<std::io::Result<BTreeSet<_>>>()
        });
        for name in all.map_err(|e| cannot_be_read(without_end(folder), e))? {
            let there = Path::new(folder).join(&name).join(file);
            if there.symlink_metadata().is_err() {
                continue;
            }
            let name = format!("{}/{file}", name.to_string_lossy());
            let real = self.inside(place, &name, &name)?;
            self.add(&name, &format!("{place}{name}"), &real)?;
        }
        Ok(())
    }

    /// Where it really is, if that is in the folder.
    fn inside(&self, place: &str, plain: &str, name: &str) -> Result<PathBuf, Not> {
        let folder = Path::new(if place.is_empty() { "." } else { place });
        let path = format!("{place}{plain}");
        let real = folder.canonicalize().and_then(|folder| {
            let real = folder.join(plain).canonicalize()?;
            Ok(real.starts_with(&folder).then_some(real))
        });
        let real = real.map_err(|e| cannot_be_read(&path, e))?;
        real.ok_or_else(|| outside(name, place))
    }

    fn standard_input(&mut self, input: &mut Option<Vec<u8>>) -> Result<(), Not> {
        let all = match input {
            Some(all) => all.clone(),
            None => {
                let mut all = vec![];
                let read = std::io::stdin()
                    .lock()
                    .take(BYTES + 1)
                    .read_to_end(&mut all);
                read.map_err(|e| nothing(format!("Standard input cannot be read: {e}")))?;
                input.insert(all).clone()
            }
        };
        self.stdin = Some(self.list.len());
        self.take("stdin", "-", all, now())
    }

    /// `path` is as the agent knows it.
    fn add(&mut self, name: &str, path: &str, real: &Path) -> Result<(), Not> {
        let cannot = |e| cannot_be_read(path, e);
        // One that is a pipe would wait here for good.
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(real)
            .map_err(cannot)?;
        let about = file.metadata().map_err(cannot)?;
        if !about.is_file() {
            return Err(nothing(format!("`{}` is no plain file", shown(path))));
        }
        if about.len() > self.left {
            return Err(self.too_large(path));
        }
        let mut all = vec![];
        // It can have grown.
        let mut some = file.take(self.left + 1);
        some.read_to_end(&mut all).map_err(cannot)?;
        self.take(name, path, all, about.mtime())
    }

    fn take(&mut self, name: &str, path: &str, all: Vec<u8>, modified: i64) -> Result<(), Not> {
        if name.contains(char::is_control) {
            let path = shown(path);
            return Err(nothing(format!(
                "`{path}` has a name that cannot be sent to another Mac"
            )));
        }
        if self.list.len() == MANY {
            return Err(nothing(format!(
                "This names more than 1,000 files, and no more can be sent to {} at once",
                self.there
            )));
        }
        let left = self.left.checked_sub(all.len() as u64);
        self.left = left.ok_or_else(|| self.too_large(path))?;
        self.list
            .push(json!({ "name": name, "size": all.len(), "modified": modified }));
        self.contents.push(all);
        Ok(())
    }

    fn too_large(&self, path: &str) -> Not {
        nothing(format!(
            "`{}` makes this call too large: at most 64 MB of files can be sent to {} at once",
            shown(path),
            self.there
        ))
    }
}

/// The session or project that a command exports: `--session`, or the one word behind the command. The folder will be called so.
fn exported(args: &[Value]) -> Option<&str> {
    let of = |name: &str| {
        let named = args.iter().filter(|a| a[0] == name);
        named.filter_map(|a| a[1].as_str()).collect::<Vec<_>>()
    };
    let session = of("--session");
    let named = if session.is_empty() { of("") } else { session };
    match named[..] {
        [one] => Some(one),
        _ => None,
    }
}

/// What an agent has to name for an export, as Drafting Desk says it.
fn of_an_export(arguments: &Value, at: &str, which: &str) -> Result<Place, Not> {
    let session = arguments["session"].as_str().filter(|s| !s.is_empty());
    match &arguments[at] {
        Value::String(path) if session.is_some() => Place::of_a_tool(path, which, session),
        Value::String(_) | Value::Null => Err(nothing(format!(
            "give `session` and `{at}`, or `verify` alone"
        ))),
        _ => Err(nothing(format!("`{at}` has to be a full path"))),
    }
}

/// For contents without a time that anything goes by.
fn now() -> i64 {
    let now = SystemTime::UNIX_EPOCH.elapsed();
    now.map_or(0, |d| d.as_secs() as i64)
}

/// `run/` of `run/evidence.json`.
fn before_name(path: &str) -> String {
    path[..path.rfind('/').map_or(0, |i| i + 1)].into()
}

fn without_end(place: &str) -> &str {
    match place.trim_end_matches('/') {
        "" if place.is_empty() => ".",
        "" => "/",
        some => some,
    }
}

fn outside(name: &str, place: &str) -> Not {
    let (name, folder) = (shown(name), shown(without_end(place)));
    nothing(format!(
        "`{name}` is not in the folder `{folder}`, and only files in it are sent"
    ))
}

/// The same path without what means nothing, as the other Mac wants it. `None` if it could lead out of the folder.
fn plain(name: &str) -> Option<String> {
    let mut all = vec![];
    for part in Path::new(name).components() {
        match part {
            Component::Normal(part) => all.push(part.to_str()?),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!all.is_empty()).then(|| all.join("/"))
}

/// The texts at `evidence[].file`. What is of another kind there is for the tool to judge.
fn collect(v: &Value, parts: &[&str], names: &mut BTreeSet<String>) {
    let Some((part, rest)) = parts.split_first() else {
        names.extend(v.as_str().filter(|s| !s.is_empty()).map(String::from));
        return;
    };
    match part.strip_suffix("[]") {
        Some(part) => {
            for v in v[part].as_array().into_iter().flatten() {
                collect(v, rest, names);
            }
        }
        None => collect(&v[*part], rest, names),
    }
}

impl Places {
    /// The paths of the agent in the place of those in the folder of the call, which are of the other Mac.
    pub fn put_back(&self, folder: &str, all: Vec<u8>) -> Vec<u8> {
        self.put(folder, all, &mut { GROWS })
    }

    /// The same in every text of an answer for an agent. One can be JSON itself.
    pub fn put_back_in(&self, folder: &str, v: &mut Value) {
        self.put_in(folder, v, &mut { GROWS });
    }

    /// `left` is how many bytes longer it may still become. What is behind that stays as it came.
    fn put(&self, folder: &str, all: Vec<u8>, left: &mut usize) -> Vec<u8> {
        // macOS has two names for some folders, and tools print either.
        let folder = folder.strip_prefix("/private").unwrap_or(folder);
        // The other Mac says which it is. A short one would be found everywhere in the answer.
        let name = folder.rsplit_once('/').map(|(_, name)| name);
        if !folder.starts_with('/') || !name.is_some_and(is_number) {
            return all;
        }
        let Some(first) = find(&all, folder.as_bytes()) else {
            return all;
        };
        let is_json = is_json(&all);
        let here = std::env::current_dir().unwrap_or_default();
        let here = here.to_string_lossy();
        let mut new = Vec::with_capacity(all.len());
        let mut rest = &all[..];
        let mut next = Some(first);
        while let Some(at) = next {
            let after = &rest[at + folder.len()..];
            let (path, used) = self.path(after).unwrap_or((&here, 0));
            let mut path = path.to_string();
            if is_json {
                let text = json!(path).to_string();
                path = text[1..text.len() - 1].to_string();
            }
            let Some(less) = left.checked_sub(path.len().saturating_sub(folder.len() + used))
            else {
                break;
            };
            *left = less;
            let before = &rest[..at];
            new.extend(before.strip_suffix(b"/private").unwrap_or(before));
            new.extend(path.as_bytes());
            rest = &after[used..];
            next = find(rest, folder.as_bytes());
        }
        new.extend(rest);
        new
    }

    fn put_in(&self, folder: &str, v: &mut Value, left: &mut usize) {
        match v {
            Value::String(s) => {
                let new = self.put(folder, std::mem::take(s).into_bytes(), left);
                *s = String::from_utf8_lossy(&new).into_owned();
            }
            Value::Array(all) => {
                for v in all {
                    self.put_in(folder, v, left);
                }
            }
            Value::Object(all) => {
                for v in all.values_mut() {
                    self.put_in(folder, v, left);
                }
            }
            _ => {}
        }
    }

    /// For `/2/shots/a.png` the path before `shots`, and how much of this it stands for.
    fn path(&self, rest: &[u8]) -> Option<(&str, usize)> {
        let digits = rest.strip_prefix(b"/")?;
        let n = digits.iter().take_while(|b| b.is_ascii_digit()).count();
        let number = std::str::from_utf8(&digits[..n]).ok()?.parse().ok()?;
        let place = self.0.get(&number)?;
        match digits.get(n) {
            Some(b'/') => Some((place, n + 2)),
            _ => Some((without_end(place), n + 1)),
        }
    }
}

fn find(all: &[u8], what: &[u8]) -> Option<usize> {
    let mut from = 0;
    loop {
        from += all[from..].iter().position(|b| *b == what[0])?;
        if all[from..].starts_with(what) {
            return Some(from);
        }
        from += 1;
    }
}

/// One value, or several one after the other, as tools print them for a program.
fn is_json(all: &[u8]) -> bool {
    let first = all.iter().find(|b| !b.is_ascii_whitespace());
    let mut values = serde_json::Deserializer::from_slice(all).into_iter::<IgnoredAny>();
    matches!(first, Some(b'{' | b'[' | b'"')) && values.all(|v| v.is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "0123456789abcdef0123456789abcdef";

    fn places(before: &str) -> Places {
        Places([(0, before.to_string())].into())
    }

    #[test]
    fn only_the_folder_of_a_call_gives_way_to_the_paths_of_the_agent() {
        let all = places("/work/run/");
        let put = |folder: &str| {
            let text = format!("see /private{folder}/0/a.png, {folder}/0/b.png");
            let new = all.put_back(folder, text.clone().into_bytes());
            (text, String::from_utf8(new).unwrap())
        };
        let (_, new) = put(&format!("/other/calls/{NAME}"));
        assert_eq!(new, "see /work/run/a.png, /work/run/b.png");
        for folder in [
            "",
            "/",
            "/a",
            "/other/calls",
            NAME,
            &format!("/{}", &NAME[1..]),
            &format!("/{NAME}0"),
            &format!("/{}", NAME.to_uppercase()),
            &format!("/{NAME}/"),
        ] {
            let (text, new) = put(folder);
            assert_eq!(new, text, "{folder}");
        }
    }

    #[test]
    fn a_command_names_one_session_or_project() {
        let of = |args: Value| exported(args.as_array().unwrap()).map(String::from);
        let bread = Some("bread".to_string());
        assert_eq!(of(json!([["--session", "bread"], ["--repo", "x"]])), bread);
        assert_eq!(of(json!([["", "bread"], ["--repo", "x"]])), bread);
        assert_eq!(of(json!([["--with-source"], ["--repo", "x"]])), None);
        assert_eq!(of(json!([["--session", "a"], ["--session", "b"]])), None);
        assert_eq!(of(json!([["", "a"], ["", "b"]])), None);
    }

    /// The path of the agent can be much longer than the one it takes the place of.
    #[test]
    fn an_answer_grows_by_so_much_and_not_more() {
        let before = format!("/{}", "long/".repeat(200));
        let folder = format!("/{NAME}");
        let one = format!("{folder}/0/a.png\n");
        let mut answer = json!(vec![one.repeat(4000); 5]);
        let was = answer.to_string().len();
        places(&before).put_back_in(&folder, &mut answer);
        let texts = answer.as_array().unwrap();
        let now: usize = answer.to_string().len();
        assert!(now > was + GROWS / 2 && now <= was + GROWS, "{was}, {now}");
        // Each line is there, with one path or the other.
        let count = |of: &str| -> usize {
            let lines = |t: &Value| t.as_str().unwrap().lines().filter(|l| *l == of).count();
            texts.iter().map(lines).sum()
        };
        let (new, old) = (count(&format!("{before}a.png")), count(one.trim_end()));
        assert!(new > 0 && old > 0, "{new}, {old}");
        assert_eq!(new + old, 20_000);
        // Output of a command, too.
        let out = places(&before).put_back(&folder, one.repeat(20_000).into_bytes());
        assert!(out.len() <= one.len() * 20_000 + GROWS, "{}", out.len());
    }
}
