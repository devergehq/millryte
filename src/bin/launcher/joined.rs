//! A command on a joined Mac: it runs on the Mac with the records, and here it looks as if it had run on this one.

use super::far::{self, Call, End, Export, Far, Said, Tries};
use super::files::Files;
use super::list::Lists;
use super::mac::{self, Other};
use super::mcp::write_whole;
use super::words::{self, apart, by_both, Not, Sent, Words};
use super::{become_it, patience, wait, Lock, CALLER, OURS, WRONG_USE};
use serde_json::{json, Value};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicPtr, Ordering::SeqCst};
use std::time::{Duration, Instant};

/// How long a command may wait for its start, both Macs together.
const START: Duration = Duration::from_secs(60);
/// For the lists.
const LISTS: u64 = 60;

/// `held` is let go before anything is sent: no store is opened here, and an update of this Mac must not wait for the other one.
pub fn run(name: &str, home: &Path, there: &Other, held: (Lock, u64), start: Instant) -> ! {
    let mut held = Some(held);
    let args = arguments(name);
    let far = Far::new(home, there);
    let mut text = kept(home, there);
    let mut fresh = false;
    // Standard input can be read only once, and the list can have to be fetched after that.
    let mut input = None;
    loop {
        // What this app was built with is nearly always the same, and the other Mac looks at everything itself.
        let theirs = text.as_deref().and_then(|t| Lists::read(t, "").ok());
        let lists = theirs.as_ref().unwrap_or_else(|| Lists::built_in());
        let mut last = older as fn(&str, &[String], &Other, Said) -> Said;
        let (said, unread) = match by_both(lists, name, &args) {
            Ok(Words::Here { .. }) => {
                let held = held.take().unwrap_or_else(|| {
                    let (lock, swaps, _) = wait(name, home, None);
                    (lock, swaps)
                });
                // Nobody calls it from another Mac.
                std::env::remove_var(CALLER);
                become_it(name, home, Some(held))
            }
            Ok(Words::There(mut sent)) => {
                drop(held.take());
                let marks_read = sent.marks_read;
                let mut files = Files::of(&mut sent, &there.name, &mut input)
                    .unwrap_or_else(|why| fail(name, &args, &far::wrong_words(why)));
                // Whoever writes to standard input can take as long as they like.
                let start = if files.contents.is_empty() {
                    start
                } else {
                    Instant::now()
                };
                let (places, export) = (files.places.clone(), files.export.take());
                let mut call = call(name, sent, files, start);
                call.takes_files = export.is_some();
                let stopped = (!call.waits).then(|| Stopped::says(name, there, &call.number));
                let end = far.call(&call);
                // The answer is there. While it is written, nothing may be said about it.
                drop(stopped);
                match end {
                    End::Ran {
                        exit,
                        out,
                        err,
                        confirm,
                        folder,
                        export: came,
                    } => {
                        // First, because the outputs say that the export is there. Without that the other Mac hears nothing either.
                        let kept = export.filter(|_| exit == 0).map(|place| {
                            place
                                .keep(came, &there.name)
                                .unwrap_or_else(|why| fail(name, &args, &far::not_given(why)))
                        });
                        let folder = folder.unwrap_or_default();
                        let [out, mut err] = [out, err].map(|o| places.put_back(&folder, o));
                        if let Some(left) = kept.flatten() {
                            err.extend(format!("{name}: {left}\n").bytes());
                        }
                        let all = give(name, exit, &out, &err);
                        // Messages that nobody has read come again. Of anything else, whoever stopped reading wants no more.
                        let confirm = if marks_read { all } else { confirm };
                        if confirm {
                            far.got(&call.number, all);
                        }
                        std::process::exit(exit)
                    }
                    End::Said(s) => {
                        let list = matches!(
                            s.refused.as_deref(),
                            Some("not_allowed" | "malformed" | "unknown_kind")
                        );
                        if !list {
                            fail(name, &args, &s)
                        }
                        (s, false)
                    }
                }
            }
            Err(Not::Wrong(why)) => (far::wrong_words(format!("{why}. Nothing was done.")), true),
            Err(Not::Unknown(why)) => {
                // This Mac is the older one, or the other list is not to be trusted. Neither is to be updated over there.
                last = |_, _, _, said| said;
                (far::not_listed(format!("{why}. Nothing was done.")), true)
            }
            Err(Not::Listed(why)) => (far::not_listed(format!("{why}. Nothing was done.")), true),
        };
        // Nothing was done so far. Perhaps the other Mac has another list by now.
        if fresh {
            fail(name, &args, &last(name, &args, there, said))
        }
        fresh = true;
        drop(held.take());
        let list = far.list(Instant::now() + patience(LISTS));
        match list.map(|mut l| l["commands"].take()) {
            Ok(Value::String(new)) if text.as_ref() != Some(&new) => {
                keep(home, there, &new);
                text = Some(new);
            }
            // The same, or none that can be read.
            Ok(_) => fail(name, &args, &last(name, &args, there, said)),
            // Whoever cannot reach the other Mac hears that, and not what an old list says.
            Err(e) => fail(name, &args, if unread { &e } else { &said }),
        }
    }
}

