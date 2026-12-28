//! Every text about other Macs, for the menu and for `millryte status`.

use super::wire;
use super::{Approved, Asking, Joined, Joining, LinkState, LinkStatus, NotJoined, Update};
use crate::old_records::Old;

/// Follows "It could not be saved: ".
pub const NOT_READY: &str =
    "calls of other Macs on this one did not end in time. Try again in a minute";

/// Without the last full stop, as with every reason.
pub const KEEPS_RECORDS: &str =
    "This Mac keeps the records of others, so it cannot join another one. Remove those Macs first";

/// Before anything has begun.
pub fn own_records(why: &str) -> String {
    format!("This Mac's own records could not be set aside, so it cannot join. {why}")
}

/// What the user has to know about this Mac's own records, a paragraph each.
pub fn old(o: &Old) -> Vec<String> {
    let mut all = vec![];
    if let Some(why) = &o.waits {
        all.push(format!(
            "This Mac's own records are not all set aside yet: {why}. Millryte keeps trying, and everything else works meanwhile."
        ));
    }
    if !o.differs.is_empty() {
        all.push(format!(
            "The records of {} changed while they were set aside. They are kept as they are, and nothing was deleted.",
            crate::update::helper::and(&o.differs)
        ));
    }
    all
}

pub fn leaving(j: &Joined) -> (String, String) {
    (
        format!("Leaving {}…", j.name),
        "The tools start again once this Mac's own records are back.".into(),
    )
}

pub const TOO_MANY: &str =
    "Another device asked to join too many times, so Millryte has stopped letting Macs join. Compare the numbers with care if you try again.";

/// Where the user allows it.
pub const ALLOW: &str = "Turn Millryte on in System Settings, Privacy & Security, Local Network.";

pub fn broken(why: &str) -> String {
    format!("Millryte cannot tell whether this Mac has joined another one, so it connects to none. The reason: {why}.")
}

pub fn not_begun(why: &str) -> String {
    format!("The other Mac could not be added. The reason: {why}.")
}

pub fn removed_not_saved(name: &str) -> String {
    format!("{name} is cut off, but that could not be saved. Millryte keeps trying. Do not quit it before this message is gone.")
}

pub fn port_taken(port: u16) -> String {
    format!("Other Macs cannot connect, because another program uses port {port}. Millryte keeps trying.")
}

/// The user has to be able to see it.
pub const LISTENS: &str = "Millryte listens on the home network";

/// Not while another program has the port: then nobody can connect.
pub fn listens(l: &LinkStatus) -> Option<&'static str> {
    (l.listens && !l.port_taken).then_some(LISTENS)
}

/// What an approved Mac is called in a list. With two of one name, as they look on the screen, the beginning of the key tells them apart.
pub fn called(m: &Approved, all: &[Approved]) -> String {
    let name = wire::letters(&m.name);
    let same = |o: &&Approved| wire::letters(&o.name) == name;
    if all.iter().filter(same).count() < 2 {
        return m.name.clone();
    }
    let key: String = m.id.chars().take(8).collect();
    format!("{} (key {key})", m.name)
}

pub const GONE: &str =
    "This request is over. Nothing was changed. Ask again on the Mac that wants to join.";

/// After a no that came too late, on the Mac with the records.
pub fn approved_already(name: &str) -> (String, String) {
    (
        format!("{name} is approved already."),
        format!("Your click came too late, and {name} is on the list. To take it off the list, choose Other Macs, {name}, Remove…"),
    )
}

/// The same on the Mac that joins.
pub fn joined_already(name: &str) -> (String, String) {
    (
        format!("This Mac has joined {name} already."),
        format!("Your click came too late. To undo it, choose Leave {name}… in the menu."),
    )
}

/// The state of the link, and what it means or what to do.
pub fn joined(j: &Joined) -> (String, String) {
    let n = &j.name;
    let (a, b) = match j.state {
        LinkState::Connected => (format!("Joined to {n}"), String::new()),
        LinkState::Connecting => (format!("Connecting to {n}…"), String::new()),
        LinkState::CannotReach => (
            format!("Cannot reach {n}"),
            // It cannot always tell the two apart: with no other Mac approved, that one does not listen any more.
            "Check that it is on, runs Millryte and is in the same network. Millryte keeps trying. Or this Mac was removed there: then join again, or use this Mac on its own.".into(),
        ),
        LinkState::NotAllowed => (
            "macOS does not let Millryte use the local network".into(),
            ALLOW.into(),
        ),
        LinkState::AnotherMac => (
            format!("The Mac at {} is not {n}", j.host),
            "It has another key, so Millryte does not connect to it.".into(),
        ),
        LinkState::Removed => (
            format!("{n} has removed this Mac"),
            "Join again, or use this Mac on its own.".into(),
        ),
        LinkState::Versions(u) => (versions(u, n), "Their versions do not fit together.".into()),
        LinkState::JoinAgain => (
            format!("This Mac has to join {n} again"),
            "Its key is gone, or belongs to another Mac.".into(),
        ),
    };
    (a, b)
}

