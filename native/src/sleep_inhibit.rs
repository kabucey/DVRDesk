//! Keeps the OS from idling the display or suspending while a video plays.
//!
//! mpv's own `stop-screensaver` does nothing here: it's implemented by mpv's
//! window, and with `vo=libmpv` the window is ours.
//!
//! - Linux: a `systemd-inhibit --what=idle:sleep` child holds a logind
//!   inhibitor lock, which logind (suspend) and idle daemons such as
//!   hypridle honor. The child runs `cat` on a pipe from us, so if the app
//!   dies without releasing it, the pipe closes, `cat` exits and the lock
//!   goes with it — no orphan keeps the machine awake.
//! - Windows: `SetThreadExecutionState` with display + system required.
//!   The state belongs to the calling thread, so this must stay on the UI
//!   thread (it is: `App::update` drives it).

#[derive(Default)]
pub struct SleepInhibitor {
    held: bool,
    #[cfg(target_os = "linux")]
    child: Option<std::process::Child>,
}

impl SleepInhibitor {
    /// Takes or releases the inhibitor. Cheap to call every frame: it only
    /// acts on a change.
    pub fn set(&mut self, want: bool) {
        if want == self.held {
            return;
        }
        if want {
            self.acquire();
        } else {
            self.release();
        }
        self.held = want;
    }

    #[cfg(target_os = "linux")]
    fn acquire(&mut self) {
        use std::process::{Command, Stdio};
        let spawned = Command::new("systemd-inhibit")
            .args([
                "--what=idle:sleep",
                "--who=DVRDesk",
                "--why=Playing video",
                "--mode=block",
                "cat",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(child) => self.child = Some(child),
            // Still marked held, so it isn't retried every frame.
            Err(e) => crate::logline!("sleep inhibit: systemd-inhibit unavailable: {e}"),
        }
    }

    #[cfg(target_os = "linux")]
    fn release(&mut self) {
        if let Some(mut child) = self.child.take() {
            // Closing stdin ends `cat`, which ends the lock; kill in case.
            drop(child.stdin.take());
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn acquire(&mut self) {
        #[cfg(windows)]
        win::set(win::ES_CONTINUOUS | win::ES_SYSTEM_REQUIRED | win::ES_DISPLAY_REQUIRED);
    }

    #[cfg(not(target_os = "linux"))]
    fn release(&mut self) {
        #[cfg(windows)]
        win::set(win::ES_CONTINUOUS);
    }
}

impl Drop for SleepInhibitor {
    fn drop(&mut self) {
        self.set(false);
    }
}

#[cfg(windows)]
mod win {
    pub const ES_CONTINUOUS: u32 = 0x8000_0000;
    pub const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
    pub const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }

    pub fn set(flags: u32) {
        unsafe {
            SetThreadExecutionState(flags);
        }
    }
}
