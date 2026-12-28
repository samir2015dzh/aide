//! What every command does around its own work (Go's app, state.go,
//! cli.go): the credentials the caller holds, the relay connection and the
//! machine list, the document it prints.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_identity::pb::{Credentials, Grant, RootChain, Signed};
use aide_identity::{SoftwareKey, Trust};
use aide_peer::h2::H2Client;
use aide_peer::{Client, Connector, Dialer};
use aide_proto::aide::relay::v1::{
    ClientControlServiceClient, GetLatestGrantRequest, ListMachinesRequest, MachineEntry, MessageServiceClient,
    RegisterInboxRequest, Role,
};
use buffa::MessageField;
use connectrpc::client::ClientConfig;

use crate::errors::{EXIT_DENIED, EXIT_UNAVAILABLE, EXIT_USAGE, Failure, Result, not_logged_in, revoked};
use crate::flags::{Parsed, go_quote};
use crate::gotime;
use crate::json::Json;
use crate::obj;
use crate::peer::{Peer, SeenMachine};

/// The version a document reports (Go's machine.Version).
pub const VERSION: &str = match option_env!("AIDE_VERSION") {
    Some(v) => v,
    None => "0.1.0-dev",
};

/// A client's credentials kept by the caller rather than in files: the MCP
/// gateway runs commands for the connections it holds keys for.
#[derive(Clone)]
pub struct Identity {
    pub relay_url: String,
    pub owner_id: String,
    pub key: SoftwareKey,
    pub root_chain: RootChain,
    /// None while the owner has not approved the client yet.
    pub grant: Option<Signed>,
    /// The client's inbox private key (X25519).
    pub inbox_key: Vec<u8>,
    /// How it takes messages ("webhook" or "poll"), and what the post
    /// office was last told ("" for nothing).
    pub takes_messages: String,
    pub inbox_registered: String,
}

/// Credentials a command picked up from the relay (a renewed or changed
/// grant, a longer root chain).
pub type Adopted = Arc<dyn Fn(RootChain, Signed) + Send + Sync>;

/// Called with how the inbox takes messages once the post office has it.
pub type InboxRegistered = Arc<dyn Fn(&str) + Send + Sync>;

/// Runs a command for an Identity.
#[derive(Clone)]
pub struct ExecOptions {
    pub identity: Identity,
    /// How the relay is reached (for the gateway, in this process).
    pub connector: Connector,
    /// Keeps the relay connection, the tunnels to machines and the machine
    /// list from one command to the next.
    pub peer: Option<Arc<Peer>>,
    pub adopted: Option<Adopted>,
    /// Called once the post office has the inbox's key and how it takes
    /// messages.
    pub inbox_registered: Option<InboxRegistered>,
}

/// A machine the relay listed and the owner's root signed.
#[derive(Clone, Debug, Default)]
pub(crate) struct MachineRef {
    pub id: String,
    pub name: String,
    pub online: bool,
    pub entry: Option<MachineEntry>,
}

impl MachineRef {
    pub fn last_seen(&self) -> Option<SystemTime> {
        self.entry.as_ref().and_then(|e| e.last_seen.as_option()).map(gotime::of_ts)
    }
}

/// What load gets from the caller's credentials.
pub(crate) struct Loaded {
    pub key: SoftwareKey,
    pub trust: Arc<Trust>,
    /// The grant, read by handshakes while it is synced.
    pub grant: Arc<Mutex<Signed>>,
    pub g: Grant,
}

pub(crate) struct App {
    pub opts: ExecOptions,
    /// The caller's name under this agent (--as).
    pub as_: String,
    pub relay_url: String,
    pub owner_id: String,
    pub machines_seen: Vec<SeenMachine>,
    pub id: Option<Loaded>,
    /// How many messages wait in this client's inbox, as the relay said
    /// while the command connected.
    pub inbox_waiting: u32,
    /// Data keys a command adds to whatever document it ends with.
    pub extra: Vec<(String, Json)>,
    /// The document, once printed.
    pub out: String,
}

