//! Holding everything still while `mac.json` is written, with four tools that run, and what each start line says of this Mac.

mod budget;
mod quit;

use budget::Budget;
use millryte::config::{Config, StorePlace, Timing, ToolConfig};
use millryte::link::{find, keep};
use millryte::own::{Own, Records};
use millryte::role;
use millryte::status::State;
use millryte::supervisor::{Act, Supervisor};
use millryte::update::journal::{self, Commands, Owner, Pen};
use millryte::update::lock::Lock;
use millryte::update::Patience;
use serde_json::Value;
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const S: fn(u64) -> Duration = Duration::from_secs;
const TOOLS: [&str; 4] = ["drafting-desk", "review-desk", "floor", "rulebook"];

fn free() -> u16 {
    loop {
        let a = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = a.local_addr().unwrap().port();
        if TcpListener::bind((Ipv6Addr::LOCALHOST, port)).is_ok() {
            return port;
        }
    }
}

fn soon(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + S(45);
    while !f() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct World {
    // Before the folder, which they write to.
    tools: Arc<Supervisor>,
    config: Config,
    dir: tempfile::TempDir,
    _budget: Budget,
}

impl World {
    /// `words` are for the Floor.
    fn new(words: &str) -> World {
        let budget = Budget::take(4);
        let dir = tempfile::tempdir_in(budget::short()).unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        // A folder of its own for each, as with the real tools.
        let store = |name: &str| dir.path().join(name).join("store.db");
        for t in TOOLS {
            std::fs::create_dir(dir.path().join(t)).unwrap();
        }
        let tool = |name: &str| ToolConfig {
            name: name.into(),
            title: name.into(),
            port: free(),
            program: env!("CARGO_BIN_EXE_stand-in").into(),
            version: None,
            env: BTreeMap::from([
                ("STAND_IN_DB".into(), store(name).to_str().unwrap().into()),
                (
                    "STAND_IN".into(),
                    if name == "floor" { words } else { "" }.into(),
                ),
            ]),
            store: Some(StorePlace {
                variable: "STAND_IN_DB".into(),
                path: store(name),
            }),
        };
        let config = Config {
            identifier: "test".into(),
            home,
            tools: TOOLS.map(tool).into(),
            real: false,
            helper: env!("CARGO_BIN_EXE_millryte").into(),
        };
        let tools = Arc::new(Supervisor::start(&config, Timing::default()).unwrap());
        let w = World {
            tools,
            config,
            dir,
            _budget: budget,
        };
        w.all_run();
        w
    }

    fn home(&self) -> &Path {
        &self.config.home
    }

    fn all_run(&self) {
        soon("the four tools run", || {
            let all = self.tools.status().tools;
            all.iter().all(|t| t.state == State::Running)
        });
    }

    fn pids(&self) -> Vec<Option<i32>> {
        self.tools.status().tools.iter().map(|t| t.pid).collect()
    }

    /// The `mac` of each start line that a tool was given, the oldest first.
    fn macs(&self, tool: &str) -> Vec<Value> {
        let log = self.home().join(format!("logs/{tool}.out.log"));
        let text = std::fs::read_to_string(log).unwrap();
        let lines = text.lines().filter_map(|l| serde_json::from_str(l).ok());
        lines
            .filter(|l: &Value| l["agreement"] == 1)
            .map(|l| l.get("mac").cloned().unwrap_or("none".into()))
            .collect()
    }

    fn is_clean(&self) {
        let j = journal::read(self.home()).unwrap();
        assert_eq!((j.state, j.stores), (journal::State::None, vec![]));
        assert!(matches!(journal::commands(self.home()), Commands::Run(_)));
        // A process that starts at the same moment has a copy of the lock for an instant.
        let mut lock = Some(Lock::open(self.home()).unwrap());
        soon("the lock is free", || {
            match lock.take().unwrap().try_alone() {
                Ok(_) => true,
                Err(l) => {
                    lock = Some(l);
                    false
                }
            }
        });
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.tools.quit();
        // Or the folder could not be deleted.
        for t in TOOLS {
            use std::os::unix::fs::PermissionsExt;
            let to = std::fs::Permissions::from_mode(0o700);
            let _ = std::fs::set_permissions(self.dir.path().join(t), to);
        }
    }
}

fn quick() -> Patience {
    Patience {
        stop: S(20),
        hold: S(1),
        ..Patience::default()
    }
}

fn mac(b: &keep::Book) -> Value {
    serde_json::json!({ "id": b.id, "name": b.name })
}

#[test]
fn everything_is_still_while_the_file_is_written_and_each_tool_then_starts_with_it() {
    let w = World::new("");
    let home = w.home();
    let before = w.pids();
    w.tools.act("rulebook", Act::Stop);
    let (b, _) = keep::begin(home, "Studio").unwrap();
    let mut ran = false;
    role::change(home, &w.tools, &quick(), || {
        ran = true;
        for t in w.tools.status().tools {
            assert_eq!((t.pid, t.state), (None, State::Stopped));
            if t.name != "rulebook" {
                assert!(t.summary.contains("link to another Mac"), "{}", t.summary);
            }
        }
        // A click meanwhile starts nothing.
        w.tools.act("floor", Act::Start);
        assert_eq!(w.pids(), [None; 4]);
        assert_eq!(journal::commands(home), Commands::Wait);
        assert!(!Lock::open(home).unwrap().try_shared());
        // No update can begin, and no second change.
        let pen = Pen::take(home, Owner::App).unwrap();
        assert!(pen.begin("1", "2").is_err());
        assert!(role::change(home, &w.tools, &quick(), || panic!("two at once")).is_err());
        assert_eq!(journal::commands(home), Commands::Wait);
        keep::save(home, &b).unwrap();
    })
    .unwrap();
    assert!(ran);
    w.is_clean();
    soon("three run", || {
        let all = w.tools.status().tools;
        all.iter().filter(|t| t.state == State::Running).count() == 3
    });
    assert_eq!(w.macs("rulebook"), ["none"], "as the user left it");
    w.tools.act("rulebook", Act::Start);
    w.all_run();
    assert!(w.pids().iter().zip(&before).all(|(a, b)| a != b));
    for t in TOOLS {
        assert_eq!(w.macs(t), ["none".into(), mac(&b)], "{t}");
    }
    // A command that waits for something ends at its next look.
    assert_eq!(journal::read(home).unwrap().swaps, 1);
    let pen = Pen::take(home, Owner::App).unwrap();
    pen.begin("1", "2").unwrap();
}

#[test]
fn a_tool_that_does_not_stop_in_time_calls_it_off_and_all_four_run_again() {
    let w = World::new("stubborn");
    let before = w.pids();
    let patience = Patience {
        stop: Duration::from_millis(500),
        ..quick()
    };
    let e = role::change(w.home(), &w.tools, &patience, || panic!("too early"));
    assert_eq!(e.unwrap_err(), "a tool could not be stopped");
    w.is_clean();
    soon("four new ones run", || {
        let all = w.tools.status().tools;
        let up = all.iter().all(|t| t.state == State::Running);
        up && all.iter().zip(&before).all(|(t, b)| t.pid != *b)
    });
    assert!(!keep::file(w.home()).exists());
    for t in TOOLS {
        assert_eq!(w.macs(t), ["none", "none"], "{t}");
    }
}

#[test]
fn a_command_that_runs_on_calls_it_off() {
    let w = World::new("");
    let command = Lock::open(w.home()).unwrap();
    assert!(command.try_shared());
    let e = role::change(w.home(), &w.tools, &quick(), || panic!("too early"));
    assert_eq!(
        e.unwrap_err(),
        "a command was still running after 30 seconds"
    );
    drop(command);
    w.is_clean();
    w.all_run();
}

#[test]
fn during_an_update_no_role_changes_and_no_tool_stops() {
    let w = World::new("");
    let before = w.pids();
    let refused = || {
        let was = journal::read(w.home()).unwrap();
        let e = role::change(w.home(), &w.tools, &quick(), || panic!("too early"));
        assert_eq!(e.unwrap_err(), "an update is not finished yet");
        assert_eq!(journal::read(w.home()).unwrap(), was, "it stays as it was");
    };
    let app = Pen::take(w.home(), Owner::App).unwrap();
    // Already while the new version is only being tried.
    app.begin("1", "2").unwrap();
    refused();
    app.hold(&[]).unwrap();
    refused();
    app.sign_over().unwrap();
    refused();
    assert_eq!(w.pids(), before);
}

/// A8 of the agreement between two Macs.
#[test]
fn each_start_line_is_made_from_the_file_as_it_is_then() {
    let w = World::new("");
    let (mut b, _) = keep::begin(w.home(), "Studio").unwrap();
    keep::save(w.home(), &b).unwrap();
    w.tools.act("floor", Act::Restart);
    soon("a second start", || w.macs("floor").len() == 2);
    w.all_run();
    let first = mac(&b);
    // Another key, and so another id.
    std::fs::remove_file(w.home().join("mac.key")).unwrap();
    (b, _) = keep::begin(w.home(), "Tower").unwrap();
    keep::save(w.home(), &b).unwrap();
    w.tools.act("floor", Act::Restart);
    soon("a third start", || w.macs("floor").len() == 3);
    w.all_run();
    assert_eq!(w.macs("floor"), ["none".into(), first, mac(&b)]);

    // Nobody knows which Mac this is, so no tool runs. It is never taken for normal mode.
    std::fs::write(keep::file(w.home()), "{").unwrap();
    w.tools.act("floor", Act::Restart);
    let floor = || w.tools.status().tools[2].clone();
    soon("it is refused", || floor().state == State::Refused);
    assert!(floor().reason.unwrap().starts_with("mac.json: "));
    assert_eq!((floor().pid, w.macs("floor").len()), (None, 3));
    keep::save(w.home(), &b).unwrap();
    w.tools.act("floor", Act::Start);
    w.all_run();
}

/// Such as too many open files. Before there was a `mac.json`, that was one more try and never the end.
#[test]
fn a_file_that_cannot_be_opened_at_the_moment_is_tried_again() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new("");
    let (b, _) = keep::begin(w.home(), "Studio").unwrap();
    keep::save(w.home(), &b).unwrap();
    let may = |m| {
        let to = std::fs::Permissions::from_mode(m);
        std::fs::set_permissions(keep::file(w.home()), to).unwrap();
    };
    may(0);
    w.tools.act("floor", Act::Restart);
    let floor = || w.tools.status().tools[2].clone();
    soon("it is tried again", || floor().state == State::Restarting);
    let why = floor().reason.unwrap();
    assert!(why.contains("mac.json: "), "{why}");
    assert_eq!((floor().pid, w.macs("floor").len()), (None, 1));
    may(0o600);
    // Nobody has clicked.
    w.all_run();
    assert_eq!(w.macs("floor"), ["none".into(), mac(&b)]);
}

