//! The official ACP Registry's agents (工单 #110): listed
//! as this machine can run them, and installed here as custom agents (or,
//! for a built-in agent's own program, where that agent finds it); and what
//! each coding agent can truly do (工单 #110, #112).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use aide_catalog::acpregistry::{Options, Registry, best_distribution, builtin, dedicated_builtin};
use aide_proto::aide::machine::v1 as mv1;
use aide_provider::{Capabilities, Info, Provider, acp};
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::audit::AuditRecord;
use crate::checks::timestamp;
use crate::customagents::looks_secret;
use crate::{Machine, Result, cerr};

impl Machine {
    /// `acpRegistry`: the Registry's client, made at its first use.
    pub(crate) fn acp_registry(&self) -> Arc<Registry> {
        let mut reg = self.acp_reg.lock().unwrap();
        reg.get_or_insert_with(|| {
            Arc::new(Registry::new(Options { data_dir: Some(self.cfg.data_dir.clone()), ..Default::default() }))
        })
        .clone()
    }

    /// `SetACPRegistry`.
    #[cfg(test)]
    pub(crate) fn set_acp_registry(&self, reg: Arc<Registry>) {
        *self.acp_reg.lock().unwrap() = Some(reg);
    }

    /// `ListACPRegistry`: the official ACP Registry's agents, each with
    /// whether this machine can run it and what it is installed as.
    pub(crate) async fn list_acp_registry(&self, refresh: bool) -> mv1::ListACPRegistryResponse {
        let res = self.acp_registry().list(refresh).await;
        // The custom agents, by their Registry id or name.
        let installed: HashMap<String, String> = self
            .customs
            .read()
            .unwrap()
            .list
            .iter()
            .map(|a| (if a.registry_id.is_empty() { &a.name } else { &a.registry_id }.clone(), a.name.clone()))
            .collect();
        // The agents found on this machine.
        let available: HashSet<String> = {
            let c = self.mu.lock().unwrap();
            c.infos.iter().filter(|(_, i)| i.available).map(|(n, _)| n.clone()).collect()
        };
        let entries = res
            .entries
            .iter()
            .map(|e| {
                // sha256_verified: a binary is installed only when the
                // Registry declares its SHA-256, and checked against it.
                let (dist, sha256_verified, reason) = best_distribution(e, &res.platform);
                let mut installed_as = installed.get(&e.id).cloned().unwrap_or_default();
                let dedicated = dedicated_builtin(e);
                let own = if dedicated.is_empty() { e.id.clone() } else { dedicated };
                if installed_as.is_empty() && available.contains(&own) {
                    installed_as = own;
                }
                let b = builtin(&e.id);
                if !b.is_empty() && available.contains(&b) {
                    installed_as = b; // the built-in agent's own program (工单 #133)
                }
                mv1::ACPRegistryEntry {
                    id: e.id.clone(),
                    name: e.name.clone(),
                    version: e.version.clone(),
                    description: e.description.clone(),
                    repository: e.repository.clone(),
                    license: e.license.clone(),
                    authors: e.authors.clone(),
                    distribution: dist.into(),
                    sha256_verified,
                    supported: !dist.is_empty(),
                    // Not why its binary is not used, when a runner is.
                    unsupported_reason: if dist.is_empty() { reason } else { String::new() },
                    installed: !installed_as.is_empty(),
                    installed_as,
                    ..Default::default()
                }
            })
            .collect();
        mv1::ListACPRegistryResponse {
            entries,
            source: res.source,
            synced_at: res.synced_at.map(|t| MessageField::some(timestamp(t.into()))).unwrap_or_default(),
            last_error: res.last_error,
            platform: res.platform,
            ..Default::default()
        }
    }

