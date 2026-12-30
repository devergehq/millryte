//! What the menu holds about other Macs, as plain data. The texts about their states are in src/link/words.rs.

use crate::layout::{entry, line, rows, short, Action, Entry, Mark, Question};
use millryte::link::{words, Approved, Asking, Joined, Joining, LinkState, LinkStatus, NotJoined};
use millryte::old_records::Old;
use millryte::update::words::day;

/// What a click does. Whatever lets a Mac in or takes one away asks first, in a window that stays as it is. The rows of an open menu can
/// change under the pointer, and a click could then be meant for another Mac.
#[derive(Debug, Clone, PartialEq)]
pub enum Click {
    LetJoin,
    StopLetting,
    /// The ticket of the question that was on the screen.
    Approve(u64, Question),
    Refuse(u64),
    Remove(String, Question),
    /// An approved Mac may sign off, or no longer.
    LetSignOff(Entered, Question),
    StopSignOff(Entered),
    /// Asks for the name, beginning with this one.
    Join(String),
    /// The number that was on the screen.
    Same(String, Question),
    NotSame(String),
    StopJoining,
    Leave(Question),
    /// Put away what did not work.
    Seen,
    /// The page of System Settings where the user allows the local network.
    AllowNetwork,
}

/// One entry of the list of approved Macs, as it was on the screen.
#[derive(Debug, Clone, PartialEq)]
pub struct Entered {
    pub id: String,
    /// Joined again, the same Mac has another entry.
    pub approval: u64,
    /// As the menu calls it.
    pub name: String,
}

impl Click {
    /// What the user is asked before it does anything. Every click is named here, so that nobody forgets a new one.
    pub fn asks(&self) -> Option<&Question> {
        match self {
            Click::Approve(_, q)
            | Click::Remove(_, q)
            | Click::LetSignOff(_, q)
            | Click::Same(_, q)
            | Click::Leave(q) => Some(q),
            // This one asks for a name, and lets nobody in by itself.
            Click::Join(_) => None,
            // Say no, take something back, or only show something.
            Click::Refuse(_)
            | Click::NotSame(_)
            | Click::StopLetting
            | Click::StopSignOff(_)
            | Click::StopJoining
            | Click::Seen
            | Click::AllowNetwork => None,
            // Whoever asks then still has to be approved.
            Click::LetJoin => None,
        }
    }
}

fn click(label: &str, c: Click) -> Entry {
    entry(label, Some(Action::Macs(c)))
}

fn under((label, below): (String, String), mark: Mark, children: Vec<Entry>) -> Entry {
    Entry {
        below: short(&below),
        mark: Some(mark),
        children,
        ..entry(&short(&label), None)
    }
}

fn question(title: String, text: &str, yes: &'static str) -> Question {
    let text = text.into();
    Question { title, text, yes }
}

pub fn to_approve(name: &str, number: &str, same_name: bool) -> Question {
    let same_name = if same_name {
        " Another Mac with this name is approved already, and stays approved."
    } else {
        ""
    };
    question(
        format!("Does {name} show {number}?"),
        &format!(
            "Approve it only if that Mac is in front of you and shows the same number. If it is another number, somebody may be in \
             between.{same_name}"
        ),
        "Approve",
    )
}

pub fn to_compare(name: &str, number: &str) -> Question {
    question(
        format!("Does {name} show {number}?"),
        &format!(
            "Go on only if you see the same number on that Mac. If it is another number, somebody may be in between.\n\nThis Mac then uses \
             the records on {name}. Its own are set aside, unchanged, and come back when it leaves. The tools stop for that."
        ),
        "Same Number",
    )
}

pub fn to_let_sign_off(name: &str) -> Question {
    let (title, text) = words::to_let_sign_off(name);
    question(title, &text, words::LETS_SIGN_OFF)
}

fn asking(a: &Asking) -> Entry {
    // The user here has said yes. Until the end they can still say no.
    let approved = a.waits_for_other || a.adding;
    let mark = if approved { Mark::Busy } else { Mark::Bad };
    let mut can = vec![];
    if !approved {
        let q = to_approve(&a.name, &a.number, a.same_name);
        can.push(click("Approve…", Click::Approve(a.ticket, q)));
    }
    can.push(click("Refuse", Click::Refuse(a.ticket)));
    under(words::asking(a), mark, can).id(format!("asking {}", a.ticket))
}

