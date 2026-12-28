//! `wakes.go`: doorbells (docs/agent-names.md §7). A trusted device sets
//! up, for the owner's agents, the webhook rung when messages wait for an
//! agent or a name under it. The relay's MCP gateway keeps them, keys in
//! its vault.
//!
//! Go's handlers are the local service's; here they are the owner's, for
//! the local service (O1.7) to answer with.

use std::sync::Arc;

use aide_proto::aide::local::v1 as local;
use aide_proto::aide::relay::v1 as relay;
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::owner::Owner;
use crate::relay::Control;
use crate::{Error, Result};

/// `localWake`.
fn local_wake(w: Option<&relay::Wake>) -> Option<local::Wake> {
    let w = w?;
    Some(local::Wake {
        client_id: w.client_id.clone(),
        name: w.name.clone(),
        url: w.url.clone(),
        state: w.state.clone(),
        reason: w.reason.clone(),
        last_ring_at: w.last_ring_at.clone(),
        last_status: w.last_status,
        waiting: w.waiting,
        step: w.step.clone(),
        failures: w.failures,
        recent: w
            .recent
            .iter()
            .map(|r| local::WakeRing {
                at: r.at.clone(),
                check: r.check,
                r#as: r.r#as.clone(),
                status: r.status,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    })
}

/// `localCheck`.
fn local_check(c: Option<&relay::WakeCheck>) -> Option<local::WakeCheck> {
    let c = c?;
    Some(local::WakeCheck {
        ok: c.ok,
        status: c.status,
        reason: c.reason.clone(),
        step: c.step.clone(),
        target: c.target.clone(),
        ..Default::default()
    })
}

/// `localProblems`.
fn local_problems(ps: &[relay::WakeProblem]) -> Vec<local::WakeProblem> {
    ps.iter()
        .map(|p| local::WakeProblem {
            field: p.field.clone(),
            code: p.code.clone(),
            message: p.message.clone(),
            ..Default::default()
        })
        .collect()
}

impl Owner {
    /// `wakeControl` is the relay, for a trusted device.
    async fn wake_control(self: &Arc<Self>) -> Result<Control> {
        self.require_init()?;
        if self.machine_only() {
            return Err(Error::new(
                ErrorCode::PermissionDenied,
                "this computer is only a machine: set doorbells up on one of your devices",
            ));
        }
        Ok(self.control().await?.0)
    }

    /// `ListWakes`.
    pub async fn list_wakes(self: &Arc<Self>, req: &local::ListWakesRequest) -> Result<local::ListWakesResponse> {
        let c = self.wake_control().await?;
        let res = c
            .list_wakes(relay::ListWakesRequest { client_id: req.client_id.clone(), ..Default::default() })
            .await?
            .into_owned();
        Ok(local::ListWakesResponse {
            wakes: res.wakes.iter().filter_map(|w| local_wake(Some(w))).collect(),
            ..Default::default()
        })
    }

    /// `SetWake`.
    pub async fn set_wake(self: &Arc<Self>, req: &local::SetWakeRequest) -> Result<local::SetWakeResponse> {
        let c = self.wake_control().await?;
        let res = c
            .set_wake(relay::SetWakeRequest {
                client_id: req.client_id.clone(),
                name: req.name.clone(),
                code: req.code.clone(),
                url: req.url.clone(),
                authorization: req.authorization.clone(),
                keep: req.keep,
                request_id: req.request_id.clone(),
                signing_secret: req.signing_secret.clone(),
                ..Default::default()
            })
            .await?
            .into_owned();
        Ok(local::SetWakeResponse {
            wake: local_wake(res.wake.as_option()).map(MessageField::some).unwrap_or_default(),
            check: local_check(res.check.as_option()).map(MessageField::some).unwrap_or_default(),
            signing_secret: res.signing_secret,
            ..Default::default()
        })
    }

    /// `CheckWake`.
    pub async fn check_wake(self: &Arc<Self>, req: &local::CheckWakeRequest) -> Result<local::CheckWakeResponse> {
        let c = self.wake_control().await?;
        let res = c
            .check_wake(relay::CheckWakeRequest {
                client_id: req.client_id.clone(),
                name: req.name.clone(),
                ..Default::default()
            })
            .await?
            .into_owned();
        Ok(local::CheckWakeResponse {
            wake: local_wake(res.wake.as_option()).map(MessageField::some).unwrap_or_default(),
            check: local_check(res.check.as_option()).map(MessageField::some).unwrap_or_default(),
            ..Default::default()
        })
    }

    /// `ClearWake`.
    pub async fn clear_wake(self: &Arc<Self>, req: &local::ClearWakeRequest) -> Result<local::ClearWakeResponse> {
        let c = self.wake_control().await?;
        c.clear_wake(relay::ClearWakeRequest {
            client_id: req.client_id.clone(),
            name: req.name.clone(),
            ..Default::default()
        })
        .await?;
        Ok(local::ClearWakeResponse::default())
    }

    /// `OpenWakeLink`.
    pub async fn open_wake_link(
        self: &Arc<Self>,
        req: &local::OpenWakeLinkRequest,
    ) -> Result<local::OpenWakeLinkResponse> {
        let c = self.wake_control().await?;
        let res = c
            .open_wake_link(relay::OpenWakeLinkRequest {
                code: req.code.clone(),
                request_id: req.request_id.clone(),
                ..Default::default()
            })
            .await?
            .into_owned();
        Ok(local::OpenWakeLinkResponse {
            client_id: res.client_id,
            name: res.name,
            expires_at: res.expires_at,
            url: res.url,
            authorization_hint: res.authorization_hint,
            problems: local_problems(&res.problems),
            request_id: res.request_id,
            signing_secret_hint: res.signing_secret_hint,
            ..Default::default()
        })
    }

    /// `ListWakeRequests` lists the doorbells the owner's agents asked
    /// for, for the owner's apps to show as waiting on the owner (工单
    /// #228).
    pub async fn list_wake_requests(self: &Arc<Self>) -> Result<local::ListWakeRequestsResponse> {
        let c = self.wake_control().await?;
        let res = c.list_wake_requests(relay::ListWakeRequestsRequest::default()).await?.into_owned();
        Ok(local::ListWakeRequestsResponse {
            requests: res
                .requests
                .iter()
                .map(|r| local::WakeRequest {
                    request_id: r.request_id.clone(),
                    client_id: r.client_id.clone(),
                    name: r.name.clone(),
                    url: r.url.clone(),
                    authorization_hint: r.authorization_hint.clone(),
                    problems: local_problems(&r.problems),
                    requested_at: r.requested_at.clone(),
                    expires_at: r.expires_at.clone(),
                    signing_secret_hint: r.signing_secret_hint.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })
    }
}