/// `millryte call <number>`.
pub fn look_up(home: &Path, there: &Other) -> ! {
    let args = arguments(OURS);
    let [_, number] = args.as_slice() else {
        let why = "usage: millryte call <number>".to_string();
        fail(OURS, &args, &far::wrong_words(why))
    };
    if !far::is_number(number) {
        let why = "this is no number of a call: 32 digits and letters from a to f".to_string();
        fail(OURS, &args, &far::wrong_words(why))
    }
    match Far::new(home, there).look_up(number) {
        // Not confirmed: nobody here knows whether that call marked messages as read.
        End::Ran {
            exit,
            out,
            err,
            export,
            ..
        } => {
            give(OURS, exit, &out, &err);
            if exit == 0 && export != Export::Nothing {
                let there = &there.name;
                let s = far::not_given(format!("The files of this export are not kept on {there}. If they did not arrive, export again."));
                super::fail(OURS, s.code, &s.text)
            }
            std::process::exit(exit)
        }
        End::Said(s) => fail(OURS, &args, &s),
    }
}

fn arguments(name: &str) -> Vec<String> {
    let all = std::env::args_os().skip(1).map(|a| a.into_string());
    all.collect::<Result<_, _>>().unwrap_or_else(|a| {
        let why = format!(
            "{} is no text that can be sent to another Mac. Nothing was done.",
            a.display()
        );
        super::fail(name, WRONG_USE, &why)
    })
}

fn call(tool: &str, sent: Sent, files: Files, start: Instant) -> Call {
    let look = if sent.only_reads {
        "It changes nothing, so it can be run again."
    } else {
        match tool {
            "floor" => "Look with `floor search` before you repeat it.",
            "rulebook" => "Look with `rulebook list` before you repeat it.",
            "drafting-desk" => "Look with `drafting-desk session list` before you repeat it.",
            _ => "Look with `review-desk work` before you repeat it.",
        }
    };
    Call {
        number: far::new_number(),
        made: far::steady(),
        what: json!({
            "kind": "command",
            "tool": tool,
            "command": sent.command,
            "args": sent.args,
            "stdin": files.stdin,
            "from": mac::from(),
            "files": files.list,
        }),
        files: files.contents,
        start_by: start + START,
        // Its Mac ends one that waits after two minutes without a listener.
        tries: Tries::Each(patience(if sent.waits { 120 } else { 60 })),
        waits: sent.waits,
        takes_files: false,
        look: look.into(),
    }
}

/// While it is there, Ctrl-C says that the command may go on without this one. One that waits is ended by its own Mac.
struct Stopped;

