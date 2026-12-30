//! What it does as DeepSeek Harness: its permission presets, and a
//! compaction in the session's log.

use std::io::Write;
use std::path::Path;

use aide_base::gofile;
use aide_fakes::nanos;
use ruzstd::encoding::{CompressionLevel, compress_to_vec};
use serde_json::{Value, json};
use yaml_rust2::{Yaml, YamlLoader};

use crate::with;

/// Appends a compaction to session sid's log in a DSH home, as DSH 0.2.2
/// keeps it (aide-provider's dshnative): a zstd frame of JSON lines, after a
/// first frame holding the session's header.
pub fn compaction(home: &str, sid: &str, cwd: &str) {
    let key = cwd.replace(['/', '\\', ':'], "-");
    let dir = Path::new(home).join("sessions").join(format!("--{}--", key.trim_start_matches('-'))).join(sid);
    let path = dir.join("session.v4.jsonl.zstd");
    let frame = |lines: &[Value]| {
        let b: String = lines.iter().map(|l| format!("{l}\n")).collect();
        compress_to_vec(b.as_bytes(), CompressionLevel::Fastest)
    };
    let now = nanos() / 1_000_000;
    let mut out = Vec::new();
    if path.metadata().is_err() {
        let _ = gofile::mkdir_all(&dir, 0o700);
        out = frame(&[json!({"type": "session", "version": 4, "id": sid, "createdAt": now, "cwd": cwd,
            "isSeeded": false, "delegationDepth": 0})]);
    }
    let seq = now; // rising, as DSH's own
    let data = json!({"compactionId": seq.to_string()});
    out.extend(frame(&[
        json!({"type": "compaction/start", "seq": seq, "time": now, "data": data}),
        json!({"type": "compaction/end", "seq": seq + 1, "time": now, "data": data}),
    ]));
    let mut o = std::fs::OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    if let Ok(mut f) = o.open(path) {
        let _ = f.write_all(&out);
    }
}

/// Prints a profile's configuration as `dsh --dump-config` does.
pub fn dump_config() {
    print!(
        "# == @deepseek-ai/dsh-base\n- id: sandbox-policy\n  name: '@deepseek-ai/dsh-sandbox-policy'\n  config:\n    \
         mode: !!js process.env.DSH_PERMISSION_MODE ?? 'workspace-write'\n"
    );
    let (presets, preset) = with(|s| (s.presets, s.preset.clone()));
    if !presets {
        return;
    }
    print!("- id: permission\n  name: '@deepseek-ai/dsh-permission-presets'\n  config:\n");
    if !preset.is_empty() {
        println!("    defaultPreset: {preset}");
    }
    print!(
        "    presets:\n      read-only:\n        sandbox: read-only\n        approval: ask\n      \
         workspace-write:\n        sandbox: workspace-write\n        approval: ask\n      \
         danger-full-access:\n        sandbox: danger-full-access\n        approval: never\n"
    );
}

/// The rows of a --patch overlay.
fn rows(b: &str) -> Result<Vec<Yaml>, String> {
    let doc = YamlLoader::load_from_str(b).map_err(|e| format!("yaml: {e}"))?.into_iter().next();
    match doc {
        Some(Yaml::Array(rows)) if rows.iter().all(|r| matches!(r, Yaml::Hash(_))) && !rows.is_empty() => Ok(rows),
        None | Some(Yaml::Null | Yaml::Array(_)) => Err("<nil>".into()),
        Some(_) => Err("not a list of rows".into()),
    }
}

/// Reads the defaultPreset of --patch overlays. Rows of other plugins (a
/// model probe's scratch roots, 工单 #166) are taken as dsh takes them, and
/// change nothing here.
pub fn patched(args: &[String]) {
    let refuse = |why: String| -> ! {
        eprint!("patch: {why}");
        std::process::exit(1);
    };
    for file in args.windows(2).filter(|a| a[0] == "--patch").map(|a| &a[1]) {
        let b = match gofile::read_file(Path::new(file)) {
            Ok(b) => aide_fakes::text(&b),
            Err(e) => refuse(format!("{e}\n")),
        };
        for r in rows(&b).unwrap_or_else(|e| refuse(format!("{e}\n{b}"))) {
            let id = r["id"].as_str().unwrap_or_default();
            if id == "session-persistence-jsonl" {
                with(|s| s.probing = true);
            }
            if id != "permission" {
                continue;
            }
            if r["config"]["presets"].as_hash().map_or(0, |p| p.len()) != 3 {
                refuse(format!("a permission row without the presets\n{b}"));
            }
            let preset = r["config"]["defaultPreset"].as_str().unwrap_or_default().to_string();
            with(|s| {
                s.preset = preset;
                s.preset_named = true;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlays() {
        let two = rows(
            "- id: permission\n  config:\n    defaultPreset: read-only\n    mode: !!js process.env.X ?? 'y'\n- id: x\n",
        )
        .unwrap();
        assert_eq!(two[0]["config"]["defaultPreset"].as_str(), Some("read-only"));
        assert_eq!(two[1]["id"].as_str(), Some("x"));
        for bad in ["", "a: b", "- just words", "[]", "- {"] {
            assert!(rows(bad).is_err(), "{bad:?}");
        }
    }
}