/// The language of the words a person reads (Go's language("")).
pub(crate) fn language() -> &'static str {
    if let Some(v) = crate::env("LANG") {
        let norm = v.trim().to_lowercase();
        if !norm.is_empty() && norm != "auto" {
            return if norm.starts_with("zh") { "zh-CN" } else { "en" };
        }
    }
    for k in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(v) = std::env::var(k)
            && !v.is_empty()
        {
            return if v.to_lowercase().starts_with("zh") { "zh-CN" } else { "en" };
        }
    }
    "en"
}

/// What a machine is called while the relay knows no name for it.
pub(crate) fn unnamed_machine(id: &str) -> String {
    let tail = id.strip_prefix("m_").unwrap_or(id);
    let tail = if tail.len() > 4 { &tail[tail.len() - 4..] } else { tail };
    if language() == "zh-CN" { format!("未命名的机器 · {tail}") } else { format!("Unnamed machine · {tail}") }
}

/// The machine with that name or id.
pub(crate) fn find_machine<'a>(machines: &'a [MachineRef], name_or_id: &str) -> Option<&'a MachineRef> {
    machines.iter().find(|m| m.id == name_or_id || m.name == name_or_id)
}

/// The machine named by flag, or else the one the session id belongs to.
pub(crate) fn resolve_machine(machines: &[MachineRef], flag: &str, session_id: &str) -> Result<MachineRef> {
    if !flag.is_empty() {
        return find_machine(machines, flag).cloned().ok_or_else(|| {
            Failure::exit(EXIT_USAGE, "not_found", format!("no machine {}", go_quote(flag)))
                .hint("see `aide project list`")
        });
    }
    let parts: Vec<&str> = session_id.splitn(3, '_').collect();
    if parts.len() == 3
        && let Some(m) = machines.iter().find(|m| m.id.strip_prefix("m_").unwrap_or(&m.id).starts_with(parts[1]))
    {
        return Ok(m.clone());
    }
    Err(Failure::exit(
        EXIT_USAGE,
        "not_found",
        format!("no session {} on the machines this client can reach", go_quote(session_id)),
    )
    .hint("see `aide session list`"))
}

/// The machine named by flag, or all of them.
pub(crate) fn target_machines(machines: Vec<MachineRef>, flag: &str) -> Result<Vec<MachineRef>> {
    if flag.is_empty() {
        return Ok(machines);
    }
    Ok(vec![resolve_machine(&machines, flag, "")?])
}

/// What target_machines will pick, to warm.
pub(crate) fn warm_targets(flag: &str) -> impl Fn(&[MachineRef]) -> Vec<MachineRef> + '_ {
    move |seen| target_machines(seen.to_vec(), flag).unwrap_or_default()
}

/// The ids of the machines online.
pub(crate) fn ids(machines: &[MachineRef]) -> Vec<String> {
    machines.iter().filter(|m| m.online).map(|m| m.id.clone()).collect()
}

/// A machine that cannot be listed now.
pub(crate) struct OfflineMachine {
    pub machine: String,
    pub machine_id: String,
    pub last_seen: Option<SystemTime>,
    pub error: String,
}

impl OfflineMachine {
    pub fn json(&self) -> Json {
        obj! {"machine" => &self.machine, "machine_id" => &self.machine_id, "last_seen" => gotime::time_json(self.last_seen), "error" => &self.error}
    }

    pub fn text(&self) -> String {
        if !self.error.is_empty() {
            return format!("cannot be reached: {}", self.error);
        }
        if let Some(t) = self.last_seen {
            // Go reads the time back from its RFC 3339 form (milliseconds
            // and all), so what it says is of that time.
            return format!("last seen {} ago", gotime::approx(gotime::since(t)));
        }
        "never seen".into()
    }
}

/// The machines offline, or that could not be reached (errs).
pub(crate) fn offline_of(machines: &[MachineRef], errs: &HashMap<String, String>) -> Vec<OfflineMachine> {
    let mut out = Vec::new();
    for m in machines {
        let mut o = OfflineMachine {
            machine: m.name.clone(),
            machine_id: m.id.clone(),
            last_seen: m.last_seen(),
            error: String::new(),
        };
        if m.online {
            match errs.get(&m.id) {
                Some(e) => o.error = e.clone(),
                None => continue,
            }
        }
        out.push(o);
    }
    out
}

pub(crate) fn offline_json(o: &[OfflineMachine]) -> Json {
    Json::Arr(o.iter().map(OfflineMachine::json).collect())
}

