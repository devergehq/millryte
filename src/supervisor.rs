//! All the tools together.

use crate::across::front::Front;
use crate::across::sign_in::{self, No, Secret};
use crate::config::{Config, Timing, ToolConfig};
use crate::hosts::{self, Hosts, Saved};
use crate::link::{keep, Link};
use crate::links::{Known, Links};
use crate::status::{Notice, State, Status, ToolStatus};
use crate::tool::{Msg, Runner, Shared};
use crate::update;
use crate::update::helper::{Answer, Told};
use crate::update::news::News;
use crate::update::offers::{Found, Look, Offer};
use crate::update::words::{self, Said};
use serde::{Deserialize, Serialize};
use std::io::Result;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

/// What a person can ask of a tool, from the menu or with the command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    Start,
    Stop,
    Restart,
}

struct Tool {
    name: String,
    tx: Sender<Msg>,
    shared: Arc<Mutex<Shared>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

type OnFile = Box<dyn Fn(&str) -> std::result::Result<String, String> + Send + Sync>;

type OnCheck = Box<dyn Fn() -> Found + Send + Sync>;

pub struct Supervisor {
    tools: Vec<Tool>,
    home: PathBuf,
    real: bool,
    notice: Mutex<Option<Notice>>,
    /// What is wrong with the commands on PATH.
    commands: Mutex<Vec<String>>,
    table: Vec<ToolConfig>,
    /// The custom host names, and why the saved ones do not count, if so.
    hosts: Mutex<Saved>,
    /// About the last update.
    update: Mutex<Option<Said>>,
    /// A newer version that waits.
    offer: Mutex<Option<Offer>>,
    /// Takes a new version from a file. Not there in an app that does not update itself.
    file: OnceLock<OnFile>,
    /// Looks for a new version now. As `file`.
    check: OnceLock<OnCheck>,
    look: Mutex<Option<Look>>,
    /// For a notification.
    news: Mutex<Option<News>>,
    /// What macOS did not show, or not yet.
    not_shown: Mutex<Option<News>>,
    /// To other Macs. Not there while the app only waits for an update.
    link: OnceLock<Link>,
    /// The pages of the other Mac, at the ports of the tools here. It does nothing on a Mac that has not joined one.
    front: Arc<Front>,
    /// Gets the sign-in links of the tools. Not there until the app listens for them.
    links: OnceLock<Known>,
}

impl Supervisor {
    /// Hold no port and run no tool, and say why.
    pub fn idle(config: &Config, why: Notice) -> Supervisor {
        let logs = config.home.join("logs");
        let tools = config.tools.iter().map(|t| Tool {
            name: t.name.clone(),
            // Nobody listens.
            tx: channel().0,
            shared: Arc::new(Mutex::new(Shared::waiting(t, &logs))),
            thread: Mutex::new(None),
        });
        Supervisor {
            tools: tools.collect(),
            home: config.home.clone(),
            real: config.real,
            notice: Mutex::new(Some(why)),
            commands: Mutex::default(),
            table: config.tools.clone(),
            hosts: Mutex::new(hosts::read(&config.home, &config.tools, config.real)),
            update: Mutex::default(),
            offer: Mutex::default(),
            file: OnceLock::new(),
            check: OnceLock::new(),
            look: Mutex::default(),
            news: Mutex::default(),
            not_shown: Mutex::default(),
            link: OnceLock::new(),
            front: Arc::default(),
            links: OnceLock::new(),
        }
    }

    /// Stop every tool, and start none until `release`. `why` is shown with each. False when one has not ended after `limit`.
    pub fn hold(&self, limit: Duration, why: &'static str) -> bool {
        let (tx, still) = channel();
        for t in &self.tools {
            let _ = t.tx.send(Msg::Hold(why, tx.clone()));
        }
        let until = Instant::now() + limit;
        self.tools.iter().all(|_| {
            let left = until.saturating_duration_since(Instant::now());
            still.recv_timeout(left).is_ok()
        })
    }

    pub fn release(&self) {
        for t in &self.tools {
            let _ = t.tx.send(Msg::Release);
        }
    }

