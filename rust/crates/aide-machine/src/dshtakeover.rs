//! `dshtakeover.go`: taking over a DSH session (docs/dsh-takeover.md): the
//! owner turns it on for one of DSH's own sessions, then sends it messages
//! and stops its turn through the Aide bridge plugin in DSH Desktop
//! (dshbridge::Bridge), which hands them to the DSH Host that owns the
//! session. Nothing here writes DSH's files or takes a session's lock.
//! Every call to the bridge has a deadline, and every refusal says what to
//! do: nothing is left silently pending.

use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::session::v1::Attachment;
use aide_provider::acp::{dshnative, dshtranscript::REQUEST_PREFIX};
use connectrpc::ErrorCode;
use serde::{Deserialize, Serialize};

use crate::audit::AuditRecord;
use crate::dshbridge::{Bridge, BridgeErr, Image, Model, Selections, dial_bridge};
use crate::dshinstall::dsh_bridge_dial;
use crate::dshsessions::{with_real, within};
use crate::message::Message;
use crate::sessions::{Principal, PrincipalKind};
use crate::{Error, Machine, Result, cerr};

/// `maxDSHMessage`.
pub(crate) const MAX_DSH_MESSAGE: usize = 100 << 10;

/// `dshFilesKept`: how long the files sent into a DSH session stay once
/// DSH has the session no more.
pub(crate) const DSH_FILES_KEPT: Duration = Duration::from_secs(7 * 24 * 3600);

/// `dshPromptWait`: bounds DSH taking a message (the bridge gives up at 20 s).
const DSH_PROMPT_WAIT: Duration = Duration::from_secs(25);

pub(crate) fn dsh_prompt_wait() -> Duration {
    #[cfg(test)]
    if let Some(d) = crate::dshinstall::PROMPT_WAIT.get() {
        return d;
    }
    DSH_PROMPT_WAIT
}

fn dsh_takeover_key(id: &str) -> String {
    format!("dsh-takeover/{id}")
}

/// `dshTakeover`: what is kept of a takeover.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct DshTakeover {
    on: bool,
    /// Go's time.Time.
    at: String,
}

pub(crate) fn dsh_sent_key(req_id: &str) -> String {
    format!("dsh-sent/{req_id}")
}

/// `dshSent`: who sent a message Aide sent into a DSH session, when not
/// the owner.
#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
pub(crate) struct DshSent {
    pub(crate) from: String,
    pub(crate) name: String,
    /// A message from the post office: the agent's address and the
    /// message's id, which the session's answer goes to (dshmail.rs).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) address: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) message_id: String,
}

/// `dshRequestID`.
fn valid_request_id(id: &str) -> bool {
    id.strip_prefix(REQUEST_PREFIX)
        .is_some_and(|r| (1..=64).contains(&r.len()) && r.bytes().all(|c| c.is_ascii_digit() || c.is_ascii_lowercase()))
}

/// `ulid.Make()`, lower case.
pub(crate) fn new_ulid() -> String {
    crate::sessions::new_ulid().to_lowercase()
}

/// `dshBridgeErr`: err as the caller is told it.
pub(crate) fn dsh_bridge_err(err: BridgeErr) -> Error {
    match err {
        BridgeErr::NoImages => {
            crate::sessions::reason(ErrorCode::FailedPrecondition, "dsh_attachments_unsupported", err.to_string(), &[])
        }
        // Without the system's own words after it: the apps say nothing that has them.
        BridgeErr::NotRunning(_) => cerr(ErrorCode::FailedPrecondition, crate::dshbridge::ERR_NOT_RUNNING),
        BridgeErr::Offline(_) | BridgeErr::NotInstalled | BridgeErr::TooOld | BridgeErr::NoNative => {
            cerr(ErrorCode::FailedPrecondition, err.to_string())
        }
        BridgeErr::Incompatible(r) => cerr(ErrorCode::FailedPrecondition, r),
        BridgeErr::Refused { code, message } => match code.as_str() {
            "timeout" => cerr(
                ErrorCode::DeadlineExceeded,
                format!("DSH did not take the message in time; send it again (it is not sent twice): {message}"),
            ),
            "not-found" => cerr(ErrorCode::NotFound, format!("DSH Desktop has no such session: {message}")),
            "bad-request" => cerr(ErrorCode::InvalidArgument, message),
            "busy" => cerr(
                ErrorCode::FailedPrecondition,
                format!("DSH is not taking messages for this session now: {message}"),
            ),
            "held" => cerr(
                ErrorCode::FailedPrecondition,
                format!("another DSH program has this session open; close it there, then send again ({message})"),
            ),
            _ => cerr(ErrorCode::FailedPrecondition, format!("DSH refused: {message}")),
        },
        BridgeErr::Other(e) => crate::plain(e),
    }
}

