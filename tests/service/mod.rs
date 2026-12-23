//! Plays macOS's service manager, as far as an update needs it: it starts a job at once, starts it again when it ends with
//! anything but 0, and ends it when it is removed. What it does is held to the real one in `tests/jobs.rs`.

use millryte::spawn::{self, Program};
use millryte::update::jobs::{Found, Job, Jobs};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Error, ErrorKind, Result, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A folder for programs that many tests start, gone with the next run. macOS checks each new file at its first start, one after the
/// other for the whole Mac, which takes half a second and more. It does not check another hard link to a file that it knows.
#[allow(dead_code)]
pub fn shared() -> &'static Path {
    static AT: OnceLock<PathBuf> = OnceLock::new();
    AT.get_or_init(|| {
        // On the disk where the tests are, or there could be no links.
        let at = std::env::var_os("MILLRYTE_TEST_DIR");
        let at = at.map_or(env!("CARGO_TARGET_TMPDIR").into(), PathBuf::from);
        let all = at.join("programs");
        std::fs::create_dir_all(&all).unwrap();
        for old in std::fs::read_dir(&all).unwrap().flatten() {
            let pid = old.file_name().to_str().and_then(|p| p.parse().ok());
            if pid.is_none_or(|p: i32| unsafe { libc::kill(p, 0) } != 0) {
                let _ = std::fs::remove_dir_all(old.path());
            }
        }
        let mine = all.join(std::process::id().to_string());
        std::fs::create_dir_all(&mine).unwrap();
        mine
    })
}

/// Another name for a program. Never write into it: every other test has the same file.
#[allow(dead_code)]
pub fn link(from: &Path, to: &Path) {
    // Another disk has no links to this one. Then it is a slower copy.
    if std::fs::hard_link(from, to).is_err() {
        std::fs::copy(from, to).unwrap();
    }
}

/// Put a script at `to`, which has to find what it needs beside itself. macOS has checked it already: it is started once with
/// `warm`, and has to end then.
#[allow(dead_code)]
pub fn script(name: &str, text: &str, to: &Path) {
    use std::os::unix::fs::PermissionsExt;
    static MADE: Mutex<Vec<String>> = Mutex::new(vec![]);
    let from = shared().join(name);
    let mut made = MADE.lock().unwrap();
    if !made.iter().any(|m| m == name) {
        std::fs::write(&from, text).unwrap();
        std::fs::set_permissions(&from, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Command::new(&from).arg("warm").status().unwrap().success());
        made.push(name.into());
    }
    drop(made);
    link(&from, to);
}

const AGAIN: Duration = Duration::from_secs(1);

/// Runs every case, `n` at a time. One that fails does not keep the others from running.
#[allow(dead_code)]
pub fn each<T: Sync>(n: usize, cases: &[T], f: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..n.min(cases.len()) {
            s.spawn(|| {
                while let Some(case) = cases.get(next.fetch_add(1, SeqCst)) {
                    f(case);
                }
            });
        }
    });
}

struct Entry {
    job: Job,
    child: Option<i32>,
    /// When to start it, if it has to be.
    start: Option<Instant>,
}

#[derive(Default)]
struct All {
    jobs: HashMap<String, Entry>,
    off: Vec<String>,
    over: bool,
    /// For every program that it starts.
    env: Vec<(String, String)>,
}

/// Whether it is the one that ends everything when it is dropped.
pub struct Pretend(Arc<Mutex<All>>, bool);

impl Pretend {
    pub fn new() -> Pretend {
        let all = Arc::new(Mutex::new(All::default()));
        let mine = all.clone();
        std::thread::spawn(move || loop {
            let mut a = mine.lock().unwrap();
            if a.over {
                return;
            }
            let env = a.env.clone();
            a.jobs.values_mut().for_each(|e| e.turn(&env));
            drop(a);
            std::thread::sleep(Duration::from_millis(10));
        });
        Pretend(all, true)
    }

    /// The same one, for somebody else.
    #[allow(dead_code)]
    pub fn same(&self) -> Pretend {
        Pretend(self.0.clone(), false)
    }

    /// Let other processes reach it as they reach the real one: through a program in place of `launchctl`, which goes into
    /// `MILLRYTE_TEST_LAUNCHCTL`. The programs that it starts get it, and `env`.
    #[allow(dead_code)]
    pub fn open(&self, dir: &Path, env: &[(&str, &str)]) {
        let (sock, ctl) = (dir.join("ctl.sock"), dir.join("launchctl"));
        let text = "#!/usr/bin/perl\nuse IO::Socket::UNIX;\nexit 0 if $ARGV[0] eq 'warm';\n\
             my $dir = $0 =~ s|/[^/]*$||r;\n\
             my $s = IO::Socket::UNIX->new(Peer => \"$dir/ctl.sock\") or exit 5;\n\
             print $s join(\"\\t\", @ARGV), \"\\n\"; my $code = <$s>; print while <$s>; exit $code;\n";
        script("launchctl", text, &ctl);
        let mut all: Vec<_> = env
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        all.push(("MILLRYTE_TEST_LAUNCHCTL".into(), ctl.display().to_string()));
        self.0.lock().unwrap().env = all;
        let l = UnixListener::bind(sock).unwrap();
        let me = Pretend(self.0.clone(), false);
        std::thread::spawn(move || {
            for c in l.incoming() {
                let mut c = c.unwrap();
                if me.0.lock().unwrap().over {
                    return;
                }
                let mut line = String::new();
                let _ = BufReader::new(&c).read_line(&mut line);
                let (code, text) = me.asked(line.trim_end());
                let _ = write!(c, "{code}\n{text}");
            }
        });
    }

