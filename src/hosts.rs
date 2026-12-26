//! One more host name for each tool, which the user sets: `settings.json` in the app's folder (DEV-1813).
//!
//! The app passes the name to the tool, and that is all. How it reaches this Mac is the user's own business, so nothing here
//! looks at the network. A tool always answers at its own `localhost` address too.

use crate::config::ToolConfig;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Error, ErrorKind, Result, Write};
use std::net::IpAddr;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// By the tool's name. A tool without one is not in it.
pub type Hosts = BTreeMap<String, String>;

/// The names that belong to the real tools, whatever a test copy has in its table.
const REAL: [(&str, &str); 4] = [
    ("drafting-desk", "Drafting Desk"),
    ("review-desk", "Review Desk"),
    ("floor", "Floor"),
    ("rulebook", "Rulebook"),
];

/// Only for test copies, and the only names that they take.
const COPIES: &str = "test-copy.localhost";

/// What the file says.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Saved {
    /// The names that the tools get.
    pub hosts: Hosts,
    /// As it stands in the file, also what cannot be used. For the window, which then says what is wrong with it.
    pub typed: Hosts,
    /// Why the file cannot be read as a whole. No tool gets a name then.
    pub unreadable: Option<String>,
}

pub fn file(home: &Path) -> PathBuf {
    home.join("settings.json")
}

/// What was typed for one tool, as the tool has to get it. `None` for an empty field. What this accepts, all four tools have to
/// accept: one that does not would refuse to start.
fn one(typed: &str, tool: &ToolConfig, real: bool) -> std::result::Result<Option<String>, String> {
    let typed = typed.trim().to_ascii_lowercase();
    if typed.is_empty() {
        return Ok(None);
    }
    if typed.starts_with("http://") {
        return Err("Custom hosts open with https. Enter only the name".into());
    }
    // As copied from a browser.
    let name = match typed.strip_prefix("https://") {
        Some(rest) => rest.strip_suffix('/').unwrap_or(rest),
        None => &typed,
    };
    let number = |l: &str| l.bytes().all(|b| b.is_ascii_digit()) || l.starts_with("0x");
    let last = name.rsplit('.').next().unwrap_or_default();
    if name.trim_matches(['[', ']']).parse::<IpAddr>().is_ok() || !last.is_empty() && number(last) {
        return Err("This is an address, not a name".into());
    }
    if name.contains([':', '/']) {
        return Err("Enter only the name, without a port or a path".into());
    }
    let known = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'.';
    if !name.bytes().all(known) {
        return Err("Use only letters, digits, hyphens and dots, such as desk.example.test".into());
    }
    if name.split('.').any(str::is_empty) {
        return Err("A dot stands between two parts, such as desk.example.test".into());
    }
    if name
        .split('.')
        .any(|l| l.starts_with('-') || l.ends_with('-'))
    {
        return Err("A part of the name cannot begin or end with a hyphen".into());
    }
    if name.len() > 253 || name.split('.').any(|l| l.len() > 63) {
        return Err("This name is too long".into());
    }
    if name == "localhost" {
        return Err("localhost always works. Leave the field empty".into());
    }
    let label = name.strip_suffix(".localhost");
    if label == Some(&tool.name) {
        return Err(format!("{} always works at this name", tool.title));
    }
    if let Some((_, title)) = REAL.iter().find(|(n, _)| label == Some(n)) {
        return Err(format!("This name belongs to {title}"));
    }
    // Browsers do not keep sign-ins apart by port, so a copy and a real tool must never have the same name.
    let copies = name
        .strip_suffix(COPIES)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'));
    match (real, copies) {
        (true, true) => Err(format!("Names that end in .{COPIES} are for test copies")),
        (false, false) => Err(format!(
            "A test copy takes only names that end in .{COPIES}"
        )),
        _ => Ok(Some(name.into())),
    }
}

/// All the fields together: the names, or what is wrong with each that is wrong.
pub fn check(
    typed: &Hosts,
    config: &[ToolConfig],
    real: bool,
) -> std::result::Result<Hosts, Hosts> {
    let (good, wrong) = sorted(typed, config, real);
    if wrong.is_empty() {
        Ok(good)
    } else {
        Err(wrong)
    }
}

