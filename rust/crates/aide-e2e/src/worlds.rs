//! What a computer of the owner's holds besides Aide: the conversations of
//! the Claude and Antigravity apps, accounts signed in to coding agents.

use std::time::{Duration, SystemTime};

use aide_agy::agyapp::agyfixture::{Turn, conversation};
use aide_proto::aide::local::v1 as lv1;
use aide_proto::aide::session::v1 as sv1;
use serde_json::{Value, json};

use crate::agents::{antigravity_home, fake};
use crate::http::{Answer, serve};
use crate::testing::{OrFatal, T};
use crate::util::*;
use crate::world::OwnerMac;

/// A time as RFC 3339 writes it, in UTC.
pub fn rfc3339(at: SystemTime) -> String {
    let d = at.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    let at = buffa_types::google::protobuf::Timestamp {
        seconds: d.as_secs() as i64,
        nanos: d.subsec_nanos() as i32,
        ..Default::default()
    };
    serde_json::to_value(at).ok().and_then(|v| v.as_str().map(String::from)).expect("a time")
}

fn seconds(at: SystemTime) -> SystemTime {
    let d = at.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    SystemTime::UNIX_EPOCH + Duration::from_secs(d.as_secs())
}

fn millis_of(at: SystemTime) -> i64 {
    at.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}

/// A session of the Claude desktop app's, and Claude Code's transcript of it.
pub struct ClaudeSession<'a> {
    pub id: &'a str,
    pub title: &'a str,
    /// The folder it works in.
    pub cwd: &'a str,
    pub at: SystemTime,
    pub prompt: &'a str,
    pub reply: &'a str,
}

impl ClaudeSession<'_> {
    /// Writes it as the app lists it (its record in index/acct/ws) and its
    /// transcript (in config/projects/<folder>), one prompt and one reply.
    #[track_caller]
    pub fn write(&self, t: &T, index: &str, config: &str) {
        let ClaudeSession { id, title, cwd, at, .. } = self;
        let rec = json!({"sessionId": format!("local_{id}"), "cliSessionId": id, "title": title, "cwd": cwd,
            "createdAt": millis_of(*at) - 60_000, "lastActivityAt": millis_of(*at), "model": "claude-opus-5-5",
            "postTurnSummary": {"status_category": "completed"}});
        write(t, &join(&[index, "acct", "ws", &format!("local_{id}.json")]), rec.to_string());
        let mut lines = String::new();
        for (role, content) in
            [("user", json!(self.prompt)), ("assistant", json!([{"type": "text", "text": self.reply}]))]
        {
            let l = json!({"type": role, "entrypoint": "claude-desktop", "message": {"role": role, "content": content},
                "sessionId": id, "timestamp": rfc3339(*at), "cwd": cwd});
            lines.push_str(&format!("{l}\n"));
        }
        write(t, &claude_transcript(config, cwd, id), lines);
    }
}

/// Where Claude Code, its configuration in config, keeps the transcript of
/// a conversation in cwd.
pub fn claude_transcript(config: &str, cwd: &str, id: &str) -> String {
    let folder = cwd.replace(['/', '\\', ':'], "-");
    join(&[config, "projects", &format!("-{}", folder.trim_matches('-')), &format!("{id}.jsonl")])
}

/// A .claude.json as Claude Code keeps it signed in to the account uuid,
/// its plan usage read a minute ago (工单 #104).
pub fn claude_cache(uuid: &str, five_hour: f64, week: f64) -> String {
    let window = |utilization: f64, hours: u64| json!({"utilization": utilization, "resets_at": rfc3339(seconds(SystemTime::now() + secs(hours * 3600)))});
    let usage = json!({"five_hour": window(five_hour, 2), "seven_day": window(week, 72), "seven_day_opus": null});
    json!({"oauthAccount": {"accountUuid": uuid}, "cachedUsageUtilization":
        {"fetchedAtMs": now_millis() - 60_000, "accountUuid": uuid, "utilization": usage}})
    .to_string()
}

/// A usage endpoint that answers 429, whoever asks.
#[track_caller]
pub fn busy_endpoint(t: &T) -> String {
    serve(t, |_| Answer::of(429, ""))
}

