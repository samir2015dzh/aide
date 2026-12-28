//! `modes.go`: Claude Code's own permission modes (工单 #200) beside
//! Aide's presets, and the permission questions it asks in them.
//!
//! Claude Code takes its modes on its command line (--permission-mode)
//! and while it runs (the set_permission_mode control request), and
//! reports them (permissionMode of its system init and status lines):
//! Claude Code 2.1.332's choices are acceptEdits, auto, bypassPermissions,
//! manual, dontAsk and plan; "manual" is the mode it reports as "default"
//! (renamed in 2.1.200, the old name still taken), so that is its id here,
//! as claude-agent-acp names it too. A session in one of them runs with
//! --permission-mode, and Claude Code decides each tool call itself; what
//! it would ask the person is asked here, as a question
//! ([`Inner::ask_permission`]). Aide's three presets stay too: a session
//! in one of them runs as before 工单 #200, --dangerously-skip-permissions
//! and Aide's gate deciding each call.

use std::sync::{Arc, LazyLock, Mutex};

use regex::Regex;
use serde_json::{Map, Value, json};

use super::DEFAULT_MODE;
use super::session::{Inner, PermRequest, classify, lock};
use crate::{
    Error, Event, EventKind, Gate, Mode, PRESET_FULL_ACCESS, PRESET_READ_ONLY, PRESET_WORKSPACE_WRITE, Question,
    QuestionItem, QuestionOption, Reply, StartSpec, live_preset_gate, preset_gate, preset_modes,
};

pub const MODE_MANUAL: &str = "default";
pub const MODE_ACCEPT_EDITS: &str = "acceptEdits";
pub const MODE_PLAN: &str = "plan";
pub const MODE_AUTO: &str = "auto";
pub const MODE_DONT_ASK: &str = "dontAsk";
pub const MODE_BYPASS: &str = "bypassPermissions";

/// The choices of a permission question.
pub const PERM_ALLOW: &str = "Allow";
pub const PERM_DENY: &str = "Deny";

/// `NativeModes`: Claude Code's own modes, by the names Claude Code gives
/// them.
pub fn native_modes() -> Vec<Mode> {
    [
        (MODE_MANUAL, "Manual"),
        (MODE_ACCEPT_EDITS, "Accept edits"),
        (MODE_PLAN, "Plan"),
        (MODE_AUTO, "Auto"),
        (MODE_DONT_ASK, "Don't Ask"),
        (MODE_BYPASS, "Bypass Permissions"),
    ]
    .iter()
    .map(|(id, name)| Mode { id: id.to_string(), name: name.to_string() })
    .collect()
}

/// `Modes`: what a Claude Code session can be started in or changed to:
/// its own modes, then Aide's presets.
pub fn modes() -> Vec<Mode> {
    let mut m = native_modes();
    m.extend(preset_modes());
    m
}

/// `IsNative`: mode is one of Claude Code's own modes.
pub fn is_native(mode: &str) -> bool {
    [MODE_MANUAL, MODE_ACCEPT_EDITS, MODE_PLAN, MODE_AUTO, MODE_DONT_ASK, MODE_BYPASS].contains(&mode)
}

/// `Tier`: the preset a mode lets Claude Code act within without asking
/// anyone, by Claude Code's own order of its modes (plan < manual = don't
/// ask < accept edits < auto < bypass). A preset is its own tier; "" for
/// anything else.
pub fn tier(mode: &str) -> &'static str {
    match mode {
        MODE_PLAN | MODE_MANUAL | MODE_DONT_ASK | PRESET_READ_ONLY => PRESET_READ_ONLY,
        MODE_ACCEPT_EDITS | PRESET_WORKSPACE_WRITE => PRESET_WORKSPACE_WRITE,
        MODE_AUTO | MODE_BYPASS | PRESET_FULL_ACCESS => PRESET_FULL_ACCESS,
        _ => "",
    }
}

/// `Within`: mode ("": the default) stays within ceiling, a preset a
/// project holds its Claude Code sessions to ("": none), 工单 #200: its
/// tier is the ceiling or below it.
pub fn within(mode: &str, ceiling: &str) -> bool {
    let order = [PRESET_READ_ONLY, PRESET_WORKSPACE_WRITE, PRESET_FULL_ACCESS];
    let Some(c) = order.iter().position(|o| *o == ceiling) else { return true };
    let m = if mode.is_empty() { DEFAULT_MODE } else { mode };
    order.iter().position(|o| *o == tier(m)).is_some_and(|t| t <= c)
}

/// `modeList`: the modes a session takes, for a refusal.
pub(super) fn mode_list() -> String {
    modes().iter().map(|m| m.id.clone()).collect::<Vec<_>>().join(", ")
}