    /// `InstallACPRegistryAgent` downloads a Registry agent (a binary's
    /// SHA-256 checked) into a folder of its own and makes it a custom
    /// agent of this machine.
    pub(crate) async fn install_acp_registry_agent(
        self: &Arc<Self>,
        req: &mv1::InstallACPRegistryAgentRequest,
    ) -> Result<mv1::InstallACPRegistryAgentResponse> {
        if req.registry_id.trim().is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "registry_id is required"));
        }
        let name = builtin(&req.registry_id);
        if !name.is_empty() {
            return self.install_builtin_program(&req.registry_id, &name).await;
        }
        let reserved = |name: &str| {
            self.built_in_name(name)
                || self.customs.read().unwrap().list.iter().any(|a| a.name == name && a.registry_id != req.registry_id)
        };
        let reg = self.acp_registry();
        let inst = reg
            .install(&req.registry_id, &req.name, Some(&reserved))
            .await
            .map_err(|e| cerr(ErrorCode::FailedPrecondition, e))?;
        let def = mv1::CustomAgent {
            name: inst.name.clone(),
            command: inst.command,
            args: inst.args,
            env: inst
                .env
                .iter()
                .map(|(k, v)| mv1::AgentEnv {
                    name: k.clone(),
                    value: v.clone(),
                    secret: looks_secret(k),
                    ..Default::default()
                })
                .collect(),
            dir: inst.dir,
            source: "registry".into(),
            registry_id: inst.registry_id.clone(),
            registry_version: inst.registry_version.clone(),
            distribution: inst.distribution.clone(),
            ..Default::default()
        };
        if let Err(e) = self.save_custom_agent(Some(&def)) {
            if !inst.install_dir.is_empty() {
                let _ = reg.uninstall(&inst.name);
            }
            return Err(e);
        }
        self.audit_log(AuditRecord {
            kind: "agent".into(),
            subject: inst.name,
            action: "install_registry".into(),
            detail: format!("{}@{} ({})", inst.registry_id, inst.registry_version, inst.distribution),
            ..Default::default()
        });
        Ok(mv1::InstallACPRegistryAgentResponse {
            agent: MessageField::some(def),
            install_dir: inst.install_dir,
            sha256: inst.sha256,
            ..Default::default()
        })
    }

    /// `installBuiltinProgram` installs the program a built-in agent runs —
    /// Google's Antigravity ACP server, which neither the Antigravity
    /// desktop app nor agy brings (工单 #133) — from its official Registry
    /// entry, checked, where the agent finds it, and checks the agent
    /// again: done only once the agent is found there, not when the files
    /// are.
    async fn install_builtin_program(
        self: &Arc<Self>,
        registry_id: &str,
        name: &str,
    ) -> Result<mv1::InstallACPRegistryAgentResponse> {
        let home = crate::roots::home_dir()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| cerr(ErrorCode::FailedPrecondition, "$HOME is not defined"))?;
        let dir = PathBuf::from(acp::antigravity_dir(&home, std::env::consts::OS));
        let inst = self
            .acp_registry()
            .install_to(registry_id, &dir)
            .await
            .map_err(|e| cerr(ErrorCode::FailedPrecondition, e))?;
        // A check under way began before the files were there: it ends
        // first, then the agent is checked again unless what it found
        // already has it.
        crate::wait_checked(self.check_agents(true, std::time::Duration::ZERO)).await;
        let info = self.provider_info(name).await;
        if !info.available {
            let why = if info.detail.is_empty() { "not found" } else { &info.detail };
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("{} is installed in {}, but it does not start: {why}", inst.registry_id, inst.install_dir),
            ));
        }
        self.audit_log(AuditRecord {
            kind: "agent".into(),
            subject: name.into(),
            action: "install_program".into(),
            detail: format!(
                "{}@{} (binary, sha256 {}) in {}",
                inst.registry_id, inst.registry_version, inst.sha256, inst.install_dir
            ),
            ..Default::default()
        });
        Ok(mv1::InstallACPRegistryAgentResponse {
            agent: MessageField::some(mv1::CustomAgent {
                name: name.into(),
                command: inst.command,
                args: inst.args,
                source: "builtin".into(),
                registry_id: inst.registry_id,
                registry_version: inst.registry_version,
                distribution: inst.distribution,
                ..Default::default()
            }),
            install_dir: inst.install_dir,
            sha256: inst.sha256,
            ..Default::default()
        })
    }

    /// `truthfulCapabilities`: what the coding agent name can do here, and
    /// the protocol version negotiated with it. It may be called with mu
    /// held.
    pub(crate) fn truthful_capabilities(
        &self,
        name: &str,
        p: Option<&dyn Provider>,
        info: &Info,
    ) -> (mv1::AgentCapabilities, u32) {
        let mut version = info.protocol_version;
        let mut caps = if let Some(c) = &info.capabilities {
            c.clone()
        } else if let Some((c, v)) = p.and_then(|p| p.observed_capabilities()) {
            if version == 0 {
                version = v;
            }
            c
        } else {
            default_capabilities_for(name, p.is_some())
        };
        let as_acp = p.and_then(|p| p.as_any().downcast_ref::<acp::Provider>());
        // An ACP agent's efforts and modes are known once a session (or its
        // presets) showed them: what it offers here, not a fixed claim.
        if as_acp.is_some() || !matches!(name, "claude" | "codex" | "fake" | "pi" | "omp" | "zcode") {
            caps.select_mode |= !info.modes.is_empty();
            caps.select_effort |= info.models.iter().any(|m| m.efforts.as_ref().is_some_and(|e| !e.is_empty()));
        }
        // DSH takes a message into a running turn where DSH Desktop runs
        // its sessions, not over ACP (工单 #302).
        if as_acp.is_some_and(|a| a.native.is_some()) {
            caps.steer = self.dsh_in_desktop();
        }
        // Antigravity's ACP server signs in from Aide (工单 #183).
        if name == "antigravity" {
            caps.login_in_aide = true;
        }
        // Signing out and in afresh is signing in from Aide first (工单 #238).
        caps.relogin &= caps.login_in_aide;
        // Rollback as can_rollback_conversation says (#113).
        if let Some(rb) = p.and_then(|p| p.as_rollbacker()) {
            caps.rollback = rb.can_rollback_conversation().0;
        }
        // Any that resumes a conversation restarts (#258).
        caps.restart |= caps.resume;
        (capabilities_proto(&caps), version)
    }
}

