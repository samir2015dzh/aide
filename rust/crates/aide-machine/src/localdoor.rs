//! `localdoor.go`: the connections of this user's own agents on this
//! computer (aide-base's `paths::local`), each served as a tunnel the
//! relay spliced is: the same end-to-end handshake, the same grant and the
//! same checks, without the relay. An agent on the machine's own computer
//! so reaches it by the shortest way, and also while the relay cannot be
//! reached. Only this user can connect; what an agent may do is still what
//! its grant says, as the machine knows it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::Machine;
use crate::checks::wait_checked;
use crate::link::VIA_LOCAL;

/// `localDoors`: the local doors of this process by path, each until its
/// socket is removed (the door's id, and a watch that says true then).
static LOCAL_DOORS: LazyLock<Mutex<HashMap<String, DoorEntry>>> = LazyLock::new(Default::default);
type DoorEntry = (u64, watch::Receiver<bool>);
static NEXT_DOOR: AtomicU64 = AtomicU64::new(1);

/// What a local door takes connections from (Go's net.Listener).
pub(crate) trait Door: Send + Sync {
    type Conn: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    fn accept(&self) -> impl std::future::Future<Output = std::io::Result<Self::Conn>> + Send;
}

impl Door for aide_local::Listener {
    type Conn = aide_local::Conn;
    async fn accept(&self) -> std::io::Result<aide_local::Conn> {
        aide_local::Listener::accept(self).await
    }
}

impl Machine {
    /// `serveLocal`: takes this user's agents' connections until ctx is
    /// cancelled.
    pub(crate) async fn serve_local(self: Arc<Self>, ctx: CancellationToken) {
        let path = aide_base::paths::local(&self.machine_id);
        #[cfg(test)]
        let path = tests::DIR.with_borrow(|d| if d.is_empty() { path } else { format!("{d}/door.sock") });
        if path.is_empty() {
            return;
        }
        // The door before at path, in this process (the owner's machine
        // stopped and started), removes its socket as it closes, after
        // run returned: this one opens once that is done, or its socket
        // would go (工单 #239 I-L11).
        let me = NEXT_DOOR.fetch_add(1, Ordering::Relaxed);
        let (closed, rx) = watch::channel(false);
        loop {
            let before = {
                let mut doors = LOCAL_DOORS.lock().unwrap();
                match doors.get(&path) {
                    Some((_, b)) => Some(b.clone()),
                    None => {
                        doors.insert(path.clone(), (me, rx.clone()));
                        None
                    }
                }
            };
            let Some(before) = before else { break };
            tokio::select! {
                _ = wait_checked(before) => {}
                _ = ctx.cancelled() => return,
            }
        }
        let release = || {
            let mut doors = LOCAL_DOORS.lock().unwrap();
            if doors.get(&path).is_some_and(|(id, _)| *id == me) {
                doors.remove(&path);
            }
            let _ = closed.send(true);
        };
        let ln = match aide_local::listen(&path) {
            Ok(ln) => ln,
            Err(e) => {
                release();
                self.warn("local endpoint", &[("err", e.to_string())]);
                return;
            }
        };
        self.accept_local(ctx, &ln).await;
        drop(ln); // its socket goes with it
        let _ = std::fs::remove_file(&path);
        release();
    }

    /// `acceptLocal`: serves what connects to ln until ctx is cancelled.
    /// An error taking a connection (file descriptors run out) is logged
    /// and waited out, more each time it comes again: the door stays open
    /// (工单 #297 #21).
    pub(crate) async fn accept_local<D: Door>(self: &Arc<Self>, ctx: CancellationToken, ln: &D) {
        let mut wait = Duration::ZERO;
        loop {
            let r = tokio::select! {
                _ = ctx.cancelled() => return,
                r = ln.accept() => r,
            };
            match r {
                Ok(conn) => {
                    wait = Duration::ZERO;
                    tokio::spawn(self.clone().serve_tunnel(ctx.clone(), conn, VIA_LOCAL.into()));
                }
                Err(e) => {
                    wait = (wait * 2).clamp(Duration::from_millis(5), Duration::from_secs(1));
                    self.warn(
                        "local endpoint: taking a connection",
                        &[("err", e.to_string()), ("again_in", format!("{wait:?}"))],
                    );
                    tokio::select! {
                        _ = ctx.cancelled() => return,
                        _ = tokio::time::sleep(wait) => {}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use super::*;
    use crate::machine::test_machine;

    thread_local! {
        /// Where a test's local doors are, on its thread alone.
        pub(super) static DIR: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    }

    /// The local door opened again in this process (the owner's machine
    /// stopped and started) while the one before is still closing keeps its
    /// socket: the one before no longer removes it as it closes (工单 #239
    /// I-L11). TestIL11LocalDoorReopened.
    #[cfg(unix)]
    #[tokio::test]
    async fn local_door_reopened() {
        use std::os::unix::fs::FileTypeExt as _;
        let dir = tempfile::tempdir().unwrap();
        DIR.set(dir.path().to_string_lossy().into_owned());
        let path = dir.path().join("door.sock");
        let (_dir, n) = test_machine();
        let listening = async || {
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while !std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_socket()) {
                assert!(std::time::Instant::now() < deadline, "no socket");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let (first, second) = (CancellationToken::new(), CancellationToken::new());
        let one = tokio::spawn(n.clone().serve_local(first.clone()));
        listening().await;
        let two = tokio::spawn(n.clone().serve_local(second.clone()));
        tokio::time::sleep(Duration::from_millis(50)).await;
        first.cancel();
        one.await.unwrap();
        listening().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        listening().await; // still there
        assert!(!two.is_finished(), "the door opened again closed");
        second.cancel();
        two.await.unwrap();
        assert!(!path.exists(), "a closed door leaves its socket");
    }

    /// A door that fails to take a connection a few times, then waits.
    struct Flaky {
        fails: u32,
        calls: Arc<AtomicU32>,
    }

    impl Door for Flaky {
        type Conn = tokio::io::DuplexStream;
        async fn accept(&self) -> std::io::Result<tokio::io::DuplexStream> {
            if self.calls.fetch_add(1, Ordering::SeqCst) < self.fails {
                return Err(std::io::Error::other("accept: too many open files"));
            }
            std::future::pending().await
        }
    }

    // TestLocalDoorOutlivesAcceptErrors (工单 #297 #21): the local door
    // takes connections again after an error taking one, and ends once it
    // is closed.
    #[tokio::test]
    async fn local_door_outlives_accept_errors() {
        let (_dir, n) = test_machine();
        let calls = Arc::new(AtomicU32::new(0));
        let ln = Flaky { fails: 3, calls: calls.clone() };
        let ctx = CancellationToken::new();
        let door = {
            let (n, ctx) = (n.clone(), ctx.clone());
            tokio::spawn(async move { n.accept_local(ctx, &ln).await })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while calls.load(Ordering::SeqCst) <= 3 {
            assert!(!door.is_finished(), "the door closed after {} errors", calls.load(Ordering::SeqCst));
            assert!(std::time::Instant::now() < deadline, "{} tries", calls.load(Ordering::SeqCst));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        ctx.cancel();
        tokio::time::timeout(Duration::from_secs(5), door).await.expect("the door did not end").unwrap();
    }
}
