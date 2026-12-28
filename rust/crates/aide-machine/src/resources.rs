//! `resources.go`: the skills and MCP servers installed on this machine,
//! for Saved Agents' configuration and their strict check as a session
//! starts (工单 #267).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use aide_proto::aide::machine::v1::{ListMachineResourcesResponse, MachineMCPServer, MachineSkill};
use aide_provider::McpServer;
use connectrpc::ErrorCode;

use crate::sessions::{Sessions, reason};
use crate::{Machine, Result};

/// `discoveredMCP`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DiscoveredMcp {
    pub(crate) name: String,
    pub(crate) source: String,
    pub(crate) command: String,
    pub(crate) args: Vec<String>,
    pub(crate) env: BTreeMap<String, String>,
}

/// `discoveredSkill`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DiscoveredSkill {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) path: String,
    pub(crate) content: String,
}

fn join(a: &str, parts: &[&str]) -> String {
    let mut p = std::path::PathBuf::from(a);
    for x in parts {
        p.push(x);
    }
    p.to_string_lossy().into_owned()
}

/// `discoverResources`: the skills and MCP servers a session in the project
/// at project_path ("": none) could use, each by name, sorted.
pub(crate) fn discover_resources(data_dir: &str, project_path: &str) -> (Vec<DiscoveredSkill>, Vec<DiscoveredMcp>) {
    let home = crate::roots::home_dir().unwrap_or_default();
    let mut skill_roots = Vec::new();
    if !project_path.is_empty() {
        skill_roots.push(join(project_path, &[".claude", "skills"]));
        skill_roots.push(join(project_path, &[".aide", "skills"]));
        skill_roots.push(join(project_path, &["skills"]));
    }
    if !data_dir.is_empty() {
        skill_roots.push(join(data_dir, &["skills"]));
    }
    if !home.is_empty() {
        skill_roots.push(join(&home, &[".aide", "skills"]));
        skill_roots.push(join(&home, &[".claude", "skills"]));
        skill_roots.push(join(&home, &[".codex", "skills"]));
    }
    let extra = std::env::var("AIDE_SKILLS_DIR").unwrap_or_default();
    if !extra.trim().is_empty() {
        skill_roots.insert(0, extra.trim().to_string());
    }

    let mut skills = Vec::new();
    let mut seen = HashSet::new();
    for root in &skill_roots {
        let Ok(rd) = std::fs::read_dir(root) else { continue };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let mut name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let mut skill_file = String::new();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                let c = join(root, &[&name, "SKILL.md"]);
                if std::fs::metadata(&c).is_ok() {
                    skill_file = c;
                }
            } else if name.to_lowercase().ends_with(".md") {
                skill_file = join(root, &[&name]);
                if let Some(i) = name.rfind('.') {
                    name.truncate(i);
                }
            }
            if skill_file.is_empty() {
                continue;
            }
            let key = name.to_lowercase();
            if seen.contains(&key) {
                continue;
            }
            let Ok(raw) = std::fs::read(&skill_file) else { continue };
            let raw = String::from_utf8_lossy(&raw).into_owned();
            seen.insert(key);
            skills.push(DiscoveredSkill {
                name,
                description: extract_skill_description(&raw),
                path: skill_file,
                content: raw.trim().to_string(),
            });
        }
    }

    let mut mcps: Vec<DiscoveredMcp> = Vec::new();
    let mut seen_mcp = HashSet::new();
    let mut add = |m: DiscoveredMcp| {
        let key = m.name.trim().to_lowercase();
        if key.is_empty() || !seen_mcp.insert(key) {
            return;
        }
        mcps.push(m);
    };
    let mut configs: Vec<(String, &str)> = Vec::new();
    let extra = std::env::var("AIDE_MCP_CONFIG").unwrap_or_default();
    if !extra.trim().is_empty() {
        configs.push((extra.trim().to_string(), "aide"));
    }
    if !data_dir.is_empty() {
        configs.push((join(data_dir, &["mcp.json"]), "aide"));
    }
    if !project_path.is_empty() {
        configs.push((join(project_path, &[".mcp.json"]), "project"));
    }
    if !home.is_empty() {
        configs.push((join(&home, &[".aide", "mcp.json"]), "aide"));
        configs.push((join(&home, &[".claude.json"]), "claude"));
        configs.push((join(&home, &[".claude", "settings.json"]), "claude"));
    }
    for (path, source) in &configs {
        for m in parse_mcp_json_file(path, source) {
            add(m);
        }
    }
    if !home.is_empty() {
        for m in parse_codex_mcp_toml(&join(&home, &[".codex", "config.toml"])) {
            add(m);
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    mcps.sort_by(|a, b| a.name.cmp(&b.name));
    (skills, mcps)
}

/// `extractSkillDescription`: a skill's description: its front matter's,
/// else its first line of text (120 bytes at most).
pub(crate) fn extract_skill_description(raw: &str) -> String {
    for line in raw.split('\n') {
        let line = line.trim();
        if line.to_lowercase().starts_with("description:") {
            return line["description:".len()..].trim().trim_matches(|c| c == '"' || c == '\'').to_string();
        }
    }
    for line in raw.split('\n') {
        let line = line.trim();
        if line.is_empty() || line == "---" || line.starts_with('#') {
            continue;
        }
        if line.len() > 120 {
            // Go cuts at byte 120: a cut rune shows as U+FFFD, as Go's
            // string conversion would show it.
            return String::from_utf8_lossy(&line.as_bytes()[..120]).into_owned() + "…";
        }
        return line.to_string();
    }
    String::new()
}

/// `parseMCPJSONFile`: the servers of a JSON file's "mcpServers".
fn parse_mcp_json_file(path: &str, source: &str) -> Vec<DiscoveredMcp> {
    let Ok(b) = std::fs::read(path) else { return Vec::new() };
    #[derive(serde::Deserialize)]
    struct Srv {
        #[serde(default, deserialize_with = "crate::sessionmeta::nullable")]
        command: String,
        #[serde(default, deserialize_with = "crate::sessionmeta::nullable")]
        args: Vec<String>,
        #[serde(default, deserialize_with = "crate::sessionmeta::nullable")]
        env: BTreeMap<String, String>,
    }
    #[derive(serde::Deserialize)]
    struct Root {
        #[serde(rename = "mcpServers", default, deserialize_with = "crate::sessionmeta::nullable")]
        mcp_servers: HashMap<String, Srv>,
    }
    let Ok(root) = serde_json::from_slice::<Root>(&b) else { return Vec::new() };
    let mut out: Vec<DiscoveredMcp> = root
        .mcp_servers
        .into_iter()
        .map(|(name, s)| DiscoveredMcp { name, source: source.into(), command: s.command, args: s.args, env: s.env })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

static CODEX_MCP_SECTION: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?m)^\s*\[mcp_servers\.([^\]]+)\]").unwrap());