/// Whether the local network may be the reason, and System Settings has a page for it.
fn about_network(why: &NotJoined) -> bool {
    match why {
        NotJoined::NotAllowed => true,
        NotJoined::Nobody | NotJoined::NoAnswer => words::network_page(),
        _ => false,
    }
}

fn joining(j: &Joining) -> Entry {
    let stop = || click("Stop Joining", Click::StopJoining);
    let allow = || click("Open System Settings", Click::AllowNetwork);
    let (mark, can) = match j {
        Joining::Looking {
            so_far: Some(why), ..
        } if about_network(why) => (Mark::Busy, vec![allow(), stop()]),
        Joining::Looking { .. } | Joining::Waiting { .. } | Joining::SettingAside { .. } => {
            (Mark::Busy, vec![stop()])
        }
        Joining::Compare { name, number } => {
            let q = to_compare(name, number);
            let can = vec![
                click("Same Number…", Click::Same(number.clone(), q)),
                click("Another Number", Click::NotSame(number.clone())),
            ];
            (Mark::Bad, can)
        }
        Joining::Failed { host, why } => {
            let mut can = vec![
                click("Try Again…", Click::Join(host.clone())),
                click("Hide This", Click::Seen),
            ];
            if about_network(why) {
                can.insert(1, allow());
            }
            (Mark::Bad, can)
        }
    };
    let (label, below) = words::joining(j);
    let it = match j {
        // The reason can be long, and it is the whole point. So is what to do while it looks on.
        Joining::Failed { .. }
        | Joining::Looking {
            so_far: Some(_), ..
        } => {
            let mut all = rows(&below);
            all.push(line());
            all.extend(can);
            // What to do is needed at once, while macOS asks, and not only when this entry is opened.
            let at_once = match j {
                Joining::Looking { .. } => below.split(". ").next().unwrap_or(""),
                _ => "",
            };
            under((label, at_once.trim_end_matches('.').into()), mark, all)
        }
        _ => under((label, below), mark, can),
    };
    it.id("joining")
}

/// It can have joined again since its own records were set aside, also another Mac, so with a day the text says neither that it joined then,
/// nor where the newer records are. If they may have changed after they were counted, it does not say as of when they are.
fn to_leave(name: &str, old: Option<&Old>) -> Question {
    let as_they_were = match old.and_then(|o| o.set_aside).map(day) {
        _ if old.is_some_and(|o| !o.is_as_counted()) => String::new(),
        Some(day) => {
            format!(", as they were on {day}. What was written since then is not in them")
        }
        None => ", as they were when it joined".into(),
    };
    question(
        format!("Leave {name}?"),
        &format!(
            "This Mac uses its own records again{as_they_were}. The tools stop for a moment. Nothing is deleted on either Mac. \
             To join again, the number has to be compared anew."
        ),
        "Leave",
    )
}

fn joined(j: &Joined, l: &LinkStatus) -> Entry {
    if l.leaving {
        return under(words::leaving(j), Mark::Busy, vec![]).id("joined");
    }
    // On its way to join one again.
    let busy = l.joining.is_some();
    let (label, below) = words::joined(j);
    let mark = match j.state {
        _ if waits(l) => Mark::Bad,
        LinkState::Connected => Mark::Good,
        LinkState::Connecting => Mark::Busy,
        LinkState::CannotReach => Mark::Off,
        _ => Mark::Bad,
    };
    let mut can = rows(&below);
    can.extend(l.old.iter().flat_map(words::old).flat_map(|t| rows(&t)));
    if !can.is_empty() {
        can.push(line());
    }
    can.extend(match j.state {
        LinkState::NotAllowed => Some(click("Open System Settings", Click::AllowNetwork)),
        // It can have been removed there while it could not be told.
        LinkState::CannotReach
        | LinkState::Removed
        | LinkState::JoinAgain
        | LinkState::AnotherMac
            if !busy =>
        {
            Some(click("Join Again…", Click::Join(j.host.clone())))
        }
        _ => None,
    });
    let q = to_leave(&j.name, l.old.as_ref());
    let folder = l.old.as_ref().map(|o| o.folder.clone());
    if let Some(folder) = folder.filter(|f| !f.as_os_str().is_empty()) {
        let show = Action::Show(vec![folder]);
        can.push(entry(
            "Show This Mac's Own Records in the Finder",
            Some(show),
        ));
    }
    can.push(click(&format!("Leave {}…", j.name), Click::Leave(q)));
    under((label, String::new()), mark, can).id("joined")
}

