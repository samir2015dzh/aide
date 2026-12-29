//! pi (Go's provider/pi, 工单 #259): its CLI in `--mode rpc`, JSONL over
//! stdio (crate::pirpc); its models from `pi --list-models`.

use std::any::Any;
use std::collections::HashSet;
use std::time::Duration;

use aide_proto::aide::session::v1::FailureKind;
use async_trait::async_trait;

use crate::cliagent::{exe_name, first_line, home_dir, join, look_in_path, stat_ok};
use crate::pirpc::{self, Dialect};
use crate::{Check, Error, Info, Model, Problem, StartSpec, Started, fail, probe, probe_env, search_path};

static PI: Dialect = Dialect { name: "pi", mode: "rpc", prompt_id: "req", handshake: false, messages: true };

/// `Provider`: drives the pi CLI over newline-delimited JSONL stdio.
#[derive(Clone, Debug, Default)]
pub struct Provider {
    /// The CLI to run ("" to look for it; tests).
    pub binary: String,
    /// The PATH it is looked for on ("" the login shell's).
    pub path_env: String,
}

impl Provider {
    /// A provider running bin.
    pub fn with_binary(bin: impl Into<String>) -> Provider {
        Provider { binary: bin.into(), ..Default::default() }
    }

    /// `findBinary`: the one set, $PI_BIN, pi on the PATH, then where its
    /// installers put it.
    fn find_binary(&self) -> String {
        if !self.binary.is_empty() {
            return self.binary.clone();
        }
        let env_bin = std::env::var("PI_BIN").unwrap_or_default();
        let env_bin = env_bin.trim();
        if !env_bin.is_empty() && stat_ok(env_bin) {
            return env_bin.to_string();
        }
        let bin = look_in_path("pi", &search_path(&self.path_env));
        if !bin.is_empty() {
            return bin;
        }
        let home = home_dir();
        if !home.is_empty() {
            for c in [
                join(&[&home, ".local", "bin", &exe_name("pi")]),
                join(&[&home, ".npm-global", "bin", &exe_name("pi")]),
                join(&[&home, ".volta", "bin", &exe_name("pi")]),
            ] {
                if crate::cliagent::file_exists(&c) {
                    return c;
                }
            }
        }
        String::new()
    }
}

/// `probeModels`: what `pi --list-models` lists, a model's id the first
/// word of its line (comments and the "Available …" heading left out).
async fn probe_models(check: Check, env: &[String], bin: &str) -> Vec<Model> {
    let check = check.within(Duration::from_secs(5));
    let (out, problem, _) = probe(env, bin, &["--list-models".into()], check.deadline).await;
    if problem != Problem::None {
        return Vec::new();
    }
    parse_models(&String::from_utf8_lossy(&out))
}

fn parse_models(out: &str) -> Vec<Model> {
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    for line in out.split('\n') {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.to_lowercase().starts_with("available") {
            continue;
        }
        let Some(id) = line.split_whitespace().next() else { continue };
        if !seen.insert(id.to_string()) {
            continue;
        }
        models.push(Model { id: id.into(), name: id.into(), ..Default::default() });
    }
    models
}

#[async_trait]
impl crate::Provider for Provider {
    fn name(&self) -> String {
        "pi".into()
    }

    async fn discover(&self, check: Check) -> Info {
        let bin = self.find_binary();
        let mut info = Info {
            name: "pi".into(),
            binary: bin.clone(),
            // As omp's: no model switch within a session (工单 #297).
            capabilities: Some(crate::Capabilities {
                select_model: true,
                rollback: true,
                resume: true,
                restart: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        if bin.is_empty() {
            info.problem = Problem::NotFound;
            info.detail = "pi CLI not found in PATH (install: npm i -g @mariozechner/pi-coding-agent)".into();
            return info;
        }
        let env = probe_env(&self.path_env);
        let (out, problem, detail) =
            probe(&env, &bin, &["--version".into()], check.within(Duration::from_secs(5)).deadline).await;
        if problem != Problem::None {
            (info.problem, info.detail) = (problem, detail);
            return info;
        }
        info.available = true;
        // pi runs on provider API keys or its local configuration, which a
        // session's run verifies.
        info.logged_in = true;
        info.version = first_line(&String::from_utf8_lossy(&out));
        let models = probe_models(check, &env, &bin).await;
        if !models.is_empty() {
            info.models = models;
        }
        info
    }

    async fn start(&self, spec: StartSpec) -> Result<Started, Error> {
        let bin = self.find_binary();
        if bin.is_empty() {
            return Err(fail(FailureKind::FAILURE_KIND_START_FAILED, "pi CLI not found"));
        }
        pirpc::start(&PI, &bin, spec).await
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_listed() {
        let m = parse_models(
            "Available models:\n# comment\nanthropic/claude-sonnet-4-5  Claude Sonnet\n\nopenai/gpt-5.4\nanthropic/claude-sonnet-4-5 again\n",
        );
        let ids: Vec<&str> = m.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["anthropic/claude-sonnet-4-5", "openai/gpt-5.4"]);
        assert_eq!(m[1].name, "openai/gpt-5.4");
    }
}
