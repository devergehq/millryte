//! Takes the words of a command apart by the fixed list, for the Mac with the records: "The call" in part 1 of docs/mac-agreement.md.
//!
//! **Which command may run is not decided here.** That Mac looks at everything again, with its own list. What is wrong here is only said sooner.
//!
//! **Which files leave this Mac is decided here, and by this Mac alone:** the list can be that of the other Mac, and a file is opened only
//! where the list that this app was built with has the same mark.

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
    /// Those that name a file or a folder, by their place in `args`. There they are still texts.
    pub marked: Vec<(usize, Takes)>,
    /// Folders to send files from that were not named: the name of the argument, and which files.
    pub left_out: Vec<(String, String)>,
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
    /// The list wants a file that this app would not open.
    Unknown(String),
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
    let ours = Lists::built_in().command(tool, &c.words);
    let of_ours = |name: &str| ours.and_then(|c| c.options.get(name));
    let is_ours = |name: &str, takes: &Takes| {
        let ours = of_ours(name);
        if ours.is_some_and(|ours| ours.opens_the_same(takes)) {
            return Ok(());
        }
        Err(Not::Unknown(format!("The other Mac wants files for {name} of {what} that this Millryte does not know of. Update Millryte on this Mac")))
    };
    let mut sent = vec![];
    // Those that stood before or between the words.
    for _ in args[..from].iter().filter(|a| *a == "--json") {
        sent.push(json!(["--json"]));
    }
    let mut marked = vec![];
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
        // Also if only this app knows that something is written there. As a text the path would leave this Mac.
        if *takes != Takes::Text || matches!(of_ours(name), Some(Takes::Out(_))) {
            is_ours(name, takes)?;
            if matches!(takes, Takes::Out(_)) && marked.iter().any(|(_, t)| t == takes) {
                return Err(Not::Wrong(format!("{name} of {what} is given twice")));
            }
            marked.push((sent.len(), takes.clone()));
        }
        sent.push(json!([name, value]));
    }
    let named = |name: &String| sent.iter().any(|a| a[0] == **name);
    let mut left_out = vec![];
    let mut folder_left_out = None;
    for (name, takes) in &c.options {
        if let (Takes::Folder(which), false) = (takes, named(name)) {
            is_ours(name, takes)?;
            left_out.push((name.clone(), which.clone()));
        }
        if let (Takes::Out(_), false) = (takes, named(name)) {
            // As the tool does it: into the folder that the agent works in.
            is_ours(name, takes)?;
            folder_left_out = Some((name.clone(), takes.clone()));
        }
    }
    if let Some((name, takes)) = folder_left_out {
        marked.push((sent.len(), takes));
        sent.push(json!([name, "."]));
    }
    Ok(Words::There(Sent {
        command: c.words.clone(),
        left_out,
        marked,
        args: sent,
        waits,
        only_reads: c.how == How::Read,
        marks_read: READS.iter().any(|r| (r.0, r.1) == (tool, c.words.as_str())),
    }))
}