fn approved(m: &Approved, all: &[Approved]) -> Entry {
    let name = words::called(m, all);
    let mark = match (m.versions, m.connected) {
        (Some(_), _) => Mark::Bad,
        (None, true) => Mark::Good,
        (None, false) => Mark::Off,
    };
    let q = question(
        format!("Remove {name}?"),
        "Its connection ends at once. It can join again only if you let it.",
        "Remove",
    );
    let remove = click("Remove…", Click::Remove(m.id.clone(), q));
    let entered = Entered {
        id: m.id.clone(),
        approval: m.approval,
        name: name.clone(),
    };
    // Off is quick, and can be taken back.
    let switch = if m.sign_off {
        click(words::STOP_SIGN_OFF, Click::StopSignOff(entered))
    } else {
        let q = to_let_sign_off(&name);
        click(words::LET_SIGN_OFF, Click::LetSignOff(entered, q))
    };
    let mut can = rows(words::sign_off_means(m.sign_off));
    can.extend([line(), switch.id("sign-off"), remove]);
    under((name, words::approved(m)), mark, can).id(&m.id)
}

/// This Mac's own records are not all set aside.
fn waits(l: &LinkStatus) -> bool {
    l.old.as_ref().is_some_and(|o| o.is_unfinished())
}

/// Joined, and nothing for the user to see at once.
fn calm(l: &LinkStatus) -> Option<&Joined> {
    let quiet = |j: &&Joined| matches!(j.state, LinkState::Connected | LinkState::Connecting);
    let j = l.joined.as_ref().filter(quiet)?;
    (!waits(l) && !l.leaving).then_some(j)
}

/// What the user has to see at once, for the menu itself.
pub fn first(l: &LinkStatus) -> Vec<Entry> {
    let mut all: Vec<Entry> = l.asking.iter().map(asking).collect();
    all.extend(l.joining.as_ref().map(joining));
    if let (Some(j), None) = (&l.joined, calm(l)) {
        all.push(joined(j, l));
    }
    all
}

/// "Other Macs", with everything else in it. None if there is nothing else.
pub fn entries(l: Option<&LinkStatus>) -> Option<Entry> {
    let normal = LinkStatus::default();
    let l = l.unwrap_or(&normal);
    let mut all = vec![];
    if let Some(w) = &l.wrong {
        all.extend(rows(w));
        if !l.stays {
            all.push(click("Hide This", Click::Seen));
        }
        all.push(line());
    }
    // One that needs the user stands in the menu itself: see `first`.
    let calm = calm(l);
    all.extend(calm.map(|j| joined(j, l)));
    if !l.macs.is_empty() {
        all.extend(l.macs.iter().map(|m| approved(m, &l.macs)));
        all.push(line());
    }
    if let Some((minutes, host)) = &l.letting {
        let (label, below) = words::letting(*minutes, host);
        all.push(Entry {
            below,
            ..entry(&label, None)
        });
        all.push(click("Stop Letting Macs Join", Click::StopLetting));
    } else if l.joined.is_none() && l.joining.is_none() && !l.broken {
        all.push(click("Let Another Mac Join", Click::LetJoin));
    }
    // One that others use cannot use another.
    if l.joined.is_none() && l.joining.is_none() && !l.listens && !l.broken {
        all.push(click("Join Another Mac…", Click::Join(String::new())));
    }
    if let Some(t) = words::listens(l) {
        all.extend([line(), entry(t, None)]);
    }
    let below = match (&l.wrong, calm, l.macs.len()) {
        (Some(_), ..) => "Something needs your attention".into(),
        (_, Some(j), _) => words::joined(j).0,
        _ if l.listens && l.macs.is_empty() => "Listening for another Mac".into(),
        _ if l.listens => {
            let on = l.macs.iter().filter(|m| m.connected).count();
            format!("Listening. {on} of {} connected", l.macs.len())
        }
        _ => String::new(),
    };
    let it = Entry {
        below: short(&below),
        mark: l.wrong.as_ref().map(|_| Mark::Bad),
        children: all,
        ..entry("Other Macs", None)
    };
    (!it.children.is_empty()).then_some(it)
}

