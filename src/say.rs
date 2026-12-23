//! The only two ways to print. The launcher takes this file in, too.

/// A line for the log, or for a person at a terminal. Never `eprintln!`: it panics when it cannot write, as on a full disk or when
/// nobody reads any more, and a panic ends the whole app.
#[macro_export]
macro_rules! tell {
    ($($what:tt)*) => {{
        use std::io::Write;
        // In one piece, so that lines of two threads do not get mixed up.
        let line = format!("{}\n", format_args!($($what)*));
        let _ = std::io::stderr().write_all(line.as_bytes());
    }};
}

/// A line that somebody asked for. If it cannot be given, the program ends with 1, and quietly: `println!` would panic.
#[macro_export]
macro_rules! answer {
    ($($what:tt)*) => {{
        use std::io::Write;
        let line = format!("{}\n", format_args!($($what)*));
        let mut out = std::io::stdout().lock();
        if out.write_all(line.as_bytes()).and_then(|()| out.flush()).is_err() {
            std::process::exit(1);
        }
    }};
}