    /// Returns at once.
    pub(crate) fn role_changed(&self) {
        for t in &self.tools {
            let _ = t.tx.send(Msg::Role);
        }
    }

    /// Take every port and start every tool. Returns at once.
    pub fn start(config: &Config, timing: Timing) -> Result<Supervisor> {
        Supervisor::with(config, timing, true)
    }

    /// The same for a new version that is being checked: no tool accepts a change until `accept_changes`.
    pub fn checking(config: &Config, timing: Timing) -> Result<Supervisor> {
        let s = Supervisor::with(config, timing, false)?;
        s.say(Some(Notice {
            text: "This new version is being checked. The tools accept changes in a moment.".into(),
            busy: true,
            ..Notice::default()
        }));
        Ok(s)
    }

    pub fn accept_changes(&self) {
        for t in &self.tools {
            let _ = t.tx.send(Msg::Changes(true));
        }
        self.say(None);
    }

    /// Above all tools, in the menu and in the status.
    pub fn say(&self, n: Option<Notice>) {
        *self.notice.lock().unwrap() = n;
    }

    fn with(config: &Config, timing: Timing, changes: bool) -> Result<Supervisor> {
        let logs = config.home.join("logs");
        std::fs::create_dir_all(&logs)?;
        // Before the first start, so that no tool has to start twice.
        let hosts = hosts::read(&config.home, &config.tools, config.real);
        let front = Arc::<Front>::default();
        let tools = config.tools.iter().map(|t| {
            let (tx, rx) = channel();
            let shared = Arc::new(Mutex::new(Shared::new(t, &logs)));
            let runner = Runner {
                tool: t.clone(),
                timing,
                home: config.home.clone(),
                helper: config.helper.clone(),
                shared: shared.clone(),
                tx: tx.clone(),
                rx,
                changes,
                hostname: hosts.hosts.get(&t.name).cloned(),
                front: front.clone(),
            };
            let thread = std::thread::Builder::new()
                .name(t.name.clone())
                .spawn(move || runner.run())?;
            Ok(Tool {
                name: t.name.clone(),
                tx,
                shared,
                thread: Mutex::new(Some(thread)),
            })
        });
        Ok(Supervisor {
            tools: tools.collect::<Result<_>>()?,
            home: config.home.clone(),
            real: config.real,
            notice: Mutex::default(),
            commands: Mutex::default(),
            table: config.tools.clone(),
            hosts: Mutex::new(hosts),
            update: Mutex::default(),
            offer: Mutex::default(),
            file: OnceLock::new(),
            check: OnceLock::new(),
            look: Mutex::default(),
            news: Mutex::default(),
            not_shown: Mutex::default(),
            link: OnceLock::new(),
            front,
            links: OnceLock::new(),
        })
    }

    /// What the user has decided about the update that waits. The helper looks for it every few seconds.
    pub fn answer(&self, told: &Told, a: Answer) -> Result<()> {
        told.answer(&self.home, a)
    }

    pub fn status(&self) -> Status {
        let tools: Vec<_> = self
            .tools
            .iter()
            .map(|t| t.shared.lock().unwrap().now())
            .collect();
        let mut update = self.update.lock().unwrap();
        // One that runs has answered its health check.
        let of = |name: &str| tools.iter().find(|t| t.name == name);
        words::still(
            &mut update,
            SystemTime::now(),
            |t| of(t).is_some_and(|t| t.state == State::Running),
            |t| of(t).map_or_else(|| t.into(), |t| t.title.clone()),
        );
        let update = update.clone();
        let off = self.not_shown.lock().unwrap();
        let off = off.as_ref().is_some_and(|n| SystemTime::now() < n.until);
        Status {
            version: crate::version(),
            test_copy: !self.real || tools.iter().any(|t| t.stand_in),
            notice: self.notice.lock().unwrap().clone(),
            commands: self.commands.lock().unwrap().clone(),
            update,
            notifications_off: off,
            offer: self.offer.lock().unwrap().clone(),
            look: self.look.lock().unwrap().clone(),
            link: self.link.get().and_then(Link::status),
            tools,
        }
    }

