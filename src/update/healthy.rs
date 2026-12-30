//! Whether the new version works, after the exchange. Only counting: whoever looks passes in what it saw and the time.
//!
//! A look sees one moment, and on a busy Mac the next one can come seconds later. A program that crashed and was started again
//! in between looks well both times. So the same processes must live through all looks.

use std::time::Duration;

/// Everything must be healthy for this long without a break. Longer than the 10 seconds or so after which macOS starts a
/// crashed app again.
pub const WHOLE: Duration = Duration::from_secs(30);
/// And that within this time.
pub const LIMIT: Duration = Duration::from_secs(120);

/// Both clocks when a look began or ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Time {
    /// Stands still while the Mac sleeps.
    pub awake: Duration,
    /// Goes on.
    pub all: Duration,
}

impl Time {
    pub fn now() -> Time {
        let ns = |c| {
            let mut t = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            unsafe { libc::clock_gettime(c, &mut t) };
            Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
        };
        Time {
            awake: ns(libc::CLOCK_UPTIME_RAW),
            all: ns(libc::CLOCK_MONOTONIC_RAW),
        }
    }

    pub(crate) fn slept_since(self, t: Time) -> bool {
        let all = self.all.saturating_sub(t.all);
        let awake = self.awake.saturating_sub(t.awake);
        // The two are read one after the other.
        all.saturating_sub(awake) > Duration::from_millis(500)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    /// The app is the new version, and every tool is healthy.
    Good(Running),
    /// The new version does not do what it should.
    Bad(String),
    /// Something else is in the way, such as a taken port.
    Later(String),
}

/// The processes of a version that is healthy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub app: i32,
    pub tools: Tools,
    /// When these were read, by the clock that stands still in a sleep. Before that, the look may have waited for the app for seconds, and
    /// nobody knows whether they ran then.
    pub read: Duration,
}

impl Running {
    fn same(&self, other: &Running) -> bool {
        self.app == other.app && self.tools == other.tools
    }
}

/// The title and the process of each tool that has to be healthy.
pub type Tools = Vec<(String, i32)>;

/// Why these are not the processes from before, if they are not.
fn changed(before: &Tools, now: &Tools) -> Option<String> {
    let other = now.iter().find(|t| !before.contains(t));
    let title = other.map_or("A tool", |(title, _)| title);
    (before != now).then(|| format!("{title} ended and was started again"))
}

/// One look at an app with this process. `tools` gives the processes of the tools if all of them run, and `check` asks each tool
/// how it is. That can take long, so the processes must be the same after it.
pub fn look(
    app: i32,
    tools: impl Fn() -> Result<Tools, Seen>,
    check: impl FnOnce() -> Result<(), Seen>,
) -> Seen {
    let all = || {
        let before = tools()?;
        let read = Time::now().awake;
        check()?;
        let now = tools()?;
        match changed(&before, &now) {
            Some(why) => Err(Seen::Bad(why)),
            None => Ok(Running {
                app,
                tools: now,
                read,
            }),
        }
    };
    all().map_or_else(|other| other, Seen::Good)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    GoOn,
    Healthy,
    /// Go back, and do not offer this version again.
    Bad(String),
    /// Go back, and try again later.
    Later(String),
}

pub struct Watch {
    whole: Duration,
    limit: Duration,
    began: Time,
    good: Option<Good>,
    last: Seen,
    /// The one look after the limit has been given.
    one_more: bool,
}

/// Healthy without a break.
struct Good {
    who: Running,
    since: Duration,
    looks: u32,
}

impl Watch {
    pub fn new(now: Time, whole: Duration, limit: Duration) -> Watch {
        Watch {
            whole,
            limit,
            began: now,
            good: None,
            last: Seen::Bad("The new version did not start".into()),
            one_more: false,
        }
    }

