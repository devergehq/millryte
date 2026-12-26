//! Part 7 of the agreement: the app gets a tool's sign-in link, and no other program does.
//!
//! `cargo test --test links -- --ignored`
//!
//! Each test signs a copy of `headless`, which is the app without its menu, and has macOS run it as a temporary
//! launchd job that owns the named service. All are the same program with a ticket of their own. Only the signature
//! differs. The stand-in plays the tool, and what would be opened is written to a file. Nothing appears on the
//! screen, and every job, name and port is the test's own. They need the company's "Developer ID Application"
//! certificate, so CI does not run them.

mod launchd;

use launchd::JobFolder;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn run(program: &str, args: &[&str]) -> (bool, String) {
    let o = Command::new(program).args(args).output().unwrap();
    let all = [o.stdout, o.stderr].concat();
    (o.status.success(), String::from_utf8_lossy(&all).into())
}

fn identity(kind: &str) -> Option<String> {
    let (_, all) = run(
        "/usr/bin/security",
        &["find-identity", "-v", "-p", "codesigning"],
    );
    let line = all.lines().find(|l| l.contains(kind))?;
    line.split_whitespace().nth(1).map(Into::into)
}

fn company() -> String {
    identity("Developer ID Application").expect("a Developer ID Application certificate")
}

fn domain() -> String {
    format!("gui/{}", unsafe { libc::getuid() })
}

/// The job, removed when this is dropped, also after a failed check. That stops its tool too.
struct App {
    /// Held until the job has ended.
    job: JobFolder,
    address: String,
}

/// Everything that the job reads and writes is in `dir`, also what it would look for in the user's home folder. Its `PATH` is
/// not launchd's short one, so it does not start the user's shell, which can read anything.
fn prepare(dir: &Path, app: &Path, label: &str, port: u16, stand_in: &str) -> PathBuf {
    let at = |p: &str| dir.join(p).display().to_string();
    for (from, to) in [
        (app, "app"),
        (Path::new(env!("CARGO_BIN_EXE_stand-in")), "tool"),
    ] {
        std::fs::copy(from, at(to)).unwrap();
    }
    for d in ["user", "tmp"] {
        std::fs::create_dir(at(d)).unwrap();
    }
    let table = serde_json::json!({ "identifier": label, "home": at("home"), "tools": [{
        "name": "floor", "title": "Floor", "port": port, "program": at("tool"),
        "env": { "STAND_IN_APP": label, "STAND_IN": stand_in },
    }]});
    std::fs::write(at("table.json"), table.to_string()).unwrap();
    let (app, tables, opened, log) = (at("app"), at("table.json"), at("opened"), at("app.log"));
    let (user, tmp, path) = (at("user"), at("tmp"), at("bin") + ":/usr/bin:/bin");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
<key>Label</key><string>{label}</string>
<key>ProgramArguments</key><array><string>{app}</string><string>{tables}</string>
<string>--open</string><string>{opened}</string></array>
<key>EnvironmentVariables</key><dict><key>HOME</key><string>{user}</string>
<key>TMPDIR</key><string>{tmp}</string><key>PATH</key><string>{path}</string>
<key>SHELL</key><string>/bin/sh</string></dict>
<key>StandardErrorPath</key><string>{log}</string>
<key>RunAtLoad</key><true/><key>ExitTimeOut</key><integer>15</integer>
<key>MachServices</key><dict><key>{label}.links</key><true/></dict></dict></plist>"#
    );
    let file = dir.join(format!("{label}.plist"));
    std::fs::write(&file, plist).unwrap();
    file
}

impl App {
    /// `suffix`: what follows the app's identifier in the identifier it is signed with.
    fn new(name: &str, certificate: &str, suffix: &str, stand_in: &str) -> App {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let job = JobFolder::new("links", name);
        // Not signed in the home folder: `codesign` writes a second copy beside the program.
        let d = tempfile::tempdir().unwrap();
        let signed = d.path().join("app");
        std::fs::copy(env!("CARGO_BIN_EXE_headless"), &signed).unwrap();
        let (ok, out) = run(
            "/usr/bin/codesign",
            &[
                "--force",
                "--sign",
                certificate,
                "--identifier",
                &format!("{}{suffix}", job.label),
                "--options",
                "runtime",
                "--timestamp=none",
                signed.to_str().unwrap(),
            ],
        );
        assert!(ok, "codesign: {out}");
        let file = prepare(&job.path, &signed, &job.label, port, stand_in);
        let app = App {
            job,
            address: format!("http://floor.localhost:{port}"),
        };
        let (ok, out) = run(
            "/bin/launchctl",
            &["bootstrap", &domain(), file.to_str().unwrap()],
        );
        assert!(ok, "launchctl bootstrap: {out}");
        app
    }

    fn file(&self, p: &str) -> String {
        self.job.path.join(p).display().to_string()
    }

    fn read(&self, p: &str) -> String {
        std::fs::read_to_string(self.job.path.join(p)).unwrap_or_default()
    }

