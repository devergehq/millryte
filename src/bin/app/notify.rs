//! Shows news about an update as a notification of macOS. What it says is decided in `src/update/news.rs`.
//!
//! **macOS is asked for permission only when there is something to say.** Until the user has answered, and if the answer is no,
//! the menu says it instead.

use block2::{DynBlock, RcBlock};
use dispatch2::DispatchQueue;
use millryte::supervisor::Supervisor;
use millryte::update::news::News;
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread};
use objc2_foundation::{NSError, NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSetting, UNNotificationSettings, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};
use std::ptr::NonNull;
use std::sync::Arc;

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "MillryteNotifications"]
    struct Clicks;

    unsafe impl NSObjectProtocol for Clicks {}

    unsafe impl UNUserNotificationCenterDelegate for Clicks {
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn clicked(
            &self,
            _: &UNUserNotificationCenter,
            _: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            // Later, because an open menu keeps its thread until it is closed, and macOS waits for `done`.
            DispatchQueue::main().exec_async(crate::menu::open_in_front);
            done.call(());
        }

        /// Otherwise macOS shows nothing while this app is in front, for example with a window of its own.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn shows(
            &self,
            _: &UNUserNotificationCenter,
            _: &UNNotification,
            how: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            type How = UNNotificationPresentationOptions;
            how.call((How::Banner | How::List,));
        }
    }
);

/// Before the app runs its menu, or a click on a notification from before is lost. **Only in a bundle**: elsewhere macOS ends the
/// program.
pub fn listen() {
    let clicks: Retained<Clicks> = unsafe { msg_send![Clicks::alloc(), init] };
    let center = UNUserNotificationCenter::currentNotificationCenter();
    center.setDelegate(Some(ProtocolObject::from_ref(&*clicks)));
    // The center does not keep it, and it is needed until the app ends.
    std::mem::forget(clicks);
}

#[derive(Debug, PartialEq)]
enum May {
    Show,
    /// macOS has never asked the user.
    Ask,
    Not,
}

fn may(
    status: UNAuthorizationStatus,
    banner: UNNotificationSetting,
    list: UNNotificationSetting,
) -> May {
    let on = UNNotificationSetting::Enabled;
    match status {
        UNAuthorizationStatus::NotDetermined => May::Ask,
        UNAuthorizationStatus::Denied => May::Not,
        // Allowed, but nothing would be seen.
        _ if banner != on && list != on => May::Not,
        _ => May::Show,
    }
}

fn allowed(s: &UNNotificationSettings) -> May {
    may(
        s.authorizationStatus(),
        s.alertSetting(),
        s.notificationCenterSetting(),
    )
}

/// Returns at once. The menu says it unless macOS has taken it.
pub fn show(n: News, tools: Arc<Supervisor>) {
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let then = RcBlock::new(move |s: NonNull<UNNotificationSettings>| {
        // SAFETY: macOS gives it for the time of this call.
        match allowed(unsafe { s.as_ref() }) {
            May::Show => send(&n, &tools),
            May::Not => tools.in_menu(&n),
            May::Ask => {
                // The question can stay open for hours.
                tools.in_menu(&n);
                ask(tools.clone());
            }
        }
    });
    center.getNotificationSettingsWithCompletionHandler(&then);
}

/// What was not shown, if the user has allowed it since, for example in System Settings. Never asks.
pub fn again(tools: Arc<Supervisor>) {
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let then = RcBlock::new(move |s: NonNull<UNNotificationSettings>| {
        // SAFETY: as in `show`.
        if allowed(unsafe { s.as_ref() }) == May::Show {
            send_what_waits(&tools);
        }
    });
    center.getNotificationSettingsWithCompletionHandler(&then);
}

/// Once, although the answer to the question and `again` can both come here.
fn send_what_waits(tools: &Arc<Supervisor>) {
    if let Some(n) = tools.not_shown() {
        send(&n, tools);
    }
}

fn ask(tools: Arc<Supervisor>) {
    let answered = RcBlock::new(move |yes: Bool, e: *mut NSError| {
        if yes.as_bool() {
            send_what_waits(&tools);
        } else if let Some(e) = why(e) {
            millryte::tell!("millryte: macOS allows no notifications: {e}");
        }
    });
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let how = UNAuthorizationOptions::Alert;
    center.requestAuthorizationWithOptions_completionHandler(how, &answered);
}

fn send(n: &News, tools: &Arc<Supervisor>) {
    let text = NSString::from_str;
    let c = UNMutableNotificationContent::new();
    let test = if tools.status().test_copy {
        "TEST: "
    } else {
        ""
    };
    c.setTitle(&text(&format!("{test}{}", n.title)));
    c.setBody(&text(&n.text));
    let id = text(&n.id);
    let r = UNNotificationRequest::requestWithIdentifier_content_trigger(&id, &c, None);
    let (n, tools) = (n.clone(), tools.clone());
    let sent = RcBlock::new(move |e: *mut NSError| match why(e) {
        None => tools.told(&n),
        Some(e) => {
            millryte::tell!("millryte: macOS did not take a notification: {e}");
            tools.in_menu(&n);
        }
    });
    let center = UNUserNotificationCenter::currentNotificationCenter();
    center.addNotificationRequest_withCompletionHandler(&r, Some(&sent));
}

fn why(e: *mut NSError) -> Option<String> {
    // SAFETY: null, or an error that macOS gives for the time of the call.
    let e = unsafe { e.as_ref() }?;
    Some(e.localizedDescription().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_is_asked_once_and_what_nobody_would_see_goes_to_the_menu() {
        type S = UNAuthorizationStatus;
        let (on, off) = (
            UNNotificationSetting::Enabled,
            UNNotificationSetting::Disabled,
        );
        assert_eq!(may(S::NotDetermined, off, off), May::Ask);
        assert_eq!(may(S::Denied, on, on), May::Not);
        assert_eq!(may(S::Authorized, on, off), May::Show);
        assert_eq!(may(S::Authorized, off, on), May::Show);
        assert_eq!(may(S::Authorized, off, off), May::Not);
    }
}