/// Made before, and never given back: a signal can come at any moment.
static STOPPED: AtomicPtr<String> = AtomicPtr::new(std::ptr::null_mut());

extern "C" fn stopped(signal: libc::c_int) {
    // Only what is allowed while anything else is interrupted: no memory is taken, and no lock.
    if far::SENT.load(SeqCst) {
        if let Some(s) = unsafe { STOPPED.load(SeqCst).as_ref() } {
            unsafe { libc::write(2, s.as_ptr().cast(), s.len()) };
        }
    }
    // It ends as it would have without this.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

impl Stopped {
    fn says(name: &str, there: &Other, number: &str) -> Stopped {
        let there = &there.name;
        let text = format!("{name}: Stopped waiting. The command may still be running on {there}. `millryte call {number}` says what became of it.\n");
        STOPPED.store(Box::leak(Box::new(text)), SeqCst);
        far::SENT.store(false, SeqCst);
        let ours = stopped as extern "C" fn(libc::c_int) as libc::sighandler_t;
        unsafe {
            // Whoever started this can have switched it off, as `nohup` does for another one.
            if libc::signal(libc::SIGINT, ours) == libc::SIG_IGN {
                libc::signal(libc::SIGINT, libc::SIG_IGN);
            }
        }
        Stopped
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        unsafe {
            if libc::signal(libc::SIGINT, libc::SIG_DFL) == libc::SIG_IGN {
                libc::signal(libc::SIGINT, libc::SIG_IGN);
            }
        }
    }
}

/// Both outputs as they are. `false` if whoever reads had enough before the end, as with `| head`. Returns only if nothing else went wrong.
fn give(name: &str, exit: i32, out: &[u8], err: &[u8]) -> bool {
    let write = |to: &mut dyn Write, all: &[u8]| to.write_all(all).and_then(|()| to.flush());
    let given = write(&mut std::io::stdout().lock(), out)
        .and_then(|()| write(&mut std::io::stderr().lock(), err));
    match given {
        Ok(()) => true,
        Err(e) if e.kind() == ErrorKind::BrokenPipe => false,
        Err(e) => {
            let why = format!("This ran and ended with {exit}, but its output cannot be written: {e}. Do not run it again for that.");
            let s = far::not_given(why);
            super::fail(name, s.code, &s.text)
        }
    }
}

pub fn fail(name: &str, args: &[String], s: &Said) -> ! {
    if words::has(args, "--json") {
        let line = json!({ "error": s.text });
        let _ = std::io::stdout().write_all(format!("{line}\n").as_bytes());
    }
    super::fail(name, s.code, &s.text)
}

/// If only the Millryte on this Mac knows the command, the other one has to be updated.
fn older(name: &str, args: &[String], there: &Other, said: Said) -> Said {
    let known = matches!(apart(Lists::built_in(), name, args), Ok(Words::There(_)));
    if !known || !matches!(said.refused.as_deref(), None | Some("not_allowed")) {
        return said;
    }
    let there = &there.name;
    far::not_listed(format!("The Millryte on {there} does not know this yet, or does not allow it. Update Millryte on {there}. Nothing was done."))
}

fn file(home: &Path) -> PathBuf {
    home.join("mcp").join("commands.json")
}

/// The list that this Mac was sent the last time. Without it, that of this app is used first.
fn kept(home: &Path, there: &Other) -> Option<String> {
    let v: Value = serde_json::from_slice(&std::fs::read(file(home)).ok()?).ok()?;
    let good = v["format"] == 1 && v["mac"] == there.id.as_str();
    good.then(|| v["commands"].as_str().map(Into::into))?
}

fn keep(home: &Path, there: &Other, commands: &str) {
    let all = json!({ "format": 1, "mac": there.id, "commands": commands });
    // In a sandbox it cannot be written, and then it is asked for again.
    let _ = write_whole(&file(home), all.to_string().as_bytes());
}
