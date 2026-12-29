//! oh-my-pi (`omp`, Go's provider/omp, 工单 #259): its CLI in
//! `--mode rpc-ui`, JSONL over stdio with the v1/v2 ready /
//! negotiate_protocol handshake (the protocol is pi's, crate::pirpc).

use std::any::Any;
use std::time::Duration;

use aide_proto::aide::session::v1::FailureKind;
use async_trait::async_trait;

use crate::cliagent::{exe_name, first_line, home_dir, join, look_in_path, stat_ok};
use crate::pirpc::{self, Dialect};
use crate::{Capabilities, Check, Error, Info, Problem, StartSpec, Started, fail, probe, probe_env, search_path};

static OMP: Dialect = Dialect { name: "omp", mode: "rpc-ui", prompt_id: "omp", handshake: true, messages: false };

/// `Provider`: drives the oh-my-pi CLI over JSONL stdio.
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

    /// `findBinary`: the one set, $OMP_BIN, omp on the PATH, then where
    /// its installers put it.
    fn find_binary(&self) -> String {
        if !self.binary.is_empty() {
            return self.binary.clone();
        }
        let env_bin = std::env::var("OMP_BIN").unwrap_or_default();
        let env_bin = env_bin.trim();
        if !env_bin.is_empty() && stat_ok(env_bin) {
            return env_bin.to_string();
        }
        let bin = look_in_path("omp", &search_path(&self.path_env));
        if !bin.is_empty() {
            return bin;
        }
        let home = home_dir();
        if !home.is_empty() {
            for c in [
                join(&[&home, ".local", "bin", &exe_name("omp")]),
                join(&[&home, ".bun", "bin", &exe_name("omp")]),
                join(&[&home, ".npm-global", "bin", &exe_name("omp")]),
            ] {
                if crate::cliagent::file_exists(&c) {
                    return c;
                }
            }
        }
        String::new()
    }
}

/// What omp supports: no model switch within a session, it runs the model
/// it was started with (工单 #297); rollback is Aide's (a fresh
/// conversation told what was dropped), resume its session file.
fn capabilities() -> Capabilities {
    Capabilities { select_model: true, rollback: true, resume: true, restart: true, ..Default::default() }
}

#[async_trait]
impl crate::Provider for Provider {
    fn name(&self) -> String {
        "omp".into()
    }

    async fn discover(&self, check: Check) -> Info {
        let bin = self.find_binary();
        let mut info =
            Info { name: "omp".into(), binary: bin.clone(), capabilities: Some(capabilities()), ..Default::default() };
        if bin.is_empty() {
            info.problem = Problem::NotFound;
            info.detail = "omp CLI not found in PATH (install: npm i -g @oh-my-pi/pi-coding-agent)".into();
            return info;
        }
        let check = check.within(Duration::from_secs(5));
        let (out, problem, detail) =
            probe(&probe_env(&self.path_env), &bin, &["--version".into()], check.deadline).await;
        if problem != Problem::None {
            (info.problem, info.detail) = (problem, detail);
            return info;
        }
        info.available = true;
        info.logged_in = true;
        info.version = first_line(&String::from_utf8_lossy(&out));
        info
    }

    async fn start(&self, spec: StartSpec) -> Result<Started, Error> {
        let bin = self.find_binary();
        if bin.is_empty() {
            return Err(fail(FailureKind::FAILURE_KIND_START_FAILED, "omp CLI not found"));
        }
        pirpc::start(&OMP, &bin, spec).await
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