/// connaddr.Format.
pub(crate) fn conn_address(relay_url: &str, owner_id: &str) -> String {
    let u = relay_url.strip_suffix('/').unwrap_or(relay_url);
    format!("{}/{owner_id}", u.strip_prefix("https://").unwrap_or(u))
}

/// A Connect client config for the relay's control services.
fn relay_config() -> ClientConfig {
    ClientConfig::new("http://relay".parse().unwrap())
}

pub(crate) fn credentials_of(trust: &Trust, grant: &Signed) -> Credentials {
    use aide_identity::pb::__buffa::oneof::credentials::Subject;
    Credentials {
        root_chain: trust.root_chain().map(MessageField::some).unwrap_or_default(),
        subject: Some(Subject::Grant(Box::new(grant.clone()))),
        ..Default::default()
    }
}

impl App {
    pub fn new(opts: ExecOptions) -> App {
        App {
            opts,
            as_: String::new(),
            relay_url: String::new(),
            owner_id: String::new(),
            machines_seen: Vec::new(),
            id: None,
            inbox_waiting: 0,
            extra: Vec::new(),
            out: String::new(),
        }
    }

    /// PersistentPreRunE: --output and --as.
    pub fn pre_run(&mut self, p: &Parsed) -> Result<()> {
        let output = p.str("output");
        if output != "text" && output != "json" {
            return Err(Failure::exit(
                EXIT_USAGE,
                "usage",
                format!("unknown output format {} (text or json)", go_quote(&output)),
            ));
        }
        self.as_ = p.str("as");
        if !self.as_.is_empty() {
            self.as_ = aide_identity::normalize_name(&self.as_)
                .map_err(|e| Failure::exit(EXIT_USAGE, "usage", format!("--as {}: {e}", go_quote(&self.as_))))?;
        }
        Ok(())
    }

    pub fn l(&self) -> &Loaded {
        self.id.as_ref().expect("loaded")
    }

    /// load: the caller's credentials.
    pub fn load(&mut self) -> Result<()> {
        let id = &self.opts.identity;
        let Some(grant) = id.grant.clone() else {
            return Err(not_logged_in());
        };
        self.relay_url = id.relay_url.clone();
        self.owner_id = id.owner_id.clone();
        if let Some(p) = &self.opts.peer {
            self.machines_seen = p.machines();
        }
        let trust = Trust::new(id.owner_id.clone());
        trust.accept_root_chain(&id.root_chain).map_err(|e| Failure::plain(format!("owner root chain: {e}")))?;
        let g: Grant = aide_identity::unverified(&grant)?;
        self.id = Some(Loaded { key: id.key.clone(), trust: Arc::new(trust), grant: Arc::new(Mutex::new(grant)), g });
        Ok(())
    }

    pub fn grant(&self) -> Signed {
        self.l().grant.lock().unwrap().clone()
    }

    pub fn credentials(&self) -> Credentials {
        credentials_of(&self.l().trust, &self.grant())
    }

    /// The connection address this client is paired through.
    pub fn address(&self) -> String {
        conn_address(&self.relay_url, &self.owner_id)
    }

    /// dialer: one that connects with the stored credentials.
    pub fn dialer(&self, pipeline: bool) -> Dialer {
        let (trust, grant) = (self.l().trust.clone(), self.l().grant.clone());
        Dialer {
            relay_url: self.relay_url.clone(),
            role: Role::ROLE_CLIENT,
            key: self.l().key.clone(),
            credentials: Arc::new(move || credentials_of(&trust, &grant.lock().unwrap())),
            connector: self.opts.connector.clone(),
            pipeline,
        }
    }

    /// save: hands the caller what it should keep.
    pub fn save(&self) {
        if let Some(f) = &self.opts.adopted
            && let Some(rc) = self.l().trust.root_chain()
        {
            f(rc, self.grant());
        }
    }

    /// adopt verifies credentials for this key and stores them.
    fn adopt(&mut self, root_chain: Option<&RootChain>, grant: &Signed) -> std::result::Result<(), String> {
        if let Some(rc) = root_chain {
            self.l().trust.accept_root_chain(rc).map_err(|e| e.to_string())?;
        }
        let (g, pub_key) = self.l().trust.verify_grant(grant, SystemTime::now()).map_err(|e| e.to_string())?;
        if pub_key != aide_identity::Signer::public(&self.l().key) {
            return Err("grant is for a different key".into());
        }
        *self.l().grant.lock().unwrap() = grant.clone();
        self.id.as_mut().unwrap().g = g;
        self.save();
        Ok(())
    }

