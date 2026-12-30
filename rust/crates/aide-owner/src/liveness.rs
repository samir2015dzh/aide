//! Whether each machine is there, as the screens show it
//! next to its sessions' states (docs/session-states.md §3–4): when it was
//! last heard from, since when it cannot be read, and the times it was
//! lost.
//!
//! The replica brings each machine's liveness up to date
//! (`livenessLocked`, `keepLiveness`); the screens read it (`liveness`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_proto::aide::local::v1::{LostSpan as LocalLostSpan, Machine as LocalMachineView, StateLimits};
use buffa::MessageField;
use serde::{Deserialize, Serialize};

use crate::owner::{K_LOST_SPANS, Owner};
use crate::replica::{RepState, Sources, kick_locked, ts_of};

/// `livenessEvery` is how often the machines' liveness is brought up to
/// date: a heartbeat's time is this precise.
pub(crate) const LIVENESS_EVERY: Duration = Duration::from_secs(2);

/// `livenessBackground`: how often liveness is brought up to date while no
/// window looks (the notification area's state, notices).
pub(crate) const LIVENESS_BACKGROUND: Duration = Duration::from_secs(10);

/// Lost spans kept per machine: those of the last day, at most this many.
pub(crate) const LOST_SPANS_KEPT: usize = 20;
pub(crate) const LOST_SPANS_FOR: Duration = Duration::from_secs(24 * 3600);

/// `lostSpan`, as `kLostSpans` keeps it: {machine id: [{from, to}]}, in
/// JSON, times in RFC 3339; `to` left out while the span is open.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct LostSpan {
    #[serde(with = "rfc3339")]
    pub from: SystemTime,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rfc3339_opt")]
    pub to: Option<SystemTime>,
}

impl Owner {
    /// `relayUp` says whether this device holds its connection to the
    /// relay now.
    pub(crate) fn relay_up(&self) -> bool {
        self.state.lock().unwrap().client.as_ref().is_some_and(|c| !crate::relay::done(c))
    }

    /// `stateLimits` are the limits this device works sessions' states out
    /// with.
    pub(crate) fn state_limits(&self) -> StateLimits {
        StateLimits {
            lost_after_seconds: self.limits.lost_after.as_secs() as u32,
            stall_after_seconds: self.limits.stall_after.as_secs() as u32,
            ..Default::default()
        }
    }
}

impl Owner {
    /// `livenessLocked` brings the machines' liveness up to date at now: a
    /// machine is heard from while the relay holds its connection (it
    /// lists it online, and this device is connected to the relay to know)
    /// and following it has not failed. A machine not heard from for the
    /// lost limit opens a lost span, closed when it is heard from again.
    /// Tells the screens when a span opened or closed.
    pub(crate) fn liveness_locked(&self, st: &mut RepState, s: &Sources, relay_up: bool, now: SystemTime) {
        if !st.is_cur(s) {
            return;
        }
        let lost_after = self.limits.lost_after;
        let since = |a: SystemTime, b: SystemTime| a.duration_since(b).unwrap_or(Duration::ZERO);
        self.lost_spans_locked(st);
        let mut spans = st.spans.take().unwrap_or_default();
        let (mut changed, mut kick) = (false, false);
        let d = st.data_mut(s).expect("current");
        for (id, f) in d.feeds.iter_mut() {
            let heard = f.local || (relay_up && f.online && f.err.is_empty());
            let reachable = f.local || (relay_up && f.online && f.ready);
            if !heard && f.relay_seen.is_some() {
                // The relay knows better: it held the connection until it
                // found the machine gone, and says when it last heard from
                // it.
                f.heard_at = f.relay_seen;
            }
            let (last, was_heard) = (f.heard_at, f.heard);
            let lost = last.is_some_and(|l| since(now, l) >= lost_after);
            if heard {
                f.heard_at = Some(now);
            }
            if f.heard != heard {
                kick = true; // its heartbeat's time is shown, or no longer
            }
            f.heard = heard;
            if reachable {
                f.down_since = None;
            } else if f.down_since.is_none() {
                f.down_since = Some(now);
            }
            let list = spans.entry(id.clone()).or_default();
            let open = list.last().is_some_and(|x| x.to.is_none());
            if heard && open {
                list.last_mut().expect("open").to = Some(now);
                changed = true;
            } else if heard && !was_heard && lost {
                // Back just as it was found lost, between two looks: lost
                // all the same.
                list.push(LostSpan { from: last.expect("lost"), to: Some(now) });
                changed = true;
            } else if !heard && !open && lost {
                list.push(LostSpan { from: last.expect("lost"), to: None });
                changed = true;
            }
            if list.is_empty() {
                spans.remove(id);
            }
        }
        // A day's worth, of machines still listed.
        let settled = d.is_settled;
        spans.retain(|id, list| {
            if !d.feeds.contains_key(id) && settled {
                changed = true;
                return false;
            }
            let before = list.len();
            list.retain(|x| x.to.is_none_or(|to| since(now, to) <= LOST_SPANS_FOR));
            if list.len() > LOST_SPANS_KEPT {
                list.drain(..list.len() - LOST_SPANS_KEPT);
            }
            if list.len() != before {
                changed = true;
            }
            true
        });
        if changed {
            let sorted: std::collections::BTreeMap<_, _> = spans.iter().collect();
            if let Ok(b) = serde_json::to_vec(&sorted) {
                let _ = self.st.set(K_LOST_SPANS, &b);
            }
        }
        st.spans = Some(spans);
        if changed || kick {
            kick_locked(st);
        }
    }

