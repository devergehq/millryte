//! The one table of tools: name, port and program (D-44). It is built into the app: see build.rs.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The app's bundle identifier, which is also the name of its launchd job.
    pub identifier: String,
    /// Where the app keeps its socket and logs. `~/` is the user's home.
    pub home: PathBuf,
    pub tools: Vec<ToolConfig>,
    /// Whether this is the table that ships, in a bundle: the user's own app. The file cannot say so itself, and
    /// anything else is a test copy, which the menu shows.
    #[serde(skip)]
    pub real: bool,
    /// The `millryte` command, which the app has look up who holds a port.
    #[serde(skip)]
    pub helper: PathBuf,
}

/// The table that this program was built with.
const BUILT_IN: &str = include_str!(concat!(env!("OUT_DIR"), "/table.json"));
/// The table that ships.
const SHIPPED: &str = include_str!("../resources/millryte.json");

/// The same table, whichever versions it asks for: a release may fill those in.
fn same(a: &Config, b: &Config) -> bool {
    let tool = |t: &ToolConfig| ToolConfig {
        version: None,
        ..t.clone()
    };
    a.identifier == b.identifier
        && a.home == b.home
        && a.tools.iter().map(tool).eq(b.tools.iter().map(tool))
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolConfig {
    /// `drafting-desk`, `review-desk`, `floor` or `rulebook`. It is also the first part of the address.
    pub name: String,
    /// What the menu calls it.
    pub title: String,
    pub port: u16,
    /// Relative to the bundle's `Contents`, or to the folder of the file when there is no bundle.
    pub program: PathBuf,
    /// The version that `/health` must report. `null` accepts any.
    #[serde(default)]
    pub version: Option<String>,
    /// Where its data is (part 5). Updates need it.
    #[serde(default)]
    pub store: Option<StorePlace>,
    /// Added to the tool's environment, after the app has cleaned it.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorePlace {
    /// The variable that names another store.
    pub variable: String,
    /// The default. `~/` is the user's home.
    pub path: PathBuf,
}

impl ToolConfig {
    /// The store it uses when the app runs it.
    pub fn store_path(&self) -> std::result::Result<PathBuf, &'static str> {
        let place = self
            .store
            .as_ref()
            .ok_or("the table does not say where its store is")?;
        let path = match self.env.get(&place.variable) {
            Some(p) => PathBuf::from(p),
            None => place.path.clone(),
        };
        if path.is_absolute() {
            Ok(path)
        } else {
            Err("the path of its store is not a full one")
        }
    }

    /// What the browser sends as `Host`.
    pub fn host(&self) -> String {
        format!("{}.localhost:{}", self.name, self.port)
    }

    pub fn address(&self) -> String {
        format!("http://{}", self.host())
    }
}

impl Config {
    /// A table in a file: for `headless`, and for the app of a new release that is tried out.
    pub fn load(file: &Path) -> Result<Config> {
        Config::read(&std::fs::read(file)?, file)
    }

