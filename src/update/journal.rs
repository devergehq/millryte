//! Where an update has got to: `~/.millryte/journal.json`. Written before each step, so that whoever comes next after a
//! crash knows what to do. Commands read it to know whether they have to wait.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Result, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const FORMAT: u32 = 1;
/// Between two tries of a write that must be made.
const AGAIN: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    None,
    Trying,
    Holding,
    BackingUp,
    Ready,
    Swapped,
    GoingBack,
    Done,
}

/// The only one that may write the journal, and the one that clears it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    App,
    Helper,
}

/// A store that the update takes from one version to another. If both are the same, it may: nobody could find out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub tool: String,
    pub from: i64,
    pub to: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    format: u32,
    pub state: State,
    pub owner: Owner,
    /// The update's own id. Its plan, helper and backup carry the same one, and those of another update are not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<String>,
    /// How often the app in place has changed, in either direction.
    pub swaps: u64,
    /// The app's versions.
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    /// Only the stores whose version changes, or may change.
    pub stores: Vec<Change>,
}

impl Journal {
    fn none(swaps: u64) -> Journal {
        Journal {
            format: FORMAT,
            state: State::None,
            owner: Owner::App,
            update: None,
            swaps,
            from: None,
            to: None,
            stores: vec![],
        }
    }

    /// Everything is held for a change of this Mac's role, and not for an update: those have an id.
    fn is_role(&self) -> bool {
        self.state == State::Holding && self.update.is_none()
    }

    fn commands_wait(&self) -> bool {
        match self.state {
            State::None | State::Trying | State::Done => false,
            State::Holding
            | State::BackingUp
            | State::Ready
            | State::Swapped
            | State::GoingBack => !self.stores.is_empty(),
        }
    }
}

fn path(home: &Path) -> PathBuf {
    home.join("journal.json")
}

/// No file means no update. An error means that it cannot be understood: then nobody may write to a store, start a tool
/// or change the journal.
pub fn read(home: &Path) -> Result<Journal> {
    let text = match std::fs::read(path(home)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Journal::none(0)),
        other => other?,
    };
    let bad = |s: String| Error::new(ErrorKind::InvalidData, s);
    let v: serde_json::Value =
        serde_json::from_slice(&text).map_err(|e| bad(format!("it is not JSON: {e}")))?;
    if v["format"] != FORMAT {
        return Err(bad(format!("its format is {}, not {FORMAT}", v["format"])));
    }
    serde_json::from_value(v).map_err(|e| bad(e.to_string()))
}

/// What a command does now. Ask **after** taking the lock: before it, the answer can be out of date by then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Commands {
    /// With the number of swaps, which goes on to the tool.
    Run(u64),
    Wait,
}

pub fn commands(home: &Path) -> Commands {
    match read(home) {
        Ok(j) if !j.commands_wait() => Commands::Run(j.swaps),
        _ => Commands::Wait,
    }
}

/// Whether the app of a folder is quitting. Held for each change there, so that none is made after the last one.
/// The app has one folder. Tests have many at once, and those do not wait for each other.
fn ended(home: &Path) -> &'static Mutex<bool> {
    static ALL: Mutex<BTreeMap<PathBuf, &'static Mutex<bool>>> = Mutex::new(BTreeMap::new());
    let mut all = ALL.lock().unwrap();
    all.entry(home.into())
        .or_insert_with(|| Box::leak(Box::default()))
}

/// Does not return once this app is quitting: whoever is in the middle of an update stops here.
fn turn(home: &Path) -> MutexGuard<'static, bool> {
    let ended = ended(home).lock().unwrap();
    if !*ended {
        return ended;
    }
    drop(ended);
    loop {
        std::thread::park();
    }
}

/// Do this only if the app is not quitting, and let it not quit meanwhile.
pub(super) fn before_the_end<T>(home: &Path, f: impl FnOnce() -> T) -> T {
    let _turn = turn(home);
    f()
}

