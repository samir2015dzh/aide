//! `Remote`: updating Aide from the owner's devices (工单 #250,
//! docs/machine-updates.md §5.6): `aided update` asked over the device's
//! connection to the machine, through the relay. Like the background
//! updater, it installs only signed, higher releases into the running
//! program's folder and has aided exit for its service to start the new
//! program, which goes back to the one before unless it connects in time
//! (verify.rs). It never stops a session unless asked to: with sessions
//! running it waits for them to end.

use std::sync::{Arc, Mutex};

use tokio_util::sync::CancellationToken;

use crate::release::newer;
use crate::{Release, Updates};

/// The sessions a restart would stop.
pub type Busy = Box<dyn Fn() -> usize + Send + Sync>;

/// What the owner's devices show of it (`SelfUpdate`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// Why it can't be updated from a device ("app", "manual"), "" when it
    /// can.
    pub unsupported: &'static str,
    pub available: String,
    /// The version a wait is for.
    pub waiting: String,
    /// Why the last update failed.
    pub error: String,
}

/// What came of asking (`UpdateMachineResponse`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Asked {
    /// "current", "waiting" or "updating".
    pub outcome: &'static str,
    pub version: String,
    pub latest: String,
    pub busy: usize,
}

#[derive(Clone)]
pub struct Remote(Arc<Inner>);

struct Inner {
    up: Arc<Updates>,
    why: &'static str,
    restart: Box<dyn Fn() + Send + Sync>,
    now: Mutex<Now>,
}

#[derive(Default)]
struct Now {
    waiting: String,
    /// Ends the wait.
    stop: Option<CancellationToken>,
    err: String,
}

impl Remote {
    /// `NewRemote`: the updater of the aided up is, which restart has exit
    /// for its service to start again. supervised: its service runs it
    /// (service::supervised), which is what starts the new version.
    pub fn new(up: Arc<Updates>, supervised: bool, restart: impl Fn() + Send + Sync + 'static) -> Remote {
        let why = match up.dir() {
            Err(_) => "app",
            Ok(_) if !supervised => "manual",
            Ok(_) => "",
        };
        Remote(Arc::new(Inner { up, why, restart: Box::new(restart), now: Mutex::default() }))
    }

    /// `Status`.
    pub fn status(&self) -> Status {
        let mut st = Status { unsupported: self.0.why, ..Default::default() };
        if !st.unsupported.is_empty() {
            return st;
        }
        let a = self.0.up.load().available;
        if !a.is_empty() && newer(&a, &self.0.up.current) {
            st.available = a;
        }
        let now = self.0.now.lock().unwrap();
        (st.waiting, st.error) = (now.waiting.clone(), now.err.clone());
        st
    }

    /// `Update`: looks for a newer release and installs it, now or, while
    /// busy() is above 0 and not now, once it is 0.
    pub async fn update(&self, now: bool, busy: Busy) -> Result<Asked, String> {
        let up = &self.0.up;
        if !self.0.why.is_empty() {
            return Err("Aide can't be updated from a device here".into());
        }
        let r = match up.latest().await {
            Ok(r) => r,
            Err(e) => return Err(self.failed(format!("could not look for an update: {e}"))),
        };
        let mut res = Asked { version: up.current.clone(), latest: r.version.clone(), ..Default::default() };
        self.0.now.lock().unwrap().err.clear();
        up.found(r.newer(&up.current).then_some(&r));
        if !r.newer(&up.current) {
            res.outcome = "current";
            return Ok(res);
        }
        res.busy = busy();
        if res.busy > 0 && !now {
            self.wait(r, busy);
            res.outcome = "waiting";
            return Ok(res);
        }
        self.end_wait(&mut self.0.now.lock().unwrap());
        // Its own, not the caller's: one that goes away does not stop an
        // install half way.
        let me = self.clone();
        tokio::spawn(async move { me.install(&r).await }).await.unwrap_or_else(|e| Err(e.to_string()))?;
        res.outcome = "updating";
        Ok(res)
    }

    /// `wait`: installs r once busy is 0, unless a later update ends the
    /// wait.
    fn wait(&self, r: Release, busy: Busy) {
        let stop = CancellationToken::new();
        {
            let mut now = self.0.now.lock().unwrap();
            self.end_wait(&mut now);
            (now.waiting, now.stop) = (r.version.clone(), Some(stop.clone()));
            now.err.clear();
        }
        let said = "update asked from a device waits for the sessions to end";
        self.0.up.say("INFO", said, &[("version", &r.version)]);
        let me = self.clone();
        tokio::spawn(async move {
            while busy() > 0 {
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = tokio::time::sleep(me.0.up.build.idle_every) => {}
                }
            }
            {
                let mut now = me.0.now.lock().unwrap();
                if stop.is_cancelled() {
                    return;
                }
                me.end_wait(&mut now);
            }
            let _ = me.install(&r).await;
        });
    }

    fn end_wait(&self, now: &mut Now) {
        if let Some(stop) = now.stop.take() {
            stop.cancel();
        }
        now.waiting.clear();
    }

    /// `install`: puts r's programs in place as the background updater
    /// does, pending until the new version connects, and has aided restart on
    /// them.
    async fn install(&self, r: &Release) -> Result<(), String> {
        let up = &self.0.up;
        up.place(r).await.map_err(|e| self.failed(e))?;
        self.0.now.lock().unwrap().err.clear();
        up.say("INFO", "updated from a device; restarting", &[("from", &up.current), ("to", &r.version)]);
        // A moment for the answer to reach the device before aided exits.
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(me.0.up.build.restart_after).await;
            (me.0.restart)();
        });
        Ok(())
    }

    fn failed(&self, why: String) -> String {
        self.0.up.say("WARN", "update asked from a device", &[("err", &why)]);
        self.0.now.lock().unwrap().err = why.clone();
        why
    }
}
