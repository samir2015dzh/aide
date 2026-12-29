//! `customagents.go`: coding agents the owner added on this machine: ACP
//! agents started with the command, arguments, environment and folder the
//! owner gave, then listed, checked and run as the built-in ones are. They
//! are kept in agents.json in the machine's data folder; the values of
//! their secret variables (named like a key, a token or a password, or
//! marked secret) in its credential store (agentsecrets.rs), never in that
//! file. A change is in use at once: no restart.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use aide_base::{gofile, goquote::quote};
use aide_proto::aide::machine::v1 as mv1;
use aide_provider::{Provider, acp};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use buffa::MessageField;
use connectrpc::ErrorCode;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::agentsecrets::{SECRET_STORE, open_secret, seal_secret};
use crate::audit::AuditRecord;
use crate::machine::{Providers, agent_names};
use crate::sessionmeta::nullable;
use crate::sessions::{Principal, PrincipalKind};
use crate::{Machine, Result, cerr, plain};

/// `customAgentsFile` and `customSecretsFile`: where they are kept, in the
/// data folder.
const CUSTOM_AGENTS_FILE: &str = "agents.json";
const CUSTOM_SECRETS_FILE: &str = "keys/agent-secrets.json";

/// `maxCustomAgents` bounds what a machine keeps (and checks each time).
const MAX_CUSTOM_AGENTS: usize = 32;

/// `customTestTimeout` bounds a test: an agent run through npx may first
/// download itself.
const CUSTOM_TEST_TIMEOUT: Duration = Duration::from_secs(90);

static CUSTOM_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[a-z][a-z0-9-]{0,31}\z").unwrap());
static ENV_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[A-Za-z_][A-Za-z0-9_]{0,127}\z").unwrap());
/// `secretNameRE`: a variable named like this holds a secret, whatever the
/// owner said.
static SECRET_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("(?i)KEY|TOKEN|SECRET|PASSW|CREDENTIAL|AUTH|COOKIE|PRIVATE").unwrap());

/// `looksSecret`: a variable's value is a secret by its name.
pub(crate) fn looks_secret(name: &str) -> bool {
    SECRET_NAME.is_match(name)
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// `customAgent`: an agent as agents.json keeps it; a secret variable has
/// no value there.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct CustomAgent {
    #[serde(deserialize_with = "nullable")]
    pub(crate) name: String,
    #[serde(deserialize_with = "nullable")]
    pub(crate) command: String,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "Vec::is_empty")]
    pub(crate) args: Vec<String>,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "Vec::is_empty")]
    pub(crate) env: Vec<CustomEnv>,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "String::is_empty")]
    pub(crate) dir: String,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "String::is_empty")]
    pub(crate) source: String,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "String::is_empty")]
    pub(crate) registry_id: String,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "String::is_empty")]
    pub(crate) registry_version: String,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "String::is_empty")]
    pub(crate) distribution: String,
}

/// `customEnv`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct CustomEnv {
    #[serde(deserialize_with = "nullable")]
    pub(crate) name: String,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "String::is_empty")]
    pub(crate) value: String,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "is_false")]
    pub(crate) secret: bool,
}

/// `customFile`: agents.json.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct CustomFile {
    #[serde(deserialize_with = "nullable")]
    agents: Vec<CustomAgent>,
}

/// `secretsFile`: the credential store's file: each agent's secret values
/// by variable, sealed (seal_secret), in base64.
type SecretsFile = BTreeMap<String, Option<BTreeMap<String, Option<String>>>>;

/// `customAgents`: this machine's, with the values of their secrets, and
/// their providers (Go's `custom`, under the same lock).
#[derive(Clone, Default)]
pub(crate) struct CustomAgents {
    pub(crate) list: Vec<CustomAgent>,
    pub(crate) secrets: HashMap<String, HashMap<String, String>>,
    pub(crate) custom: Providers,
}

/// `json.MarshalIndent(v, "", "  ")`: <, >, & and the line separators
/// escaped.
fn marshal_indent(v: &impl Serialize) -> Vec<u8> {
    serde_json::to_string_pretty(v)
        .unwrap_or_default()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
        .into_bytes()
}

fn write_file_atomic(path: &Path, b: &[u8]) -> std::io::Result<()> {
    gofile::mkdir_all(&gofile::dir(path), 0o700)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    gofile::write_file(Path::new(&tmp), b, 0o600)?;
    gofile::rename(Path::new(&tmp), path)
}