/// The app's last change, for when it quits. While the journal is still the app's, nothing real has changed, and macOS
/// does not start an app again that ended with 0: so nobody else would clear it, and commands would wait.
pub(super) fn end(home: &Path) -> Result<()> {
    let mut ended = ended(home).lock().unwrap();
    if std::mem::replace(&mut *ended, true) {
        return Ok(());
    }
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        let j = read(home)?;
        if j.owner != Owner::App || j.state == State::None {
            return Ok(());
        }
        match write(home, &Journal::none(j.swaps)) {
            Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            other => return other,
        }
    }
}

fn busy(why: &str) -> Error {
    Error::new(ErrorKind::ResourceBusy, why)
}

fn new_id() -> String {
    let mut b = [0u8; 8];
    unsafe { libc::arc4random_buf(b.as_mut_ptr().cast(), b.len()) };
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// The only way to write the journal.
///
/// **A write that returns an error may have been made all the same:** the new file is there, and only the last sync failed.
/// So whoever gets an error reads the journal before it decides anything, or writes again until there is none.
#[derive(Debug)]
pub struct Pen {
    home: PathBuf,
    owner: Owner,
    /// What this one has begun: the id of the update, or none for a change of the role, and the number of swaps then.
    mine: Mutex<Option<(Option<String>, u64)>>,
}

impl Pen {
    /// Refused when the journal belongs to the other one, or cannot be read.
    pub fn take(home: &Path, me: Owner) -> Result<Pen> {
        let pen = Pen {
            home: home.into(),
            owner: me,
            mine: Mutex::new(None),
        };
        pen.read()?;
        Ok(pen)
    }

    /// The app's last write of an update: from here on the journal is the helper's. The app does this itself, so that there
    /// is never a second one who writes. After an error the journal is still the app's.
    pub fn sign_over(&self) -> Result<()> {
        self.change(|j| j.owner = Owner::Helper).or_else(|e| {
            let signed = read(&self.home).is_ok_and(|j| j.owner == Owner::Helper);
            if signed {
                return Ok(());
            }
            Err(e)
        })
    }

    pub fn read(&self) -> Result<Journal> {
        let j = read(&self.home)?;
        if j.owner == self.owner {
            Ok(j)
        } else {
            let who = j.owner;
            Err(Error::new(
                ErrorKind::PermissionDenied,
                format!("the journal belongs to the {who:?}").to_lowercase(),
            ))
        }
    }

    fn change(&self, f: impl FnOnce(&mut Journal)) -> Result<()> {
        self.change_if(|j| {
            f(j);
            Ok(())
        })
    }

    /// Nothing is written if `f` gives an error.
    fn change_if(&self, f: impl FnOnce(&mut Journal) -> Result<()>) -> Result<()> {
        before_the_end(&self.home, || {
            let mut j = self.read()?;
            f(&mut j)?;
            write(&self.home, &j)
        })
    }

    /// The first write of an update. Returns its id. Refused while this Mac's role changes.
    pub fn begin(&self, from: &str, to: &str) -> Result<String> {
        let id = new_id();
        self.change_if(|j| {
            if j.is_role() {
                return Err(busy("this Mac is just being set up for other Macs"));
            }
            j.state = State::Trying;
            j.update = Some(id.clone());
            (j.from, j.to) = (Some(from.into()), Some(to.into()));
            j.stores = vec![];
            self.begins(j);
            Ok(())
        })?;
        Ok(id)
    }

    /// The first write of a change of this Mac's role, and the only one before its end: commands wait from here on. Refused while an
    /// update is open, also one that is only being tried. Looking and writing are one step, so the two can never both begin.
    ///
    /// `swaps` goes up here and not at the end. A command that waits for something then ends at its next look, whatever happens
    /// after this. If nothing comes of the change, it is only started once more.
    pub fn begin_role(&self, stores: &[Change]) -> Result<()> {
        self.change_if(|j| {
            if j.state != State::None {
                return Err(busy("an update is not finished yet"));
            }
            j.state = State::Holding;
            j.stores = stores.to_vec();
            j.swaps += 1;
            self.begins(j);
            Ok(())
        })
    }

    /// Before it is written: an error does not mean that it was not.
    fn begins(&self, j: &Journal) {
        *self.mine.lock().unwrap() = Some((j.update.clone(), j.swaps));
    }

    /// From here on commands wait, if a store changes. Written before the lock is asked for, or new commands would keep
    /// it out.
    pub fn hold(&self, stores: &[Change]) -> Result<()> {
        self.change(|j| {
            j.state = State::Holding;
            j.stores = stores.to_vec();
        })
    }

    pub fn write(&self, state: State) -> Result<()> {
        self.change(|j| j.state = state)
    }

    /// The first write after the app in place has changed, or may have.
    pub fn swapped(&self, state: State) -> Result<()> {
        self.change(|j| {
            j.state = state;
            j.swaps += 1;
        })
    }

    /// Write until there is no error, however long that takes. For what must not be left half done. An error means that the
    /// journal is not ours, or cannot be read.
    pub fn insist(&self, write: impl Fn(&Pen) -> Result<()>) -> Result<()> {
        let mut said = false;
        loop {
            match write(self) {
                Err(e)
                    if !matches!(
                        e.kind(),
                        ErrorKind::PermissionDenied | ErrorKind::InvalidData
                    ) =>
                {
                    if !std::mem::replace(&mut said, true) {
                        crate::tell!(
                            "millryte: the journal could not be written, trying again: {e}"
                        );
                    }
                    std::thread::sleep(AGAIN);
                }
                other => return other,
            }
        }
    }

    /// The end of an update. The file stays, and so does the number of swaps.
    pub fn clear(&self) -> Result<()> {
        self.change(|j| *j = Journal::none(j.swaps))
    }

    /// Clear what this pen has begun, and nothing else. After an error the file can say `none` already, and by the next try somebody else
    /// can have begun something.
    pub fn clear_mine(&self) -> Result<()> {
        let Some((update, swaps)) = self.mine.lock().unwrap().clone() else {
            return Ok(());
        };
        before_the_end(&self.home, || {
            let j = self.read()?;
            // An update has an id of its own. A change of the role has none, and raises `swaps`.
            let mine = j.update == update && (update.is_some() || j.swaps == swaps);
            if j.state == State::None || !mine {
                return Ok(());
            }
            write(&self.home, &Journal::none(j.swaps))
        })
    }

    /// Clear what an earlier app left. Nothing if it says something else by now: then a new update has begun.
    pub(super) fn clear_old(&self, old: &Journal) -> Result<()> {
        self.change(|j| {
            if j == old {
                *j = Journal::none(j.swaps);
            }
        })
    }
}

/// Whole or not at all, also when the power goes.
fn write(home: &Path, j: &Journal) -> Result<()> {
    let new = home.join("journal.new");
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&new)?;
    f.write_all(&serde_json::to_vec(j)?)?;
    // F_FULLFSYNC on macOS.
    f.sync_all()?;
    std::fs::rename(&new, path(home))?;
    #[cfg(test)]
    tests::fail_here()?;
    File::open(home)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local!(static FAILS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });

    /// As when the disk is full or failing just after the rename.
    pub(super) fn fail_here() -> Result<()> {
        match FAILS.get() {
            0 => Ok(()),
            n => {
                FAILS.set(n - 1);
                Err(Error::from(ErrorKind::StorageFull))
            }
        }
    }

    fn helpers(home: &Path) -> Pen {
        Pen::take(home, Owner::App).unwrap().sign_over().unwrap();
        Pen::take(home, Owner::Helper).unwrap()
    }

    #[test]
    fn a_write_that_fails_after_the_rename_is_not_taken_for_none() {
        let d = tempfile::tempdir().unwrap();
        let app = Pen::take(d.path(), Owner::App).unwrap();
        app.begin("1", "2").unwrap();
        app.hold(&one()).unwrap();
        // Signed over, whatever the disk says of it. Then the app must not call the update off.
        FAILS.set(1);
        app.sign_over().unwrap();
        assert!(app.clear().is_err());
        let helper = Pen::take(d.path(), Owner::Helper).unwrap();

        FAILS.set(1);
        assert!(helper.write(State::Done).is_err());
        assert_eq!(
            read(d.path()).unwrap().state,
            State::Done,
            "but it is there"
        );
        FAILS.set(3);
        helper.insist(|p| p.write(State::Done)).unwrap();
        assert_eq!(FAILS.get(), 0, "again until there is no error");
        // Not ours: it does not try for ever.
        assert!(app.insist(|p| p.write(State::Done)).is_err());

        // Not signed over when nothing could be written at all.
        let d = tempfile::tempdir().unwrap();
        let app = Pen::take(d.path(), Owner::App).unwrap();
        app.begin("1", "2").unwrap();
        std::fs::create_dir(d.path().join("journal.new")).unwrap();
        assert!(app.sign_over().is_err());
        assert_eq!(read(d.path()).unwrap().owner, Owner::App);
    }

    #[test]
    fn a_late_clear_leaves_what_somebody_else_has_begun() {
        let d = tempfile::tempdir().unwrap();
        let pen = || Pen::take(d.path(), Owner::App).unwrap();
        let now = || read(d.path()).unwrap();
        let begin: [fn(&Pen); 2] = [
            |p| drop(p.begin("1", "2").unwrap()),
            |p| p.begin_role(&one()).unwrap(),
        ];
        for first in begin {
            for second in begin {
                let (a, b) = (pen(), pen());
                first(&a);
                // It is cleared, and the disk says that it is not.
                FAILS.set(1);
                assert!(a.clear_mine().is_err());
                assert_eq!(now().state, State::None);
                second(&b);
                let theirs = now();
                a.clear_mine().unwrap();
                assert_eq!(now(), theirs);
                b.clear_mine().unwrap();
                assert_eq!(now().state, State::None);
            }
        }
        // Refused: it has begun nothing, so nothing of it is there to clear.
        let (a, b) = (pen(), pen());
        a.begin_role(&one()).unwrap();
        assert!(b.begin_role(&one()).is_err() && b.begin("1", "2").is_err());
        b.clear_mine().unwrap();
        assert!(now().is_role());
        a.clear_mine().unwrap();
        // Written, although it ended with an error.
        FAILS.set(1);
        assert!(a.begin_role(&one()).is_err());
        assert!(now().is_role());
        a.clear_mine().unwrap();
        assert_eq!(now().state, State::None);
    }

    #[test]
    fn each_update_has_an_id_of_its_own_until_it_is_cleared() {
        let d = tempfile::tempdir().unwrap();
        let app = Pen::take(d.path(), Owner::App).unwrap();
        let a = app.begin("1", "2").unwrap();
        app.hold(&one()).unwrap();
        assert_eq!(read(d.path()).unwrap().update, Some(a.clone()));
        app.clear().unwrap();
        assert_eq!(read(d.path()).unwrap().update, None);
        let text = std::fs::read_to_string(path(d.path())).unwrap();
        assert!(!text.contains("update"), "as an older version writes it");
        assert_ne!(app.begin("1", "2").unwrap(), a, "the same versions again");
    }

    fn one() -> Vec<Change> {
        vec![Change {
            tool: "floor".into(),
            from: 4,
            to: 5,
        }]
    }

    fn put(home: &Path, text: &str) {
        std::fs::write(path(home), text).unwrap();
    }

    #[test]
    fn who_waits_when() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(commands(d.path()), Commands::Run(0), "no file");
        for (state, wait) in [
            ("none", false),
            ("trying", false),
            ("holding", true),
            ("backing_up", true),
            ("ready", true),
            ("swapped", true),
            ("going_back", true),
            ("done", false),
        ] {
            for (stores, changes) in [
                ("[]", false),
                (r#"[{"tool":"floor","from":4,"to":5}]"#, true),
            ] {
                put(
                    d.path(),
                    &format!(
                        r#"{{"format":1,"state":"{state}","owner":"app","swaps":12,"from":"1.2.0","to":"1.3.0","stores":{stores}}}"#
                    ),
                );
                let want = if wait && changes {
                    Commands::Wait
                } else {
                    Commands::Run(12)
                };
                assert_eq!(commands(d.path()), want, "{state} {stores}");
            }
        }
    }

    #[test]
    fn what_is_not_understood_makes_commands_wait_and_is_not_written_over() {
        let d = tempfile::tempdir().unwrap();
        let good = r#"{"format":1,"state":"none","owner":"app","swaps":3,"stores":[]}"#;
        put(d.path(), good);
        assert_eq!(commands(d.path()), Commands::Run(3));
        for bad in [
            "".to_string(),
            good[..30].into(),
            "[]".into(),
            good.replace("\"format\":1", "\"format\":2"),
            good.replace("none", "resting"),
            good.replace("app", "launcher"),
            good.replace("\"swaps\":3,", ""),
            good.replace(",\"stores\":[]", ""),
        ] {
            put(d.path(), &bad);
            assert_eq!(commands(d.path()), Commands::Wait, "{bad}");
            for me in [Owner::App, Owner::Helper] {
                assert!(Pen::take(d.path(), me).is_err());
            }
            assert_eq!(std::fs::read_to_string(path(d.path())).unwrap(), bad);
        }
        // Not a file that can be read.
        std::fs::remove_file(path(d.path())).unwrap();
        std::fs::create_dir(path(d.path())).unwrap();
        assert_eq!(commands(d.path()), Commands::Wait);
    }

    #[test]
    fn only_its_owner_writes_it() {
        let d = tempfile::tempdir().unwrap();
        let app = Pen::take(d.path(), Owner::App).unwrap();
        assert!(Pen::take(d.path(), Owner::Helper).is_err());
        app.begin("1.2.0", "1.3.0").unwrap();
        app.hold(&one()).unwrap();
        assert_eq!(commands(d.path()), Commands::Wait);

        let helper = helpers(d.path());
        let before = read(d.path()).unwrap();
        assert_eq!(
            (before.state, before.owner),
            (State::Holding, Owner::Helper)
        );
        let e = app.clear().unwrap_err();
        assert_eq!(e.to_string(), "the journal belongs to the helper");
        assert!(app.write(State::Done).is_err() && app.begin("a", "b").is_err());
        assert_eq!(read(d.path()).unwrap(), before);

        helper.swapped(State::Swapped).unwrap();
        helper.write(State::Done).unwrap();
        let j = read(d.path()).unwrap();
        assert_eq!((j.state, j.swaps, j.stores), (State::Done, 1, one()));
        helper.clear().unwrap();
        // It is the app's again, and the number is kept.
        assert_eq!(read(d.path()).unwrap(), Journal::none(1));
        assert!(helper.clear().is_err());
        app.clear().unwrap();
    }

    #[test]
    fn nothing_is_written_after_the_apps_last_change() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().to_owned();
        let app = Pen::take(&home, Owner::App).unwrap();
        app.begin("1", "2").unwrap();
        let (tell, wrote) = std::sync::mpsc::channel();
        std::thread::spawn(move || loop {
            app.hold(&one()).unwrap();
            let _ = tell.send(());
        });
        wrote.recv().unwrap();
        end(&home).unwrap();
        let after = |when: &str| {
            assert_eq!(read(&home).unwrap(), Journal::none(0), "{when}");
        };
        after("at once");
        std::thread::sleep(Duration::from_millis(300));
        after("later");
        end(&home).unwrap();

        // The helper's is left to it.
        let d = tempfile::tempdir().unwrap();
        let helper = helpers(d.path());
        helper.hold(&one()).unwrap();
        end(d.path()).unwrap();
        assert_eq!(read(d.path()).unwrap().state, State::Holding);
    }

    #[test]
    fn what_an_earlier_app_left_is_not_taken_for_a_new_update() {
        let d = tempfile::tempdir().unwrap();
        let app = Pen::take(d.path(), Owner::App).unwrap();
        app.begin("1", "2").unwrap();
        let old = read(d.path()).unwrap();
        app.hold(&one()).unwrap();
        app.clear_old(&old).unwrap();
        assert_eq!(read(d.path()).unwrap().state, State::Holding);
        app.clear_old(&read(d.path()).unwrap()).unwrap();
        assert_eq!(read(d.path()).unwrap().state, State::None);
    }

    #[test]
    fn a_half_written_new_one_is_never_read() {
        let d = tempfile::tempdir().unwrap();
        let pen = Pen::take(d.path(), Owner::App).unwrap();
        pen.begin("1", "2").unwrap();
        // Killed while it wrote the next one.
        std::fs::write(d.path().join("journal.new"), "{\"form").unwrap();
        assert_eq!(read(d.path()).unwrap().state, State::Trying);
        pen.clear().unwrap();
        assert_eq!(read(d.path()).unwrap().state, State::None);
    }
}