fn not_here(id: &str) -> Error {
    cerr(ErrorCode::NotFound, format!("DSH has no session {} here", aide_base::goquote::quote(id)))
}

impl Machine {
    /// `dshTakenOver`: the owner took the session over.
    pub(crate) fn dsh_taken_over(&self, id: &str) -> bool {
        match self.st.get(&dsh_takeover_key(id)) {
            Ok(Some(b)) => serde_json::from_slice::<DshTakeover>(&b).is_ok_and(|t| t.on),
            _ => false,
        }
    }

    /// `dshAgentMay`: p may read DSH session id here, and the owner took it over.
    pub(crate) fn dsh_agent_may(&self, p: &Principal, id: &str) -> Result<()> {
        let visible = self.dsh_visible(p)?;
        let home = self.dsh_home().map_err(crate::plain)?;
        match self.dsh_own_session(&home, id) {
            Err(e) if e.code == ErrorCode::NotFound => return Err(not_here(id)),
            Err(e) => return Err(e),
            Ok(s) if !visible.as_ref().is_some_and(|v| v(&s.cwd)) => return Err(not_here(id)),
            Ok(_) => {}
        }
        if !self.dsh_taken_over(id) {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                "the owner has not taken over this DSH session: it is read only until they turn on 接管 for it in the Aide app",
            ));
        }
        Ok(())
    }

    /// `dshSender`: names the agent that sent the message under rpc_id (""
    /// for the owner).
    pub(crate) fn dsh_sender(&self, rpc_id: &str) -> (String, String) {
        match self.st.get(&dsh_sent_key(rpc_id)) {
            Ok(Some(b)) => match serde_json::from_slice::<DshSent>(&b) {
                Ok(s) if s.from != "owner" => (s.from, s.name),
                _ => Default::default(),
            },
            _ => Default::default(),
        }
    }

    /// `DSHSessionOptions`: the models and permission presets DSH offers a
    /// taken-over session, through the bridge.
    pub(crate) async fn dsh_session_options(&self, id: &str) -> Result<mv1::DSHSessionOptionsResponse> {
        let (_, mut b) = self.dsh_takeover_bridge(id).await?;
        let o = b.options(dsh_prompt_wait(), id).await.map_err(dsh_bridge_err)?;
        let mut res =
            mv1::DSHSessionOptionsResponse { current_permission: o.current.permission.clone(), ..Default::default() };
        // Each model once, by a name that reads (工单 #226): never its route.
        let named: Vec<_> = o
            .models
            .iter()
            .map(|m| aide_provider::acp::NamedModel {
                provider: m.provider.clone(),
                id: m.model.clone(),
                name: m.model_name.clone(),
            })
            .collect();
        for (m, name) in o.models.iter().zip(aide_provider::acp::model_names(&named)) {
            res.models.push(mv1::DSHModelOption {
                provider: m.provider.clone(),
                provider_name: m.provider_name.clone(),
                model: m.model.clone(),
                model_name: name,
                efforts: m.efforts.clone(),
                ..Default::default()
            });
        }
        for p in &o.permissions {
            res.permissions.push(mv1::DSHPermissionOption {
                id: p.id.clone(),
                name: p.name.clone(),
                description: p.description.clone(),
                ..Default::default()
            });
        }
        if let Some(m) = &o.current.model {
            res.current_model = buffa::MessageField::some(mv1::DSHModel {
                provider: m.provider.clone(),
                model: m.model.clone(),
                effort: m.effort.clone(),
                ..Default::default()
            });
        }
        Ok(res)
    }

    /// `dshOwnSession`: a DSH session of the owner's that Aide did not
    /// start (those Aide started take messages as its own sessions do).
    pub(crate) fn dsh_own_session(&self, home: &str, id: &str) -> Result<mv1::DSHSession> {
        match dshnative::read(home, id) {
            Ok((s, _)) => {
                let refs = self.st.provider_refs()?;
                if refs.contains(&s.session_id) || within(&with_real(&self.sessions.ws().root), &s.cwd) {
                    return Err(cerr(
                        ErrorCode::FailedPrecondition,
                        format!(
                            "Aide started DSH session {}: send it messages as any Aide session",
                            aide_base::goquote::quote(id)
                        ),
                    ));
                }
                Ok(s)
            }
            Err(e) if dshnative::is_not_found(&e) => Err(not_here(id)),
            Err(e) => Err(crate::plain(e)),
        }
    }

    /// `SetDSHTakeover`: turns takeover of a DSH session on or off: Aide's
    /// own setting; DSH is not told.
    pub(crate) fn set_dsh_takeover(&self, req: &mv1::SetDSHTakeoverRequest) -> Result<mv1::SetDSHTakeoverResponse> {
        let home = self.dsh_home().map_err(crate::plain)?;
        let mut s = self.dsh_own_session(&home, &req.session_id)?;
        let b = serde_json::to_vec(&DshTakeover { on: req.on, at: crate::go_time_json(SystemTime::now()) })
            .unwrap_or_default();
        self.st.set(&dsh_takeover_key(&req.session_id), &b)?;
        self.audit_log(AuditRecord {
            kind: "dsh.takeover".into(),
            subject: "owner".into(),
            session: req.session_id.clone(),
            decision: "allow".into(),
            detail: format!("on={}", req.on),
            ..Default::default()
        });
        s.takeover = req.on;
        Ok(mv1::SetDSHTakeoverResponse { session: buffa::MessageField::some(s), ..Default::default() })
    }

    /// `sendDSHMessage`: SendDSHMessage from p: an agent's message is
    /// recorded as its own before it goes (a retry under the same id keeps it).
    pub(crate) async fn send_dsh_message(
        &self,
        req: &mv1::SendDSHMessageRequest,
        p: &Principal,
    ) -> Result<mv1::SendDSHMessageResponse> {
        let text = &req.text;
        crate::message::check_attachments(text, &req.attachments)?;
        if text.len() > MAX_DSH_MESSAGE {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("the message is {} bytes; at most {MAX_DSH_MESSAGE}", text.len()),
            ));
        }
        let req_id = if req.request_id.is_empty() {
            format!("{REQUEST_PREFIX}{}", new_ulid())
        } else if !valid_request_id(&req.request_id) {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!(
                    "request_id must be {} and up to 64 lowercase letters or digits",
                    aide_base::goquote::quote(REQUEST_PREFIX)
                ),
            ));
        } else {
            req.request_id.clone()
        };
        let mut sel = Selections::default();
        if let Some(m) = req.model.as_option()
            && (!m.provider.is_empty() || !m.model.is_empty())
        {
            if m.provider.is_empty() || m.model.is_empty() {
                return Err(cerr(
                    ErrorCode::InvalidArgument,
                    "a model needs its provider and its name (DSHSessionOptions lists them)",
                ));
            }
            sel.model = Some(Model { provider: m.provider.clone(), model: m.model.clone(), effort: m.effort.clone() });
        }
        if !req.permission.is_empty() && p.kind != PrincipalKind::Owner {
            return Err(cerr(ErrorCode::PermissionDenied, "only the owner may change a DSH session's permission mode"));
        }
        sel.permission = req.permission.clone();
        let (home, mut b) = self.dsh_takeover_bridge(&req.session_id).await?;
        // Said before anything goes: never the words without their files.
        if !req.attachments.is_empty() && !b.hello.has("images") {
            return Err(dsh_bridge_err(BridgeErr::NoImages));
        }
        match self.st.get(&dsh_sent_key(&req_id))? {
            Some(old) => {
                if let Ok(prev) = serde_json::from_slice::<DshSent>(&old)
                    && !prev.from.is_empty()
                    && prev.from != p.id()
                {
                    return Err(cerr(
                        ErrorCode::InvalidArgument,
                        format!("request_id {} names another sender's message", aide_base::goquote::quote(&req_id)),
                    ));
                }
            }
            None => {
                let rec = DshSent { from: p.id(), name: p.name(), ..Default::default() };
                self.st.set(&dsh_sent_key(&req_id), &serde_json::to_vec(&rec).unwrap_or_default())?;
            }
        }
        // The session's Agent runs in DSH Desktop, or no DSH process has it:
        // DSH Desktop takes the message. Held by another, it would refuse,
        // or hang: say so now.
        let (live, _) = b.state(dsh_bridge_dial(), &req.session_id).await.map_err(dsh_bridge_err)?;
        if !live && matches!(dshnative::held(&home, &req.session_id), Ok((true, _))) {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                "another DSH program (not DSH Desktop) has this session open; close it there, then send again",
            ));
        }
        let (msg, drop) = self.dsh_message(&home, &req.session_id, &req_id, text, &req.attachments)?;
        let images: Vec<Image> = msg
            .files
            .iter()
            .filter(|f| f.image)
            .map(|f| Image { path: f.path.clone(), media_type: f.media_type.clone() })
            .collect();
        let mut detail = format!(
            "request={req_id} message_sha={}{}",
            crate::message::sha256_hex(text.as_bytes()),
            crate::message::files_detail(&msg.files)
        );
        if let Some(m) = &sel.model {
            detail += &format!(" model={}/{}/{}", m.provider, m.model, m.effort);
        }
        if !sel.permission.is_empty() {
            detail += &format!(" permission={}", sel.permission);
        }
        let sent = if p.kind == PrincipalKind::Owner {
            b.prompt(dsh_prompt_wait(), &req.session_id, &req_id, &msg.text, &sel, &images).await
        } else {
            let from = crate::dshbridge::From { address: p.id(), name: p.name() };
            b.prompt_with_from(dsh_prompt_wait(), &req.session_id, &req_id, &msg.text, &sel, &from, "", &images).await
        };
        if let Err(e) = sent {
            // Refused, it is nowhere; out of time or cut off, DSH may still have it, and its files with it.
            if matches!(&e, BridgeErr::Refused { code, .. } if code != "timeout") {
                drop();
            }
            self.audit_log(AuditRecord {
                kind: "dsh.send".into(),
                subject: p.id(),
                session: req.session_id.clone(),
                decision: "error".into(),
                detail: format!("{detail} error={e}"),
                ..Default::default()
            });
            return Err(dsh_bridge_err(e));
        }
        self.audit_log(AuditRecord {
            kind: "dsh.send".into(),
            subject: p.id(),
            session: req.session_id.clone(),
            decision: "allow".into(),
            detail,
            ..Default::default()
        });
        Ok(mv1::SendDSHMessageResponse { request_id: req_id, ..Default::default() })
    }

    /// `dshMessage`: a message with its files saved on this machine and
    /// listed after its words, as a message to one of Aide's own sessions.
    /// They stay as long as DSH has the session, under a folder named by the
    /// request, so a retry of it is the same message; drop removes them for
    /// one DSH refused (but not those of an earlier try).
    fn dsh_message(
        &self,
        home: &str,
        session: &str,
        req_id: &str,
        text: &str,
        atts: &[Attachment],
    ) -> Result<(Message, Box<dyn Fn() + Send>)> {
        if atts.is_empty() {
            return Ok((Message { text: text.into(), ..Default::default() }, Box::new(|| {})));
        }
        let root = self.cfg.data_dir.join("dsh-attachments");
        prune_dsh_files(&root, home);
        let dir = root.join(path_escape(session)).join(req_id);
        let fresh = !dir.is_dir();
        let d = dir.clone();
        let drop: Box<dyn Fn() + Send> = if fresh { Box::new(move || drop_dir(&d)) } else { Box::new(|| {}) };
        let m = match crate::message::message_in(&dir, text, atts) {
            Ok(m) if m.text.len() > MAX_DSH_MESSAGE => Err(cerr(
                ErrorCode::InvalidArgument,
                format!("the message with the list of its files is {} bytes; at most {MAX_DSH_MESSAGE}", m.text.len()),
            )),
            Ok(m) => Ok(m),
            Err(e) => Err(crate::plain(e)),
        };
        match m {
            Ok(m) => {
                if let Some(parent) = dir.parent() {
                    let now = std::fs::FileTimes::new().set_accessed(SystemTime::now()).set_modified(SystemTime::now());
                    let _ = std::fs::File::open(parent).and_then(|f| f.set_times(now));
                }
                Ok((m, drop))
            }
            Err(e) => {
                drop();
                Err(e)
            }
        }
    }

    /// `InterruptDSHSession`: stops the current turn of a taken-over DSH
    /// session that runs in DSH Desktop.
    pub(crate) async fn interrupt_dsh_session(
        &self,
        req: &mv1::InterruptDSHSessionRequest,
    ) -> Result<mv1::InterruptDSHSessionResponse> {
        let (_, mut b) = self.dsh_takeover_bridge(&req.session_id).await?;
        // A turn that already ended is not stopped again (工单 #171).
        let mut ok = false;
        match b.state(dsh_bridge_dial(), &req.session_id).await {
            Ok((live, status)) if live && status != "idle" => {
                ok = b.cancel(dsh_bridge_dial(), &req.session_id).await.map_err(dsh_bridge_err)?;
            }
            Ok(_) => {}
            Err(e) => return Err(dsh_bridge_err(e)),
        }
        self.audit_log(AuditRecord {
            kind: "dsh.interrupt".into(),
            subject: "owner".into(),
            session: req.session_id.clone(),
            decision: "allow".into(),
            detail: if ok { "interrupted" } else { "not running" }.into(),
            ..Default::default()
        });
        Ok(mv1::InterruptDSHSessionResponse { interrupted: ok, ..Default::default() })
    }

    /// `dshTakeoverBridge`: checks the session is the owner's, taken over,
    /// and returns the DSH home and a connection to its bridge.
    async fn dsh_takeover_bridge(&self, id: &str) -> Result<(String, Bridge)> {
        let home = self.dsh_home().map_err(crate::plain)?;
        self.dsh_own_session(&home, id)?;
        if !self.dsh_taken_over(id) {
            return Err(cerr(ErrorCode::FailedPrecondition, "turn on takeover for this DSH session first"));
        }
        match dial_bridge(&home, dsh_bridge_dial()).await {
            Ok(b) => Ok((home, b)),
            Err(e) => {
                self.info("DSH's Aide plugin can't be reached", &[("session", id.to_string()), ("err", e.to_string())]);
                Err(dsh_bridge_err(e))
            }
        }
    }
}

fn drop_dir(d: &std::path::Path) {
    let _ = std::fs::remove_dir_all(d);
}

/// `pruneDSHFiles`: removes the files of the sessions DSH has no more, a
/// while after the last was sent.
pub(crate) fn prune_dsh_files(root: &std::path::Path, home: &str) {
    let Ok(rd) = std::fs::read_dir(root) else { return };
    for e in rd.flatten() {
        let Some(id) = crate::shown::path_unescape(&e.file_name().to_string_lossy()) else { continue };
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|d| d >= DSH_FILES_KEPT));
        if !old {
            continue;
        }
        if let Err(err) = dshnative::held(home, &id)
            && dshnative::is_not_found(&err)
        {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// `url.PathEscape`: a path segment, '/' escaped too.
fn path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || b"-_.~$&+:=@".contains(&c) {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}
