//! Power saving (Windows; docs/resident.md §2). While no session runs, Her
//! does no work and no window of the app is open, aided and her ask Windows
//! to run them slowly (execution speed throttling, EcoQoS: efficiency mode
//! on Windows 11) at below normal priority. Anything to do ends it at once:
//! a window opening, a session starting (`wake`, before its agent starts),
//! her starting work. Agents never run throttled: they are started at
//! normal priority whatever aided's, and the processes her started while
//! saving are set back to normal when it ends.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use crate::log::{Level, Log};

/// `enterAfter`: how long everything must have been idle before saving
/// starts, so that a window closed and opened again, or a session between
/// two turns, does not flip it back and forth.
pub(crate) const ENTER_AFTER: Duration = Duration::from_secs(30);

/// Checks: how often idleness is looked at while not saving, and how often
/// while saving (her may start work by herself, a routine: noticed within
/// this, and her's processes set back to normal).
const CHECK_EVERY: Duration = Duration::from_secs(15);
pub(crate) const SAVING_CHECK: Duration = Duration::from_secs(2);

/// `State`: what power saving is doing, for `aided status` and the control
/// socket's /power (docs/resident.md §2.3; Go's JSON names in brackets).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// `supported`: this system can save power this way (Windows).
    pub supported: bool,
    /// `saving`: aided and her run throttled, below normal.
    pub saving: bool,
    /// `since`: when saving last changed.
    pub since: Option<SystemTime>,
    /// `reason`: why it is as it is.
    pub reason: String,
    /// `priority`: aided's priority class now, as Task Manager shows it.
    pub priority: String,
    /// `her_pid`: her's process, throttled with aided.
    pub her: i32,
    /// `error`: the last call that failed.
    pub error: String,
}

type Callback<A, R> = Box<dyn Fn(A) -> R + Send + Sync>;

/// The system's calls a saver makes (tests give their own).
pub struct PowerSys {
    pub supported: bool,
    /// Throttles this process, or sets it back.
    pub throttle_self: Callback<bool, Result<(), String>>,
    /// Throttles the process pid, or sets it back; with tree, the processes
    /// of its job too.
    pub throttle: Callback<(i32, bool, bool), Result<(), String>>,
    /// This process's priority class, as Task Manager names it.
    pub priority: Callback<(), String>,
    /// Trims pid's working set: its size before and after, in bytes.
    pub trim: Callback<i32, Result<(u64, u64), String>>,
    /// The processes under pid.
    pub tree: Callback<i32, Vec<i32>>,
}

impl PowerSys {
    /// This system's.
    pub fn system() -> PowerSys {
        use super::sys;
        PowerSys {
            supported: sys::SUPPORTED,
            throttle_self: Box::new(sys::throttle_self),
            throttle: Box::new(|(pid, on, tree)| sys::throttle(pid, on, tree)),
            priority: Box::new(|()| sys::priority()),
            trim: Box::new(sys::trim_working_set),
            tree: Box::new(sys::descendants),
        }
    }
}

/// `Saver`: decides and applies power saving for this process and her's.
pub struct Saver {
    me: Weak<Saver>,
    log: Arc<dyn Log>,
    /// Sessions running or queued, and her's work.
    busy: Box<dyn Fn() -> usize + Send + Sync>,
    /// Her's pid, 0 while she does not run.
    her: Box<dyn Fn() -> i32 + Send + Sync>,
    viewers: AtomicI32,
    kick: Mutex<(bool, bool)>, // kicked, stopped
    kicked: Condvar,
    sys: PowerSys,
    /// The desktop app's main process, while it watches (set_app).
    app: AtomicI64,

    check_mu: Mutex<()>,
    mu: Mutex<Inner>,
}

struct Inner {
    state: State,
    idle_since: Option<Instant>, // None while something goes on
    her_pid: i32,                // her's process as throttled
}

static CURRENT: Mutex<Option<Arc<Saver>>> = Mutex::new(None);

fn current_saver() -> Option<Arc<Saver>> {
    CURRENT.lock().unwrap().clone()
}

/// Done: what Viewing and SetApp return, to call when it ends (twice is
/// once).
pub struct Done(Box<dyn Fn() + Send + Sync>);

impl Done {
    pub fn done(&self) {
        (self.0)()
    }
    fn nothing() -> Done {
        Done(Box::new(|| {}))
    }
}

impl Saver {
    /// `NewSaver`: the process's saver, which wake and viewing reach; run
    /// runs it.
    pub fn new(
        log: Arc<dyn Log>,
        busy: Box<dyn Fn() -> usize + Send + Sync>,
        her: Box<dyn Fn() -> i32 + Send + Sync>,
    ) -> Arc<Saver> {
        Saver::with_sys(log, busy, her, PowerSys::system())
    }