impl CustomAgents {
    /// `readCustomAgents`, with the providers made.
    fn read(data_dir: &Path) -> std::result::Result<CustomAgents, String> {
        let mut c = CustomAgents::default();
        let read = |name: &str| match std::fs::read(data_dir.join(name)) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(gofile::path_error("open", &data_dir.join(name), e).to_string()),
        };
        let Some(b) = read(CUSTOM_AGENTS_FILE)? else { return Ok(c) };
        let f: CustomFile = serde_json::from_slice(&b).map_err(|e| format!("{CUSTOM_AGENTS_FILE}: {e}"))?;
        let sealed: SecretsFile = match read(CUSTOM_SECRETS_FILE)? {
            Some(b) if !b.is_empty() => {
                Option::<SecretsFile>::deserialize(&mut serde_json::Deserializer::from_slice(&b))
                    .map_err(|e| format!("{CUSTOM_SECRETS_FILE}: {e}"))?
                    .unwrap_or_default()
            }
            _ => SecretsFile::new(),
        };
        for (agent, vars) in sealed {
            let mut open = HashMap::new();
            for (name, v) in vars.unwrap_or_default() {
                let v = B64.decode(v.unwrap_or_default()).map_err(|e| format!("{CUSTOM_SECRETS_FILE}: {e}"))?;
                let v = open_secret(&v).map_err(|e| format!("opening {agent}'s {name}: {e}"))?;
                open.insert(name, String::from_utf8_lossy(&v).into_owned());
            }
            c.secrets.insert(agent, open);
        }
        for a in &f.agents {
            c.custom.insert(a.name.clone(), Arc::new(custom_provider(a, c.secrets.get(&a.name))));
        }
        c.list = f.agents;
        Ok(c)
    }

    /// `write` saves c: the secrets first, then the agents that name them;
    /// each file whole under another name, then renamed over the old one.
    fn write(&self, data_dir: &Path) -> Result<()> {
        let mut sealed = SecretsFile::new();
        for (agent, vars) in self.secrets.iter().filter(|(_, v)| !v.is_empty()) {
            let mut m = BTreeMap::new();
            for (name, v) in vars {
                let b = seal_secret(v.as_bytes())
                    .map_err(|e| plain(format!("sealing {agent}'s {name} ({SECRET_STORE}): {e}")))?;
                m.insert(name.clone(), Some(B64.encode(b)));
            }
            sealed.insert(agent.clone(), Some(m));
        }
        write_file_atomic(&data_dir.join(CUSTOM_SECRETS_FILE), &marshal_indent(&sealed)).map_err(plain)?;
        let f = CustomFile { agents: self.list.clone() };
        write_file_atomic(&data_dir.join(CUSTOM_AGENTS_FILE), &marshal_indent(&f)).map_err(plain)
    }
}

/// `customProvider`: how an agent runs: as an ACP agent, with its variables.
fn custom_provider(a: &CustomAgent, secrets: Option<&HashMap<String, String>>) -> acp::Provider {
    let env = a
        .env
        .iter()
        .map(|e| {
            let v = if e.secret { secrets.and_then(|s| s.get(&e.name)) } else { Some(&e.value) };
            format!("{}={}", e.name, v.map(String::as_str).unwrap_or_default())
        })
        .collect();
    let agent = acp::Agent {
        name: a.name.clone(),
        command: a.command.clone(),
        args: a.args.clone(),
        names: vec![a.name.clone()],
        custom: true,
        env,
        dir: a.dir.clone(),
        ..Default::default()
    };
    acp::Provider::new(agent, "")
}

fn owner_only(p: &Principal) -> Result<()> {
    if p.kind != PrincipalKind::Owner {
        return Err(cerr(ErrorCode::PermissionDenied, "owner only"));
    }
    Ok(())
}

fn or_local(source: &str) -> String {
    if source.is_empty() { "local".into() } else { source.into() }
}

impl Machine {
    /// `loadCustomAgents` reads agents.json and the secrets, and makes
    /// their providers. What can't be read is logged: the machine runs
    /// without them.
    pub(crate) fn load_custom_agents(&self) {
        match CustomAgents::read(&self.cfg.data_dir) {
            Ok(c) => *self.customs.write().unwrap() = c,
            Err(e) => self.warn("custom agents not loaded", &[("err", e)]),
        }
    }