/// `permissionArgs`: start Claude Code in mode: one of its own with
/// --permission-mode, bypass kept within reach for a change to it while it
/// runs; a preset, or none, with every check skipped, Aide's gate deciding.
pub(super) fn permission_args(mode: &str) -> Vec<String> {
    if is_native(mode) {
        vec!["--permission-mode".into(), mode.into(), "--allow-dangerously-skip-permissions".into()]
    } else {
        vec!["--dangerously-skip-permissions".into()]
    }
}

/// `cliMode`: the mode Claude Code itself runs in for a session in mode:
/// its own, or for a preset bypass, Aide's gate deciding.
pub(super) fn cli_mode(mode: &str) -> String {
    if is_native(mode) { mode.into() } else { MODE_BYPASS.into() }
}

/// `modeGate`: a session's gate: the preset its mode is, if it is one,
/// then the ceiling the session is held to whatever its mode (工单 #200),
/// then spec's gate. In one of Claude Code's own modes only the ceiling
/// limits it here; Claude Code decides the rest.
pub(super) fn mode_gate(mode: Arc<Mutex<String>>, spec: &StartSpec) -> Gate {
    let preset = move || {
        let m = lock(&mode).clone();
        if is_native(&m) { PRESET_FULL_ACCESS.to_string() } else { m }
    };
    let ceiling = if spec.ceiling.is_empty() { PRESET_FULL_ACCESS } else { &spec.ceiling };
    live_preset_gate(preset, &spec.work_dir, Some(preset_gate(ceiling, &spec.work_dir, spec.gate.clone())))
}

static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").expect("ansi regexp"));

impl Inner {
    /// `setMode`: makes mode the session's, telling Claude Code the mode
    /// it is to run in when that changes (set_permission_mode). Switching
    /// into a native mode waits for Claude Code's control_response before
    /// relaxing the mode, so a rejected set_permission_mode can never leave
    /// the session unguarded under --dangerously-skip-permissions.
    pub(super) async fn set_mode(&self, mode: &str) -> Result<(), Error> {
        let want_cli = cli_mode(mode);
        let (id, prev_mode, prev_cli, prev_pending_id, prev_pending_to) = {
            let mut st = lock(&self.st);
            if st.cli_mode.is_empty() {
                st.cli_mode = cli_mode(&self.mode_now());
            }
            if st.cli_mode == want_cli {
                if !is_native(mode) || st.pending_mode_id.is_empty() {
                    self.store_mode(mode);
                    st.pending_mode_id.clear();
                    st.pending_mode_to.clear();
                } else {
                    st.pending_mode_to = mode.into();
                }
                return Ok(());
            }
            let prev = (self.mode_now(), st.cli_mode.clone(), st.pending_mode_id.clone(), st.pending_mode_to.clone());
            st.req_seq += 1;
            let id = format!("aide-mode-{}", st.req_seq);
            st.cli_mode = want_cli.clone();
            st.pending_mode_id = id.clone();
            st.pending_mode_to = mode.into();
            if !is_native(mode) {
                // Switching into a preset: the gate applies at once
                // (fail-closed).
                self.store_mode(mode);
            }
            (id, prev.0, prev.1, prev.2, prev.3)
        };
        let r = self
            .write(json!({"type": "control_request", "request_id": id,
                "request": {"subtype": "set_permission_mode", "mode": want_cli}}))
            .await;
        if r.is_err() {
            let mut st = lock(&self.st);
            if st.pending_mode_id == id {
                st.cli_mode = prev_cli;
                st.pending_mode_id = prev_pending_id;
                st.pending_mode_to = prev_pending_to;
                self.store_mode(&prev_mode);
            }
        }
        r
    }

    pub(super) fn handle_control_response(&self, raw: &Value) {
        if raw.is_null() || self.title_response(raw) {
            return;
        }
        let s = |k: &str| raw.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let (subtype, request_id) = (s("subtype"), s("request_id"));
        if request_id.is_empty() {
            return;
        }
        let mut st = lock(&self.st);
        if request_id != st.pending_mode_id {
            return;
        }
        let target = std::mem::take(&mut st.pending_mode_to);
        st.pending_mode_id.clear();
        if subtype == "success" {
            if !target.is_empty() {
                self.store_mode(&target);
            }
        } else {
            // Claude Code refused set_permission_mode: the mode stays, and
            // the CLI's is put back to match it so a retry sends again.
            st.cli_mode = cli_mode(&self.mode_now());
        }
    }

