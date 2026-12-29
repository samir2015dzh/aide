//! The command tree `aide` runs and the commands as tools (Go's root,
//! cli.Tools and Tool.Args).

use std::collections::BTreeMap;

use serde::Serialize;

use crate::cobra::{Cmd, Kind};
use crate::commands::{ABOUT, COMMANDS, CmdDef, PERSISTENT, Runs};
use crate::errors::Failure;

/// What a command was given, once parsed.
pub(crate) use crate::cobra::Ctx as Parsed;
pub(crate) use aide_base::goquote::quote as go_quote;

/// The command tree, -o's default being output ("text" or "json").
pub(crate) fn root(output: &str) -> Cmd {
    let mut root = Cmd::new("aide", ABOUT);
    for f in PERSISTENT {
        let mut f = f.clone();
        if f.name == "output" {
            f.default = output.to_string().into();
        }
        root = root.persistent(f);
    }
    for d in COMMANDS {
        let c = command(d);
        match d.path {
            [_] => root = root.child(c),
            [group, _] => root.subs.iter_mut().find(|g| g.name() == *group).unwrap().subs.push(c),
            _ => unreachable!("no command is deeper"),
        }
    }
    root.with_help()
}

pub(crate) fn command(d: &CmdDef) -> Cmd {
    let name = d.path.last().unwrap();
    let use_ = if d.takes.is_empty() { name } else { &*format!("{name} {}", d.takes).leak() };
    let mut c = Cmd::new(use_, d.short).long(d.long).args(d.args);
    c.flags = d.flags.to_vec();
    c.hidden = d.hidden;
    if d.path[0] == "completion" {
        c.no_files = true;
        c.bare_use = d.path.last() == Some(&"bash");
    }
    if d.runs == Runs::Not { c } else { c.runnable() }
}

/// Whether the command at path ("aide session") only prints its help.
pub(crate) fn is_group(path: &str) -> bool {
    path.strip_prefix("aide ").is_some_and(|p| COMMANDS.iter().any(|d| d.runs == Runs::Help && d.path == [p]))
}

/// The error of a command line, as Go's execute makes a usage error of
/// cobra's "unknown command", "accepts …" and "required flag".
pub(crate) fn usage(e: String) -> Failure {
    if e.contains("unknown command") || e.contains("accepts") || e.contains("required flag") {
        Failure::exit(crate::errors::EXIT_USAGE, "usage", e)
    } else {
        Failure::plain(e)
    }
}

/// The commands an agent reaches through tools: the pairing commands
/// (login, logout) and version are the local CLI's own.
const TOOLS: &[&[&str]] = &[
    &["auth", "status"],
    &["agent", "list"],
    &["project", "list"],
    &["session", "start"],
    &["session", "get"],
    &["session", "wait"],
    &["session", "list"],
    &["session", "events"],
    &["session", "answer"],
    &["session", "interrupt"],
    &["session", "archive"],
    &["session", "unarchive"],
    &["session", "rollback"],
    &["session", "fork"],
    &["session", "diff"],
    &["session", "insights"],
    &["session", "push"],
    &["message", "send"],
    &["message", "list"],
    &["message", "ack"],
    &["message", "status"],
    &["message", "contacts"],
    &["roster"],
    &["machine", "exec"],
];

/// Flags that read this computer's files or stdin, which a remote caller
/// cannot use.
const LOCAL_FLAGS: &[&str] = &["file", "prompt-file", "message-file", "output", "help"];

/// A CLI command as a tool for an agent (the MCP gateway's tools).
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct Tool {
    /// The command path joined by "_" ("session_start").
    pub name: String,
    pub path: Vec<String>,
    pub description: String,
    /// The positional argument (e.g. session_id), if any.
    pub arg: Option<ToolParam>,
    pub params: Option<Vec<ToolParam>>,
}

/// One flag (or the positional argument) of a Tool.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct ToolParam {
    /// The flag's name with "_" for "-" ("question_timeout").
    pub name: String,
    pub flag: String,
    /// "string", "boolean", "integer", "duration" (a Go duration such as
    /// "30s") or "array" (of strings; a repeatable flag).
    #[serde(rename = "Type")]
    pub kind: String,
    pub help: String,
    pub required: bool,
    pub default: String,
}

