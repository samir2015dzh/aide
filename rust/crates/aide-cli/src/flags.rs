//! The commands' flags as cobra and pflag take them, and the commands as
//! tools (Go's cli.Tools and Tool.Args).

use std::collections::BTreeMap;

use serde::Serialize;

use crate::commands::COMMANDS;
use crate::godur;

/// A flag's type, as pflag has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Str,
    Bool,
    Duration,
    /// A repeatable string flag (pflag's StringArray).
    Array,
    U32,
    U64,
    Int,
}

/// What a command takes besides its flags (cobra's Args).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Args {
    /// Anything (cobra's default for a command without subcommands).
    Any,
    Zero,
    Exact(usize),
    Min(usize),
    Range(usize, usize),
}

pub(crate) struct FlagDef {
    pub name: &'static str,
    pub kind: Kind,
    pub default: &'static str,
    pub usage: &'static str,
    pub required: bool,
}

pub(crate) struct CmdDef {
    pub path: &'static [&'static str],
    pub args: Args,
    /// The positional argument, as Use names it ("session id"), if any.
    pub arg: Option<&'static str>,
    pub arg_required: bool,
    /// "<message id>...": several.
    pub arg_many: bool,
    pub short: &'static str,
    pub long: &'static str,
    /// Sorted by name, as pflag visits them.
    pub flags: &'static [FlagDef],
}

const AS_HELP: &str = "who you are under this agent, when several bots or chats share it: your own name (or your conversation's key); replies and news come back to that name. Default: $AIDE_AS, which `message hook` sets in Claude Code";
const LANG_HELP: &str = "the language of what a person reads: zh-CN, en or auto (default: $AIDE_LANG, else the system's); -o json is the same in any";
const OUTPUT_HELP: &str = "output format: text (to read) or json (one document, see docs/cli-output.md); AIDE_OUTPUT=json makes json the default";

/// The root's persistent flags, inherited by every command.
static PERSISTENT: &[FlagDef] = &[
    FlagDef { name: "as", kind: Kind::Str, default: "", usage: AS_HELP, required: false },
    FlagDef { name: "lang", kind: Kind::Str, default: "", usage: LANG_HELP, required: false },
    FlagDef { name: "output", kind: Kind::Str, default: "json", usage: OUTPUT_HELP, required: false },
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
    COMMANDS.iter().map(tool).collect()
}

