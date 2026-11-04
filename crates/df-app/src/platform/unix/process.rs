//! The process's own console, on Linux and macOS: nothing to do. A program
//! started from a terminal writes to it and one started from a launcher
//! writes nowhere, with no help from the program, because there is one kind
//! of executable here and no console subsystem to opt out of.

/// Nothing: the standard streams are already whatever the parent gave.
pub fn attach_parent_console() {}

/// Call `cancel` once, from a thread of its own, when the process is sent
/// SIGINT or SIGTERM — for `delightfile op`, whose copy is cancelled through
/// its `TaskCtx` exactly as the app's cancel button does it, so a stopped copy
/// is cleaned up the same way rather than killed half written.
///
/// The handler only sets a flag (all a signal handler may safely do); a thread
/// that looks at it every 50 ms makes the call.
#[allow(unsafe_code)] // two `signal(2)` calls installing a handler that stores one atomic
pub fn on_interrupt(cancel: impl Fn() + Send + 'static) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static INTERRUPTED: AtomicBool = AtomicBool::new(false);

    extern "C" fn handler(_signal: libc::c_int) {
        INTERRUPTED.store(true, Ordering::SeqCst);
    }

    // SAFETY: `handler` is async-signal-safe (one atomic store) and lives for
    // the whole program; the calls change nothing but this process's
    // disposition of the two signals.
    unsafe {
        libc::signal(libc::SIGINT, handler as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handler as *const () as libc::sighandler_t);
    }
    std::thread::spawn(move || loop {
        if INTERRUPTED.load(Ordering::SeqCst) {
            cancel();
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    });
}
