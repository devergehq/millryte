//! A made-up store for Drafting Desk, written by its own code. `scripts/real-tools.sh` runs this inside a copy of Drafting Desk.
//! One session has all that a person signs off, and an agent writes to the other one during the update.

use drafting_desk_store::*;

fn main() {
    let at = std::env::args().nth(1).unwrap();
    let mut s = Store::open(at.as_ref()).unwrap();
    for title in ["A made-up mill", "The agent writes here"] {
        s.create_session(NewSession {
            title: title.into(),
            source_kind: SourceKind::Idea,
            source_ref: None,
            source_text: "Grind the corn, but not the miller.".into(),
            tier: Tier::Full,
            area: None,
        })
        .unwrap();
    }
    let slug = "a-made-up-mill";
    for text in ["The stone turns", "The flour is dry"] {
        s.add_requirement(
            slug,
            NewRequirement {
                kind: RequirementKind::Criterion,
                origin: Origin::Developer,
                source_quote: None,
                text: text.into(),
                spec: None,
            },
        )
        .unwrap();
    }
    let link = || NewLink {
        requirement: "R-1".into(),
        role: Role::Satisfies,
        rationale: "It is what turns".into(),
    };
    let option = |label: &str, why: Option<&str>| NewOption {
        label: label.into(),
        summary: format!("Driven by {label}"),
        rejected_reason: why.map(Into::into),
    };
    s.add_decision(
        slug,
        NewDecision {
            title: "What turns the stone".into(),
            context: "There is a river.".into(),
            chosen: option("water", None),
            rejected: vec![option("wind", Some("It is calm here"))],
            links: vec![link()],
            supersedes: None,
            meta: Default::default(),
            refs: vec![],
        },
    )
    .unwrap();
    s.add_sheet(
        slug,
        NewSheet {
            kind: SheetKind::Sequence,
            title: "From river to stone".into(),
            body: "The wheel turns the stone.".into(),
            mermaid: "sequenceDiagram\n  River->>Wheel: water".into(),
            author: Author::Agent,
            links: vec![link()],
            supersedes: None,
            alias: None,
            refs: vec![],
        },
    )
    .unwrap();
    let signed = s.confirm_all(slug, "A. Miller").unwrap();
    assert_eq!(signed.len(), 4, "{signed:?}");
    s.developer_says(
        slug,
        DeveloperMessage::Say {
            section: "backend".into(),
            reference: Some("R-1".into()),
            body: "How fast does it turn?".into(),
        },
    )
    .unwrap();
}