    /// `provider`: the coding agent by that name, built in or custom; None
    /// when there is none.
    pub(crate) fn provider(&self, name: &str) -> Option<Arc<dyn Provider>> {
        if let Some(p) = self.cfg.providers.get(name) {
            return Some(p.clone());
        }
        self.customs.read().unwrap().custom.get(name).cloned()
    }

    /// `providers`: all the coding agents, built in and custom.
    pub(crate) fn providers(&self) -> Providers {
        let mut ps = self.customs.read().unwrap().custom.clone();
        ps.extend(self.cfg.providers.iter().map(|(k, v)| (k.clone(), v.clone())));
        ps
    }

    /// `customNames` and `customMeta`: the custom agents in the order they
    /// were added, each with where it came from ("local" unless said) and
    /// its Registry id and version.
    pub(crate) fn custom_metas(&self) -> Vec<(String, String, String, String)> {
        let c = self.customs.read().unwrap();
        c.list
            .iter()
            .map(|a| (a.name.clone(), or_local(&a.source), a.registry_id.clone(), a.registry_version.clone()))
            .collect()
    }

    /// `knownAgent`: a coding agent of this machine has that name.
    pub(crate) fn known_agent(&self, name: &str) -> bool {
        agent_names().iter().any(|a| a == name) || self.provider(name).is_some()
    }

    /// The name is one Aide has built in.
    pub(crate) fn built_in_name(&self, name: &str) -> bool {
        name == "fake" || self.cfg.providers.contains_key(name) || agent_names().iter().any(|a| a == name)
    }

    /// `checkCustomAgent` checks what the owner gave for an agent; with
    /// saved, the secret values kept for one of that name, it fills in a
    /// secret left empty.
    fn check_custom_agent(
        &self,
        def: Option<&mv1::CustomAgent>,
        saved: Option<&HashMap<String, String>>,
    ) -> Result<(CustomAgent, HashMap<String, String>)> {
        let bad = |m: String| Err(cerr(ErrorCode::InvalidArgument, m));
        let Some(def) = def else { return bad("no agent given".into()) };
        let source = or_local(def.source.trim());
        let distribution = def.distribution.trim();
        let mut a = CustomAgent {
            name: def.name.clone(),
            command: def.command.trim().into(),
            args: def.args.clone(),
            env: Vec::new(),
            dir: def.dir.trim().into(),
            distribution: if distribution.is_empty() { source.clone() } else { distribution.into() },
            source,
            registry_id: def.registry_id.trim().into(),
            registry_version: def.registry_version.trim().into(),
        };
        if !CUSTOM_NAME.is_match(&a.name) {
            return bad(format!(
                "the name {} is not one Aide can use: lower case letters, digits and -, starting with a letter, at most 32",
                quote(&a.name)
            ));
        }
        if self.built_in_name(&a.name) {
            return bad(format!("{} is the name of an agent Aide has built in: choose another", quote(&a.name)));
        }
        if a.command.is_empty() {
            return bad("give the command that starts the agent".into());
        }
        if a.command.contains(['\0', '\n', '\r']) {
            return bad("the command must be one line".into());
        }
        if a.args.len() > 64 {
            return bad("at most 64 arguments".into());
        }
        if a.args.iter().any(|x| x.len() > 4096 || x.contains('\0')) {
            return bad("an argument is too long, or holds a NUL".into());
        }
        if !a.dir.is_empty() {
            if (a.dir == "~" || a.dir.starts_with("~/") || a.dir.starts_with("~\\"))
                && let Some(home) = crate::roots::home_dir().filter(|h| !h.is_empty())
            {
                a.dir = aide_base::paths::join(&[&home, &a.dir[1..]]);
            }
            let p = Path::new(&a.dir);
            if !p.is_dir() || !p.is_absolute() {
                return bad(format!("the working folder {} is not a folder on this machine", quote(&def.dir)));
            }
        }
        let mut secrets = HashMap::new();
        let mut seen = HashSet::new();
        for e in &def.env {
            let name = e.name.trim();
            if !ENV_NAME.is_match(name) {
                return bad(format!(
                    "{} is not a variable name: letters, digits and _, not starting with a digit",
                    quote(&e.name)
                ));
            }
            if !seen.insert(name.to_ascii_uppercase()) {
                return bad(format!("the variable {name} is given twice"));
            }
            if e.value.contains('\0') {
                return bad(format!("the value of {name} holds a NUL"));
            }
            if !e.secret && !looks_secret(name) {
                a.env.push(CustomEnv { name: name.into(), value: e.value.clone(), secret: false });
                continue;
            }
            let v = if !e.value.is_empty() {
                e.value.clone()
            } else if let Some(old) = saved.and_then(|s| s.get(name)) {
                old.clone()
            } else {
                return bad(format!("give a value for {name}"));
            };
            secrets.insert(name.to_string(), v);
            a.env.push(CustomEnv { name: name.into(), value: String::new(), secret: true });
        }
        Ok((a, secrets))
    }