    /// `from` and `to` are when this look began and ended. A run of good looks counts from when the first one read the processes to the
    /// end of the last. It takes two at least: a single one that takes very long says nothing about the time in between.
    pub fn saw(&mut self, seen: Seen, from: Time, to: Time) -> Verdict {
        let so_far = to.awake.saturating_sub(self.began.awake);
        match &seen {
            Seen::Good(who) => match &mut self.good {
                Some(g) if g.who.same(who) => g.looks += 1,
                before => {
                    let why = before.as_ref().and_then(|g| {
                        if g.who.app != who.app {
                            return Some("The new version ended and was started again".into());
                        }
                        changed(&g.who.tools, &who.tools)
                    });
                    if let Some(why) = why {
                        self.last = Seen::Bad(why);
                    }
                    self.good = Some(Good {
                        who: who.clone(),
                        since: who.read.max(from.awake),
                        looks: 1,
                    });
                }
            },
            // The Mac slept while somebody was waiting for an answer. That says nothing about the new version, so the next look
            // decides, also after the limit. But not for ever.
            _ if to.slept_since(from) => {
                if so_far < self.limit * 2 {
                    return Verdict::GoOn;
                }
                let why = "The Mac went to sleep again and again during the check";
                return Verdict::Later(why.into());
            }
            _ => {
                self.good = None;
                self.last = seen;
            }
        }
        let whole = |g: &&Good| to.awake.saturating_sub(g.since) >= self.whole;
        let looks = self.good.as_ref().filter(whole).map_or(0, |g| g.looks);
        if looks > 1 {
            return Verdict::Healthy;
        }
        if so_far < self.limit {
            return Verdict::GoOn;
        }
        // A single look took so long that there is no time for the second. That is the Mac's fault, so one more decides.
        if looks == 1 && !std::mem::replace(&mut self.one_more, true) {
            return Verdict::GoOn;
        }
        match &self.last {
            Seen::Later(why) => Verdict::Later(why.clone()),
            Seen::Bad(why) => Verdict::Bad(why.clone()),
            Seen::Good(_) => Verdict::Bad("The new version was not healthy for long enough".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One look a second, each taking no time. Returns the verdict and the second it came in.
    fn play(see: impl Fn(u64) -> Seen) -> (u64, Verdict) {
        let at = |s| Time {
            awake: Duration::from_secs(s),
            all: Duration::from_secs(s),
        };
        let mut w = Watch::new(at(0), WHOLE, LIMIT);
        (1..)
            .map(|s| (s, w.saw(see(s), at(s), at(s))))
            .find(|(_, v)| *v != Verdict::GoOn)
            .unwrap()
    }

    fn bad() -> Seen {
        Seen::Bad("Floor does not answer".into())
    }

    fn tools(floor: i32) -> Tools {
        vec![("Floor".into(), floor), ("Rulebook".into(), 50)]
    }

    fn with(app: i32, floor: i32) -> Seen {
        let tools = tools(floor);
        // As if they were read at once, when the look began.
        let read = Duration::ZERO;
        Seen::Good(Running { app, tools, read })
    }

    fn good(app: i32) -> Seen {
        with(app, 40)
    }

    #[test]
    fn healthy_is_thirty_seconds_without_a_break_within_two_minutes() {
        assert_eq!(play(|_| good(7)), (31, Verdict::Healthy));
        // A first start of 30 seconds.
        let slow = |s| if s < 30 { bad() } else { good(7) };
        assert_eq!(play(slow), (60, Verdict::Healthy));
        // One miss, and it begins again.
        let once = |s| if s == 25 { bad() } else { good(7) };
        assert_eq!(play(once), (56, Verdict::Healthy));
        let why = Verdict::Bad("Floor does not answer".into());
        assert_eq!(play(|_| bad()), (120, why.clone()));
        // Too late.
        let late = |s| if s < 95 { bad() } else { good(7) };
        assert_eq!(play(late), (120, why));
    }

    #[test]
    fn an_app_that_keeps_crashing_is_never_healthy() {
        // macOS starts it again each time, and each look finds a healthy one.
        let (at, v) = play(|s| good((s / 12) as i32));
        assert_eq!(at, 120);
        assert!(matches!(v, Verdict::Bad(why) if why.contains("started again")));
        // Started again once, as after a quit: that is not the new version's fault.
        let once = |s| good(if s < 20 { 1 } else { 2 });
        assert_eq!(play(once), (50, Verdict::Healthy));
    }

    #[test]
    fn a_tool_that_keeps_crashing_is_never_healthy() {
        // The app starts it again each time, and each look finds a healthy one.
        let (at, v) = play(|s| with(7, (s / 12) as i32));
        assert_eq!(at, 120);
        let why = "Floor ended and was started again";
        assert_eq!(v, Verdict::Bad(why.into()));
        // Started again once, as after a click on Restart.
        let once = |s| with(7, if s < 20 { 1 } else { 2 });
        assert_eq!(play(once), (50, Verdict::Healthy));
    }

    #[test]
    fn one_look_is_not_enough_however_long_it_takes() {
        let t = |s| Time {
            awake: Duration::from_secs(s),
            all: Duration::from_secs(s),
        };
        let mut w = Watch::new(t(0), WHOLE, LIMIT);
        assert_eq!(w.saw(good(7), t(1), t(40)), Verdict::GoOn);
        assert_eq!(w.saw(with(7, 41), t(41), t(80)), Verdict::GoOn);
        assert_eq!(w.saw(with(7, 41), t(81), t(82)), Verdict::Healthy);
    }

    /// A look waits for a busy app, and then finds a tool that was started just now. The next look comes before the tool crashes.
    #[test]
    fn the_wait_for_the_app_is_no_time_in_which_the_tools_ran() {
        let t = |ms| Time {
            awake: Duration::from_millis(ms),
            all: Duration::from_millis(ms),
        };
        let seen = |read| {
            let (app, tools) = (7, tools(40));
            let read = Duration::from_millis(read);
            Seen::Good(Running { app, tools, read })
        };
        let mut w = Watch::new(t(0), WHOLE, LIMIT);
        assert_eq!(w.saw(seen(30_000), t(0), t(30_010)), Verdict::GoOn);
        let next = w.saw(seen(31_010), t(31_010), t(31_020));
        assert_eq!(next, Verdict::GoOn, "it is known for one second only");
        // From when they were read, and not from the end of that look.
        assert_eq!(w.saw(seen(59_000), t(59_000), t(59_999)), Verdict::GoOn);
        let end = w.saw(seen(59_999), t(59_999), t(60_000));
        assert_eq!(end, Verdict::Healthy);

        // The Mac sleeps for an hour in the first good look. Only the time awake counts, also here.
        let slept = |awake| Time {
            awake: Duration::from_millis(awake),
            all: Duration::from_millis(awake + 3_600_000),
        };
        let mut w = Watch::new(t(0), WHOLE, LIMIT);
        assert_eq!(w.saw(seen(5000), t(0), slept(6000)), Verdict::GoOn);
        let before = w.saw(seen(34_998), slept(34_998), slept(34_999));
        assert_eq!(before, Verdict::GoOn);
        let end = w.saw(seen(35_000), slept(35_000), slept(35_000));
        assert_eq!(end, Verdict::Healthy);

        // The longest wait, and a look that ends after the limit: one more is enough.
        let mut w = Watch::new(t(0), WHOLE, LIMIT);
        assert_eq!(w.saw(seen(10_000), t(0), t(130_000)), Verdict::GoOn);
        let end = w.saw(seen(131_000), t(131_000), t(132_000));
        assert_eq!(end, Verdict::Healthy);
        // First seen less than 30 seconds before the limit is too late, as ever.
        let mut w = Watch::new(t(0), WHOLE, LIMIT);
        assert_eq!(w.saw(seen(95_000), t(85_000), t(96_000)), Verdict::GoOn);
        let end = w.saw(seen(119_000), t(119_000), t(120_000));
        assert!(matches!(end, Verdict::Bad(_)));

        let slow = Duration::from_millis(30);
        let before = Time::now().awake;
        let wait = || {
            std::thread::sleep(slow);
            Ok(tools(40))
        };
        let Seen::Good(who) = look(7, wait, || Ok(())) else {
            panic!("not good");
        };
        assert!(who.read >= before + slow, "read before the app answered");
        assert!(who.read + slow <= Time::now().awake, "read too late");
    }

    #[test]
    fn a_first_look_longer_than_the_limit_gets_one_more_and_no_third() {
        let t = |s| Time {
            awake: Duration::from_secs(s),
            all: Duration::from_secs(s),
        };
        let second = |seen, end| {
            let mut w = Watch::new(t(0), WHOLE, LIMIT);
            assert_eq!(w.saw(good(7), t(0), t(130)), Verdict::GoOn);
            w.saw(seen, t(131), t(end))
        };
        assert_eq!(second(good(7), 132), Verdict::Healthy);
        let why = |why: &str| Verdict::Bad(why.into());
        assert_eq!(second(bad(), 132), why("Floor does not answer"));
        // Also when that one takes as long.
        for end in [132, 300] {
            let v = second(with(7, 41), end);
            assert_eq!(v, why("Floor ended and was started again"));
        }
        // Healthy only since a short time is too late, as ever.
        let mut w = Watch::new(t(0), WHOLE, LIMIT);
        w.saw(bad(), t(0), t(100));
        let v = w.saw(good(7), t(101), t(121));
        assert_eq!(v, why("Floor does not answer"));
    }

    #[test]
    fn a_tool_that_ends_during_a_look_is_seen() {
        let run = std::cell::Cell::new(1);
        let now = || Ok(tools(run.get()));
        let Seen::Good(who) = look(7, now, || Ok(())) else {
            panic!("not good");
        };
        assert_eq!((who.app, who.tools), (7, tools(1)));
        let crash = || {
            run.set(2);
            Ok(())
        };
        let why = "Floor ended and was started again";
        assert_eq!(look(7, now, crash), Seen::Bad(why.into()));
        assert_eq!(look(7, now, || Err(bad())), bad());
        assert_eq!(look(7, || Err(bad()), || Ok(())), bad());
    }

    #[test]
    fn what_is_not_its_fault_is_tried_later() {
        let v = play(|_| Seen::Later("Port 7341 is taken".into())).1;
        assert_eq!(v, Verdict::Later("Port 7341 is taken".into()));
    }

    #[test]
    fn sleep_is_no_failed_check() {
        let t = |awake, all| Time {
            awake: Duration::from_secs(awake),
            all: Duration::from_secs(all),
        };
        let mut w = Watch::new(t(0, 0), WHOLE, LIMIT);
        assert_eq!(w.saw(good(7), t(1, 1), t(1, 1)), Verdict::GoOn);
        // The lid is closed during a look, for an hour, and the look fails.
        assert_eq!(w.saw(bad(), t(20, 20), t(21, 3620)), Verdict::GoOn);
        assert_eq!(w.saw(good(7), t(30, 3630), t(30, 3630)), Verdict::GoOn);
        let end = w.saw(good(7), t(31, 3631), t(31, 3631));
        assert_eq!(end, Verdict::Healthy, "the sleep is not counted at all");

        // The same failure without a sleep breaks it.
        let mut w = Watch::new(t(0, 0), WHOLE, LIMIT);
        w.saw(good(7), t(1, 1), t(1, 1));
        w.saw(bad(), t(20, 20), t(21, 21));
        assert_eq!(w.saw(good(7), t(31, 31), t(31, 31)), Verdict::GoOn);
    }

    #[test]
    fn a_look_that_fails_in_a_sleep_decides_nothing() {
        let t = |awake, all| Time {
            awake: Duration::from_secs(awake),
            all: Duration::from_secs(all),
        };
        let ended = || Seen::Bad("Floor ended and was started again".into());
        // The 30 seconds are over in a look that found a tool started again, and the Mac slept in it.
        for (floor, then) in [(40, Verdict::Healthy), (41, Verdict::GoOn)] {
            let mut w = Watch::new(t(0, 0), WHOLE, LIMIT);
            w.saw(good(7), t(1, 1), t(1, 1));
            w.saw(good(7), t(2, 2), t(2, 2));
            assert_eq!(w.saw(ended(), t(30, 30), t(32, 3632)), Verdict::GoOn);
            let next = w.saw(with(7, floor), t(33, 3633), t(33, 3633));
            assert_eq!(next, then, "the next look decides");
        }
        // It does not use up the one more look.
        let mut w = Watch::new(t(0, 0), WHOLE, LIMIT);
        assert_eq!(w.saw(good(7), t(0, 0), t(130, 130)), Verdict::GoOn);
        assert_eq!(w.saw(bad(), t(131, 131), t(132, 3732)), Verdict::GoOn);
        let end = w.saw(good(7), t(133, 3733), t(133, 3733));
        assert_eq!(end, Verdict::Healthy);
        // A Mac that sleeps in every look.
        let mut w = Watch::new(t(0, 0), WHOLE, LIMIT);
        let mut looks = (0..).map(|n| (n, w.saw(bad(), t(n, n * 60), t(n + 1, n * 60 + 60))));
        let (n, end) = looks.find(|(_, v)| *v != Verdict::GoOn).unwrap();
        assert_eq!(n + 1, 240);
        assert!(matches!(end, Verdict::Later(why) if why.contains("sleep")));
    }

    #[test]
    fn the_clocks_run() {
        let a = Time::now();
        std::thread::sleep(Duration::from_millis(20));
        let b = Time::now();
        assert!(b.awake > a.awake && b.all > a.all && !b.slept_since(a));
    }
}
