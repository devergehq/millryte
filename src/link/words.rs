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

/// Without the last full stop.
pub const TOO_LONG: &str =
    "Counting this Mac's own records took too long, so it has not joined, and nothing was changed. Try again when this Mac is less busy";

/// Before anything has begun.
pub fn own_records(why: &str) -> String {
    format!("This Mac's own records could not be set aside, so it cannot join. {why}")
}

/// What the user has to know about this Mac's own records, a paragraph each.
pub fn old(o: &Old) -> Vec<String> {
    let mut all = vec![];
    if let Some(why) = &o.not_left {
        all.push(format!(
            "Leaving is not finished: {why}. This Mac is still joined. Millryte is setting its own records aside again. After that you can \
             leave once more."
        ));
    }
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

/// For `moves.json`. **It does not say that everything has stopped**: commands and agents on this Mac look at `mac.json` only.
pub fn unclear(why: &str) -> String {
    format!(
        "Millryte cannot tell whether this Mac still has the records, so it starts no tool and connects to no other Mac. Nothing was deleted. \
         The reason: {why}."
    )
}

/// To whoever calls while the records move. Without the last full stop, because more follows.
pub const MOVING: &str = "The records are being moved to another Mac. Try again in a few minutes";

/// The same on this Mac, for its own agents.
pub const MOVES_HERE: &str =
    "The records are being moved between this Mac and another one. Try again in a few minutes";

/// Without the last full stop.
pub const NOT_WHILE_MOVING: &str =
    "The records are being moved to or from this Mac. Wait until that is done";

/// Without the last full stop. The user reads it when joining again and leaving are refused.
pub const NOT_FINISHED: &str =
    "The records were being moved when this Mac lost its key, and that was not finished. Nothing was changed, so that no records are lost";

// Why a move ends or waits. Each without the last full stop, and none approved yet: nothing in the app can begin a move.
pub const MOVE_NOT_NOW: &str = "The records cannot be moved now";
pub const MOVE_NO_LIST: &str = "The other Mac is not on this Mac's list any more";
pub const MOVE_LIST_TOO_LONG: &str =
    "The list of the approved Macs is too long, or has an entry that is damaged";
pub const MOVE_UNSURE: &str =
    "It is not known yet whether the last step of the move is saved. Nobody uses the records now. Millryte looks again every second";
pub const MOVE_NO_ANSWER: &str = "The other Mac did not answer in time";
/// After an error on the way back, as long as somebody goes on with it.
pub const MOVE_NOT_BACK: &str =
    "The records could not be put back yet. Nobody uses them now. Millryte tries again by itself";
pub const MOVE_NOT_CHECKED: &str = "The other Mac did not say in time that its copy is whole";
/// The folders can be fetched again only with the list.
pub const MOVE_LIST_GONE: &str =
    "The list of the copy cannot be read on this Mac, so nothing is fetched again. The other Mac keeps the records in its archive until this is done. Delete nothing there";
pub const MOVE_NO_COPY: &str = "The other Mac does not have the copy any more";
pub const MOVE_CHANGED: &str = "Another program has written to the records meanwhile";
pub const MOVE_COPY_GONE: &str =
    "A part of the copy is missing on this Mac. It is fetched again as soon as the other Mac can be reached";
pub const MOVE_GIVEN_UP: &str =
    "The other Mac has given the move up, and this one has written down already that the records are there. Nobody uses them now. Change nothing";
pub const MOVE_LOST: &str =
    "The copy is gone on both Macs, and cannot be made again from the records in the archive. Nothing was deleted";

pub fn move_ended(why: &str) -> String {
    format!("The records were not moved, and this Mac uses them as before: {why}.")
}

pub fn move_tried(what: &str) -> String {
    format!("The records have been moved, and not every tool is as before: {what}")
}

/// Without the last full stop.
pub fn records_have_moved(to: &str) -> String {
    format!(
        "This Mac's records have moved to {to}. Those that are still here are old, so this Mac cannot leave and use them"
    )
}

/// `file` is what Millryte cannot use. On the Mac with the records it stops the notices to the sessions of all Macs, its own too, and on a
/// joined one those to its own.
pub fn not_told(file: &str, all: bool) -> String {
    let who = match all {
        true => "Agents are not told of new posts and questions at the moment, on this Mac or on another one",
        false => "Agents on this Mac are not told of new posts and questions at the moment",
    };
    format!("{who}. Millryte cannot use its file {file}. It keeps trying, and the log says why.")
}

pub fn not_begun(why: &str) -> String {
    format!("The other Mac could not be added. The reason: {why}.")
}

pub fn removed_not_saved(name: &str) -> String {
    format!("{name} is cut off, but that could not be saved. Millryte keeps trying. Do not quit it before this message is gone.")
}

// The right to sign off: every text about it is here.

/// Follows the state of the connection.
fn sign_off(may: bool) -> &'static str {
    match may {
        true => "May sign off",
        false => "May not sign off",
    }
}