    /// `SaveCustomAgent` adds a custom agent, or changes the one by its
    /// name, and checks it at once.
    pub(crate) fn save_custom_agent(&self, def: Option<&mv1::CustomAgent>) -> Result<()> {
        let (name, command, n_secrets) = {
            let mut cur = self.customs.write().unwrap();
            let (a, secrets) = self.check_custom_agent(def, def.and_then(|d| cur.secrets.get(&d.name)))?;
            let mut c = cur.clone();
            if let Some(i) = c.list.iter().position(|x| x.name == a.name) {
                c.list[i] = a.clone();
            } else if c.list.len() >= MAX_CUSTOM_AGENTS {
                return Err(cerr(
                    ErrorCode::ResourceExhausted,
                    format!("at most {MAX_CUSTOM_AGENTS} custom agents on a machine"),
                ));
            } else {
                c.list.push(a.clone());
            }
            c.custom.insert(a.name.clone(), Arc::new(custom_provider(&a, Some(&secrets))));
            let n = secrets.len();
            c.secrets.insert(a.name.clone(), secrets);
            c.write(&self.cfg.data_dir)?;
            *cur = c;
            (a.name, a.command, n)
        };
        self.audit_log(AuditRecord {
            kind: "agent".into(),
            subject: name.clone(),
            action: "save".into(),
            detail: command.clone(),
            ..Default::default()
        });
        self.info(
            "custom agent saved",
            &[
                ("agent", name.clone()),
                ("command", command),
                ("secrets", n_secrets.to_string()),
                ("secret_store", SECRET_STORE.into()),
            ],
        );
        self.recheck(&name);
        Ok(())
    }

    /// `RemoveCustomAgent` takes a custom agent off this machine. A session
    /// of it that is running goes on; it can't be started again.
    pub(crate) fn remove_custom_agent(&self, name: &str) -> Result<()> {
        let removed = {
            let mut cur = self.customs.write().unwrap();
            let Some(i) = cur.list.iter().position(|x| x.name == name) else {
                return Err(cerr(ErrorCode::NotFound, format!("no custom agent {} on this machine", quote(name))));
            };
            let mut c = cur.clone();
            let removed = c.list.remove(i);
            c.secrets.remove(name);
            c.custom.remove(name);
            c.write(&self.cfg.data_dir)?;
            *cur = c;
            removed
        };
        if removed.source == "registry"
            && removed.distribution == "binary"
            && let Err(e) = self.acp_registry().uninstall(name)
        {
            self.warn("cleaning up removed registry agent files", &[("agent", name.into()), ("err", e)]);
        }
        {
            let mut c = self.mu.lock().unwrap();
            c.infos.remove(name);
            c.pending.remove(name);
        }
        self.audit_log(AuditRecord {
            kind: "agent".into(),
            subject: name.into(),
            action: "remove".into(),
            ..Default::default()
        });
        self.info("custom agent removed", &[("agent", name.into())]);
        Ok(())
    }

    /// `CustomAgents` lists the custom agents, without their secrets'
    /// values.
    pub(crate) fn custom_agents(&self) -> mv1::ListCustomAgentsResponse {
        let c = self.customs.read().unwrap();
        let agents = c
            .list
            .iter()
            .map(|a| mv1::CustomAgent {
                name: a.name.clone(),
                command: a.command.clone(),
                args: a.args.clone(),
                env: a
                    .env
                    .iter()
                    .map(|e| mv1::AgentEnv {
                        name: e.name.clone(),
                        value: e.value.clone(),
                        secret: e.secret,
                        ..Default::default()
                    })
                    .collect(),
                dir: a.dir.clone(),
                source: or_local(&a.source),
                registry_id: a.registry_id.clone(),
                registry_version: a.registry_version.clone(),
                distribution: a.distribution.clone(),
                ..Default::default()
            })
            .collect();
        mv1::ListCustomAgentsResponse { agents, ..Default::default() }
    }