/// `parseCodexMCPToml`: the names of Codex's MCP servers.
fn parse_codex_mcp_toml(path: &str) -> Vec<DiscoveredMcp> {
    let Ok(b) = std::fs::read(path) else { return Vec::new() };
    let s = String::from_utf8_lossy(&b);
    CODEX_MCP_SECTION
        .captures_iter(&s)
        .filter_map(|c| {
            let name = c[1].trim().trim_matches(|c| c == '"' || c == '\'').to_string();
            (!name.is_empty()).then(|| DiscoveredMcp { name, source: "codex".into(), ..Default::default() })
        })
        .collect()
}

impl Machine {
    /// `ListMachineResources`: the skills and MCP servers installed here
    /// (工单 #267).
    pub(crate) fn list_machine_resources(&self) -> ListMachineResourcesResponse {
        let (skills, mcps) = discover_resources(&self.cfg.data_dir.to_string_lossy(), "");
        ListMachineResourcesResponse {
            skills: skills
                .into_iter()
                .map(|s| MachineSkill { name: s.name, description: s.description, path: s.path, ..Default::default() })
                .collect(),
            mcp_servers: mcps
                .into_iter()
                .map(|m| MachineMCPServer { name: m.name, source: m.source, ..Default::default() })
                .collect(),
            ..Default::default()
        }
    }
}

impl Sessions {
    /// `resolveSavedAgentRecipe`: checks every skill and MCP server a
    /// start's recipe names (工单 #267): a missing one fails it
    /// (FAILED_PRECONDITION), never starts it without. The instructions are
    /// the system prompt and the skills' documents.
    pub(crate) fn resolve_saved_agent_recipe(
        &self,
        project_path: &str,
        system_prompt: &str,
        req_skills: &[String],
        req_mcp: &[String],
    ) -> Result<(String, Vec<McpServer>)> {
        if req_skills.is_empty() && req_mcp.is_empty() {
            return Ok((system_prompt.trim().to_string(), Vec::new()));
        }
        let (skills, mcps) = discover_resources(&self.data_dir, project_path);
        resolve_recipe(&skills, &mcps, system_prompt, req_skills, req_mcp)
    }
}

