//! Whether there is enough power for an update. A Mac that switches off in the middle goes on afterwards, but its user would
//! be without tools until then.

use crate::spawn::{self, Exit};
use std::path::Path;
use std::time::Duration;

/// No update starts on battery power below this.
pub const ENOUGH: u8 = 20;

/// Why there is not enough. If macOS does not say, there is.
pub fn too_little() -> Option<String> {
    let left = on_battery(&asked()?)?;
    (left < ENOUGH).then(|| {
        format!("The battery is at {left}%. Connect the Mac to power, or charge it to {ENOUGH}%, and try again.")
    })
}

fn asked() -> Option<String> {
    let run = |p: &Path| match spawn::run(p, &["-g", "batt"], Duration::from_secs(5), || {}) {
        Some((Exit::Code(0), text)) => Some(text),
        _ => None,
    };
    #[cfg(debug_assertions)]
    if let Some(played) = std::env::var_os("MILLRYTE_TEST_PMSET") {
        return run(Path::new(&played));
    }
    run(Path::new("/usr/bin/pmset"))
}

/// What is left in per cent, if the Mac runs on its own battery. Another one, such as a mouse's, is never named "Internal".
fn on_battery(text: &str) -> Option<u8> {
    if !text.lines().next()?.contains("'Battery Power'") {
        return None;
    }
    let line = text.lines().find(|l| l.contains("InternalBattery"))?;
    let before = line.split_once('%')?.0;
    before
        .rsplit(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::on_battery;

    #[test]
    fn only_the_macs_own_battery_counts_and_only_when_it_is_in_use() {
        let own =
            " -InternalBattery-0 (id=4653155)\t19%; discharging; 1:02 remaining present: true\n";
        let other = " -UPS (id=7)\t3%; discharging present: true\n";
        let from = |s: &str| format!("Now drawing from '{s}'\n");
        assert_eq!(on_battery(&(from("Battery Power") + own)), Some(19));
        assert_eq!(on_battery(&(from("Battery Power") + other + own)), Some(19));
        assert_eq!(on_battery(&(from("AC Power") + own)), None);
        assert_eq!(on_battery(&from("Battery Power")), None);
        assert_eq!(
            on_battery(&(from("Battery Power") + "-InternalBattery-0 (no estimate)")),
            None
        );
        assert_eq!(on_battery(""), None);
    }
}