    /// `file` is where the text is from. Programs are named from there.
    fn read(text: &[u8], file: &Path) -> Result<Config> {
        let bad =
            |e: String| Error::new(ErrorKind::InvalidData, format!("{}: {e}", file.display()));
        let mut c: Config = serde_json::from_slice(text).map_err(|e| bad(e.to_string()))?;
        // As written, before any path is filled in. A program name in it is then the bundle's own Helpers.
        c.real = file.ends_with("Contents/Resources/millryte.json")
            && serde_json::from_str(SHIPPED).is_ok_and(|s| same(&c, &s));
        let from_home = |p: &mut PathBuf| {
            if let Ok(rest) = p.strip_prefix("~") {
                *p = crate::env::home().join(rest);
            }
        };
        from_home(&mut c.home);
        if !c.home.is_absolute() {
            return Err(bad("home must be a full path, or start with ~/".into()));
        }
        let folder = file.parent().unwrap_or(Path::new("/"));
        // Contents/Resources/millryte.json: programs are named from Contents.
        let base = if folder.ends_with("Contents/Resources") {
            folder.parent().unwrap_or(folder)
        } else {
            folder
        };
        c.helper = if folder.ends_with("Contents/Resources") {
            base.join("Helpers/millryte")
        } else {
            // `headless`: they are built into the same folder.
            std::env::current_exe()?.with_file_name("millryte")
        };
        for (i, t) in c.tools.iter_mut().enumerate() {
            t.program = base.join(&t.program);
            if let Some(s) = &mut t.store {
                from_home(&mut s.path);
            }
            if t.port == 0 || t.name.is_empty() {
                return Err(bad(format!("tool {i} needs a name and a port")));
            }
        }
        for (i, t) in c.tools.iter().enumerate() {
            if c.tools[..i]
                .iter()
                .any(|o| o.name == t.name || o.port == t.port)
            {
                return Err(bad(format!(
                    "{} has the name or port of another tool",
                    t.name
                )));
            }
        }
        Ok(c)
    }

    /// The bundle around this program: `<bundle>/Contents/<somewhere>/<program>`.
    pub fn bundle() -> Result<PathBuf> {
        let me = std::fs::canonicalize(std::env::current_exe()?)?;
        Ok(me.ancestors().nth(3).unwrap_or(Path::new("/")).into())
    }

    /// The table that this program was built with, for a program in the bundle. The copy of it in the bundle's
    /// Resources is for people and scripts, and is not read here.
    pub fn built_in() -> Result<Config> {
        Config::built_in_at(&Config::bundle()?)
    }

    fn built_in_at(bundle: &Path) -> Result<Config> {
        // From a build folder it must not find the user's own app.
        if !bundle.join("Contents/Info.plist").is_file() {
            return Err(Error::new(ErrorKind::NotFound, "it is not in a bundle"));
        }
        let file = bundle.join("Contents/Resources/millryte.json");
        Config::read(BUILT_IN.as_bytes(), &file)
    }
}