/// Why a call does not get to the other Mac. Without the last full stop, because more follows.
pub fn no_call(j: &Joined) -> String {
    let (what, more) = match j.state {
        LinkState::Connecting | LinkState::Connected => (
            format!("This Mac is still connecting to {}", j.name),
            "Try again in a moment".into(),
        ),
        _ => joined(j),
    };
    format!("{what}. {}", more.trim_end_matches('.'))
}

pub fn just_lost(name: &str) -> String {
    format!("The connection to {name} was just lost. Millryte connects again by itself")
}

pub fn too_many_calls(name: &str) -> String {
    format!("Too many calls from this Mac to {name} are open. Try again in a moment")
}

fn versions(u: Update, other: &str) -> String {
    match u {
        Update::This => "Update Millryte on this Mac".into(),
        Update::Other => format!("Update Millryte on {other}"),
        Update::Unknown => {
            format!("Millryte on this Mac and on {other} do not understand each other")
        }
    }
}

/// A Mac that has joined this one.
pub fn approved(m: &Approved) -> String {
    match (m.versions, m.connected) {
        (Some(u), _) => versions(u, &m.name),
        (None, true) => "Connected".into(),
        (None, false) => "Not connected".into(),
    }
}

pub fn asking(a: &Asking) -> (String, String) {
    if a.adding {
        return (
            format!("Adding {}…", a.name),
            "The tools stop for a moment.".into(),
        );
    }
    let below = if a.waits_for_other {
        "Now confirm the number on that Mac.".into()
    } else if a.same_name {
        format!(
            "Number {}. Another Mac called {} is approved already.",
            a.number, a.name
        )
    } else {
        format!("Number {}", a.number)
    };
    let label = if a.waits_for_other {
        format!("Waiting for {}", a.name)
    } else {
        format!("“{}” wants to join", a.name)
    };
    (label, below)
}

pub fn joining(j: &Joining) -> (String, String) {
    match j {
        Joining::Looking { host } => (format!("Looking for {host}…"), String::new()),
        Joining::Compare { name, number } => (
            format!("Does {name} show {number}?"),
            "Choose Same Number only if both are the same.".into(),
        ),
        Joining::Waiting { name, number } => (
            format!("Waiting for approval on {name}"),
            format!("Approve {number} there."),
        ),
        Joining::SettingAside { name, .. } => (
            format!("Joining {name}…"),
            "The tools stop, and this Mac's own records are set aside.".into(),
        ),
        Joining::Failed { host, why } => (format!("Could not join {host}"), not_joined(why, host)),
    }
}

fn not_joined(why: &NotJoined, host: &str) -> String {
    match why {
        NotJoined::Nobody => {
            "No Mac answers to this name. Check the name, and that both are in the same network."
                .into()
        }
        NotJoined::NotAllowed => {
            format!("macOS does not let Millryte use the local network. {ALLOW}")
        }
        NotJoined::NotLetting => {
            "That Mac is not letting others join. Choose Let Another Mac Join there first. If it is not in the menu there, update Millryte on that Mac.".into()
        }
        NotJoined::Itself => "That is this Mac.".into(),
        NotJoined::Versions(u) => format!(
            "{}. Their versions do not fit together.",
            versions(*u, host)
        ),
        NotJoined::Refused => "It was not approved.".into(),
        NotJoined::Cut => "The connection was lost, or nobody answered in time.".into(),
        NotJoined::Wrong => {
            "The other end did not answer as Millryte does. Nothing was joined.".into()
        }
        NotJoined::NotSaved(why) => format!("It could not be saved: {why}."),
        NotJoined::OwnRecords(why) => format!("{why}."),
    }
}

pub fn letting(minutes: u64, host: &str) -> (String, String) {
    let m = if minutes == 1 { "minute" } else { "minutes" };
    (
        "Another Mac can join now".into(),
        format!("For {minutes} more {m}. Enter {host} there."),
    )
}

/// For `millryte status`, a line each.
pub fn lines(l: &LinkStatus) -> Vec<String> {
    let one = |(a, b): (String, String)| if b.is_empty() { a } else { format!("{a}. {b}") };
    let mut all: Vec<String> = l.wrong.iter().cloned().collect();
    all.extend(l.joined.as_ref().map(|j| {
        one(match l.leaving {
            true => leaving(j),
            false => joined(j),
        })
    }));
    all.extend(l.old.iter().flat_map(old));
    all.extend(l.joining.as_ref().map(|j| match j {
        // It is a question for the user, and only the menu can take the answer.
        Joining::Compare { .. } => format!("{}. Answer in the menu.", joining(j).0),
        _ => one(joining(j)),
    }));
    all.extend(l.letting.as_ref().map(|(m, h)| one(letting(*m, h))));
    all.extend(l.asking.iter().map(|a| one(asking(a))));
    all.extend(
        l.macs
            .iter()
            .map(|m| format!("{}: {}", called(m, &l.macs), approved(m))),
    );
    all.extend(listens(l).map(|t| format!("{t}.")));
    all
}