/// What that means, in the menu of the Mac with the records.
pub fn sign_off_means(may: bool) -> &'static str {
    match may {
        true => "What is decided on its pages counts as your decision.",
        false => "It can read everything and write messages. It cannot confirm, choose, approve or decide about rules.",
    }
}

/// It opens a question.
pub const LET_SIGN_OFF: &str = "Let It Sign Off…";
pub const STOP_SIGN_OFF: &str = "Stop Letting It Sign Off";
/// The button that says yes.
pub const LETS_SIGN_OFF: &str = "Let It Sign Off";

/// The question before it: its title and its text.
pub fn to_let_sign_off(name: &str) -> (String, String) {
    (
        format!("Let {name} sign off?"),
        format!(
            "What is confirmed, chosen, approved or decided on the pages on {name} then counts as your decision. Allow it only for a Mac \
             that you sit at yourself. Programs and agents there run as you, so trust them as much as those on this Mac. You can switch \
             it off here at any time."
        ),
    )
}

/// The click was for an entry of the list that is not there any more.
pub fn sign_off_too_late(name: &str) -> String {
    format!("{name} has left or joined again since you clicked. Nothing was changed.")
}

/// It was to be allowed to sign off.
pub fn may_not_yet(name: &str, why: &str) -> String {
    format!("{name} may still not sign off, because that could not be saved. The reason: {why}.")
}

