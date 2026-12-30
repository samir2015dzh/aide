//! Antigravity sessions using quota while nobody
//! watches, and Safety Monitor escalations, gathered without ever stopping
//! a session (工单 #215). Only what is happening is reported (工单 #243): a
//! turn running with no owner input for 10 minutes, or the agent going on
//! by itself between turns lately.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::SilentBurnAlert;
use aide_provider::{Event, EventKind};
use buffa::MessageField;

use crate::Machine;
use crate::checks::timestamp;
use crate::sessions::turn_active;

const UNATTENDED_RUNNING_THRESHOLD: Duration = Duration::from_secs(10 * 60);
const SAFETY_WINDOW_DURATION: Duration = Duration::from_secs(5 * 60);
const SAFETY_ALERT_RETENTION: Duration = Duration::from_secs(10 * 60);
const SAFETY_SCAN_COOLDOWN: Duration = Duration::from_secs(5);
const MAX_LOG_TAIL_SEED_BYTES: u64 = 256 << 10;

/// `offTurnWindow`: how long after the agent last went on by itself,
/// between turns, that is still reported (工单 #243); `offTurnWakeGap`
/// separates two wakes.
pub(crate) const OFF_TURN_WINDOW: Duration = Duration::from_secs(10 * 60);
const OFF_TURN_WAKE_GAP: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Default)]
struct LogOffset {
    offset: u64,
}

/// `burnMonitor`.
#[derive(Default)]
pub(crate) struct BurnMonitor {
    last_scan_at: Option<SystemTime>,
    offsets: HashMap<String, LogOffset>,
    risk_call_times: Vec<SystemTime>,
    avalanche_at: Option<SystemTime>,
    burst_at: Option<SystemTime>,
    acknowledged_at: Option<SystemTime>,
}

/// A live session's part the burn monitor keeps (`live`'s unattended* and
/// offTurn* fields).
#[derive(Clone, Debug, Default)]
pub(crate) struct LiveBurn {
    pub(crate) unattended_since: Option<SystemTime>,
    pub(crate) unattended_turns: u32,
    pub(crate) unattended_in_tokens: u64,
    pub(crate) unattended_out_tokens: u64,
    pub(crate) unattended_cost_usd: f64,
    pub(crate) off_turn_at: Option<SystemTime>,
    pub(crate) off_turn_since: Option<SystemTime>,
    pub(crate) off_turn_wakes: u32,
    pub(crate) off_turn_in: u64,
    pub(crate) off_turn_out: u64,
    pub(crate) off_turn_cost: f64,
}

impl LiveBurn {
    fn clear_unattended(&mut self) {
        self.unattended_since = None;
        self.unattended_turns = 0;
        self.unattended_in_tokens = 0;
        self.unattended_out_tokens = 0;
        self.unattended_cost_usd = 0.0;
    }

    /// `noteOffTurnLocked`: the agent at work between turns, by itself (a
    /// wake) or warmed automatically (u: what the warm-up used).
    pub(crate) fn note_off_turn(&mut self, now: SystemTime, u: &aide_provider::Usage) {
        let gap = |at: Option<SystemTime>| at.map(|a| now.duration_since(a).unwrap_or_default());
        if self.off_turn_at.is_none() || gap(self.off_turn_at).is_some_and(|g| g > OFF_TURN_WINDOW) {
            self.off_turn_since = Some(now);
            self.off_turn_wakes = 0;
            self.off_turn_in = 0;
            self.off_turn_out = 0;
            self.off_turn_cost = 0.0;
        }
        if self.off_turn_wakes == 0 || gap(self.off_turn_at).is_some_and(|g| g >= OFF_TURN_WAKE_GAP) {
            self.off_turn_wakes += 1;
        }
        self.off_turn_at = Some(now);
        self.off_turn_in += u.input_tokens;
        self.off_turn_out += u.output_tokens;
        self.off_turn_cost += u.cost_usd;
    }

    /// `clearOffTurnLocked`.
    pub(crate) fn clear_off_turn(&mut self) {
        self.off_turn_at = None;
        self.off_turn_since = None;
        self.off_turn_wakes = 0;
        self.off_turn_in = 0;
        self.off_turn_out = 0;
        self.off_turn_cost = 0.0;
    }
}

/// `offTurnOutput`: e is the agent at work, as opposed to Aide following a
/// background task's log (a shell command, which uses no quota) or the
/// session's own bookkeeping.
pub(crate) fn off_turn_output(e: &Event) -> bool {
    match e.kind {
        EventKind::AgentMessage | EventKind::AgentDraft | EventKind::ToolCall => true,
        EventKind::ToolResult => !e.background,
        _ => false,
    }
}

