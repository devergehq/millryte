//! Plays macOS's service manager, as far as an update needs it: it starts a job at once, starts it again when it ends with
//! anything but 0, and ends it when it is removed. What it does is held to the real one in `tests/jobs.rs`.

use millryte::update::jobs::{Found, Job, Jobs};
use std::collections::HashMap;
use std::io::{Error, ErrorKind, Result};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const AGAIN: Duration = Duration::from_secs(1);

struct Entry {
    job: Job,
    child: Option<Child>,
    /// When to start it, if it has to be.
    start: Option<Instant>,
}

#[derive(Default)]
struct All {
    jobs: HashMap<String, Entry>,
    off: Vec<String>,
    over: bool,
}

pub struct Pretend(Arc<Mutex<All>>);

impl Pretend {
    pub fn new() -> Pretend {
        let all = Arc::new(Mutex::new(All::default()));
        let mine = all.clone();
        std::thread::spawn(move || loop {
            let mut a = mine.lock().unwrap();
            if a.over {
                return;
            }
            a.jobs.values_mut().for_each(Entry::turn);
            drop(a);
            std::thread::sleep(Duration::from_millis(10));
        });
        Pretend(all)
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
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn turn(&mut self) {
        if let Some(c) = &mut self.child {
            if let Ok(Some(status)) = c.try_wait() {
                self.child = None;
                self.start = (!status.success()).then(|| Instant::now() + AGAIN);
            }
        }
        if self.child.is_none() && self.start.is_some_and(|t| t <= Instant::now()) {
            let started = Command::new(&self.job.program)
                .args(&self.job.args)
                .stdin(Stdio::null())
                .spawn();
            // The real one keeps a job whose program is not there, too, and tries again.
            self.start = started.is_err().then(|| Instant::now() + AGAIN);
            self.child = started.ok();
        }
    }
}

impl Jobs for Pretend {
    fn find(&self, label: &str) -> Found {
        match self.0.lock().unwrap().jobs.get(label) {
            Some(e) => Found::There(e.child.as_ref().map(|c| c.id() as i32)),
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

    fn restart(&self, label: &str) -> Result<()> {
        let mut a = self.0.lock().unwrap();
        let e = a.jobs.get_mut(label).ok_or(ErrorKind::NotFound)?;
        e.end();
        e.start = Some(Instant::now());
        e.turn();
        Ok(())
    }

    fn remove(&self, label: &str) -> Result<()> {
        self.0.lock().unwrap().jobs.remove(label);
        Ok(())
    }
}