    /// `lostSpansLocked`: the machines' lost spans, read from disk the
    /// first time.
    pub(crate) fn lost_spans_locked(&self, st: &mut RepState) {
        if st.spans.is_none() {
            let b = self.st.get_or_empty(K_LOST_SPANS);
            let spans: HashMap<String, Vec<LostSpan>> =
                if b.is_empty() { HashMap::new() } else { serde_json::from_slice(&b).unwrap_or_default() };
            st.spans = Some(spans);
        }
    }

    /// `liveness` sets, of each machine but this device's own, when it was
    /// last heard from (once it no longer is: a machine heard from now has
    /// none), since when it cannot be read, and its lost spans. A machine
    /// not followed since this device started has the relay's last seen.
    pub(crate) fn liveness(&self, machines: &mut [LocalMachineView]) {
        let mut st = self.rep.mu.lock().unwrap();
        self.lost_spans_locked(&mut st);
        let st = &*st;
        let spans = st.spans.as_ref().expect("read");
        let feeds = st.cur.as_ref().map(|(_, d)| &d.feeds);
        for m in machines.iter_mut() {
            if m.local {
                continue;
            }
            let f = feeds.and_then(|f| f.get(&m.machine_id));
            // Its heartbeat's time once it is not heard from: the relay's
            // last seen while it is offline; else as the last look found
            // it, or, if it went since (unreachable now, the look still to
            // come), when it was last heard.
            let mut heard = None;
            if let Some(f) = f
                && (!f.heard || !m.unreachable.is_empty())
            {
                heard = f.heard_at;
            }
            if !m.online
                && let Some(seen) = m.last_seen.as_option()
            {
                heard = Some(crate::replica::time_of(seen));
            }
            if let Some(h) = heard {
                m.heard_at = MessageField::some(ts_of(h));
            }
            if !m.unreachable.is_empty() {
                // just now, the look still to come
                let since = f.and_then(|f| f.down_since).unwrap_or_else(SystemTime::now);
                m.unreachable_since = MessageField::some(ts_of(since));
            }
            for x in spans.get(&m.machine_id).into_iter().flatten() {
                m.lost_spans.push(LocalLostSpan {
                    from: MessageField::some(ts_of(x.from)),
                    to: x.to.map(|t| MessageField::some(ts_of(t))).unwrap_or_default(),
                    ..Default::default()
                });
            }
        }
    }

    /// `keepLiveness` brings the machines' liveness up to date every
    /// `LIVENESS_EVERY` while s runs and a window looks, else every
    /// `LIVENESS_BACKGROUND`, and at once when a window comes
    /// (docs/resident.md §4). By the wall clock, which goes on while the
    /// computer sleeps (工单 #239 O-L07): SystemTime is.
    pub(crate) async fn keep_liveness(self: Arc<Self>, s: Arc<Sources>) {
        loop {
            let up = self.relay_up();
            {
                let mut st = self.rep.mu.lock().unwrap();
                self.liveness_locked(&mut st, &s, up, SystemTime::now());
            }
            let (looking, arrived) = crate::localapi::window_looking();
            let wait = if looking { LIVENESS_EVERY } else { LIVENESS_BACKGROUND };
            let arrived = async {
                match arrived {
                    Some(mut rx) => {
                        let _ = rx.changed().await;
                    }
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                _ = s.ctx.cancelled() => return,
                _ = tokio::time::sleep(wait) => {}
                _ = arrived => {}
            }
        }
    }
}

/// Go's time.Time in JSON: RFC 3339 with nanoseconds, trailing zeros cut
/// (`time.RFC3339Nano`), in UTC as this device writes it.
mod rfc3339 {
    use std::time::SystemTime;

    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(t: &SystemTime, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::format(*t))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<SystemTime, D::Error> {
        let s = String::deserialize(d)?;
        super::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("parsing time {s:?}")))
    }
}

