//! Keeping the computer from falling asleep by itself while an agent works:
//! idle sleep alone. The display still goes off, and a closed lid or the
//! person's own Sleep still sleeps. A hold ends with aided however it ends,
//! killed too.

/// What is told why a hold keeps nothing awake.
pub type Tell = Box<dyn Fn(String) + Send + Sync>;

/// Keeps the computer awake until the `Hold` is dropped.
pub fn hold(tell: Tell) -> Hold {
    sys::hold(tell)
}

pub use sys::Hold;

/// A program of the system's that holds sleep off for as long as it runs.
#[cfg(unix)]
mod sys {
    use super::Tell;
    use std::process::{Child, Command, Stdio};

    pub struct Hold {
        programs: Vec<(&'static str, Child)>,
        tell: Tell,
    }

    /// The programs, and what each is given.
    #[cfg(target_os = "macos")]
    fn programs() -> Vec<(&'static str, Vec<String>)> {
        // -i: idle sleep only; -w: no longer than this process.
        vec![("caffeinate", vec!["-i".into(), "-w".into(), std::process::id().to_string()])]
    }

    /// Each runs `cat` until its stdin, a pipe of this process's, closes.
    /// logind's idle lock is not looked at by GNOME, whose own session
    /// manager is asked too, where there is one.
    #[cfg(not(target_os = "macos"))]
    fn programs() -> Vec<(&'static str, Vec<String>)> {
        const WHY: &str = "Coding agents are working";
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect();
        vec![
            ("systemd-inhibit", args(&["--what=idle", "--mode=block", "--who=Aide", &format!("--why={WHY}"), "cat"])),
            ("gnome-session-inhibit", args(&["--inhibit", "suspend", "--app-id", "Aide", "--reason", WHY, "cat"])),
        ]
    }

    pub(super) fn hold(tell: Tell) -> Hold {
        let mut h = Hold { programs: Vec::new(), tell };
        let mut failed = Vec::new();
        for (name, args) in programs() {
            let mut cmd = Command::new(name);
            cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
            match cmd.spawn() {
                Ok(c) => h.programs.push((name, c)),
                Err(e) => failed.push(format!("{name}: {e}")),
            }
        }
        if h.programs.is_empty() {
            (h.tell)(failed.join("; "));
        }
        h
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            let (mut held, mut failed) = (false, Vec::new());
            for (name, c) in &mut self.programs {
                match c.try_wait() {
                    // By itself, before now: it could not hold (no logind, say).
                    Ok(Some(code)) => failed.push(format!("{name} ended: {code}")),
                    _ => held = true,
                }
                let _ = c.kill();
                let _ = c.wait(); // which closes its stdin first
            }
            if !held && !failed.is_empty() {
                (self.tell)(failed.join("; "));
            }
        }
    }
}

/// The state is a thread's own and ends with it, so a thread stays for it.
#[cfg(windows)]
mod sys {
    use super::Tell;
    use std::sync::mpsc;
    use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};

    /// Dropped, it ends the thread's wait.
    pub struct Hold {
        _until: mpsc::Sender<()>,
    }

    pub(super) fn hold(tell: Tell) -> Hold {
        let (until, dropped) = mpsc::channel::<()>();
        let keep = move || {
            // SAFETY: plain system calls on this thread's own state.
            if unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) } == 0 {
                tell(format!("SetThreadExecutionState: {}", std::io::Error::last_os_error()));
            }
            let _ = dropped.recv();
            // SAFETY: as above.
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        };
        // Without the thread there is no hold, as where the call fails.
        let _ = std::thread::Builder::new().name("awake".into()).spawn(keep);
        Hold { _until: until }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hold on this system is taken and let go of without waiting; where
    /// nothing here can hold (a container), that is told once.
    #[test]
    fn hold_and_let_go() {
        let (said, told) = std::sync::mpsc::channel();
        let began = std::time::Instant::now();
        drop(hold(Box::new(move |why| said.send(why).unwrap())));
        assert!(began.elapsed() < std::time::Duration::from_secs(10), "took {:?}", began.elapsed());
        assert!(told.iter().count() <= 1);
    }
}
