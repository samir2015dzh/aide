//! project list and agent list (projects.go, agent.go).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use aide_peer::Client;
use aide_proto::aide::machine::v1::{
    AgentStatus, ClaudeUsage, GetInfoRequest, ListProjectsRequest, MachineStatus, Project,
};

use crate::app::{App, MachineRef, ids, offline_json, offline_of, target_machines, warm_targets};
use crate::cmd_session::fan_err;
use crate::errors::Result;
use crate::flags::Parsed;
use crate::json::Json;
use crate::obj;
use crate::text::js;

/// workspaceName: the CLI spelling of a project's workspace mode.
pub(crate) fn workspace_name(w: i32) -> &'static str {
    if w == aide_identity::pb::Workspace::WORKSPACE_IN_PLACE as i32 { "in_place" } else { "worktree" }
}

/// mayRun: whether this client may run the agent.
pub(crate) fn may_run(a: &App, ag: &AgentStatus) -> bool {
    ag.available && (ag.logged_in || ag.login_unconfirmed) && aide_identity::allows(&a.l().g.agents, &ag.name)
}

/// A project this client can work in.
pub(crate) struct Place {
    pub project: String,
    pub machine_id: String,
    pub project_id: String,
    pub json: Json,
    /// How many sessions run on its machine, and how many may.
    running: u32,
    max: u32,
}

impl Place {
    /// Its row of `project list`.
    fn row(&self) -> String {
        let v = &self.json;
        let mut workspace = match js(v, "workspace") {
            "in_place" => "in place".to_string(),
            _ => format!("worktree from {}", js(v, "base")),
        };
        if let Some(Json::Uint(n @ 1..)) = v.get("active_sessions") {
            workspace += &format!(" · {n} active");
        }
        let os = js(v, "platform").split('/').next().unwrap_or_default();
        let agents: Vec<&str> =
            v.get("agents").map(Json::items).unwrap_or_default().iter().map(|g| js(g, "name")).collect();
        let state = match js(v, "state") {
            "paused" => "paused by the owner".to_string(),
            "full" => format!("full ({}/{} sessions)", self.running, self.max),
            "no_agent" => "no coding agent this client may run".into(),
            s => s.into(),
        };
        format!(
            "{}\t{workspace}\t{os}\t{}\t{state}\t{}\n",
            self.project,
            or(&agents.join(", "), "-"),
            js(v, "description")
        )
    }
}

/// listPlaces: the projects of the machines, each machine asked at once.
pub(crate) async fn list_places(a: &App, c: &Client, machines: &[MachineRef]) -> (Vec<Place>, HashMap<String, String>) {
    type Got = (Vec<Project>, String, Option<MachineStatus>);
    let res: Arc<Mutex<HashMap<String, Got>>> = Arc::default();
    let r2 = res.clone();
    let errs = c
        .fan_out(&ids(machines), move |n| {
            let res = r2.clone();
            async move {
                let info_client = n.info();
                let (info, list) = tokio::join!(
                    info_client.get_info(GetInfoRequest::default()),
                    info_client.list_projects(ListProjectsRequest::default())
                );
                let list = list.map_err(fan_err)?.into_owned();
                let info = info.map_err(fan_err)?.into_owned();
                res.lock()
                    .unwrap()
                    .insert(n.machine_id.clone(), (list.projects, n.name.clone(), info.status.as_option().cloned()));
                Ok(())
            }
        })
        .await;
    let res = res.lock().unwrap();
    let mut out = Vec::new();
    for m in machines {
        let Some((projects, name, st)) = res.get(&m.id) else { continue };
        let machine = if name.is_empty() { m.name.clone() } else { name.clone() }; // as the machine itself says
        for p in projects {
            let agents = usable_agents(a, st.as_ref(), p);
            let state = match st {
                None => "unknown",
                Some(st) if st.paused => "paused",
                Some(st) if st.max_sessions > 0 && st.running_sessions >= st.max_sessions => "full",
                _ if agents.is_empty() => "no_agent",
                _ => "ready",
            };
            let project = format!("{machine}/{}", p.project_id);
            let json = obj! {
                "project" => &project,
                "machine" => &machine,
                "machine_id" => &m.id,
                "project_id" => &p.project_id,
                "description" => &p.description,
                "path" => &p.path,
                "workspace" => workspace_name(p.workspace.to_i32()),
                "base" => &p.base,
                "active_sessions" => p.active_sessions,
                "platform" => st.as_ref().map(|s| s.platform.clone()).unwrap_or_default(),
                "agents" => Json::Arr(agents.into_iter().map(|(n, v)| obj!{"name" => n, "version" => v}).collect()),
                "state" => state,
            };
            out.push(Place {
                project,
                machine_id: m.id.clone(),
                project_id: p.project_id.clone(),
                json,
                running: st.as_ref().map_or(0, |s| s.running_sessions),
                max: st.as_ref().map_or(0, |s| s.max_sessions),
            });
        }
    }
    (out, errs.into_iter().map(|(k, v)| (k, v.to_string())).collect())
}