    #[allow(dead_code)]
    fn asked(&self, line: &str) -> (i32, String) {
        let args: Vec<&str> = line.split('\t').collect();
        let label = |s: &str| s.rsplit('/').next().unwrap().to_owned();
        let done = |r: Result<()>| match r {
            Ok(()) => (0, String::new()),
            Err(_) => (5, String::new()),
        };
        match args[..] {
            ["print", job] => match self.find(&label(job)) {
                Found::There(Some(pid)) => (0, format!("x = {{\n\tpid = {pid}\n}}\n")),
                Found::There(None) => (0, "x = {\n}\n".into()),
                _ => (113, String::new()),
            },
            ["print-disabled", _] => {
                let off = &self.0.lock().unwrap().off;
                let lines = off.iter().map(|l| format!("\t\"{l}\" => disabled\n"));
                let lines: String = lines.collect();
                (0, format!("disabled services = {{\n{lines}}}\n"))
            }
            ["kickstart", "-k", job] => done(self.restart(&label(job))),
            ["bootout", job] => done(self.remove(&label(job))),
            ["bootstrap", _, file] => {
                let say = ["-convert", "json", "-o", "-", file];
                let out = Command::new("/usr/bin/plutil").args(say).output().unwrap();
                let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
                let text = |v: &serde_json::Value| v.as_str().unwrap().to_owned();
                let mut args = v["ProgramArguments"].as_array().unwrap().iter().map(text);
                done(self.add(&Job {
                    label: text(&v["Label"]),
                    program: args.next().unwrap().into(),
                    args: args.collect(),
                }))
            }
            _ => (64, String::new()),
        }
    }

    /// As the switch in System Settings.
    #[allow(dead_code)]
    pub fn switch(&self, label: &str, on: bool) {
        let mut a = self.0.lock().unwrap();
        a.off.retain(|l| l != label);
        if !on {
            a.off.push(label.into());
            a.jobs.remove(label);
        }
    }
}

impl Drop for Pretend {
    fn drop(&mut self) {
        if !self.1 {
            return;
        }
        let mut a = self.0.lock().unwrap();
        a.over = true;
        a.jobs.clear();
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.end();
    }
}

impl Entry {
    fn end(&mut self) {
        if let Some(pid) = self.child.take() {
            spawn::signal(pid, libc::SIGKILL);
            spawn::reap(pid);
        }
    }

    fn turn(&mut self, env: &[(String, String)]) {
        if let Some(pid) = self.child {
            let mut status = 0;
            if unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) } == pid {
                self.child = None;
                self.start = (status != 0).then(|| Instant::now() + AGAIN);
            }
        }
        if self.child.is_none() && self.start.is_some_and(|t| t <= Instant::now()) {
            let args: Vec<&str> = self.job.args.iter().map(String::as_str).collect();
            let own =
                std::env::vars_os().filter(|(k, _)| !env.iter().any(|(e, _)| k == e.as_str()));
            let env: Vec<_> = own
                .chain(env.iter().map(|(k, v)| (k.into(), v.into())))
                .collect();
            let (out, err) = (std::io::stdout(), std::io::stderr());
            // As the app does it, and not with `Command`. That one could keep a pipe open that another test has just made, and that
            // test would then wait for the end of this program.
            let started = spawn::start(&Program {
                path: &self.job.program,
                args: &args,
                env: &env,
                dir: None,
                fds: &[(out.as_fd(), 1), (err.as_fd(), 2)],
            });
            // The real one keeps a job whose program is not there, too, and tries again.
            self.start = started.is_err().then(|| Instant::now() + AGAIN);
            self.child = started.ok();
        }
    }
}

impl Jobs for Pretend {
    fn find(&self, label: &str) -> Found {
        match self.0.lock().unwrap().jobs.get(label) {
            Some(e) => Found::There(e.child),
            None => Found::Gone,
        }
    }

    fn add(&self, job: &Job) -> Result<()> {
        let mut a = self.0.lock().unwrap();
        if a.jobs.contains_key(&job.label) || a.off.contains(&job.label) {
            return Err(Error::from(ErrorKind::AlreadyExists));
        }
        let entry = Entry {
            job: job.clone(),
            child: None,
            start: Some(Instant::now()),
        };
        a.jobs.insert(job.label.clone(), entry);
        Ok(())
    }

    fn off(&self, label: &str) -> bool {
        self.0.lock().unwrap().off.iter().any(|l| l == label)
    }

    fn restart(&self, label: &str) -> Result<()> {
        let mut a = self.0.lock().unwrap();
        let env = a.env.clone();
        let e = a.jobs.get_mut(label).ok_or(ErrorKind::NotFound)?;
        e.end();
        e.start = Some(Instant::now());
        e.turn(&env);
        Ok(())
    }

    fn remove(&self, label: &str) -> Result<()> {
        self.0.lock().unwrap().jobs.remove(label);
        Ok(())
    }
}
