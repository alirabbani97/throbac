//! Keeps the PC from going to sleep by itself while throbac runs (Settings → "Keep the PC
//! awake"), and on Windows wakes it for a planned auto-continue.
//!
//! Only automatic (idle) sleep is held off: the screen still blanks and locks on its timer, the
//! user can lock it, and sleeping it by hand still works.
//! - Linux, GNOME: a session inhibitor for "suspend" (`gnome-session-inhibit --inhibit-only`),
//!   which GNOME's power daemon honours for its idle sleep (the "idle" flag would also stop the
//!   screen blanking and locking). Other desktops: logind's idle inhibitor (`systemd-inhibit
//!   --what=idle`). The helper is killed with throbac (PR_SET_PDEATHSIG), so a crash never leaves
//!   it holding the PC awake.
//! - Windows: `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)` on a thread of its own,
//!   for as long as the guard lives (the display may still turn off).

/// Held while the PC must not sleep by itself; dropping it lets it sleep again.
pub struct Awake {
    _hold: imp::Hold,
}

/// Starts holding the PC awake. None when this system offers no way (nothing found to ask).
/// On Linux, call it from a thread that lives as long as the guard (the main one): the helper
/// gets its parent-death signal when the thread that started it ends.
pub fn hold() -> Option<Awake> {
    imp::Hold::start().map(|h| Awake { _hold: h })
}

/// Windows: wakes the PC from sleep at `at` (Unix seconds), replacing the time set before; None
/// cancels it. Works when the power plan's "Allow wake timers" is on. Elsewhere it does nothing
/// (a wake alarm needs root on Linux).
pub fn wake_at(at: Option<i64>) {
    imp::wake_at(at);
}

/// Whether `wake_at` can wake this PC (Windows only).
pub const CAN_WAKE: bool = cfg!(windows);

#[cfg(unix)]
mod imp {
    use std::process::{Child, Command, Stdio};

    const REASON: &str = "throbac: Claude tabs may continue after a usage limit resets";

    pub struct Hold(Child);

    impl Hold {
        pub fn start() -> Option<Hold> {
            let gnome = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|p| p.eq_ignore_ascii_case("gnome")));
            let mut cmd = if gnome {
                let mut c = Command::new("gnome-session-inhibit");
                c.args(["--app-id", "throbac", "--reason", REASON, "--inhibit", "suspend", "--inhibit-only"]);
                c
            } else {
                let mut c = Command::new("systemd-inhibit");
                c.args(["--what=idle", "--mode=block", "--who=throbac", &format!("--why={REASON}"), "sleep", "infinity"]);
                c
            };
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            die_with_parent(&mut cmd);
            cmd.spawn().ok().map(Hold)
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(target_os = "linux")]
    fn die_with_parent(cmd: &mut Command) {
        use std::os::unix::process::CommandExt;
        unsafe extern "C" {
            fn prctl(option: i32, ...) -> i32;
        }
        const PR_SET_PDEATHSIG: i32 = 1;
        const SIGTERM: std::ffi::c_ulong = 15;
        // SAFETY: prctl is async-signal-safe, as pre_exec requires; it only sets this child's
        // parent-death signal.
        unsafe {
            cmd.pre_exec(|| {
                prctl(PR_SET_PDEATHSIG, SIGTERM);
                Ok(())
            });
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn die_with_parent(_: &mut Command) {}

    pub fn wake_at(_: Option<i64>) {}
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::sync::mpsc::{Sender, channel};
    use std::sync::{Mutex, OnceLock};

    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
    /// Seconds from 1601-01-01 (FILETIME's start) to 1970-01-01.
    const EPOCH_1601: i64 = 11_644_473_600;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
        fn CreateWaitableTimerW(attrs: *const c_void, manual_reset: i32, name: *const u16) -> *mut c_void;
        fn SetWaitableTimer(
            timer: *mut c_void,
            due: *const i64,
            period: i32,
            routine: *const c_void,
            arg: *const c_void,
            resume: i32,
        ) -> i32;
        fn CancelWaitableTimer(timer: *mut c_void) -> i32;
    }

    /// The thread holding the state; it lets go when the sender drops.
    pub struct Hold(Option<Sender<()>>);

    impl Hold {
        pub fn start() -> Option<Hold> {
            let (tx, rx) = channel::<()>();
            std::thread::Builder::new()
                .name("throbac-awake".into())
                .spawn(move || {
                    // SAFETY: plain flag calls on this thread.
                    unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
                    let _ = rx.recv();
                    // SAFETY: as above; clears the flags this thread set.
                    unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
                })
                .ok()?;
            Some(Hold(Some(tx)))
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            self.0.take();
        }
    }

    /// One waitable timer for the app, kept by a thread that takes new times from the channel.
    fn timer() -> &'static Mutex<Option<Sender<Option<i64>>>> {
        static T: OnceLock<Mutex<Option<Sender<Option<i64>>>>> = OnceLock::new();
        T.get_or_init(|| {
            let (tx, rx) = channel::<Option<i64>>();
            let started = std::thread::Builder::new().name("throbac-wake".into()).spawn(move || {
                // SAFETY: the handle is checked and only used on this thread; it stays open for
                // the app's life (a closed timer can't wake the PC).
                let h = unsafe { CreateWaitableTimerW(std::ptr::null(), 1, std::ptr::null()) };
                if h.is_null() {
                    return;
                }
                while let Ok(at) = rx.recv() {
                    match at {
                        Some(at) => {
                            // Absolute times are positive, in 100 ns since 1601 (UTC).
                            let due = (at + EPOCH_1601) * 10_000_000;
                            // SAFETY: `h` is the live timer above; `due` outlives the call. A
                            // failure only means the PC won't wake for this reset.
                            unsafe { SetWaitableTimer(h, &due, 0, std::ptr::null(), std::ptr::null(), 1) };
                        }
                        // SAFETY: `h` is the live timer above.
                        None => unsafe {
                            CancelWaitableTimer(h);
                        },
                    }
                }
            });
            Mutex::new(started.ok().map(|_| tx))
        })
    }

    pub fn wake_at(at: Option<i64>) {
        if let Ok(t) = timer().lock()
            && let Some(tx) = t.as_ref()
        {
            let _ = tx.send(at);
        }
    }
}
