use super::*;

use aide_identity::pb::__buffa::oneof::admin_command::Command;
use aide_identity::pb::SetKeepAwake;
use aide_proto::aide::session::v1::SessionStatus;
use std::sync::atomic::AtomicI32;

use crate::sessions::Principal;

/// What the loop sees, and how many holds it has and has taken.
#[derive(Default)]
struct World {
    off: AtomicBool,
    runs: AtomicBool,
    changed: Notify,
    held: AtomicI32,
    taken: AtomicI32,
}

struct FakeHold(Arc<World>);

impl Drop for FakeHold {
    fn drop(&mut self) {
        self.0.held.fetch_sub(1, Ordering::SeqCst);
    }
}

impl World {
    fn set(&self, what: &AtomicBool, v: bool) {
        what.store(v, Ordering::SeqCst);
        self.changed.notify_one();
    }

    async fn until(&self, held: i32, why: &str) {
        for _ in 0..500 {
            if self.held.load(Ordering::SeqCst) == held {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{why}: {} held", self.held.load(Ordering::SeqCst));
    }
}

fn follow(w: &Arc<World>, settle: Duration) -> tokio::task::JoinHandle<()> {
    let w = w.clone();
    tokio::spawn(async move {
        let hold = || {
            w.held.fetch_add(1, Ordering::SeqCst);
            w.taken.fetch_add(1, Ordering::SeqCst);
            FakeHold(w.clone())
        };
        let (on, runs) = (|| !w.off.load(Ordering::SeqCst), || w.runs.load(Ordering::SeqCst));
        hold_while(on, runs, &w.changed, settle, hold).await
    })
}

/// Held while a turn runs; one turn after another, and a turn that ends
/// while others do, keep the one hold; let go once it settled.
#[tokio::test]
async fn held_while_a_turn_runs_and_settles() {
    let w = Arc::new(World::default());
    let task = follow(&w, Duration::from_millis(300));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(w.held.load(Ordering::SeqCst), 0, "held with nothing running");
    for _ in 0..5 {
        w.set(&w.runs, true);
        w.until(1, "a turn runs").await;
        w.set(&w.runs, false);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(w.held.load(Ordering::SeqCst), 1, "let go between two turns");
    }
    assert_eq!(w.taken.load(Ordering::SeqCst), 1, "holds taken");
    w.until(0, "the last turn ended").await;
    w.set(&w.runs, true);
    w.until(1, "a later turn").await;
    // As aided stops.
    task.abort();
    w.until(0, "the loop ended").await;
}

/// Turned off, it lets go at once, in a turn or settling; on again, it
/// holds for the turn that runs.
#[tokio::test]
async fn turned_off_it_lets_go_at_once() {
    let w = Arc::new(World::default());
    let task = follow(&w, Duration::from_secs(600));
    w.set(&w.runs, true);
    w.until(1, "a turn runs").await;
    w.set(&w.off, true);
    w.until(0, "turned off in a turn").await;
    w.set(&w.off, false);
    w.until(1, "on again").await;
    w.set(&w.runs, false);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(w.held.load(Ordering::SeqCst), 1, "settling");
    w.set(&w.off, true);
    w.until(0, "turned off while settling").await;
    task.abort();
}

/// The setting: on by itself, the owner's to change, kept across a restart,
/// said to the owner's devices only.
#[tokio::test]
async fn the_setting_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let open = || {
        let cfg = crate::Config {
            data_dir: dir.path().to_path_buf(),
            log: Some(Arc::new(|_, _, _| {})),
            ..Default::default()
        };
        Machine::open(cfg).unwrap()
    };
    let shown = |n: &Arc<Machine>| n.status_for(Some(&Principal::owner())).keep_awake;
    let set = async |n: &Arc<Machine>, enabled: bool| {
        let c = Command::SetKeepAwake(Box::new(SetKeepAwake { enabled, ..Default::default() }));
        n.exec_admin(&aide_identity::pb::AdminCommand { command: Some(c), ..Default::default() }).await.unwrap()
    };
    let n = open();
    assert_eq!(shown(&n), Some(true));
    assert_eq!(n.status_for(Some(&Principal::client("c_1", Default::default()))).keep_awake, None);
    assert_eq!(set(&n, false).await, "keep_awake=0");
    assert_eq!(shown(&n), Some(false));
    n.close();
    drop(n);
    let n = open();
    assert_eq!(shown(&n), Some(false), "after a restart");
    set(&n, true).await;
    assert_eq!(shown(&n), Some(true));
    n.close();
}

/// A turn counts while it is prepared and runs: not queued, not waiting for
/// an answer, not idle; and each of those starting or ending is told.
#[tokio::test]
async fn which_turns_count() {
    use SessionStatus::*;
    let dir = tempfile::tempdir().unwrap();
    let cfg = crate::Config { data_dir: dir.path().to_path_buf(), ..Default::default() };
    let n = Machine::open_for_test(cfg).unwrap().shared();
    for (st, counts) in [
        (SESSION_STATUS_QUEUED, false),
        (SESSION_STATUS_PREPARING, true),
        (SESSION_STATUS_RUNNING, true),
        (SESSION_STATUS_WAITING_INPUT, false),
        (SESSION_STATUS_IDLE, false),
        (SESSION_STATUS_CRASHED, false),
    ] {
        for (d, want) in [(1, counts), (-1, false)] {
            n.sessions.count(false, st.into(), d);
            assert_eq!(n.sessions.turn_runs(), want, "{st:?} {d}");
            let told = tokio::time::timeout(Duration::from_millis(20), n.sessions.turns_changed.notified()).await;
            assert_eq!(told.is_ok(), counts, "{st:?} {d} told");
        }
    }
    // A side chat's answer is a short one, and the owner is there for it.
    n.sessions.count(true, SESSION_STATUS_RUNNING.into(), 1);
    assert!(!n.sessions.turn_runs());
    n.close();
}
