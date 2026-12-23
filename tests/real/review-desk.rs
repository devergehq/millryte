//! A made-up store for Review Desk, written by its own code. `scripts/real-tools.sh` runs this inside a copy of Review Desk.
//! Review 1 has all that a person signs off, and an agent writes to review 2 during the update.

use review_desk_store::*;

fn main() {
    let s = Store::open(std::env::args().nth(1).unwrap()).unwrap();
    for pr in [1, 2] {
        let new = NewReview {
            repo: "made-up/mill".into(),
            pr,
            head_sha: "c0ffee1".into(),
            round: 1,
            title: Some("The stone turns".into()),
            ..Default::default()
        };
        assert_eq!(s.create_review(new).unwrap().id, pr);
    }
    let brief = NewBrief {
        problem: "The stone stands still.".into(),
        ..Default::default()
    };
    s.put_brief(1, brief).unwrap();
    let shown = s.brief_sha256(1).unwrap();
    s.confirm_brief(1, Actor::Developer, &shown).unwrap();
    let finding = NewFinding {
        lens: "correctness".into(),
        file: Some("src/stone.rs".into()),
        line: Some(7),
        claim: "It turns the wrong way.".into(),
        ..Default::default()
    };
    s.add_finding(1, finding).unwrap();
    s.put_draft(1, NewDraft::ready("The approach fits."))
        .unwrap();
    let shown = s.draft_shown(1).unwrap();
    let event = ReviewEvent::RequestChanges;
    s.approve_draft(1, event, Actor::Developer, &shown).unwrap();
    s.ask_session(1, ReviewLayerName::Draft, "Which way is right?")
        .unwrap();
}
