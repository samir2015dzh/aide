//! A screen that follows LocalService.Watch.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aide_proto::aide::local::v1 as lv1;
use aide_proto::aide::session::v1 as sv1;
use connectrpc::ConnectError;

use crate::local::{Local, NoMessage};
use crate::testing::{OrFatal, T};
use crate::util::millis;

/// What a screen holds, applied as the apps apply it.
#[derive(Default)]
pub struct Shown {
    pub messages: usize,
    /// Messages that carried sessions or deletions.
    pub with_sessions: usize,
    /// First messages: one for each follow, and when the profile changed.
    pub resets: usize,
    pub status: Option<lv1::GetStatusResponse>,
    pub machines: HashMap<String, lv1::Machine>,
    pub clients: HashMap<String, lv1::Client>,
    /// By "machine/project".
    pub projects: HashMap<String, lv1::Project>,
    pub devices: HashMap<String, lv1::Device>,
    pub sessions: HashMap<String, sv1::Session>,
    /// Each machine the screen was told could not be reached, and why, in
    /// the order told.
    pub shown_unreachable: Vec<String>,
    /// The last work_version told (QueryWork again when it moves).
    pub work: u64,
    /// Why it ended, once it did.
    pub ended: Option<Option<ConnectError>>,
}

/// A screen of the app. Dropped, it stops following.
#[derive(Default)]
pub struct Screen {
    shown: Arc<Mutex<Shown>>,
    on: Arc<()>,
}

impl Screen {
    /// A screen following app's Watch.
    #[track_caller]
    pub fn watch(t: &T, app: &Local) -> Screen {
        let s = Screen::default();
        s.follow(t, app);
        s
    }

    /// Follows app's Watch: again after a stream's end, or another's.
    #[track_caller]
    pub fn follow(&self, t: &T, app: &Local) {
        self.follow_while(t, app, &self.on);
    }

    /// The same until the answer is dropped: the app is in front.
    #[must_use]
    #[track_caller]
    pub fn in_front(&self, t: &T, app: &Local) -> Arc<()> {
        let on = Arc::new(());
        self.follow_while(t, app, &on);
        on
    }

    #[track_caller]
    fn follow_while(&self, t: &T, app: &Local, on: &Arc<()>) {
        let stream = app.watch(Default::default()).or_fatal(t, "watch");
        let (shown, on) = (self.shown.clone(), Arc::downgrade(on));
        std::thread::spawn(move || {
            while on.strong_count() > 0 {
                match stream.next(millis(20)) {
                    Ok(_) if on.strong_count() == 0 => return,
                    Ok(m) => shown.lock().unwrap().apply(m),
                    Err(NoMessage::Timeout) => {}
                    Err(NoMessage::End(e)) => {
                        shown.lock().unwrap().ended = Some(e);
                        return;
                    }
                }
            }
        });
    }

    /// f of what it shows; false before its first message.
    pub fn has(&self, f: impl Fn(&Shown) -> bool) -> bool {
        let s = self.shown.lock().unwrap();
        s.resets > 0 && f(&s)
    }

    /// f of what it shows.
    pub fn see<R>(&self, f: impl FnOnce(&mut Shown) -> R) -> R {
        f(&mut self.shown.lock().unwrap())
    }
}

impl Shown {
    fn apply(&mut self, m: lv1::WatchResponse) {
        self.messages += 1;
        if !m.sessions.is_empty() || !m.deleted_session_ids.is_empty() {
            self.with_sessions += 1;
        }
        if m.reset {
            // The sessions stay: those after a cursor alone come.
            self.resets += 1;
            self.machines.clear();
            self.clients.clear();
            self.projects.clear();
            self.devices.clear();
        }
        if let Some(st) = m.status.into_option() {
            self.status = Some(st);
        }
        if m.work_version != 0 {
            self.work = m.work_version;
        }
        for x in m.machines {
            if !x.unreachable.is_empty() {
                self.shown_unreachable.push(format!("{}: {}", x.machine_name, x.unreachable));
            }
            self.machines.insert(x.machine_id.clone(), x);
        }
        self.clients.extend(m.clients.into_iter().map(|x| (x.grant_id.clone(), x)));
        self.projects.extend(m.projects.into_iter().map(|x| (format!("{}/{}", x.machine_id, x.project_id), x)));
        self.devices.extend(m.devices.into_iter().map(|x| (x.key_id.clone(), x)));
        for id in &m.removed_machine_ids {
            self.machines.remove(id);
        }
        for id in &m.removed_grant_ids {
            self.clients.remove(id);
        }
        for r in &m.removed_projects {
            self.projects.remove(&format!("{}/{}", r.machine_id, r.project_id));
        }
        for id in &m.removed_device_key_ids {
            self.devices.remove(id);
        }
        for x in m.sessions {
            let seq = |s: &sv1::Session| s.progress.last_event_seq;
            if self.sessions.get(&x.session_id).is_none_or(|old| seq(old) <= seq(&x)) {
                self.sessions.insert(x.session_id.clone(), x);
            }
        }
        for id in &m.deleted_session_ids {
            self.sessions.remove(id);
        }
    }
}