fn usable_agents(a: &App, st: Option<&MachineStatus>, p: &Project) -> Vec<(String, String)> {
    let Some(st) = st else { return Vec::new() };
    st.agents
        .iter()
        .filter(|ag| may_run(a, ag) && (p.agents.is_empty() || p.agents.contains(&ag.name)))
        .map(|ag| (ag.name.clone(), ag.version.clone()))
        .collect()
}

pub(crate) async fn project_list(a: &mut App, p: &Parsed) -> Result<()> {
    let flag = p.str("machine");
    let (c, machines) = a.connect(warm_targets(&flag)).await?;
    let r = async {
        let machines = target_machines(machines, &flag)?;
        let (places, errs) = list_places(a, &c, &machines).await;
        let offline = offline_of(&machines, &errs);
        Ok::<_, crate::errors::Failure>((places, offline))
    }
    .await;
    c.close();
    let (places, offline) = r?;
    if a.text() {
        if places.is_empty() && offline.is_empty() {
            a.say("no projects this client can work in: ask the owner to add one, or to grant this client one, in the Aide app");
            return Ok(());
        }
        let mut rows = "PROJECT\tWORKSPACE\tOS\tAGENTS\tSTATE\tDESCRIPTION\n".to_string();
        rows.extend(places.iter().map(Place::row));
        rows.extend(offline.iter().map(|m| format!("{}/*\t-\t-\t-\toffline\t{}\n", m.machine, m.text())));
        a.table(&rows);
        return Ok(());
    }
    a.report(
        None,
        vec![
            ("projects".into(), Json::Arr(places.into_iter().map(|p| p.json).collect())),
            ("offline".into(), offline_json(&offline)),
        ],
    )
}

pub(crate) fn unix_ms(ts: &buffa_types::google::protobuf::Timestamp) -> i64 {
    ts.seconds * 1000 + (ts.nanos as i64) / 1_000_000
}

/// An agentModel.
#[allow(clippy::too_many_arguments)]
fn model_json(
    id: &str,
    name: &str,
    efforts: &[String],
    resolved: &str,
    source: &str,
    ctx: u32,
    max_out: u32,
    caps: &[String],
    inc: f64,
    outc: f64,
) -> Json {
    let mut o = obj! {"id" => id};
    if !name.is_empty() {
        o.push("name", name);
    }
    o.push("efforts", efforts.to_vec());
    if !resolved.is_empty() {
        o.push("resolved", resolved);
    }
    if !source.is_empty() {
        o.push("source", source);
    }
    if ctx != 0 {
        o.push("context_window", ctx);
    }
    if max_out != 0 {
        o.push("max_output_tokens", max_out);
    }
    if !caps.is_empty() {
        o.push("capabilities", caps.to_vec());
    }
    if inc != 0.0 {
        o.push("input_cost_per_million", inc);
    }
    if outc != 0.0 {
        o.push("output_cost_per_million", outc);
    }
    o
}