fn ts_or_nil<P: buffa::message_field::ProtoBox<buffa_types::google::protobuf::Timestamp>>(
    t: Option<SystemTime>,
) -> MessageField<buffa_types::google::protobuf::Timestamp, P> {
    t.map(|t| MessageField::some(timestamp(t))).unwrap_or_default()
}

fn age(now: SystemTime, t: SystemTime) -> Duration {
    now.duration_since(t).unwrap_or_default()
}

impl crate::sessions::Sessions {
    /// `acknowledgeBurnForSession`, through the machine the sessions are
    /// of.
    pub(crate) fn burn_ack(&self, id: &str) {
        if let Some(n) = self.machine() {
            n.acknowledge_burn_for_session(id);
        }
    }

    /// `noteOffTurnLocked` of session id: its agent went on by itself.
    pub(crate) fn note_off_turn(&self, id: &str, now: SystemTime, u: &aide_provider::Usage) {
        if let Some(n) = self.machine() {
            n.m4_2.burn_live.lock().unwrap().entry(id.into()).or_default().note_off_turn(now, u);
        }
    }

    /// The burn monitor's part of session id, changed by f.
    pub(crate) fn with_burn<R>(&self, id: &str, f: impl FnOnce(&mut LiveBurn) -> R) -> Option<R> {
        let n = self.machine()?;
        let mut m = n.m4_2.burn_live.lock().unwrap();
        Some(f(m.entry(id.into()).or_default()))
    }
}