    /// A saver making sys's calls.
    pub fn with_sys(
        log: Arc<dyn Log>,
        busy: Box<dyn Fn() -> usize + Send + Sync>,
        her: Box<dyn Fn() -> i32 + Send + Sync>,
        sys: PowerSys,
    ) -> Arc<Saver> {
        let state = State {
            supported: sys.supported,
            reason: "starting".into(),
            priority: (sys.priority)(()),
            ..State::default()
        };
        let s = Arc::new_cyclic(|me| Saver {
            me: me.clone(),
            log,
            busy,
            her,
            viewers: AtomicI32::new(0),
            kick: Mutex::new((false, false)),
            kicked: Condvar::new(),
            sys,
            app: AtomicI64::new(0),
            check_mu: Mutex::new(()),
            mu: Mutex::new(Inner { state, idle_since: None, her_pid: 0 }),
        });
        *CURRENT.lock().unwrap() = Some(s.clone());
        s
    }

    fn poke(&self) {
        self.kick.lock().unwrap().0 = true;
        self.kicked.notify_all();
    }

    /// Ends run: Go's cancelled context.
    pub fn stop(&self) {
        self.kick.lock().unwrap().1 = true;
        self.kicked.notify_all();
    }

    /// `State`: a copy of what it does now.
    pub fn state(&self) -> State {
        self.mu.lock().unwrap().state.clone()
    }

    /// `Run`: checks idleness until stop, then leaves power saving.
    pub fn run(&self) {
        struct Uncurrent<'a>(&'a Saver);
        impl Drop for Uncurrent<'_> {
            fn drop(&mut self) {
                let mut c = CURRENT.lock().unwrap();
                if c.as_ref().is_some_and(|c| std::ptr::eq(Arc::as_ptr(c), self.0)) {
                    *c = None;
                }
            }
        }
        let _uncurrent = Uncurrent(self);
        if !self.sys.supported {
            self.mu.lock().unwrap().state.reason = "not supported on this system".into();
            return;
        }
        // Normal to begin with: the service's supervisor runs below
        // normal, and a child takes that (the service starts the daemon at
        // normal, an older supervisor did not).
        if let Err(e) = (self.sys.throttle_self)(false) {
            self.log.log(Level::Warn, "power saving: setting normal priority", &[("err", e)]);
        }
        let p = (self.sys.priority)(());
        self.mu.lock().unwrap().state.priority = p;
        let mut next = self.check("");
        loop {
            let deadline = Instant::now() + next;
            let mut k = self.kick.lock().unwrap();
            while !k.0 && !k.1 {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                k = self.kicked.wait_timeout(k, deadline - now).unwrap().0;
            }
            if k.1 {
                drop(k);
                let _c = self.check_mu.lock().unwrap();
                self.set(false, "aided stopping");
                return;
            }
            k.0 = false;
            drop(k);
            next = self.check("");
        }
    }

    /// `check`: looks at what goes on and saves or not accordingly; it
    /// returns when to look again. wake, if set, is work about to start.
    pub(crate) fn check(&self, wake: &str) -> Duration {
        if !self.sys.supported {
            return CHECK_EVERY;
        }
        let _c = self.check_mu.lock().unwrap();
        let viewers = self.viewers.load(Ordering::SeqCst);
        let busy = if wake.is_empty() && viewers == 0 { (self.busy)() } else { 0 };
        let (saving, idle_since, her_pid) = {
            let i = self.mu.lock().unwrap();
            (i.state.saving, i.idle_since, i.her_pid)
        };
        let now = Instant::now();
        let reason = if !wake.is_empty() {
            wake
        } else if viewers > 0 {
            "a window is open"
        } else if busy > 0 {
            "sessions or Her at work"
        } else {
            ""
        };
        if !reason.is_empty() {
            self.mu.lock().unwrap().idle_since = None;
            if saving {
                self.set(false, reason);
            } else {
                self.note(reason);
            }
            return CHECK_EVERY;
        }
        let idle_since = match idle_since {
            Some(t) => t,
            None => {
                self.mu.lock().unwrap().idle_since = Some(now);
                now
            }
        };
        if !saving {
            let idle = now.saturating_duration_since(idle_since);
            if idle < ENTER_AFTER {
                let wait = ENTER_AFTER - idle;
                self.note(&format!("idle, saving in {}", round_seconds(wait)));
                return wait.min(CHECK_EVERY);
            }
            self.set(true, "no session running, Her idle, no window open");
            return SAVING_CHECK;
        }
        // Saving: her may have started again since (another process).
        if (self.her)() != her_pid {
            self.set(true, "her started again");
        }
        SAVING_CHECK
    }

    /// `note`: keeps why it does not save, without logging it.
    fn note(&self, reason: &str) {
        self.mu.lock().unwrap().state.reason = reason.into();
    }

    /// `set`: enters or leaves power saving, for aided and her, and logs it.
    fn set(&self, on: bool, reason: &str) {
        let mut i = self.mu.lock().unwrap();
        let her = (self.her)();
        let was = i.state.saving;
        let mut errs: Vec<String> = Vec::new();
        if was != on
            && let Err(e) = (self.sys.throttle_self)(on)
        {
            errs.push(format!("aided: {e}"));
        }
        if on {
            if her != 0
                && her != i.her_pid
                && let Err(e) = (self.sys.throttle)((her, true, false))
            {
                errs.push(format!("her: {e}"));
            }
        } else if i.her_pid != 0 {
            // Her, and what she started while saving (it took her priority).
            if let Err(e) = (self.sys.throttle)((i.her_pid, false, true)) {
                errs.push(format!("her: {e}"));
            }
        }
        i.her_pid = if on { her } else { 0 };
        if was != on {
            i.state.since = Some(SystemTime::now());
            if on && let Some(me) = self.me.upgrade() {
                std::thread::spawn(move || me.trim_all(her));
            }
        }
        i.state.saving = on;
        i.state.reason = reason.into();
        i.state.priority = (self.sys.priority)(());
        i.state.her = i.her_pid;
        i.state.error = errs.first().cloned().unwrap_or_default();
        if was == on && errs.is_empty() && !(on && reason == "her started again") {
            return;
        }
        let level = if errs.is_empty() { Level::Info } else { Level::Warn };
        let what = if on { "power saving starts" } else { "power saving ends" };
        let api = errs.first().cloned().unwrap_or_else(|| "ok".into());
        self.log.log(
            level,
            what,
            &[
                ("reason", reason.into()),
                ("priority", i.state.priority.clone()),
                ("her_pid", i.her_pid.to_string()),
                ("api", api),
            ],
        );
    }

    /// `trimAll`: has Windows take the idle pages of aided, her and the
    /// desktop app's processes (main, GPU, utilities; its windows are all
    /// closed) as saving starts: nothing of theirs runs then but timers,
    /// which touch little, and the memory is free for whatever else runs
    /// (docs/resident.md §1.2). The pages a process touches again come back
    /// from the standby list.
    fn trim_all(&self, her: i32) {
        let mut pids = vec![std::process::id() as i32];
        if her != 0 {
            pids.push(her);
        }
        let app = self.app.load(Ordering::SeqCst) as i32;
        if app != 0 {
            pids.push(app);
            pids.extend((self.sys.tree)(app));
        }
        let (mut before, mut after, mut trimmed) = (0u64, 0u64, 0);
        for pid in pids {
            let Ok((b, a)) = (self.sys.trim)(pid) else { continue }; // gone, or not ours to trim
            before += b;
            after += a;
            trimmed += 1;
        }
        self.log.log(
            Level::Info,
            "power saving: idle memory given back",
            &[
                ("processes", trimmed.to_string()),
                ("working_set_mib_before", (before >> 20).to_string()),
                ("after", (after >> 20).to_string()),
            ],
        );
    }
}