/// The environment of a machine with Antigravity (its ACP server, signed
/// in) and the Antigravity app's own conversations (工单 #184): one in the
/// app's database, titled; one only in its plain log; one an older version's
/// encrypted file, which can't be read. Its server answers /usage (工单
/// #185), and offers its models other than Gemini only to a client that
/// names itself t3-code (工单 #187).
#[track_caller]
pub fn agy_app_world(t: &T) -> Vec<String> {
    let gemini = antigravity_home(t);
    let app = join(&[&gemini, "antigravity"]);
    let work = join(&[&t.temp_dir(), "site"]).replace('\\', "/");
    let at = seconds(SystemTime::now() - secs(2 * 3600));
    let turns = [
        Turn { user: true, text: "登录按钮太小了", at },
        Turn { user: false, text: "已经放大到 44px。", at: at + MINUTE },
    ];
    let workspace = format!("file:///{}", work.trim_start_matches('/'));
    conversation(app.as_ref(), "6a1f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b", "改登录页", &workspace, &turns);
    let log = [
        json!({"type": "USER_INPUT", "source": "USER_EXPLICIT", "content": "<USER_REQUEST>写个周报</USER_REQUEST>",
            "created_at": rfc3339(at - secs(24 * 3600))}),
        json!({"type": "PLANNER_RESPONSE", "content": "周报写好了。"}),
    ];
    let logs = [&app, "brain", "7b2f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b", ".system_generated", "logs", "transcript.jsonl"];
    write(t, &join(&logs), format!("{}\n{}\n", log[0], log[1]));
    let sealed = join(&[&app, "conversations", "8c3f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b.pb"]);
    write(t, &sealed, b"\x8a\x11sealed");
    // Last written three days ago: listed last.
    let f = std::fs::File::options().write(true).open(&sealed).or_fatal(t, &sealed);
    f.set_modified(at - secs(72 * 3600)).or_fatal(t, &sealed);
    // Its server answers /usage with its plan's limits by group (工单 #185).
    let usage = r"### Session Usage\n- **Session total:** data not available yet\n\n### Quota Limits\n- **Gemini Models**\n  - **Weekly Limit Remaining:** 91% remaining (resets Oct 02, 2026, 08:22 UTC)\n- **Claude and GPT models**\n  - **Weekly Limit Remaining:** 100% remaining";
    // What only Antigravity's server does, for it alone (the world's other
    // fake agents stay as they are): its models, Gemini's, and Claude's too
    // to a client it knows, T3 Code (工单 #187).
    let bin = join(&[&t.temp_dir(), "antigravity"]);
    let script = format!(
        r#"#!/bin/sh
export FAKE_ACP_AGY_STORE='{gemini}' FAKE_ACP_AGENT_VERSION=1.5.2 FAKE_ACP_USAGE='{usage}'
export FAKE_ACP_OPTIONS=1 FAKE_ACP_MODELS=gemini-3.8-flash,gemini-3.8-pro FAKE_ACP_T3_MODELS=claude-opus-5-5
exec '{}' "$@"
"#,
        fake(t, "fakeacp")
    );
    write_script(t, &bin, &script);
    vec![format!("GEMINI_HOME={gemini}"), format!("AIDE_ANTIGRAVITY_BIN={bin}")]
}

/// A machine's environment for the desktop's accounts294 spec (工单 #294):
/// Claude Code and Codex, each naming the account whose folder holds a file
/// "email" (Claude Code with its plan usage cached there, as it keeps it: a
/// file "claude.json" is copied in by the spec as .claude.json), Codex
/// answering its week from "pct" and as an API key where "apikey" is; their
/// normal folders signed in as home@example.com. The usage endpoint, never
/// to be asked, answers 429.
#[track_caller]
pub fn accounts294_world(t: &T) -> Vec<String> {
    let endpoint = busy_endpoint(t);
    let dir = t.temp_dir();
    let (claude_home, codex_home) = (join(&[&dir, "claude-home"]), join(&[&dir, "codex-home"]));
    write(t, &join(&[&claude_home, "email"]), "home@example.com");
    write(t, &join(&[&claude_home, ".claude.json"]), claude_cache("00000000-0000-4000-8000-0000000000a0", 20., 40.));
    write(t, &join(&[&codex_home, "email"]), "home@example.com");
    write(t, &join(&[&codex_home, "pct"]), "50");
    let (claude, codex) = (join(&[&dir, "claude"]), join(&[&dir, "codex"]));
    write_script(t, &claude, &claude_of_accounts(""));
    write_script(
        t,
        &codex,
        r#"#!/bin/sh
d="$CODEX_HOME"
case "$1" in
--version) echo "codex-cli 0.178.0"; exit;;
login) if [ -f "$d/email" ] || [ -f "$d/apikey" ]; then echo "Logged in using ChatGPT"; else echo "Not logged in"; exit 1; fi; exit;;
esac
while read req; do
  id=$(echo "$req" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$req" in
  *'"account/read"'*)
    if [ -f "$d/email" ]; then echo '{"id":'$id',"result":{"account":{"type":"chatgpt","email":"'$(cat "$d/email")'","planType":"plus"},"requiresOpenaiAuth":true}}'
    elif [ -f "$d/apikey" ]; then echo '{"id":'$id',"result":{"account":{"type":"apiKey"},"requiresOpenaiAuth":true}}'
    else echo '{"id":'$id',"result":{"account":null,"requiresOpenaiAuth":true}}'; fi;;
  *'"account/rateLimits/read"'*)
    if [ -f "$d/pct" ]; then echo '{"id":'$id',"result":{"rateLimits":{"primary":{"usedPercent":'$(cat "$d/pct")',"windowDurationMins":10080,"resetsAt":1795678770},"secondary":null,"planType":"plus"}}}'
    else echo '{"id":'$id',"result":{"rateLimits":{"primary":null,"secondary":null}}}'; fi;;
  *'"model/list"'*) echo '{"id":'$id',"result":{"data":[{"id":"gpt-fake","displayName":"Fake","isDefault":true}]}}';;
  *) echo '{"id":'$id',"result":{}}';;
  esac