/// The names that are good, and for each other one why not.
fn sorted(typed: &Hosts, config: &[ToolConfig], real: bool) -> (Hosts, Hosts) {
    let (mut good, mut wrong) = (Hosts::new(), Hosts::new());
    for t in config {
        let field = typed.get(&t.name).map_or("", String::as_str);
        let taken = |name: &String| config.iter().find(|o| good.get(&o.name) == Some(name));
        match one(field, t, real) {
            Ok(None) => {}
            Ok(Some(name)) => match taken(&name) {
                Some(o) => {
                    let _ =
                        wrong.insert(t.name.clone(), format!("{} already has this name", o.title));
                }
                None => {
                    let _ = good.insert(t.name.clone(), name);
                }
            },
            Err(why) => {
                let _ = wrong.insert(t.name.clone(), why);
            }
        }
    }
    (good, wrong)
}

fn whole(home: &Path) -> Result<Value> {
    let text = match std::fs::read(file(home)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(json!({})),
        other => other?,
    };
    let v: Value = serde_json::from_slice(&text)?;
    let hosts = v.get("hosts");
    if v.is_object() && hosts.is_none_or(Value::is_object) {
        Ok(v)
    } else {
        Err(Error::new(
            ErrorKind::InvalidData,
            "it is not as Millryte writes it",
        ))
    }
}

/// A name that is wrong is left out, because its tool would not start with it. The others count.
pub fn read(home: &Path, tools: &[ToolConfig], real: bool) -> Saved {
    let say = |why: &str| crate::tell!("millryte: {}: {why}", file(home).display());
    let all = match whole(home) {
        Ok(v) => v,
        Err(e) => {
            say(&e.to_string());
            return Saved {
                unreadable: Some(format!("The saved names cannot be used: {e}")),
                ..Saved::default()
            };
        }
    };
    let mut typed = Hosts::new();
    for t in tools {
        match &all["hosts"][&t.name] {
            Value::Null => {}
            Value::String(s) => drop(typed.insert(t.name.clone(), s.clone())),
            other => drop(typed.insert(t.name.clone(), other.to_string())),
        }
    }
    let (hosts, wrong) = sorted(&typed, tools, real);
    for (tool, why) in &wrong {
        say(&format!("the name for {tool} is not used: {why}"));
    }
    Saved {
        hosts,
        typed,
        unreadable: None,
    }
}

