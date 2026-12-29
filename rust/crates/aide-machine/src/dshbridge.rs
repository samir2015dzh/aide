//! `bridge.go` (Go's provider/acp/dshnative): the Aide bridge plugin in DSH
//! Desktop (apps/dsh-bridge, docs/dsh-takeover.md): it hands the owner's
//! messages to the DSH Host that owns a session, in-process, so Aide never
//! writes a DSH session itself. It publishes where it listens, and a
//! token, in bridge_dir(home)/bridge.json. Here, not in the provider: the
//! machine and `aided dsh-bridge` are its only callers.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};

/// `BridgeProtocol`: the protocol version this client speaks.
pub const BRIDGE_PROTOCOL: i64 = 1;

/// `BridgeDir`: where the bridge of the DSH home meets aided.
pub fn bridge_dir(home: &str) -> String {
    aide_base::paths::join(&[home, "aide-bridge"])
}

/// `rendezvousFile`: the bridge's bridge.json: the plugin's, or while only
/// that one exists, the one of the plugin installed before the rename
/// (legacy), which runs until DSH Desktop has the new one.
pub(crate) fn rendezvous_file(home: &str) -> PathBuf {
    let f = PathBuf::from(bridge_dir(home)).join("bridge.json");
    if std::fs::metadata(&f).is_err() {
        let old = PathBuf::from(home).join(aide_base::legacy::DSH_BRIDGE_DIR).join("bridge.json");
        if std::fs::metadata(&old).is_ok() {
            return old;
        }
    }
    f
}

pub const ERR_NOT_INSTALLED: &str =
    "the Aide plugin has not run in DSH Desktop here: install it, then restart DSH Desktop";
pub const ERR_NOT_RUNNING: &str =
    "the Aide plugin in DSH Desktop does not answer: open DSH Desktop (and check the plugin is on in its Plugins page)";
pub const ERR_TOO_OLD: &str = "the Aide plugin in DSH Desktop is older than this Aide and can't set a session's model or permissions: install the new one (准备安装…), then restart DSH Desktop";
pub const ERR_NO_IMAGES: &str = "the Aide plugin in DSH Desktop is too old to take files with a message: install the new one (准备安装…), then restart DSH Desktop";
pub const ERR_NO_QUEUE: &str = "the Aide plugin in DSH Desktop is too old to show and change what waits in a session: install the new one (准备安装…), then restart DSH Desktop";
pub const ERR_NO_NATIVE: &str = "the Aide plugin in DSH Desktop can't run Aide's sessions there: install the one this Aide brings (Connect page, or `aided dsh-bridge prepare`), then restart DSH Desktop; if it is that one already, update DSH Desktop";

/// What a call to the bridge failed with: Go's sentinel errors,
/// BridgeError and IncompatibleError.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeErr {
    /// `ErrBridgeNotInstalled`: no bridge has ever run in this DSH home.
    NotInstalled,
    /// `ErrBridgeNotRunning`: one ran, and does not answer now (with the
    /// system's words for why, when there are some).
    NotRunning(String),
    /// `OfflineError`: ErrBridgeNotRunning with why (dshbridgeoffline.rs).
    Offline(crate::dshbridgeoffline::Offline),
    /// `ErrBridgeTooOld`.
    TooOld,
    /// `ErrBridgeNoImages`.
    NoImages,
    /// A bridge before 0.10.0: no steering, no queue.
    NoQueue,
    /// `ErrBridgeNoNative`.
    NoNative,
    /// `BridgeError`: a refusal the bridge (or DSH behind it) answered
    /// with: code is "timeout", "busy", "held", "used", "not-found",
    /// "unavailable", "bad-request" or "failed".
    Refused { code: String, message: String },
    /// `IncompatibleError`: the bridge answers in a way this client can't use.
    Incompatible(String),
    /// Anything else.
    Other(String),
}

impl BridgeErr {
    pub fn refused(code: &str, message: impl Into<String>) -> BridgeErr {
        BridgeErr::Refused { code: code.into(), message: message.into() }
    }