/// With the journal clear, an update can hold the tools at once. A word to let them go that comes after that would end its hold.
#[test]
fn the_tools_are_let_go_before_anybody_else_can_hold_them() {
    let w = World::new("");
    let home = w.home();
    let (b, _) = keep::begin(home, "Studio").unwrap();
    std::thread::scope(|s| {
        let goes_on = budget::GoesOn(home);
        let changes = s.spawn(|| {
            role::change(home, &w.tools, &quick(), || {
                keep::save(home, &b).unwrap();
                budget::the_journal_waits(home);
            })
        });
        soon("they start while it is being cleared", || {
            TOOLS.iter().all(|t| w.macs(t).len() == 2)
        });
        assert_eq!(journal::commands(home), Commands::Wait);
        assert!(!changes.is_finished());
        drop(goes_on);
        changes.join().unwrap().unwrap();
    });
    // The first try has failed, and it goes on in the background.
    soon("the journal is clear", || {
        journal::read(home).unwrap().state == journal::State::None
    });
    w.is_clean();
    w.all_run();
}

/// The list and the key came from another Mac, as after moving to a new one.
#[test]
fn a_copied_list_has_its_new_id_before_any_tool_starts() {
    let _budget = Budget::take(5);
    let dir = tempfile::tempdir_in(budget::short()).unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let (old, _) = keep::begin(&home, "Old").unwrap();
    keep::save(&home, &old).unwrap();
    let key = home.join("mac.key");
    let mut k: Value = serde_json::from_slice(&std::fs::read(&key).unwrap()).unwrap();
    k["hardware"] = "00".repeat(16).into();
    std::fs::write(&key, k.to_string()).unwrap();

    let tool = |name| serde_json::json!({ "name": name, "title": name, "port": free(), "program": env!("CARGO_BIN_EXE_stand-in") });
    let table = serde_json::json!({ "identifier": "test", "home": home, "tools": TOOLS.map(tool) });
    std::fs::write(dir.path().join("table.json"), table.to_string()).unwrap();
    let log = dir.path().join("app.log");
    let mut app = std::process::Command::new(env!("CARGO_BIN_EXE_headless"))
        .arg(dir.path().join("table.json"))
        .env("MILLRYTE_LINK_PORT", free().to_string())
        .stdin(std::process::Stdio::null())
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let lines = |t: &str| -> Vec<Value> {
        let text = std::fs::read_to_string(home.join(format!("logs/{t}.out.log")));
        let text = text.unwrap_or_default();
        text.lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    };
    let end = Instant::now() + S(45);
    while !TOOLS.iter().all(|t| !lines(t).is_empty()) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    // Long enough for a second start, if there were one.
    std::thread::sleep(S(2));
    quit::quits(&mut app, |_| {
        std::fs::read_to_string(log).unwrap_or_default()
    });
    let now = keep::this_mac(&home).unwrap().unwrap();
    assert_ne!(now.id, old.id);
    assert_eq!(now.name, find::my_name());
    for t in TOOLS {
        let ids: Vec<_> = lines(t).iter().map(|l| l["mac"]["id"].clone()).collect();
        assert_eq!(ids, [now.id.as_str()], "{t}");
    }
}

