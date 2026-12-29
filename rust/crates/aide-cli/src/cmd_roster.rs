//! roster (roster.go, category.go): everyone and every session a message
//! can go to.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aide_peer::Client;
use aide_proto::aide::machine::v1::{
    ClaudeSession, DSHSession, GetInfoRequest, ListClaudeSessionsRequest, ListDSHSessionsRequest, MachineStatus,
};
use aide_proto::aide::relay::v1::{ContactsRequest, Presence};
use aide_proto::aide::session::v1::{ListSessionsRequest, Session, SessionStatus};
use buffa_types::google::protobuf::Timestamp;
use connectrpc::ErrorCode;

use crate::app::{App, H2Messages, MachineRef, ids, messages, offline_json, offline_of};
use crate::cmd_session::{closing, fan_err, first_non_empty};
use crate::errors::{EXIT_USAGE, Failure, Result};
use crate::flags::{Parsed, go_quote};
use crate::gotime::ts_json;
use crate::json::Json;
use crate::obj;
use crate::text::{js, one_line};
use crate::views::{is, native_id, native_state, session_view};

const CATEGORY_PERSONAL: &str = "personal";
const CATEGORY_LOCAL: &str = "local";

/// An endpoint of the roster (endpointJSON): the fields after mailable are
/// omitempty.
#[derive(Clone, Default)]
pub(crate) struct Endpoint {
    pub address: String,
    pub name: String,
    pub kind: String,
    pub category: String,
    pub tier: String,
    pub mailable: bool,
    pub online: Option<bool>,
    pub recent: bool,
    pub last_seen: Json,
    pub you: bool,
    pub agent: String,
    pub machine: String,
    pub machine_id: String,
    pub state: String,
    pub link: String,
    pub state_text: String,
    pub stalled_seconds: i64,
    pub doing: String,
    pub started_at: Json,
    pub last_activity: Json,
    pub created_by: String,
    pub takeover: Option<bool>,
    pub agent_paused: bool,
}

impl Endpoint {
    fn json(&self) -> Json {
        let mut o = vec![
            ("address".to_string(), Json::from(&self.address)),
            ("name".into(), Json::from(&self.name)),
            ("kind".into(), Json::from(&self.kind)),
            ("category".into(), Json::from(&self.category)),
            ("tier".into(), Json::from(&self.tier)),
            ("mailable".into(), Json::from(self.mailable)),
        ];
        let mut put = |k: &str, v: Json, empty: bool| {
            if !empty {
                o.push((k.to_string(), v));
            }
        };
        put("online", self.online.into(), self.online.is_none());
        put("recent", self.recent.into(), !self.recent);
        put("last_seen", self.last_seen.clone(), self.last_seen == Json::Null);
        put("you", self.you.into(), !self.you);
        put("agent", (&self.agent).into(), self.agent.is_empty());
        put("machine", (&self.machine).into(), self.machine.is_empty());
        put("machine_id", (&self.machine_id).into(), self.machine_id.is_empty());
        put("state", (&self.state).into(), self.state.is_empty());
        put("link", (&self.link).into(), self.link.is_empty());
        put("state_text", (&self.state_text).into(), self.state_text.is_empty());
        put("stalled_seconds", self.stalled_seconds.into(), self.stalled_seconds == 0);
        put("doing", (&self.doing).into(), self.doing.is_empty());
        put("started_at", self.started_at.clone(), self.started_at == Json::Null);
        put("last_activity", self.last_activity.clone(), self.last_activity == Json::Null);
        put("created_by", (&self.created_by).into(), self.created_by.is_empty());
        put("takeover", self.takeover.into(), self.takeover.is_none());
        put("agent_paused", self.agent_paused.into(), !self.agent_paused);
        Json::Obj(o)
    }

    /// Its state in the table.
    fn state_words(&self) -> String {
        let mut state = match (self.online, &self.last_seen) {
            (None, _) => self.state_text.clone(),
            (Some(false), _) => "offline".into(),
            (Some(true), Json::Str(at)) if self.recent => format!("online (last call {at})"),
            (Some(true), _) => "online".into(),
        };
        if state.is_empty() {
            state = "-".into();
        }
        if !self.mailable {
            state += " (not mailable)";
        }
        state
    }
}

