//! `aidecore` (cmd/aide-mobile/android): the owner role as the phone apps
//! bind it, in Rust. One core per process, as the app keeps it: [`start`]
//! opens it with its data in the app's folder (later calls answer the same
//! port and token), and the others do nothing until it has. Everything
//! else goes through LocalService on the loopback port start answers.
//!
//! The Android app reaches these through JNI ([`jvm`], with the Java
//! classes in `android/java` keeping gomobile's names), the iPhone app
//! through a C interface ([`ffi`], wrapped in Objective-C by `ios/`), so
//! either app builds the same against this core or the Go one.

use std::sync::{Arc, Mutex, OnceLock};

use aide_owner::mobile::Core;

pub mod ffi;
pub mod jvm;

/// `Info`: where the core serves LocalService: 127.0.0.1:port, to callers
/// that send "Authorization: Bearer <token>".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub port: i64,
    pub token: String,
}

/// The runtime the core runs on, for the process's life: the app's calls
/// come on its own threads and wait for what they ask.
fn rt() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("aidecore")
            .build()
            .expect("the core's runtime")
    })
}

/// `mu` and `core`.
static CORE: Mutex<Option<Arc<Core>>> = Mutex::new(None);

/// `Start` starts the owner role with its data in data_dir (once per
/// process; later calls answer the same port and token).
pub fn start(data_dir: &str) -> Result<Info, String> {
    let mut core = CORE.lock().unwrap_or_else(|e| e.into_inner());
    if core.is_none() {
        let log = aide_owner::mobile::logger(data_dir);
        let c = rt().block_on(Core::start(data_dir, log)).map_err(|e| aide_owner::go_text(&e))?;
        *core = Some(c);
    }
    let c = core.as_ref().expect("started");
    Ok(Info { port: i64::from(c.port()), token: c.token().to_string() })
}

fn started() -> Option<Arc<Core>> {
    CORE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// `Resume` keeps the relay connection up (the app came to the front).
pub fn resume() {
    if let Some(c) = started() {
        rt().block_on(c.resume());
    }
}

/// `Port` answers the loopback port serving LocalService now (it may
/// change across Pause and Resume, when the last one was taken while
/// paused), or 0 before Start.
pub fn port() -> i64 {
    started().map_or(0, |c| i64::from(c.port()))
}

/// `Pause` stops following the machines, keeping the relay connection to
/// try again first (the app went to the background).
pub fn pause() {
    if let Some(c) = started() {
        rt().block_on(c.pause());
    }
}

/// `NetworkChanged` connects again over the network now in use.
pub fn network_changed() {
    if let Some(c) = started() {
        let _rt = rt().enter();
        c.reconnect();
    }
}

/// `PathChanged` connects again when the device's addresses are not those
/// last seen.
pub fn path_changed() {
    if let Some(c) = started() {
        let _rt = rt().enter();
        c.path_changed();
    }
}

#[cfg(test)]
mod tests;
