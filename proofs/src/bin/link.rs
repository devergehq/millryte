//! Proof: a sign-in link reaches the properly signed app, and nothing else.
//!
//! `cargo run --bin link` copies itself, signs the copies as different programs, and gives each in turn a
//! named service that macOS looks after (a temporary launchd job, removed at the end). It then plays the desk.
//! It needs a "Developer ID Application" identity in the keychain; PROOF_SIGN_ID picks one by its hash.
//! The identifiers are the proof's own, so nothing signed here can pass for the real app.
//! See docs/tool-agreement.md, part 7.
// Some children are left running on purpose: what happens to them is what is being checked.
#![allow(clippy::zombie_processes)]

use block2::{Block, RcBlock};
use millryte_proofs::{alive, soon, Checks};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

type Obj = *mut c_void;

extern "C" {
    static _xpc_type_dictionary: c_void;
    static _xpc_type_connection: c_void;
    static _xpc_error_connection_interrupted: c_void;
    static _xpc_error_connection_invalid: c_void;
    static _xpc_error_peer_code_signing_requirement: c_void;
    fn xpc_connection_create_mach_service(name: *const c_char, queue: Obj, flags: u64) -> Obj;
    fn xpc_connection_set_peer_code_signing_requirement(
        c: Obj,
        requirement: *const c_char,
    ) -> c_int;
    fn xpc_connection_set_event_handler(c: Obj, handler: &Block<dyn Fn(Obj)>);
    fn xpc_connection_resume(c: Obj);
    fn xpc_connection_send_message(c: Obj, message: Obj);
    fn xpc_connection_send_message_with_reply(
        c: Obj,
        message: Obj,
        queue: Obj,
        handler: &Block<dyn Fn(Obj)>,
    );
    fn xpc_get_type(o: Obj) -> *const c_void;
    fn xpc_retain(o: Obj) -> Obj;
    fn xpc_dictionary_create(keys: *const c_void, values: *const c_void, n: usize) -> Obj;
    fn xpc_dictionary_create_reply(o: Obj) -> Obj;
    fn xpc_dictionary_set_string(o: Obj, key: *const c_char, value: *const c_char);
    fn xpc_dictionary_get_string(o: Obj, key: *const c_char) -> *const c_char;
    fn dispatch_main() -> !;
}

const LISTENER: u64 = 1;
const LINK: &str = "http://drafting-desk.localhost:7341/#auth=THE-SECRET";

