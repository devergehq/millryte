//! The scripts that run the tests, here and on GitHub, with stand-ins for cargo, for the test programs and for what macOS writes about a crash. And how
//! the lines of the app's log begin, because a test that fails there shows only those.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn program(at: PathBuf, text: &str) {
    fs::write(&at, text).unwrap();
    fs::set_permissions(&at, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Both ask `has-run.sh` about each program.
const RUNS: [[&str; 2]; 2] = [["test-part.sh", "rest"], ["test.sh", "--disk"]];

/// What such a run says, and whether it passes, if one of the programs says this and ends with 0.
fn run([script, how]: [&str; 2], said: &str) -> (bool, String) {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::create_dir(d.join("scripts")).unwrap();
    fs::create_dir(d.join("bin")).unwrap();
    // Cargo makes this one.
    fs::create_dir(d.join("target")).unwrap();
    for f in [script, "has-run.sh", "within.pl"] {
        fs::copy(root().join("scripts").join(f), d.join("scripts").join(f)).unwrap();
    }
    // Those that another part names have to be there.
    let named = [
        "program", "update", "helper", "mcp", "launcher", "far", "across", "tools",
    ];
    let mut cargo = String::from("#!/bin/bash\n[[ \"$*\" == *--doc* ]] && exit 0\n");
    for name in named.iter().chain(&["asked"]) {
        cargo += &format!("echo \"  Executable tests/{name}.rs ($PWD/bin/{name})\"\n");
        let all = "running 1 test\ntest a ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 8 filtered out";
        let says = if *name == "asked" { said } else { all };
        fs::write(
            d.join("bin").join(format!("{name}.txt")),
            format!("{says}\n"),
        )
        .unwrap();
        program(
            d.join("bin").join(name),
            "#!/bin/bash\n[[ \"$*\" != *--list* ]] || { echo 'killed_at_every_step_it_ends_whole: test'; exit 0; }\nexec cat \"$0.txt\"\n",
        );
    }
    program(d.join("bin/cargo"), &cargo);
    let path = format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", d.join("bin").display());
    let o = Command::new(d.join("scripts").join(script))
        .arg(how)
        .env("PATH", path)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&o.stdout).into_owned();
    let errors = String::from_utf8_lossy(&o.stderr);
    // Otherwise it has stopped before it came to that program.
    let came = said.contains("== asked") || said.contains(" s  asked\n");
    assert!(came, "{script}: {said}{errors}");
    (o.status.success(), said)
}

#[test]
fn only_its_own_result_says_that_the_tests_of_a_program_are_over() {
    let own = "running 3 tests\ntest a ... ok\ntest b ... ignored\ntest c ... ok\n";
    let its = "\ntest result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 4 filtered out; finished in 0.01s";
    let others = "running 1 test\ntest x ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out; finished in 0.00s\n";
    // As tests/settings.rs says it.
    let plain = "test a ... ok\ntest b ... ok\ntest result: ok. 2 passed; 0 failed";
    for good in [
        format!("\n{own}{its}"),
        format!("\n{own}{others}{its}"),
        plain.to_owned(),
    ] {
        for how in RUNS {
            let (passes, said) = run(how, &good);
            assert!(passes, "{how:?}: {said}");
        }
    }
    let only_a_result = "test result: ok. 1 passed; 0 failed";
    for bad in [
        format!("\n{own}"),
        format!("\n{own}{others}"),
        format!("\n{own}{only_a_result}"),
        format!("test a ... ok\ntest b ... ok\n{only_a_result}"),
    ] {
        for how in RUNS {
            let (passes, said) = run(how, &bad);
            let why = "== asked ended before its tests were over.";
            assert!(!passes && said.contains(why), "{how:?}: {said}");
        }
    }
}

#[test]
fn a_program_that_has_lost_its_tests_fails() {
    let none = "\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s";
    for how in RUNS {
        let (passes, said) = run(how, none);
        assert!(
            !passes && said.contains("== asked ran no test."),
            "{how:?}: {said}"
        );
    }
}

#[test]
fn a_crash_report_keeps_the_names_of_functions_and_no_name_of_the_user() {
    let id = Command::new("/usr/bin/id").arg("-un").output().unwrap();
    let user = String::from_utf8(id.stdout).unwrap().trim().to_owned();
    // crash.pl leaves shorter ones alone.
    assert!(user.len() > 2, "this user's name is too short for the test");
    let mut upper = user.clone();
    upper[..1].make_ascii_uppercase();
    let home = tempfile::tempdir().unwrap();
    let reports = home.path().join("Library/Logs/DiagnosticReports");
    fs::create_dir_all(&reports).unwrap();
    let function = format!("millryte::{user}::{upper}::start");
    let report = serde_json::json!({
        "procName": "crashed", "procPath": "/x/crashed", "parentProc": "bash",
        "exception": {"type": "EXC_CRASH", "signal": "SIGABRT"},
        "asi": {"a": [format!("it belongs to {user}, or {upper}")]},
        "faultingThread": 0,
        "threads": [{"frames": [
            {"imageIndex": 0, "symbol": function},
            {"imageIndex": 0, "symbol": format!("in /Users/{user}/some/file.rs")},
        ]}],
        "usedImages": [{"name": "crashed"}],
    });
    fs::write(reports.join("crashed.ips"), format!("{{}}\n{report}")).unwrap();
    let o = Command::new(root().join("scripts/crash.pl"))
        .args(["/x/crashed", "0"])
        .env("HOME", home.path())
        .env("CRASH_WAIT", "0")
        .output()
        .unwrap();
    let said = String::from_utf8(o.stdout).unwrap();
    assert!(said.contains(&format!("crashed  {function}\n")), "{said}");
    assert!(said.contains("it belongs to ..., or ...\n"), "{said}");
    assert!(said.contains("file.rs\n"), "{said}");
    let rest = said.replace(&function, "").to_lowercase();
    assert!(!rest.contains(&user.to_lowercase()), "{said}");
}

/// tests/quit/mod.rs shows only these of an app that hangs, because GitHub's logs are public.
#[test]
fn every_line_of_the_apps_log_begins_with_its_name() {
    fn files(at: &Path, all: &mut Vec<PathBuf>) {
        for f in fs::read_dir(at).unwrap() {
            let f = f.unwrap().path();
            if f.is_dir() {
                files(&f, all);
            } else if f.extension().is_some_and(|e| e == "rs") {
                all.push(f);
            }
        }
    }
    let src = root().join("src");
    let mut all = vec![];
    files(&src, &mut all);
    let (mut lines, mut others) = (0, vec![]);
    for f in all {
        let name = f.strip_prefix(&src).unwrap();
        // The other programs do not write into the app's log, or have a name of their own there.
        if name.starts_with("bin") && !name.starts_with("bin/app") {
            continue;
        }
        let text = fs::read_to_string(&f).unwrap();
        // Without the tests, which are at the end of a file.
        let end = text.find("mod tests {").unwrap_or(text.len());
        for (at, tell) in text[..end].match_indices("tell!(") {
            lines += 1;
            let what = text[at + tell.len()..].trim_start();
            if !what.starts_with("\"millryte: ") {
                let line = text[..at].lines().count();
                others.push(format!("src/{}:{line}", name.display()));
            }
        }
    }
    assert!(lines > 50, "it has found only {lines} lines");
    assert!(others.is_empty(), "these begin otherwise: {others:#?}");
}
