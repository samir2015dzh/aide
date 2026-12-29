//! `proc_other.go`, `proc_windows.go`: what differs by platform. Go's
//! `hideWindow` (a program the owner runs opens no console window on
//! Windows).

/// `createNoWindow`.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// `hideWindow`: the program opens no console window (Windows).
#[allow(dead_code)]
pub(crate) fn hide_window(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}
