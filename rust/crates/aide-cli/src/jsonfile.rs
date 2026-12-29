//! Editing one key of a person's JSON file (hook.go's rawObject and
//! addHooks): the hooks an agent runs, everything else in its settings
//! left as it was.

use std::path::Path;

use serde::de::{MapAccess, Visitor};
use serde_json::value::RawValue;

use crate::home::{go_escaped, go_json_error};
use crate::json::Json;

/// rawObject is a JSON object whose keys keep their order, and whose values
/// their words.
struct RawObject(Vec<(String, Box<RawValue>)>);

impl<'de> serde::Deserialize<'de> for RawObject {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = RawObject;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<RawObject, A::Error> {
                let mut o = Vec::new();
                while let Some(kv) = m.next_entry()? {
                    o.push(kv);
                }
                Ok(RawObject(o))
            }
        }
        d.deserialize_map(V)
    }
}

/// addHooks adds command to a settings file's hooks for each of events that
/// lacks it, keeping everything else in the file as it was; it answers the
/// events it added it for.
pub(crate) fn add_hooks(path: &Path, command: &str, events: &[&'static str]) -> Result<Vec<&'static str>, String> {
    let said = |e: String| format!("{}: {e}", path.display());
    let mut b = match aide_base::gofile::read_file(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.to_string()),
    };
    if b.trim_ascii().is_empty() {
        b = b"{}".to_vec();
    }
    if b.trim_ascii_start().first() != Some(&b'{') {
        return Err(said("not a JSON object".into()));
    }
    let mut top: RawObject = serde_json::from_slice(&b).map_err(|e| said(go_json_error(&e, &b)))?;
    let at = top.0.iter().position(|(k, _)| k == "hooks");
    let mut hooks = match at {
        Some(i) => hooks_of(top.0[i].1.get()).map_err(|e| said(format!("hooks: {e}")))?,
        None => Vec::new(),
    };
    let mut added = Vec::new();
    for ev in events {
        let i = hooks.iter().position(|(k, _)| k == ev).unwrap_or_else(|| {
            hooks.push((ev.to_string(), Json::Null));
            hooks.len() - 1
        });
        let list = &mut hooks[i].1;
        let runs = |h: &Json| h.get("command") == Some(&Json::from(command));
        if list.items().iter().any(|group| group.get("hooks").is_some_and(|l| l.items().iter().any(runs))) {
            continue;
        }
        let hook = crate::obj! {"command" => command, "timeout" => 30, "type" => "command"};
        let group = crate::obj! {"hooks" => vec![hook]};
        match list {
            Json::Arr(l) => l.push(group),
            l => *l = Json::Arr(vec![group]),
        }
        added.push(*ev);
    }
    if added.is_empty() {
        return Ok(added);
    }
    // A Go map's: its keys sorted.
    hooks.sort_by(|x, y| x.0.cmp(&y.0));
    let raw = RawValue::from_string(go_escaped(&Json::Obj(hooks).compact())).map_err(|e| e.to_string())?;
    match at {
        Some(i) => top.0[i].1 = raw,
        None => top.0.push(("hooks".into(), raw)),
    }
    let out = encode(&top);
    if let Some(dir) = path.parent() {
        let _ = aide_base::gofile::mkdir_all(dir, 0o700);
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".aide.tmp");
    aide_base::gofile::write_file(Path::new(&tmp), out.as_bytes(), 0o600).map_err(|e| e.to_string())?;
    aide_base::gofile::rename(Path::new(&tmp), path).map_err(|e| e.to_string())?;
    Ok(added)
}

/// The hooks as Go reads them, a map[string][]map[string]any: each event's
/// list of groups, a key given twice the last one's.
fn hooks_of(raw: &str) -> Result<Vec<(String, Json)>, String> {
    let wrong = |v: &Json, want: &str| {
        let what = match v {
            Json::Bool(_) => "bool",
            Json::Str(_) => "string",
            Json::Arr(_) => "array",
            Json::Obj(_) => "object",
            _ => "number",
        };
        Err(format!("json: cannot unmarshal {what} into Go value of type {want}"))
    };
    const GROUP: &str = "map[string]interface {}";
    let v: serde_json::Value = serde_json::from_str(raw).map_err(|e| go_json_error(&e, raw.as_bytes()))?;
    let hooks = match go_any(v) {
        Json::Null => return Ok(Vec::new()),
        Json::Obj(o) => o,
        v => return wrong(&v, &format!("map[string][]{GROUP}")),
    };
    for (_, list) in &hooks {
        match list {
            Json::Null => {}
            Json::Arr(groups) => {
                if let Some(g) = groups.iter().find(|g| !matches!(g, Json::Null | Json::Obj(_))) {
                    return wrong(g, GROUP);
                }
            }
            v => return wrong(v, &format!("[]{GROUP}")),
        }
    }
    Ok(hooks)
}

/// v as Go holds it in an `any`: numbers are float64, a map's keys sorted.
fn go_any(v: serde_json::Value) -> Json {
    match v {
        serde_json::Value::Null => Json::Null,
        serde_json::Value::Bool(b) => Json::Bool(b),
        serde_json::Value::Number(n) => Json::Float(n.as_f64().unwrap_or_default()),
        serde_json::Value::String(s) => Json::Str(s),
        serde_json::Value::Array(a) => Json::Arr(a.into_iter().map(go_any).collect()),
        serde_json::Value::Object(o) => {
            let mut o: Vec<(String, Json)> = o.into_iter().map(|(k, v)| (k, go_any(v))).collect();
            o.sort_by(|x, y| x.0.cmp(&y.0));
            Json::Obj(o)
        }
    }
}

/// The object written out with two spaces (json.Indent), and a newline.
fn encode(o: &RawObject) -> String {
    let fields: Vec<String> =
        o.0.iter().map(|(k, v)| format!("{}:{}", go_escaped(&Json::from(k).compact()), v.get())).collect();
    indent(&format!("{{{}}}", fields.join(","))) + "\n"
}

/// json.Indent(…, "", "  ") of valid JSON: its strings and numbers in their
/// own words.
fn indent(s: &str) -> String {
    let (mut out, mut depth, mut chars) = (String::with_capacity(s.len() * 2), 0usize, s.chars().peekable());
    let line = |out: &mut String, depth: usize| {
        out.push('\n');
        out.push_str(&"  ".repeat(depth));
    };
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\r' | '\n' => {}
            '"' => {
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    match c {
                        '"' => break,
                        '\\' => out.extend(chars.next()),
                        _ => {}
                    }
                }
            }
            '{' | '[' => {
                out.push(c);
                while chars.next_if(|c| c.is_ascii_whitespace()).is_some() {}
                if let Some(end) = chars.next_if(|c| matches!(c, '}' | ']')) {
                    out.push(end);
                } else {
                    depth += 1;
                    line(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth -= 1;
                line(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                line(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENTS: [&str; 2] = ["SessionStart", "Stop"];

    /// The hooks go in once, beside those that are there, and the rest of
    /// the file keeps its order and its words (what Go's addHooks writes).
    #[test]
    fn hooks_added_once() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("deep/settings.json");
        assert_eq!(add_hooks(&path, "'/x/aide' message hook claude", &EVENTS), Ok(EVENTS.to_vec()));
        assert_eq!(add_hooks(&path, "'/x/aide' message hook claude", &EVENTS), Ok(vec![]));
        let old = r#"{"z": 1.50, "hooks":{"Stop":[{"matcher":"a<b","hooks":[{"type":"command","command":"mine"}]}],
            "Other":null}, "a": {"b":[ ], "c": "\u00e9 <"}}"#;
        std::fs::write(&path, old).unwrap();
        assert_eq!(add_hooks(&path, "it", &["Stop"]), Ok(vec!["Stop"]));
        let want = r#"{
  "z": 1.50,
  "hooks": {
    "Other": null,
    "Stop": [
      {
        "hooks": [
          {
            "command": "mine",
            "type": "command"
          }
        ],
        "matcher": "a\u003cb"
      },
      {
        "hooks": [
          {
            "command": "it",
            "timeout": 30,
            "type": "command"
          }
        ]
      }
    ]
  },
  "a": {
    "b": [],
    "c": "\u00e9 <"
  }
}
"#;
        assert_eq!(std::fs::read_to_string(&path).unwrap(), want);
    }

    #[test]
    fn a_file_that_is_something_else_stays() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("settings.json");
        for (text, why) in [
            ("[]", "not a JSON object"),
            (
                r#"{"hooks":[]}"#,
                "hooks: json: cannot unmarshal array into Go value of type map[string][]map[string]interface {}",
            ),
            (
                r#"{"hooks":{"Stop":"x"}}"#,
                "hooks: json: cannot unmarshal string into Go value of type []map[string]interface {}",
            ),
            (
                r#"{"hooks":{"Stop":[1]}}"#,
                "hooks: json: cannot unmarshal number into Go value of type map[string]interface {}",
            ),
        ] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(add_hooks(&path, "it", &EVENTS), Err(format!("{}: {why}", path.display())));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
    }
}