pub(crate) struct Roster {
    pub endpoints: Vec<Endpoint>,
    paused: Vec<Json>,
    offline: Json,
}

/// sessionName: a session's title as names are written, shortened until
/// it is one, else its id.
fn session_name(title: &str, id: &str) -> String {
    let mut r: Vec<char> = title.chars().collect();
    while !r.is_empty() {
        if let Ok(n) = aide_identity::normalize_name(&r.iter().collect::<String>()) {
            return n;
        }
        r.pop();
    }
    id.to_string()
}

struct NamedSession {
    id: String,
    title: String,
    created: (i64, i32),
}

fn created(ts: Option<&Timestamp>) -> (i64, i32) {
    ts.map(|t| (t.seconds, t.nanos)).unwrap_or_default()
}

/// sessionNames: each session's name on its machine, the older first to a
/// name, -2, -3 for the next of one name.
fn session_names(mut list: Vec<NamedSession>) -> HashMap<String, String> {
    list.sort_by(|x, y| x.created.cmp(&y.created).then_with(|| x.id.cmp(&y.id)));
    let mut taken: HashMap<String, usize> = HashMap::new();
    let mut out = HashMap::new();
    for s in list {
        let mut n = session_name(&s.title, &s.id);
        let k = taken.entry(n.clone()).or_default();
        *k += 1;
        if *k > 1 {
            n = format!("{n}-{k}");
        }
        out.insert(s.id, n);
    }
    out
}

fn known_agent(name: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)(?-u:\b)(dsh|deepseek|claude|codex|workbuddy|codebuddy|gemini|copilot|opencode|qwen|kimi)(?-u:\b)",
        )
        .unwrap()
    })
    .is_match(name)
}

/// onRoster: whether an agent of the owner's is listed.
fn on_roster(name: &str, category: &str, set: bool) -> bool {
    if aide_identity::is_aide_client(name) {
        return false;
    }
    if category == CATEGORY_PERSONAL {
        return true;
    }
    set || known_agent(name)
}

/// rings: whether a doorbell rings for name.
pub(crate) fn rings(woken: &[String], name: &str) -> bool {
    woken.iter().any(|w| w == name || w.is_empty())
}

fn field(v: &Json, key: &str) -> Json {
    match v {
        Json::Obj(o) => o.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).unwrap_or(Json::Null),
        _ => Json::Null,
    }
}

fn text(v: &Json) -> String {
    match v {
        Json::Str(s) => s.clone(),
        _ => String::new(),
    }
}

#[derive(Default)]
struct MachineRead {
    sessions: Vec<Session>,
    dsh: Vec<DSHSession>,
    claude: Vec<ClaudeSession>,
    status: Option<MachineStatus>,
}