    /// `errors.Is(err, ErrBridgeNotRunning)`.
    pub fn is_not_running(&self) -> bool {
        matches!(self, BridgeErr::NotRunning(_) | BridgeErr::Offline(_))
    }

    /// The refusal's code ("" for none).
    pub fn code(&self) -> &str {
        match self {
            BridgeErr::Refused { code, .. } => code,
            _ => "",
        }
    }
}

impl std::fmt::Display for BridgeErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BridgeErr::NotInstalled => f.write_str(ERR_NOT_INSTALLED),
            BridgeErr::NotRunning(why) if why.is_empty() => f.write_str(ERR_NOT_RUNNING),
            BridgeErr::NotRunning(why) => write!(f, "{ERR_NOT_RUNNING} ({why})"),
            BridgeErr::Offline(why) => f.write_str(&crate::dshbridgeoffline::offline_text(*why)),
            BridgeErr::TooOld => f.write_str(ERR_TOO_OLD),
            BridgeErr::NoImages => f.write_str(ERR_NO_IMAGES),
            BridgeErr::NoQueue => f.write_str(ERR_NO_QUEUE),
            BridgeErr::NoNative => f.write_str(ERR_NO_NATIVE),
            BridgeErr::Refused { message, .. } => f.write_str(message),
            BridgeErr::Incompatible(r) | BridgeErr::Other(r) => f.write_str(r),
        }
    }
}

impl std::error::Error for BridgeErr {}

/// `Hello`: the bridge's answer to hello.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Hello {
    pub protocol: i64,
    pub version: String,
    pub pid: i64,
    pub services: Services,
    /// Features beyond the first version: "options", "selections", "from",
    /// "outbox", "images", "attach", "archive", "discard", "native". An
    /// older plugin has none.
    #[serde(deserialize_with = "nullable")]
    pub features: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Services {
    #[serde(rename = "sessionController")]
    pub session_controller: bool,
    pub agents: bool,
}

impl Hello {
    /// `Has`: the bridge has feature f.
    pub fn has(&self, f: &str) -> bool {
        self.features.iter().any(|x| x == f)
    }
}

fn nullable<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// `Model`: a model as DSH names it (effort "": the model's default).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Model {
    pub provider: String,
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub effort: String,
}

/// `Selections`: what a prompt sets on the session first: unset, as it is.
#[derive(Clone, Debug, Default)]
pub struct Selections {
    pub model: Option<Model>,
    pub permission: String,
}