    /// The first address the app opened.
    fn opened(&self) -> String {
        let until = Instant::now() + Duration::from_secs(60);
        while Instant::now() < until {
            if let Some(l) = self.read("opened").lines().next() {
                return l.into();
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("nothing was opened: {}", self.said());
    }

    /// What the command prints, which is also what the menu is made from.
    fn status(&self) -> String {
        let o = Command::new(env!("CARGO_BIN_EXE_millryte"))
            .args(["status", "--json"])
            .envs([
                ("MILLRYTE_SAFE_MODE", "1"),
                ("MILLRYTE_HOME", &self.file("home")),
            ])
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).into()
    }

    /// Everything written down by the app and its tool.
    fn said(&self) -> String {
        let logs: Vec<PathBuf> = std::fs::read_dir(self.job.path.join("home/logs"))
            .map(|d| d.map(|f| f.unwrap().path()).collect())
            .unwrap_or_default();
        let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
        self.read("app.log") + &logs.iter().map(|p| read(p)).collect::<String>()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        run(
            "/bin/launchctl",
            &["bootout", &format!("{}/{}", domain(), self.job.label)],
        );
        // The tool ends with it. Until then it writes in the folder that goes away now.
        let until = Instant::now() + Duration::from_secs(15);
        while run(
            "/bin/launchctl",
            &["print", &format!("{}/{}", domain(), self.job.label)],
        )
        .0 && Instant::now() < until
        {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// macOS asks the user on the screen before a job may use an external drive, and the repository or TMPDIR can be on one.
#[test]
fn the_job_is_told_of_nothing_outside_its_folder() {
    let d = tempfile::tempdir().unwrap();
    let app = Path::new(env!("CARGO_BIN_EXE_headless"));
    let file = prepare(d.path(), app, "test.millryte.links-1", 1, "");
    let texts = [file, d.path().join("table.json")].map(|f| std::fs::read_to_string(f).unwrap());
    let told: Vec<&str> = texts
        .iter()
        .flat_map(|t| t.split(['"', '<', '>', ':']))
        .filter(|w| w.starts_with('/') && !w.starts_with("//"))
        .filter(|w| !["/usr/bin", "/bin", "/bin/sh"].contains(w))
        // The end of an element.
        .filter(|w| w[1..].contains('/'))
        .collect();
    assert_eq!(told.len(), 9, "{told:?}");
    for w in told {
        assert!(Path::new(w).starts_with(d.path()), "{w}");
    }
}

#[test]
#[ignore = "signs a program and makes a temporary launchd job"]
fn the_signed_app_opens_the_tool_signed_in_and_the_link_is_nowhere_else() {
    let app = App::new("app", &company(), "", "");
    assert_eq!(
        app.opened(),
        format!("{}/#sign-in=MADE-UP-0", app.address),
        "{}",
        app.said()
    );
    let status = app.status();
    assert!(status.contains(&app.address), "{status}");
    assert!(!status.contains("Opened without"), "{status}");
    assert!(!status.contains("MADE-UP"), "{status}");
    // Any program can use the app's socket, so it must not be a way to a signed-in page.
    for ask in [
        r#"{"do":"open","tool":"floor"}"#,
        r#"{"do":"act","act":"open","tool":"floor"}"#,
    ] {
        let mut c = std::os::unix::net::UnixStream::connect(app.file("home/app.sock")).unwrap();
        writeln!(c, "{ask}").unwrap();
        let mut answer = String::new();
        c.read_to_string(&mut answer).unwrap();
        assert!(answer.contains("not understood"), "{answer}");
    }
    assert_eq!(app.read("opened").lines().count(), 1);
    assert!(!app.said().contains("MADE-UP"), "{}", app.said());
}

#[test]
#[ignore = "signs a program and makes a temporary launchd job"]
fn one_click_opens_one_page_also_when_the_tool_sends_two_links() {
    let app = App::new("twice", &company(), "", "two-links");
    let first = app.opened();
    assert!(first.contains("#sign-in=MADE-UP-"), "{first}");
    // Longer than the app waits before it opens the page without a link.
    std::thread::sleep(Duration::from_secs(12));
    assert_eq!(app.read("opened").lines().count(), 1);
}

#[test]
#[ignore = "signs a program and makes a temporary launchd job"]
fn a_link_to_another_page_is_not_opened() {
    let app = App::new("elsewhere", &company(), "", "elsewhere");
    assert_eq!(app.opened(), app.address);
    // The app has seen a link here, and must not repeat it.
    let (said, status) = (app.said(), app.status());
    assert!(said.contains("not to its own page"), "{said}");
    assert!(status.contains("Opened without signing in"), "{status}");
    assert!(!(said + &status).contains("MADE-UP"));
}

/// It holds the service and has the ticket, and is refused for its signature alone.
fn refused(name: &str, certificate: &str, suffix: &str) {
    let app = App::new(name, certificate, suffix, "");
    assert_eq!(app.opened(), app.address, "only the page without a sign-in");
    let said = app.said();
    assert!(said.contains("what answered is not the app"), "{said}");
}

#[test]
#[ignore = "signs a program and makes a temporary launchd job"]
fn a_program_with_no_certificate_is_refused() {
    refused("adhoc", "-", "");
}

#[test]
#[ignore = "signs a program and makes a temporary launchd job"]
fn the_launcher_is_refused() {
    refused("launcher", &company(), ".launcher");
}

#[test]
#[ignore = "signs a program and makes a temporary launchd job"]
fn the_mcp_process_is_refused() {
    refused("mcp", &company(), ".mcp");
}

/// `millryte dev` is part of the command, which `bundle-mac.sh` signs like this.
#[test]
#[ignore = "signs a program and makes a temporary launchd job"]
fn the_development_command_is_refused() {
    refused("dev", &company(), ".command");
}

#[test]
#[ignore = "signs a program and makes a temporary launchd job"]
fn the_apps_identifier_with_a_development_certificate_is_refused() {
    match identity("Apple Development") {
        Some(c) => refused("development", &c, ""),
        None => eprintln!("not checked: there is no Apple Development certificate"),
    }
}
