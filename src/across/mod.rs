//! What another Mac may have this one do. The rules are in docs/mac-agreement.md; "part 1" and so on point there.
//!
//! | File | What |
//! |---|---|
//! | `list.rs` | Reads the fixed lists, part 7 |
//! | `check.rs` | The one check on the Mac with the records, part 3 |
//!
//! **Nothing here is used yet.** No Mac can send a call before there is a link.

pub mod check;
pub mod list;