/// The app tries again and again to set the rest aside, and the user can leave just before such a try.
#[test]
fn a_try_that_nobody_wants_any_more_stops_no_tool() {
    let w = World::new("");
    let own = Records::of(&w.config, &w.tools);
    let before = w.pids();
    let mut write = |_: &str| -> bool { panic!("it writes") };
    let done = own.set_aside(Instant::now() + S(60), &|| false, &mut write);
    assert_eq!(done, Ok(None));
    assert_eq!(w.pids(), before);
    assert!(!w.home().join("old-records").exists());
    w.is_clean();
}

/// DEV-2128. The app would repair it later, too, but until then the menu would call this Mac joined while its records are back.
#[test]
fn if_leaving_cannot_be_saved_the_records_are_set_aside_again_at_once() {
    let w = World::new("");
    let own = Records::of(&w.config, &w.tools);
    let (mut b, _) = keep::begin(w.home(), "Laptop").unwrap();
    b.role = keep::Role::Joined;
    b.records = Some(
        serde_json::from_value(serde_json::json!({
            "id": "ab".repeat(32), "name": "Studio", "host": "localhost", "port": free(),
        }))
        .unwrap(),
    );
    let mut write = |name: &str| {
        b.more.insert("old_records".into(), name.into());
        keep::save(w.home(), &b).is_ok()
    };
    let old = own.set_aside(Instant::now() + S(60), &|| true, &mut write);
    assert_eq!(old.unwrap().unwrap().waits, None);
    assert!(own.now().unwrap().1, "all are aside");
    assert!(own.now().unwrap().0.is_as_counted());
    // As after a kill, before the first try to finish it: one is not aside, and nobody has said so.
    use std::os::unix::fs::PermissionsExt;
    let place = w.dir.path().join("floor");
    let may = |m| std::fs::set_permissions(&place, PermissionsExt::from_mode(m)).unwrap();
    may(0o700);
    let (old, done) = own.now().unwrap();
    assert!(!done && !old.is_as_counted() && !old.is_unfinished());
    may(0o500);
    let store = w.dir.path().join("floor/store.db");
    let mut were_back = false;
    let mut write = || {
        were_back = store.exists();
        false
    };
    own.put_back(&mut write).unwrap();
    assert!(were_back);
    assert!(own.now().unwrap().1, "some are not aside again");
    assert!(!store.exists());
    // The same Millryte has set them aside.
    assert!(!w.home().join("backups").exists());
    // One that joined before anything was set aside: no folder is named.
    b.more.remove("old_records");
    keep::save(w.home(), &b).unwrap();
    let (old, done) = own.now().unwrap();
    assert!(!done && !old.is_as_counted());
    w.is_clean();
}

