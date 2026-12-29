//! `miniassistant.go`: an out-of-band Explain or Translate of a selection,
//! with a lightweight model, adding nothing to the session it is of
//! (工单 #268).

use std::time::{Duration, Instant};

use aide_proto::aide::machine::v1::{RunMiniAssistantRequest, RunMiniAssistantResponse};
use aide_provider::{Decision, EventKind, Gate, StartSpec};
use connectrpc::ErrorCode;

use crate::clisessions::clip_line;
use crate::{Machine, Result, cerr, plain};

/// How long the turn may take.
const MINI_TIMEOUT: Duration = Duration::from_secs(45);

/// What tells a lightweight model, in order.
const LIGHT: [&str; 7] = ["haiku", "mini", "flash", "nano", "lite", "small", "fast"];

/// Go's `os.MkdirTemp("", "aide-mini-assistant-*")`, removed when dropped.
struct Scratch(std::path::PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Machine {
    /// `RunMiniAssistant`.
    pub(crate) async fn run_mini_assistant(&self, req: &RunMiniAssistantRequest) -> Result<RunMiniAssistantResponse> {
        if req.selected_text.trim().is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "selected_text is required"));
        }
        let action = req.action.trim().to_lowercase();
        if action != "explain" && action != "translate" {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("action must be explain or translate (got {:?})", req.action),
            ));
        }
        // The engine and account of the session it is of (read only), else
        // the first agent available here.
        let (mut agent, mut account) = (String::new(), String::new());
        let sid = req.session_id.trim();
        if !sid.is_empty()
            && let Ok(Some(r)) = self.st.session(sid)
        {
            (agent, account) = (r.agent, r.account);
        }
        if agent.is_empty() {
            agent = self.first_available_agent();
        }
        if agent.is_empty() {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                "no coding agent is available on this machine for Mini Assistant",
            ));
        }
        let Some(prov) = self.provider(&agent) else {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("agent {agent:?} is not available on this machine"),
            ));
        };
        let light = self.pick_lightweight_model(&agent);
        let prompt = build_prompt(&action, &req.selected_text, &req.target_language, &req.context_excerpt);
        let dir = std::env::temp_dir().join(format!("aide-mini-assistant-{}", crate::sessions::new_ulid()));
        std::fs::create_dir(&dir).map_err(|e| plain(format!("mkdir {}: {e}", dir.display())))?;
        let scratch = Scratch(dir);
        let at = scratch.0.to_string_lossy().into_owned();
        let mut spec = StartSpec {
            work_dir: at.clone(),
            temp_dir: at,
            prompt,
            model: light.clone(),
            ephemeral: true,
            gate: Some(Gate::new(|_| Decision::deny("mini assistant is read-only and does not use tools"))),
            ..Default::default()
        };
        let mut _hold = crate::agentaccounts::AccountHold::default();
        if let Ok(a) = self.account_env(&agent, &account) {
            spec.env = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
            spec.env.extend(a.env);
            _hold = a.hold;
        }
        let start = Instant::now();
        let run = async {
            let started = prov
                .start(spec)
                .await
                .map_err(|e| cerr(ErrorCode::Unavailable, format!("mini assistant failed to start {agent}: {e}")))?;
            let (sess, mut events) = (started.session, started.events);
            let res = async {
                let (mut result, mut draft) = (String::new(), String::new());
                while let Some(ev) = events.recv().await {
                    match ev.kind {
                        EventKind::AgentDraft => draft.push_str(&ev.text),
                        EventKind::AgentMessage => {
                            let t = ev.text.trim();
                            if !t.is_empty() {
                                if !result.is_empty() {
                                    result.push('\n');
                                }
                                result.push_str(t);
                            }
                        }
                        EventKind::TurnCompleted => {
                            if ev.is_error {
                                let t = if ev.text.is_empty() { "turn failed" } else { &ev.text };
                                return Err(cerr(ErrorCode::Internal, format!("mini assistant error: {t}")));
                            }
                            if result.is_empty() && !ev.text.trim().is_empty() {
                                result.push_str(ev.text.trim());
                            }
                            break;
                        }
                        _ => {}
                    }
                }
                let mut text = result.trim().to_string();
                if text.is_empty() {
                    text = draft.trim().to_string();
                }
                Ok(text)
            }
            .await;
            let _ = sess.close().await;
            res
        };
        let text = tokio::time::timeout(MINI_TIMEOUT, run)
            .await
            .map_err(|_| cerr(ErrorCode::DeadlineExceeded, "mini assistant timed out"))??;
        drop(scratch);
        Ok(RunMiniAssistantResponse {
            result: text,
            agent,
            model: light,
            millis: start.elapsed().as_millis() as u32,
            ..Default::default()
        })
    }

    /// `firstAvailableAgent`: the first agent available here, in Aide's
    /// order; else any it has.
    fn first_available_agent(&self) -> String {
        let c = self.mu.lock().unwrap();
        for name in crate::machine::agent_names() {
            if c.infos.get(&name).is_some_and(|i| i.available) {
                return name;
            }
        }
        self.cfg.providers.keys().next().cloned().unwrap_or_default()
    }

    /// `pickLightweightModel`: the agent's first model whose id or name
    /// says it is light; "" its default.
    fn pick_lightweight_model(&self, agent: &str) -> String {
        let info = self.mu.lock().unwrap().infos.get(agent).cloned().unwrap_or_default();
        for kw in LIGHT {
            for m in &info.models {
                if m.id.to_lowercase().contains(kw) || m.name.to_lowercase().contains(kw) {
                    return m.id.clone();
                }
            }
        }
        String::new()
    }
}

/// `buildMiniAssistantPrompt`.
fn build_prompt(action: &str, selected: &str, target_lang: &str, excerpt: &str) -> String {
    let selected = selected.trim();
    if action == "translate" {
        let lang = match target_lang.trim() {
            "" => "简体中文",
            l => l,
        };
        return format!(
            "请将以下选中的文本准确、自然地翻译为{lang}。不要调用任何工具，直接给出翻译结果：\n\n```\n{selected}\n```"
        );
    }
    let mut sb = String::from(
        "请用简洁清晰的语言解释以下选中的内容（术语、代码含义或要点）。不要调用任何工具，直接给出解释：\n\n",
    );
    sb.push_str(&format!("```\n{selected}\n```"));
    if !excerpt.trim().is_empty() {
        sb.push_str(&format!("\n\n参考上下文片段：\n{}", clip_line(excerpt, 500)));
    }
    sb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts() {
        let t = build_prompt("translate", " hi ", "", "");
        assert!(t.contains("翻译为简体中文") && t.ends_with("```\nhi\n```"));
        assert!(build_prompt("translate", "hi", "English", "").contains("翻译为English"));
        let e = build_prompt("explain", "x", "", " a \n b ");
        assert!(e.ends_with("```\nx\n```\n\n参考上下文片段：\na b"));
        assert!(!build_prompt("explain", "x", "", " ").contains("参考"));
    }
}