/// `Options`: the models and permission presets DSH offers a session, and
/// its own now.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Options {
    #[serde(deserialize_with = "nullable")]
    pub models: Vec<OptionModel>,
    #[serde(deserialize_with = "nullable")]
    pub permissions: Vec<OptionPermission>,
    pub current: Current,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct OptionModel {
    pub provider: String,
    #[serde(rename = "providerName")]
    pub provider_name: String,
    pub model: String,
    #[serde(rename = "modelName")]
    pub model_name: String,
    #[serde(deserialize_with = "nullable")]
    pub efforts: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct OptionPermission {
    pub id: String,
    pub name: String,
    pub description: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Current {
    pub model: Option<Model>,
    pub permission: String,
}

/// `Image`: a picture that goes with a prompt: a file on this computer,
/// which the bridge reads and shows the session's model.
#[derive(Clone, Debug, Serialize)]
pub struct Image {
    pub path: String,
    #[serde(rename = "mediaType")]
    pub media_type: String,
}

/// `From`: the agent a prompt is from, as the session's model reads it.
#[derive(Clone, Debug, Default, Serialize)]
pub struct From {
    pub address: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
}

/// What a taken-over session has not taken yet (plugin 0.10.0 on).
#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct Queue {
    #[serde(deserialize_with = "nullable")]
    pub items: Vec<Queued>,
    pub running: bool,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct Queued {
    pub id: String,
    #[serde(rename = "requestId")]
    pub request_id: String,
    pub text: String,
    /// What it holds besides words, by DSH's name for it ("image").
    #[serde(deserialize_with = "nullable")]
    pub parts: Vec<String>,
    /// Into the turn that runs, at its next step.
    pub steering: bool,
    /// Its text is longer than the plugin says.
    pub cut: bool,
}

/// `Send`: one send a session asked for through Aide (its model called
/// aide_message_send).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Send {
    pub id: String,
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub text: String,
    pub to: String,
    #[serde(rename = "replyTo")]
    pub reply_to: String,
}

/// `Attached`: where Attach put a session in DSH Desktop's sidebar.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Attached {
    #[serde(rename = "workspaceId")]
    pub workspace_id: String,
    pub path: String,
    pub title: String,
    /// DSH made the workspace for it.
    pub created: bool,
    /// The session was new to it.
    pub added: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Rendezvous {
    protocol: i64,
    endpoint: String,
    token: String,
}

/// `Bridge`: one connection to the bridge. Not for concurrent use.
pub struct Bridge {
    r: BufReader<ReadHalf<aide_local::Conn>>,
    w: WriteHalf<aide_local::Conn>,
    token: String,
    n: u64,
    broken: bool,
    pub hello: Hello,
}

/// The time-out answer (`ctxErr`).
fn timed_out() -> BridgeErr {
    BridgeErr::refused("timeout", "the Aide plugin in DSH Desktop did not answer in time")
}

/// `DialBridge`: connects to the bridge of the DSH home and greets it,
/// within wait (a bridge that does not answer is reported as not running).
/// The bridge must have a session controller to be of use.
pub async fn dial_bridge(home: &str, wait: Duration) -> Result<Bridge, BridgeErr> {
    let b = match std::fs::read(rendezvous_file(home)) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(BridgeErr::NotInstalled),
        Err(e) => return Err(BridgeErr::Other(e.to_string())),
    };
    let rv: Rendezvous = serde_json::from_slice(&b).unwrap_or_default();
    if rv.endpoint.is_empty() || rv.token.is_empty() {
        return Err(BridgeErr::Incompatible(
            "the Aide plugin's bridge.json can't be read; reinstall the plugin".into(),
        ));
    }
    if rv.protocol != BRIDGE_PROTOCOL {
        return Err(BridgeErr::Incompatible(format!(
            "the Aide plugin in DSH Desktop speaks protocol {}, this Aide {BRIDGE_PROTOCOL}: update the plugin",
            rv.protocol
        )));
    }
    let deadline = tokio::time::Instant::now() + wait;
    let conn = match tokio::time::timeout_at(deadline, aide_local::dial(&rv.endpoint)).await {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => return Err(BridgeErr::NotRunning(e.to_string())),
        Err(_) => return Err(BridgeErr::NotRunning("i/o timeout".into())),
    };
    let (r, w) = tokio::io::split(conn);
    let mut c = Bridge {
        r: BufReader::with_capacity(64 << 10, r),
        w,
        token: rv.token,
        n: 0,
        broken: false,
        hello: Hello::default(),
    };
    let left = deadline.saturating_duration_since(tokio::time::Instant::now());
    match c.call::<Hello>(left, "hello", serde_json::Value::Null).await {
        Ok(h) => c.hello = h.unwrap_or_default(),
        Err(BridgeErr::Refused { code, message }) if code != "timeout" => {
            // silent is not a refusal (工单 #307)
            return Err(BridgeErr::Incompatible(format!("the Aide plugin refused: {message}")));
        }
        Err(e) => return Err(BridgeErr::NotRunning(e.to_string())),
    }
    if c.hello.protocol != BRIDGE_PROTOCOL {
        return Err(BridgeErr::Incompatible(format!(
            "the Aide plugin speaks protocol {}, this Aide {BRIDGE_PROTOCOL}: update the plugin",
            c.hello.protocol
        )));
    }
    if !c.hello.services.session_controller {
        return Err(BridgeErr::Incompatible(
            "the Aide plugin runs in a DSH profile without a session controller: install it in DSH Desktop's profile"
                .into(),
        ));
    }
    Ok(c)
}

