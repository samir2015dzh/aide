//! `kickoff.go`: the kickoff pack an Antigravity session's first turn is
//! given (工单 #209): how to work, and a snapshot of its workspace, at most
//! 1500 bytes, which spares the agent its exploratory commands. Whether an
//! agent's sessions get one is the owner's setting (AdminCommand
//! set_agent_kickoff_pack, kept in kv "agent_kickoff_pack"); M1.6's
//! prepare builds it.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use aide_identity::pb::SetAgentKickoffPack;

use crate::pending_m51::{self as agyignore, Rules};
use crate::sessionmeta::go_marshal;
use crate::{Machine, Result, plain};

/// `kAgentKickoffPack`.
pub(crate) const K_AGENT_KICKOFF_PACK: &str = "agent_kickoff_pack";

/// `MaxKickoffPackBytes` bounds the whole injected
/// `<antigravity_kickoff_pack>` block (guidance and the workspace
/// snapshot), in UTF-8 bytes.
pub const MAX_KICKOFF_PACK_BYTES: usize = 1500;

/// `AntigravityKickoffGuidance`: the startup behavior guidance injected for
/// Antigravity's turn 1 when the kickoff pack is on (工单 #209). Every line
/// starts with "- " so test stand-ins (fake, fakeacp) never take guidance
/// lines for scripted commands.
pub const ANTIGRAVITY_KICKOFF_GUIDANCE: &str = "\
- Read the startup workspace snapshot first instead of running exploratory ls or git status commands.\n\
- Output a Markdown checklist (- [ ] / - [/] / - [x]) before multi-step work and emit concise 1-2 sentence progress updates at milestones.\n\
- Issue independent searches and file reads in parallel in the same turn, and prefer batch_search, quick_outline, and apply_edits MCP tools.\n\
- Respect .antigravityignore rules unless a path is explicitly requested.";

/// The owner's kickoff pack settings, by agent (Go's `kickoffPacks`, under
/// the machine's mu).
#[derive(Default)]
pub(crate) struct KickoffPacks {
    mu: Mutex<HashMap<String, bool>>,
}

impl Machine {
    /// `loadAgentKickoffPacks`.
    pub(crate) fn load_agent_kickoff_packs(&self) {
        let m: HashMap<String, bool> = match self.st.get(K_AGENT_KICKOFF_PACK) {
            Ok(Some(b)) if !b.is_empty() => serde_json::from_slice(&b).unwrap_or_default(),
            _ => HashMap::new(),
        };
        *self.kickoff_packs.mu.lock().unwrap() = m;
    }

    /// `kickoffEnabled`: agent's first turns get the kickoff pack; by
    /// default only Antigravity's.
    pub(crate) fn kickoff_enabled(&self, agent: &str) -> bool {
        match self.kickoff_packs.mu.lock().unwrap().get(agent) {
            Some(v) => *v,
            None => agent == "antigravity",
        }
    }

    /// `setAgentKickoffPack`.
    pub(crate) fn set_agent_kickoff_pack(&self, c: Option<&SetAgentKickoffPack>) -> Result<()> {
        let Some(c) = c.filter(|c| !c.agent.trim().is_empty()) else {
            return Err(plain("which coding agent?"));
        };
        if !self.known_agent(&c.agent) {
            return Err(plain("no such coding agent"));
        }
        let cp: BTreeMap<String, bool> = {
            let mut m = self.kickoff_packs.mu.lock().unwrap();
            m.insert(c.agent.clone(), c.enabled);
            m.iter().map(|(k, v)| (k.clone(), *v)).collect()
        };
        self.st.set(K_AGENT_KICKOFF_PACK, &go_marshal(&cp))?;
        self.kick_status();
        Ok(())
    }
}

/// `buildAntigravityKickoffPack`: a bounded (at most 1500 UTF-8 bytes)
/// `<antigravity_kickoff_pack>…</antigravity_kickoff_pack>` block of the
/// guidance and a snapshot of work_dir that leaves out what
/// .antigravityignore does.
pub(crate) fn build_antigravity_kickoff_pack(proj_path: &str, work_dir: &str) -> String {
    const OPEN: &str = "<antigravity_kickoff_pack>\n";
    const CLOSE: &str = "\n</antigravity_kickoff_pack>";
    let rules = agyignore::load(proj_path, work_dir);
    let snap = build_workspace_snapshot(work_dir, rules.as_ref());
    let mut body = String::from("# Behavior Guidance\n");
    body.push_str(ANTIGRAVITY_KICKOFF_GUIDANCE);
    if !snap.is_empty() {
        body.push_str("\n# Workspace Snapshot\n");
        body.push_str(&snap);
    }
    let budget = MAX_KICKOFF_PACK_BYTES as isize - OPEN.len() as isize - CLOSE.len() as isize;
    format!("{OPEN}{}{CLOSE}", truncate_lines_utf8(&body, budget))
}

fn ignored(rules: Option<&Rules>, rel: &str, dir: bool) -> bool {
    rules.is_some_and(|r| r.ignored(rel, dir))
}