/// One of each, for tests and pictures.
#[cfg(test)]
pub fn examples() -> Vec<(&'static str, Option<LinkStatus>)> {
    use millryte::link::{NotJoined, Update};
    let s = LinkStatus::default;
    let joined = |state| {
        Some(LinkStatus {
            joined: Some(Joined {
                name: "Studio".into(),
                host: "studio.local".into(),
                state,
            }),
            ..s()
        })
    };
    let with_old = |change: fn(&mut Old)| {
        let mut l = joined(LinkState::Connected);
        let mut old = Old {
            folder: "/m/old-records/20261228-101500".into(),
            ..Old::default()
        };
        change(&mut old);
        l.as_mut().unwrap().old = Some(old);
        l
    };
    let joining = |j| {
        Some(LinkStatus {
            joining: Some(j),
            ..s()
        })
    };
    let mac = |name: &str, connected, versions| Approved {
        id: name.into(),
        name: name.into(),
        connected,
        sign_off: false,
        approval: 0,
        versions,
    };
    let (host, name, number) = (
        || "studio.local".to_owned(),
        || "Studio".to_owned(),
        || "338 963".to_owned(),
    );
    let ask = Asking {
        ticket: 7,
        name: "Laptop".into(),
        number: number(),
        waits_for_other: false,
        adding: false,
        same_name: false,
    };
    let letting = LinkStatus {
        listens: true,
        letting: Some((9, host())),
        ..s()
    };
    vec![
        ("normal", None),
        ("letting", Some(letting.clone())),
        (
            "asking",
            Some(LinkStatus {
                asking: vec![ask.clone()],
                ..letting
            }),
        ),
        (
            "approved-here",
            Some(LinkStatus {
                listens: true,
                asking: vec![Asking {
                    waits_for_other: true,
                    ..ask.clone()
                }],
                ..s()
            }),
        ),
        (
            "adding",
            Some(LinkStatus {
                listens: true,
                asking: vec![Asking {
                    adding: true,
                    ..ask
                }],
                ..s()
            }),
        ),
        (
            "macs",
            Some(LinkStatus {
                listens: true,
                macs: vec![
                    mac("Laptop", true, None),
                    mac("Mini", false, None),
                    mac("Old Mac", false, Some(Update::Other)),
                ],
                ..s()
            }),
        ),
        (
            "may-sign-off",
            Some(LinkStatus {
                listens: true,
                macs: vec![
                    Approved {
                        sign_off: true,
                        ..mac("Laptop", true, None)
                    },
                    Approved {
                        sign_off: true,
                        ..mac("Mini", false, None)
                    },
                ],
                ..s()
            }),
        ),
        (
            "looking",
            joining(Joining::Looking {
                host: host(),
                so_far: None,
            }),
        ),
        (
            "still-looking",
            joining(Joining::Looking {
                host: host(),
                so_far: Some(NotJoined::Nobody),
            }),
        ),
        (
            "no-answer-yet",
            joining(Joining::Looking {
                host: host(),
                so_far: Some(NotJoined::NoAnswer),
            }),
        ),
        (
            "not-allowed-yet",
            joining(Joining::Looking {
                host: host(),
                so_far: Some(NotJoined::NotAllowed),
            }),
        ),
        (
            "no-answer",
            joining(Joining::Failed {
                host: host(),
                why: NotJoined::NoAnswer,
            }),
        ),
        (
            "nobody",
            joining(Joining::Failed {
                host: host(),
                why: NotJoined::Nobody,
            }),
        ),
        (
            "setting-aside",
            joining(Joining::SettingAside {
                name: name(),
                number: number(),
            }),
        ),
        (
            "own-records-wait",
            with_old(|o| o.waits = Some("floor (pid 812) still has a tool's data open".into())),
        ),
        (
            "not-left",
            with_old(|o| {
                o.not_left = Some("/m/Floor could not be put back: Permission denied (os error 13)".into())
            }),
        ),
        (
            "own-records-changed",
            with_old(|o| o.differs = vec!["Floor".into(), "Rulebook".into()]),
        ),
        (
            "damaged",
            joining(Joining::Failed {
                host: host(),
                why: NotJoined::OwnRecords(
                    "The records of Floor could not be counted, because they are damaged: file is not a database".into(),
                ),
            }),
        ),
        ("leaving", {
            let mut l = joined(LinkState::Connected);
            l.as_mut().unwrap().leaving = true;
            l
        }),
        (
            "compare",
            joining(Joining::Compare {
                name: name(),
                number: number(),
            }),
        ),
        (
            "waiting-for-approval",
            joining(Joining::Waiting {
                name: name(),
                number: number(),
            }),
        ),
        (
            "not-joined",
            joining(Joining::Failed {
                host: host(),
                why: NotJoined::NotLetting,
            }),
        ),
        ("joined", joined(LinkState::Connected)),
        ("cannot-reach", joined(LinkState::CannotReach)),
        ("not-allowed", joined(LinkState::NotAllowed)),
        ("another-mac", joined(LinkState::AnotherMac)),
        ("removed", joined(LinkState::Removed)),
        ("versions", joined(LinkState::Versions(Update::This))),
        ("join-again", joined(LinkState::JoinAgain)),
        (
            "not-told",
            Some(LinkStatus {
                wrong: Some(words::not_told("notices.db", true)),
                stays: true,
                ..s()
            }),
        ),
        (
            "wrong",
            Some(LinkStatus {
                wrong: Some(words::TOO_MANY.into()),
                ..s()
            }),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(e: &[Entry]) -> Vec<&Entry> {
        e.iter()
            .flat_map(|e| [vec![e], all(&e.children)].concat())
            .collect()
    }

    fn clicks(l: Option<&LinkStatus>) -> Vec<Click> {
        let mut top = l.map(first).unwrap_or_default();
        top.extend(entries(l));
        let of = all(&top).into_iter().filter_map(|e| e.action.clone());
        of.filter_map(|a| match a {
            Action::Macs(c) => Some(c),
            // Only looks at a folder.
            Action::Show(_) => None,
            other => panic!("{other:?}"),
        })
        .collect()
    }

    fn of(name: &str) -> Option<LinkStatus> {
        let mut all = examples().into_iter();
        all.find(|(n, _)| *n == name).unwrap().1
    }

    #[test]
    fn a_mac_on_its_own_has_one_quiet_entry() {
        assert_eq!(clicks(None), [Click::LetJoin, Click::Join(String::new())]);
        let e = entries(None).unwrap();
        assert_eq!((&*e.label, &*e.below, e.mark), ("Other Macs", "", None));
    }

    #[test]
    fn approving_asks_first_with_the_number_that_was_clicked() {
        let l = of("asking").unwrap();
        let c = clicks(Some(&l));
        let Some(Click::Approve(7, q)) = c.iter().find(|c| matches!(c, Click::Approve(..))) else {
            panic!("{c:?}");
        };
        assert!(q.title.contains("Laptop") && q.title.contains("338 963"));
        assert!(c.contains(&Click::Refuse(7)));
        // Approved here: it is the other user's turn, or the tools stop for a moment. There is nothing more to approve.
        for name in ["approved-here", "adding"] {
            let l = of(name).unwrap();
            let c = clicks(Some(&l));
            assert!(!c.iter().any(|c| matches!(c, Click::Approve(..))), "{c:?}");
            assert!(c.contains(&Click::Refuse(7)), "{name}");
            assert_eq!(first(&l)[0].mark, Some(Mark::Busy), "{name}");
        }
    }

    #[test]
    fn whatever_lets_a_mac_in_or_takes_one_away_asks_first() {
        let mut seen = std::collections::BTreeSet::new();
        for (name, l) in examples() {
            for c in clicks(l.as_ref()) {
                let (what, yes) = match &c {
                    Click::Approve(..) => ("approve", Some("Approve")),
                    Click::Remove(..) => ("remove", Some("Remove")),
                    Click::LetSignOff(..) => ("let sign off", Some("Let It Sign Off")),
                    Click::Same(..) => ("same", Some("Same Number")),
                    Click::Leave(_) => ("leave", Some("Leave")),
                    _ => ("else", None),
                };
                seen.insert(what);
                assert_eq!(c.asks().map(|q| q.yes), yes, "{name}: {c:?}");
            }
        }
        assert_eq!(seen.len(), 6, "{seen:?}");
    }

    #[test]
    fn return_means_no() {
        let [no, yes] = to_approve("Laptop", "338 963", false).buttons();
        assert_eq!(no, ("Not Now", crate::layout::RETURN));
        assert_eq!(yes, ("Approve", ""));
    }

    #[test]
    fn approving_says_that_a_mac_with_this_name_is_there_already() {
        let says = |same| to_approve("Laptop", "338 963", same).text;
        let already = "Another Mac with this name is approved already";
        assert!(says(true).contains(already) && !says(false).contains(already));
        // And the menu passes it on.
        let mut l = of("asking").unwrap();
        l.asking[0].same_name = true;
        let c = clicks(Some(&l));
        assert!(c
            .iter()
            .filter_map(Click::asks)
            .any(|q| q.text.contains(already)));
    }

    #[test]
    fn it_offers_only_what_is_possible() {
        let may = |name: &str| {
            let c = clicks(of(name).as_ref());
            (
                c.contains(&Click::LetJoin),
                c.iter().any(|c| matches!(c, Click::Join(_))),
                c.iter().any(|c| matches!(c, Click::Leave(_))),
            )
        };
        assert_eq!(may("macs"), (true, false, false), "others use this one");
        assert_eq!(may("joined"), (false, false, true));
        assert_eq!(may("cannot-reach"), (false, true, true));
        assert_eq!(may("removed"), (false, true, true));
        assert_eq!(may("compare"), (false, false, false));
        assert_eq!(may("not-joined"), (false, true, false));
        // Seen without opening the entry.
        let asks = "If macOS asks about the local network, allow it";
        let no = "macOS does not let Millryte use the local network";
        for (name, says) in [
            ("still-looking", asks),
            ("no-answer-yet", asks),
            ("not-allowed-yet", no),
        ] {
            assert_eq!(first(&of(name).unwrap())[0].below, says, "{name}");
        }
        // Wherever the local network may be the reason, the way to that setting is there.
        for name in [
            "not-allowed",
            "still-looking",
            "no-answer-yet",
            "not-allowed-yet",
            "nobody",
            "no-answer",
        ] {
            assert!(
                clicks(of(name).as_ref()).contains(&Click::AllowNetwork),
                "{name}"
            );
        }
        for name in [
            "looking",
            "still-looking",
            "no-answer-yet",
            "not-allowed-yet",
        ] {
            assert!(
                clicks(of(name).as_ref()).contains(&Click::StopJoining),
                "{name}"
            );
        }
    }

    #[test]
    fn the_question_before_joining_says_what_becomes_of_the_own_records_and_the_menu_shows_them() {
        let q = to_compare("Studio", "338 963").text;
        assert!(q.contains("Its own are set aside, unchanged, and come back when it leaves"));
        let show = |name: &str| {
            let l = of(name).unwrap();
            let mut top = first(&l);
            top.extend(entries(Some(&l)));
            let shows = |e: &&&Entry| matches!(&e.action, Some(Action::Show(f)) if f[0].ends_with("20261228-101500"));
            all(&top).iter().filter(shows).count()
        };
        assert_eq!(
            (show("own-records-wait"), show("own-records-changed")),
            (1, 1)
        );
        assert_eq!(show("joined"), 0, "nothing is known of a folder");
        // Something waits for the user, and only then.
        assert!(of("own-records-wait").unwrap().needs_attention());
        assert!(of("not-left").unwrap().needs_attention());
        assert!(!of("own-records-changed").unwrap().needs_attention());
        assert_eq!(clicks(of("leaving").as_ref()), []);
    }

    #[test]
    fn the_question_before_leaving_says_from_which_day_the_own_records_are_if_that_is_known() {
        let asks_in = |name: &str, set_aside| {
            let mut l = of(name).unwrap();
            let old = l.old.get_or_insert_default();
            old.set_aside = set_aside;
            let mut all = clicks(Some(&l)).into_iter();
            let q = all.find_map(|c| match c {
                Click::Leave(q) => Some(q),
                _ => None,
            });
            q.unwrap().text
        };
        let asks = |set_aside| asks_in("joined", set_aside);
        let rest = "The tools stop for a moment. Nothing is deleted on either Mac. To join again, the number has to be compared anew.";
        let at = 1_798_469_399;
        let day = day(at);
        assert!(day.ends_with(" December 2026"), "{day}");
        assert_eq!(
            asks(Some(at)),
            format!("This Mac uses its own records again, as they were on {day}. What was written since then is not in them. {rest}")
        );
        let without =
            format!("This Mac uses its own records again, as they were when it joined. {rest}");
        assert_eq!(asks(None), without);
        // They may not be as they were on that day.
        for name in ["own-records-changed", "own-records-wait", "not-left"] {
            for set_aside in [Some(at), None] {
                let says = asks_in(name, set_aside);
                assert_eq!(
                    says,
                    format!("This Mac uses its own records again. {rest}"),
                    "{name}"
                );
            }
        }
        let mut old = Old {
            set_aside: Some(at),
            ..Old::default()
        };
        assert!(to_leave("Studio", Some(&old)).text.contains(&day));
        old.not_yet = true;
        let says = to_leave("Studio", Some(&old)).text;
        assert_eq!(says, format!("This Mac uses its own records again. {rest}"));
        // Nothing at all is known of them.
        let l = of("joined").unwrap();
        assert!(l.old.is_none());
        let mut all = clicks(Some(&l)).into_iter();
        assert!(all.any(|c| matches!(c, Click::Leave(q) if q.text == without)));
    }

    #[test]
    fn nothing_is_offered_that_would_do_nothing() {
        let wrong = |change: fn(&mut LinkStatus)| {
            let mut l = of("wrong").unwrap();
            change(&mut l);
            clicks(Some(&l))
        };
        assert!(wrong(|_| {}).contains(&Click::Seen));
        assert!(!wrong(|l| l.stays = true).contains(&Click::Seen));
        let broken = wrong(|l| (l.stays, l.broken) = (true, true));
        assert_eq!(broken, [], "its list cannot be read");
        // On its way to join again.
        let mut l = of("cannot-reach").unwrap();
        l.joining = of("looking").unwrap().joining;
        let c = clicks(Some(&l));
        assert!(!c.iter().any(|c| matches!(c, Click::Join(_))), "{c:?}");
    }

    #[test]
    fn two_macs_with_one_name_can_be_told_apart() {
        let mut l = of("macs").unwrap();
        l.macs.truncate(2);
        for (m, id) in l.macs.iter_mut().zip(["3f9a11c25e", "80aa11c25e"]) {
            (m.id, m.name) = (id.into(), "Laptop".into());
        }
        let titles = clicks(Some(&l)).into_iter().filter_map(|c| match c {
            Click::Remove(id, q) => Some((id, q.title)),
            _ => None,
        });
        for (id, title) in titles.clone() {
            assert_eq!(title, format!("Remove Laptop (key {})?", &id[..8]));
        }
        assert_eq!(titles.count(), 2);
    }

    #[test]
    fn each_mac_says_whether_it_may_sign_off_and_offers_the_other() {
        let shown = |name: &str| {
            let e = entries(of(name).as_ref()).unwrap();
            let its = |e: &Entry| (e.label.clone(), e.below.clone(), e.children.clone());
            e.children.iter().take(2).map(its).collect::<Vec<_>>()
        };
        let labels = |e: &[Entry]| e.iter().map(|e| e.label.clone()).collect::<Vec<_>>();
        let off = shown("macs");
        assert_eq!(off[0].1, "Connected. May not sign off");
        assert_eq!(off[1].1, "Not connected. May not sign off");
        assert!(labels(&off[0].2).contains(&words::LET_SIGN_OFF.to_owned()));
        assert!(!labels(&off[0].2).contains(&words::STOP_SIGN_OFF.to_owned()));
        let on = shown("may-sign-off");
        assert_eq!(on[0].1, "Connected. May sign off");
        // Easy to find for one that left while this Mac could not be reached.
        assert_eq!(on[1].1, "Not connected. May sign off");
        assert!(!labels(&on[0].2).contains(&words::LET_SIGN_OFF.to_owned()));
        assert!(labels(&on[0].2).contains(&words::STOP_SIGN_OFF.to_owned()));
        // Nothing of the longer texts is cut off, and `millryte status` says the same.
        for (e, may) in [(&off[0], false), (&on[0], true)] {
            let all = labels(&e.2).join(" ");
            assert!(all.contains(words::sign_off_means(may)), "{all}");
        }
        let said = words::lines(&of("may-sign-off").unwrap()).join(" ");
        assert!(said.contains("Laptop: Connected. May sign off"), "{said}");
    }

    #[test]
    fn the_question_about_signing_off_names_the_one_mac_that_was_clicked() {
        let mut l = of("macs").unwrap();
        l.macs.truncate(2);
        for (m, (id, approval)) in l
            .macs
            .iter_mut()
            .zip([("3f9a11c25e", 3), ("80aa11c25e", 4)])
        {
            (m.id, m.approval, m.name) = (id.into(), approval, "Laptop".into());
        }
        let all: Vec<_> = clicks(Some(&l))
            .into_iter()
            .filter_map(|c| match c {
                Click::LetSignOff(e, q) => Some((e, q)),
                _ => None,
            })
            .collect();
        assert_eq!((all[0].0.approval, all[1].0.approval, all.len()), (3, 4, 2));
        for (e, q) in all {
            let name = format!("Laptop (key {})", &e.id[..8]);
            assert_eq!(
                (&e.name, &q.title),
                (&name, &format!("Let {name} sign off?"))
            );
            assert!(q
                .text
                .contains(&format!("on the pages on {name} then counts")));
            assert_eq!(q.buttons()[0], ("Not Now", crate::layout::RETURN));
        }
    }

    #[test]
    fn with_the_port_taken_it_does_not_say_that_it_listens() {
        let mut l = of("letting").unwrap();
        l.port_taken = true;
        assert!(!words::lines(&l).join(" ").contains(words::LISTENS));
        let all_of = entries(Some(&l)).unwrap().children;
        assert!(!all_of.iter().any(|e| e.label.contains(words::LISTENS)));
    }

    #[test]
    fn the_menu_says_that_it_listens_and_every_state_in_words() {
        for (name, l) in examples() {
            let mut top = l.as_ref().map(first).unwrap_or_default();
            top.extend(entries(l.as_ref()));
            let text: Vec<_> = all(&top)
                .iter()
                .map(|e| format!("{} {}", e.label, e.below))
                .collect();
            // A long sentence has several rows.
            let text = text
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            assert_eq!(
                text.contains(words::LISTENS),
                l.is_some_and(|l| l.listens),
                "{name}"
            );
            let says = match name {
                "joined" => "Joined to Studio",
                "adding" => "Adding Laptop",
                "may-sign-off" => "Not connected. May sign off",
                "waiting-for-approval" => "Waiting for approval on Studio",
                "cannot-reach" => "Cannot reach Studio",
                "removed" => "Studio has removed this Mac",
                "versions" => "Update Millryte on this Mac",
                "not-allowed" => "Privacy & Security, Local Network",
                "compare" => "Does Studio show 338 963?",
                "looking" => "Looking for studio.local",
                "setting-aside" => "Joining Studio",
                "own-records-wait" => "floor (pid 812) still has a tool's data open",
                "not-left" => "Leaving is not finished: /m/Floor could not be put back",
                "own-records-changed" => "The records of Floor and Rulebook changed",
                "damaged" => "because they are damaged",
                "leaving" => "Leaving Studio",
                "still-looking" | "no-answer-yet" | "not-allowed-yet" => {
                    "Still looking for studio.local"
                }
                "no-answer" => "That Mac was found, but did not answer",
                "nobody" => "macOS may not let Millryte use the local network yet",
                "another-mac" => "is not Studio",
                "join-again" => "has to join Studio again",
                "not-joined" => "Could not join",
                _ => "Other Macs",
            };
            assert!(text.contains(says), "{name}: {text}");
            assert_eq!(
                text.matches(says).count(),
                1 + usize::from(name == "joined"),
                "{name}: {text}"
            );
        }
    }
}
