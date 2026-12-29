//! usage (usage.go): the Claude plan usage read on each machine, for the
//! scheduler to pace work by. The token it is read from never leaves the
//! machine; only the windows and when they reset are reported.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use aide_proto::aide::machine::v1::{ClaudeUsage, GetInfoRequest, MachineStatus};
use buffa_types::google::protobuf::Timestamp;

use crate::app::{App, ids, offline_json, offline_of, target_machines, warm_targets};
use crate::cmd_projects::{unix_ms, usage_json};
use crate::cmd_session::fan_err;
use crate::errors::{Failure, Result};
use crate::flags::Parsed;
use crate::json::Json;
use crate::obj;

/// A machine and what it read, none where it has no Claude Code.
struct Row {
    machine: String,
    machine_id: String,
    usage: Option<ClaudeUsage>,
}

/// What each machine said, by its id: its name and its status.
type Said = HashMap<String, (String, Option<MachineStatus>)>;

pub(crate) async fn usage(a: &mut App, p: &Parsed) -> Result<()> {
    let flag = p.str("machine");
    let (c, machines) = a.connect(warm_targets(&flag)).await?;
    let r = async {
        let machines = target_machines(machines, &flag)?;
        let got: Arc<Mutex<Said>> = Arc::default();
        let g2 = got.clone();
        let errs = c
            .fan_out(&ids(&machines), move |n| {
                let got = g2.clone();
                async move {
                    let info = n.info().get_info(GetInfoRequest::default()).await.map_err(fan_err)?.into_owned();
                    let st = info.status.as_option().cloned();
                    got.lock().unwrap().insert(n.machine_id.clone(), (n.name.clone(), st));
                    Ok(())
                }
            })
            .await;
        let errs: HashMap<String, String> = errs.into_iter().map(|(k, v)| (k, v.to_string())).collect();
        let got = got.lock().unwrap();
        let mut rows = Vec::new();
        for m in &machines {
            let Some((name, st)) = got.get(&m.id) else { continue };
            let claude = st.as_ref().and_then(|st| st.agents.iter().find(|ag| ag.name == "claude"));
            rows.push(Row {
                machine: if name.is_empty() { m.name.clone() } else { name.clone() },
                machine_id: m.id.clone(),
                usage: claude.and_then(|ag| ag.usage.as_option().cloned()),
            });
        }
        Ok::<_, Failure>((rows, offline_of(&machines, &errs)))
    }
    .await;
    c.close();
    let (rows, offline) = r?;
    if !a.text() {
        let rows = rows
            .iter()
            .map(|r| obj! {"machine" => &r.machine, "machine_id" => &r.machine_id, "usage" => r.usage.as_ref().map(usage_json)})
            .collect();
        return a.report(None, vec![("usage".into(), Json::Arr(rows)), ("offline".into(), offline_json(&offline))]);
    }
    if rows.is_empty() && offline.is_empty() {
        a.say("no machine to read Claude usage on");
        return Ok(());
    }
    let mut table = "MACHINE\tWINDOW\tUSED\tRESETS\tNOTE\n".to_string();
    table.extend(rows.iter().map(|r| usage_rows(&r.machine, r.usage.as_ref())));
    table.extend(offline.iter().map(|m| format!("{}\t-\t-\t-\toffline: {}\n", m.machine, m.text())));
    a.table(&table);
    Ok(())
}

/// printUsageRow.
fn usage_rows(machine: &str, u: Option<&ClaudeUsage>) -> String {
    let none = |note: String| format!("{machine}\t-\t-\t-\t{note}\n");
    let Some(u) = u else { return none("no Claude Code".into()) };
    let mut note = if u.stale { "stale".to_string() } else { String::new() };
    if !u.renew.is_empty() {
        note = join_note(&note, &format!("renew={}", u.renew));
    }
    if !u.unavailable.is_empty() {
        let mut why = format!("read-fail: {}", u.unavailable);
        if !u.detail.is_empty() {
            why += &format!(" ({})", u.detail);
        }
        return none(join_note(&why, &note));
    }
    if u.stale && !u.detail.is_empty() {
        note = join_note(&note, &format!("last refresh: {}", u.detail));
    }
    if u.windows.is_empty() {
        return none(join_note("no windows", &note));
    }
    let mut rows = String::new();
    for (i, w) in u.windows.iter().enumerate() {
        // The machine's windows are grouped under one name.
        let (name, note) = if i == 0 { (machine, note.as_str()) } else { ("", "") };
        // %.0f rounds a half to the even, as Rust's {:.0} does.
        let resets = reset_text(w.resets_at.as_option());
        rows += &format!("{name}\t{}\t{:.0}%\t{resets}\t{note}\n", w.key, w.utilization);
    }
    rows
}

fn join_note(a: &str, b: &str) -> String {
    match (a, b) {
        ("", s) | (s, "") => s.into(),
        _ => format!("{a}; {b}"),
    }
}

fn reset_text(at: Option<&Timestamp>) -> String {
    let at = at.map(unix_ms).unwrap_or(0);
    if at == 0 {
        return "-".into();
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
    match (at - now) / 1000 {
        s if at <= now || s < 0 => "due".into(),
        s if s < 3600 => format!("in {}m", s / 60),
        s => format!("in {}h{}m", s / 3600, s / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    use aide_proto::aide::machine::v1::UsageWindow as Window;

    use super::*;

    #[test]
    fn rows() {
        let w = |key: &str, utilization| Window { key: key.into(), utilization, ..Default::default() };
        let u = ClaudeUsage {
            windows: vec![w("five_hour", 42.5), w("seven_day", 7.0)],
            stale: true,
            detail: "x".into(),
            ..Default::default()
        };
        assert_eq!(
            usage_rows("mac", Some(&u)),
            "mac\tfive_hour\t42%\t-\tstale; last refresh: x\n\tseven_day\t7%\t-\t\n"
        );
        let u = ClaudeUsage {
            unavailable: "no_token".into(),
            renew: "failed".into(),
            detail: "gone".into(),
            ..Default::default()
        };
        assert_eq!(usage_rows("mac", Some(&u)), "mac\t-\t-\t-\tread-fail: no_token (gone); renew=failed\n");
        assert_eq!(usage_rows("mac", None), "mac\t-\t-\t-\tno Claude Code\n");
    }
}
