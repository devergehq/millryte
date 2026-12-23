//! The app as macOS's own job: `SMAppService.agent`, with the property list in the bundle.
//!
//! A plain login item would not do. It takes no settings, so it can neither name the service that sign-in needs
//! nor be started again only after a failure.

use objc2::rc::Retained;
use objc2_foundation::NSString;
use objc2_service_management::{SMAppService, SMAppServiceStatus};
use std::path::Path;
use std::time::Duration;

fn agent(identifier: &str) -> Retained<SMAppService> {
    let plist = NSString::from_str(&format!("{identifier}.plist"));
    unsafe { SMAppService::agentServiceWithPlistName(&plist) }
}

/// launchd tells a job its label. An app that was opened by hand gets another name here. The variable can be
/// passed on, so launchd must be the parent as well.
pub fn is_job(identifier: &str) -> bool {
    let from_launchd = unsafe { libc::getppid() } == 1;
    from_launchd && std::env::var("XPC_SERVICE_NAME").is_ok_and(|n| n == identifier)
}

/// Why macOS does not run the app.
pub enum Not {
    /// The user has switched it off, and System Settings is open at that place now.
    Off,
    Started(String),
}

/// Have macOS run the app, now and at every login.
pub fn hand_over(identifier: &str) -> Result<(), Not> {
    let a = agent(identifier);
    unsafe {
        if a.status() != SMAppServiceStatus::Enabled {
            // This also starts it.
            if let Err(e) = a.registerAndReturnError() {
                if a.status() != SMAppServiceStatus::RequiresApproval {
                    let why = e.localizedDescription();
                    return Err(Not::Started(format!("it did not register the app: {why}")));
                }
            }
        }
        if a.status() == SMAppServiceStatus::RequiresApproval {
            SMAppService::openSystemSettingsLoginItems();
            return Err(Not::Off);
        }
    }
    // After a Quit it is registered and not running. This changes nothing if it runs.
    let job = format!("gui/{}/{identifier}", unsafe { libc::getuid() });
    millryte::spawn::output(
        Path::new("/bin/launchctl"),
        &["kickstart", &job],
        Duration::from_secs(10),
    )
    .map(|_| ())
    .ok_or_else(|| Not::Started(format!("its service manager did not start {job}")))
}

/// Stops the app too, if it runs.
pub fn unregister(identifier: &str) -> Result<(), String> {
    let a = agent(identifier);
    unsafe {
        match a.unregisterAndReturnError() {
            Err(e) if a.status() == SMAppServiceStatus::Enabled => {
                Err(e.localizedDescription().to_string())
            }
            _ => Ok(()),
        }
    }
}
