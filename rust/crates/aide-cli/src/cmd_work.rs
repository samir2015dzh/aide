//! work (work.go, docs/her-team.md §6.3): what the coding agents did over
//! the last days, from each reachable machine's work counts (PullWork,
//! docs/work-stats.md), added up here as an owner device's QueryWork does.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::{PullWorkRequest, PullWorkResponse, WorkHour, WorkKey, WorkSession};
use aide_proto::aide::session::v1::SessionStatus;
use jiff::tz::TimeZone;

use crate::app::{App, ids, messages, offline_json, offline_of, target_machines, warm_targets};
use crate::cmd_message::contact_views;
use crate::cmd_session::fan_err;
use crate::errors::{EXIT_USAGE, Failure, Result};
use crate::flags::{Parsed, go_quote};
use crate::json::Json;
use crate::text::js;
use crate::zone::{self, Bound};
use crate::{godur, gotime, obj};

/// How many days a `work` range may cover.
const MAX_WORK_DAYS: i64 = 31;

pub(crate) async fn work(a: &mut App, p: &Parsed) -> Result<()> {
    let (flag, tz, days) = (p.str("machine"), p.str("time-zone"), p.int("days"));
    let usage = |msg: String| Failure::exit(EXIT_USAGE, "usage", msg);
    if !(1..=MAX_WORK_DAYS).contains(&days) {
        return Err(usage(format!("--days must be 1 to {MAX_WORK_DAYS}")));
    }
    let Some(loc) = zone::zone(&tz) else {
        return Err(usage(format!(
            "--time-zone {}: not a time zone (an IANA name such as Asia/Shanghai)",
            go_quote(&tz)
        )));
    };
    let first = first_day(SystemTime::now(), &loc, days);
    let name = if tz.is_empty() { "UTC" } else { &tz };
    let (buckets, whole) = zone::buckets(name, &first, days, days == 1).map_err(usage)?;
    let (c, machines) = a.connect(warm_targets(&flag)).await?;
    let r = async {
        let machines = target_machines(machines, &flag)?;
        let got: Arc<Mutex<Vec<MachineWork>>> = Arc::default();
        let g2 = got.clone();
        let from_hour = zone::hour(whole.from);
        let errs = c
            .fan_out(&ids(&machines), move |n| {
                let got = g2.clone();
                async move {
                    let info = n.info();
                    let pull = |req| async { info.pull_work(req).await.map(|r| r.into_owned()).map_err(fan_err) };
                    let w = pull_work(pull, from_hour).await?;
                    got.lock().unwrap().push(w);
                    Ok(())
                }
            })
            .await;
        let errs: HashMap<String, String> = errs.into_iter().map(|(k, v)| (k, v.to_string())).collect();
        let mut names = HashMap::new();
        if let Ok(ms) = messages(&c).await
            && let Ok(list) = contact_views(a, &ms).await
        {
            names.extend(list.iter().map(|x| (js(x, "address").to_string(), js(x, "name").to_string())));
        }
        let got = std::mem::take(&mut *got.lock().unwrap());
        Ok::<_, Failure>((got, names, offline_of(&machines, &errs)))
    }
    .await;
    c.close();
    let (got, names, offline) = r?;
    let w = Work {
        from: rfc3339(whole.from, &loc),
        to: rfc3339(whole.to, &loc),
        days,
        counted: count_work(&got, &buckets, whole, &names, &a.l().g.client_id),
    };
    if !a.text() {
        return a.report(None, vec![("work".into(), w.json()), ("offline".into(), offline_json(&offline))]);
    }
    w.print(a);
    for m in &offline {
        a.say(format!("offline: {} ({}); its work is not counted", m.machine, m.text()));
    }
    Ok(())
}

/// The date days-1 days before now's in loc.
fn first_day(now: SystemTime, loc: &TimeZone, days: i64) -> String {
    let (s, _) = gotime::unix(now);
    let today = jiff::Timestamp::from_second(s).unwrap_or_default().to_zoned(loc.clone()).date();
    today.saturating_sub(jiff::Span::new().days(days - 1)).to_string()
}

/// When quarter q begins, in loc, as RFC 3339.
fn rfc3339(q: i64, loc: &TimeZone) -> String {
    let t = gotime::from_unix(zone::quarter_start(q), 0);
    let s = zone::strf(t, loc, "%Y-%m-%dT%H:%M:%S%:z");
    match s.strip_suffix("+00:00") {
        Some(s) => format!("{s}Z"),
        None => s,
    }
}

/// machineWork: one machine's counts, as its pages left them: each hour as
/// last sent, keys and sessions by their numbers.
#[derive(Default)]
struct MachineWork {
    keys: HashMap<u32, WorkKey>,
    sessions: HashMap<u32, WorkSession>,
    hours: BTreeMap<i64, WorkHour>,
}