    /// The kept relay connection, if any.
    pub fn kept(&self) -> Option<Arc<Peer>> {
        self.opts.peer.clone()
    }

    /// connect opens the relay connection, picks up a renewed or re-issued
    /// grant if the owner published one, and lists the machines this client
    /// can reach, with handshakes to the machines warm picks from the last
    /// list.
    pub async fn connect(
        &mut self,
        warm: impl Fn(&[MachineRef]) -> Vec<MachineRef>,
    ) -> Result<(Client, Vec<MachineRef>)> {
        self.load()?;
        let c = match self.kept() {
            Some(p) => p.open(self).await?,
            None => self.dial(true).await?,
        };
        let machines = self.settle(&c, warm).await?;
        Ok((c, machines))
    }

    pub async fn dial(&self, pipeline: bool) -> Result<Client> {
        Ok(Client::connect(self.dialer(pipeline), self.l().trust.clone()).await?)
    }

    /// settle makes the first calls on c: the grant check and the machine
    /// list, with the handshakes warm picks. It closes c when it fails.
    async fn settle(&mut self, c: &Client, warm: impl Fn(&[MachineRef]) -> Vec<MachineRef>) -> Result<Vec<MachineRef>> {
        let before = self.credentials();
        let seen: Vec<MachineRef> = self
            .machines_seen
            .iter()
            .map(|m| MachineRef { id: m.id.clone(), name: m.name.clone(), online: m.online, entry: None })
            .collect();
        c.warm(&ids(&warm(&seen)));
        let snapshot = (self.grant(), self.l().g.clone());
        let (synced, listed) = tokio::join!(
            async {
                let r = latest_grant(c).await;
                let inbox = match &r {
                    Ok(_) => self.register_inbox(c).await.err(),
                    Err(_) => None,
                };
                (r, inbox)
            },
            list_machines(c)
        );
        let (synced, _inbox_warning) = synced;
        let serr = match synced {
            Ok(res) => self.apply_grant(res, &snapshot).err(),
            Err(e) => Some(e),
        };
        if let Some(e) = &serr
            && (e.is_class(&crate::errors::Class::Revoked) || e.is_class(&crate::errors::Class::Admission))
        {
            c.close();
            return Err(self.refused(e.clone()).await);
        }
        match self.kept() {
            Some(p) => p.adopt(self),
            None => {
                if before != self.credentials() {
                    c.reset(); // warmed with the old grant
                }
            }
        }
        let listed = match listed {
            Ok(l) => l,
            Err(e) => {
                c.close();
                if e.is_class(&crate::errors::Class::Admission) {
                    return Err(self.refused(e).await);
                }
                return Err(e);
            }
        };
        let machines = self.machine_refs(listed);
        self.remember(&machines);
        Ok(machines)
    }

    /// What syncGrant does with the relay's answer: adopt a renewed or
    /// re-issued grant, or a longer root chain. Fails with errRevoked once
    /// the owner revoked this agent; returns the version it replaced (0:
    /// unchanged).
    fn apply_grant(
        &mut self,
        res: aide_proto::aide::relay::v1::GetLatestGrantResponse,
        snapshot: &(Signed, Grant),
    ) -> Result<u64> {
        if res.revoked {
            return Err(revoked());
        }
        self.inbox_waiting = res.inbox_waiting;
        let (grant, g) = snapshot;
        match res.grant.as_option() {
            Some(ng) if ng != grant => {
                if let Ok(ngb) = aide_identity::unverified::<Grant>(ng)
                    && ngb.grant_id == g.grant_id
                    && ngb.version >= g.version
                {
                    let old = g.version;
                    let rc = res.root_chain.as_option().cloned();
                    if let Err(e) = self.adopt(rc.as_ref(), ng) {
                        return Err(Failure::plain(format!("ignoring updated grant: {e}")));
                    }
                    return Ok(old);
                }
            }
            _ => {
                if let Some(rc) = res.root_chain.as_option()
                    && self.l().trust.accept_root_chain(rc).unwrap_or(false)
                {
                    self.save();
                }
            }
        }
        Ok(0)
    }

