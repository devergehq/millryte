//! What another Mac may have this one do. The rules are in docs/mac-agreement.md; "part 1" and so on point there.
//!
//! | File | What |
//! |---|---|
//! | `list.rs` | Reads the fixed lists, part 7 |
//! | `check.rs` | The one check on the Mac with the records, part 3 |
//! | `calls.rs` | The numbers of the calls, and what became of each, part 5 |
//! | `left.rs` | Ends what an app that was killed has left running, part 8 |
//! | `link.rs` | One stream to the other Mac, whatever makes the connection |
//! | `serve.rs` | Answers a stream on the Mac with the records, parts 1, 5 and 8 |
//! | `pass.rs` | On a joined Mac, passes on what its agents say at `calls.sock`, part 1 |
//! | `run.rs` | Starts the tool for a call that has passed the check, and ends it, parts 5 and 8 |
//!
//! **Nothing here is used yet.** No Mac can send a call before there is a link.

pub mod calls;
pub mod check;
pub mod left;
pub mod link;
pub mod list;
pub mod pass;
pub mod run;
pub mod serve;
