//! The part of Millryte that has no menu: it holds the ports, runs the tools, watches them, and answers the
//! `millryte` command. How it treats a tool is written in docs/tool-agreement.md; "part 1" and so on point there.

pub mod app;
pub mod commands;
pub mod config;
pub mod control;
pub mod env;
pub mod health;
pub mod http;
pub mod links;
pub mod names;
pub mod offer;
pub mod place;
pub mod ports;
pub mod seal;
pub mod signals;
pub mod spawn;
pub mod status;
pub mod supervisor;
mod tool;
pub mod update;
mod xpc;

/// The version of docs/tool-agreement.md that this app follows.
pub const AGREEMENT: u32 = 1;