fn tool(c: &CmdDef) -> Tool {
    let description = if c.long.is_empty() { c.short.to_string() } else { format!("{}.\n\n{}", c.short, c.long) };
    let arg = c.arg.map(|a| ToolParam {
        name: a.replace(' ', "_"),
        flag: String::new(),
        kind: if c.arg_many { "array" } else { "string" }.into(),
        help: if c.arg_many { format!("the {a}s") } else { format!("the {a}") },
        required: c.arg_required,
        default: String::new(),
    });
    let mut params = Vec::new();
    for f in c.flags.iter().chain(PERSISTENT) {
        if LOCAL_FLAGS.contains(&f.name) {
            continue;
        }
        let (kind, default) = match f.kind {
            Kind::Bool => ("boolean", f.default),
            Kind::Duration => ("duration", f.default),
            Kind::Array => ("array", ""),
            Kind::U32 | Kind::U64 | Kind::Int => ("integer", f.default),
            Kind::Str => ("string", f.default),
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

// ---------------------------------------------------------------------------
// Parsing.

/// A flag's value once parsed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Str(String),
    Bool(bool),
    Duration(godur::Nanos),
    Array(Vec<String>),
    Uint(u64),
    Int(i64),
}

/// A command line once parsed: the command, its flags and arguments.
pub(crate) struct Parsed {
    pub cmd: &'static CmdDef,
    values: BTreeMap<&'static str, Value>,
    changed: Vec<&'static str>,
    pub args: Vec<String>,
}

/// Why a command line did not parse, as cobra says it.
#[derive(Debug)]
pub(crate) enum ParseError {
    /// A flag's (pflag's words; Go's FlagErrorFunc makes it a usage error).
    Flag(String),
    /// cobra's: "unknown command", "accepts …", "required flag(s) …".
    Command(String),
}

fn flag_def(cmd: &CmdDef, name: &str) -> Option<&'static FlagDef> {
    let cmd: &'static CmdDef = COMMANDS.iter().find(|c| std::ptr::eq(*c, cmd))?;
    cmd.flags.iter().chain(PERSISTENT).find(|f| f.name == name)
}

fn default_value(f: &FlagDef) -> Value {
    match f.kind {
        Kind::Str => Value::Str(f.default.into()),
        Kind::Bool => Value::Bool(f.default == "true"),
        Kind::Duration => Value::Duration(godur::parse(f.default).unwrap_or(0)),
        Kind::Array => Value::Array(Vec::new()),
        Kind::U32 | Kind::U64 => Value::Uint(f.default.parse().unwrap_or(0)),
        Kind::Int => Value::Int(f.default.parse().unwrap_or(0)),
    }
}

/// strconv.ParseBool.
fn parse_bool(s: &str) -> Result<bool, String> {
    match s {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Ok(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Ok(false),
        _ => Err(format!("strconv.ParseBool: parsing {}: invalid syntax", go_quote(s))),
    }
}

/// strconv.ParseUint(s, 0, bits) / ParseInt(s, 0, 64).
fn parse_int(s: &str, signed: bool, bits: u32) -> Result<i128, String> {
    let func = if signed { "ParseInt" } else { "ParseUint" };
    let syntax = || format!("strconv.{func}: parsing {}: invalid syntax", go_quote(s));
    let range = || format!("strconv.{func}: parsing {}: value out of range", go_quote(s));
    let (neg, body) = match s.as_bytes().first() {
        Some(b'-') if signed => (true, &s[1..]),
        Some(b'+') if signed => (false, &s[1..]),
        _ => (false, s),
    };
    let (base, digits) = if let Some(r) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        (16, r)
    } else if let Some(r) = body.strip_prefix("0b").or_else(|| body.strip_prefix("0B")) {
        (2, r)
    } else if let Some(r) = body.strip_prefix("0o").or_else(|| body.strip_prefix("0O")) {
        (8, r)
    } else if body.len() > 1 && body.starts_with('0') {
        (8, &body[1..])
    } else {
        (10, body)
    };
    let digits = digits.replace('_', "");
    if digits.is_empty() {
        return Err(syntax());
    }
    let mut v: i128 = 0;
    for c in digits.chars() {
        let d = c.to_digit(base).ok_or_else(syntax)? as i128;
        v = v * base as i128 + d;
        if v > u64::MAX as i128 {
            return Err(range());
        }
    }
    let v = if neg { -v } else { v };
    let (lo, hi) = if signed { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) } else { (0, (1i128 << bits) - 1) };
    if v < lo || v > hi {
        return Err(range());
    }
    Ok(v)
}

/// strconv.Quote of what a command line carries.
pub(crate) fn go_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\x0b' => out.push_str("\\v"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn set(f: &'static FlagDef, raw: &str, values: &mut BTreeMap<&'static str, Value>) -> Result<(), String> {
    let v = match f.kind {
        Kind::Str => Value::Str(raw.into()),
        Kind::Bool => Value::Bool(parse_bool(raw)?),
        Kind::Duration => Value::Duration(godur::parse(raw)?),
        Kind::Array => {
            let mut list = match values.remove(f.name) {
                Some(Value::Array(l)) => l,
                _ => Vec::new(),
            };
            list.push(raw.into());
            Value::Array(list)
        }
        Kind::U32 => Value::Uint(parse_int(raw, false, 32)? as u64),
        Kind::U64 => Value::Uint(parse_int(raw, false, 64)? as u64),
        Kind::Int => Value::Int(parse_int(raw, true, 64)? as i64),
    };
    values.insert(f.name, v);
    Ok(())
}

