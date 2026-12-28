//! What another Mac may have this one do. The rules are in docs/mac-agreement.md; "part 1" and so on point there.
//!
//! | File | What |
//! |---|---|
//! | `list.rs` | Reads the fixed lists, part 7 |
//! | `check.rs` | The one check on the Mac with the records, part 3 |
//! | `calls.rs` | The numbers of the calls, and what became of each, part 5 |
//! | `left.rs` | Ends what an app that was killed has left running, part 8 |
//! | `link.rs` | One stream to the other Mac, whatever makes the connection |
//! | `socket.rs` | Reads a socket so that its end is always noticed |
//! | `serve.rs` | Answers a stream on the Mac with the records, parts 1, 5 and 8 |
//! | `pass.rs` | On a joined Mac, passes on what its agents say at `calls.sock`, part 1 |
//! | `side.rs` | What the app holds of it, and what a change of the role does to it |
//! | `run.rs` | Starts the tool for a call that has passed the check, and ends it, parts 5 and 8 |
//!
//! **The app does not start any of this yet.** The launcher and an agent's connection already ask at `calls.sock` on a joined Mac, but no Mac can
//! send a call before the link has streams.

pub mod calls;
pub mod check;
pub mod left;
pub mod link;
pub mod list;
pub mod pass;
pub mod run;
pub mod serve;
pub mod side;
pub mod socket;