/// Every wait in the agreement, in one place, so that a test can shorten them.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// How long a port may be taken before the app says so (part 1).
    pub port_patience: Duration,
    pub port_try: Duration,
    /// How often it tries again after that.
    pub port_retry: Duration,
    /// How long to wait for the name of the program that has it.
    pub holder_wait: Duration,
    /// From closing the pipe to SIGTERM, and from there to SIGKILL (part 2).
    pub stop_term: Duration,
    pub stop_kill: Duration,
    /// Between two health checks, and how long one may take (part 3).
    pub health_every: Duration,
    pub health_wait: Duration,
    pub health_misses: u32,
    /// Failures within the window after which the app stops trying (D-44).
    pub failures: usize,
    pub failure_window: Duration,
    /// Before the first restart. It doubles with each failure still in the window.
    pub restart_after: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        let s = Duration::from_secs;
        Timing {
            port_patience: s(15),
            port_try: Duration::from_millis(100),
            port_retry: s(10),
            holder_wait: s(3),
            stop_term: s(5),
            stop_kill: s(2),
            health_every: s(10),
            health_wait: s(5),
            health_misses: 3,
            failures: 5,
            failure_window: s(600),
            restart_after: s(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(at: &str, json: &str) -> Result<Config> {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join(at);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, json).unwrap();
        Config::load(&f)
    }

    const ONE: &str = r#"{"name":"floor","title":"Floor","port":4777,"program":"Helpers/floor"}"#;

    #[test]
    fn programs_are_found_from_the_bundle_and_home_from_the_user() {
        let c = load(
            "A.app/Contents/Resources/millryte.json",
            &format!(r#"{{"identifier":"x","home":"~/.m","tools":[{ONE}]}}"#),
        )
        .unwrap();
        assert!(c.tools[0].program.ends_with("A.app/Contents/Helpers/floor"));
        assert!(c.helper.ends_with("A.app/Contents/Helpers/millryte"));
        assert_eq!(c.home, crate::env::home().join(".m"));
        assert_eq!(c.tools[0].address(), "http://floor.localhost:4777");
    }

    #[test]
    fn only_the_table_that_ships_in_a_bundle_is_the_real_app() {
        let bundle = "A.app/Contents/Resources/millryte.json";
        let real = |at: &str, from: &str, to: &str| {
            assert!(SHIPPED.contains(from), "{from}");
            load(at, &SHIPPED.replace(from, to)).unwrap().real
        };
        assert!(real(bundle, "", ""));
        let pinned = "\"port\": 4777, \"version\": \"1.0.0\"";
        assert!(real(bundle, "\"port\": 4777", pinned));

        assert!(!real("millryte.json", "", ""), "not in a bundle");
        for (from, to) in [
            ("au.com.deverge.millryte", "au.com.deverge.millryte.test"),
            ("~/.millryte", "/tmp/millryte"),
            ("4777", "24777"),
            ("Helpers/floor", "Helpers/stand-in"),
            (
                "\"port\": 4777",
                "\"port\": 4777, \"env\": {\"FLOOR_DB\": \"/tmp/f\"}",
            ),
        ] {
            assert!(!real(bundle, from, to), "{to}");
        }
    }

    #[test]
    fn the_table_beside_the_program_is_not_read() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("A.app");
        std::fs::create_dir_all(app.join("Contents/Resources")).unwrap();
        let none = Config::built_in_at(&app).unwrap_err();
        assert_eq!(none.kind(), ErrorKind::NotFound, "not a bundle");

        std::fs::write(app.join("Contents/Info.plist"), "").unwrap();
        let built = Config::built_in_at(&app).unwrap();
        assert!(built.real);
        let floor = built.tools.iter().find(|t| t.name == "floor").unwrap();
        assert_eq!(floor.program, app.join("Contents/Helpers/floor"));
        let other = SHIPPED.replace("4777", "24777");
        std::fs::write(app.join("Contents/Resources/millryte.json"), other).unwrap();
        assert!(same(&Config::built_in_at(&app).unwrap(), &built));
    }

    #[test]
    fn two_tools_cannot_share_a_port() {
        let two = ONE.replace("\"floor\"", "\"other\"");
        let r = load(
            "c.json",
            &format!(r#"{{"identifier":"x","home":"/m","tools":[{ONE},{two}]}}"#),
        );
        assert!(r
            .unwrap_err()
            .to_string()
            .contains("other has the name or port"));
    }

    #[test]
    fn the_table_that_ships_is_right() {
        let c = Config::load(Path::new("resources/millryte.json")).unwrap();
        assert_eq!(c.identifier, "au.com.deverge.millryte");
        let all: Vec<_> = c.tools.iter().map(|t| (t.name.as_str(), t.port)).collect();
        assert_eq!(
            all,
            [
                ("drafting-desk", 7341),
                ("review-desk", 7777),
                ("floor", 4777),
                ("rulebook", 4778)
            ]
        );
        // As in part 5 of the agreement.
        let home = crate::env::home();
        let stores = c.tools.iter().map(|t| {
            let s = t.store.as_ref().unwrap();
            assert_eq!(t.store_path().unwrap(), s.path);
            let p = s.path.strip_prefix(&home).unwrap().display().to_string();
            (s.variable.clone(), p)
        });
        let want = [
            ("DRAFTING_DESK_DB", ".drafting-desk/desk.db"),
            ("REVIEW_DESK_DB", ".review-desk/review-desk.db"),
            ("FLOOR_DB", ".floor/floor.db"),
            ("RULEBOOK_DB", ".rulebook/rulebook.db"),
        ];
        assert!(stores.eq(want.map(|(a, b)| (a.to_string(), b.to_string()))));
    }
}