/// Parses args (without "aide") as cobra and pflag would.
pub(crate) fn parse(args: &[String]) -> Result<Parsed, ParseError> {
    // The command: the longest path the arguments begin with (flags before
    // it are the root's; Exec puts none there).
    let words: Vec<&str> = args.iter().map(String::as_str).take_while(|a| !a.starts_with('-')).collect();
    let cmd = COMMANDS
        .iter()
        .filter(|c| words.len() >= c.path.len() && c.path.iter().zip(&words).all(|(p, w)| p == w))
        .max_by_key(|c| c.path.len());
    let Some(cmd) = cmd else {
        let (cmd_path, word) = match words.first() {
            Some(&g) if COMMANDS.iter().any(|c| c.path[0] == g && c.path.len() > 1) => {
                (format!("aide {g}"), words.get(1).copied().unwrap_or(""))
            }
            Some(&w) => ("aide".to_string(), w),
            None => ("aide".to_string(), ""),
        };
        return Err(ParseError::Command(format!("unknown command {} for {}", go_quote(word), go_quote(&cmd_path))));
    };
    let mut rest = args.iter().skip(cmd.path.len());
    let mut values = BTreeMap::new();
    let mut changed = Vec::new();
    let mut positional = Vec::new();
    while let Some(a) = rest.next() {
        if a == "--" {
            positional.extend(rest.by_ref().cloned());
            break;
        }
        if let Some(body) = a.strip_prefix("--") {
            let (name, inline) = match body.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (body, None),
            };
            let Some(f) = flag_def(cmd, name) else {
                return Err(ParseError::Flag(format!("unknown flag: --{name}")));
            };
            let raw = match (inline, f.kind) {
                (Some(v), _) => v.to_string(),
                (None, Kind::Bool) => "true".into(),
                (None, _) => match rest.next() {
                    Some(v) => v.clone(),
                    None => return Err(ParseError::Flag(format!("flag needs an argument: --{name}"))),
                },
            };
            set(f, &raw, &mut values).map_err(|e| {
                ParseError::Flag(format!(
                    "invalid argument {} for {} flag: {e}",
                    go_quote(&raw),
                    go_quote(&format!("--{name}"))
                ))
            })?;
            if !changed.contains(&f.name) {
                changed.push(f.name);
            }
        } else if a.len() > 1 && a.starts_with('-') {
            let c = a[1..].chars().next().unwrap();
            if c == 'o' {
                // -o, --output's shorthand.
                let f = flag_def(cmd, "output").unwrap();
                let raw = if a.len() > 2 {
                    a[2..].trim_start_matches('=').to_string()
                } else {
                    rest.next().cloned().unwrap_or_default()
                };
                set(f, &raw, &mut values).map_err(ParseError::Flag)?;
                changed.push(f.name);
            } else if let Some(f) = (c == 'f').then(|| flag_def(cmd, "file")).flatten() {
                // -f, --file's shorthand.
                let raw = if a.len() > 2 {
                    a[2..].strip_prefix('=').unwrap_or(&a[2..]).to_string()
                } else {
                    match rest.next() {
                        Some(v) => v.clone(),
                        None => return Err(ParseError::Flag("flag needs an argument: 'f' in -f".into())),
                    }
                };
                set(f, &raw, &mut values).map_err(ParseError::Flag)?;
                if !changed.contains(&f.name) {
                    changed.push(f.name);
                }
            } else {
                return Err(ParseError::Flag(format!("unknown shorthand flag: '{c}' in {a}")));
            }
        } else {
            positional.push(a.clone());
        }
    }
    let n = positional.len();
    let path = format!("aide {}", cmd.path.join(" "));
    match cmd.args {
        Args::Any => {}
        Args::Zero if n > 0 => {
            return Err(ParseError::Command(format!(
                "unknown command {} for {}",
                go_quote(&positional[0]),
                go_quote(&path)
            )));
        }
        Args::Exact(k) if n != k => return Err(ParseError::Command(format!("accepts {k} arg(s), received {n}"))),
        Args::Min(k) if n < k => {
            return Err(ParseError::Command(format!("requires at least {k} arg(s), only received {n}")));
        }
        Args::Range(lo, hi) if n < lo || n > hi => {
            return Err(ParseError::Command(format!("accepts between {lo} and {hi} arg(s), received {n}")));
        }
        _ => {}
    }
    Ok(Parsed { cmd, values, changed, args: positional })
}