pub fn may_not_unsaved(name: &str) -> String {
    format!("{name} may not sign off any more, but that could not be saved. Millryte keeps trying. Do not quit it before this message is gone.")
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

/// Why a joined Mac is not asked about its sessions.
pub fn not_asked(name: &str, fits: Option<Update>) -> String {
    fits.map_or_else(|| format!("{name} is not connected"), |u| versions(u, name))
}

pub fn takes_no_questions(name: &str) -> String {
    format!("{name} takes no questions about its sessions at the moment")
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
        (None, true) => format!("Connected. {}", sign_off(m.sign_off)),
        (None, false) => format!("Not connected. {}", sign_off(m.sign_off)),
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

/// macOS 14 does not ask about the local network, and has no page for it in System Settings. A version that cannot be read is a new one.
fn has_page(version: &str) -> bool {
    let first = version.split('.').next().and_then(|v| v.parse().ok());
    first.is_none_or(|v: u32| v >= 15)
}

/// Whether this Mac has that page.
pub fn network_page() -> bool {
    let mut text = [0u8; 32];
    let mut size = text.len();
    // SAFETY: macOS writes at most `size` bytes, and says how many.
    let bad = unsafe {
        let to = text.as_mut_ptr().cast();
        let none = std::ptr::null_mut();
        libc::sysctlbyname(c"kern.osproductversion".as_ptr(), to, &mut size, none, 0)
    };
    let text = std::str::from_utf8(&text[..size.min(32)]).unwrap_or("");
    has_page(if bad == 0 {
        text.trim_end_matches('\0')
    } else {
        ""
    })
}

pub fn joining(j: &Joining) -> (String, String) {
    joining_with(j, network_page())
}

fn joining_with(j: &Joining, page: bool) -> (String, String) {
    match j {
        Joining::Looking { host, so_far: None } => (format!("Looking for {host}…"), String::new()),
        Joining::Looking {
            host,
            so_far: Some(why),
        } => {
            let what = match (why, page) {
                (NotJoined::NotAllowed, _) => "macOS does not let Millryte use the local network. If it asks, allow it. Otherwise turn Millryte on in System Settings, Privacy & Security, Local Network.",
                (NotJoined::NoAnswer, true) => "If macOS asks about the local network, allow it. That Mac was found, but does not answer yet.",
                (NotJoined::NoAnswer, false) => "That Mac was found, but does not answer yet.",
                (_, true) => "If macOS asks about the local network, allow it. Otherwise check the name.",
                (_, false) => "Check the name, and that both are in the same network.",
            };
            (format!("Still looking for {host}…"), what.into())
        }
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
        Joining::Failed { host, why } => (
            format!("Could not join {host}"),
            not_joined(why, host, page),
        ),
    }
}

fn not_joined(why: &NotJoined, host: &str, page: bool) -> String {
    // Both reasons, because macOS does not always say that it is the one.
    let or_macos = if page {
        format!(" Or macOS may not let Millryte use the local network yet. {ALLOW}")
    } else {
        String::new()
    };
    match why {
        NotJoined::Nobody => format!(
            "No Mac has answered to this name. Check the name, and that both are in the same network.{or_macos}"
        ),
        NotJoined::NoAnswer => format!(
            "That Mac was found, but did not answer. Check that it is awake and in the same network.{or_macos}"
        ),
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
    let one = |(a, b): (String, String)| match a.ends_with('…') {
        _ if b.is_empty() => a,
        true => format!("{a} {b}"),
        false => format!("{a}. {b}"),
    };
    let mut all: Vec<String> = l.wrong.iter().cloned().collect();
    all.extend(l.joined.as_ref().map(|j| {
        one(match l.leaving {
            true => leaving(j),
            false => joined(j),
        })
    }));
    all.extend(l.old.iter().flat_map(old));
    // The menu shows the folder in the Finder.
    let done = |o: &&Old| !o.is_unfinished() && !o.folder.as_os_str().is_empty();
    all.extend(l.old.iter().filter(done).map(|o| {
        format!(
            "This Mac's own records are set aside in {}",
            o.folder.display()
        )
    }));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_14_is_not_sent_to_a_page_that_it_does_not_have() {
        for (version, is) in [
            ("14.4", false),
            ("15.0", true),
            ("26.6.1", true),
            ("", true),
        ] {
            assert_eq!(has_page(version), is, "{version}");
        }
        for why in [NotJoined::Nobody, NotJoined::NoAnswer] {
            let host = "studio.local".to_owned();
            let so_far = Some(why.clone());
            let looking = Joining::Looking {
                host: host.clone(),
                so_far,
            };
            for j in [looking, Joining::Failed { host, why }] {
                assert!(joining_with(&j, true).1.contains("macOS"), "{j:?}");
                let old = joining_with(&j, false).1;
                assert!(!old.contains("macOS") && !old.contains("Settings"), "{old}");
            }
        }
    }

    #[test]
    fn a_line_has_no_full_stop_after_dots() {
        let l = LinkStatus {
            joining: Some(Joining::Looking {
                host: "studio.local".into(),
                so_far: Some(NotJoined::NotAllowed),
            }),
            ..LinkStatus::default()
        };
        let line = &lines(&l)[0];
        assert!(
            line.starts_with("Still looking for studio.local… macOS does not"),
            "{line}"
        );
    }
}