/// pullWork reads a machine's counts from from_hour on, page by page.
async fn pull_work<F, E>(
    mut pull: impl FnMut(PullWorkRequest) -> F,
    from_hour: i64,
) -> std::result::Result<MachineWork, E>
where
    F: Future<Output = std::result::Result<PullWorkResponse, E>>,
{
    let mut w = MachineWork::default();
    let mut req = PullWorkRequest { from_hour, ..Default::default() };
    loop {
        let held = req.store.clone();
        let page = pull(req).await?;
        req = PullWorkRequest { store: page.store.clone(), after: page.seq, ..Default::default() };
        let more = page.more;
        w.apply(page, &held);
        if !more {
            return Ok(w);
        }
    }
}

impl MachineWork {
    /// Takes one page; a store other than held means the machine counted
    /// anew, and what was held goes.
    fn apply(&mut self, page: PullWorkResponse, held: &[u8]) {
        if page.store != held {
            *self = MachineWork::default();
        }
        self.keys.extend(page.keys.into_iter().map(|k| (k.key, k)));
        self.sessions.extend(page.sessions.into_iter().map(|s| (s.session, s)));
        self.hours.extend(page.hours.into_iter().map(|h| (h.hour, h)));
    }
}

/// workCounts.
#[derive(Clone, Default)]
struct Counts {
    sessions: u32,
    done: u32,
    turns: u32,
    failed_turns: u32,
    input_tokens: u64,
    output_tokens: u64,
    busy_seconds: u64,
}

impl Counts {
    fn put(&self, o: &mut Json) {
        o.push("sessions", self.sessions);
        o.push("done", self.done);
        o.push("turns", self.turns);
        o.push("failed_turns", self.failed_turns);
        o.push("input_tokens", self.input_tokens);
        o.push("output_tokens", self.output_tokens);
        o.push("busy_seconds", self.busy_seconds);
    }

    fn cells(&self) -> String {
        format!("{}\t{}\t{}\t{}", self.sessions, self.done, self.turns, self.failed_turns)
    }
}

/// What a range's counts add up to: by who started a session, and by who
/// asked for a turn (a client's id, or "owner").
#[derive(Default)]
struct Counted {
    all: Counts,
    /// The sessions at work in each hour (one day) or day.
    buckets: Vec<u32>,
    by_agent: Vec<(String, Counts)>,
    by_client: Vec<Client>,
}

struct Client {
    client: String,
    name: String,
    you: bool,
    counts: Counts,
}

/// The document's `work`.
struct Work {
    from: String,
    to: String,
    days: i64,
    counted: Counted,
}

/// countWork adds up the machines' counts over whole and each bucket:
/// sessions at work (each once) by who started them, turns by who asked for
/// them (docs/work-stats.md §7). names are the clients' names; me is the
/// client running the command.
fn count_work(
    ms: &[MachineWork],
    buckets: &[Bound],
    whole: Bound,
    names: &HashMap<String, String>,
    me: &str,
) -> Counted {
    let mut out = Counted { buckets: vec![0; buckets.len()], ..Default::default() };
    let mut in_bucket = HashSet::new();
    let mut seen = HashSet::new();
    let (mut agents, mut clients) = (BTreeMap::<String, Counts>::new(), BTreeMap::<String, Counts>::new());
    for (i, m) in ms.iter().enumerate() {
        let key = |k: u32| m.keys.get(&k).map(|k| (k.agent.clone(), k.client.clone())).unwrap_or_default();
        for h in m.hours.values() {
            let quarter = |q: u32| Some(h.hour * 4 + i64::from(q)).filter(|q| (whole.from..whole.to).contains(q));
            for p in &h.presence {
                let Some(q) = quarter(p.quarter) else { continue };
                let s = (i, p.session);
                if let Some(b) = buckets.iter().position(|b| (b.from..b.to).contains(&q))
                    && in_bucket.insert((b, s))
                {
                    out.buckets[b] += 1;
                }
                if !seen.insert(s) {
                    continue;
                }
                let done = m.sessions.get(&p.session).is_some_and(session_done);
                let (agent, client) = key(p.key);
                for c in [&mut out.all, agents.entry(agent).or_default(), clients.entry(client).or_default()] {
                    c.sessions += 1;
                    c.done += u32::from(done);
                }
            }
            for x in &h.measures {
                if quarter(x.quarter).is_none() {
                    continue;
                }
                let (agent, client) = key(x.key);
                for c in [&mut out.all, agents.entry(agent).or_default(), clients.entry(client).or_default()] {
                    c.turns += x.turns;
                    c.failed_turns += x.failed_turns;
                    c.input_tokens += x.input_tokens;
                    c.output_tokens += x.output_tokens;
                    c.busy_seconds += u64::from(x.busy_seconds);
                }
            }
        }
    }
    // The most sessions first, then the most turns, then by name, as the
    // maps have them.
    let busier = |c: &Counts| (std::cmp::Reverse(c.sessions), std::cmp::Reverse(c.turns));
    out.by_agent = agents.into_iter().collect();
    out.by_agent.sort_by_key(|(_, c)| busier(c));
    out.by_client = clients
        .into_iter()
        .map(|(client, counts)| Client {
            name: names.get(&client).cloned().unwrap_or_default(),
            you: client == me,
            client,
            counts,
        })
        .collect();
    out.by_client.sort_by_key(|c| busier(&c.counts));
    out
}

