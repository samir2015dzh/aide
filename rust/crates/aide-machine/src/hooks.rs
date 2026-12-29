//! `hooks.go`: inbound webhooks (工单 #281 A). A hook puts external events
//! into one of the rooms this machine hosts, and wakes its members, as the
//! owner's word does but read as external data. The machine keeps which
//! room each hook is for; the relay serves its endpoint, <relay>/hooks/<hook
//! id>, with what checks a request (a token's hash, a GitHub secret), and
//! seals what it lets in to this machine's inbox (take_hook_event). The
//! token or secret is shown to the owner once, when made or renewed, and
//! kept nowhere here.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use aide_peer::RelayConn;
use aide_proto::aide::inbox::v1::HookEvent;
use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::relay::v1::{
    HookDelivery, HookServiceClient, ListHookDeliveriesRequest, RegisterHookRequest, RemoveHookRequest, SealedMessage,
    TestHookRequest,
};
use base64::Engine as _;
use buffa::MessageField;
use connectrpc::ErrorCode;
use connectrpc::client::ClientConfig;
use rand_core::RngCore as _;
use serde::{Deserialize, Serialize};
use sha2::Digest as _;

use crate::audit::AuditRecord;
use crate::sessionmeta::GoTime;
use crate::sessions::reason;
use crate::{Error, Machine, Result, go_text};

/// `hookRecord`: one hook, as the machine keeps it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct HookRecord {
    #[serde(default)]
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) room_id: String,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) created_at: GoTime,
    #[serde(default)]
    pub(crate) secret_at: GoTime,
    #[serde(default)]
    pub(crate) hint: String,
}

impl HookRecord {
    fn view(&self) -> mv1::Hook {
        let ts = |t: &GoTime| MessageField::some(t.0.unwrap_or(SystemTime::UNIX_EPOCH).into());
        mv1::Hook {
            hook_id: self.id.clone(),
            room_id: self.room_id.clone(),
            name: self.name.clone(),
            kind: self.kind.clone(),
            url: self.url.clone(),
            created_at: ts(&self.created_at),
            secret_at: ts(&self.secret_at),
            secret_hint: self.hint.clone(),
            ..Default::default()
        }
    }

    fn created(&self) -> SystemTime {
        self.created_at.0.unwrap_or(SystemTime::UNIX_EPOCH)
    }
}

/// `hookBook`.
#[derive(Default)]
pub(crate) struct HookBook {
    path: PathBuf,
    pub(crate) hooks: HashMap<String, HookRecord>,
    /// Hooks being made, counted as made until they are or are not (工单
    /// #297 #26).
    making: usize,
    /// Tests the owner asked for, by receipt, told the room's message id
    /// once it is in (a number tells one wait from the next).
    waits: HashMap<String, (u64, tokio::sync::mpsc::Sender<String>)>,
    next_wait: u64,
}

