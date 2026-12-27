//! Whether the new version works, after the exchange. Only counting: whoever looks passes in what it saw and the time.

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
    /// The app is the new version, with this process, and every tool is healthy.
    Good(i32),
    /// The new version does not do what it should.
    Bad(String),
    /// Something else is in the way, such as a taken port.
    Later(String),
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
    /// The process that has been healthy without a break, and since when.
    good: Option<(i32, Duration)>,
    last: Seen,
}

impl Watch {
    pub fn new(now: Time, whole: Duration, limit: Duration) -> Watch {
        Watch {
            whole,
            limit,
            began: now,
            good: None,
            last: Seen::Bad("The new version did not start".into()),
        }
    }

    /// `from` and `to` are when this look began and ended. A run of good looks counts from the beginning of the first to the
    /// end of the last.
    pub fn saw(&mut self, seen: Seen, from: Time, to: Time) -> Verdict {
        match &seen {
            Seen::Good(pid) => match self.good {
                Some((p, _)) if p == *pid => {}
                before => {
                    if before.is_some() {
                        self.last = Seen::Bad("The new version ended and was started again".into());
                    }
                    self.good = Some((*pid, from.awake));
                }
            },
            // The Mac slept while somebody was waiting for an answer. That says nothing about the new version.
            _ if to.slept_since(from) => {}
            _ => {
                self.good = None;
                self.last = seen;
            }
        }
        let good_for = |(_, since): (i32, Duration)| to.awake.saturating_sub(since);
        if self.good.is_some_and(|g| good_for(g) >= self.whole) {
            return Verdict::Healthy;
        }
        if to.awake.saturating_sub(self.began.awake) < self.limit {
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

    #[test]
    fn healthy_is_thirty_seconds_without_a_break_within_two_minutes() {
        assert_eq!(play(|_| Seen::Good(7)), (31, Verdict::Healthy));
        // A first start of 30 seconds.
        let slow = |s| if s < 30 { bad() } else { Seen::Good(7) };
        assert_eq!(play(slow), (60, Verdict::Healthy));
        // One miss, and it begins again.
        let once = |s| if s == 25 { bad() } else { Seen::Good(7) };
        assert_eq!(play(once), (56, Verdict::Healthy));
        let why = Verdict::Bad("Floor does not answer".into());
        assert_eq!(play(|_| bad()), (120, why.clone()));
        // Too late.
        let late = |s| if s < 95 { bad() } else { Seen::Good(7) };
        assert_eq!(play(late), (120, why));
    }

    #[test]
    fn an_app_that_keeps_crashing_is_never_healthy() {
        // macOS starts it again each time, and each look finds a healthy one.
        let (at, v) = play(|s| Seen::Good((s / 12) as i32));
        assert_eq!(at, 120);
        assert!(matches!(v, Verdict::Bad(why) if why.contains("started again")));
        // Started again once, as after a quit: that is not the new version's fault.
        let once = |s| Seen::Good(if s < 20 { 1 } else { 2 });
        assert_eq!(play(once), (50, Verdict::Healthy));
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
        assert_eq!(w.saw(Seen::Good(7), t(1, 1), t(1, 1)), Verdict::GoOn);
        // The lid is closed during a look, for an hour, and the look fails.
        assert_eq!(w.saw(bad(), t(20, 20), t(21, 3620)), Verdict::GoOn);
        assert_eq!(
            w.saw(Seen::Good(7), t(30, 3630), t(30, 3630)),
            Verdict::GoOn
        );
        let end = w.saw(Seen::Good(7), t(31, 3631), t(31, 3631));
        assert_eq!(end, Verdict::Healthy, "the sleep is not counted at all");

        // The same failure without a sleep breaks it.
        let mut w = Watch::new(t(0, 0), WHOLE, LIMIT);
        w.saw(Seen::Good(7), t(1, 1), t(1, 1));
        w.saw(bad(), t(20, 20), t(21, 21));
        assert_eq!(w.saw(Seen::Good(7), t(31, 31), t(31, 31)), Verdict::GoOn);
    }

    #[test]
    fn the_clocks_run() {
        let a = Time::now();
        std::thread::sleep(Duration::from_millis(20));
        let b = Time::now();
        assert!(b.awake > a.awake && b.all > a.all && !b.slept_since(a));
    }
}