/// sessionDone: idle after a good turn, or archived, now.
fn session_done(s: &WorkSession) -> bool {
    let st = s.status.to_i32();
    st == SessionStatus::SESSION_STATUS_ARCHIVED as i32 || st == SessionStatus::SESSION_STATUS_IDLE as i32 && !s.failed
}

impl Work {
    fn json(&self) -> Json {
        let c = &self.counted;
        let mut o = obj! {"from" => &self.from, "to" => &self.to, "days" => self.days};
        c.all.put(&mut o);
        o.push("buckets", c.buckets.clone());
        let agents = c.by_agent.iter().map(|(agent, counts)| {
            let mut o = obj! {"agent" => agent};
            counts.put(&mut o);
            o
        });
        o.push("by_agent", Json::Arr(agents.collect()));
        let clients = c.by_client.iter().map(|c| {
            let mut o = obj! {"client" => &c.client, "name" => &c.name, "you" => c.you};
            c.counts.put(&mut o);
            o
        });
        o.push("by_client", Json::Arr(clients.collect()));
        o
    }

    /// printWork.
    fn print(&self, a: &App) {
        let c = &self.counted;
        let x = &c.all;
        a.say(format!(
            "{} to {}: {} sessions, {} done, {} turns ({} failed), {} tokens in, {} out, {} busy",
            self.from,
            self.to,
            x.sessions,
            x.done,
            x.turns,
            x.failed_turns,
            x.input_tokens,
            x.output_tokens,
            godur::format(Duration::from_secs(x.busy_seconds).as_nanos() as i64),
        ));
        if c.by_agent.is_empty() {
            return;
        }
        let mut rows = "AGENT\tSESSIONS\tDONE\tTURNS\tFAILED\n".to_string();
        rows.extend(c.by_agent.iter().map(|(agent, c)| format!("{agent}\t{}\n", c.cells())));
        rows += "\nSENT BY\tSESSIONS\tDONE\tTURNS\tFAILED\n";
        for c in &c.by_client {
            let name = if c.name.is_empty() { &c.client } else { &c.name };
            rows += &format!("{name}{}\t{}\n", if c.you { " (you)" } else { "" }, c.counts.cells());
        }
        a.table(&rows);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use aide_proto::aide::machine::v1::{WorkMeasure, WorkPresence};
    use buffa::EnumValue;

    use super::*;

    fn key(key: u32, client: &str, agent: &str) -> WorkKey {
        WorkKey { key, client: client.into(), agent: agent.into(), ..Default::default() }
    }

    fn session(session: u32, key: u32, status: SessionStatus) -> WorkSession {
        WorkSession { session, key, status: EnumValue::from(status), ..Default::default() }
    }

    fn at(quarter: u32, key: u32, session: u32) -> WorkPresence {
        WorkPresence { quarter, key, session, ..Default::default() }
    }

    fn hour(hour: i64, presence: Vec<WorkPresence>, measures: Vec<WorkMeasure>) -> WorkHour {
        WorkHour { hour, presence, measures, ..Default::default() }
    }

    fn page(store: &str, seq: u64, more: bool) -> PullWorkResponse {
        PullWorkResponse { store: store.into(), seq, more, ..Default::default() }
    }

    async fn pulled(mut pages: Vec<PullWorkResponse>) -> (MachineWork, Vec<PullWorkRequest>) {
        pages.reverse();
        let (pages, asked) = (Mutex::new(pages), Mutex::new(Vec::new()));
        let pull = |req| {
            asked.lock().unwrap().push(req);
            std::future::ready(Ok::<_, ()>(pages.lock().unwrap().pop().unwrap()))
        };
        let w = pull_work(pull, 1000).await.unwrap();
        (w, asked.into_inner().unwrap())
    }

    /// TestCountWork: a range of two hours from hour 1000: what two machines
    /// counted, page by page, adds up by agent and by who sent the work; a
    /// session in both hours counts once in all, and in each hour's bucket;
    /// what is outside the range is not counted; a page under a new store
    /// replaces what came before.
    #[tokio::test]
    async fn counts() {
        use SessionStatus::*;
        let mac = vec![
            PullWorkResponse {
                keys: vec![key(1, "c_her", "claude")],
                sessions: vec![session(9, 1, SESSION_STATUS_IDLE)],
                hours: vec![hour(1000, vec![at(0, 1, 9)], vec![])],
                ..page("a", 1, true)
            },
            // The machine counted anew: the first page goes.
            PullWorkResponse {
                keys: vec![key(1, "c_her", "claude"), key(2, "c_grok", "codex")],
                sessions: vec![session(1, 1, SESSION_STATUS_IDLE), session(2, 2, SESSION_STATUS_RUNNING)],
                ..page("b", 5, true)
            },
            PullWorkResponse {
                sessions: vec![WorkSession { failed: true, ..session(3, 2, SESSION_STATUS_IDLE) }],
                hours: vec![
                    hour(999, vec![at(3, 2, 3)], vec![]), // before the range
                    hour(
                        1000,
                        vec![at(1, 1, 1), at(2, 2, 2)],
                        vec![
                            WorkMeasure {
                                quarter: 1,
                                key: 1,
                                turns: 2,
                                input_tokens: 100,
                                output_tokens: 10,
                                busy_seconds: 60,
                                ..Default::default()
                            },
                            // Her asked for a turn in Grok's session.
                            WorkMeasure {
                                quarter: 2,
                                key: 1,
                                turns: 1,
                                failed_turns: 1,
                                busy_seconds: 30,
                                ..Default::default()
                            },
                        ],
                    ),
                    hour(1001, vec![at(0, 1, 1)], vec![]),
                ],
                ..page("b", 6, false)
            },
        ];
        let mini = vec![PullWorkResponse {
            keys: vec![key(1, "owner", "claude")],
            sessions: vec![session(1, 1, SESSION_STATUS_ARCHIVED)],
            hours: vec![hour(
                1001,
                vec![at(3, 1, 1)],
                vec![WorkMeasure { quarter: 3, key: 1, turns: 1, output_tokens: 5, ..Default::default() }],
            )],
            ..page("c", 2, false)
        }];
        let (mac, asked) = pulled(mac).await;
        assert_eq!(asked.len(), 3);
        assert_eq!((asked[0].from_hour, asked[0].after), (1000, 0));
        assert_eq!((asked[2].store.as_slice(), asked[2].after), (&b"b"[..], 5));
        let (mini, _) = pulled(mini).await;
        let (whole, hours) =
            (Bound { from: 4000, to: 4008 }, [Bound { from: 4000, to: 4004 }, Bound { from: 4004, to: 4008 }]);
        let names = HashMap::from([("c_grok".to_string(), "Grok".to_string())]);
        let w = count_work(&[mac, mini], &hours, whole, &names, "c_her");
        let show =
            |c: &Counts| (c.sessions, c.done, c.turns, c.failed_turns, c.input_tokens, c.output_tokens, c.busy_seconds);
        assert_eq!(show(&w.all), (3, 2, 4, 1, 100, 15, 90));
        assert_eq!(w.buckets, [2, 2]);
        let agents: Vec<_> = w.by_agent.iter().map(|(n, c)| (n.as_str(), c.sessions, c.done, c.turns)).collect();
        assert_eq!(agents, [("claude", 2, 2, 4), ("codex", 1, 0, 0)]);
        let clients: Vec<_> = w
            .by_client
            .iter()
            .map(|c| (c.client.as_str(), c.name.as_str(), c.you, c.counts.sessions, c.counts.turns))
            .collect();
        assert_eq!(clients, [("c_her", "", true, 1, 3), ("owner", "", false, 1, 1), ("c_grok", "Grok", false, 1, 0)]);
    }

    #[test]
    fn days_of_the_range() {
        let loc = zone::zone("Asia/Shanghai").unwrap();
        let now = gotime::from_unix(1_767_225_600, 0); // 2026-01-01 08:00 there
        assert_eq!(first_day(now, &loc, 1), "2026-01-01");
        assert_eq!(first_day(now, &loc, 7), "2025-12-26");
        let q = zone::quarter(1_767_225_600);
        assert_eq!(rfc3339(q, &loc), "2026-01-01T08:00:00+08:00");
        assert_eq!(rfc3339(q, &TimeZone::UTC), "2026-01-01T00:00:00Z");
    }
}
