//! What the app does for the commands on PATH: it puts the launcher and the link to itself into its folder, and notices
//! when a command is no longer the launcher (D-34).

use crate::config::Config;
use crate::supervisor::Supervisor;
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
    crate::env::user_path(move |path| {
        std::thread::spawn(move || {
            while let Some(t) = tools.upgrade() {
                t.commands(failed.iter().cloned().chain(wrong(&home, &path)).collect());
                drop(t);
                std::thread::sleep(AGAIN);
            }
        });
    });
}

/// The commands that would not start the launcher.
fn wrong(home: &Path, path: &str) -> Vec<String> {
    let list = home.join("commands.json");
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
            let p = match p.strip_prefix(crate::env::home()) {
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
