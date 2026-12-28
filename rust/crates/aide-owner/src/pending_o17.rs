//! What the local API (localapi.go, O1.7) keeps of the windows looking:
//! whether a call comes from one, and whether one looks now. A stand-in
//! until O1.7 ports localapi.go, which keeps its version and this module
//! goes.

use std::sync::Mutex;

tokio::task_local! {
    /// `viewerKey`: the call comes from a window looking (localapi.go).
    pub(crate) static VIEWER: bool;
}

/// `fromWindow`.
pub(crate) fn from_window() -> bool {
    VIEWER.try_with(|v| *v).unwrap_or(false)
}

/// `windows`: the calls of windows in flight, and who waits for the first
/// (localapi.go; docs/resident.md §4).
static WINDOWS: Mutex<(usize, Option<tokio::sync::watch::Sender<bool>>)> = Mutex::new((0, None));

/// `windowViewing`: a window's call is in flight until the guard goes.
pub(crate) fn window_viewing() -> impl Drop {
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            WINDOWS.lock().unwrap().0 -= 1;
        }
    }
    let mut w = WINDOWS.lock().unwrap();
    w.0 += 1;
    if w.0 == 1 {
        // Closing it tells every waiter, also one that looks later.
        drop(w.1.take());
    }
    Done
}

/// `windowLooking`: whether a window looks now; if not, what ends (its
/// `changed` returns) when the first comes.
pub(crate) fn window_looking() -> (bool, Option<tokio::sync::watch::Receiver<bool>>) {
    let mut w = WINDOWS.lock().unwrap();
    if w.0 > 0 {
        return (true, None);
    }
    let rx = match &w.1 {
        Some(tx) => tx.subscribe(),
        None => {
            let (tx, rx) = tokio::sync::watch::channel(false);
            w.1 = Some(tx);
            rx
        }
    };
    (false, Some(rx))
}