impl Machine {
    /// `silentBurns`: what uses quota while nobody watches, now.
    pub(crate) fn silent_burns(&self, now: SystemTime) -> Vec<SilentBurnAlert> {
        let mut alerts = Vec::new();
        let (mut active_id, mut active_title) = (String::new(), String::new());
        for l in self.sessions.all_live() {
            if l.mu.lock().unwrap().row.agent != "antigravity" {
                continue;
            }
            let owner_following = self.sessions.following(&l.id, "owner");
            let st = l.mu.lock().unwrap();
            let status = st.row.status;
            let title = st.row.title.clone();
            let alive = st.sess.is_some();
            let running = turn_active(status);
            if running && active_id.is_empty() {
                active_id = l.id.clone();
                active_title = title.clone();
            }
            let mut last_user = st.last_user_at;
            if last_user == SystemTime::UNIX_EPOCH {
                last_user = st.row.created_at;
            }
            let (turn_in, turn_out, turn_cost) = match st.row.progress.usage.as_option() {
                Some(u) => (u.input_tokens, u.output_tokens, u.cost_usd),
                None => (0, 0, 0.0),
            };
            let last_event = st.last_event;
            drop(st);
            let b = {
                let mut m = self.m4_2.burn_live.lock().unwrap();
                let b = m.entry(l.id.clone()).or_default();
                if owner_following {
                    b.clear_unattended();
                }
                b.clone()
            };

            // 1. A turn running with no owner input for 10 minutes or more.
            if running && age(now, last_user) >= UNATTENDED_RUNNING_THRESHOLD {
                alerts.push(SilentBurnAlert {
                    session_id: l.id.clone(),
                    title,
                    agent: "antigravity".into(),
                    kind: "unattended_session".into(),
                    unattended_since: MessageField::some(timestamp(last_user)),
                    burned_input_tokens: b.unattended_in_tokens,
                    burned_output_tokens: b.unattended_out_tokens,
                    burned_turns: b.unattended_turns,
                    cost_usd: b.unattended_cost_usd,
                    detail: "running without owner input for >= 10m".into(),
                    last_activity_at: ts_or_nil(Some(last_event).filter(|t| *t != SystemTime::UNIX_EPOCH)),
                    turn_input_tokens: turn_in,
                    turn_output_tokens: turn_out,
                    turn_cost_usd: turn_cost,
                    agent_process: alive,
                    ..Default::default()
                });
                continue;
            }

            // 2. Between turns, the agent went on by itself lately while
            // the owner was not looking.
            if !running
                && !owner_following
                && let Some(off_at) = b.off_turn_at
                && age(now, off_at) <= OFF_TURN_WINDOW
            {
                let at = jiff::Timestamp::try_from(off_at)
                    .map(|t| t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
                    .unwrap_or_default();
                alerts.push(SilentBurnAlert {
                    session_id: l.id.clone(),
                    title,
                    agent: "antigravity".into(),
                    kind: "background_activity".into(),
                    unattended_since: ts_or_nil(b.off_turn_since),
                    burned_input_tokens: b.off_turn_in,
                    burned_output_tokens: b.off_turn_out,
                    cost_usd: b.off_turn_cost,
                    detail: format!("agent went on by itself between turns {} time(s), last at {at}", b.off_turn_wakes),
                    last_activity_at: MessageField::some(timestamp(off_at)),
                    wakes: b.off_turn_wakes,
                    turn_input_tokens: turn_in,
                    turn_output_tokens: turn_out,
                    turn_cost_usd: turn_cost,
                    agent_process: alive,
                    ..Default::default()
                });
            }
        }
        // 3. Read-only incremental scan of Antigravity CLI logs for Safety
        // Monitor escalations.
        if let Some(sm) = self.scan_safety_monitor(now, &active_id, &active_title, false) {
            alerts.push(sm);
        }
        alerts
    }

    /// `acknowledgeBurnForSession`: the owner saw what session id spent.
    pub(crate) fn acknowledge_burn_for_session(&self, id: &str) {
        {
            let mut b = self.m4_2.burn.lock().unwrap();
            b.acknowledged_at = Some(SystemTime::now());
            b.avalanche_at = None;
            b.burst_at = None;
            b.risk_call_times.clear();
        }
        if let Some(l) = self.sessions.live(id) {
            l.mu.lock().unwrap().last_user_at = SystemTime::now();
            let mut m = self.m4_2.burn_live.lock().unwrap();
            let b = m.entry(id.into()).or_default();
            b.clear_unattended();
            b.clear_off_turn();
        }
    }

    pub(crate) fn scan_safety_monitor(
        &self,
        now: SystemTime,
        active_id: &str,
        active_title: &str,
        force: bool,
    ) -> Option<SilentBurnAlert> {
        let folders = self.agy_folders();
        let mut b = self.m4_2.burn.lock().unwrap();
        if force || b.last_scan_at.is_none_or(|t| age(now, t) >= SAFETY_SCAN_COOLDOWN) {
            b.last_scan_at = Some(now);
            scan_logs(&mut b, &folders, now);
        }
        // Prune the sliding 5m window.
        b.risk_call_times.retain(|t| age(now, *t) <= SAFETY_WINDOW_DURATION);
        let mut details = Vec::new();
        let mut since: Option<SystemTime> = None;
        let mut count: u32 = 0;
        let acked = b.acknowledged_at;
        let fresh = |t: Option<SystemTime>| t.filter(|t| age(now, *t) <= SAFETY_ALERT_RETENTION && Some(*t) > acked);
        if let Some(a) = fresh(b.avalanche_at) {
            details.push(
                "429_avalanche: Safety Monitor fallback escalation (parent sir_flash_lite failed, running it anyway)"
                    .to_string(),
            );
            since = Some(a);
            count = (b.risk_call_times.len() as u32).max(1);
        }
        if let Some(t) = fresh(b.burst_at) {
            let n = b.risk_call_times.len().max(3);
            details.push(format!("heavy_burst_or_sticky: {n} severe_internal_risks_agy escalations within 5m"));
            if since.is_none_or(|s| t < s) {
                since = Some(t);
            }
            count = count.max(n as u32);
        }
        if details.is_empty() {
            return None;
        }
        Some(SilentBurnAlert {
            session_id: active_id.into(),
            title: active_title.into(),
            agent: "antigravity".into(),
            kind: "safety_monitor".into(),
            unattended_since: ts_or_nil(since),
            burned_turns: count,
            detail: details.join("; "),
            ..Default::default()
        })
    }
}

/// `scanSafetyMonitorLocked`.
fn scan_logs(b: &mut BurnMonitor, folders: &[String], now: SystemTime) {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    let mut add = |d: std::path::PathBuf| {
        if d.is_dir() && !dirs.iter().any(|x| x == &d) {
            dirs.push(d);
        }
    };
    for f in folders {
        let f = Path::new(f);
        add(f.join("log"));
        add(f.join("logs"));
        if let Some(parent) = f.parent() {
            add(parent.join("antigravity-cli").join("log"));
            add(parent.join("antigravity-cli").join("logs"));
        }
    }
    if dirs.is_empty() {
        return;
    }
    let mut files: Vec<(String, SystemTime, u64)> = Vec::new();
    for dir in &dirs {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".log") {
                continue;
            }
            let full = dir.join(&name);
            let Ok(m) = std::fs::symlink_metadata(&full) else { continue };
            if !m.file_type().is_file() {
                continue;
            }
            let modified = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if age(now, modified) > SAFETY_ALERT_RETENTION {
                continue;
            }
            files.push((full.to_string_lossy().into_owned(), modified, m.len()));
        }
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.1));
    files.truncate(4);
    for (path, _, size) in files {
        let prev = b.offsets.get(&path).copied();
        let mut start = match prev {
            None if size > MAX_LOG_TAIL_SEED_BYTES => size - MAX_LOG_TAIL_SEED_BYTES,
            None => 0,
            Some(p) => p.offset,
        };
        if prev.is_some_and(|p| size < p.offset) {
            start = 0; // rotated or truncated
        }
        if size == start {
            continue;
        }
        let Ok(mut f) = std::fs::File::open(&path) else { continue };
        if start > 0 {
            let _ = f.seek(SeekFrom::Start(start));
        }
        let mut r = BufReader::new(f.take(MAX_LOG_TAIL_SEED_BYTES));
        let mut read = 0u64;
        let mut line = Vec::new();
        loop {
            line.clear();
            match r.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    read += n as u64;
                    inspect_line(b, &String::from_utf8_lossy(&line), now);
                }
            }
        }
        b.offsets.insert(path, LogOffset { offset: size.min(start + read) });
    }
}

