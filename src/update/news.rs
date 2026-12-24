//! What a notification says about an update that is over, or was not begun, and that each is told once. Showing it is the menu-bar
//! app's business: see `src/bin/app/notify.rs`.
//!
//! Every update begins with a click today. **An update that begins by itself and is put off must stay quiet**: whoever builds
//! that may not call `News::put_off` for it.

use super::helper::{self, Outcome, Plan, Report};
use super::words;
use super::{begin, journal, DAY};
use crate::config::{Config, ToolConfig};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct News {
    /// macOS puts one with the same name in the place of the last one.
    pub id: String,
    pub title: String,
    pub text: String,
    /// The menu says it so long if macOS does not show it.
    pub until: SystemTime,
    /// The update's id. That it was told is kept, so that a restart does not tell it again.
    update: Option<String>,
}

/// What is kept about the last update, because the version before is gone by the time that it is over.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    update: String,
    /// Each tool and the version it had before.
    before: Vec<(String, String)>,
    told: bool,
}

fn file(home: &Path) -> PathBuf {
    home.join("update-news.json")
}

impl Kept {
    /// Nothing about another update counts.
    fn read(home: &Path, update: &str) -> Kept {
        let k = std::fs::read(file(home)).ok();
        let k = k.and_then(|k| serde_json::from_slice::<Kept>(&k).ok());
        k.filter(|k| k.update == update).unwrap_or_else(|| Kept {
            update: update.into(),
            ..Kept::default()
        })
    }

    fn write(&self, home: &Path) {
        if let Err(e) = helper::whole(&file(home), self) {
            crate::tell!("millryte: what was told about an update could not be written: {e}");
        }
    }
}

/// For the new version, while the helper checks it: the app from before is still there and says which versions its tools had.
pub fn remember(home: &Path) {
    let Some(update) = journal::read(home).ok().and_then(|j| j.update) else {
        return;
    };
    let mut k = Kept::read(home, &update);
    let old = Plan::read(home, Some(&update)).map_or_else(|| begin::new_app(home), |p| p.other);
    if let Ok(c) = Config::load(&old.join("Contents/Resources/millryte.json")) {
        let version = |t: ToolConfig| Some((t.name, t.version?));
        k.before = c.tools.into_iter().filter_map(version).collect();
        k.write(home);
    }
}

/// How the last update ended, if that was not told yet and is no older than a day.
pub fn due(home: &Path, tools: &[ToolConfig], title: impl Fn(&str) -> String) -> Option<News> {
    let r = Report::read(home)?;
    // Without one it was not begun, and that was told when it happened.
    let update = r.update.clone()?;
    let until = super::of_use(home, &r)? + DAY;
    let k = Kept::read(home, &update);
    if k.told || SystemTime::now() >= until {
        return None;
    }
    let to = r.to.as_deref()?;
    let (title, text) = match r.outcome {
        Outcome::Worked => {
            words::news_installed(to, &changes(&k.before, tools), &r.unchecked, title)
        }
        Outcome::Bad => words::news_went_back(&r, title)?,
        Outcome::TryLater | Outcome::Refused => {
            words::news_put_off(to, &words::ended(&r, until, title)?)
        }
        // The user has just said so.
        Outcome::Kept => return None,
    };
    Some(News {
        id: format!("update-{update}"),
        title,
        text,
        until,
        update: Some(update),
    })
}

/// Each tool with its version before and now, as far as they are known.
fn changes(before: &[(String, String)], now: &[ToolConfig]) -> Vec<words::Change> {
    let old = |name: &str| before.iter().find(|b| b.0 == name).map(|b| b.1.clone());
    let one = |t: &ToolConfig| words::Change {
        title: t.title.clone(),
        versions: old(&t.name).zip(t.version.clone()),
    };
    now.iter().map(one).collect()
}

impl News {
    /// The user has clicked, and it was not begun.
    pub fn put_off(to: &str, said: &words::Said) -> News {
        let now = SystemTime::now();
        let at = now.duration_since(SystemTime::UNIX_EPOCH);
        let (title, text) = words::news_put_off(to, said);
        News {
            id: format!("not-begun-{}", at.map_or(0, |t| t.as_millis())),
            title,
            text,
            until: now + DAY,
            update: None,
        }
    }

    /// macOS has it. It is not told again.
    pub fn told(&self, home: &Path) {
        if let Some(update) = &self.update {
            let mut k = Kept::read(home, update);
            k.told = true;
            k.write(home);
        }
    }