    /// False when there is no such tool. Waits a moment, so that a status read next shows that it was heard.
    pub fn act(&self, tool: &str, act: Act) -> bool {
        let Some(t) = self.tools.iter().find(|t| t.name == tool) else {
            return false;
        };
        let (tx, heard) = channel();
        if t.tx.send(Msg::Act(act, tx)).is_ok() {
            let _ = heard.recv_timeout(Duration::from_secs(1));
        }
        true
    }

    /// About an update that is over, or was not begun. In the menu and in the status.
    pub fn update(&self, said: Option<Said>) {
        *self.not_shown.lock().unwrap() = None;
        *self.update.lock().unwrap() = said;
    }

    pub fn tell(&self, n: News) {
        *self.news.lock().unwrap() = Some(n);
    }

    /// What a notification has to say now, once. Whoever takes it shows it, and then says `told` or `in_menu`.
    pub fn news(&self) -> Option<News> {
        self.news.lock().unwrap().take()
    }

    /// macOS has shown it.
    pub fn told(&self, n: &News) {
        n.told(&self.home);
        let mut update = self.update.lock().unwrap();
        if *update == Some(n.said()) {
            *update = None;
        }
    }

    /// macOS does not show it, or not yet. If the menu says something about an update already, that is the same or more.
    pub fn in_menu(&self, n: &News) {
        *self.not_shown.lock().unwrap() = Some(n.clone());
        self.update.lock().unwrap().get_or_insert_with(|| n.said());
    }

    /// To try once more, now that the user allows it.
    pub fn not_shown(&self) -> Option<News> {
        self.not_shown.lock().unwrap().take()
    }

    pub(crate) fn offer(&self, o: Option<Offer>) {
        *self.offer.lock().unwrap() = o;
    }

    pub(crate) fn look(&self, l: Option<Look>) {
        *self.look.lock().unwrap() = l;
    }

    pub(crate) fn on_check(&self, f: OnCheck) {
        let _ = self.check.set(f);
    }

    /// For the command: looks for a new version now. As `file`.
    pub fn check(&self) -> std::result::Result<String, String> {
        let found = self.check.get().ok_or(words::NO_UPDATES)?();
        let text = words::found_in_terminal(&found);
        if found.is_answer() {
            Ok(text)
        } else {
            Err(text)
        }
    }

    pub(crate) fn on_file(&self, f: OnFile) {
        let _ = self.file.set(f);
    }

    /// For the command: a file with a new version. Gives the text for the user, as an error if it was not accepted.
    pub fn file(&self, name: &str) -> std::result::Result<String, String> {
        let f = self.file.get();
        f.map_or_else(|| Err(words::NO_UPDATES.into()), |f| f(name))
    }

    /// For the menu, which alone may change anything about it.
    pub fn link(&self) -> Option<&Link> {
        self.link.get()
    }

    pub(crate) fn on_link(&self, l: Link) {
        self.front.leads(Arc::new(l.handle()));
        let _ = self.link.set(l);
    }

    /// What the menu calls a tool.
    pub fn title(&self, tool: &str) -> String {
        self.tool(tool).map_or_else(|| tool.into(), |t| t.title)
    }

    pub(crate) fn commands(&self, wrong: Vec<String>) {
        *self.commands.lock().unwrap() = wrong;
    }

    /// The custom host names as they are saved.
    pub fn hosts(&self) -> Saved {
        self.hosts.lock().unwrap().clone()
    }

    /// As the file is now, with what somebody wrote into it since. The tools keep their names until it is saved or they all start again.
    pub fn hosts_in_file(&self) -> Saved {
        hosts::read(&self.home, &self.table, self.real)
    }

    /// What is wrong with these, for each tool on its own. For the fields, while somebody types.
    pub fn check_hosts(&self, typed: &Hosts) -> std::result::Result<Hosts, Hosts> {
        hosts::check(typed, &self.table, self.real)
    }

