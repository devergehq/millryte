//! The tool's half of part 7, for the stand-in. The app does not use it: the real tools have their own.

use crate::xpc::*;
use block2::RcBlock;
use std::ffi::CString;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;

/// The requirement in the agreement, for an app with this identifier.
fn requirement(app: &str) -> String {
    format!(
        "anchor apple generic and identifier \"{app}\" \
         and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
         and certificate leaf[subject.OU] = \"X5QKPRCC72\""
    )
}

/// Say hello to the app, and give it the link once macOS has checked it. Returns at once. `failed` is called at
/// most once, and not when the link was handed over.
pub fn offer(
    app: &str,
    ticket: &str,
    tool: &str,
    link: &str,
    failed: impl Fn(&str) + Send + Sync + 'static,
) {
    let c = |s: &str| CString::new(s).unwrap_or_default();
    let (service, rule) = (c(&format!("{app}.links")), c(&requirement(app)));
    let (wanted, link) = (c(ticket), c(link));
    let over = Arc::new(AtomicBool::new(false));
    let ended = over.clone();
    let fail = Arc::new(move |why: &str| {
        if !ended.swap(true, SeqCst) {
            failed(why);
        }
    });
    unsafe {
        let conn = xpc_connection_create_mach_service(service.as_ptr(), null_mut(), 0);
        let checked = xpc_connection_set_peer_code_signing_requirement(conn, rule.as_ptr()) == 0;
        let (on_error, hello) = (fail.clone(), wanted.clone());
        let heard = RcBlock::new(move |m: Obj| {
            if is(m, &_xpc_type_dictionary) {
                if text(m, c"want").is_some_and(|w| w.as_bytes() == hello.as_bytes()) {
                    let reply = xpc_dictionary_create_reply(m);
                    if !reply.is_null() && !over.swap(true, SeqCst) {
                        xpc_dictionary_set_string(reply, c"link".as_ptr(), link.as_ptr());
                        xpc_connection_send_message(conn, reply);
                    }
                    if !reply.is_null() {
                        xpc_release(reply);
                    }
                }
            } else if std::ptr::eq(m, &raw const _xpc_error_peer_code_signing_requirement) {
                on_error("what answered is not the app");
            } else {
                on_error("the app is not there");
            }
        });
        xpc_connection_set_event_handler(conn, &heard);
        xpc_connection_resume(conn);
        if checked {
            let m = message(&[(c"ticket", &wanted), (c"tool", &c(tool))]);
            xpc_connection_send_message(conn, m);
            xpc_release(m);
        } else {
            fail("macOS did not accept the check on the app");
        }
        // Closed here and nowhere else: the app can hear of the closing before it gets the reply.
        let conn = conn as usize;
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            fail("the app did not answer");
            xpc_connection_cancel(conn as Obj);
            xpc_release(conn as Obj);
        });
    }
}
