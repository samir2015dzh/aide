//! A program's own standard streams.

/// Keeps this process's standard streams out of the programs it starts, but
/// for one given them (`Stdio::inherit`, which hands a copy). On Windows a
/// child gets every inheritable handle, whatever its own streams are: one
/// that lives on, as `aide link` does, would hold the pipe this program
/// writes to, and whoever reads it to its end would wait for the child too.
/// Go names the handles a child gets; std has no stable way to. First thing
/// in `main`.
pub fn own() {
    #[cfg(windows)]
    // SAFETY: the handles are this process's own; one that is none is refused.
    unsafe {
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        use windows_sys::Win32::System::Console::{
            GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0);
        }
    }
}
