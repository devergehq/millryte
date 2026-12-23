//! The few parts of macOS's XPC that the sign-in link needs.

use block2::Block;
use std::ffi::{c_char, c_int, c_void, CStr};

pub type Obj = *mut c_void;

extern "C" {
    pub static _xpc_type_dictionary: c_void;
    pub static _xpc_type_connection: c_void;
    pub static _xpc_error_connection_invalid: c_void;
    pub static _xpc_error_peer_code_signing_requirement: c_void;
    pub fn xpc_connection_create_mach_service(name: *const c_char, queue: Obj, flags: u64) -> Obj;
    pub fn xpc_connection_set_event_handler(c: Obj, handler: &Block<dyn Fn(Obj)>);
    pub fn xpc_connection_set_peer_code_signing_requirement(
        c: Obj,
        requirement: *const c_char,
    ) -> c_int;
    pub fn xpc_connection_resume(c: Obj);
    pub fn xpc_connection_cancel(c: Obj);
    pub fn xpc_connection_send_message(c: Obj, message: Obj);
    pub fn xpc_connection_send_message_with_reply(
        c: Obj,
        message: Obj,
        queue: Obj,
        handler: &Block<dyn Fn(Obj)>,
    );
    pub fn xpc_get_type(o: Obj) -> *const c_void;
    pub fn xpc_retain(o: Obj) -> Obj;
    pub fn xpc_release(o: Obj);
    pub fn xpc_dictionary_create(keys: *const c_void, values: *const c_void, n: usize) -> Obj;
    pub fn xpc_dictionary_create_reply(o: Obj) -> Obj;
    pub fn xpc_dictionary_set_string(o: Obj, key: *const c_char, value: *const c_char);
    pub fn xpc_dictionary_get_string(o: Obj, key: *const c_char) -> *const c_char;
}
pub const LISTENER: u64 = 1;

pub fn is(o: Obj, kind: &'static c_void) -> bool {
    unsafe { std::ptr::eq(xpc_get_type(o), kind) }
}

pub fn text(d: Obj, key: &CStr) -> Option<String> {
    let p = unsafe { xpc_dictionary_get_string(d, key.as_ptr()) };
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

/// A message of plain text. Release it after sending.
pub fn message(pairs: &[(&CStr, &CStr)]) -> Obj {
    unsafe {
        let d = xpc_dictionary_create(std::ptr::null(), std::ptr::null(), 0);
        for (k, v) in pairs {
            xpc_dictionary_set_string(d, k.as_ptr(), v.as_ptr());
        }
        d
    }
}
