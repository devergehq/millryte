//! What this Mac is to other Macs, from `mac.json`: see "What each Mac knows about itself" in docs/mac-agreement.md. And who calls, part 2.

use super::asks::wrong_with;
use serde::Deserialize;
use serde_json::{json, Value};
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::Path;

pub enum Role {
    /// No other Mac has to do with this one. Everything is as it was before there was a link.
    Normal,
    /// It has the records, and this is it.
    Records(Mac),
    /// The records are on that one.
    Joined(Other),
}

/// The Mac that this one has joined.
pub struct Other {
    pub id: String,
    pub name: String,
    /// The id of this Mac, by which that one knows it.
    pub this: String,
}

#[derive(Deserialize)]
pub struct Mac {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
struct Book {
    format: u32,
    role: String,
    #[serde(flatten)]
    this: Mac,
    records: Option<Mac>,
}

/// For one command or one request of an agent, and never kept. Asked while the shared lock is held: the role changes only when nobody has it.
///
/// An error is for the user, and then nothing may run: nobody knows whose records would be opened.
pub fn role(home: &Path, tool: &str) -> Result<Role, String> {
    // A copy with stores of its own. Its tools look at that themselves.
    if super::safe_mode() {
        return Ok(Role::Normal);
    }
    let text = match std::fs::read(home.join("mac.json")) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Role::Normal),
        other => other.map_err(|e| unreadable(home, &e))?,
    };
    let b: Book = serde_json::from_slice(&text).map_err(|e| unreadable(home, &e))?;
    let is_id =
        |m: &Mac| m.id.len() == 64 && m.id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if b.format != 1 || !is_id(&b.this) {
        return Err(unreadable(
            home,
            &"it is not as this version of Millryte writes it",
        ));
    }
    match (b.role.as_str(), b.records) {
        ("records", None) => Ok(Role::Records(b.this)),
        ("joined", Some(there)) if is_id(&there) => match store_variable(tool) {
            // The likeliest thing it names are the old records of this Mac.
            Some(v) => Err(format!(
                "{v} is set, but the records are on {}. Nothing was done. Leave {v} out.",
                there.name
            )),
            None => Ok(Role::Joined(Other {
                id: there.id,
                name: there.name,
                this: b.this.id,
            })),
        },
        _ => Err(unreadable(
            home,
            &"it does not say which Mac has the records",
        )),
    }
}

fn unreadable(home: &Path, why: &dyn std::fmt::Display) -> String {
    let at = home.join("mac.json");
    format!(
        "Millryte cannot tell which Mac has the records: {}: {why}. Nothing was done. Open Millryte: its menu says what to do.",
        at.display()
    )
}

/// The one that is set and names a store of this tool.
fn store_variable(tool: &str) -> Option<&'static str> {
    let v = match tool {
        "drafting-desk" => "DRAFTING_DESK_DB",
        "review-desk" => "REVIEW_DESK_DB",
        "floor" => "FLOOR_DB",
        "rulebook" => "RULEBOOK_DB",
        _ => return None,
    };
    std::env::var_os(v).filter(|s| !s.is_empty()).map(|_| v)
}

/// What the folder and the environment say about the agent. `null` where they say nothing.
pub fn from() -> Value {
    // The Mac with the records refuses a call with a name that breaks the rule. Without the name it runs, and is nobody's.
    let set = |what: &str, k: &str| {
        let v = std::env::var(k).ok().filter(|v| !v.is_empty());
        v.filter(|v| wrong_with(what, v).is_none())
    };
    // One of Allele's that breaks it is not replaced by the other. That would be a guess about who this is.
    let allele = std::env::var_os("ALLELE_SESSION_ID").is_some_and(|v| !v.is_empty());
    let session = if allele {
        "ALLELE_SESSION_ID"
    } else {
        "CLAUDE_CODE_SESSION_ID"
    };
    let at = std::env::current_dir().unwrap_or_default();
    let (project, workspace) = in_allele(&at);
    json!({
        "project": project,
        "workspace": workspace,
        "session": set("session", session),
        "agent": { "floor": set("name for the Floor", "FLOOR_AGENT"), "rulebook": set("name for the rulebook", "RULEBOOK_AGENT") },
    })
}

/// The two names after `.allele/sessions/`, if the second is one that Allele gives. Any other folder there is no session.
fn in_allele(at: &Path) -> (Option<String>, Option<String>) {
    let names: Vec<_> = at.components().map(|c| c.as_os_str()).collect();
    let i = names
        .windows(2)
        .position(|w| w[0] == ".allele" && w[1] == "sessions");
    let Some([project, workspace, ..]) = i.map(|i| &names[i + 2..]) else {
        return (None, None);
    };
    let fits = |what, name: &OsStr| {
        let name = name.to_str().filter(|n| wrong_with(what, n).is_none());
        name.map(String::from)
    };
    match fits("workspace", workspace) {
        Some(workspace) => (fits("project", project), Some(workspace)),
        None => (None, None),
    }
}

impl Mac {
    /// `MILLRYTE_CALLER` for what is run on the Mac with the records itself.
    pub fn caller(&self) -> String {
        let mut all = from();
        for (k, v) in [
            ("format", json!(1)),
            ("mac", json!(self.id)),
            ("mac_name", json!(self.name)),
            ("here", json!(true)),
            ("sign_off", json!(true)),
            ("call", Value::Null),
            ("lost", json!([])),
        ] {
            all[k] = v;
        }
        all.to_string()
    }
}