impl Bridge {
    /// `State`: the DSH Host's own view of the session: live, its Agent
    /// runs there (DSH Desktop has it open), with status its word for it
    /// ("running", "idle").
    pub async fn state(&mut self, wait: Duration, session_id: &str) -> Result<(bool, String), BridgeErr> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct R {
            live: bool,
            status: String,
        }
        let r: R = self.call(wait, "state", serde_json::json!({"sessionId": session_id})).await?.unwrap_or_default();
        Ok((r.live, r.status))
    }

    /// `Prompt`: queues text, with images, as the next message in the
    /// session, named by request_id (DSH drops a second one with the same
    /// id), after setting the model and permission preset sel names; with
    /// steer, into the turn that runs, where the bridge can. Whether it
    /// went there.
    #[allow(clippy::too_many_arguments)]
    pub async fn prompt(
        &mut self,
        wait: Duration,
        session_id: &str,
        request_id: &str,
        text: &str,
        sel: &Selections,
        images: &[Image],
        steer: bool,
    ) -> Result<bool, BridgeErr> {
        self.put(wait, session_id, request_id, text, sel, &From::default(), "", images, steer).await
    }

    /// `PromptFrom`: Prompt of a message from an agent: the session's
    /// model reads who wrote it, its id, and how to answer, before the
    /// text. A bridge without "from" gets the text alone.
    pub async fn prompt_from(
        &mut self,
        wait: Duration,
        session_id: &str,
        request_id: &str,
        text: &str,
        from: &From,
        message_id: &str,
    ) -> Result<(), BridgeErr> {
        self.prompt_with_from(wait, session_id, request_id, text, &Selections::default(), from, message_id, &[]).await
    }

    /// `PromptWithFrom`: a prompt with optional selections and agent
    /// attribution.
    #[allow(clippy::too_many_arguments)]
    pub async fn prompt_with_from(
        &mut self,
        wait: Duration,
        session_id: &str,
        request_id: &str,
        text: &str,
        sel: &Selections,
        from: &From,
        message_id: &str,
        images: &[Image],
    ) -> Result<(), BridgeErr> {
        self.put(wait, session_id, request_id, text, sel, from, message_id, images, false).await.map(|_| ())
    }

    #[allow(clippy::too_many_arguments)]
    async fn put(
        &mut self,
        wait: Duration,
        session_id: &str,
        request_id: &str,
        text: &str,
        sel: &Selections,
        from: &From,
        message_id: &str,
        images: &[Image],
        steer: bool,
    ) -> Result<bool, BridgeErr> {
        let mut p = serde_json::json!({"sessionId": session_id, "requestId": request_id, "text": text});
        if sel.model.is_some() || !sel.permission.is_empty() {
            if !self.hello.has("selections") {
                return Err(BridgeErr::TooOld);
            }
            if let Some(m) = &sel.model {
                p["model"] = serde_json::to_value(m).unwrap_or_default();
            }
            if !sel.permission.is_empty() {
                p["permission"] = sel.permission.clone().into();
            }
        }
        if !images.is_empty() {
            if !self.hello.has("images") {
                return Err(BridgeErr::NoImages);
            }
            p["images"] = serde_json::to_value(images).unwrap_or_default();
        }
        if !from.address.is_empty() && self.hello.has("from") {
            p["from"] = serde_json::to_value(from).unwrap_or_default();
            if !message_id.is_empty() {
                p["messageId"] = message_id.into();
            }
        }
        if steer && self.hello.has("queue") {
            p["mode"] = "steer".into();
        }
        let r = self.call::<serde_json::Value>(wait, "prompt", p).await?;
        Ok(r.is_some_and(|r| r["mode"] == "steer"))
    }

    /// What the session has not taken yet. NoQueue from a bridge without
    /// "queue".
    pub async fn queue(&mut self, wait: Duration, session_id: &str) -> Result<Queue, BridgeErr> {
        self.queue_call(wait, "queue", serde_json::json!({"sessionId": session_id})).await
    }

    /// Changes one of them ("edit" to text, "send" it now, "remove" it):
    /// the queue as it is then.
    pub async fn change_queue(
        &mut self,
        wait: Duration,
        session_id: &str,
        item_id: &str,
        action: &str,
        text: &str,
    ) -> Result<Queue, BridgeErr> {
        let mut p = serde_json::json!({"sessionId": session_id, "itemId": item_id, "action": action});
        if action == "edit" {
            p["text"] = text.into();
        }
        self.queue_call(wait, "queueChange", p).await
    }

    async fn queue_call(&mut self, wait: Duration, method: &str, p: serde_json::Value) -> Result<Queue, BridgeErr> {
        if !self.hello.has("queue") {
            return Err(BridgeErr::NoQueue);
        }
        Ok(self.call(wait, method, p).await?.unwrap_or_default())
    }

    /// `Outbox`: waits up to wait_for for the sessions' sends (none when it
    /// runs out); each is handed out once. TooOld from a bridge without
    /// "outbox". wait is beyond wait_for.
    pub async fn outbox(&mut self, wait: Duration, wait_for: Duration) -> Result<Vec<Send>, BridgeErr> {
        if !self.hello.has("outbox") {
            return Err(BridgeErr::TooOld);
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct R {
            #[serde(deserialize_with = "nullable")]
            sends: Vec<Send>,
        }
        let r: R = self
            .call(wait, "outbox", serde_json::json!({"waitMs": wait_for.as_millis() as u64}))
            .await?
            .unwrap_or_default();
        Ok(r.sends)
    }

    /// `OutboxDone`: answers send id: sent as message_id to to, or refused
    /// (code, why). False when the session no longer waits for it.
    pub async fn outbox_done(
        &mut self,
        wait: Duration,
        id: &str,
        message_id: &str,
        to: &str,
        refused: Option<&BridgeErr>,
    ) -> Result<bool, BridgeErr> {
        let mut p = serde_json::json!({"id": id, "ok": refused.is_none()});
        match refused {
            None => {
                p["messageId"] = message_id.into();
                p["to"] = to.into();
            }
            Some(e) => p["error"] = serde_json::json!({"code": e.code(), "message": e.to_string()}),
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct R {
            found: bool,
        }
        let r: R = self.call(wait, "outboxDone", p).await?.unwrap_or_default();
        Ok(r.found)
    }

    /// `Options`: the models and permission presets the session may be set
    /// to; TooOld from a bridge without "options".
    pub async fn options(&mut self, wait: Duration, session_id: &str) -> Result<Options, BridgeErr> {
        if !self.hello.has("options") {
            return Err(BridgeErr::TooOld);
        }
        Ok(self.call(wait, "options", serde_json::json!({"sessionId": session_id})).await?.unwrap_or_default())
    }

    /// `Attach`: puts a session a DSH process of Aide's own wrote in DSH
    /// Desktop's sidebar, in the workspace of the folder it works in, made
    /// with title when there is none (工单 #279).
    pub async fn attach(&mut self, wait: Duration, session_id: &str, title: &str) -> Result<Attached, BridgeErr> {
        if !self.hello.has("attach") {
            return Err(BridgeErr::TooOld);
        }
        Ok(self
            .call(wait, "attach", serde_json::json!({"sessionId": session_id, "title": title}))
            .await?
            .unwrap_or_default())
    }

    /// `ACP`: hands the connection over to ACP (docs/dsh-takeover.md §2.4):
    /// from here the DSH Host at its other end is the agent, for one session
    /// of Aide's, and nothing else is asked over it. NoNative from a bridge
    /// without "native".
    pub async fn acp(
        mut self,
        wait: Duration,
    ) -> Result<(BufReader<ReadHalf<aide_local::Conn>>, WriteHalf<aide_local::Conn>), BridgeErr> {
        if !self.hello.has("native") {
            return Err(BridgeErr::NoNative);
        }
        self.call::<serde_json::Value>(wait, "acp", serde_json::Value::Null).await?;
        Ok((self.r, self.w))
    }

    /// `Archive`: archives a session in DSH Desktop's sidebar, or brings it
    /// back, through DSH's own workspace registry. TooOld from a bridge
    /// without "archive".
    pub async fn archive(&mut self, wait: Duration, session_id: &str, archived: bool) -> Result<(), BridgeErr> {
        if !self.hello.has("archive") {
            return Err(BridgeErr::TooOld);
        }
        self.call::<serde_json::Value>(
            wait,
            "archive",
            serde_json::json!({"sessionId": session_id, "archived": archived}),
        )
        .await
        .map(|_| ())
    }

    /// `Discard`: deletes a session that never got a message (工单 #317),
    /// and its place in DSH Desktop's sidebar. TooOld from a bridge without
    /// "discard".
    pub async fn discard(&mut self, wait: Duration, session_id: &str) -> Result<(), BridgeErr> {
        if !self.hello.has("discard") {
            return Err(BridgeErr::TooOld);
        }
        self.call::<serde_json::Value>(wait, "discard", serde_json::json!({"sessionId": session_id})).await.map(|_| ())
    }

    /// `Cancel`: stops the session's current turn; false when no Agent runs
    /// it in the Host.
    pub async fn cancel(&mut self, wait: Duration, session_id: &str) -> Result<bool, BridgeErr> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct R {
            cancelled: bool,
        }
        let r: R = self.call(wait, "cancel", serde_json::json!({"sessionId": session_id})).await?.unwrap_or_default();
        Ok(r.cancelled)
    }

    /// `call`: one request and its answer, within wait. A connection that
    /// failed, or ran out of time, is not used again.
    async fn call<T: for<'de> Deserialize<'de>>(
        &mut self,
        wait: Duration,
        method: &str,
        params: serde_json::Value,
    ) -> Result<Option<T>, BridgeErr> {
        if self.broken {
            return Err(BridgeErr::Other("the Aide plugin connection closed after an earlier error".into()));
        }
        self.n += 1;
        let n = self.n;
        let mut req =
            serde_json::to_vec(&serde_json::json!({"id": n, "token": self.token, "method": method, "params": params}))
                .map_err(|e| BridgeErr::Other(e.to_string()))?;
        req.push(b'\n');
        let io = async {
            self.w.write_all(&req).await?;
            loop {
                let mut line = Vec::new();
                if self.r.read_until(b'\n', &mut line).await? == 0 {
                    return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
                }
                #[derive(Deserialize)]
                struct E {
                    #[serde(default)]
                    code: String,
                    #[serde(default)]
                    message: String,
                }
                #[derive(Deserialize)]
                struct Res {
                    #[serde(default)]
                    id: u64,
                    #[serde(default)]
                    result: Option<Box<serde_json::value::RawValue>>,
                    #[serde(default)]
                    error: Option<E>,
                }
                let res: Res = match serde_json::from_slice(&line) {
                    Ok(r) => r,
                    Err(e) => {
                        return Ok(Err(BridgeErr::Other(format!(
                            "the Aide plugin answered something unreadable: {e}"
                        ))));
                    }
                };
                if res.id != n {
                    continue; // an answer to a call given up on earlier
                }
                if let Some(e) = res.error {
                    return Ok(Err(BridgeErr::Refused { code: e.code, message: e.message }));
                }
                return Ok(Ok(res.result));
            }
        };
        match tokio::time::timeout(wait, io).await {
            Err(_) => {
                self.broken = true;
                Err(timed_out())
            }
            Ok(Err(e)) => {
                self.broken = true;
                Err(BridgeErr::Other(e.to_string()))
            }
            Ok(Ok(Err(e))) => Err(e),
            Ok(Ok(Ok(raw))) => match raw {
                None => Ok(None),
                Some(raw) => serde_json::from_str(raw.get()).map(Some).map_err(|e| BridgeErr::Other(e.to_string())),
            },
        }
    }
}

/// `SessionID`: the id a DSH session Aide makes in the Host goes by, for
/// the UUID uuid: as DSH's own go.
pub fn session_id(uuid: &str) -> String {
    format!("session-{uuid}")
}