impl Parsed {
    fn get(&self, name: &str) -> Value {
        if let Some(v) = self.values.get(name) {
            return v.clone();
        }
        flag_def(self.cmd, name).map(default_value).unwrap_or(Value::Str(String::new()))
    }

    pub fn str(&self, name: &str) -> String {
        match self.get(name) {
            Value::Str(s) => s,
            v => panic!("--{name} is no string: {v:?}"),
        }
    }

    pub fn bool(&self, name: &str) -> bool {
        matches!(self.get(name), Value::Bool(true))
    }

    pub fn duration(&self, name: &str) -> godur::Nanos {
        match self.get(name) {
            Value::Duration(d) => d,
            v => panic!("--{name} is no duration: {v:?}"),
        }
    }

    pub fn array(&self, name: &str) -> Vec<String> {
        match self.get(name) {
            Value::Array(a) => a,
            v => panic!("--{name} is no list: {v:?}"),
        }
    }

    pub fn uint(&self, name: &str) -> u64 {
        match self.get(name) {
            Value::Uint(n) => n,
            v => panic!("--{name} is no number: {v:?}"),
        }
    }

    pub fn int(&self, name: &str) -> i64 {
        match self.get(name) {
            Value::Int(n) => n,
            v => panic!("--{name} is no number: {v:?}"),
        }
    }

    /// Whether the flag was given (pflag's Changed).
    pub fn changed(&self, name: &str) -> bool {
        self.changed.contains(&name)
    }

    /// cobra's ValidateRequiredFlags.
    pub fn missing_required(&self) -> Option<String> {
        let missing: Vec<String> = self
            .cmd
            .flags
            .iter()
            .filter(|f| f.required && !self.changed(f.name))
            .map(|f| format!("\"{}\"", f.name))
            .collect();
        (!missing.is_empty()).then(|| format!("required flag(s) {} not set", missing.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_as_cobra() {
        let p = parse(&v(&["session", "wait", "--timeout=5m", "--output=json", "--", "s_x"])).unwrap();
        assert_eq!(p.cmd.path, ["session", "wait"]);
        assert_eq!(p.duration("timeout"), 5 * godur::MINUTE);
        assert_eq!(p.args, ["s_x"]);
        let p = parse(&v(&["session", "start", "--expect=a", "--expect", "b", "--wait"])).unwrap();
        assert_eq!(p.array("expect"), ["a", "b"]);
        assert!(p.bool("wait") && !p.bool("expect-pr"));
        assert_eq!(p.duration("question-timeout"), 30 * godur::MINUTE);
        let err = |a: &[&str]| match parse(&v(a)) {
            Err(ParseError::Flag(e) | ParseError::Command(e)) => e,
            Ok(_) => panic!("{a:?} parsed"),
        };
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
        assert_eq!(
            parse(&v(&["message", "send"])).unwrap().missing_required().unwrap(),
            "required flag(s) \"to\" not set"
        );
    }

    #[test]
    fn float_v() {
        assert_eq!(go_float_v(3.0), "3");
        assert_eq!(go_float_v(1.5), "1.5");
        assert_eq!(go_float_v(1e21), "1e+21");
        assert_eq!(go_float_v(0.00001), "1e-05");
    }
}