/// It can be taken back, and then the tool fails as it did before.
#[test]
fn a_backup_from_leaving_is_named_until_a_tool_is_well_with_a_version_that_stays() {
    let _budget = Budget::take(1);
    let dir = tempfile::tempdir_in(budget::short()).unwrap();
    let tool = serde_json::json!({ "name": "floor", "title": "Floor", "port": free(), "program": env!("CARGO_BIN_EXE_stand-in") });
    let table = serde_json::json!({ "identifier": "test", "home": dir.path(), "tools": [tool] });
    let file = dir.path().join("table.json");
    std::fs::write(&file, table.to_string()).unwrap();
    let backup = dir.path().join("backups/1-before-leaving-0");
    std::fs::create_dir_all(&backup).unwrap();
    for f in ["floor.db", "floor.not-started"] {
        std::fs::write(backup.join(f), "").unwrap();
    }
    let timing = Timing {
        health_every: Duration::from_millis(100),
        ..Timing::default()
    };
    let tools = Supervisor::checking(&Config::load(&file).unwrap(), timing).unwrap();
    soon("it runs", || {
        tools.status().tools[0].state == State::Running
    });
    // Some more looks at its health.
    std::thread::sleep(S(1));
    let named = || millryte::update::store::before_leaving(dir.path(), "floor").is_some();
    assert!(named(), "the version was not checked yet");
    tools.accept_changes();
    soon("it is still named", || !named());
    tools.quit();
}