    /// Save the custom host names, and start those tools again whose name is another one now. Only the menu's window may: the
    /// control socket takes orders from any program, and a sign-in link goes to this name.
    pub fn set_hosts(&self, typed: &Hosts) -> std::result::Result<(), String> {
        let new = self
            .check_hosts(typed)
            .map_err(|w| w.into_values().collect::<Vec<_>>().join(". "))?;
        let mut now = self.hosts.lock().unwrap();
        // A tool that is started again meanwhile would count against the new version.
        if self.notice.lock().unwrap().as_ref().is_some_and(|n| n.busy) {
            return Err("Not saved: an update is not finished yet".into());
        }
        hosts::save(&self.home, &self.table, &new).map_err(|e| match e.kind() {
            std::io::ErrorKind::StorageFull => "Not saved: the disk is full".into(),
            _ => format!("Not saved: {e}"),
        })?;
        for t in &self.tools {
            // One that keeps its name is left alone.
            let _ = t.tx.send(Msg::Name(new.get(&t.name).cloned()));
        }
        *now = Saved {
            typed: new.clone(),
            hosts: new,
            unreadable: None,
        };
        Ok(())
    }

    /// Read the file again, for names that somebody wrote into it, and start every tool again at once, also while its page is
    /// used. Not a tool that the user has stopped: that one has the name when it starts.
    pub fn restart_all(&self) {
        // The menu does not offer it now.
        if self.notice.lock().unwrap().is_some() {
            return;
        }
        // Before the names: a tool that gets another one is stopping already.
        let mut all = self.status().tools;
        all.retain(|t| !matches!(t.state, State::Stopped | State::Stopping));
        {
            let mut now = self.hosts.lock().unwrap();
            *now = hosts::read(&self.home, &self.table, self.real);
            for t in &self.tools {
                let _ = t.tx.send(Msg::Name(now.hosts.get(&t.name).cloned()));
            }
        }
        for t in all {
            self.act(&t.name, Act::Restart);
        }
    }

    pub(crate) fn tool(&self, tool: &str) -> Option<ToolStatus> {
        let t = self.tools.iter().find(|t| t.name == tool)?;
        Some(t.shared.lock().unwrap().now())
    }

    /// Shown with the tool until it is taken back with `None`, or this Mac joins another one or leaves it. `joining` is what
    /// [`Supervisor::joining`] said at the click. False, and nothing is noted, if that has changed since.
    pub(crate) fn note(&self, tool: &str, joining: Option<&str>, note: Option<&str>) -> bool {
        let t = self.tools.iter().find(|t| t.name == tool);
        t.is_some_and(|t| t.shared.lock().unwrap().note(joining, note))
    }

    /// By which joining this tool's page here is that of another Mac. `None` if it is this Mac's own.
    pub(crate) fn joining(&self, tool: &str) -> Option<String> {
        let t = self.tools.iter().find(|t| t.name == tool)?;
        let s = t.shared.lock().unwrap();
        s.joining().map(Into::into)
    }

    /// Have a tool send a sign-in link for this ticket (part 7). False when it does not run or does not listen.
    /// Not an `Act`: the control socket takes those from any program, and only the menu may ask for a link.
    pub(crate) fn ask_for_link(&self, tool: &str, ticket: &str) -> bool {
        let Some(t) = self.tools.iter().find(|t| t.name == tool) else {
            return false;
        };
        let (tx, heard) = channel();
        t.tx.send(Msg::Open(ticket.into(), tx)).is_ok()
            && heard.recv_timeout(Duration::from_secs(1)) == Ok(true)
    }

    /// Ask the Mac that this one has joined for a sign-in to its tool, for a click made while `joining` was the joining. `left` is how
    /// long the click still waits.
    pub(crate) fn far_sign_in(
        &self,
        tool: &str,
        joining: &str,
        left: impl Fn() -> Duration,
    ) -> std::result::Result<Option<Secret>, No> {
        let starting = No::Why("Millryte is still starting");
        let road = self.link.get().ok_or(starting)?.handle();
        sign_in::fetch(&road, &self.home, joining, tool, left)
    }