mod rfc3339_opt {
    use std::time::SystemTime;

    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(t: &Option<SystemTime>, s: S) -> Result<S::Ok, S::Error> {
        match t {
            Some(t) => s.serialize_str(&super::format(*t)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<SystemTime>, D::Error> {
        let s = Option::<String>::deserialize(d)?;
        match s {
            None => Ok(None),
            // Go's zero time reads as none (omitzero leaves it out).
            Some(s) if s == "0001-01-01T00:00:00Z" => Ok(None),
            Some(s) => {
                super::parse(&s).map(Some).ok_or_else(|| serde::de::Error::custom(format!("parsing time {s:?}")))
            }
        }
    }
}

/// `t.Format(time.RFC3339Nano)` in UTC.
pub(crate) fn format(t: SystemTime) -> String {
    let d = t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let (y, mo, da) = civil(secs.div_euclid(86400));
    let rem = secs.rem_euclid(86400);
    let mut out = format!("{y:04}-{mo:02}-{da:02}T{:02}:{:02}:{:02}", rem / 3600, rem / 60 % 60, rem % 60);
    let ns = d.subsec_nanos();
    if ns != 0 {
        let mut f = format!("{ns:09}");
        while f.ends_with('0') {
            f.pop();
        }
        out.push('.');
        out.push_str(&f);
    }
    out.push('Z');
    out
}

/// RFC 3339 (any offset, any fraction) as Go's time.Parse reads it.
pub(crate) fn parse(s: &str) -> Option<SystemTime> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (num(0..4)?, num(5..7)?, num(8..10)?, num(11..13)?, num(14..16)?, num(17..19)?);
    let mut i = 19;
    let mut nanos: i64 = 0;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let frac = &s[start..i];
        if frac.is_empty() {
            return None;
        }
        let digits: String = frac.chars().take(9).collect();
        nanos = format!("{digits:0<9}").parse().ok()?;
    }
    let off = match &s[i..] {
        "Z" => 0,
        o if o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) && o.as_bytes()[3] == b':' => {
            let v = o[1..3].parse::<i64>().ok()? * 3600 + o[4..6].parse::<i64>().ok()? * 60;
            if o.starts_with('-') { -v } else { v }
        }
        _ => return None,
    };
    let days = days_from_civil(y, mo, d);
    let secs = days * 86400 + h * 3600 + mi * 60 + se - off;
    if secs < 0 {
        return None;
    }
    Some(SystemTime::UNIX_EPOCH + Duration::new(secs as u64, nanos as u32))
}