/// The commands an agent can run through exec, as tools.
pub fn tools() -> Vec<Tool> {
    TOOLS.iter().map(|p| tool(COMMANDS.iter().find(|c| c.path == *p).unwrap())).collect()
}

fn tool(c: &CmdDef) -> Tool {
    let description = if c.long.is_empty() { c.short.to_string() } else { format!("{}.\n\n{}", c.short, c.long) };
    let arg = (!c.takes.is_empty()).then(|| {
        let many = c.takes.ends_with("..."); // "<message id>...": a list
        let takes = c.takes.trim_end_matches("...");
        let a = takes.trim_matches(['<', '>', '[', ']']);
        ToolParam {
            name: a.replace(' ', "_"),
            flag: String::new(),
            kind: if many { "array" } else { "string" }.into(),
            help: if many { format!("the {a}s") } else { format!("the {a}") },
            required: takes.starts_with('<'),
            default: String::new(),
        }
    });
    let mut params = Vec::new();
    for f in c.flags.iter().chain(PERSISTENT) {
        if LOCAL_FLAGS.contains(&f.name) || f.hidden {
            continue;
        }
        let (kind, default) = match f.kind {
            Kind::Bool => ("boolean", &*f.default),
            Kind::Dur => ("duration", &*f.default),
            Kind::Array => ("array", ""),
            Kind::U32 | Kind::U64 | Kind::Int => ("integer", &*f.default),
            Kind::Str => ("string", &*f.default),
        };
        params.push(ToolParam {
            name: f.name.replace('-', "_"),
            flag: f.name.into(),
            kind: kind.into(),
            help: f.usage.into(),
            required: f.required,
            default: default.into(),
        });
    }
    Tool {
        name: c.path.join("_"),
        path: c.path.iter().map(|s| s.to_string()).collect(),
        description,
        arg,
        params: (!params.is_empty()).then_some(params),
    }
}

/// %v of a JSON value, as Go's fmt prints what encoding/json decoded.
fn go_value(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.as_f64().map(go_float_v).unwrap_or_else(|| n.to_string()),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Null => "<nil>".into(),
        serde_json::Value::Array(a) => format!("[{}]", a.iter().map(go_value).collect::<Vec<_>>().join(" ")),
        serde_json::Value::Object(o) => {
            // map[string]interface{} prints with sorted keys.
            let m: BTreeMap<_, _> = o.iter().collect();
            format!("map[{}]", m.iter().map(|(k, v)| format!("{k}:{}", go_value(v))).collect::<Vec<_>>().join(" "))
        }
    }
}

/// %v of a float64: strconv's 'g' with the shortest digits, exponent
/// below -4 or from 21.
fn go_float_v(f: f64) -> String {
    if f == 0.0 {
        return if f.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let exp = f.abs().log10().floor() as i32;
    if (-4..21).contains(&exp) {
        let s = format!("{f}");
        return s;
    }
    let s = format!("{f:e}"); // "1e21", "1.5e-7"
    let (m, e) = s.split_once('e').unwrap();
    let e: i32 = e.parse().unwrap();
    format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs())
}