    /// Whether this Mac is still joined as it was at the click. The file changes first, and each tool hears of it a little later.
    pub(crate) fn still(&self, joining: &str) -> bool {
        keep::still(&self.home, joining)
    }

    pub(crate) fn links_are(&self, known: Known) {
        // There is one for as long as the app runs.
        let _ = self.links.set(known);
    }

    pub(crate) fn links(&self) -> Option<Links> {
        self.links.get()?.links()
    }

    /// Call off an update that is going on, stop every tool, all at the same time, and wait until they have ended: at
    /// most 7 seconds and a little. Meanwhile the calls of other Macs end, which takes 8 at most. With what `update::ended` needs after
    /// that, it stays under the 15 seconds that macOS gives the app. The process must end after this: an update's own thread stands still from here.
    pub fn quit(&self) {
        update::quitting(&self.home);
        for t in &self.tools {
            let _ = t.tx.send(Msg::Quit);
        }
        // At the same time as the tools: one after the other would take too long.
        if let Some(l) = self.link.get() {
            l.shut_down();
        }
        for t in &self.tools {
            if let Some(h) = t.thread.lock().unwrap().take() {
                let _ = h.join();
            }
        }
        update::ended(&self.home);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::across::link::{Answers, Calls};
    use crate::link::{keep, Handle, Pace, With};
    use std::sync::mpsc::Receiver;

    const LONG: Duration = Duration::from_secs(5);

    /// The calls of other Macs. They are over once the tools have been told to stop.
    struct Ends(Sender<()>, Mutex<Receiver<()>>, Sender<bool>);

    impl Calls for Ends {
        fn answers(&self, _: &Handle) -> std::result::Result<Arc<dyn Answers>, String> {
            Err("Nobody asks".into())
        }
        fn role_changed(&self, _: &Handle) {}
        fn before_joining(&self) -> std::result::Result<(), String> {
            Ok(())
        }
        fn ending(&self) {
            let _ = self.0.send(());
            let told = self.1.lock().unwrap().recv_timeout(LONG).is_ok();
            let _ = self.2.send(told);
        }
    }

    /// Each waits for the other, so it does not matter how fast this Mac is. One after the other they would take longer than macOS gives.
    #[test]
    fn at_the_end_tools_and_calls_of_other_macs_stop_at_the_same_time() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ToolConfig {
            name: "floor".into(),
            title: "Floor".into(),
            port: 0,
            program: "/usr/bin/true".into(),
            version: None,
            store: None,
            env: Default::default(),
        };
        let config = Config {
            identifier: "test".into(),
            home: dir.path().into(),
            tools: vec![tool],
            real: false,
            helper: "/usr/bin/true".into(),
        };
        let mut s = Supervisor::idle(&config, Notice::default());

        let (calls_end, calls_do) = channel();
        let (tools_end, tools_do) = channel();
        let (says, said) = channel();
        let (tx, orders) = channel();
        let of_tool = says.clone();
        s.tools[0].tx = tx;
        s.tools[0].thread = Mutex::new(Some(std::thread::spawn(move || {
            let told = matches!(orders.recv_timeout(LONG * 3), Ok(Msg::Quit));
            let _ = tools_end.send(());
            let _ = of_tool.send(told && calls_do.recv_timeout(LONG).is_ok());
        })));
        // A Mac with a list. One without has no calls to wait for.
        let (list, _) = keep::begin(dir.path(), "Mac").unwrap();
        keep::save(dir.path(), &list).unwrap();
        s.on_link(Link::start(With {
            moving: None,
            own: None,
            home: dir.path().into(),
            real: false,
            port: 0,
            pace: Pace::default(),
            near: |_| false,
            name: Box::new(|| "Mac".into()),
            tools: Box::new(Default::default),
            still: Box::new(|write| {
                write();
                Ok(())
            }),
            calls: Some(Box::new(Ends(calls_end, Mutex::new(tools_do), says))),
        }));
        s.quit();
        // Each says so within this. Without a limit, a call that was never told would hold up all tests.
        let hears = || said.recv_timeout(LONG * 4);
        assert_eq!([hears(), hears()], [Ok(true), Ok(true)]);
    }
}
