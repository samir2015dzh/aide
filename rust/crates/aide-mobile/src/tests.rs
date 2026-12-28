//! aidecore_test.go, and the C interface the iPhone's wrapper calls.

use std::ffi::{CStr, CString, c_char};
use std::io::{Read, Write};

/// GetStatus over LocalService on 127.0.0.1:port with the token, as the
/// app asks it: the HTTP status and the JSON answered.
fn get_status(port: i64, token: &str) -> (u16, String) {
    let mut c = std::net::TcpStream::connect(("127.0.0.1", port as u16)).unwrap();
    write!(
        c,
        "POST /aide.local.v1.LocalService/GetStatus HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    )
    .unwrap();
    let mut b = String::new();
    c.read_to_string(&mut b).unwrap();
    let status = b.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let body = b.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    (status, body)
}

/// TestStartServesLocalService, and the same core through the C interface.
#[test]
fn start_serves_local_service() {
    assert_eq!(crate::port(), 0, "a port before start");
    crate::pause(); // nothing to do yet
    crate::resume();
    crate::network_changed();
    crate::path_changed();

    let dir = tempfile::tempdir().unwrap();
    let info = crate::start(dir.path().to_str().unwrap()).unwrap();
    let other = tempfile::tempdir().unwrap();
    let again = crate::start(other.path().to_str().unwrap()).unwrap();
    assert_eq!(again, info, "a second start started another core");
    assert!(dir.path().join("logs").join("core.log").exists(), "no core.log");

    let (status, body) = get_status(info.port, &info.token);
    assert_eq!(status, 200, "{body}");
    assert!(!body.contains("\"initialized\":true"), "status: {body}");
    let (status, _) = get_status(info.port, "wrong");
    assert_eq!(status, 401);

    crate::pause();
    crate::resume();
    crate::network_changed();
    crate::path_changed();
    assert!(crate::port() > 0);
    let (status, _) = get_status(crate::port(), &info.token);
    assert_eq!(status, 200);

    // The C interface answers the same core.
    let mut port = 0i64;
    let mut token: *mut c_char = std::ptr::null_mut();
    let mut err: *mut c_char = std::ptr::null_mut();
    let d = CString::new("ignored").unwrap();
    // SAFETY: a NUL-terminated string and places to write.
    let ok = unsafe { crate::ffi::aidecore_start(d.as_ptr(), &mut port, &mut token, &mut err) };
    assert!(ok && err.is_null());
    // SAFETY: aidecore_start gave it.
    let t = unsafe { CStr::from_ptr(token) }.to_str().unwrap().to_string();
    unsafe { crate::ffi::aidecore_free(token) };
    assert_eq!((port, t), (crate::port(), info.token.clone()));
    assert_eq!(crate::ffi::aidecore_port(), port);
    crate::ffi::aidecore_network_changed();
    crate::ffi::aidecore_path_changed();
    crate::ffi::aidecore_pause();
    crate::ffi::aidecore_resume();
    crate::pause();
}

/// A string with a NUL in it reaches C up to the NUL.
#[test]
fn give_ends_at_a_nul() {
    let p = crate::ffi::give("token\0rest".into());
    // SAFETY: give made it.
    assert_eq!(unsafe { CStr::from_ptr(p) }.to_str().unwrap(), "token");
    unsafe { crate::ffi::aidecore_free(p) };
}