    /// syncGrant on c, for auth status: the version replaced.
    pub async fn sync_grant(&mut self, c: &Client) -> Result<u64> {
        let snapshot = (self.grant(), self.l().g.clone());
        let res = latest_grant(c).await?;
        self.apply_grant(res, &snapshot)
    }

    /// registerInbox tells the post office this client's inbox key, once per
    /// way it takes messages.
    async fn register_inbox(&self, c: &Client) -> Result<()> {
        let id = &self.opts.identity;
        if id.inbox_key.is_empty() || id.inbox_registered == id.takes_messages {
            return Ok(());
        }
        let takes = id.takes_messages.clone();
        if id.inbox_key.len() != 32 {
            return Err(Failure::exit(EXIT_USAGE, "invalid_state", "this client has no inbox key"));
        }
        let pub_key = aide_identity::inbox_public_key(&id.inbox_key)?;
        let reg =
            aide_identity::sign_registration(&self.l().key, &self.owner_id, &self.l().g.client_id, &pub_key, &takes)?;
        let ms = messages(c).await?;
        ms.register(RegisterInboxRequest { registration: MessageField::some(reg), ..Default::default() }).await?;
        if let Some(f) = &self.opts.inbox_registered {
            f(&takes);
        }
        Ok(())
    }

    /// machineRefs keeps the listed machines whose certs the owner root
    /// signed, sorted by name.
    pub fn machine_refs(&self, entries: Vec<MachineEntry>) -> Vec<MachineRef> {
        let mut out = Vec::new();
        for e in entries {
            let Ok((nc, _)) = self.l().trust.verify_machine_cert(&e.machine_cert) else {
                continue;
            };
            let name = if e.name.is_empty() { unnamed_machine(&nc.machine_id) } else { e.name.clone() };
            out.push(MachineRef { id: nc.machine_id.clone(), name, online: e.online, entry: Some(e) });
        }
        out.sort_by(|x, y| x.name.cmp(&y.name));
        out
    }

    /// remember stores the machine list for the next command's warm.
    fn remember(&mut self, machines: &[MachineRef]) {
        let seen: Vec<SeenMachine> =
            machines.iter().map(|m| SeenMachine { id: m.id.clone(), name: m.name.clone(), online: m.online }).collect();
        if seen == self.machines_seen {
            return;
        }
        self.machines_seen = seen.clone();
        if let Some(p) = &self.opts.peer {
            p.set_machines(seen);
        }
    }

    /// refused is the error of a client the owner no longer admits. When the
    /// owner erased everything, the agent says it is erasing.
    pub async fn refused(&self, err: Failure) -> Failure {
        if let Some(order) =
            crate::public::fetch_erase_order(&self.opts.connector, &self.relay_url, &self.owner_id, &self.l().trust)
                .await
        {
            // A caller holding the credentials has no login files to forget.
            let _ = crate::public::ack_erase(
                &self.opts.connector,
                &self.relay_url,
                &order.erase_id,
                &self.l().g.client_id,
                &self.l().key,
            )
            .await;
            return Failure::exit(
                EXIT_DENIED,
                "revoked",
                format!("{err}: the owner erased everything; this computer's login is erased"),
            )
            .hint("run `aide auth login <server>` to log in to an owner again");
        }
        let mut f = Failure::exit(EXIT_DENIED, "revoked", err.to_string());
        f.connect_message = err.connect_message;
        f.hint(format!("run `aide auth login {}` to ask the owner again", self.address()))
    }

