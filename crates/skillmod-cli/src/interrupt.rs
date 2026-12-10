//! Ctrl-C → cancellation.
//!
//! The first interrupt cancels the running operation's token, so it stops
//! at its next checkpoint (killing any `git` child) and the command exits
//! cleanly. A second interrupt exits immediately.

use std::sync::OnceLock;

use skillmod_core::CancelToken;

static TOKEN: OnceLock<CancelToken> = OnceLock::new();

/// Routes Ctrl-C to `token` (once per process; later calls are no-ops,
/// since a CLI invocation runs one operation).
pub fn install(token: CancelToken) {
    if TOKEN.set(token).is_ok() {
        platform::install();
    }
}

#[cfg(unix)]
mod platform {
    use super::TOKEN;

    extern "C" fn on_interrupt(_signal: libc::c_int) {
        // Only async-signal-safe work here: atomic loads/stores and _exit.
        match TOKEN.get() {
            Some(token) if !token.is_cancelled() => token.cancel(),
            _ => unsafe { libc::_exit(130) },
        }
    }

    pub fn install() {
        let handler = on_interrupt as extern "C" fn(libc::c_int);
        // SAFETY: installs a handler that only touches atomics or exits.
        unsafe {
            libc::signal(libc::SIGINT, handler as libc::sighandler_t);
        }
    }
}

/// Windows: a console control handler. Windows runs it on a thread of its
/// own, so it may do anything, but cancelling is all it needs. Git
/// children are started with `CREATE_NO_WINDOW` (a console of their own),
/// so they do not see the event; cancellation kills them instead.
#[cfg(windows)]
mod platform {
    use super::TOKEN;

    const CTRL_C_EVENT: u32 = 0;
    const CTRL_BREAK_EVENT: u32 = 1;

    // kernel32 is always linked by std on Windows.
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }

    /// Returns TRUE (handled) for the first Ctrl-C or Ctrl-Break. A second
    /// one, and close/logoff/shutdown events, fall through to the default
    /// handler, which ends the process.
    unsafe extern "system" fn on_control(event: u32) -> i32 {
        if event != CTRL_C_EVENT && event != CTRL_BREAK_EVENT {
            return 0;
        }
        match TOKEN.get() {
            Some(token) if !token.is_cancelled() => {
                token.cancel();
                1
            }
            _ => 0,
        }
    }

    pub fn install() {
        // SAFETY: registers a handler with the documented signature; it
        // only touches the cancellation token's atomics.
        unsafe {
            SetConsoleCtrlHandler(Some(on_control), 1);
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    /// Elsewhere the default handler terminates the process.
    pub fn install() {}
}