done
"#,
    );
    vec![
        format!("AIDE_CLAUDE_BIN={claude}"),
        format!("CLAUDE_CONFIG_DIR={claude_home}"),
        format!("AIDE_CLAUDE_USAGE_URL={endpoint}"),
        format!("AIDE_CODEX_BIN={codex}"),
        format!("CODEX_HOME={codex_home}"),
    ]
}

/// A Claude Code whose `auth status` names the account whose folder holds a
/// file "email"; cases are further ones of its script's `case "$1 $2"`.
pub fn claude_of_accounts(cases: &str) -> String {
    format!(
        r#"#!/bin/sh
d="${{CLAUDE_CONFIG_DIR:-/nonexistent}}"
case "$1 $2" in
"--version ") echo "2.1.330 (Claude Code)";;
"auth status") if [ -f "$d/email" ]; then echo "{{\"loggedIn\":true,\"authMethod\":\"claude.ai\",\"email\":\"$(cat "$d/email")\"}}"; else echo '{{"loggedIn":false}}'; fi;;
{cases}
esac
"#
    )
}

/// What Claude Code's /usage says outside a terminal: that call's own
/// totals only (工单 #104).
pub fn usage_totals() -> Value {
    json!({"type": "result", "subtype": "success", "is_error": false, "local_command": "usage",
        "result": "Estimated cost:        $0.0000\nTotal duration (API):  0s"})
}

/// The world of continueon.spec.ts (工单 #250): two more Macs of the owner's,
/// machines only, with Gemini CLI as this one has it: work-mac with a clone
/// of demo, where a session of this Mac can go on, and lab-mac without it,
/// which can't take it. 迁移我, the owner's own session in demo, ran two
/// turns and has a change not committed: its id.
#[track_caller]
pub fn continue_on_world(w: &OwnerMac) -> String {
    let t = &w.t;
    let home = w.app().get_status(Default::default()).or_fatal(t, "status");
    let env = [
        format!("AIDE_GEMINI_BIN={}", fake(t, "fakeacp")),
        format!("FAKE_ACP_STATE={}", join(&[&t.temp_dir(), "fakeacp"])),
    ];
    let (work, _) = w.other_mac("work-mac", &env);
    let work_id = w.log_in_machine_only(&work, &home, "work-mac").local_machine_id;
    let clone = join(&[&w.tmp, "work-demo"]);
    git(t, &w.repo, &["clone", "-q", &w.repo, &clone]);
    let project =
        lv1::AddProjectRequest { machine_id: work_id, project_id: "demo".into(), path: clone, ..Default::default() };
    work.add_project(project).or_fatal(t, "add demo on work-mac");
    let (lab, _) = w.other_mac("lab-mac", &env);
    w.log_in_machine_only(&lab, &home, "lab-mac");

    let session = sv1::StartSessionRequest {
        project_id: "demo".into(),
        agent: "gemini".into(),
        title: "迁移我".into(),
        prompt: "write one.txt first\nsay 一".into(),
        ..Default::default()
    };
    let id = w.app_start(&home.local_machine_id, session);
    w.app_idle(MINUTE, &id, 1);
    w.app_turn(&id, "write two.txt second\nsay 二");
    write(t, &join(&[&w.worktree(&id), "notes.txt"]), "not committed\n");
    let seen = sv1::MarkSessionSeenRequest { session_id: id.clone(), opened: true, ..Default::default() };
    eventually(t, MINUTE, "迁移我 opened by the owner", || w.app().mark_session_seen(seen.clone()).is_ok());
    eventually(t, MINUTE, "work-mac and lab-mac online with demo's Gemini there", || {
        let req = lv1::ListContinueTargetsRequest { session_id: id.clone(), ..Default::default() };
        w.app()
            .list_continue_targets(req)
            .is_ok_and(|r| r.targets.len() == 2 && r.targets[1].available && r.targets[0].code == "continue_no_project")
    });
    id
}