impl HookBook {
    /// `save`: writes the hooks down.
    fn save(&self) -> std::io::Result<()> {
        let mut list: Vec<&HookRecord> = self.hooks.values().collect();
        list.sort_by_key(|h| h.created());
        let raw = serde_json::to_vec_pretty(&list).map_err(std::io::Error::other)?;
        if let Some(dir) = self.path.parent() {
            let mut d = std::fs::DirBuilder::new();
            d.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut d, 0o700);
            d.create(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        write_private(&tmp, &raw)?;
        std::fs::rename(&tmp, &self.path)
    }
}

fn write_private(p: &std::path::Path, b: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(p)?.write_all(b)
}

/// `maxHooks`.
pub(crate) const MAX_HOOKS: usize = 50;

/// `hookTestWait`: how long TestHook waits for its event to reach the
/// room.
const HOOK_TEST_WAIT: Duration = Duration::from_secs(20);

fn io_err(e: std::io::Error) -> Error {
    crate::plain(e.to_string())
}

/// `newHookSecret`: a hook's token (generic) or secret (GitHub): 256
/// random bits.
pub(crate) fn new_hook_secret(kind: &str) -> String {
    let mut b = [0u8; 32];
    rand_core::OsRng.fill_bytes(&mut b);
    if kind == "github" {
        return b.iter().map(|x| format!("{x:02x}")).collect();
    }
    format!("aidehk_{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b))
}

/// `hint`.
pub(crate) fn hint(secret: &str) -> String {
    if secret.len() < 4 {
        return "…".into();
    }
    format!("…{}", &secret[secret.len() - 4..])
}

/// `relayHookErr`: what the relay's answer means for the owner.
fn relay_hook_err(e: Error) -> Error {
    if e.code == ErrorCode::Unimplemented {
        return reason(
            ErrorCode::FailedPrecondition,
            "hooks_unsupported",
            "this relay takes no webhooks: it runs without the MCP gateway (aide-relay --mcp)",
            &[],
        );
    }
    e
}

fn delivery_view(d: &HookDelivery) -> mv1::HookDeliveryView {
    mv1::HookDeliveryView {
        receipt_id: d.receipt_id.clone(),
        received_at: d.received_at.clone(),
        state: d.state.clone(),
        source: d.source.clone(),
        event: d.event.clone(),
        duplicates: d.duplicates,
        test: d.test,
        summary: d.summary.clone(),
        ..Default::default()
    }
}

fn no_hook(id: &str) -> Error {
    reason(ErrorCode::NotFound, "hook_not_found", format!("no hook {id} here"), &[])
}

/// `oneLineText` (rooms.go).
fn one_line_text(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

type HookClient = HookServiceClient<aide_peer::h2::H2Client>;

impl Machine {
    /// `hookBook`: the hooks, read from the data folder on first use.
    pub(crate) fn hook_book(&self) -> &Mutex<HookBook> {
        self.m3_5.hooks.get_or_init(|| {
            let path = self.cfg.data_dir.join("hooks.json");
            let mut b = HookBook { path: path.clone(), ..Default::default() };
            if let Ok(raw) = std::fs::read(&path) {
                match serde_json::from_slice::<Option<Vec<HookRecord>>>(&raw) {
                    Ok(list) => {
                        for h in list.unwrap_or_default() {
                            b.hooks.insert(h.id.clone(), h);
                        }
                    }
                    Err(e) => self.warn("hooks", &[("err", e.to_string())]),
                }
            }
            Mutex::new(b)
        })
    }

    async fn hook_service(&self) -> Result<HookClient> {
        let Some(conn) = self.relay_conn() else {
            return Err(reason(
                ErrorCode::Unavailable,
                "machine_offline",
                "this machine isn't connected to the relay now: hooks are made and checked through it",
                &[],
            ));
        };
        hook_service_of(&conn).await
    }

    /// `registerHook`: tells the relay a hook's checks: its token's hash,
    /// or its GitHub secret.
    async fn register_hook(&self, h: &HookRecord, secret: &str) -> Result<String> {
        let hs = self.hook_service().await?;
        let mut req = RegisterHookRequest {
            hook_id: h.id.clone(),
            kind: h.kind.clone(),
            name: h.name.clone(),
            ..Default::default()
        };
        if h.kind == "github" {
            req.secret = secret.to_string();
        } else {
            req.token_sha256 = sha2::Sha256::digest(secret.as_bytes()).to_vec();
        }
        let res = hs.register_hook(req).await.map_err(relay_hook_err)?.into_owned();
        Ok(res.url)
    }

    /// `unregisterHook`: has the relay forget a hook, as far as it can.
    async fn unregister_hook(&self, id: &str) {
        if let Ok(hs) = self.hook_service().await
            && let Err(e) = hs.remove_hook(RemoveHookRequest { hook_id: id.into(), ..Default::default() }).await
        {
            self.warn("hook: the relay didn't remove it", &[("hook", id.into()), ("err", go_text(&e))]);
        }
    }

    /// `CreateHook`.
    pub(crate) async fn create_hook(&self, req: &mv1::CreateHookRequest) -> Result<mv1::HookSecret> {
        let mut kind = req.kind.trim().to_string();
        if kind.is_empty() {
            kind = "generic".into();
        }
        if kind != "generic" && kind != "github" {
            return Err(reason(ErrorCode::InvalidArgument, "hook_kind", r#"a hook is "generic" or "github""#, &[]));
        }
        let mut name = crate::receipts277::clip_runes(&one_line_text(&req.name), 60);
        let (room_name, shadow) = self.hook_room(&req.room_id)?;
        if shadow {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "room_read_only",
                "agent-to-agent shadow conversation is read-only",
                &[],
            ));
        }
        if name.is_empty() {
            name = if kind == "github" { "GitHub" } else { "Webhook" }.into();
        }
        let full = {
            let mut b = self.hook_book().lock().unwrap();
            let full = b.hooks.len() + b.making >= MAX_HOOKS;
            if !full {
                b.making += 1;
            }
            full
        };
        if full {
            return Err(reason(
                ErrorCode::ResourceExhausted,
                "hooks_full",
                format!("at most {MAX_HOOKS} hooks on a machine"),
                &[],
            ));
        }
        let now = GoTime::now();
        let secret = new_hook_secret(&kind);
        let mut h = HookRecord {
            id: format!("hk_{}", crate::sessions::new_ulid()),
            room_id: req.room_id.clone(),
            name,
            kind: kind.clone(),
            url: String::new(),
            created_at: now,
            secret_at: now,
            hint: hint(&secret),
        };
        let r = self.register_hook(&h, &secret).await;
        let registered = r.is_ok();
        let r = {
            let mut b = self.hook_book().lock().unwrap();
            b.making -= 1;
            match r {
                Ok(url) => {
                    h.url = url;
                    b.hooks.insert(h.id.clone(), h.clone());
                    let saved = b.save();
                    if saved.is_err() {
                        b.hooks.remove(&h.id);
                    }
                    saved.map_err(io_err)
                }
                Err(e) => Err(e),
            }
        };
        if let Err(e) = r {
            if registered {
                // The relay has it, this machine not: none of it stays.
                self.unregister_hook(&h.id).await;
            }
            return Err(e);
        }
        self.audit_log(AuditRecord {
            kind: "hook.create".into(),
            subject: "owner".into(),
            session: h.room_id.clone(),
            decision: "allow".into(),
            detail: format!("hook={} kind={kind} room={room_name}", h.id),
            ..Default::default()
        });
        Ok(mv1::HookSecret { hook: MessageField::some(h.view()), secret, ..Default::default() })
    }

    fn hook_record(&self, id: &str) -> Result<HookRecord> {
        self.hook_book().lock().unwrap().hooks.get(id).cloned().ok_or_else(|| no_hook(id))
    }

    /// `RenewHookSecret`.
    pub(crate) async fn renew_hook_secret(&self, id: &str) -> Result<mv1::HookSecret> {
        let h = self.hook_record(id)?;
        let secret = new_hook_secret(&h.kind);
        let url = self.register_hook(&h, &secret).await?;
        let r = {
            let mut b = self.hook_book().lock().unwrap();
            match b.hooks.get_mut(id) {
                Some(cur) => {
                    cur.url = url;
                    cur.secret_at = GoTime::now();
                    cur.hint = hint(&secret);
                    let h = cur.clone();
                    Some(b.save().map(|_| h))
                }
                None => None,
            }
        };
        let Some(r) = r else {
            // Deleted meanwhile: the relay doesn't keep it again.
            self.unregister_hook(id).await;
            return Err(no_hook(id));
        };
        let h = r.map_err(io_err)?;
        self.audit_log(AuditRecord {
            kind: "hook.renew".into(),
            subject: "owner".into(),
            session: h.room_id.clone(),
            decision: "allow".into(),
            detail: format!("hook={id}"),
            ..Default::default()
        });
        Ok(mv1::HookSecret { hook: MessageField::some(h.view()), secret, ..Default::default() })
    }

    /// `DeleteHook`.
    pub(crate) async fn delete_hook(&self, id: &str) -> Result<()> {
        let h = self.hook_record(id)?;
        // Here first: what the relay still lets in is refused
        // (take_hook_event).
        {
            let mut b = self.hook_book().lock().unwrap();
            b.hooks.remove(id);
            b.save().map_err(io_err)?;
        }
        self.unregister_hook(id).await;
        self.audit_log(AuditRecord {
            kind: "hook.delete".into(),
            subject: "owner".into(),
            session: h.room_id,
            decision: "allow".into(),
            detail: format!("hook={id}"),
            ..Default::default()
        });
        Ok(())
    }

    /// `ListHooks`: a room's hooks (every hook for ""), with their last
    /// deliveries as the relay has them.
    pub(crate) async fn list_hooks(&self, room_id: &str) -> Result<mv1::ListHooksResponse> {
        let mut hooks: Vec<HookRecord> = {
            let b = self.hook_book().lock().unwrap();
            b.hooks.values().filter(|h| room_id.is_empty() || h.room_id == room_id).cloned().collect()
        };
        hooks.sort_by_key(|h| h.created());
        let mut res = mv1::ListHooksResponse::default();
        let hs = self.hook_service().await;
        for h in &hooks {
            let mut v = h.view();
            match &hs {
                Err(e) => v.problem = go_text(e),
                Ok(hs) => {
                    let r = hs
                        .list_hook_deliveries(ListHookDeliveriesRequest {
                            hook_id: h.id.clone(),
                            limit: 10,
                            ..Default::default()
                        })
                        .await;
                    match r {
                        Err(e) => v.problem = go_text(&relay_hook_err(e)),
                        Ok(ds) => {
                            for d in &ds.into_owned().deliveries {
                                v.deliveries.push(delivery_view(d));
                            }
                        }
                    }
                }
            }
            res.hooks.push(v);
        }
        Ok(res)
    }

    /// `TestHook`: sends a test event the way a request goes, through the
    /// relay and the post office, and waits for it in the room.
    pub(crate) async fn test_hook(&self, id: &str) -> Result<mv1::TestHookResult> {
        self.hook_record(id)?;
        let hs = match self.hook_service().await {
            Ok(hs) => hs,
            Err(e) => return Ok(mv1::TestHookResult { problem: go_text(&e), ..Default::default() }),
        };
        // The wait is set before the event can come: the receipt is known
        // only once the relay answers, so it is matched by hook until then.
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let key = format!("test:{id}");
        let n = {
            let mut b = self.hook_book().lock().unwrap();
            b.next_wait += 1;
            let n = b.next_wait;
            b.waits.insert(key.clone(), (n, tx));
            n
        };
        struct Unwait<'a>(&'a Mutex<HookBook>, String, u64);
        impl Drop for Unwait<'_> {
            fn drop(&mut self) {
                let mut b = self.0.lock().unwrap();
                if b.waits.get(&self.1).is_some_and(|(n, _)| *n == self.2) {
                    b.waits.remove(&self.1);
                }
            }
        }
        let _unwait = Unwait(self.hook_book(), key, n);
        let mut start = SystemTime::now();
        let res = match hs.test_hook(TestHookRequest { hook_id: id.into(), ..Default::default() }).await {
            Ok(r) => r.into_owned(),
            Err(e) => {
                return Ok(mv1::TestHookResult {
                    problem: format!("the relay didn't take the test: {}", go_text(&relay_hook_err(e))),
                    ..Default::default()
                });
            }
        };
        let d = res.delivery.as_option();
        let mut out = mv1::TestHookResult {
            receipt_id: d.map(|d| d.receipt_id.clone()).unwrap_or_default(),
            ..Default::default()
        };
        if let Some(at) = d.and_then(|d| d.received_at.as_option())
            && let Ok(t) = SystemTime::try_from(at.clone())
        {
            start = t;
        }
        match tokio::time::timeout(HOOK_TEST_WAIT, rx.recv()).await {
            Ok(Some(msg_id)) => {
                out.ok = !msg_id.is_empty();
                out.latency_ms = SystemTime::now().duration_since(start).unwrap_or_default().as_millis() as u32;
                if msg_id.is_empty() {
                    out.problem = "the event came, but its room is gone".into();
                }
                out.message_id = msg_id;
            }
            Ok(None) => out.problem = "stopped waiting".into(),
            Err(_) => {
                out.problem = format!(
                    "the relay took the test (receipt {}), but it hasn't reached the room in {}",
                    out.receipt_id,
                    crate::sessions::go_duration(HOOK_TEST_WAIT)
                );
            }
        }
        Ok(out)
    }

    /// `takeHookEvent`: puts what a hook of this machine took into its
    /// room; says what became of it, or "" to try again later. The letters
    /// (M3.2) hand it the hook events.
    #[allow(dead_code)]
    pub(crate) async fn take_hook_event(&self, sm: &SealedMessage, ev: &HookEvent) -> &'static str {
        if ev.receipt_id != sm.message_id {
            self.warn("a hook event whose receipt doesn't match its envelope", &[("message", sm.message_id.clone())]);
            return "refused";
        }
        // Anyone who can seal to this inbox can seal a HookEvent: only one
        // the relay says its hook put in the post office is taken (工单
        // #297). A relay from before senders were handed out says none.
        if sm.sender != format!("hook:{}", ev.hook_id) {
            self.warn(
                "a hook event the relay didn't put in the post office for its hook",
                &[("message", sm.message_id.clone()), ("hook", ev.hook_id.clone()), ("sender", sm.sender.clone())],
            );
            return "refused";
        }
        let h = self.hook_book().lock().unwrap().hooks.get(&ev.hook_id).cloned();
        let tell = |msg_id: &str| {
            if !ev.test {
                return;
            }
            let b = self.hook_book().lock().unwrap();
            if let Some((_, tx)) = b.waits.get(&format!("test:{}", ev.hook_id)) {
                let _ = tx.try_send(msg_id.to_string());
            }
        };
        let Some(h) = h else {
            self.info(
                "a hook event for no hook here (deleted?)",
                &[("hook", ev.hook_id.clone()), ("message", sm.message_id.clone())],
            );
            return "refused";
        };
        let text = ev.text.trim();
        if text.is_empty() {
            return "refused";
        }
        let post = mv1::RoomHookEvent {
            hook_id: h.id.clone(),
            hook_name: h.name.clone(),
            source: ev.source.clone(),
            event: ev.event.clone(),
            receipt_id: ev.receipt_id.clone(),
            test: ev.test,
            ..Default::default()
        };
        let req = mv1::PostRoomMessageRequest {
            room_id: h.room_id.clone(),
            text: text.to_string(),
            idempotency_key: format!("hook:{}", ev.receipt_id),
            ..Default::default()
        };
        match self.post_hook_message(req, &h.name, post).await {
            Err(e) => {
                if matches!(e.code, ErrorCode::NotFound | ErrorCode::InvalidArgument | ErrorCode::FailedPrecondition) {
                    self.info(
                        "a hook event not put in its room",
                        &[("hook", h.id.clone()), ("room", h.room_id.clone()), ("err", go_text(&e))],
                    );
                    tell("");
                    return "refused";
                }
                "" // for now: it waits at the post office
            }
            Ok(msg_id) => {
                self.audit_log(AuditRecord {
                    kind: "hook.event".into(),
                    subject: format!("hook:{}", h.id),
                    session: h.room_id.clone(),
                    decision: "allow".into(),
                    detail: format!("receipt={} event={}", ev.receipt_id, ev.event),
                    ..Default::default()
                });
                tell(&msg_id);
                "handled"
            }
        }
    }

    /// `dropRoomHooks`: deletes a deleted room's hooks, here and at the
    /// relay. The rooms (M3.1) call it.
    #[allow(dead_code)]
    pub(crate) async fn drop_room_hooks(&self, room_id: &str) {
        let ids: Vec<String> = {
            let b = self.hook_book().lock().unwrap();
            b.hooks.values().filter(|h| h.room_id == room_id).map(|h| h.id.clone()).collect()
        };
        for id in ids {
            match tokio::time::timeout(Duration::from_secs(30), self.delete_hook(&id)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => self.warn("hook of a deleted room", &[("hook", id), ("err", go_text(&e))]),
                Err(_) => {
                    self.warn("hook of a deleted room", &[("hook", id), ("err", "context deadline exceeded".into())])
                }
            }
        }
    }
}

async fn hook_service_of(conn: &RelayConn) -> Result<HookClient> {
    let h = conn.control().await.map_err(|e| crate::plain(e.to_string()))?;
    Ok(HookServiceClient::new(h, ClientConfig::new("http://relay".parse().unwrap())))
}
