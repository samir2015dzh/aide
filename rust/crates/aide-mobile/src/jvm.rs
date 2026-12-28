//! The Android app's way in: the native methods of the Java class
//! `io.aide.android.aidecore.Aidecore` (android/java), which keeps the
//! names gomobile gave cmd/aide-mobile/android. A failed start is thrown
//! as java.lang.Exception with Go's text, as gomobile throws it.

use std::ffi::{CStr, CString};

use jni_sys::{JNIEnv, jclass, jlong, jstring};

/// A NUL-terminated copy of s, cut at an inner NUL (JNI's "modified
/// UTF-8" differs from UTF-8 only there and above the BMP, which the
/// core's port, token and errors don't use).
pub(crate) fn c_string(s: String) -> CString {
    CString::new(s).unwrap_or_else(|e| {
        let n = e.nul_position();
        CString::new(&e.into_vec()[..n]).expect("no NUL before it")
    })
}

/// `Aidecore.start0(dataDir)`: "port token", or null with the exception
/// thrown (Aidecore.start makes the Info).
///
/// # Safety
///
/// Called by the JVM, with its env and a string or null.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_aide_android_aidecore_Aidecore_start0(
    env: *mut JNIEnv,
    _: jclass,
    data_dir: jstring,
) -> jstring {
    // SAFETY: env is the JVM's, valid for this call; the string's chars
    // are released before it returns.
    unsafe {
        let f = (**env).v1_1;
        let dir = if data_dir.is_null() {
            String::new()
        } else {
            let p = (f.GetStringUTFChars)(env, data_dir, std::ptr::null_mut());
            if p.is_null() {
                return std::ptr::null_mut(); // OutOfMemoryError is pending
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (f.ReleaseStringUTFChars)(env, data_dir, p);
            s
        };
        match crate::start(&dir) {
            Ok(info) => {
                let s = c_string(format!("{} {}", info.port, info.token));
                (f.NewStringUTF)(env, s.as_ptr())
            }
            Err(e) => {
                let class = (f.FindClass)(env, c"java/lang/Exception".as_ptr());
                if !class.is_null() {
                    let msg = c_string(e);
                    (f.ThrowNew)(env, class, msg.as_ptr());
                }
                std::ptr::null_mut()
            }
        }
    }
}

/// `Aidecore.resume()`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_aide_android_aidecore_Aidecore_resume(_: *mut JNIEnv, _: jclass) {
    crate::resume();
}

/// `Aidecore.port()`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_aide_android_aidecore_Aidecore_port(_: *mut JNIEnv, _: jclass) -> jlong {
    crate::port()
}

/// `Aidecore.pause()`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_aide_android_aidecore_Aidecore_pause(_: *mut JNIEnv, _: jclass) {
    crate::pause();
}

/// `Aidecore.networkChanged()`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_aide_android_aidecore_Aidecore_networkChanged(_: *mut JNIEnv, _: jclass) {
    crate::network_changed();
}

/// `Aidecore.pathChanged()`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_aide_android_aidecore_Aidecore_pathChanged(_: *mut JNIEnv, _: jclass) {
    crate::path_changed();
}
