//! What the session runs with, as the client is offered it: config options
//! (FAKE_ACP_CONFIG) or the older modes.

use aide_fakes::{env, on, or, send};
use serde_json::{Value, json};

use crate::{reply_config, reply_err, str_of, update, with};

/// The models it offers (FAKE_ACP_MODELS); a client that names itself t3-code
/// is offered FAKE_ACP_T3_MODELS too, as Antigravity's server offers its
/// models other than Gemini to the clients it knows (工单 #187).
pub fn models() -> String {
    let (m, extra) = (env("FAKE_ACP_MODELS"), env("FAKE_ACP_T3_MODELS"));
    if !extra.is_empty() && with(|s| s.client_name == "t3-code") { format!("{m},{extra}") } else { m }
}

/// A new session's model: the first offered.
pub fn first_model() {
    let mut m = models().split(',').next().unwrap_or_default().to_string();
    if let Some(p) = providers().first() {
        m = str_of(&list(&list(&p["groups"])[0]["models"])[0]["value"]).into();
    }
    with(|s| s.cur_model = m);
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The model options of FAKE_ACP_PROVIDERS.
fn providers() -> Vec<Value> {
    serde_json::from_str(&env("FAKE_ACP_PROVIDERS")).unwrap_or_default()
}

/// Whether model option id of FAKE_ACP_PROVIDERS has value.
fn provider_offers(id: &str, value: &str) -> bool {
    providers().iter().any(|o| {
        str_of(&o["id"]) == id
            && list(&o["groups"]).iter().flat_map(|g| list(&g["models"])).any(|m| str_of(&m["value"]) == value)
    })
}

/// The current model's reasoning efforts (FAKE_ACP_EFFORTS).
fn efforts() -> Vec<String> {
    let model = with(|s| s.cur_model.clone());
    let all = env("FAKE_ACP_EFFORTS");
    let own = all.split(';').filter_map(|e| e.split_once('=')).find(|(m, l)| *m == model && !l.is_empty());
    own.map(|(_, l)| l.split('|').map(String::from).collect()).unwrap_or_default()
}

/// The reasoning effort's option, where the current model has some.
fn effort_option() -> Option<Value> {
    let e = efforts();
    if e.is_empty() {
        return None;
    }
    let mut levels = vec![json!({"value": "", "name": "Provider default"})];
    levels.extend(e.iter().map(|x| json!({"value": x, "name": format!("Effort {x}")})));
    Some(json!({"id": "reasoning_effort", "category": "thought_level", "type": "select",
        "currentValue": with(|s| s.effort.clone()), "options": levels}))
}

/// Adds the session's configuration to a session/new, /load, /resume or
/// /set_config_option result: config options with FAKE_ACP_CONFIG, else the
/// older modes (FAKE_ACP_MODES). False when it is no JSON.
pub fn add_to(res: &mut Value) -> bool {
    let modes = env("FAKE_ACP_MODES");
    let (mode, model, presets) = with(|s| (s.mode.clone(), s.cur_model.clone(), s.presets));
    if !on("FAKE_ACP_CONFIG") {
        if !modes.is_empty() {
            let available: Vec<Value> =
                modes.split(',').map(|x| json!({"id": x, "name": format!("Mode {x}")})).collect();
            res["modes"] = json!({"currentModeId": mode, "availableModes": available});
        }
        return true;
    }
    if !env("FAKE_ACP_CONFIG_FILE").is_empty() {
        let Some(c) = model_config() else { return false };
        res["configOptions"] = c;
        return true;
    }
    let mut opts = Vec::new();
    let ps = providers();
    if !ps.is_empty() {
        // DSH's: no modes over ACP
        for o in &ps {
            let mut current = "";
            let mut groups = Vec::new();
            for g in list(&o["groups"]) {
                let mut offered = Vec::new();
                for m in list(&g["models"]) {
                    let value = str_of(&m["value"]);
                    offered.push(json!({"value": value, "name": str_of(&m["name"])}));
                    if value == model {
                        current = &model;
                    }
                }
                let name = str_of(&g["name"]);
                let offered = if offered.is_empty() { Value::Null } else { offered.into() };
                groups.push(json!({"group": name.to_lowercase(), "name": name, "options": offered}));
            }
            opts.push(json!({"id": str_of(&o["id"]), "category": "model", "type": "select", "currentValue": current,
                "options": groups}));
        }
    } else {
        let offered: Vec<Value> = models().split(',').map(|x| json!({"value": x, "name": x.to_uppercase()})).collect();
        let modes: Vec<Value> =
            or(&[&modes, "ask"]).split(',').map(|x| json!({"value": x, "name": format!("Mode {x}")})).collect();
        // Mode first: the model is found by its category, not its place.
        if !presets {
            // (DSH offers no modes over ACP)
            opts.push(json!({"id": "mode", "category": "mode", "type": "select", "currentValue": or(&[&mode, "ask"]),
                "options": modes}));
        }
        opts.push(json!({"id": "llm", "category": "model", "type": "select", "currentValue": model,
            "options": [{"group": "g", "name": "Models", "options": offered}]}));
    }
    opts.extend(effort_option());
    res["configOptions"] = opts.into();
    true
}

/// The configuration a session/options answers, or every session with
/// FAKE_ACP_CONFIG_FILE: what the file says, None when that is no JSON.
pub fn model_config() -> Option<Value> {
    let file = env("FAKE_ACP_CONFIG_FILE");
    if !file.is_empty() {
        return match std::fs::read(file) {
            Ok(b) => serde_json::from_slice(&b).ok(),
            Err(_) => Some(Value::Null),
        };
    }
    let all = models();
    let offered: Vec<&str> = all.split(',').filter(|x| !x.is_empty()).collect();
    let options: Vec<Value> = offered.iter().map(|x| json!({"value": x, "name": x})).collect();
    Some(json!([
        {"id": "mode", "category": "mode", "type": "select", "currentValue": "ask", "options": [{"value": "ask"}]},
        {"id": "llm", "category": "model", "type": "select", "currentValue": offered.first().unwrap_or(&""),
            "options": [{"group": "g", "name": "Models", "options": options}]},
    ]))
}

/// session/set_config_option.
pub fn set(id: &Value, sid: &str, option: &str, value: &str) {
    if !on("FAKE_ACP_CONFIG") {
        return reply_err(id, -32602, &format!("unknown config option {option}"));
    }
    let model = provider_offers(option, value) || option == "llm" && models().split(',').any(|m| m == value);
    if model {
        with(|s| {
            s.cur_model = value.into();
            s.effort.clear(); // the model's efforts differ
        });
    } else if option == "reasoning_effort" && efforts().iter().any(|e| e == value) {
        with(|s| s.effort = value.into());
    } else if option == "mode" && or(&[&env("FAKE_ACP_MODES"), "ask"]).split(',').any(|m| m == value) {
        with(|s| s.mode = value.into());
    } else {
        return reply_err(id, -32602, &format!("unknown config option or value {option}={value}"));
    }
    reply_config(id, json!({}));
    let eager = env("FAKE_ACP_EAGER_UPDATE");
    if !eager.is_empty() && option == "llm" {
        options_updated(sid, &eager);
    }
}

/// A config_option_update with options as they are written (a script's or a
/// variable's JSON).
pub fn options_updated(sid: &str, options: &str) {
    match serde_json::from_str::<Value>(options) {
        Ok(o) => update(sid, json!({"sessionUpdate": "config_option_update", "configOptions": o})),
        Err(_) => send(None),
    }
}