/// `buildWorkspaceSnapshot`.
pub(crate) fn build_workspace_snapshot(work_dir: &str, rules: Option<&Rules>) -> String {
    if work_dir.trim().is_empty() {
        return String::new();
    }
    let redact = aide_provider::redact;
    let mut lines = Vec::new();
    let two = Duration::from_secs(2);
    // 1. git status (--porcelain=v1 --branch)
    if let Ok(out) = crate::pending_m34::git_plain(work_dir, &["status", "--porcelain=v1", "--branch"], two) {
        let mut items: Vec<String> = Vec::new();
        for raw in out.trim().split('\n') {
            let raw = raw.trim_end_matches('\r');
            if raw.is_empty() {
                continue;
            }
            if let Some(b) = raw.strip_prefix("## ") {
                lines.push(format!("- git branch: {}", redact(b)));
                continue;
            }
            if raw.len() >= 4 {
                let mut rel = raw.get(3..).unwrap_or("").trim();
                if let Some(i) = rel.find(" -> ") {
                    rel = &rel[i + 4..];
                }
                if ignored(rules, rel, false) {
                    continue;
                }
            }
            items.push(raw.trim().to_string());
            if items.len() >= 8 {
                break;
            }
        }
        if items.is_empty() {
            lines.push("- git status: clean".to_string());
        } else {
            lines.push(format!("- git status: {}", redact(&items.join("; "))));
        }
    }
    // 2. Recent commits
    if let Ok(out) = crate::pending_m34::git_plain(work_dir, &["log", "-n", "3", "--format=%h %s"], two) {
        let commits: Vec<&str> = out.trim().split('\n').map(str::trim).filter(|s| !s.is_empty()).collect();
        if !commits.is_empty() {
            lines.push(format!("- recent commits: {}", redact(&commits.join(" | "))));
        }
    }
    // 3. Build / scripts summary
    let scripts = summarize_build_targets(work_dir, rules);
    if !scripts.is_empty() {
        lines.push(format!("- build/scripts: {}", redact(&scripts.join("; "))));
    }
    // 4. A two-level tree, less what .antigravityignore leaves out
    let tree = build_two_level_tree(work_dir, rules);
    if !tree.is_empty() {
        lines.push(format!("- workspace tree: {}", tree.join(", ")));
    }
    lines.join("\n")
}

fn makefile_target() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^([A-Za-z0-9][A-Za-z0-9._-]*)\s*:").expect("valid"))
}

/// `summarizeBuildTargets`.
pub(crate) fn summarize_build_targets(work_dir: &str, rules: Option<&Rules>) -> Vec<String> {
    let dir = Path::new(work_dir);
    let allowed = |name: &str| {
        if ignored(rules, name, false) {
            return false;
        }
        std::fs::symlink_metadata(dir.join(name)).is_ok_and(|m| m.file_type().is_file() && m.len() <= 256 << 10)
    };
    let read = |name: &str| std::fs::read(dir.join(name)).ok();
    let mut out = Vec::new();
    if allowed("package.json")
        && let Some(b) = read("package.json")
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&b)
        && let Some(s) = v.get("scripts").and_then(|s| s.as_object())
        && !s.is_empty()
    {
        let mut keys: Vec<&String> = s.keys().collect();
        keys.sort();
        keys.truncate(6);
        out.push(format!("package.json({})", keys.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(",")));
    }
    if allowed("Makefile")
        && let Some(b) = read("Makefile")
    {
        let text = String::from_utf8_lossy(&b);
        let mut targets: Vec<String> = Vec::new();
        for line in text.split('\n') {
            if let Some(c) = makefile_target().captures(line) {
                let t = &c[1];
                if t == ".PHONY" {
                    continue;
                }
                if !targets.iter().any(|x| x == t) {
                    targets.push(t.to_string());
                }
                if targets.len() >= 6 {
                    break;
                }
            }
        }
        if !targets.is_empty() {
            out.push(format!("Makefile({})", targets.join(",")));
        }
    }
    if allowed("go.mod")
        && let Some(b) = read("go.mod")
    {
        let text = String::from_utf8_lossy(&b);
        let module = text.split('\n').find_map(|l| l.trim().strip_prefix("module ").map(|v| v.trim().to_string()));
        match module.filter(|m| !m.is_empty()) {
            Some(m) => {
                let base = m.trim_end_matches('/').rsplit('/').next().unwrap_or(&m).to_string();
                out.push(format!("go.mod({base})"));
            }
            None => out.push("go.mod".to_string()),
        }
    }
    for mf in ["Cargo.toml", "pyproject.toml", "build.gradle", "build.gradle.kts"] {
        if allowed(mf) {
            out.push(mf.to_string());
        }
    }
    out
}

/// `os.ReadDir`: the entries of dir, sorted by name.
fn read_dir(dir: &Path) -> Option<Vec<(String, bool)>> {
    let mut v: Vec<(String, bool)> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.file_type().is_ok_and(|t| t.is_dir())))
        .collect();
    v.sort();
    Some(v)
}