pub(crate) async fn gather_roster(a: &App, c: &Client, machines: &[MachineRef], ms: &H2Messages) -> Result<Roster> {
    let res = ms.contacts(ContactsRequest::default()).await?.into_owned();
    let trust = a.l().trust.clone();
    if let Some(rc) = res.root_chain.as_option() {
        let _ = trust.accept_root_chain(rc);
    }
    let woken: HashMap<String, Vec<String>> = res.woken.iter().map(|w| (w.inbox.clone(), w.names.clone())).collect();
    let presence: HashMap<String, Presence> = res.presence.iter().map(|p| (p.inbox.clone(), p.clone())).collect();
    let machine_names: Vec<String> = machines.iter().map(|m| m.name.clone()).collect();
    let mut endpoints = Vec::new();
    for ct in &res.contacts {
        let Ok(info) = trust.verify_contact(ct) else { continue };
        if info.kind == "machine" {
            continue;
        }
        let mut tier = if info.tier.is_empty() {
            aide_identity::tier_of(&info.takes_messages).to_string()
        } else {
            info.tier.clone()
        };
        let wk = woken.get(&info.inbox).cloned().unwrap_or_default();
        if rings(&wk, "") {
            tier = "push".into(); // its doorbell wakes it
        }
        let (mut cat, mut home) = {
            let (c, h) = aide_identity::agent_category(&info.name, &machine_names);
            (c.to_string(), h)
        };
        if !info.category.is_empty() {
            cat = info.category.clone();
            home =
                machines.iter().rfind(|m| m.id == info.category_machine_id).map(|m| m.name.clone()).unwrap_or_default();
        }
        if !on_roster(&info.name, &cat, !info.category.is_empty()) {
            continue;
        }
        let mut e = Endpoint {
            address: info.inbox.clone(),
            name: info.name.clone(),
            kind: info.kind.clone(),
            category: cat.clone(),
            machine: home.clone(),
            tier,
            mailable: !info.inbox_key.is_empty(),
            you: info.inbox == a.l().g.client_id,
            last_seen: Json::Null,
            started_at: Json::Null,
            last_activity: Json::Null,
            ..Default::default()
        };
        if let Some(p) = presence.get(&info.inbox) {
            (e.online, e.recent, e.last_seen) = (Some(p.online), p.recent, ts_json(p.last_seen.as_option()));
        }
        endpoints.push(e.clone());
        for n in wk.iter().filter(|n| !n.is_empty()) {
            endpoints.push(Endpoint {
                address: format!("{}/{n}", info.inbox),
                name: format!("{}/{n}", info.name),
                kind: info.kind.clone(),
                category: cat.clone(),
                machine: home.clone(),
                tier: "push".into(),
                mailable: e.mailable,
                online: e.online,
                recent: e.recent,
                last_seen: e.last_seen.clone(),
                started_at: Json::Null,
                last_activity: Json::Null,
                ..Default::default()
            });
        }
    }

    let names: Arc<Mutex<HashMap<String, String>>> =
        Arc::new(Mutex::new(machines.iter().map(|m| (m.id.clone(), m.name.clone())).collect()));
    let read: Arc<Mutex<HashMap<String, MachineRead>>> = Arc::default();
    let (r2, n2) = (read.clone(), names.clone());
    let errs = c
        .fan_out(&ids(machines), move |n| {
            let (read, names) = (r2.clone(), n2.clone());
            async move {
                let mut r = MachineRead {
                    sessions: n
                        .session()
                        .list_sessions(ListSessionsRequest::default())
                        .await
                        .map_err(fan_err)?
                        .into_owned()
                        .sessions,
                    ..Default::default()
                };
                if let Ok(info) = n.info().get_info(GetInfoRequest::default()).await {
                    r.status = info.into_owned().status.as_option().cloned();
                }
                match n.info().list_dsh_sessions(ListDSHSessionsRequest::default()).await {
                    Ok(d) => r.dsh = d.into_owned().sessions,
                    Err(e) if e.code == ErrorCode::Unimplemented || e.code == ErrorCode::PermissionDenied => {}
                    Err(e) => return Err(fan_err(e)),
                }
                match n.info().list_claude_sessions(ListClaudeSessionsRequest::default()).await {
                    Ok(d) => r.claude = d.into_owned().sessions,
                    Err(e) if e.code == ErrorCode::Unimplemented || e.code == ErrorCode::PermissionDenied => {}
                    Err(e) => return Err(fan_err(e)),
                }
                read.lock().unwrap().insert(n.machine_id.clone(), r);
                names.lock().unwrap().insert(n.machine_id.clone(), n.name.clone()); // as the machine itself says
                Ok(())
            }
        })
        .await;
    let errs: HashMap<String, String> = errs.into_iter().map(|(k, v)| (k, v.to_string())).collect();
    let offline = offline_json(&offline_of(machines, &errs));
    let (read, names) = (read.lock().unwrap(), names.lock().unwrap());
    let mut paused_list = Vec::new();
    for m in machines {
        let Some(r) = read.get(&m.id) else { continue };
        let mname = names.get(&m.id).cloned().unwrap_or_default();
        let mut paused: HashMap<String, bool> = HashMap::new();
        for ag in r.status.iter().flat_map(|s| s.agents.iter()) {
            if let Some(p) = ag.pause.as_option() {
                paused.insert(ag.name.clone(), true);
                paused_list.push(obj! {
                    "machine" => &mname, "machine_id" => &m.id, "agent" => &ag.name,
                    "since" => ts_json(p.since.as_option()), "resume_at" => ts_json(p.resume_at.as_option()),
                });
            }
        }
        let archived = |s: &Session| is(&s.status, SessionStatus::SESSION_STATUS_ARCHIVED);
        let mut to_name = Vec::new();
        for s in r.sessions.iter().filter(|s| !archived(s)) {
            to_name.push(NamedSession {
                id: s.session_id.clone(),
                title: s.title.clone(),
                created: created(s.created_at.as_option()),
            });
        }
        for s in r.dsh.iter().filter(|s| !s.archived) {
            to_name.push(NamedSession {
                id: native_id(&m.id, &s.session_id),
                title: s.title.clone(),
                created: created(s.created_at.as_option()),
            });
        }
        for s in r.claude.iter().filter(|s| !s.archived) {
            to_name.push(NamedSession {
                id: claude_app_id(&m.id, &s.session_id),
                title: s.title.clone(),
                created: created(s.created_at.as_option()),
            });
        }
        let named = session_names(to_name);
        let named_of = |id: &str| named.get(id).cloned().unwrap_or_default();
        for s in r.sessions.iter().filter(|s| !archived(s)) {
            let v = session_view(s, &mname);
            let stalled = match field(&v, "stalled_seconds") {
                Json::Int(n) => n,
                Json::Uint(n) => n as i64,
                _ => 0,
            };
            let last_activity = match field(&v, "last_event_at") {
                Json::Null => field(&v, "updated_at"),
                t => t,
            };
            endpoints.push(Endpoint {
                address: format!("{}/{}", m.id, s.session_id),
                name: format!("{mname}/{}", named_of(&s.session_id)),
                kind: "aide_session".into(),
                category: CATEGORY_LOCAL.into(),
                tier: "push".into(),
                mailable: true,
                agent: s.agent.clone(),
                machine: mname.clone(),
                machine_id: m.id.clone(),
                state: text(&field(&v, "state")),
                link: text(&field(&v, "link")),
                state_text: text(&field(&v, "state_text")),
                stalled_seconds: stalled,
                doing: one_line(
                    first_non_empty(&[
                        &text(&field(&v, "current_tool")),
                        &text(&field(&v, "last_message")),
                        &text(&field(&v, "title")),
                    ]),
                    120,
                ),
                started_at: field(&v, "created_at"),
                last_activity,
                created_by: s.created_by.clone(),
                agent_paused: paused.get(&s.agent).copied().unwrap_or(false),
                last_seen: Json::Null,
                ..Default::default()
            });
        }
        for s in r.dsh.iter().filter(|s| !s.archived) {
            let id = native_id(&m.id, &s.session_id);
            endpoints.push(Endpoint {
                address: id.clone(),
                name: format!("{mname}/{}", named_of(&id)),
                kind: "dsh_session".into(),
                category: CATEGORY_LOCAL.into(),
                tier: "push".into(),
                mailable: s.takeover,
                agent: "deepseek".into(),
                machine: mname.clone(),
                machine_id: m.id.clone(),
                state: native_state(&s.state),
                doing: one_line(&s.title, 120),
                started_at: ts_json(s.created_at.as_option()),
                last_activity: ts_json(s.last_activity_at.as_option()),
                takeover: Some(s.takeover),
                last_seen: Json::Null,
                ..Default::default()
            });
        }
        for s in r.claude.iter().filter(|s| !s.archived) {
            let id = claude_app_id(&m.id, &s.session_id);
            endpoints.push(Endpoint {
                address: first_non_empty(&[&s.address, &id]).to_string(),
                name: format!("{mname}/{}", named_of(&id)),
                kind: "claude_app_session".into(),
                category: CATEGORY_LOCAL.into(),
                tier: "turn".into(),
                mailable: !s.address.is_empty(),
                agent: "claude".into(),
                machine: mname.clone(),
                machine_id: m.id.clone(),
                state: first_non_empty(&[&s.status, "unknown"]).to_string(),
                doing: one_line(&s.title, 120),
                started_at: ts_json(s.created_at.as_option()),
                last_activity: ts_json(s.last_activity_at.as_option()),
                last_seen: Json::Null,
                ..Default::default()
            });
        }
    }
    Ok(Roster { endpoints, paused: paused_list, offline })
}