fn or<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() { b } else { a }
}

fn agent_json(ag: &AgentStatus, machine: &str, machine_id: &str) -> Json {
    let mut o = obj! {"agent" => &ag.name, "machine" => machine, "machine_id" => machine_id, "version" => &ag.version};
    if !ag.source.is_empty() {
        o.push("source", &ag.source);
    }
    if !ag.registry_id.is_empty() {
        o.push("registry_id", &ag.registry_id);
    }
    if !ag.registry_version.is_empty() {
        o.push("registry_version", &ag.registry_version);
    }
    if ag.protocol_version != 0 {
        o.push("protocol_version", ag.protocol_version);
    }
    if let Some(c) = ag.capabilities.as_option() {
        o.push(
            "capabilities",
            obj! {
                "select_model" => c.select_model, "switch_model_in_session" => c.switch_model_in_session, "select_effort" => c.select_effort,
                "select_mode" => c.select_mode, "login_in_aide" => c.login_in_aide, "usage" => c.usage, "fork" => c.fork, "rollback" => c.rollback,
                "steer" => c.steer, "resume" => c.resume, "images" => c.images, "audio" => c.audio,
            },
        );
    }
    let models: Vec<Json> = ag
        .models
        .iter()
        .map(|x| {
            model_json(
                &x.id,
                &x.name,
                &x.efforts,
                &x.resolved,
                &x.source,
                x.context_window,
                x.max_output_tokens,
                &x.capabilities,
                x.input_cost_per_million,
                x.output_cost_per_million,
            )
        })
        .collect();
    o.push("models", Json::Arr(models));
    if !ag.modes.is_empty() {
        let modes: Vec<Json> = ag
            .modes
            .iter()
            .map(|x| {
                let mut m = obj! {"id" => &x.id};
                if !x.name.is_empty() {
                    m.push("name", &x.name);
                }
                m
            })
            .collect();
        o.push("modes", Json::Arr(modes));
    }
    o.push("default_model", or(&ag.defaults.model, &ag.own.model));
    o.push("default_effort", or(&ag.defaults.effort, &ag.own.effort));
    let mode = or(&ag.defaults.mode, &ag.own.mode);
    if !mode.is_empty() {
        o.push("default_mode", mode);
    }
    if !ag.model_catalogs.is_empty() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
        let cats: Vec<Json> = ag
            .model_catalogs
            .iter()
            .map(|c| {
                let models: Vec<Json> = c
                    .models
                    .iter()
                    .map(|m| {
                        model_json(
                            &m.id,
                            &m.name,
                            &m.efforts,
                            &m.resolved,
                            &m.source,
                            m.context_window,
                            m.max_output_tokens,
                            &m.capabilities,
                            m.input_cost_per_million,
                            m.output_cost_per_million,
                        )
                    })
                    .collect();
                obj! {
                    "scope" => &c.scope, "source" => &c.source, "state" => &c.state, "models" => Json::Arr(models),
                    "default_model" => &c.default_model, "current_model" => &c.current_model,
                    "observed_at_unix_ms" => c.observed_at_unix_ms, "expires_at_unix_ms" => c.expires_at_unix_ms,
                    "stale" => c.expires_at_unix_ms != 0 && now >= c.expires_at_unix_ms,
                }
            })
            .collect();
        o.push("model_catalogs", Json::Arr(cats));
    }
    if let Some(u) = ag.usage.as_option() {
        o.push("usage", usage_json(u));
    }
    o
}

