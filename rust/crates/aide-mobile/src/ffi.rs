//! The iPhone app's way in: a C interface (include/aidecore.h), which
//! ios/Aidecore.m wraps in the Objective-C names gomobile gave
//! cmd/aide-mobile/android (AidecoreStart, AidecoreInfo, ...).

use std::ffi::{CStr, CString, c_char};

/// Leaves s with the caller, as a C string (one inner NUL ends it).
pub(crate) fn give(s: String) -> *mut c_char {
    crate::jvm::c_string(s).into_raw()
}

/// `aidecore_start`: Start. On success *port and *token (free it with
/// aidecore_free) and true; else *err (free it too) and false.
///
/// # Safety
///
/// data_dir is null or a NUL-terminated string; port, token and err are
/// null or point where this may write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aidecore_start(
    data_dir: *const c_char,
    port: *mut i64,
    token: *mut *mut c_char,
    err: *mut *mut c_char,
) -> bool {
    let dir = if data_dir.is_null() {
        String::new()
    } else {
        // SAFETY: the caller passes a NUL-terminated string.
        unsafe { CStr::from_ptr(data_dir) }.to_string_lossy().into_owned()
    };
    match crate::start(&dir) {
        Ok(info) => {
            // SAFETY: the caller passes null or somewhere to write.
            unsafe {
                if !port.is_null() {
                    *port = info.port;
                }
                if !token.is_null() {
                    *token = give(info.token);
                }
            }
            true
        }
        Err(e) => {
            if !err.is_null() {
                // SAFETY: as above.
                unsafe { *err = give(e) };
            }
            false
        }
    }
}

/// `aidecore_resume`: Resume.
#[unsafe(no_mangle)]
pub extern "C" fn aidecore_resume() {
    crate::resume();
}

/// `aidecore_port`: Port.
#[unsafe(no_mangle)]
pub extern "C" fn aidecore_port() -> i64 {
    crate::port()
}

/// `aidecore_pause`: Pause.
#[unsafe(no_mangle)]
pub extern "C" fn aidecore_pause() {
    crate::pause();
}

/// `aidecore_network_changed`: NetworkChanged.
#[unsafe(no_mangle)]
pub extern "C" fn aidecore_network_changed() {
    crate::network_changed();
}

/// `aidecore_path_changed`: PathChanged.
#[unsafe(no_mangle)]
pub extern "C" fn aidecore_path_changed() {
    crate::path_changed();
}

/// `aidecore_free`: frees a string aidecore_start gave.
///
/// # Safety
///
/// s is null or a string aidecore_start gave, not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aidecore_free(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: it came from CString::into_raw (give).
        drop(unsafe { CString::from_raw(s) });
    }
}
