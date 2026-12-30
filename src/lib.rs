//! The part of Millryte that has no menu: it holds the ports, runs the tools, watches them, and answers the
//! `millryte` command. How it treats a tool is written in docs/tool-agreement.md; "part 1" and so on point there.

pub mod across;
pub mod app;
pub mod commands;
pub mod config;
pub mod control;
pub mod env;
pub mod fetching;
pub mod health;
pub mod hosts;
pub mod http;
pub mod link;
pub mod links;
pub mod move_lines;
pub mod moving;
pub mod offer;
pub mod old_records;
pub mod own;
pub mod place;
pub mod ports;
pub mod refuse;
pub mod role;
mod say;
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

/// The app's own version. In a test build, a bundle can say that it is another one, so that one build can play two versions.
pub fn version() -> String {
    #[cfg(debug_assertions)]
    if let Some(v) = config::Config::bundle()
        .ok()
        .and_then(|b| std::fs::read_to_string(b.join("Contents/Resources/test-version")).ok())
    {
        return v.trim().into();
    }
    env!("CARGO_PKG_VERSION").into()
}

/// For tests, in debug builds only: the program kills itself with SIGKILL when it gets here, once. `MILLRYTE_TEST_KILL` is
/// `<who>:<step>`, and `MILLRYTE_TEST_KILLED` names a file that is made then.
pub fn kill_here(_who: &str, _step: &str, _first: impl FnOnce()) {
    #[cfg(debug_assertions)]
    if let (Ok(at), Some(done)) = (
        std::env::var("MILLRYTE_TEST_KILL"),
        std::env::var_os("MILLRYTE_TEST_KILLED"),
    ) {
        if at == format!("{_who}:{_step}") && std::fs::File::create_new(done).is_ok() {
            _first();
            unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
            // The signal is for the process, and this thread could go on for a moment.
            loop {
                std::thread::park();
            }
        }
    }
}