fn claude_app_id(machine_id: &str, app_id: &str) -> String {
    format!("{machine_id}/{app_id}")
}

pub(crate) async fn roster(a: &mut App, _p: &Parsed) -> Result<()> {
    let (c, machines) = a.connect(|_| Vec::new()).await?;
    let r = async {
        let ms = messages(&c).await?;
        gather_roster(a, &c, &machines, &ms).await
    }
    .await;
    let r = closing(&c, r)?;
    if a.text() {
        let mut rows = "NAME\tKIND\tTIER\tSTATE\tADDRESS\n".to_string();
        for e in &r.endpoints {
            rows += &format!("{}\t{}\t{}\t{}\t{}\n", e.name, e.kind, e.tier, e.state_words(), e.address);
        }
        a.print(crate::lang::tabulate(&rows, 2));
        for p in &r.paused {
            a.note(format!("{} is paused on {}", js(p, "agent"), js(p, "machine")));
        }
        return Ok(());
    }
    let endpoints = r.endpoints.iter().map(Endpoint::json).collect();
    a.report(
        None,
        vec![
            ("endpoints".into(), Json::Arr(endpoints)),
            ("paused_agents".into(), Json::Arr(r.paused)),
            ("offline".into(), r.offline),
        ],
    )
}

pub(crate) fn is_broadcast(to: &str) -> bool {
    to == "*" || to.ends_with("/*") || to.starts_with("repo:")
}