/// Days since 1970-01-01 to (year, month, day).
fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_as_go_writes_them() {
        let t = SystemTime::UNIX_EPOCH + Duration::new(1_767_225_600, 120_000_000);
        assert_eq!(format(t), "2026-01-01T00:00:00.12Z");
        assert_eq!(parse("2026-01-01T00:00:00.12Z"), Some(t));
        assert_eq!(parse("2026-01-01T08:00:00.12+08:00"), Some(t));
        assert_eq!(parse("2026-01-01T08:00:00+0é:0"), None);
        assert_eq!(format(SystemTime::UNIX_EPOCH + Duration::from_secs(951_782_400)), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn spans_as_go_keeps_them() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_767_225_600);
        let mut m = std::collections::BTreeMap::new();
        m.insert(
            "m1",
            vec![LostSpan { from: t, to: Some(t + Duration::from_secs(30)) }, LostSpan { from: t, to: None }],
        );
        let b = serde_json::to_string(&m).unwrap();
        assert_eq!(
            b,
            r#"{"m1":[{"from":"2026-01-01T00:00:00Z","to":"2026-01-01T00:00:30Z"},{"from":"2026-01-01T00:00:00Z"}]}"#
        );
        let back: std::collections::BTreeMap<String, Vec<LostSpan>> = serde_json::from_str(&b).unwrap();
        assert_eq!(back["m1"], m["m1"]);
    }

    /// TestLiveness: a machine heard from, gone silent past the lost
    /// limit, and back: its heartbeat stops when it goes, a lost span opens
    /// from then once the limit passes and closes when it is back, and the
    /// span outlives a restart.
    #[tokio::test]
    async fn liveness_of_a_machine() {
        use crate::replica::{Feed, SrcData, test_sources, time_of};
        use buffa::message_field::ProtoBox;
        use buffa_types::google::protobuf::Timestamp;
        fn at<P: ProtoBox<Timestamp>>(t: &MessageField<Timestamp, P>) -> Option<SystemTime> {
            t.as_option().map(time_of)
        }
        let dir = tempfile::tempdir().unwrap();
        let dev = crate::profiles::Device::open(crate::owner::Config::new(dir.path())).unwrap();
        let o = dev.owner();
        let mut d = SrcData { is_settled: true, ..Default::default() };
        d.feeds.insert("m_1".into(), Feed { name: "vps-1".into(), online: true, ready: true, ..Default::default() });
        d.feeds.insert("m_local".into(), Feed { local: true, online: true, ready: true, ..Default::default() });
        let s = test_sources(&o, d);
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_795_089_600); // 2026-11-19T12:00:00Z
        let set = |id: &str, f: &dyn Fn(&mut Feed)| {
            let mut st = o.rep.mu.lock().unwrap();
            f(st.data_mut(&s).unwrap().feeds.get_mut(id).unwrap());
        };
        let look = |at: Duration, relay_up: bool| {
            let online = {
                let mut st = o.rep.mu.lock().unwrap();
                o.liveness_locked(&mut st, &s, relay_up, t0 + at);
                st.data(&s).unwrap().feeds["m_1"].online
            };
            let mut m = vec![LocalMachineView {
                machine_id: "m_1".into(),
                online,
                unreachable: if online { String::new() } else { "offline".into() },
                ..Default::default()
            }];
            o.liveness(&mut m);
            m.pop().unwrap()
        };

        let m = look(Duration::ZERO, true);
        assert!(
            m.heard_at.is_unset() && m.unreachable_since.is_unset() && m.lost_spans.is_empty(),
            "heard from now: {m:?}"
        );
        set("m_1", &|f| (f.online, f.ready) = (false, false));
        let m = look(Duration::from_secs(2), true);
        assert_eq!(at(&m.heard_at), Some(t0), "gone: heard at t0");
        assert_eq!(at(&m.unreachable_since), Some(t0 + Duration::from_secs(2)), "gone: unreachable since t0+2s");
        assert!(m.lost_spans.is_empty(), "not lost yet");
        let m = look(o.limits.lost_after, true);
        assert_eq!(m.lost_spans.len(), 1, "past the lost limit, a span: {m:?}");
        assert_eq!(at(&m.lost_spans[0].from), Some(t0));
        assert!(m.lost_spans[0].to.is_unset(), "the span is open");
        set("m_1", &|f| (f.online, f.ready) = (true, true));
        let m = look(Duration::from_secs(600), true);
        assert!(m.heard_at.is_unset() && m.unreachable_since.is_unset(), "back: {m:?}");
        assert_eq!(m.lost_spans.len(), 1);
        assert_eq!(at(&m.lost_spans[0].to), Some(t0 + Duration::from_secs(600)), "back: the span closed");

        // This device loses the relay: the machine is no longer heard
        // from, though the relay last listed it online.
        let m = look(Duration::from_secs(660), false);
        assert_eq!(at(&m.heard_at), Some(t0 + Duration::from_secs(600)), "no relay: heard at the last look with it");
        look(Duration::from_secs(720), false);

        // Gone and back between two looks, silent past the lost limit by
        // the relay's last heard: lost all the same, a closed span.
        {
            let mut st = o.rep.mu.lock().unwrap();
            let feeds = &mut st.data_mut(&s).unwrap().feeds;
            feeds.insert("m_2".into(), Feed { name: "vps-2".into(), online: true, ready: true, ..Default::default() });
            feeds.get_mut("m_1").unwrap().online = false; // m_1 stays gone meanwhile
        }
        let t1 = t0 + Duration::from_secs(780);
        {
            let mut st = o.rep.mu.lock().unwrap();
            o.liveness_locked(&mut st, &s, true, t1);
            let g = st.data_mut(&s).unwrap().feeds.get_mut("m_2").unwrap();
            (g.online, g.ready, g.relay_seen) = (false, false, Some(t1 - Duration::from_secs(5)));
            o.liveness_locked(&mut st, &s, true, t1 + Duration::from_secs(20));
            let g = st.data_mut(&s).unwrap().feeds.get_mut("m_2").unwrap();
            (g.online, g.ready, g.relay_seen) = (true, true, None);
            o.liveness_locked(&mut st, &s, true, t1 + Duration::from_secs(26));
            let got = &st.spans.as_ref().unwrap()["m_2"];
            assert_eq!(
                got,
                &vec![LostSpan { from: t1 - Duration::from_secs(5), to: Some(t1 + Duration::from_secs(26)) }],
                "back between looks"
            );
        }
        o.rep.pause();
        dev.close();

        let dev2 = crate::profiles::Device::open(crate::owner::Config::new(dir.path())).unwrap();
        let mut m = vec![LocalMachineView {
            machine_id: "m_1".into(),
            last_seen: MessageField::some(ts_of(t0)),
            ..Default::default()
        }];
        dev2.owner().liveness(&mut m);
        let m = &m[0];
        assert_eq!(m.lost_spans.len(), 2, "after a restart: both spans: {m:?}");
        assert!(m.lost_spans[1].to.is_unset(), "the second open");
        assert_eq!(at(&m.heard_at), Some(t0), "heard as the relay last saw it");
        dev2.close();
    }
}