    /// `TestCustomAgent` starts an agent as given once, in a scratch
    /// folder, and does the ACP handshake (initialize, then a new
    /// session); then stops it. Nothing is kept.
    pub(crate) async fn test_custom_agent(
        &self,
        def: Option<&mv1::CustomAgent>,
    ) -> Result<mv1::TestCustomAgentResponse> {
        let (a, secrets) = {
            let c = self.customs.read().unwrap();
            self.check_custom_agent(def, def.and_then(|d| c.secrets.get(&d.name)))?
        };
        let dir = crate::setup::ScratchDir::new()?;
        let (tmp, work) = (dir.0.join("tmp"), dir.0.join("work"));
        let _ = gofile::mkdir_all(&tmp, 0o700);
        let _ = gofile::mkdir_all(&work, 0o700);
        let start = Instant::now();
        self.audit_log(AuditRecord {
            kind: "test".into(),
            subject: a.name.clone(),
            detail: a.command.clone(),
            ..Default::default()
        });
        let check = aide_provider::Check::default().within(CUSTOM_TEST_TIMEOUT);
        let env = aide_proc::shellenv::env(&tmp.to_string_lossy());
        let (g, err) = custom_provider(&a, Some(&secrets)).handshake_told(&check, &env, &work.to_string_lossy()).await;
        Ok(mv1::TestCustomAgentResponse {
            ok: err.is_none() && g.session,
            reason: err.map(|e| aide_provider::redact(&e.to_string())).unwrap_or_default(),
            agent_title: g.title,
            agent_version: g.version,
            auth_methods: g.auth,
            millis: start.elapsed().as_millis() as u32,
            protocol_version: g.protocol_version,
            capabilities: MessageField::some(crate::acpregistry::capabilities_proto(&g.capabilities)),
            models: g
                .models
                .iter()
                .map(|m| {
                    self.enrich_agent_model(mv1::AgentModel {
                        id: m.id.clone(),
                        name: m.name.clone(),
                        efforts: m.efforts.clone().unwrap_or_default(),
                        resolved: m.resolved.clone(),
                        source: m.source.clone(),
                        ..Default::default()
                    })
                })
                .collect(),
            ..Default::default()
        })
    }

    // The calls (adminService).

    pub(crate) async fn rpc_list_custom_agents(
        self: &Arc<Self>,
        p: Principal,
        _req: mv1::ListCustomAgentsRequest,
    ) -> Result<mv1::ListCustomAgentsResponse> {
        owner_only(&p)?;
        Ok(self.custom_agents())
    }

    pub(crate) async fn rpc_save_custom_agent(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::SaveCustomAgentRequest,
    ) -> Result<mv1::SaveCustomAgentResponse> {
        owner_only(&p)?;
        self.save_custom_agent(req.agent.as_option())?;
        Ok(Default::default())
    }

    pub(crate) async fn rpc_remove_custom_agent(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::RemoveCustomAgentRequest,
    ) -> Result<mv1::RemoveCustomAgentResponse> {
        owner_only(&p)?;
        self.remove_custom_agent(&req.name)?;
        Ok(Default::default())
    }

    pub(crate) async fn rpc_test_custom_agent(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::TestCustomAgentRequest,
    ) -> Result<mv1::TestCustomAgentResponse> {
        owner_only(&p)?;
        self.test_custom_agent(req.agent.as_option()).await
    }

    pub(crate) async fn rpc_list_acp_registry(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ListACPRegistryRequest,
    ) -> Result<mv1::ListACPRegistryResponse> {
        owner_only(&p)?;
        Ok(self.list_acp_registry(req.refresh).await)
    }

    pub(crate) async fn rpc_install_acp_registry_agent(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::InstallACPRegistryAgentRequest,
    ) -> Result<mv1::InstallACPRegistryAgentResponse> {
        owner_only(&p)?;
        self.install_acp_registry_agent(&req).await
    }
}

#[cfg(test)]
#[path = "customagents_tests.rs"]
pub(crate) mod tests;