    /// `reportedMode`: the mode a system line (init, status) says Claude
    /// Code runs in, when the session is in one of Claude Code's own modes
    /// and that is another: it is the session's mode then (工单 #200: what
    /// the session says is what runs). A session in a preset runs Claude
    /// Code in bypass, Aide's gate holding it to the preset: its mode stays
    /// that.
    pub(super) fn reported_mode(&self, b: &[u8]) -> String {
        let pm = match serde_json::from_slice::<Value>(b) {
            Ok(v) => v.get("permissionMode").and_then(Value::as_str).unwrap_or("").to_string(),
            Err(_) => return String::new(),
        };
        if !is_native(&pm) {
            return String::new();
        }
        let mut st = lock(&self.st);
        if !st.pending_mode_id.is_empty() && st.pending_mode_to == pm {
            st.pending_mode_id.clear();
            st.pending_mode_to.clear();
            st.cli_mode = pm.clone();
            self.store_mode(&pm);
            return pm;
        }
        {
            let mut m = lock(&self.mode);
            if !is_native(&m) || *m == pm {
                return String::new();
            }
            *m = pm.clone();
        }
        if st.pending_mode_id.is_empty() {
            st.cli_mode = pm.clone();
        }
        pm
    }

    /// `askPermission`: turns a permission request of Claude Code, in one
    /// of its own modes, into a question to the person (工单 #200): the call
    /// it would make, in its own words when it gives them, and why it asks;
    /// for ExitPlanMode, the plan. Allow lets this call go; Deny, or
    /// anything typed instead, refuses it, the text telling Claude what to
    /// do instead. Unanswered, the machine declines it in time, which
    /// refuses it.
    pub(super) fn ask_permission(&self, id: &str, raw: &Value) -> bool {
        if !raw.is_object() {
            return false;
        }
        let s = |k: &str| raw.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let tool_name = s("tool_name");
        if tool_name.is_empty() {
            return false;
        }
        let input = raw.get("input").cloned().unwrap_or(Value::Null);
        let clean = |t: &str| ANSI.replace_all(t, "").trim().to_string();
        let (header, text) = if tool_name == "ExitPlanMode" {
            let plan = input.get("plan").and_then(Value::as_str).unwrap_or("");
            ("Plan", format!("Claude Code's plan is ready. Go ahead with it?\n\n{}", clean(plan)).trim().to_string())
        } else {
            let mut text = clean(&s("title"));
            if text.is_empty() {
                text = format!("Claude Code asks to use {tool_name}");
                let sum = classify(&tool_name, &input).summary;
                if !sum.is_empty() {
                    text.push_str(&format!(": {sum}"));
                }
            }
            for more in [clean(&s("description")), clean(&s("decision_reason")), clean(&s("blocked_path"))] {
                if !more.is_empty() && !text.contains(&more) {
                    text.push('\n');
                    text.push_str(&more);
                }
            }
            ("Permission", text)
        };
        let q = Question {
            id: id.into(),
            items: vec![QuestionItem {
                id: "1".into(),
                header: header.into(),
                text,
                allow_other: true,
                options: vec![
                    QuestionOption { label: PERM_ALLOW.into(), description: "Let it go ahead, this once".into() },
                    QuestionOption {
                        label: PERM_DENY.into(),
                        description: "Refuse it; or type what it should do instead".into(),
                    },
                ],
                ..Default::default()
            }],
        };
        lock(&self.st).perms.insert(id.into(), PermRequest { tool_name, input });
        self.emit(Event { kind: EventKind::Question, question: Some(q), ..Default::default() });
        true
    }

    /// `answerPermission`: answers a permission question; None when id is
    /// not one.
    pub(super) async fn answer_permission(&self, id: &str, r: &Reply) -> Option<Result<(), Error>> {
        let perm = lock(&self.st).perms.remove(id)?;
        let (mut allow, mut why) = (false, r.message.trim().to_string());
        if !r.declined {
            for a in &r.answers {
                allow = a.selected.iter().any(|x| x == PERM_ALLOW) && !a.selected.iter().any(|x| x == PERM_DENY);
                let t = a.text.trim();
                if !t.is_empty() {
                    (allow, why) = (false, t.to_string());
                }
            }
        }
        if allow && perm.tool_name != "ExitPlanMode" {
            let d = self.gate.decide(classify(&perm.tool_name, &perm.input)).await;
            if !d.allow {
                allow = false;
                why = if d.reason.is_empty() { "not permitted by Aide".into() } else { d.reason };
            }
        }
        let resp = if allow {
            let input = match &perm.input {
                Value::Object(m) => m.clone(),
                _ => Map::new(),
            };
            json!({"behavior": "allow", "updatedInput": input})
        } else {
            let why = if why.is_empty() { "The person did not allow this.".to_string() } else { why };
            json!({"behavior": "deny", "message": why})
        };
        Some(
            self.write(json!({"type": "control_response",
                "response": {"subtype": "success", "request_id": id, "response": resp}}))
                .await,
        )
    }
}
