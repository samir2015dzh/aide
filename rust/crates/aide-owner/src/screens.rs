//! `screens.go`: LocalService.Watch, what the screens show, pushed
//! (docs/state-sync.md §3.4). The lists come from the same calls as
//! ListMachines and the rest, which answer from the replica (or, on a
//! machine only, from its own machine); a screen gets what changed in them
//! whenever the replica changes, and what is read in process (the status,
//! this device's own machine) is compared every `SCREEN_TICK`. Sessions
//! come as their changes.
//!
//! The local service (O1.7) is a [`Screen`]: what a round reads. A round
//! after its first message reads under `HELD` (heldOnly): what the replica
//! holds, nothing waiting on the network; a `Screen` that spawns its own
//! tasks hands that on itself.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use aide_proto::aide::local::v1::{
    Client as LocalClient, Device, GetStatusResponse, ListSessionsRequest, ListSessionsResponse,
    Machine as LocalMachineView, Project as LocalProject, ProjectRef, WatchResponse,
    WatchSessionsResponse as LocalWatch,
};
use aide_proto::aide::session::v1::{SessionView, WatchSessionsResponse as SessionWatch};
use buffa::MessageField;
use connectrpc::ErrorCode;
use tokio::sync::{mpsc, oneshot};

use crate::localmachine::BoxFuture;
use crate::owner::Owner;
use crate::replica::{HELD, KEEP_SESSIONS, WATCHER_BUFFER};
use crate::{Error, Result};

/// `screenTick`: how often what is read in process is compared, for a
/// window; `backgroundTick` for another watch (the desktop app's main
/// process, which keeps one for notifications and the notification area
/// while no window is open): changes of the relay connection, of the
/// replica and writes are sent at once either way (kicks), the ticks catch
/// what is read in process (this device's own machine) and nothing tells
/// of (docs/resident.md §4).
pub(crate) const SCREEN_TICK: Duration = Duration::from_secs(1);
pub(crate) const BACKGROUND_TICK: Duration = Duration::from_secs(5);

/// `watchBeat` (milliseconds): after this long with nothing to send, a
/// watch is sent an empty message (工单 #87), so the app can tell a quiet
/// watch from one that hangs: one that hears nothing for a few beats
/// watches again (useWorld, notify.ts). A static for tests.
pub(crate) static WATCH_BEAT_MS: AtomicU64 = AtomicU64::new(15_000);

/// What a screen's round reads: the local service's calls (O1.7).
pub trait Screen: Send + Sync {
    /// `l.o()`: the profile open now.
    fn owner(&self) -> Arc<Owner>;
    /// ListMachines, ListClients, ListProjects and ListDevices, as the
    /// local service answers them.
    fn list_machines(&self) -> BoxFuture<'_, Result<Vec<LocalMachineView>>>;
    fn list_clients(&self) -> BoxFuture<'_, Result<Vec<LocalClient>>>;
    fn list_projects(&self) -> BoxFuture<'_, Result<Vec<LocalProject>>>;
    fn list_devices(&self) -> BoxFuture<'_, Result<Vec<Device>>>;
    fn list_sessions(&self, req: ListSessionsRequest) -> BoxFuture<'_, Result<ListSessionsResponse>>;
}

/// How a round ends: the caller's error, or `errNewRound` (the profile,
/// or what it is, changed; the screen gets everything again).
enum RoundEnd {
    NewRound,
    Err(Error),
}

impl From<Error> for RoundEnd {
    fn from(e: Error) -> RoundEnd {
        RoundEnd::Err(e)
    }
}

/// `Watch`: rounds until the caller leaves (drops it) or send fails.
pub async fn watch(l: &dyn Screen, send: &mut (dyn FnMut(WatchResponse) -> Result<()> + Send)) -> Result<()> {
    loop {
        match watch_round(l, send).await {
            Err(RoundEnd::NewRound) => continue,
            Err(RoundEnd::Err(e)) => return Err(e),
            Ok(()) => return Ok(()),
        }
    }
}

