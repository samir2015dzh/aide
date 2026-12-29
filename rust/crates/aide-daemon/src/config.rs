//! `aided config` (config.go): this machine's configuration exported as
//! YAML and applied from a file (docs/machine-ops.md §6), through the
//! running machine's control socket or the machine opened. Its JSON output
//! follows docs/cli-output.md.

use std::io::Read;

use aide_machine::{ConfigChange, ConfigError, ConfigFile, ConfigResult, control_request};

use crate::project::go;
use crate::{machine_dir, open_machine, rt};
use aide_cli::cobra::{Args, Cmd, Ctx, Fail, Flag};

/// `configHeader`: what opens an exported file.
const CONFIG_HEADER: &str = "# This machine's Aide configuration (aided config export).
# Restore it, here or on another machine: aided config apply -f <this file>
# No secret is in it: a custom agent's secret variable is named, not valued.
";

fn check_output(ctx: &Ctx) -> Result<String, Fail> {
    let o = ctx.str("output");
    if o != "text" && o != "json" {
        return Err(Fail::Msg(format!("-o is text or json, not {o:?}")));
    }
    Ok(o)
}

fn export(ctx: &mut Ctx) -> Result<(), Fail> {
    let output = check_output(ctx)?;
    let c: ConfigFile = rt().block_on(async {
        match control_request(&machine_dir(ctx), "GET", "/config", Vec::new()).await.map_err(|e| go(&e))? {
            Some(out) => Ok::<_, Fail>(serde_json::from_slice(&out)?),
            None => {
                let n = open_machine(ctx)?;
                let c = n.export_config();
                n.close();
                c.map_err(|e| go(&e))
            }
        }
    })?;
    if output == "json" {
        print!("{}", config_doc(None, "config", &serde_json::to_string(&c)?));
        return Ok(());
    }
    print!("{CONFIG_HEADER}{}", crate::yaml::marshal(&c));
    Ok(())
}

/// `applyConfig`: reads the file and has the machine apply it.
async fn apply_config(ctx: &Ctx, file: &str, dry_run: bool) -> ConfigResult {
    let failed = |kind: &str, hint: &str, msg: String| ConfigResult {
        dry_run,
        changes: Vec::new(),
        error: Some(ConfigError { kind: kind.into(), message: msg, hint: hint.into() }),
    };
    let read = if file == "-" {
        let mut s = Vec::new();
        std::io::stdin().read_to_end(&mut s).map(|_| s)
    } else {
        aide_base::gofile::read_file(std::path::Path::new(file))
    };
    let b = match read {
        Ok(b) => b,
        Err(e) => return failed("not_found", "Give the file exported with aided config export", e.to_string()),
    };
    let c = match crate::yaml::unmarshal(&String::from_utf8_lossy(&b)) {
        Ok(c) => c,
        Err(e) => return failed("usage", "Check the file against aided config export's", format!("{file}: {e}")),
    };
    let body = serde_json::to_vec(&c).unwrap_or_default();
    let path = if dry_run { "/config?dry_run=1" } else { "/config" };
    match control_request(&machine_dir(ctx), "POST", path, body).await {
        Ok(Some(out)) => {
            return serde_json::from_slice(&out).unwrap_or_else(|e| failed("internal", "", e.to_string()));
        }
        Err(e) => return failed("internal", "", aide_machine::go_text(&e)),
        Ok(None) => {}
    }
    let n = match open_machine(ctx) {
        Ok(n) => n,
        Err(Fail::Msg(m)) => return failed("internal", "", m),
        Err(Fail::Exit(_)) => return failed("internal", "", String::new()),
    };
    if !n.paired() {
        n.close();
        return failed(
            "not_paired",
            "Log this machine in first: aided login <server>",
            "this machine is not logged in yet".into(),
        );
    }
    let r = n.apply_config(&c, dry_run).await;
    n.close();
    r
}

/// `changeLine`.
fn change_line(ch: &ConfigChange, dry_run: bool) -> String {
    let mut what = ch.section.clone();
    if !ch.name.is_empty() {
        what += &format!(" {}", ch.name);
    }
    if ch.owner_only {
        format!("! {what} ({}): set from the owner's devices, not here", ch.action)
    } else if ch.applied {
        format!("✓ {what} ({})", ch.action)
    } else if dry_run {
        format!("+ {what} (would {})", ch.action)
    } else {
        format!("✗ {what} ({}: not applied)", ch.action)
    }
}

/// `configExitCode`: the exit code of a kind (docs/cli-output.md §2).
pub fn config_exit_code(e: Option<&ConfigError>) -> i32 {
    match e.map(|e| e.kind.as_str()) {
        None => 0,
        Some("usage" | "not_found" | "invalid_state") => 2,
        Some("not_paired" | "denied" | "outside_roots") => 3,
        Some(_) => 1,
    }
}

