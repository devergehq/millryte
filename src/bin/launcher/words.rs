//! Takes the words of a command apart by the fixed list, for the Mac with the records: "The call" in part 1 of docs/mac-agreement.md.
//!
//! **Nothing is decided here.** That Mac looks at everything again, with its own list. What is wrong here is only said sooner.

use super::list::{Command, How, Lists, Takes, READS};
use serde_json::{json, Value};

pub enum Words {
    /// For the tool on this Mac: help, or a command that opens no store.
    Here,
    There(Sent),
}

pub struct Sent {
    pub command: String,
    pub args: Vec<Value>,
    /// It is one of those that wait for hours.
    pub waits: bool,
    /// It changes nothing.
    pub only_reads: bool,
    /// It marks messages as read, so the other Mac has to hear that they arrived.
    pub marks_read: bool,
}

#[derive(Debug, PartialEq)]
pub enum Not {
    /// Nobody can read it.
    Wrong(String),
    /// It is not on this list. Another list can have it.
    Listed(String),
}

/// Before a `--` that ends the options.
pub fn has(args: &[String], option: &str) -> bool {
    args.iter().take_while(|a| *a != "--").any(|a| a == option)
}

pub fn apart(lists: &Lists, tool: &str, args: &[String]) -> Result<Words, Not> {
    if ["--help", "-h", "-V"].iter().any(|o| has(args, o)) {
        return Ok(Words::Here);
    }
    // The longest one counts: `topic` and not `topics`, and `evidence put` with whatever follows.
    let mut words = String::new();
    let mut found: Option<(&Command, usize)> = None;
    let mut goes_on = true;
    for (i, a) in args.iter().enumerate() {
        // It may stand anywhere, and is put back below.
        if a == "--json" {
            continue;
        }
        if words.is_empty() && a == "help" {
            return Ok(Words::Here);
        }
        let more = if words.is_empty() {
            a.clone()
        } else {
            format!("{words} {a}")
        };
        let of_this = |c: &&Command| c.tool == tool;
        let mut all = lists.commands.iter().filter(of_this);
        goes_on = all.any(|c| {
            c.words == more
                || c.words
                    .strip_prefix(&more)
                    .is_some_and(|r| r.starts_with(' '))
        });
        if !goes_on {
            break;
        }
        words = more;
        if let Some(c) = lists.command(tool, &words) {
            found = Some((c, i + 1));
        }
    }
    let Some((c, from)) = found else {
        // Nothing, or a command without its second word. The tool here says what there is.
        let asks_version = words.is_empty() && has(args, "--version");
        if goes_on || asks_version {
            return Ok(Words::Here);
        }
        let words = args.iter().filter(|a| *a != "--json");
        let words: Vec<_> = words.take_while(|a| !a.starts_with('-')).take(2).collect();
        let words: Vec<_> = words.iter().map(|w| w.as_str()).collect();
        let what = format!("`{tool} {}`", words.join(" "));
        return Err(Not::Listed(format!(
            "{what} cannot be run from another Mac"
        )));
    };
    if c.how == How::Here {
        return Ok(Words::Here);
    }
    if has(args, "--version") && !c.options.contains_key("--version") {
        return Ok(Words::Here);
    }
    let what = format!("`{tool} {}`", c.words);
    let mut sent = vec![];
    // Those that stood before or between the words.
    for _ in args[..from].iter().filter(|a| *a == "--json") {
        sent.push(json!(["--json"]));
    }
    let mut rest = args[from..].iter();
    let mut waits = false;
    while let Some(a) = rest.next() {
        if a == "--" {
            sent.extend(rest.map(|v| json!(["", v])));
            break;
        }
        if !a.starts_with('-') || a == "-" {
            sent.push(json!(["", a]));
            continue;
        }
        let (name, with) = match a.split_once('=') {
            Some((name, v)) => (name, Some(v)),
            None => (a.as_str(), None),
        };
        let takes = c.options.get(name).ok_or_else(|| {
            Not::Listed(format!(
                "{what} cannot be used with {name} from another Mac"
            ))
        })?;
        waits |= c.waits.as_deref() == Some(name);
        let value = match (takes, with) {
            (Takes::Nothing, None) => {
                sent.push(json!([name]));
                continue;
            }
            (Takes::Nothing, Some(_)) => {
                return Err(Not::Wrong(format!("{name} of {what} takes no value")))
            }
            (_, Some(v)) => v,
            (_, None) => rest
                .next()
                .filter(|v| !v.starts_with('-') || *v == "-")
                .ok_or_else(|| Not::Wrong(format!("{name} of {what} needs a value")))?,
        };
        // A file is one, too, until files can be sent (DEV-1996). The other Mac says that they cannot.
        sent.push(json!([name, value]));
    }
    Ok(Words::There(Sent {
        command: c.words.clone(),
        args: sent,
        waits,
        only_reads: c.how == How::Read,
        marks_read: READS.iter().any(|r| (r.0, r.1) == (tool, c.words.as_str())),
    }))
}