/// usageFrom.
pub(crate) fn usage_json(u: &ClaudeUsage) -> Json {
    let windows: Vec<Json> = u
        .windows
        .iter()
        .map(|w| {
            let mut o = obj! {"key" => &w.key, "utilization" => w.utilization};
            if let Some(r) = w.resets_at.as_option() {
                let ms = unix_ms(r);
                if ms != 0 {
                    o.push("resets_at_unix_ms", ms);
                }
            }
            o
        })
        .collect();
    let mut uo = obj! {"windows" => Json::Arr(windows)};
    if let Some(f) = u.fetched_at.as_option() {
        let ms = unix_ms(f);
        if ms != 0 {
            uo.push("fetched_at_unix_ms", ms);
        }
    }
    for (k, v) in [
        ("unavailable", &u.unavailable),
        ("renew", &u.renew),
        ("detail", &u.detail),
        ("source", &u.source),
        ("plan", &u.plan),
    ] {
        if k == "unavailable" && u.stale {
            uo.push("stale", true);
        }
        if !v.is_empty() {
            uo.push(k, v);
        }
    }
    uo
}

/// An agent's rows of `agent list`: itself, then its catalogs.
fn agent_rows(ag: &Json) -> String {
    let models = |v: &Json| -> String {
        let ids: Vec<&str> = v.get("models").map(Json::items).unwrap_or_default().iter().map(|m| js(m, "id")).collect();
        or(&ids.join(", "), "-").to_string()
    };
    let num = |v: &Json, k: &str| v.get(k).map(Json::compact).unwrap_or_default();
    let default: Vec<&str> =
        ["default_model", "default_effort", "default_mode"].iter().flat_map(|k| js(ag, k).split_whitespace()).collect();
    let machine = js(ag, "machine");
    let mut rows = format!("{}\t{machine}\t{}\t{}\n", js(ag, "agent"), or(&default.join(" "), "-"), models(ag));
    for c in ag.get("model_catalogs").map(Json::items).unwrap_or_default() {
        rows += &format!(
            "  {}\t{machine}\t{}\t{} ({}; {}; observed={}; stale={})\n",
            js(c, "scope"),
            or(js(c, "default_model"), "unknown"),
            models(c),
            js(c, "state"),
            js(c, "source"),
            num(c, "observed_at_unix_ms"),
            num(c, "stale"),
        );
    }
    rows
}

pub(crate) async fn agent_list(a: &mut App, p: &Parsed) -> Result<()> {
    let (flag, agent) = (p.str("machine"), p.str("agent"));
    let (c, machines) = a.connect(warm_targets(&flag)).await?;
    let r = async {
        let machines = target_machines(machines, &flag)?;
        type Got = HashMap<String, (String, Option<MachineStatus>)>;
        let got: Arc<Mutex<Got>> = Arc::default();
        let g2 = got.clone();
        let errs = c
            .fan_out(&ids(&machines), move |n| {
                let got = g2.clone();
                async move {
                    let info = n.info().get_info(GetInfoRequest::default()).await.map_err(fan_err)?.into_owned();
                    got.lock()
                        .unwrap()
                        .insert(n.machine_id.clone(), (n.name.clone(), info.status.as_option().cloned()));
                    Ok(())
                }
            })
            .await;
        let errs: HashMap<String, String> = errs.into_iter().map(|(k, v)| (k, v.to_string())).collect();
        let got = got.lock().unwrap();
        let mut out = Vec::new();
        for m in &machines {
            let Some((name, Some(st))) = got.get(&m.id) else { continue };
            for ag in &st.agents {
                if !may_run(a, ag) || (!agent.is_empty() && ag.name != agent) {
                    continue;
                }
                out.push(agent_json(ag, or(name, &m.name), &m.id));
            }
        }
        Ok::<_, crate::errors::Failure>((out, offline_of(&machines, &errs)))
    }
    .await;
    c.close();
    let (agents, offline) = r?;
    if a.text() {
        if agents.is_empty() && offline.is_empty() {
            a.say("no coding agent this client may run");
            return Ok(());
        }
        let mut rows = "AGENT\tMACHINE\tDEFAULT\tMODELS\n".to_string();
        rows.extend(agents.iter().map(agent_rows));
        rows.extend(offline.iter().map(|m| format!("{}/*\t-\t-\toffline: {}\n", m.machine, m.text())));
        a.table(&rows);
        return Ok(());
    }
    a.report(None, vec![("agents".into(), Json::Arr(agents)), ("offline".into(), offline_json(&offline))])
}