fn cs(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn is(o: Obj, kind: &'static c_void) -> bool {
    unsafe { xpc_get_type(o) == std::ptr::from_ref(kind) }
}

fn dict(pairs: &[(&str, &str)]) -> Obj {
    let d = unsafe { xpc_dictionary_create(std::ptr::null(), std::ptr::null(), 0) };
    pairs.iter().for_each(|(k, v)| set(d, k, v));
    d
}

fn set(d: Obj, key: &str, value: &str) {
    unsafe { xpc_dictionary_set_string(d, cs(key).as_ptr(), cs(value).as_ptr()) }
}

fn text(d: Obj, key: &str) -> Option<String> {
    let p = unsafe { xpc_dictionary_get_string(d, cs(key).as_ptr()) };
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

// ---------------------------------------------------------------- the desk

/// `asked`: say hello, and give the link only as the reply to a message macOS has checked.
/// `told`: send the link at once, trusting the same check. This is the mistake.
fn desk(service: &str, requirement: &str, how: &str, ticket: &str) -> ! {
    unsafe {
        let c = xpc_connection_create_mach_service(cs(service).as_ptr(), std::ptr::null_mut(), 0);
        // Before anything is sent or received. A requirement that does not parse must stop the desk.
        assert_eq!(
            xpc_connection_set_peer_code_signing_requirement(c, cs(requirement).as_ptr()),
            0,
            "bad requirement"
        );
        let (conn, mine) = (c as usize, ticket.to_string());
        let sent = Arc::new(AtomicBool::new(false));
        let replied = sent.clone();
        let handler = RcBlock::new(move |m: Obj| {
            let end = |s: &str, code| {
                println!("{s}");
                std::process::exit(code)
            };
            if is(m, &_xpc_type_dictionary) {
                // Only messages from a program that meets the requirement get this far.
                if text(m, "want").as_deref() == Some(&mine) {
                    let r = xpc_dictionary_create_reply(m);
                    set(r, "link", LINK);
                    xpc_connection_send_message(conn as Obj, r);
                    replied.store(true, Ordering::SeqCst);
                }
            } else if std::ptr::eq(m, &raw const _xpc_error_peer_code_signing_requirement) {
                end("refused: not the app", 3);
            } else if std::ptr::eq(m, &raw const _xpc_error_connection_invalid) {
                end("no such service", 4);
            } else if std::ptr::eq(m, &raw const _xpc_error_connection_interrupted) {
                end("the other side ended", 5);
            }
        });
        xpc_connection_set_event_handler(c, &handler);
        xpc_connection_resume(c);
        let first = if how == "told" {
            dict(&[("ticket", ticket), ("link", LINK)])
        } else {
            dict(&[("ticket", ticket)])
        };
        xpc_connection_send_message(c, first);
        // Also after the reply. The app can hear of the closing before it gets the reply, and the link is then lost.
        // A send barrier does not prevent that. Closing at once lost 14 links of 800.
        std::thread::sleep(Duration::from_secs(5));
        if sent.load(Ordering::SeqCst) {
            println!("sent");
            std::process::exit(0)
        }
        println!("no answer");
        std::process::exit(6)
    }
}

// ---------------------------------------------------------------- the app, or a program that says it is

fn note(log: &str, line: &str) {
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(log)
        .unwrap();
    writeln!(f, "{line}").unwrap();
}

/// Holds the service, asks whoever says hello for its link, and writes down everything it is sent.
/// The app asks only for the ticket it gave out. A thief (`any`) asks everyone.
fn receive(service: &str, log: &str, expected: &str) -> ! {
    // In the app's process group, and not watching any pipe: only macOS's SIGTERM ends it.
    let left = Command::new("/bin/sleep")
        .arg("60")
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    note(log, &format!("pid {} {}", std::process::id(), left.id()));
    unsafe {
        let l = xpc_connection_create_mach_service(
            cs(service).as_ptr(),
            std::ptr::null_mut(),
            LISTENER,
        );
        let (log, expected) = (log.to_string(), expected.to_string());
        let accept = RcBlock::new(move |peer: Obj| {
            if !is(peer, &_xpc_type_connection) {
                note(&log, "no service for this program");
                std::process::exit(7);
            }
            let peer = xpc_retain(peer) as usize;
            let (log, expected) = (log.clone(), expected.clone());
            let hello = std::cell::Cell::new(None);
            let handler = RcBlock::new(move |m: Obj| {
                if !is(m, &_xpc_type_dictionary) {
                    if let Some(at) = hello.take() {
                        let open = std::time::Instant::now().duration_since(at);
                        note(&log, &format!("closed after {} ms", open.as_millis()));
                    }
                    return;
                }
                hello.set(Some(std::time::Instant::now()));
                let ticket = text(m, "ticket").unwrap_or_default();
                note(&log, &format!("hello {ticket}"));
                if let Some(link) = text(m, "link") {
                    note(&log, &format!("got {link}"));
                }
                if expected != "any" && expected != ticket {
                    return note(&log, "not asked for");
                }
                let log = log.clone();
                let answer = RcBlock::new(move |r: Obj| {
                    if is(r, &_xpc_type_dictionary) {
                        note(
                            &log,
                            &format!("got {}", text(r, "link").unwrap_or_default()),
                        );
                    }
                });
                xpc_connection_send_message_with_reply(
                    peer as Obj,
                    dict(&[("want", &ticket)]),
                    std::ptr::null_mut(),
                    &answer,
                );
            });
            xpc_connection_set_event_handler(peer as Obj, &handler);
            xpc_connection_resume(peer as Obj);
        });
        xpc_connection_set_event_handler(l, &accept);
        xpc_connection_resume(l);
        dispatch_main()
    }
}

// ---------------------------------------------------------------- signing and launchd

fn run(program: &str, args: &[&str]) -> (bool, String) {
    let o = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (
        o.status.success(),
        String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned(),
    )
}

/// The hash of the first identity of this kind.
fn identity(kind: &str) -> Option<String> {
    let (_, all) = run(
        "/usr/bin/security",
        &["find-identity", "-v", "-p", "codesigning"],
    );
    all.lines()
        .find(|l| l.contains(kind))
        .and_then(|l| l.split_whitespace().nth(1))
        .map(str::to_string)
}

fn sign(program: &Path, identity: &str, identifier: &str) {
    let p = program.to_str().unwrap();
    let (ok, out) = run(
        "/usr/bin/codesign",
        &[
            "--force",
            "--sign",
            identity,
            "--identifier",
            identifier,
            "--options",
            "runtime",
            "--timestamp=none",
            p,
        ],
    );
    assert!(ok, "codesign: {out}");
}

/// A bundle with this program as its own, signed as a whole with what is in it already.
fn bundle(
    dir: &Path,
    name: &str,
    from: &Path,
    program: &str,
    id: &str,
    identifier: &str,
) -> PathBuf {
    let c = dir.join(name).join("Contents");
    std::fs::create_dir_all(c.join("MacOS")).unwrap();
    let info = format!(
        "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>{program}</string>\
         <key>CFBundleIdentifier</key><string>{identifier}</string>\
         <key>CFBundlePackageType</key><string>APPL</string></dict></plist>"
    );
    std::fs::write(c.join("Info.plist"), info).unwrap();
    let to = c.join("MacOS").join(program);
    std::fs::copy(from, &to).unwrap();
    sign(&dir.join(name), id, identifier);
    to
}

/// A temporary launchd job that owns the service. Gone when this is dropped, also after a failed check.
struct Job {
    label: String,
    log: PathBuf,
}

impl Job {
    fn new(dir: &Path, name: &str, program: &Path, expected: &str) -> Self {
        let label = format!("proof.millryte.{}.{name}", std::process::id());
        let (log, plist) = (
            dir.join(format!("{name}.log")),
            dir.join(format!("{name}.plist")),
        );
        let text = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{label}</string>
<key>ProgramArguments</key><array><string>{}</string><string>receive</string><string>{label}</string><string>{}</string><string>{expected}</string></array>
<key>MachServices</key><dict><key>{label}</key><true/></dict>
</dict></plist>"#,
            program.display(),
            log.display()
        );
        std::fs::write(&plist, text).unwrap();
        let (ok, out) = run(
            "/bin/launchctl",
            &["bootstrap", &domain(), plist.to_str().unwrap()],
        );
        assert!(ok, "launchctl bootstrap: {out}");
        Job { label, log }
    }

    fn heard(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// The secret itself, wherever in what it was sent.
    fn has_secret(&self) -> bool {
        soon(Duration::from_millis(500), || {
            self.heard().contains("THE-SECRET")
        })
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        run(
            "/bin/launchctl",
            &["bootout", &format!("{}/{}", domain(), self.label)],
        );
    }
}

fn domain() -> String {
    format!("gui/{}", unsafe { libc::getuid() })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a[..] {
        ["desk", service, requirement, how, ticket] => desk(service, requirement, how, ticket),
        ["receive", service, log, expected] => receive(service, log, expected),
        ["scanned"] => return,
        _ => {}
    }
    let Some(company) = std::env::var("PROOF_SIGN_ID")
        .ok()
        .or_else(|| identity("Developer ID Application"))
    else {
        eprintln!("no \"Developer ID Application\" identity in the keychain, so this proof cannot run here");
        std::process::exit(2);
    };
    let dir = std::fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!("millryte-proof-link-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let me = std::env::current_exe().unwrap();
    let copy = |name: &str, identity: &str, identifier: &str| {
        let to = dir.join(name);
        std::fs::copy(&me, &to).unwrap();
        sign(&to, identity, identifier);
        // The first start of a new copy can take longer than the tool waits. Likely macOS scanning it, which is not
        // proven. So start it once before anything is timed.
        run(to.to_str().unwrap(), &["scanned"]);
        to
    };
    const APP: &str = "proof.millryte.app";
    let app = copy("app", &company, APP);
    let (_, about) = run("/usr/bin/codesign", &["-dvv", app.to_str().unwrap()]);
    let team = about
        .lines()
        .find_map(|l| l.strip_prefix("TeamIdentifier="))
        .expect("a team")
        .to_string();
    // Apple's own chain, a Developer ID certificate (the two numbered fields), this team, and this program.
    let requirement = format!(
        "anchor apple generic and identifier \"{APP}\" and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"{team}\""
    );
    let ask = |service: &str, how: &str, ticket: &str| {
        run(
            me.to_str().unwrap(),
            &["desk", service, &requirement, how, ticket],
        )
        .1
        .trim()
        .to_string()
    };
    let c = Checks::default();

    let job = Job::new(&dir, "real", &app, "T1");
    let said = ask(&job.label, "asked", "T1");
    let got = said == "sent" && job.has_secret();
    if !got {
        println!("the tool said {said:?}, the app heard {:?}", job.heard());
    }
    c.that("the signed app gets the link", got);
    // The app's own clock, from the tool's first message. One tool shows it, with no crowd and no luck.
    let open = || {
        let heard = job.heard();
        let ms = heard.split("closed after ").nth(1)?;
        ms.split(' ').next()?.parse::<u64>().ok()
    };
    c.that(
        "the tool keeps the connection open for seconds after its reply",
        soon(Duration::from_secs(2), || open().is_some()) && open() >= Some(3000),
    );
    let said = ask(&job.label, "asked", "T2");
    c.that(
        "the app does not ask for a link it did not order",
        said == "no answer" && job.heard().contains("not asked for"),
    );
    let log = dir.join("by-hand.log");
    let mut hand = Command::new(&app)
        .args(["receive", &job.label, log.to_str().unwrap(), "any"])
        .spawn()
        .unwrap();
    let out = soon(Duration::from_secs(3), || {
        hand.try_wait().unwrap().is_some()
    });
    let _ = hand.kill();
    let _ = hand.wait();
    c.that(
        "the real app started by hand cannot take the service",
        out && std::fs::read_to_string(&log)
            .unwrap()
            .contains("no service"),
    );
    // Its helper program is ours to stop: nothing in launchd owns it.
    if let Some(p) = std::fs::read_to_string(&log)
        .unwrap()
        .split_whitespace()
        .nth(2)
        .and_then(|p| p.parse::<i32>().ok())
    {
        unsafe { libc::kill(p, libc::SIGKILL) };
    }

    let pids: Vec<i32> = job
        .heard()
        .split_whitespace()
        .skip(1)
        .take(2)
        .map(|p| p.parse().unwrap())
        .collect();
    let up = pids.iter().all(|p| alive(*p));
    unsafe { libc::kill(pids[0], libc::SIGKILL) };
    c.that(
        "when the app is killed, macOS ends what is left of its group",
        up && soon(Duration::from_secs(5), || !alive(pids[1])),
    );
    drop(job);

    let mut others = vec![
        (
            "unsigned",
            "a program with no certificate, using the app's identifier",
            "-".to_string(),
            APP,
        ),
        (
            "launcher",
            "our launcher, signed by the same company",
            company.clone(),
            "proof.millryte.launcher",
        ),
        (
            "mcp",
            "our MCP process, signed by the same company",
            company.clone(),
            "proof.millryte.mcp",
        ),
        (
            "dev",
            "`millryte dev`, signed by the same company",
            company.clone(),
            "proof.millryte.cli",
        ),
    ];
    if let Some(d) = identity("Apple Development") {
        others.push((
            "development",
            "the app's identifier with a development certificate",
            d,
            APP,
        ));
    }
    for (name, what, id, identifier) in &others {
        let job = Job::new(&dir, name, &copy(name, id, identifier), "any");
        let said = ask(&job.label, "asked", "T1");
        let heard = soon(Duration::from_secs(2), || job.heard().contains("hello"));
        c.that(
            &format!("refused: {what}"),
            heard && said == "refused: not the app" && !job.has_secret(),
        );
    }
    // As it ships: signed as a bundle. Then that same program as a file in a bundle that somebody else has signed.
    let ours = bundle(&dir, "Ours.app", &me, "app", &company, APP);
    let other = dir.join("Theirs.app/Contents/Resources/app");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::copy(&ours, &other).unwrap();
    bundle(&dir, "Theirs.app", &me, "other", "-", "proof.somebody-else");
    let theirs = dir.join("Theirs.app");
    let (sealed, out) = run(
        "/usr/bin/codesign",
        &["--verify", "--deep", "--strict", theirs.to_str().unwrap()],
    );
    assert!(sealed, "{out}");
    run(ours.to_str().unwrap(), &["scanned"]);
    let (starts, _) = run(other.to_str().unwrap(), &["scanned"]);
    for (name, program, gets) in [("ours", &ours, true), ("theirs", &other, false)] {
        let job = Job::new(&dir, name, program, "any");
        let said = ask(&job.label, "asked", "T1");
        let what = if gets {
            "the app in its own bundle gets the link"
        } else {
            "no link: the app's program in a bundle that somebody else has signed"
        };
        c.that(what, (said == "sent") == gets && job.has_secret() == gets);
    }
    let does = if starts { "starts" } else { "does not start" };
    println!("      (on this macOS that program {does} there)");
    let job = Job::new(&dir, "told", &dir.join("launcher"), "any");
    let said = ask(&job.label, "told", "T1");
    c.that(
        "(control: a link sent first, before any answer, does reach the wrong program)",
        said != "sent" && job.has_secret(),
    );
    let label = job.label.clone();
    drop(job);
    let (_, listed) = run("/bin/launchctl", &["list"]);
    c.that(
        "no temporary service is left",
        !listed.contains(label.rsplit_once('.').unwrap().0),
    );
    std::fs::remove_dir_all(&dir).unwrap();
    c.finish()
}