    /// The same for the menu.
    pub fn said(&self) -> words::Said {
        let text = format!("{}. {}", self.title, self.text);
        words::Said {
            text: text.trim_end().into(),
            until: Some(self.until),
            ..words::Said::default()
        }
    }

    /// For a test copy, which shows nothing: each below the last.
    pub fn write_down(&self, home: &Path) {
        use std::io::Write;
        let f = std::fs::File::options()
            .append(true)
            .create(true)
            .open(home.join("logs/news.log"));
        let text = format!("{}\n{}\n", self.title, self.text);
        if let Err(e) = f.and_then(|mut f| f.write_all(text.as_bytes())) {
            crate::tell!("millryte: the news could not be written: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(at: &Path, floor: &str, book: &str) -> Vec<ToolConfig> {
        let tool = |n: &str, title: &str, port: u16, v: &str| serde_json::json!({ "name": n, "title": title, "port": port, "program": "x", "version": v });
        let t = serde_json::json!({ "identifier": "test.millryte.news", "home": "/nowhere", "tools":
            [tool("floor", "Floor", 1, floor), tool("rulebook", "Rulebook", 2, book)] });
        let at = at.join("Contents/Resources");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join("millryte.json"), t.to_string()).unwrap();
        Config::load(&at.join("millryte.json")).unwrap().tools
    }

    fn write(home: &Path, id: &str, outcome: Outcome, to: &str) {
        let mut r = Report::not_begun(to, "Floor: it does not answer");
        (r.update, r.outcome, r.from) = (Some(id.into()), outcome, Some("0.0.9".into()));
        r.put(home).unwrap();
    }

    #[test]
    fn a_version_that_works_is_told_once_with_the_tools_that_changed() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        let open =
            r#"{"format":1,"state":"swapped","owner":"helper","update":"1","swaps":1,"stores":[]}"#;
        std::fs::write(home.join("journal.json"), open).unwrap();
        // The app from before lies there only until the update is over.
        let old = begin::new_app(home);
        table(&old, "0.5.2", "0.2.5");
        remember(home);
        std::fs::remove_dir_all(&old).unwrap();
        // The app was started again meanwhile.
        remember(home);
        let tools = table(&home.join("new"), "0.6.0", "0.2.5");
        let now = crate::version();
        let news = || due(home, &tools, str::to_owned);
        assert_eq!(news(), None, "it is not over");
        write(home, "1", Outcome::Worked, &now);
        let n = news().unwrap();
        assert_eq!(n.title, format!("Millryte {now} is installed"));
        assert_eq!(n.text, "Floor 0.5.2 → 0.6.0. The other tool is unchanged.");
        assert_eq!(news(), Some(n.clone()), "not shown yet, so it is still due");
        n.told(home);
        assert_eq!(news(), None);
        // The next update is another one, and what is known about the last one does not count for it.
        write(home, "2", Outcome::Worked, &now);
        assert_eq!(news().unwrap().text, "");
    }

    #[test]
    fn what_is_old_or_no_longer_so_or_was_told_already_is_no_news() {
        let d = tempfile::tempdir().unwrap();
        let (home, now) = (d.path(), crate::version());
        let news = || due(home, &[], str::to_owned);
        assert_eq!(news(), None);
        write(home, "1", Outcome::Bad, "999.0.0");
        let n = news().unwrap();
        assert_eq!(n.title, "Millryte 999.0.0 did not work");
        assert_eq!(n.text, "0.0.9 is running again. No data was lost.");
        // The first start of this version finds how an update of long ago ended.
        let f = std::fs::File::options()
            .append(true)
            .open(helper::report_file(home))
            .unwrap();
        f.set_modified(SystemTime::now() - DAY).unwrap();
        assert_eq!(news(), None);
        // Somebody has put another version there by hand since.
        write(home, "1", Outcome::Worked, "0.0.1");
        assert_eq!(news(), None);
        write(home, "1", Outcome::Kept, &now);
        assert_eq!(news(), None);
        // That one was told when it happened.
        Report::not_begun("999.0.0", "x").write(home);
        assert_eq!(news(), None);
    }

    #[test]
    fn without_notifications_the_menu_says_it_for_a_day() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "1", Outcome::Worked, &crate::version());
        let n = due(d.path(), &[], str::to_owned).unwrap();
        let text = format!("Millryte {} is installed.", crate::version());
        let mut said = Some(n.said());
        let still = |said: &mut _, now| words::still(said, now, |_| true, str::to_owned);
        still(&mut said, n.until - std::time::Duration::from_secs(1));
        assert_eq!(said.as_ref().map(|s| s.text.clone()), Some(text));
        still(&mut said, n.until);
        assert_eq!(said, None);
    }
}