/// `inspectSafetyLogLineLocked`.
fn inspect_line(b: &mut BurnMonitor, line: &str, now: SystemTime) {
    if line.contains("parent sir_flash_lite failed, running it anyway") {
        b.avalanche_at = Some(now);
    }
    if line.contains("severe_internal_risks_agy") {
        b.risk_call_times.push(now);
        let cnt = b.risk_call_times.iter().filter(|t| age(now, **t) <= SAFETY_WINDOW_DURATION).count();
        if cnt >= 3 {
            b.burst_at = Some(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_turn_episodes() {
        let mut b = LiveBurn::default();
        let t0 = SystemTime::now();
        let u = aide_provider::Usage { input_tokens: 10, output_tokens: 5, ..Default::default() };
        b.note_off_turn(t0, &u);
        b.note_off_turn(t0 + Duration::from_secs(5), &u); // the same wake
        b.note_off_turn(t0 + Duration::from_secs(60), &u); // another
        assert_eq!(b.off_turn_wakes, 2);
        assert_eq!(b.off_turn_in, 30);
        assert_eq!(b.off_turn_since, Some(t0));
        // A quiet spell longer than the window starts a new episode.
        let later = t0 + Duration::from_secs(60) + OFF_TURN_WINDOW + Duration::from_secs(1);
        b.note_off_turn(later, &u);
        assert_eq!((b.off_turn_wakes, b.off_turn_in, b.off_turn_since), (1, 10, Some(later)));
        b.clear_off_turn();
        assert!(b.off_turn_at.is_none());
    }

    #[test]
    fn safety_lines() {
        let mut b = BurnMonitor::default();
        let now = SystemTime::now();
        inspect_line(&mut b, "x severe_internal_risks_agy y", now);
        inspect_line(&mut b, "severe_internal_risks_agy", now);
        assert!(b.burst_at.is_none());
        inspect_line(&mut b, "severe_internal_risks_agy", now);
        assert_eq!(b.burst_at, Some(now));
        inspect_line(&mut b, "parent sir_flash_lite failed, running it anyway", now);
        assert_eq!(b.avalanche_at, Some(now));
    }

    #[test]
    fn scans_new_log_lines_once() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("agy");
        std::fs::create_dir_all(folder.join("logs")).unwrap();
        let log = folder.join("logs").join("cli.log");
        std::fs::write(&log, "a\nsevere_internal_risks_agy\nsevere_internal_risks_agy\nsevere_internal_risks_agy\n")
            .unwrap();
        let mut b = BurnMonitor::default();
        let now = SystemTime::now();
        scan_logs(&mut b, &[folder.to_string_lossy().into_owned()], now);
        assert_eq!(b.risk_call_times.len(), 3);
        assert!(b.burst_at.is_some());
        // Nothing new: nothing read again.
        scan_logs(&mut b, &[folder.to_string_lossy().into_owned()], now);
        assert_eq!(b.risk_call_times.len(), 3);
    }

    #[test]
    fn off_turn_output_kinds() {
        let mut e = Event { kind: EventKind::ToolResult, ..Default::default() };
        assert!(off_turn_output(&e));
        e.background = true;
        assert!(!off_turn_output(&e));
        e.kind = EventKind::AgentDraft;
        assert!(off_turn_output(&e));
        e.kind = EventKind::Ref;
        assert!(!off_turn_output(&e));
    }
}