/// Whole or not at all. What another version keeps in the file stays, also for a tool that this one does not know.
pub(crate) fn save(home: &Path, tools: &[ToolConfig], hosts: &Hosts) -> Result<()> {
    let mut all = whole(home).unwrap_or_else(|_| json!({}));
    for t in tools {
        all["hosts"][&t.name] = json!(hosts.get(&t.name));
    }
    let new = home.join("settings.json.new");
    let mut f = std::fs::File::options()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&new)?;
    f.write_all(format!("{all:#}\n").as_bytes())?;
    f.sync_all()?;
    std::fs::rename(new, file(home))?;
    std::fs::File::open(home)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools() -> Vec<ToolConfig> {
        let of = |(name, title): &(&str, &str)| {
            serde_json::from_value(
                json!({ "name": name, "title": title, "port": 1, "program": "x" }),
            )
        };
        REAL.iter().map(|t| of(t).unwrap()).collect()
    }

    fn typed(all: &[(&str, &str)]) -> Hosts {
        all.iter()
            .map(|(t, n)| (t.to_string(), n.to_string()))
            .collect()
    }

    fn floor(name: &str, real: bool) -> std::result::Result<Option<String>, String> {
        let all = check(&typed(&[("floor", name)]), &tools(), real);
        all.map(|mut g| g.remove("floor"))
            .map_err(|mut w| w.remove("floor").unwrap())
    }

    #[test]
    fn a_host_name_is_taken_as_the_tools_compare_it() {
        let long = format!("{}.test", "a".repeat(63));
        for (typed, is) in [
            ("", None),
            ("  ", None),
            ("floor.example.test", Some("floor.example.test")),
            (" Floor.Example.TEST ", Some("floor.example.test")),
            ("https://floor.example.test/", Some("floor.example.test")),
            ("https://floor.example.test", Some("floor.example.test")),
            ("floor", Some("floor")),
            ("a-1.2b.test", Some("a-1.2b.test")),
            ("my.localhost", Some("my.localhost")),
            ("a.floor.localhost", Some("a.floor.localhost")),
            ("my-test-copy.localhost", Some("my-test-copy.localhost")),
            (&long, Some(&long)),
        ] {
            assert_eq!(floor(typed, true).unwrap().as_deref(), is, "{typed}");
        }
    }

    #[test]
    fn what_is_no_host_name_is_refused_with_the_reason() {
        let label = format!("{}.test", "a".repeat(64));
        let whole = vec!["a".repeat(63); 4].join(".");
        for (typed, why) in [
            ("http://floor.example.test", "open with https"),
            ("floor.example.test:8080", "without a port"),
            ("floor.example.test/wall", "without a port or a path"),
            (
                "https://floor.example.test/wall",
                "without a port or a path",
            ),
            ("https://", "between two parts"),
            ("floor_1.test", "Use only letters"),
            ("*.example.test", "Use only letters"),
            ("me@example.test", "Use only letters"),
            ("two names", "Use only letters"),
            ("fl\u{f6}te.test", "Use only letters"),
            ("floor.example.test.", "between two parts"),
            ("floor..test", "between two parts"),
            ("-floor.test", "hyphen"),
            ("floor-.test", "hyphen"),
            ("127.0.0.1", "an address"),
            ("127.1", "an address"),
            ("0x7f000001", "an address"),
            ("::1", "an address"),
            ("[::1]", "an address"),
            (&label, "too long"),
            (&whole, "too long"),
            ("localhost", "always works"),
            ("floor.localhost", "Floor always works at this name"),
            ("rulebook.localhost", "belongs to Rulebook"),
            ("my.test-copy.localhost", "for test copies"),
            ("test-copy.localhost", "for test copies"),
        ] {
            let said = floor(typed, true).unwrap_err();
            assert!(said.contains(why), "{typed}: {said}");
        }
    }

    #[test]
    fn a_test_copy_cannot_take_a_name_that_a_real_tool_can_have() {
        assert_eq!(
            floor("my.test-copy.localhost", false).unwrap().unwrap(),
            "my.test-copy.localhost"
        );
        for name in [
            "floor.example.test",
            "floor.localhost",
            "rulebook.localhost",
            "my.localhost",
            "my-test-copy.localhost",
            "test-copy.localhost",
            "my.test-copy.localhost",
        ] {
            assert!(
                floor(name, true).is_err() || floor(name, false).is_err(),
                "{name}"
            );
        }
        // Also when its own table does not have that tool.
        let mut one = tools();
        one.retain(|t| t.name == "floor");
        assert!(check(&typed(&[("floor", "rulebook.localhost")]), &one, false).is_err());
    }

    #[test]
    fn the_same_name_for_two_tools_is_refused_at_the_second() {
        let both = [
            ("rulebook", "Tools.example.test"),
            ("floor", "tools.example.test"),
        ];
        let wrong = check(&typed(&both), &tools(), true).unwrap_err();
        assert_eq!(wrong, typed(&[("rulebook", "Floor already has this name")]));
    }

    #[test]
    fn what_another_version_wrote_into_the_file_stays() {
        let d = tempfile::tempdir().unwrap();
        let old = json!({ "later": [1], "hosts": { "fifth": "a.test", "floor": "b.test" } });
        std::fs::write(file(d.path()), old.to_string()).unwrap();
        save(d.path(), &tools(), &typed(&[("rulebook", "c.test")])).unwrap();
        let now = whole(d.path()).unwrap();
        assert_eq!(
            (&now["later"], &now["hosts"]["fifth"]),
            (&json!([1]), &json!("a.test"))
        );
        assert_eq!(
            (&now["hosts"]["floor"], &now["hosts"]["rulebook"]),
            (&Value::Null, &json!("c.test"))
        );
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &file(d.path()).metadata().unwrap().permissions(),
        );
        assert_eq!(mode & 0o777, 0o600);
    }
}
