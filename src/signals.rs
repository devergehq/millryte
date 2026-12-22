//! SIGTERM and Ctrl-C, taken by one waiting thread.

/// Call first in `main`: threads started later copy the block, so the signal can only reach the waiting thread.
pub fn block() {
    unsafe {
        let set = stop_signals();
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

/// Run `then` once, when the program is asked to stop. A second signal changes nothing.
pub fn on_stop(then: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || unsafe {
        let set = stop_signals();
        let mut got = 0;
        while libc::sigwait(&set, &mut got) != 0 {}
        then();
    });
}

unsafe fn stop_signals() -> libc::sigset_t {
    let mut set: libc::sigset_t = std::mem::zeroed();
    libc::sigemptyset(&mut set);
    libc::sigaddset(&mut set, libc::SIGTERM);
    libc::sigaddset(&mut set, libc::SIGINT);
    set
}