pub(crate) fn broadcast_refused(to: &str) -> Failure {
    Failure::exit(
        EXIT_USAGE,
        "broadcast_owner_only",
        format!(
            "{} writes to many at once: only the owner may, and agents write to one endpoint at a time",
            go_quote(to)
        ),
    )
    .hint("write to each one, by its address or name from `aide roster`")
}

fn not_mailable(name: &str) -> Failure {
    Failure::exit(EXIT_USAGE, "invalid_state", format!("{name} is a Claude app session that takes no messages yet"))
        .hint("on its computer, run `aide message hook claude --install`: its next conversation start reports where it takes messages")
}

/// sessionByName: the session to (a session's name, or <machine>/<name>)
/// names on the roster.
pub(crate) fn session_by_name(to: &str, endpoints: &[Endpoint]) -> Result<Option<Endpoint>> {
    let mut found: Vec<&Endpoint> = Vec::new();
    for e in endpoints {
        if !matches!(e.kind.as_str(), "aide_session" | "dsh_session" | "claude_app_session") {
            continue;
        }
        if e.name == to {
            if !e.mailable && e.kind == "claude_app_session" {
                return Err(not_mailable(to));
            }
            return Ok(Some(e.clone())); // <machine>/<name> is one at most
        }
        if let Some((_, name)) = e.name.split_once('/')
            && name == to
            && !to.contains('/')
        {
            found.push(e);
        }
    }
    match found.len() {
        0 => Ok(None),
        1 => {
            let e = found[0];
            if !e.mailable && e.kind == "claude_app_session" {
                return Err(not_mailable(&e.name));
            }
            Ok(Some(e.clone()))
        }
        n => {
            let names: Vec<&str> = found.iter().map(|e| e.name.as_str()).collect();
            Err(Failure::exit(
                EXIT_USAGE,
                "not_found",
                format!("{n} sessions are called {}: write one of {}", go_quote(to), names.join(", ")),
            )
            .hint("name the machine too (<machine>/<session name>), as `aide roster` lists them"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TestSessionName: a session's name in addresses is its title as names
    /// are written, cut to the longest a name may be, its id when the title
    /// has nothing to keep.
    #[test]
    fn a_sessions_name() {
        for (title, want) in [
            ("Fix CI", "fix-ci"),
            ("  修复 构建  ", "修复-构建"),
            ("", "s_1"),
            ("!!!", "s_1"),
            (&"ab ".repeat(30), &("ab-".repeat(13) + "a")), // 40 characters, as a name may be
        ] {
            assert_eq!(session_name(title, "s_1"), want, "{title:?}");
        }
    }

    /// TestSessionNames: two sessions of one name on a machine: the older
    /// keeps it, the later take -2, -3, whatever order they are listed in.
    #[test]
    fn sessions_of_one_name() {
        let s = |id: &str, title: &str, min: i64| NamedSession {
            id: id.into(),
            title: title.into(),
            created: (min * 60, 0),
        };
        let got = session_names(vec![
            s("s_c", "Fix CI", 2),
            s("s_a", "Fix CI", 0),
            s("s_x", "Deploy", 1),
            s("s_b", "fix ci", 1),
        ]);
        for (id, n) in [("s_a", "fix-ci"), ("s_b", "fix-ci-2"), ("s_c", "fix-ci-3"), ("s_x", "deploy")] {
            assert_eq!(got[id], n);
        }
    }

    /// TestSessionByName: a readable name finds its session, with its
    /// machine, or alone when only one session has it; two of one name are
    /// refused, naming them.
    #[test]
    fn a_session_by_its_name() {
        let e = |address: &str, name: &str, kind: &str| Endpoint {
            address: address.into(),
            name: name.into(),
            kind: kind.into(),
            ..Default::default()
        };
        let all = [
            e("c_1", "Muse", "mcp"),
            e("m_a/s_1", "work-mac/fix-ci", "aide_session"),
            e("m_b/s_2", "home-pc/fix-ci", "aide_session"),
            e("dsh_m_a_x", "work-mac/explain-repo", "dsh_session"),
        ];
        let find = |to: &str| session_by_name(to, &all).map(|e| e.map(|e| e.address)).map_err(|e| e.to_string());
        assert_eq!(find("work-mac/fix-ci"), Ok(Some("m_a/s_1".into())));
        assert_eq!(find("explain-repo"), Ok(Some("dsh_m_a_x".into())));
        assert!(find("fix-ci").unwrap_err().contains("work-mac/fix-ci, home-pc/fix-ci"));
        assert_eq!(find("Muse"), Ok(None), "an agent's name is not a session's");
        assert_eq!(find("nobody/fix-ci"), Ok(None));
    }

    /// TestIsBroadcast: writing to many at once is the owner's alone.
    #[test]
    fn writing_to_many() {
        for to in ["*", "work-mac/*", "repo:acme/site"] {
            assert!(is_broadcast(to), "{to}");
        }
        for to in ["Muse", "work-mac/fix-ci", "m_a/s_1"] {
            assert!(!is_broadcast(to), "{to}");
        }
    }

    /// TestOnRoster (工单 #64, #79), as in the apps: personal agents, coding
    /// agents a name tells or the owner filed; never Aide's own command line
    /// on a machine, nor a name of no known kind on one.
    #[test]
    fn who_is_on_the_roster() {
        let machines = ["work-pc".to_string(), "BigBox".into()];
        for (name, set, want) in [
            ("Muse", false, true),
            ("Claude (claude.ai)", false, true),
            ("DSH on work-pc", false, true),
            ("Codex", false, true),
            ("client@BigBox", false, false),
            ("Client@elsewhere", false, false),
            ("client@BigBox", true, false), // whatever it was filed as
            ("Her on work-pc", false, false),
            ("Her on work-pc", true, true), // the owner filed it as a coding agent
        ] {
            let (category, _) = aide_identity::agent_category(name, &machines);
            assert_eq!(on_roster(name, category, set), want, "{name:?} (set {set})");
        }
    }
}
