//! `aided config`'s file in YAML, as go.yaml.in/yaml/v3 writes and reads
//! machine.ConfigFile: four-space indent, a section left out when empty
//! (omitempty), strings quoted where YAML would read them as something
//! else, and every field known (KnownFields).

use aide_machine::{ConfigAgentDefaults, ConfigCustomAgent, ConfigEnv, ConfigFile, ConfigProject};
use yaml_rust2::Yaml;

/// Whether YAML 1.1 (which yaml.v3 still quotes for) would read s as
/// something else than a string.
fn resolves_otherwise(s: &str) -> bool {
    const WORDS: &[&str] = &[
        "", "~", "null", "Null", "NULL", "true", "True", "TRUE", "false", "False", "FALSE", "yes", "Yes", "YES", "no",
        "No", "NO", "on", "On", "ON", "off", "Off", "OFF", "y", "Y", "n", "N", ".inf", ".Inf", ".INF", "-.inf",
        "-.Inf", "-.INF", "+.inf", ".nan", ".NaN", ".NAN", "<<",
    ];
    if WORDS.contains(&s) {
        return true;
    }
    let t = s.replace('_', "");
    let digits = t.strip_prefix(['+', '-']).unwrap_or(&t);
    if digits.parse::<u64>().is_ok() {
        return true;
    }
    for (p, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(r) = digits.strip_prefix(p)
            && !r.is_empty()
            && u64::from_str_radix(r, radix).is_ok()
        {
            return true;
        }
    }
    let first = digits.chars().next();
    if first.is_some_and(|c| c.is_ascii_digit() || c == '.')
        && digits.parse::<f64>().is_ok()
        && !digits.chars().any(|c| c.is_alphabetic() && c != 'e' && c != 'E')
    {
        return true;
    }
    // Base 60 (12:30) and timestamps (2024-01-01…).
    let b60 = digits.split(':').collect::<Vec<_>>();
    if b60.len() > 1 && b60.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit() || c == '.')) {
        return true;
    }
    let b = s.as_bytes();
    b.len() >= 8
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && s[5..].split(|c: char| !c.is_ascii_digit()).next().is_some_and(|m| !m.is_empty() && m.len() <= 2)
}

/// A scalar as yaml.v3 writes it.
fn scalar(s: &str) -> String {
    let dq = |s: &str| {
        let mut o = String::from("\"");
        for c in s.chars() {
            match c {
                '"' => o.push_str("\\\""),
                '\\' => o.push_str("\\\\"),
                '\n' => o.push_str("\\n"),
                '\t' => o.push_str("\\t"),
                '\r' => o.push_str("\\r"),
                c if c.is_control() => o.push_str(&format!("\\x{:02X}", c as u32)),
                c => o.push(c),
            }
        }
        o.push('"');
        o
    };
    if resolves_otherwise(s) || s.chars().any(|c| c.is_control()) {
        return dq(s);
    }
    let first = s.chars().next().unwrap_or(' ');
    let plain = !"#@`%[]{}*&!|>'\",".contains(first)
        && first != ' '
        && !s.ends_with(' ')
        && !s.ends_with(':')
        && !s.contains(": ")
        && !s.contains(" #")
        && !(matches!(first, '-' | '?' | ':') && (s.len() == 1 || s[1..].starts_with(' ')));
    if plain { s.to_string() } else { format!("'{}'", s.replace('\'', "''")) }
}

