//! What the app does for the commands on PATH: it puts the launcher and the link to itself into its folder, and notices
//! when a command is no longer the launcher (D-34).

use crate::config::Config;
use crate::env;
use crate::supervisor::Supervisor;
use crate::update::lock::Lock;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{ErrorKind, Result};
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

const AGAIN: Duration = Duration::from_secs(60);
/// Where each command was put, by whoever put it there. Without this file the app says nothing about commands.
const LIST: &str = "commands.json";

#[derive(Deserialize)]
struct Placed {
    links: BTreeMap<String, PathBuf>,
}

/// macOS can run an app that was opened where it was downloaded from a path that goes away again.
fn goes_away(bundle: &Path) -> bool {
    bundle.iter().any(|p| p == "AppTranslocation")
}

/// Write the launcher and the `app` link. Call it only as the one app of this folder, and before the journal is first
/// written. Also over a newer launcher: after going back, the commands belong to the older app. Without a bundle there
/// is nothing to write.
pub fn write(config: &Config) -> Result<()> {
    let Some(contents) = config
        .helper
        .parent()
        .filter(|p| p.ends_with("Contents/Helpers"))
        .and_then(Path::parent)
    else {
        return Ok(());
    };
    let bundle = contents.parent().unwrap_or(contents);
    if goes_away(bundle) {
        return Ok(());
    }
    // Made here, because a command in a sandbox may only be able to read it.
    Lock::open(&config.home)?;
    let link = config.home.join("app");
    if std::fs::read_link(&link).ok().as_deref() != Some(bundle) {
        put(&link, |new| symlink(bundle, new))?;
    }
    let launcher = config.home.join("launcher");
    // Only its content, and not marks such as the one for a downloaded file.
    let ours = std::fs::read(contents.join("Helpers/launcher"))?;
    let runs = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.permissions().mode() & 0o111 != 0);
    // Not at every start: macOS may look through a new program before it runs.
    if !runs(&launcher) || std::fs::read(&launcher)? != ours {
        put(&launcher, |new| {
            std::fs::write(new, &ours)?;
            std::fs::set_permissions(new, PermissionsExt::from_mode(0o755))
        })?;
    }
    Ok(())
}

/// Whole or not at all: a command may start at any moment.
fn put(at: &Path, make: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let new = at.with_extension("new");
    match std::fs::remove_file(&new) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => make(&new)?,
    }
    std::fs::rename(new, at)
}

/// Look now and every minute, for as long as the app runs, and have the menu and `millryte status` say what is wrong.
pub fn watch(config: &Config, written: Result<()>, tools: &Arc<Supervisor>) {
    let home = config.home.clone();
    let tools: Weak<Supervisor> = Arc::downgrade(tools);
    let failed = written
        .err()
        .map(|e| format!("The commands were not renewed: {e}"));
    // The tools ask the shell at their start. Once is enough, so wait for that.
    env::user_path(move |_| {
        std::thread::spawn(move || {
            let mut eye = Eye {
                path: env::known_path(),
                ..Eye::default()
            };
            while let Some(t) = tools.upgrade() {
                // The shell can take long, and what failed is known already.
                let all = |more: Vec<String>| failed.iter().cloned().chain(more).collect();
                if eye.said.is_empty() {
                    t.commands(all(vec![]));
                }
                t.commands(all(eye.look(&home, env::path_now)));
                drop(t);
                std::thread::sleep(AGAIN);
            }
        });
    });
}

/// What was seen of the commands so far.
#[derive(Default)]
struct Eye {
    /// The user's own. `None` until a shell has said.
    path: Option<String>,
    said: Vec<String>,
    /// Looks since the shell was last asked.
    looks: u32,
}

impl Eye {
    /// What is wrong. Without the user's `PATH` that is not known, so then nothing is. The user may also have changed it,
    /// so it is asked for again before anything new is said, and now and then for as long as something is wrong.
    fn look(&mut self, home: &Path, ask: impl Fn() -> Option<String>) -> Vec<String> {
        if !home.join(LIST).exists() {
            self.said.clear();
            return vec![];
        }
        let mut fresh = false;
        if self.path.is_none() {
            self.path = ask();
            fresh = true;
        }
        let see = |path: &Option<String>| path.as_ref().map_or(vec![], |p| wrong(home, p));
        let mut now = see(&self.path);
        self.looks += 1;
        if !now.is_empty() && !fresh && (now != self.said || self.looks >= 10) {
            if let Some(p) = ask() {
                self.path = Some(p);
                now = see(&self.path);
            }
            self.looks = 0;
        }
        self.said = now.clone();
        now
    }
}

/// The commands that would not start the launcher.
fn wrong(home: &Path, path: &str) -> Vec<String> {
    let list = home.join(LIST);
    let text = match std::fs::read(&list) {
        Err(e) if e.kind() == ErrorKind::NotFound => return vec![],
        other => other,
    };
    let placed: Placed = match text.and_then(|t| Ok(serde_json::from_slice(&t)?)) {
        Ok(p) => p,
        Err(e) => return vec![format!("{} cannot be read: {e}", list.display())],
    };
    let id = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
    let launcher = id(&home.join("launcher"));
    let say = |name: &String| match first(name.as_ref(), path) {
        None => Some(format!("The command {name} is not on your PATH")),
        Some(p) if id(&p) != launcher => {
            let p = match p.strip_prefix(env::home()) {
                Ok(rest) => Path::new("~").join(rest),
                Err(_) => p,
            };
            Some(format!(
                "The command {name} is not Millryte's: {}",
                p.display()
            ))
        }
        Some(_) => None,
    };
    placed.links.keys().filter_map(say).collect()
}

/// The program that a shell would start.
fn first(name: &OsStr, path: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find(|p| {
            std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_warning_rests_on_the_path_the_user_has_now() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        let bin = home.join("bin");
        std::fs::create_dir(&bin).unwrap();
        std::fs::write(home.join("launcher"), "").unwrap();
        std::fs::set_permissions(home.join("launcher"), PermissionsExt::from_mode(0o755)).unwrap();
        symlink(home.join("launcher"), bin.join("floor")).unwrap();
        let (right, other) = (bin.to_str().unwrap(), "/nowhere");
        let asked = Cell::new(0);
        let look = |eye: &mut Eye, says: Option<&str>| {
            asked.set(0);
            let said = eye.look(home, || {
                asked.set(asked.get() + 1);
                says.map(Into::into)
            });
            (said.len(), asked.get())
        };
        let mut eye = Eye::default();
        assert_eq!(
            look(&mut eye, Some(other)),
            (0, 0),
            "nothing was taken over"
        );
        std::fs::write(home.join(LIST), r#"{"links":{"floor":"/x/floor"}}"#).unwrap();
        // The shell does not answer: nothing is known, so nothing is wrong. It is asked again.
        assert_eq!(look(&mut eye, None), (0, 1));
        assert_eq!(look(&mut eye, Some(right)), (0, 1));
        assert_eq!(look(&mut eye, Some(other)), (0, 0), "all is well");
        // What it knew was out of date.
        eye.path = Some(other.into());
        assert_eq!(look(&mut eye, Some(right)), (0, 1));
        // Really wrong, and then put right by the user.
        eye.path = Some(other.into());
        assert_eq!(look(&mut eye, Some(other)), (1, 1));
        for _ in 0..9 {
            assert_eq!(look(&mut eye, Some(right)), (1, 0));
        }
        assert_eq!(look(&mut eye, Some(right)), (0, 1));
    }
}