impl Tool {
    /// The command-line arguments that run the tool with the values given
    /// (by parameter name; strings, booleans, numbers or lists of strings).
    pub fn args(&self, values: &serde_json::Map<String, serde_json::Value>) -> Result<Vec<String>, String> {
        let mut args = self.path.clone();
        for p in self.params.iter().flatten() {
            let v = match values.get(&p.name) {
                Some(v) if !v.is_null() => v,
                _ => {
                    if p.required {
                        return Err(format!("{} is required", p.name));
                    }
                    continue;
                }
            };
            match p.kind.as_str() {
                "array" => {
                    let list = v.as_array().ok_or_else(|| format!("{}: a list of strings", p.name))?;
                    for x in list {
                        args.push(format!("--{}={}", p.flag, go_value(x)));
                    }
                }
                "boolean" => {
                    let b = v.as_bool().ok_or_else(|| format!("{}: true or false", p.name))?;
                    args.push(format!("--{}={b}", p.flag));
                }
                "integer" => {
                    let n = v.as_f64().ok_or_else(|| format!("{}: a whole number", p.name))?;
                    if n != (n as i64) as f64 || n < 0.0 {
                        return Err(format!("{}: a whole number", p.name));
                    }
                    args.push(format!("--{}={}", p.flag, n as i64));
                }
                _ => {
                    let s = v.as_str().ok_or_else(|| format!("{}: a string", p.name))?;
                    args.push(format!("--{}={s}", p.flag));
                }
            }
        }
        if let Some(a) = &self.arg {
            if a.kind == "array" {
                let list = values.get(&a.name).and_then(|v| v.as_array()).filter(|l| !l.is_empty());
                let list = list.ok_or_else(|| format!("{} is required: a list of strings", a.name))?;
                args.push("--".into());
                for x in list {
                    args.push(x.as_str().ok_or_else(|| format!("{}: a list of strings", a.name))?.to_string());
                }
            } else {
                let v = values.get(&a.name).and_then(|v| v.as_str()).unwrap_or("");
                if v.is_empty() {
                    return Err(format!("{} is required", a.name));
                }
                args.push("--".into());
                args.push(v.into());
            }
        }
        Ok(args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cobra::{Refusal, resolve};
    use crate::godur;

    /// Parses args as the tree's root would, for exec: the command, or the
    /// error's words.
    fn parse(args: &[&str]) -> Result<Parsed, String> {
        let root = root("json");
        let found = resolve(&root, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        match &found.step {
            Err(Refusal::Unknown(e) | Refusal::Flag(e) | Refusal::Args(e)) => Err(e.clone()),
            Ok(_) => match found.missing_required() {
                Some(e) => Err(e),
                None => Ok(found.ctx),
            },
        }
    }

    #[test]
    fn parses_as_cobra() {
        let p = parse(&["session", "wait", "--timeout=5m", "--output=json", "--", "s_x"]).unwrap();
        assert_eq!(p.path, "aide session wait");
        assert_eq!(p.nanos("timeout"), 5 * godur::MINUTE);
        assert_eq!(p.args, ["s_x"]);
        let p = parse(&["session", "start", "--expect=a", "--expect", "b", "--wait"]).unwrap();
        assert_eq!(p.array("expect"), ["a", "b"]);
        assert!(p.bool("wait") && !p.bool("expect-pr"));
        assert_eq!(p.nanos("question-timeout"), 30 * godur::MINUTE);
        let err = |a: &[&str]| parse(a).unwrap_err();
        assert_eq!(err(&["session", "get"]), "accepts 1 arg(s), received 0");
        assert_eq!(err(&["session", "list", "x"]), "unknown command \"x\" for \"aide session list\"");
        assert_eq!(err(&["session", "nosuch"]), "unknown command \"nosuch\" for \"aide session\"");
        assert_eq!(err(&["session", "list", "--nope"]), "unknown flag: --nope");
        assert_eq!(
            err(&["session", "wait", "--timeout=x", "s"]),
            "invalid argument \"x\" for \"--timeout\" flag: time: invalid duration \"x\""
        );
        assert_eq!(
            err(&["session", "events", "--limit=99999999999", "s"]),
            "invalid argument \"99999999999\" for \"--limit\" flag: strconv.ParseUint: parsing \"99999999999\": value out of range"
        );
        assert_eq!(
            err(&["session", "list", "--archived=maybe"]),
            "invalid argument \"maybe\" for \"--archived\" flag: strconv.ParseBool: parsing \"maybe\": invalid syntax"
        );
        assert_eq!(err(&["message", "send"]), "required flag(s) \"to\" not set");
    }

    #[test]
    fn float_v() {
        assert_eq!(go_float_v(3.0), "3");
        assert_eq!(go_float_v(1.5), "1.5");
        assert_eq!(go_float_v(1e21), "1e+21");
        assert_eq!(go_float_v(0.00001), "1e-05");
    }
}