/// `buildTwoLevelTree`.
pub(crate) fn build_two_level_tree(work_dir: &str, rules: Option<&Rules>) -> Vec<String> {
    let Some(entries) = read_dir(Path::new(work_dir)) else { return Vec::new() };
    let mut out = Vec::new();
    for (name, is_dir) in entries {
        if name == ".git" || name == agyignore::FILE_NAME {
            continue;
        }
        if ignored(rules, &name, is_dir) {
            continue;
        }
        if !is_dir {
            out.push(name);
            if out.len() >= 24 {
                break;
            }
            continue;
        }
        match read_dir(&Path::new(work_dir).join(&name)) {
            Some(subs) if !subs.is_empty() => {
                let mut shown = Vec::new();
                for (sub, sub_dir) in subs {
                    if sub == ".git" {
                        continue;
                    }
                    if ignored(rules, &format!("{name}/{sub}"), sub_dir) {
                        continue;
                    }
                    shown.push(if sub_dir { format!("{sub}/") } else { sub });
                    if shown.len() >= 5 {
                        break;
                    }
                }
                if shown.is_empty() {
                    out.push(format!("{name}/"));
                } else {
                    out.push(format!("{name}/{{{}}}", shown.join(",")));
                }
            }
            _ => out.push(format!("{name}/")),
        }
        if out.len() >= 24 {
            break;
        }
    }
    out
}

/// `truncateLinesUTF8`: s within max bytes, cut at a line's end when one is
/// in its second half, else at a character's.
pub(crate) fn truncate_lines_utf8(s: &str, max: isize) -> String {
    if max <= 0 {
        return String::new();
    }
    let max = max as usize;
    if s.len() <= max {
        return s.to_string();
    }
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    let sub = &s[..cut];
    match sub.rfind('\n') {
        Some(nl) if nl > max / 2 => sub[..nl].to_string(),
        _ => sub.trim_end_matches(['\r', '\n', ' ']).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_keeps_whole_lines_and_characters() {
        assert_eq!(truncate_lines_utf8("abc", 0), "");
        assert_eq!(truncate_lines_utf8("abc", 5), "abc");
        assert_eq!(truncate_lines_utf8("line one\nline two\nline three", 22), "line one\nline two");
        assert_eq!(truncate_lines_utf8("一二三四", 7), "一二");
        assert_eq!(truncate_lines_utf8("ab\ncdefghij", 8), "ab\ncdefg");
    }

    #[test]
    fn the_pack_is_bounded_and_snaps_the_workspace() {
        let d = tempfile::tempdir().unwrap();
        let w = d.path();
        std::fs::write(w.join("package.json"), r#"{"scripts":{"test":"x","build":"y"}}"#).unwrap();
        std::fs::write(w.join("Makefile"), ".PHONY: all\nall: build\nbuild:\n\tgo build\n").unwrap();
        std::fs::write(w.join("go.mod"), "module example.com/demo/app\n").unwrap();
        std::fs::create_dir_all(w.join("src/inner")).unwrap();
        std::fs::write(w.join("src/main.go"), "").unwrap();
        std::fs::create_dir(w.join("empty")).unwrap();
        for i in 0..200 {
            std::fs::write(w.join(format!("file{i:03}.txt")), "").unwrap();
        }
        let dir = w.to_str().unwrap();
        assert_eq!(
            summarize_build_targets(dir, None),
            ["package.json(build,test)", "Makefile(all,build)", "go.mod(app)"]
        );
        let tree = build_two_level_tree(dir, None);
        assert_eq!(tree.len(), 24);
        assert_eq!(tree[0], "Makefile");
        let pack = build_antigravity_kickoff_pack(dir, dir);
        assert!(pack.len() <= MAX_KICKOFF_PACK_BYTES, "{}", pack.len());
        assert!(pack.starts_with("<antigravity_kickoff_pack>\n# Behavior Guidance\n- Read the startup"));
        assert!(pack.ends_with("\n</antigravity_kickoff_pack>"));
        assert!(pack.contains("- build/scripts: package.json(build,test); Makefile(all,build); go.mod(app)"));
        assert!(build_workspace_snapshot(" ", None).is_empty());
    }

    #[test]
    fn the_setting_is_kept() {
        let (_d, n) = crate::machine::test_machine();
        assert!(n.kickoff_enabled("antigravity"));
        assert!(!n.kickoff_enabled("claude"));
        assert_eq!(crate::text(&n.set_agent_kickoff_pack(None).unwrap_err()), "which coding agent?");
        let c = |agent: &str, enabled| SetAgentKickoffPack { agent: agent.into(), enabled, ..Default::default() };
        assert_eq!(crate::text(&n.set_agent_kickoff_pack(Some(&c("nope", true))).unwrap_err()), "no such coding agent");
        n.set_agent_kickoff_pack(Some(&c("antigravity", false))).unwrap();
        n.set_agent_kickoff_pack(Some(&c("claude", true))).unwrap();
        assert_eq!(n.st.get(K_AGENT_KICKOFF_PACK).unwrap().unwrap(), br#"{"antigravity":false,"claude":true}"#);
        n.load_agent_kickoff_packs();
        assert!(!n.kickoff_enabled("antigravity"));
        assert!(n.kickoff_enabled("claude"));
    }
}