/// resolveSavedAgentRecipe's check, on what was discovered.
fn resolve_recipe(
    skills: &[DiscoveredSkill],
    mcps: &[DiscoveredMcp],
    system_prompt: &str,
    req_skills: &[String],
    req_mcp: &[String],
) -> Result<(String, Vec<McpServer>)> {
    let skill_by: HashMap<String, &DiscoveredSkill> = skills.iter().map(|s| (s.name.to_lowercase(), s)).collect();
    let mcp_by: HashMap<String, &DiscoveredMcp> = mcps.iter().map(|m| (m.name.to_lowercase(), m)).collect();
    let (mut missing_skills, mut missing_mcp, mut docs, mut servers) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for name in req_skills.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        match skill_by.get(&name.to_lowercase()) {
            None => missing_skills.push(name.to_string()),
            Some(sk) => docs.push(format!("[Skill: {}]\n{}", sk.name, sk.content)),
        }
    }
    for name in req_mcp.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        match mcp_by.get(&name.to_lowercase()) {
            None => missing_mcp.push(name.to_string()),
            Some(m) if !m.command.is_empty() => servers.push(McpServer {
                name: m.name.clone(),
                command: m.command.clone(),
                args: m.args.clone(),
                env: m.env.clone(),
            }),
            Some(_) => {}
        }
    }
    if !missing_skills.is_empty() || !missing_mcp.is_empty() {
        let mut parts = Vec::new();
        if !missing_skills.is_empty() {
            parts.push(format!("missing skills: {}", missing_skills.join(", ")));
        }
        if !missing_mcp.is_empty() {
            parts.push(format!("missing MCP servers: {}", missing_mcp.join(", ")));
        }
        let (ms, mm) = (missing_skills.join(", "), missing_mcp.join(", "));
        return Err(reason(
            ErrorCode::FailedPrecondition,
            "saved_agent_missing_dependency",
            format!("saved agent recipe cannot start ({})", parts.join("; ")),
            &[("missing_skills", &ms), ("missing_mcp", &mm)],
        ));
    }
    let mut parts = Vec::new();
    let sp = system_prompt.trim();
    if !sp.is_empty() {
        parts.push(sp.to_string());
    }
    parts.extend(docs);
    Ok((parts.join("\n\n"), servers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_descriptions() {
        assert_eq!(extract_skill_description("---\nname: x\ndescription: \"Does it\"\n---\n"), "Does it");
        assert_eq!(extract_skill_description("# Title\n\nFirst line.\nSecond"), "First line.");
        let long = "a".repeat(130);
        assert_eq!(extract_skill_description(&long), format!("{}…", &long[..120]));
        assert_eq!(extract_skill_description("---\n# only\n"), "");
    }

    #[test]
    fn discovers_project_skills_and_mcp() {
        let d = tempfile::tempdir().unwrap();
        let proj = d.path().join("p");
        std::fs::create_dir_all(proj.join(".claude/skills/review")).unwrap();
        std::fs::write(proj.join(".claude/skills/review/SKILL.md"), "description: reviews\nbody").unwrap();
        std::fs::create_dir_all(proj.join("skills")).unwrap();
        std::fs::write(proj.join("skills/Review.md"), "dup").unwrap();
        std::fs::write(proj.join("skills/notes.md"), "Notes skill").unwrap();
        std::fs::write(
            proj.join(".mcp.json"),
            r#"{"mcpServers":{"fs":{"command":"fs-mcp","args":["-x"],"env":{"A":"1"}},"bare":{}}}"#,
        )
        .unwrap();
        let (skills, mcps) = discover_resources("", &proj.to_string_lossy());
        let names: Vec<_> = skills.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"review") && names.contains(&"notes"), "{names:?}");
        assert!(!names.contains(&"Review"));
        let fs = mcps.iter().find(|m| m.name == "fs").unwrap();
        assert_eq!(
            (fs.source.as_str(), fs.command.as_str(), fs.args.clone()),
            ("project", "fs-mcp", vec!["-x".to_string()])
        );
        assert!(mcps.iter().any(|m| m.name == "bare"));
    }

    #[test]
    fn codex_toml_names() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        std::fs::write(&p, "[mcp_servers.one]\ncommand='x'\n  [mcp_servers.\"two\"]\n[other]\n").unwrap();
        let names: Vec<_> = parse_codex_mcp_toml(&p.to_string_lossy()).into_iter().map(|m| m.name).collect();
        assert_eq!(names, ["one", "two"]);
    }

    #[test]
    fn recipe_strict() {
        let skills = vec![DiscoveredSkill { name: "Review".into(), content: "do review".into(), ..Default::default() }];
        let mcps = vec![
            DiscoveredMcp { name: "fs".into(), command: "fs-mcp".into(), ..Default::default() },
            DiscoveredMcp { name: "codexonly".into(), ..Default::default() },
        ];
        let (ins, srv) =
            resolve_recipe(&skills, &mcps, " be brief ", &["review".into()], &["FS".into(), "codexonly".into()])
                .unwrap();
        assert_eq!(ins, "be brief\n\n[Skill: Review]\ndo review");
        assert_eq!(srv.len(), 1);
        let e = resolve_recipe(&skills, &mcps, "", &["nope".into(), " ".into()], &["gone".into()]).unwrap_err();
        assert_eq!(e.code, ErrorCode::FailedPrecondition);
        assert_eq!(
            crate::text(&e),
            "saved agent recipe cannot start (missing skills: nope; missing MCP servers: gone)"
        );
    }
}