/// `json.Indent` with two spaces of compact JSON.
pub fn indent(compact: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut esc = false;
    let chars: Vec<char> = compact.chars().collect();
    let nl = |out: &mut String, d: usize| {
        out.push('\n');
        out.push_str(&"  ".repeat(d));
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                out.push(c);
            }
            '{' | '[' => {
                let close = if c == '{' { '}' } else { ']' };
                if chars.get(i + 1) == Some(&close) {
                    out.push(c);
                    out.push(close);
                    i += 2;
                    continue;
                }
                out.push(c);
                depth += 1;
                nl(&mut out, depth);
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                nl(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                nl(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c => out.push(c),
        }
        i += 1;
    }
    out
}

/// `writeConfigDoc`: the one JSON document of docs/cli-output.md §2.
pub fn config_doc(e: Option<&ConfigError>, key: &str, data: &str) -> String {
    let ej = match e {
        Some(e) => format!(
            "{{\"kind\":{},\"message\":{},\"hint\":{},\"retryable\":false}}",
            serde_json::to_string(&e.kind).unwrap_or_default(),
            serde_json::to_string(&e.message).unwrap_or_default(),
            serde_json::to_string(&e.hint).unwrap_or_default()
        ),
        None => "null".into(),
    };
    let doc = format!(
        "{{\"ok\":{},\"exit_code\":{},\"error\":{ej},{}:{data}}}",
        e.is_none(),
        config_exit_code(e),
        serde_json::to_string(key).unwrap_or_default()
    );
    format!("{}\n", indent(&doc))
}

fn apply(ctx: &mut Ctx) -> Result<(), Fail> {
    let output = check_output(ctx)?;
    let (file, dry) = (ctx.str("file"), ctx.bool("dry-run"));
    let res = rt().block_on(apply_config(ctx, &file, dry));
    let code = config_exit_code(res.error.as_ref());
    if output == "json" {
        let data = format!(
            "{{\"dry_run\":{},\"changes\":{}}}",
            res.dry_run,
            serde_json::to_string(&res.changes).unwrap_or_default()
        );
        print!("{}", config_doc(res.error.as_ref(), "config_apply", &data));
    } else {
        for ch in &res.changes {
            println!("{}", change_line(ch, res.dry_run));
        }
        match &res.error {
            Some(_) => {}
            None if res.changes.is_empty() => println!("✓ nothing to change"),
            None if res.dry_run => println!("dry run: nothing was changed"),
            None => println!("✓ applied"),
        }
        if let Some(e) = &res.error {
            eprintln!("Error: {}", e.message);
            if !e.hint.is_empty() {
                eprintln!("Hint: {}", e.hint);
            }
        }
    }
    if code != 0 {
        return Err(Fail::Exit(code));
    }
    Ok(())
}

pub fn config_command() -> Cmd {
    let mut default = aide_base::brandenv::get("OUTPUT");
    if default.is_empty() {
        default = "text".into();
    }
    Cmd::new(
        "config",
        "This machine's configuration as a file: projects, workspace roots, agent defaults, custom agents",
    )
    .persistent(Flag::str("output", default, "text or json").short('o'))
    .child(
        Cmd::new("export", "Print this machine's configuration as YAML, for a version control repository (no secrets)")
            .example("  aided config export > aide-machine.yaml\n  aided config apply -f aide-machine.yaml --dry-run")
            .args(Args::None)
            .run(export),
    )
    .child(
        Cmd::new(
            "apply -f <file>",
            "Make this machine's projects and workspace roots what the file says (again and again: the same result)",
        )
        .long(
            "Make this machine's projects and workspace roots what the file says: a
project added or updated, the roots set. Projects not in the file are kept;
a section left out is left as it is. A file with a wrong value, or a project
id at another path here, changes nothing. Agent defaults and custom agents
are set from the owner's devices only: those that differ are named, and the
command fails with kind denied after applying the rest.",
        )
        .example("  aided config apply -f aide-machine.yaml --dry-run\n  aided config apply -f aide-machine.yaml")
        .args(Args::None)
        .flag(Flag::str("file", "", "the YAML file (- for stdin)").short('f').required())
        .flag(Flag::bool("dry-run", "show what would change, and change nothing"))
        .run(apply),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_json_document_of_cli_output() {
        let e = ConfigError { kind: "denied".into(), message: "m <x>".into(), hint: "h".into() };
        assert_eq!(
            config_doc(Some(&e), "config_apply", r#"{"dry_run":false,"changes":[]}"#),
            "{\n  \"ok\": false,\n  \"exit_code\": 3,\n  \"error\": {\n    \"kind\": \"denied\",\n    \"message\": \"m <x>\",\n    \"hint\": \"h\",\n    \"retryable\": false\n  },\n  \"config_apply\": {\n    \"dry_run\": false,\n    \"changes\": []\n  }\n}\n"
        );
        assert_eq!(config_exit_code(None), 0);
        assert_eq!(config_exit_code(Some(&ConfigError { kind: "usage".into(), ..Default::default() })), 2);
        assert_eq!(config_exit_code(Some(&ConfigError { kind: "internal".into(), ..Default::default() })), 1);
    }

    #[test]
    fn change_lines() {
        let ch =
            ConfigChange { section: "projects".into(), name: "app".into(), action: "add".into(), ..Default::default() };
        assert_eq!(change_line(&ch, true), "+ projects app (would add)");
        assert_eq!(change_line(&ch, false), "✗ projects app (add: not applied)");
        let done = ConfigChange { applied: true, ..ch.clone() };
        assert_eq!(change_line(&done, false), "✓ projects app (add)");
        let owner = ConfigChange { owner_only: true, ..ch };
        assert_eq!(change_line(&owner, false), "! projects app (add): set from the owner's devices, not here");
    }
}