/// `capabilitiesProto`.
pub(crate) fn capabilities_proto(c: &Capabilities) -> mv1::AgentCapabilities {
    mv1::AgentCapabilities {
        select_model: c.select_model,
        switch_model_in_session: c.switch_model_in_session,
        select_effort: c.select_effort,
        select_mode: c.select_mode,
        login_in_aide: c.login_in_aide,
        usage: c.usage,
        fork: c.fork,
        rollback: c.rollback,
        steer: c.steer,
        resume: c.resume,
        images: c.images,
        audio: c.audio,
        relogin: c.relogin,
        restart: c.restart,
        side_chat: c.side_chat,
        ..Default::default()
    }
}

/// `defaultCapabilitiesFor`: what an agent of that name can do as far as
/// nothing live says it; there: this machine has its provider.
pub(crate) fn default_capabilities_for(name: &str, there: bool) -> Capabilities {
    // Every kind chooses its model and resumes a conversation.
    let base = Capabilities { select_model: true, resume: true, ..Default::default() };
    match name {
        "claude" => Capabilities {
            switch_model_in_session: true,
            select_effort: true,
            select_mode: true, // the presets Aide's gate enforces (工单 #180 C)
            login_in_aide: true,
            relogin: true, // `claude auth logout` (工单 #238)
            usage: true,
            rollback: true,
            steer: true,
            images: true,
            restart: true,
            side_chat: true,
            ..base
        },
        "codex" | "fake" => Capabilities {
            switch_model_in_session: true,
            select_effort: true,
            rollback: true,
            steer: true,
            images: true,
            restart: true,
            side_chat: true,
            ..base
        },
        // No model switch within a session (工单 #297).
        "pi" | "omp" | "zcode" => Capabilities { rollback: true, restart: true, ..base },
        // No side chat: an agent that writes without asking its host can't be
        // held to changing nothing, and which do is not known here.
        // Generic ACP (and built-in ACP providers before a live
        // initialize): efforts and modes as the agent shows them; rollback
        // as can_rollback_conversation says (Aide's worktree rollback).
        _ => Capabilities { switch_model_in_session: true, rollback: there, restart: there, ..base },
    }
}

#[cfg(test)]
#[path = "acpregistry_tests.rs"]
mod tests;