/// `screenMode`: what a round of Watch shows: an owner's world, a machine
/// only, or only the status (not set up, or signed out).
pub(crate) fn screen_mode(st: &GetStatusResponse) -> &'static str {
    if st.initialized && !st.signed_out {
        "owner"
    } else if !st.initialized && st.machine_only {
        "machine"
    } else {
        "status"
    }
}

/// Waits on an optional receiver; never, without one.
async fn recv_opt<T>(rx: &mut Option<mpsc::Receiver<T>>) -> Option<T> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// The machine's watch of a computer that is only a machine, ended when
/// the round goes.
struct Abort(tokio::task::JoinHandle<()>);

impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn watch_round(
    l: &dyn Screen,
    send: &mut (dyn FnMut(WatchResponse) -> Result<()> + Send),
) -> std::result::Result<(), RoundEnd> {
    let o = l.owner();
    let mode = screen_mode(&o.status());

    // Session changes, from before the first page is read so none is
    // missed.
    let mut changes: Option<mpsc::Receiver<LocalWatch>> = None;
    let mut ended: Option<oneshot::Receiver<Result<()>>> = None;
    let mut _watcher = None;
    let mut _machine = None;
    match mode {
        "owner" => {
            let (ch, g) = o.rep_add();
            changes = Some(ch);
            _watcher = Some(g);
        }
        "machine" => {
            let Some(m) = o.only_machine().transpose()? else {
                if screen_mode(&o.status()) != "machine" {
                    return Err(RoundEnd::NewRound);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                return Err(RoundEnd::NewRound);
            };
            let (ready_tx, ready) = oneshot::channel::<()>();
            let (tx, ch) = mpsc::channel(WATCHER_BUFFER);
            let (end_tx, mut end) = oneshot::channel();
            changes = Some(ch);
            let mut ready_tx = Some(ready_tx);
            let task = tokio::spawn(async move {
                let r = m
                    .watch_sessions(Box::new(move |c: SessionWatch| {
                        if let Some(r) = ready_tx.take() {
                            // the watch is in place
                            let _ = r.send(());
                            return Ok(());
                        }
                        tx.try_send(LocalWatch {
                            sessions: c.sessions,
                            deleted_session_ids: c.deleted_session_ids,
                            ..Default::default()
                        })
                        .map_err(|_| {
                            Error::new(ErrorCode::ResourceExhausted, "fell behind on session changes; watch again")
                        })
                    }))
                    .await;
                let _ = end_tx.send(r);
            });
            _machine = Some(Abort(task));
            tokio::select! {
                _ = ready => {}
                r = &mut end => return r.unwrap_or(Ok(())).map_err(RoundEnd::Err),
            }
            ended = Some(end);
        }
        _ => {}
    }
    let (mut kick, _screen) = o.rep.screen();
    if mode == "owner" {
        o.first_screen().await?;
    }
    // What a screen is sent is what the replica holds: nothing waits on
    // the network, here or at each tick (heldOnly).
    HELD.scope(true, async {
        let mut w = Shown::default();
        let mut first = w.diff(l, &o, mode).await;
        first.reset = true;
        if mode != "status" {
            let page = l
                .list_sessions(ListSessionsRequest {
                    limit: KEEP_SESSIONS as u32,
                    view: SessionView::SESSION_VIEW_BASIC.into(),
                    ..Default::default()
                })
                .await?;
            first.sessions = page.sessions;
            first.next = page.next;
            if mode == "owner" {
                let listed: std::collections::HashSet<String> =
                    first.sessions.iter().map(|s| s.session_id.clone()).collect();
                for s in o.rep.held() {
                    // of machines that cannot be read now
                    if !listed.contains(&s.session_id) {
                        first.sessions.push(s);
                    }
                }
            }
        }
        send(first)?;
        let mut sent = Instant::now();
        let every = if crate::pending_o17::from_window() { SCREEN_TICK } else { BACKGROUND_TICK };
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        loop {
            enum Woke {
                Change(LocalWatch),
                Look,
            }
            let woke = tokio::select! {
                r = async {
                    match &mut ended {
                        Some(e) => e.await,
                        None => std::future::pending().await,
                    }
                } => return r.unwrap_or(Ok(())).map_err(RoundEnd::Err),
                m = recv_opt(&mut changes) => match m {
                    None => {
                        return Err(RoundEnd::Err(Error::new(ErrorCode::ResourceExhausted, "fell behind; watch again")));
                    }
                    Some(m) => Woke::Change(m),
                },
                _ = kick.recv() => Woke::Look,
                _ = tick.tick() => Woke::Look,
            };
            let out = match woke {
                Woke::Change(m) => {
                    let mut out = if m.machines_changed { w.diff(l, &o, mode).await } else { WatchResponse::default() };
                    (out.sessions, out.deleted_session_ids) = (m.sessions, m.deleted_session_ids);
                    out
                }
                Woke::Look => {
                    if !Arc::ptr_eq(&l.owner(), &o) || screen_mode(&o.status()) != mode {
                        return Err(RoundEnd::NewRound);
                    }
                    w.diff(l, &o, mode).await
                }
            };
            let beat = Duration::from_millis(WATCH_BEAT_MS.load(Ordering::Relaxed));
            if out != WatchResponse::default() || sent.elapsed() >= beat {
                send(out)?;
                sent = Instant::now();
            }
        }
    })
    .await
}

/// `shown`: what a screen was last sent, but its sessions.
#[derive(Default)]
struct Shown {
    status: Option<GetStatusResponse>,
    machines: Kept<LocalMachineView>,
    clients: Kept<LocalClient>,
    devices: Kept<Device>,
    projects: Kept<LocalProject>,
    work: u64,
}

impl Shown {
    /// `diff` is what changed since the screen was last sent (everything,
    /// the first time). A list that could not be read is left as it was.
    async fn diff(&mut self, l: &dyn Screen, o: &Arc<Owner>, mode: &str) -> WatchResponse {
        let mut out = WatchResponse::default();
        let st = o.status();
        if self.status.as_ref() != Some(&st) {
            out.status = MessageField::some(st.clone());
            self.status = Some(st);
        }
        if mode == "status" {
            return out;
        }
        let v = o.screen_work_version(mode);
        if v != self.work {
            (self.work, out.work_version) = (v, v);
        }
        if let Ok(mut machines) = l.list_machines().await {
            if mode == "owner" {
                o.rep.unreachable(&mut machines);
                o.liveness(&mut machines);
            }
            (out.machines, out.removed_machine_ids) = self.machines.diff(machines, |m| m.machine_id.clone());
        }
        if let Ok(clients) = l.list_clients().await {
            (out.clients, out.removed_grant_ids) = self.clients.diff(clients, |c| c.grant_id.clone());
        }
        if let Ok(projects) = l.list_projects().await {
            let (changed, removed) = self.projects.diff(projects, project_key);
            out.projects = changed;
            for k in removed {
                let (m, p) = k.split_once('/').unwrap_or((&k, "")); // a machine id has no slash
                out.removed_projects.push(ProjectRef {
                    machine_id: m.to_string(),
                    project_id: p.to_string(),
                    ..Default::default()
                });
            }
        }
        if mode == "owner"
            && let Ok(devices) = l.list_devices().await
        {
            (out.devices, out.removed_device_key_ids) = self.devices.diff(devices, |d| d.key_id.clone());
        }
        out
    }
}

fn project_key(p: &LocalProject) -> String {
    format!("{}/{}", p.machine_id, p.project_id)
}

/// `kept`: a list as last sent, by key.
pub(crate) struct Kept<T> {
    by: HashMap<String, T>,
}

impl<T> Default for Kept<T> {
    fn default() -> Kept<T> {
        Kept { by: HashMap::new() }
    }
}

impl<T: PartialEq + Clone> Kept<T> {
    /// `diff` keeps now, and returns what is new or changed in it, and the
    /// keys that are gone (in order, where Go's come as its map has them).
    pub(crate) fn diff(&mut self, now: Vec<T>, key: impl Fn(&T) -> String) -> (Vec<T>, Vec<String>) {
        let mut changed = Vec::new();
        let mut next = HashMap::with_capacity(now.len());
        for x in now {
            let id = key(&x);
            if self.by.get(&id) != Some(&x) {
                changed.push(x.clone());
            }
            next.insert(id, x);
        }
        let mut removed: Vec<String> = self.by.keys().filter(|id| !next.contains_key(*id)).cloned().collect();
        removed.sort();
        self.by = next;
        (changed, removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner::Config;
    use crate::profiles::Device as Profiles;

    struct TestScreen(Arc<Profiles>);

    impl Screen for TestScreen {
        fn owner(&self) -> Arc<Owner> {
            self.0.owner()
        }
        fn list_machines(&self) -> BoxFuture<'_, Result<Vec<LocalMachineView>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn list_clients(&self) -> BoxFuture<'_, Result<Vec<LocalClient>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn list_projects(&self) -> BoxFuture<'_, Result<Vec<LocalProject>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn list_devices(&self) -> BoxFuture<'_, Result<Vec<Device>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn list_sessions(&self, _: ListSessionsRequest) -> BoxFuture<'_, Result<ListSessionsResponse>> {
            Box::pin(async { Ok(ListSessionsResponse::default()) })
        }
    }

    /// TestWatchBeats: a quiet watch is sent an empty message every beat,
    /// after its first, which is everything.
    #[tokio::test]
    async fn watch_beats() {
        WATCH_BEAT_MS.store(50, Ordering::Relaxed);
        let dir = tempfile::tempdir().unwrap();
        let d = Profiles::open(Config::new(dir.path())).unwrap();
        let l = TestScreen(d.clone());
        let (tx, mut got) = mpsc::unbounded_channel();
        let round = crate::pending_o17::VIEWER.scope(true, async move {
            let mut send = move |m: WatchResponse| -> Result<()> {
                let _ = tx.send(m);
                Ok(())
            };
            let _ = watch_round(&l, &mut send).await;
        });
        let h = tokio::spawn(round);
        let wait = Duration::from_secs(10);
        let first = tokio::time::timeout(wait, got.recv()).await.unwrap().unwrap();
        assert!(first.reset, "first message = {first:?}, want everything (reset)");
        let beat = tokio::time::timeout(wait, got.recv()).await.expect("no beat on a quiet watch").unwrap();
        assert_eq!(beat, WatchResponse::default(), "beat, want an empty message");
        h.abort();
        WATCH_BEAT_MS.store(15_000, Ordering::Relaxed);
        d.close();
    }

    #[test]
    fn kept_diff() {
        let mut k: Kept<LocalProject> = Kept::default();
        let p = |m: &str, id: &str, name: &str| LocalProject {
            machine_id: m.into(),
            project_id: id.into(),
            name: name.into(),
            ..Default::default()
        };
        let (changed, removed) = k.diff(vec![p("m1", "a", "A"), p("m1", "b", "B")], project_key);
        assert_eq!(changed.len(), 2);
        assert!(removed.is_empty());
        let (changed, removed) = k.diff(vec![p("m1", "a", "A2")], project_key);
        assert_eq!(changed, vec![p("m1", "a", "A2")]);
        assert_eq!(removed, vec!["m1/b".to_string()]);
        let (changed, removed) = k.diff(vec![p("m1", "a", "A2")], project_key);
        assert!(changed.is_empty() && removed.is_empty());
    }

    #[test]
    fn modes() {
        let st = |initialized, signed_out, machine_only| GetStatusResponse {
            initialized,
            signed_out,
            machine_only,
            ..Default::default()
        };
        assert_eq!(screen_mode(&st(true, false, false)), "owner");
        assert_eq!(screen_mode(&st(true, true, false)), "status");
        assert_eq!(screen_mode(&st(false, false, true)), "machine");
        assert_eq!(screen_mode(&st(false, false, false)), "status");
    }
}
