//! What another Mac may have this one do. The rules are in docs/mac-agreement.md; "part 1" and so on point there.
//!
//! | File | What |
//! |---|---|
//! | `list.rs` | Reads the fixed lists, part 7 |
//! | `check.rs` | The one check on the Mac with the records, part 3 |
//! | `allele.rs` | Asks the Allele of this Mac about its sessions, and gives it each notice once, part 9 |
//! | `notices.rs` | Which notices that was given, and which sessions it has listed, part 9 |
//! | `calls.rs` | The numbers of the calls, and what became of each, part 5 |
//! | `folder.rs` | The folder of a call, with the files that came with it, part 6 |
//! | `out.rs` | What an export has written there, for the way back, part 6 |
//! | `left.rs` | Ends what an app that was killed has left running, part 8 |
//! | `link.rs` | One stream to the other Mac, whatever makes the connection |
//! | `socket.rs` | Reads a socket so that its end is always noticed |
//! | `request.rs` | What a request for a page may say, part 3 |
//! | `pages.rs` | Gets a page from the tool on the Mac with the records, part 1 |
//! | `change.rs` | Makes a change on a page there, once, parts 1 and 5 |
//! | `serve.rs` | Answers a stream on the Mac with the records, parts 1, 5 and 8 |
//! | `pass.rs` | On a joined Mac, passes on what its agents say at `calls.sock`, part 1 |
//! | `front.rs` | On a joined Mac, answers the browser at the tools' usual addresses, part 1 |
//! | `sign_in.rs` | What a sign-in from the menu of a joined Mac is, and that Mac's question for it, part 1 |
//! | `sessions.rs` | The sessions of all Macs: `sessions.sock` for the tools, and the answer of a joined Mac, part 9 |
//! | `waker.rs` | Has that socket there as long as this Mac has the records, part 9 |
//! | `side.rs` | What the app holds of it, and what a change of the role does to it |
//! | `wired.rs` | Puts that and the link together, for the app |
//! | `reply.rs` | What a line of a tool's MCP server is, read while it comes in |
//! | `run.rs` | Starts the tool for a call that has passed the check, and ends it, parts 5 and 8 |
//!
//! The app starts it with its link, and on a Mac without `mac.json` nothing of it runs.

pub mod allele;
pub mod asks;
pub mod calls;
pub mod change;
pub mod check;
pub mod folder;
pub mod front;
pub mod left;
pub mod link;
pub mod list;
pub mod notices;
mod out;
pub mod pages;
pub mod pass;
mod reply;
pub mod request;
pub mod run;
pub mod serve;
pub mod sessions;
pub mod side;
pub mod sign_in;
pub mod socket;
pub mod waker;
pub mod wired;
