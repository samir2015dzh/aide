use std::os::fd::AsRawFd;

use aide_e2e::*;
use mv1::DSHSessionState as State;

use super::dshnative::{append, dsh_log, events, frame};

/// While a DSH process has a session open (it holds the flock on its
/// session.lock, here the test does) the owner sees it running, or idle once
/// its turn ended; once the process lets go, ended. Looking never takes the
/// lock: DSH can take it again at once.
pub fn TestDSHNativeSessionState(t: &T) {
    let home = t.temp_dir();
    let w = OwnerMac::with(t, Setup { env: vec![format!("DSH_HOME={home}")], ..Setup::default() });
    let begun = events(0, vec![json!({"type": "turn/start", "data": {"turn": 1}})]);
    let log = dsh_log(t, &home, "open-1", "/home/alex/app", json!({}), &[begun]);
    let lock = std::path::Path::new(&log).with_file_name("session.lock");
    let lock = std::fs::File::create(lock).or_fatal(t, "the lock");
    let flock = |how| {
        // SAFETY: a plain system call on an open file.
        let r = unsafe { libc::flock(lock.as_raw_fd(), how) };
        if r != 0 {
            fatal!(t, "flock {how}: {}", std::io::Error::last_os_error());
        }
    };
    let is = |what: &str, want: State| {
        let l = w.app().list_dsh_sessions(Default::default()).or_fatal(t, "the sessions").sessions;
        if l.len() != 1 || l[0].session.state != want {
            fatal!(t, "{what}: {l:?}, want {want:?}");
        }
    };

    flock(libc::LOCK_EX | libc::LOCK_NB);
    is("its turn under way", State::DSH_SESSION_STATE_RUNNING);
    let end = json!({"type": "turn/end", "seq": 1, "time": 1, "data": {"turn": 1, "reason": {"kind": "completed"}}});
    append(t, &log, &frame(&[end]));
    is("its turn done", State::DSH_SESSION_STATE_IDLE);
    flock(libc::LOCK_UN);
    is("let go", State::DSH_SESSION_STATE_ENDED);
    flock(libc::LOCK_EX | libc::LOCK_NB); // DSH can take its lock again
}