    /// onMachine connects to the machine.
    pub async fn on_machine(&self, c: &Client, r: &MachineRef) -> Result<aide_peer::Machine> {
        const HINT: &str = "try again once it is back; `aide project list` shows the machines offline now";
        let seen = r.last_seen();
        if !r.online {
            let m = OfflineMachine {
                machine: r.name.clone(),
                machine_id: String::new(),
                last_seen: seen,
                error: String::new(),
            };
            let mut f =
                Failure::exit(EXIT_UNAVAILABLE, "unreachable", format!("machine {} is offline ({})", r.name, m.text()))
                    .hint(HINT);
            let e = f.exit.as_mut().unwrap();
            (e.machine, e.why, e.heard) = (r.name.clone(), "offline".into(), seen);
            return Err(f);
        }
        let n = match c.machine(&r.id, Duration::from_secs(30)).await {
            Ok(n) => n,
            Err(err) => {
                let mut f = Failure::exit(
                    EXIT_UNAVAILABLE,
                    "unreachable",
                    format!("machine {} cannot be reached: {err}", r.name),
                )
                .hint(HINT);
                let e = f.exit.as_mut().unwrap();
                (e.machine, e.why, e.heard) = (r.name.clone(), err.to_string(), seen);
                return Err(f);
            }
        };
        check_name(r, &n)?;
        Ok(n)
    }

    /// as, in every document, when the command ran under a name.
    pub fn as_field(&self) -> Vec<(String, Json)> {
        if self.as_.is_empty() { Vec::new() } else { vec![("as".into(), self.as_.clone().into())] }
    }

    /// report prints the document of a command and returns its error
    /// marked as reported.
    pub fn report(&mut self, err: Option<Failure>, mut data: Vec<(String, Json)>) -> Result<()> {
        data.append(&mut self.extra);
        data.extend(self.as_field());
        if self.inbox_waiting > 0 && self.as_.is_empty() {
            data.push(("inbox".into(), obj! {"waiting" => self.inbox_waiting}));
        }
        self.out = write_doc(err.as_ref(), data);
        match err {
            None => Ok(()),
            Some(e) => Err(e.reported()),
        }
    }
}

/// checkName refuses a machine that calls itself something else, over the
/// end-to-end connection, than the name the relay listed it under.
pub(crate) fn check_name(r: &MachineRef, n: &aide_peer::Machine) -> Result<()> {
    if r.name == r.id || r.name == unnamed_machine(&r.id) || n.name == r.name {
        return Ok(());
    }
    Err(Failure::exit(
        EXIT_UNAVAILABLE,
        "mismatch",
        format!("machine {} calls itself {}, but the list said {}: not using it", r.id, go_quote(&n.name), go_quote(&r.name)),
    )
    .retryable()
    .hint("it was probably just renamed: run `aide project list` again; if this keeps happening, the relay may be tampering"))
}

/// writeDoc: ok, exit_code and error, then the data keys in order.
pub(crate) fn write_doc(err: Option<&Failure>, data: Vec<(String, Json)>) -> String {
    let mut doc = vec![
        ("ok".to_string(), Json::Bool(err.is_none())),
        ("exit_code".to_string(), Json::from(err.map(Failure::exit_code).unwrap_or(0))),
        ("error".to_string(), err.map(Failure::view).unwrap_or(Json::Null)),
    ];
    doc.extend(data);
    format!("{}\n", Json::Obj(doc).indented())
}

pub(crate) async fn control_client(c: &Client) -> Result<ClientControlServiceClient<H2Client>> {
    Ok(ClientControlServiceClient::new(c.control().await?, relay_config()))
}

pub(crate) type H2Messages = MessageServiceClient<H2Client>;

pub(crate) async fn messages(c: &Client) -> Result<H2Messages> {
    Ok(MessageServiceClient::new(c.control().await?, relay_config()))
}

async fn latest_grant(c: &Client) -> Result<aide_proto::aide::relay::v1::GetLatestGrantResponse> {
    let ctl = control_client(c).await.map_err(|e| explain(c, e))?;
    ctl.get_latest_grant(GetLatestGrantRequest::default())
        .await
        .map(|r| r.into_owned())
        .map_err(|e| explain(c, e.into()))
}

pub(crate) async fn list_machines(c: &Client) -> Result<Vec<MachineEntry>> {
    let ctl = control_client(c).await.map_err(|e| explain(c, e))?;
    ctl.list_machines(ListMachinesRequest::default())
        .await
        .map(|r| r.into_owned().machines)
        .map_err(|e| explain(c, e.into()))
}

/// The relay's refusal, when a call failed because it refused this client
/// (a pipelined dial learns of it from its first calls).
pub(crate) fn explain(c: &Client, e: Failure) -> Failure {
    match c.refused() {
        Some(r) => r.into(),
        None => e,
    }
}
