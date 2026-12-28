//! power_test.go's cases.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, AtomicUsize};

use super::*;
use crate::log::Discard;
use crate::testutil::one_at_a_time;

/// What stands for Windows' calls: what aided's and other processes'
/// priority is.
#[derive(Default)]
struct Fake {
    self_: bool,
    procs: HashMap<i32, bool>, // throttled
    trees: Vec<i32>,           // pids set back with their tree
    trimmed: Vec<i32>,         // pids whose working set was trimmed
    calls: usize,
}

struct World {
    f: Arc<Mutex<Fake>>,
    busy: Arc<AtomicUsize>,
    her: Arc<AtomicI32>,
    s: Arc<Saver>,
}

fn world(her: i32) -> World {
    let f = Arc::new(Mutex::new(Fake::default()));
    let busy = Arc::new(AtomicUsize::new(0));
    let her = Arc::new(AtomicI32::new(her));
    let (f1, f2, f3, f4) = (f.clone(), f.clone(), f.clone(), f.clone());
    let sys = PowerSys {
        supported: true,
        throttle_self: Box::new(move |on| {
            let mut f = f1.lock().unwrap();
            f.self_ = on;
            f.calls += 1;
            Ok(())
        }),
        throttle: Box::new(move |(pid, on, tree)| {
            let mut f = f2.lock().unwrap();
            f.procs.insert(pid, on);
            if tree {
                f.trees.push(pid);
            }
            Ok(())
        }),
        priority: Box::new(move |()| if f3.lock().unwrap().self_ { "below normal".into() } else { "normal".into() }),
        trim: Box::new(move |pid| {
            f4.lock().unwrap().trimmed.push(pid);
            Ok((10 << 20, 1 << 20))
        }),
        tree: Box::new(|pid| vec![pid + 1, pid + 2]),
    };
    let (b, h) = (busy.clone(), her.clone());
    let s = Saver::with_sys(
        Arc::new(Discard),
        Box::new(move || b.load(Ordering::SeqCst)),
        Box::new(move || h.load(Ordering::SeqCst)),
        sys,
    );
    World { f, busy, her, s }
}

/// idle_for makes the saver believe it has been idle that long.
fn idle_for(s: &Saver, d: Duration) {
    s.mu.lock().unwrap().idle_since = Some(Instant::now() - d);
}

fn uncurrent(s: &Arc<Saver>) {
    let mut c = CURRENT.lock().unwrap();
    if c.as_ref().is_some_and(|c| Arc::ptr_eq(c, s)) {
        *c = None;
    }
}

#[test]
fn power_saving() {
    let _one = one_at_a_time();
    let her = 4242;
    let w = world(her);
    let (s, f) = (&w.s, &w.f);

    // Idle, but not for long enough yet.
    s.check("");
    let st = s.state();
    assert!(!st.saving && st.reason.starts_with("idle, saving in"), "at once: {st:?}");
    // Idle long enough: aided and her are throttled, below normal; they and
    // the app's processes give back their idle memory.
    let done = set_app(7000);
    idle_for(s, ENTER_AFTER);
    assert_eq!(s.check(""), SAVING_CHECK, "while saving, it looks again in");
    let st = s.state();
    {
        let f = f.lock().unwrap();
        assert!(
            st.saving && st.priority == "below normal" && st.her == her && f.self_ && f.procs[&her],
            "idle: {st:?}"
        );
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while f.lock().unwrap().trimmed.len() != 5 {
        assert!(Instant::now() < deadline, "trimmed {:?}", f.lock().unwrap().trimmed);
        std::thread::sleep(Duration::from_millis(5));
    }
    {
        let mut f = f.lock().unwrap();
        assert_eq!(f.trimmed[0], std::process::id() as i32);
        assert_eq!(f.trimmed[1..], [4242, 7000, 7001, 7002]);
        f.trimmed.clear();
    }
    done.done();
    // A window opens: it ends at once, her and her tree back to normal.
    let done = viewing();
    let st = s.state();
    {
        let f = f.lock().unwrap();
        assert!(
            !st.saving
                && st.reason == "a window opened"
                && st.priority == "normal"
                && !f.self_
                && !f.procs[&her]
                && f.trees.len() == 1,
            "a window: {st:?}"
        );
    }
    // While it is open, nothing saves however long idle.
    idle_for(s, Duration::from_secs(3600));
    s.check("");
    assert!(!s.state().saving, "saving with a window open");
    done.done();
    done.done(); // twice is once
    assert_eq!(s.viewers.load(Ordering::SeqCst), 0);
    // It closed: saving waits enterAfter again.
    s.check("");
    assert!(!s.state().saving, "saving right after the window closed");
    idle_for(s, ENTER_AFTER);
    s.check("");
    assert!(s.state().saving, "not saving once idle again");
    // Work starts (a session about to start its agent): normal first.
    wake("a session starts");
    let st = s.state();
    assert!(!st.saving && st.reason == "a session starts" && !f.lock().unwrap().self_, "woken: {st:?}");
    // Sessions or Her at work: never saving.
    w.busy.store(1, Ordering::SeqCst);
    idle_for(s, Duration::from_secs(3600));
    s.check("");
    let st = s.state();
    assert!(!st.saving && st.reason == "sessions or Her at work", "busy: {st:?}");
    w.busy.store(0, Ordering::SeqCst);
    s.check("");
    idle_for(s, ENTER_AFTER);
    s.check("");
    // Her restarts while saving (she starts at normal): the new one is
    // throttled.
    w.her.store(5151, Ordering::SeqCst);
    s.check("");
    let st = s.state();
    assert!(st.saving && st.her == 5151 && f.lock().unwrap().procs[&5151], "her again: {st:?}");
    let calls = f.lock().unwrap().calls;
    s.check("");
    assert_eq!(f.lock().unwrap().calls, calls, "aided throttled again while saving");
    uncurrent(s);
}

/// Run sets normal priority first (a supervisor's below normal is
/// inherited), and normal again when aided stops.
#[test]
fn power_saving_run() {
    let _one = one_at_a_time();
    let w = world(0);
    w.f.lock().unwrap().self_ = true; // inherited
    let s = w.s.clone();
    let runner = std::thread::spawn(move || s.run());
    let s = &w.s;
    let deadline = Instant::now() + Duration::from_secs(5);
    while s.state().priority != "normal" {
        assert!(Instant::now() < deadline, "{:?}", s.state());
        std::thread::sleep(Duration::from_millis(10));
    }
    idle_for(s, ENTER_AFTER);
    s.poke();
    while !s.state().saving {
        assert!(Instant::now() < deadline, "{:?}", s.state());
        std::thread::sleep(Duration::from_millis(10));
    }
    s.stop();
    runner.join().unwrap();
    let st = s.state();
    assert!(!st.saving && !w.f.lock().unwrap().self_, "after stopping: {st:?}");
    assert!(!current().1, "still current after Run");
}

#[test]
fn rounds_as_go() {
    assert_eq!(round_seconds(Duration::from_millis(29_600)), "30s");
    assert_eq!(round_seconds(Duration::from_millis(400)), "0s");
    assert_eq!(round_seconds(Duration::from_secs(61)), "1m1s");
    assert_eq!(round_seconds(Duration::from_secs(3600)), "1h0m0s");
}