/// A mapping's fields, in order: (key, value) with value already written
/// (a scalar, or a block starting with a newline).
struct Map(Vec<(&'static str, String)>);

impl Map {
    fn s(&mut self, k: &'static str, v: &str, omit: bool) {
        if !(omit && v.is_empty()) {
            self.0.push((k, format!(" {}", scalar(v))));
        }
    }

    fn list(&mut self, k: &'static str, v: &[String], indent: usize) {
        if !v.is_empty() {
            let mut b = String::new();
            for x in v {
                b.push_str(&format!("\n{}- {}", " ".repeat(indent), scalar(x)));
            }
            self.0.push((k, b));
        }
    }

    fn maps(&mut self, k: &'static str, v: Vec<Map>, indent: usize) {
        if !v.is_empty() {
            let mut b = String::new();
            for m in v {
                b.push('\n');
                b.push_str(&" ".repeat(indent));
                b.push_str("- ");
                b.push_str(&m.write(indent + 2));
            }
            self.0.push((k, b));
        }
    }

    /// The fields at indent, the first one's indent already written (the
    /// top level's none, an item's after its "- ").
    fn write(&self, indent: usize) -> String {
        let mut out = String::new();
        for (i, (k, v)) in self.0.iter().enumerate() {
            if i > 0 {
                out.push('\n');
                out.push_str(&" ".repeat(indent));
            }
            out.push_str(k);
            out.push(':');
            out.push_str(v);
        }
        out
    }
}

/// `yaml.Marshal(ConfigFile)`.
pub fn marshal(c: &ConfigFile) -> String {
    let mut m = Map(Vec::new());
    m.0.push(("version", format!(" {}", c.version)));
    if let Some(roots) = &c.workspace_roots {
        if roots.is_empty() {
            m.0.push(("workspace_roots", " []".into()));
        } else {
            m.list("workspace_roots", roots, 4);
        }
    }
    let projects = c
        .projects
        .iter()
        .map(|p| {
            let mut x = Map(Vec::new());
            x.s("id", &p.id, false);
            x.s("path", &p.path, false);
            x.s("workspace", &p.workspace, false);
            x.s("base", &p.base, true);
            x.s("description", &p.description, true);
            x.list("agents", &p.agents, 8);
            x
        })
        .collect();
    m.maps("projects", projects, 4);
    let defaults = c
        .agent_defaults
        .iter()
        .map(|d| {
            let mut x = Map(Vec::new());
            x.s("agent", &d.agent, false);
            x.s("model", &d.model, true);
            x.s("effort", &d.effort, true);
            x.s("speed", &d.speed, true);
            x.s("mode", &d.mode, true);
            x.s("project", &d.project, true);
            x
        })
        .collect();
    m.maps("agent_defaults", defaults, 4);
    let customs = c
        .custom_agents
        .iter()
        .map(|a| {
            let mut x = Map(Vec::new());
            x.s("name", &a.name, false);
            x.s("command", &a.command, false);
            x.list("args", &a.args, 8);
            x.s("dir", &a.dir, true);
            let env = a
                .env
                .iter()
                .map(|e| {
                    let mut y = Map(Vec::new());
                    y.s("name", &e.name, false);
                    y.s("value", &e.value, true);
                    if e.secret {
                        y.0.push(("secret", " true".into()));
                    }
                    y
                })
                .collect();
            x.maps("env", env, 8);
            x
        })
        .collect();
    m.maps("custom_agents", customs, 4);
    let mut out = m.write(0);
    out.push('\n');
    out
}

/// What a scalar says, as a string field reads it.
fn text(y: &Yaml) -> Result<String, String> {
    match y {
        Yaml::String(s) | Yaml::Real(s) => Ok(s.clone()),
        Yaml::Integer(i) => Ok(i.to_string()),
        Yaml::Boolean(b) => Ok(b.to_string()),
        Yaml::Null => Ok(String::new()),
        _ => Err("cannot unmarshal into a string".into()),
    }
}

fn strings(y: &Yaml) -> Result<Vec<String>, String> {
    match y {
        Yaml::Null => Ok(Vec::new()),
        Yaml::Array(a) => a.iter().map(text).collect(),
        _ => Err("cannot unmarshal into []string".into()),
    }
}

/// Each field of a mapping, refusing one the type has not (KnownFields).
fn fields<'a>(y: &'a Yaml, ty: &str, known: &[&str]) -> Result<Vec<(String, &'a Yaml)>, String> {
    let Yaml::Hash(h) = y else {
        return if matches!(y, Yaml::Null) { Ok(Vec::new()) } else { Err(format!("cannot unmarshal into {ty}")) };
    };
    let mut out = Vec::new();
    for (k, v) in h {
        let k = text(k)?;
        if !known.contains(&k.as_str()) {
            return Err(format!("field {k} not found in type {ty}"));
        }
        out.push((k, v));
    }
    Ok(out)
}

fn list<T>(y: &Yaml, f: impl Fn(&Yaml) -> Result<T, String>) -> Result<Vec<T>, String> {
    match y {
        Yaml::Null => Ok(Vec::new()),
        Yaml::Array(a) => a.iter().map(f).collect(),
        _ => Err("cannot unmarshal into a list".into()),
    }
}

/// The file's ConfigFile, as yaml.v3 decodes it with KnownFields; an empty
/// file is an empty ConfigFile.
pub fn unmarshal(src: &str) -> Result<ConfigFile, String> {
    let docs = yaml_rust2::YamlLoader::load_from_str(src).map_err(|e| format!("yaml: {e}"))?;
    let Some(doc) = docs.first() else { return Ok(ConfigFile::default()) };
    let bad = |e: String| format!("yaml: unmarshal errors:\n  {e}");
    let mut c = ConfigFile::default();
    for (k, v) in fields(
        doc,
        "machine.ConfigFile",
        &["version", "workspace_roots", "projects", "agent_defaults", "custom_agents"],
    )
    .map_err(bad)?
    {
        match k.as_str() {
            "version" => {
                c.version = match v {
                    Yaml::Integer(i) => *i,
                    Yaml::Null => 0,
                    other => return Err(bad(format!("cannot unmarshal {} into int", text(other).unwrap_or_default()))),
                }
            }
            "workspace_roots" => c.workspace_roots = Some(strings(v).map_err(bad)?),
            "projects" => {
                c.projects = list(v, |p| {
                    let mut x = ConfigProject::default();
                    for (k, v) in fields(
                        p,
                        "machine.ConfigProject",
                        &["id", "path", "workspace", "base", "description", "agents"],
                    )? {
                        match k.as_str() {
                            "id" => x.id = text(v)?,
                            "path" => x.path = text(v)?,
                            "workspace" => x.workspace = text(v)?,
                            "base" => x.base = text(v)?,
                            "description" => x.description = text(v)?,
                            _ => x.agents = strings(v)?,
                        }
                    }
                    Ok(x)
                })
                .map_err(bad)?
            }
            "agent_defaults" => {
                c.agent_defaults = list(v, |d| {
                    let mut x = ConfigAgentDefaults::default();
                    for (k, v) in fields(
                        d,
                        "machine.ConfigAgentDefaults",
                        &["agent", "model", "effort", "speed", "mode", "project"],
                    )? {
                        let t = text(v)?;
                        match k.as_str() {
                            "agent" => x.agent = t,
                            "model" => x.model = t,
                            "effort" => x.effort = t,
                            "speed" => x.speed = t,
                            "mode" => x.mode = t,
                            _ => x.project = t,
                        }
                    }
                    Ok(x)
                })
                .map_err(bad)?
            }
            _ => {
                c.custom_agents = list(v, |a| {
                    let mut x = ConfigCustomAgent::default();
                    for (k, v) in fields(a, "machine.ConfigCustomAgent", &["name", "command", "args", "dir", "env"])? {
                        match k.as_str() {
                            "name" => x.name = text(v)?,
                            "command" => x.command = text(v)?,
                            "args" => x.args = strings(v)?,
                            "dir" => x.dir = text(v)?,
                            _ => {
                                x.env = list(v, |e| {
                                    let mut y = ConfigEnv::default();
                                    for (k, v) in fields(e, "machine.ConfigEnv", &["name", "value", "secret"])? {
                                        match k.as_str() {
                                            "name" => y.name = text(v)?,
                                            "value" => y.value = text(v)?,
                                            _ => y.secret = matches!(v, Yaml::Boolean(true)),
                                        }
                                    }
                                    Ok(y)
                                })?
                            }
                        }
                    }
                    Ok(x)
                })
                .map_err(bad)?
            }
        }
    }
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What yaml.v3 writes for the same file (made with Go's yaml.Marshal).
    const GOLD: &str = "version: 1
workspace_roots:
    - /srv/code
    - /home/u/a b
projects:
    - id: app
      path: /srv/code/app
      workspace: worktree
      base: main
      agents:
        - claude
        - codex
    - id: notes
      path: /srv/code/notes
      workspace: in_place
      description: 'my: notes #1'
agent_defaults:
    - agent: claude
      model: opus
      effort: high
custom_agents:
    - name: x
      command: run
      args:
        - --a
        - \"true\"
        - \"1\"
      env:
        - name: K
          value: v
        - name: S
          secret: true
";

    fn sample() -> ConfigFile {
        ConfigFile {
            version: 1,
            workspace_roots: Some(vec!["/srv/code".into(), "/home/u/a b".into()]),
            projects: vec![
                ConfigProject {
                    id: "app".into(),
                    path: "/srv/code/app".into(),
                    workspace: "worktree".into(),
                    base: "main".into(),
                    agents: vec!["claude".into(), "codex".into()],
                    ..Default::default()
                },
                ConfigProject {
                    id: "notes".into(),
                    path: "/srv/code/notes".into(),
                    workspace: "in_place".into(),
                    description: "my: notes #1".into(),
                    ..Default::default()
                },
            ],
            agent_defaults: vec![ConfigAgentDefaults {
                agent: "claude".into(),
                model: "opus".into(),
                effort: "high".into(),
                ..Default::default()
            }],
            custom_agents: vec![ConfigCustomAgent {
                name: "x".into(),
                command: "run".into(),
                args: vec!["--a".into(), "true".into(), "1".into()],
                env: vec![
                    ConfigEnv { name: "K".into(), value: "v".into(), secret: false },
                    ConfigEnv { name: "S".into(), value: String::new(), secret: true },
                ],
                ..Default::default()
            }],
        }
    }

    #[test]
    fn written_as_yaml_v3_writes_it() {
        assert_eq!(marshal(&sample()), GOLD);
        let empty = ConfigFile { version: 1, workspace_roots: Some(vec![]), ..Default::default() };
        assert_eq!(marshal(&empty), "version: 1\nworkspace_roots: []\n");
        assert_eq!(marshal(&ConfigFile { version: 1, ..Default::default() }), "version: 1\n");
    }

    #[test]
    fn read_back_the_same() {
        assert_eq!(unmarshal(GOLD).unwrap(), sample());
        assert_eq!(unmarshal("").unwrap(), ConfigFile::default());
        let e = unmarshal("version: 1\nprojectz: []\n").unwrap_err();
        assert_eq!(e, "yaml: unmarshal errors:\n  field projectz not found in type machine.ConfigFile");
    }

    #[test]
    fn scalars_quoted_as_yaml_v3_quotes_them() {
        for (s, want) in [
            ("", "\"\""),
            ("true", "\"true\""),
            ("1", "\"1\""),
            ("a: b", "'a: b'"),
            ("-x", "-x"),
            ("#c", "'#c'"),
            ("x #y", "'x #y'"),
            ("null", "\"null\""),
            ("~", "\"~\""),
            ("yes", "\"yes\""),
            ("1.5", "\"1.5\""),
            ("0x1f", "\"0x1f\""),
            ("it's", "it's"),
            ("a\"b", "a\"b"),
            (" lead", "' lead'"),
            ("tab\there", "\"tab\\there\""),
            ("é", "é"),
            ("2024-01-01", "\"2024-01-01\""),
            ("@at", "'@at'"),
            ("`bt", "'`bt'"),
            ("%p", "'%p'"),
            ("a,b", "a,b"),
            ("[x", "'[x'"),
            ("{x", "'{x'"),
            ("*x", "'*x'"),
            ("&x", "'&x'"),
            ("!x", "'!x'"),
            ("|x", "'|x'"),
            (">x", "'>x'"),
            ("'q", "'''q'"),
            ("\"dq", "'\"dq'"),
            ("?x", "?x"),
            ("x:", "'x:'"),
            ("x: ", "'x: '"),
            ("on", "\"on\""),
            ("off", "\"off\""),
            ("NO", "\"NO\""),
            (".inf", "\".inf\""),
            ("1e3", "\"1e3\""),
            ("+1", "\"+1\""),
            ("0o17", "\"0o17\""),
            ("12:30", "\"12:30\""),
        ] {
            assert_eq!(scalar(s), want, "{s:?}");
        }
    }
}