/// Go's `Duration.Round(time.Second).String()` for d.
fn round_seconds(d: Duration) -> String {
    let s = (d + Duration::from_millis(500)).as_secs();
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    match (h, m) {
        (0, 0) => format!("{s}s"),
        (0, m) => format!("{m}m{s}s"),
        (h, m) => format!("{h}h{m}m{s}s"),
    }
}

/// `Current`: the process's power saving, if it has a saver.
pub fn current() -> (State, bool) {
    match current_saver() {
        Some(s) => (s.state(), true),
        None => (State { supported: super::sys::SUPPORTED, reason: "not running".into(), ..State::default() }, false),
    }
}

/// `Wake`: ends power saving now, before work starts (a session's agent
/// about to start); it returns once aided runs at normal priority again.
pub fn wake(why: &str) {
    if let Some(s) = current_saver() {
        s.check(why);
    }
}

/// `SetApp`: tells the saver of the desktop app's main process (its own
/// watch, for notifications, says which), until done: when saving starts,
/// the app's processes give back their idle memory with aided's and her's.
pub fn set_app(pid: i32) -> Done {
    let Some(s) = current_saver().filter(|_| pid > 0) else { return Done::nothing() };
    s.app.store(pid as i64, Ordering::SeqCst);
    Done(Box::new(move || {
        let _ = s.app.compare_exchange(pid as i64, 0, Ordering::SeqCst, Ordering::SeqCst);
    }))
}

/// `Viewing`: counts a window of the app watching (a stream it holds open)
/// until done: saving ends while one is open.
pub fn viewing() -> Done {
    let Some(s) = current_saver() else { return Done::nothing() };
    if s.viewers.fetch_add(1, Ordering::SeqCst) + 1 == 1 {
        s.check("a window opened");
    }
    let once = AtomicBool::new(false);
    Done(Box::new(move || {
        if !once.swap(true, Ordering::SeqCst) && s.viewers.fetch_sub(1, Ordering::SeqCst) - 1 == 0 {
            s.poke();
        }
    }))
}

#[cfg(test)]
mod tests;
