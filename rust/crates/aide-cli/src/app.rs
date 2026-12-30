//! What every command does around its own work (Go's app):
//! the credentials the caller holds, the relay connection and the
//! machine list, the document it prints.

use std::collections::HashMap;
use std::io::{self, Write};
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
use futures_util::future::BoxFuture;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::errors::{Class, EXIT_DENIED, EXIT_UNAVAILABLE, EXIT_USAGE, Failure, Result, not_logged_in, revoked};
use crate::flags::{Parsed, go_quote};
use crate::gotime;
use crate::home::{Home, State};
use crate::json::Json;
use crate::lang::Translator;
use crate::obj;
use crate::out::{Sink, Stream};
use crate::peer::{Peer, SeenMachine};

/// The version a document reports (Go's machine.Version).
pub const VERSION: &str = match option_env!("AIDE_VERSION") {
    Some(v) => v,
    None => "0.1.0-dev",
};

/// What begins the warning of a grant the relay published and this client
/// will not take (errBadUpdate).
const BAD_UPDATE: &str = "ignoring updated grant";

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

/// Whether a signal asked the command to stop, and whether the command sees
/// to it itself: any other is dropped where it waits (run's select).
#[derive(Clone)]
pub(crate) struct Stop {
    pub token: CancellationToken,
    held: Arc<watch::Sender<usize>>,
}

/// While it lives, the command ends in its own way once stopped.
pub(crate) struct Held(Arc<watch::Sender<usize>>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n -= 1);
    }
}

impl Stop {
    fn new() -> Stop {
        Stop { token: CancellationToken::new(), held: Arc::new(watch::Sender::new(0)) }
    }

    pub fn hold(&self) -> Held {
        self.held.send_modify(|n| *n += 1);
        Held(self.held.clone())
    }

    /// Resolves once stopped, with no command seeing to it.
    pub async fn unheld(&self) {
        self.token.cancelled().await;
        let _ = self.held.subscribe().wait_for(|n| *n == 0).await;
    }
}

pub(crate) struct App {
    /// The credentials when the caller keeps them (exec), in place of the
    /// files in home.
    pub mem: Option<ExecOptions>,
    /// The CLI's files; no folder when the caller keeps the credentials.
    pub home: Home,
    /// How the relay is reached.
    pub connector: Connector,
    /// text or json.
    pub output: String,
    /// The kind of model this command hands messages to (a hook's, a
    /// watch's: "claude", "codex"), "" for any other command.
    pub recipient_kind: String,
    /// Commands reach the relay and their machines through this home's link
    /// (link.rs).
    pub link: bool,
    /// A machine on this computer is reached without the relay, and can
    /// still be used while the relay cannot be reached (local.rs).
    pub local: bool,
    /// The caller's name under this agent (--as).
    pub as_: String,
    /// state.json, as read and last written.
    pub st: Arc<Mutex<State>>,
    pub relay_url: String,
    pub owner_id: String,
    pub machines_seen: Vec<SeenMachine>,
    pub id: Option<Loaded>,
    /// How many messages wait in this client's inbox, as the relay said
    /// while the command connected.
    pub inbox_waiting: u32,
    /// Data keys a command adds to whatever document it ends with.
    pub extra: Vec<(String, Json)>,
    pub stdout: Stream,
    pub stderr: Stream,
    pub stop: Stop,
    /// How `agent login` signs in; none for a caller that keeps the
    /// credentials.
    pub sign_in: Option<crate::cmd_agent::SignIn>,
    /// `aide update`; none for a caller that is not the program.
    pub update: Option<Update>,
}

/// Updates Aide here (`aide update`), the program's too, for updating is
/// aided's as well: whether only to say if there is a newer version, whether
/// not to ask, and where to write.
pub type Update =
    for<'a> fn(check: bool, yes: bool, output: &'a mut (dyn Write + Send)) -> BoxFuture<'a, Result<(), String>>;

/// What a machine is called while the relay knows no name for it.
pub(crate) fn unnamed_machine(id: &str) -> String {
    let tail = id.strip_prefix("m_").unwrap_or(id);
    let tail = if tail.len() > 4 { &tail[tail.len() - 4..] } else { tail };
    if crate::lang::language("") == crate::lang::ZH {
        format!("未命名的机器 · {tail}")
    } else {
        format!("Unnamed machine · {tail}")
    }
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
pub(crate) use aide_base::connaddr::format as conn_address;

/// A Connect client config for the relay's control services.
fn relay_config() -> ClientConfig {
    aide_peer::client_config("http://relay".parse().unwrap())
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
    fn new(connector: Connector, stdout: Sink, stderr: Sink) -> App {
        App {
            mem: None,
            home: Home::default(),
            connector,
            output: "json".into(),
            recipient_kind: String::new(),
            link: false,
            local: false,
            as_: String::new(),
            st: Arc::default(),
            relay_url: String::new(),
            owner_id: String::new(),
            machines_seen: Vec::new(),
            id: None,
            inbox_waiting: 0,
            extra: Vec::new(),
            sign_in: None,
            update: None,
            stdout: Stream::new(stdout),
            stderr: Stream::new(stderr),
            stop: Stop::new(),
        }
    }

    /// An app whose caller keeps the credentials and the document.
    pub fn held(opts: ExecOptions) -> App {
        let mut a = App::new(opts.connector.clone(), Sink::Kept(String::new()), Sink::Unheard);
        a.mem = Some(opts);
        a
    }

    /// The `aide` program's, with this computer's files; zh has what a
    /// person reads in Chinese. AIDE_LINK=off: every command connects by
    /// itself. AIDE_LOCAL=off: a machine on this computer is reached through
    /// the relay as any other.
    pub fn program(zh: bool) -> App {
        let t = || zh.then(Translator::default);
        let mut a = App::new(Connector::Network, Sink::Stdout(t()), Sink::Stderr(t()));
        a.link = aide_base::brandenv::get("LINK") != "off";
        a.local = aide_base::brandenv::get("LOCAL") != "off";
        a
    }

    /// The link's: home's files, nothing said.
    pub fn quiet(home: Home) -> App {
        let mut a = App::new(Connector::Network, Sink::Unheard, Sink::Unheard);
        a.home = home;
        a
    }

    /// Whether the command's output is for a person to read.
    pub fn text(&self) -> bool {
        self.output != "json"
    }

    /// What a hook or a watch hands a model is the model's to read, as it
    /// was: not translated.
    fn translated(&self) -> bool {
        self.text() && self.recipient_kind.is_empty()
    }

    /// Prints a line.
    pub fn say(&self, s: impl AsRef<str>) {
        self.print(format!("{}\n", s.as_ref()));
    }

    pub fn print(&self, s: impl AsRef<str>) {
        self.stdout.write(s.as_ref(), self.translated());
    }

    /// Prints a line on stderr.
    pub fn note(&self, s: impl AsRef<str>) {
        self.stderr.write(&format!("{}\n", s.as_ref()), self.translated());
    }

    /// Where another writes what a person reads on stderr, as note does.
    pub fn noted(&self) -> impl Write + Send + '_ {
        Written(&self.stderr, self.translated())
    }

    /// Where another writes the command's output, as print does.
    pub fn said(&self) -> impl Write + Send + '_ {
        Written(&self.stdout, self.translated())
    }

    /// Prints a line on stderr as it is, whatever the language (Go's
    /// os.Stderr); nothing for a caller that keeps the document.
    pub fn warn(&self, s: impl AsRef<str>) {
        if self.mem.is_none() {
            self.stderr.write(&format!("{}\n", s.as_ref()), false);
        }
    }

    /// Asks for something on stderr, on the line it is to be typed on.
    pub fn prompt(&self, s: &str) {
        self.stderr.write(s, self.translated());
        self.stderr.flush(self.translated());
    }

    /// Prints tab-separated rows as a table (text/tabwriter, padding 3).
    pub fn table(&self, rows: &str) {
        self.print(crate::lang::tabulate(rows, 3));
    }

    /// Writes out lines begun and not ended.
    pub fn flush(&self) {
        self.stdout.flush(self.translated());
        self.stderr.flush(self.translated());
    }

    /// PersistentPreRunE: --output and --as.
    pub fn pre_run(&mut self, p: &Parsed) -> Result<()> {
        if self.output != "text" && self.output != "json" {
            return Err(Failure::exit(
                EXIT_USAGE,
                "usage",
                format!("unknown output format {} (text or json)", go_quote(&self.output)),
            ));
        }
        self.as_ = p.str("as");
        if self.as_.is_empty() && self.mem.is_none() {
            // A caller running commands for others has no environment of theirs.
            self.as_ = aide_base::brandenv::get("AS");
        }
        if !self.as_.is_empty() {
            self.as_ = aide_identity::normalize_name(&self.as_)
                .map_err(|e| Failure::exit(EXIT_USAGE, "usage", format!("--as {}: {e}", go_quote(&self.as_))))?;
        }
        if self.mem.is_none() {
            self.home.dir = aide_base::paths::cli_home();
        }
        Ok(())
    }

    pub fn l(&self) -> &Loaded {
        self.id.as_ref().expect("loaded")
    }

    /// load: the caller's credentials, or the home's, their grant verified
    /// against the stored root.
    pub fn load(&mut self) -> Result<()> {
        let (key, root_chain, grant, whose) = match &self.mem {
            Some(m) => {
                let id = &m.identity;
                let Some(grant) = id.grant.clone() else {
                    return Err(not_logged_in());
                };
                self.relay_url = id.relay_url.clone();
                self.owner_id = id.owner_id.clone();
                if let Some(p) = &m.peer {
                    self.machines_seen = p.machines();
                }
                (id.key.clone(), id.root_chain.clone(), grant, "owner root chain")
            }
            None => {
                let st = self.home.logged_in()?;
                self.relay_url = st.relay_url.clone();
                self.owner_id = st.owner_id.clone();
                self.machines_seen = st.seen();
                *self.st.lock().unwrap() = st.clone();
                let key = self.home.key().map_err(|e| Failure::plain(e.to_string()))?;
                (key, st.root_chain()?, st.grant()?.unwrap_or_default(), "stored owner root chain")
            }
        };
        let trust = Trust::new(self.owner_id.clone());
        trust.accept_root_chain(&root_chain).map_err(|e| Failure::plain(format!("{whose}: {e}")))?;
        let g: Grant = aide_identity::unverified(&grant)?;
        self.id = Some(Loaded { key, trust: Arc::new(trust), grant: Arc::new(Mutex::new(grant)), g });
        Ok(())
    }

    /// loadKey: this client's key, made on first use, for a login that is
    /// not there yet: the owner's trust and grant come with [`App::joined`].
    pub fn load_key(&self) -> Result<SoftwareKey> {
        self.home.key().map_err(|e| Failure::plain(e.to_string()))
    }

    /// Takes what a login gave key: the server, its owner, and the grant
    /// verified against the owner's root chain; and keeps it.
    pub fn joined(
        &mut self,
        key: SoftwareKey,
        relay_url: &str,
        owner_id: &str,
        root_chain: Option<&RootChain>,
        grant: &Signed,
    ) -> Result<()> {
        (self.relay_url, self.owner_id) = (relay_url.into(), owner_id.into());
        self.machines_seen = Vec::new();
        *self.st.lock().unwrap() = State::of(relay_url, owner_id);
        let trust = Trust::new(owner_id);
        trust
            .accept_root_chain(&root_chain.cloned().unwrap_or_default())
            .map_err(|e| Failure::plain(format!("owner root chain: {e}")))?;
        self.id = Some(Loaded { key, trust: Arc::new(trust), grant: Default::default(), g: Grant::default() });
        self.adopt(root_chain, grant).map_err(Failure::plain)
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
            connector: self.connector.clone(),
            pipeline,
            local: self.local.then(crate::local::dial),
            link: None,
        }
    }

    /// save: hands the caller what it should keep, or writes the home's
    /// state.
    pub fn save(&self) -> io::Result<()> {
        if let Some(m) = &self.mem {
            if let Some(f) = &m.adopted
                && let Some(rc) = self.l().trust.root_chain()
            {
                f(rc, self.grant());
            }
            return Ok(());
        }
        self.home.write_state(&self.st.lock().unwrap())
    }

    /// The home's state set by f, and saved.
    pub fn edit(&self, f: impl FnOnce(&mut State)) -> io::Result<()> {
        f(&mut self.st.lock().unwrap());
        self.save()
    }

    /// adopt verifies credentials for this key and stores them.
    pub fn adopt(&mut self, root_chain: Option<&RootChain>, grant: &Signed) -> std::result::Result<(), String> {
        if let Some(rc) = root_chain {
            self.l().trust.accept_root_chain(rc).map_err(|e| e.to_string())?;
        }
        let (g, pub_key) = self.l().trust.verify_grant(grant, SystemTime::now()).map_err(|e| e.to_string())?;
        if pub_key != aide_identity::Signer::public(&self.l().key) {
            return Err("grant is for a different key".into());
        }
        *self.l().grant.lock().unwrap() = grant.clone();
        self.id.as_mut().unwrap().g = g;
        let rc = self.l().trust.root_chain();
        self.edit(|st| {
            if let Some(rc) = &rc {
                st.set_root_chain(rc);
            }
            st.set_grant(grant);
        })
        .map_err(|e| e.to_string())
    }

    /// The kept relay connection, if any.
    pub fn kept(&self) -> Option<Arc<Peer>> {
        self.mem.as_ref().and_then(|m| m.peer.clone())
    }

    /// connect opens the relay connection, picks up a renewed or re-issued
    /// grant if the owner published one, and lists the machines this client
    /// can reach, with handshakes to the machines warm picks from the last
    /// list.
    pub async fn connect(
        &mut self,
        warm: impl Fn(&[MachineRef]) -> Vec<MachineRef>,
    ) -> Result<(Client, Vec<MachineRef>)> {
        let err = match Box::pin(self.connect_relay(&warm)).await {
            Err(e) if self.local && e.exit.is_none() => e,
            r => return r,
        };
        // The relay could not be reached. The machines of this computer can
        // be all the same (local.rs), as they were last listed.
        let Some(r) = self.without_relay() else { return Err(err) };
        self.warn(format!(
            "warning: the relay cannot be reached ({err}): only this computer's own machine can be used, as last listed"
        ));
        Ok(r)
    }

    /// connect through the relay.
    async fn connect_relay(
        &mut self,
        warm: &impl Fn(&[MachineRef]) -> Vec<MachineRef>,
    ) -> Result<(Client, Vec<MachineRef>)> {
        self.load()?;
        if self.link && self.kept().is_none() {
            // Through this home's link, when it answers (link.rs): the first
            // calls only read, so when it does not carry them in time the
            // command starts over by itself, as it would without a link.
            let mut d = self.dialer(true);
            d.link = Some(crate::link::dial(&self.home, &self.st));
            if let Ok(c) = Client::connect(d, self.l().trust.clone()).await {
                let ctl = c.control().await;
                if c.linked() {
                    match tokio::time::timeout(crate::link::CONNECT, Box::pin(self.settle(&c, warm))).await {
                        Ok(Ok(machines)) => return Ok((c, machines)),
                        Ok(Err(e)) if e.exit.is_some() => return Err(e),
                        _ => c.close(),
                    }
                } else if let Err(e) = ctl {
                    // No link answered, and the relay could not be reached,
                    // or refused.
                    let e = explain(&c, e.into());
                    c.close();
                    return Err(if e.is_class(&Class::Admission) { self.refused(e).await } else { e });
                } else {
                    // No link answered: c connected by itself.
                    let machines = Box::pin(self.settle(&c, warm)).await?;
                    return Ok((c, machines));
                }
            }
        }
        let c = match self.kept() {
            Some(p) => p.open(self).await?,
            None => self.dial(true).await?,
        };
        let machines = Box::pin(self.settle(&c, warm)).await?;
        Ok((c, machines))
    }

    pub async fn dial(&self, pipeline: bool) -> Result<Client> {
        Ok(Client::connect(self.dialer(pipeline), self.l().trust.clone()).await?)
    }

    /// settle makes the first calls on c: the grant check and the machine
    /// list, with the handshakes warm picks. It closes c when it fails.
    async fn settle(
        &mut self,
        c: &Client,
        warm: &impl Fn(&[MachineRef]) -> Vec<MachineRef>,
    ) -> Result<Vec<MachineRef>> {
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
        let (synced, inbox) = synced;
        if let Some(e) = inbox {
            self.warn(format!("warning: registering this agent's inbox: {e}"));
        }
        let serr = match synced {
            Ok(res) => self.apply_grant(res, &snapshot).err(),
            Err(e) => Some(e),
        };
        if let Some(e) = &serr
            && (e.is_class(&Class::Revoked) || e.is_class(&Class::Admission))
        {
            c.close();
            return Err(self.refused(e.clone()).await);
        }
        if let Some(e) = serr.filter(|e| e.msg.starts_with(BAD_UPDATE)) {
            self.warn(format!("warning: {e}"));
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
                if e.is_class(&Class::Admission) {
                    return Err(self.refused(e).await);
                }
                return Err(e);
            }
        };
        let machines = self.machine_refs(listed);
        self.remember(&machines);
        if c.linked() {
            // The link's tunnels outlive a command: one made before a machine
            // was renamed still says its old name. It is made again (the link
            // is told the name as listed), and check_name judges what the
            // machine presents then.
            let named = machines.iter().filter(|m| m.name != unnamed_machine(&m.id));
            c.forget_renamed(&named.map(|m| (m.id.clone(), m.name.clone())).collect());
        }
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
                        return Err(Failure::plain(format!("{BAD_UPDATE}: {e}")));
                    }
                    return Ok(old);
                }
            }
            _ => {
                if let Some(rc) = res.root_chain.as_option()
                    && self.l().trust.accept_root_chain(rc).unwrap_or(false)
                {
                    let _ = self.edit(|st| st.set_root_chain(&self.l().trust.root_chain().unwrap_or_default()));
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
    /// key (and, for a caller holding the credentials, once per way it takes
    /// messages).
    pub async fn register_inbox(&self, c: &Client) -> Result<()> {
        let takes = match &self.mem {
            None => "poll".to_string(),
            Some(m) => {
                let id = &m.identity;
                if id.inbox_key.is_empty() || id.inbox_registered == id.takes_messages {
                    return Ok(());
                }
                id.takes_messages.clone()
            }
        };
        let pub_key = aide_identity::inbox_public_key(&self.inbox_key()?)?;
        if self.mem.is_none() && self.st.lock().unwrap().registered(&pub_key) {
            return Ok(());
        }
        let reg =
            aide_identity::sign_registration(&self.l().key, &self.owner_id, &self.l().g.client_id, &pub_key, &takes)?;
        let ms = messages(c).await?;
        ms.register(RegisterInboxRequest { registration: MessageField::some(reg), ..Default::default() }).await?;
        match &self.mem {
            Some(m) => {
                if let Some(f) = &m.inbox_registered {
                    f(&takes);
                }
                Ok(())
            }
            None => self.edit(|st| st.set_registered(&pub_key)).map_err(|e| Failure::plain(e.to_string())),
        }
    }

    /// inboxKey: this client's inbox private key, made on first use.
    pub fn inbox_key(&self) -> Result<Vec<u8>> {
        match &self.mem {
            None => self.home.inbox_key(),
            Some(m) if m.identity.inbox_key.len() == 32 => Ok(m.identity.inbox_key.clone()),
            Some(_) => Err(Failure::exit(EXIT_USAGE, "invalid_state", "this client has no inbox key")),
        }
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
        match &self.mem {
            None => {
                let _ = self.edit(|st| st.set_seen(&seen));
            }
            Some(m) => {
                if let Some(p) = &m.peer {
                    p.set_machines(seen);
                }
            }
        }
    }

    /// refused is the error of a client the owner no longer admits. When the
    /// owner erased everything (docs/erase-everything.md), the agent says it
    /// is erasing and forgets its login.
    pub async fn refused(&self, err: Failure) -> Failure {
        if let Some(order) =
            crate::public::fetch_erase_order(&self.connector, &self.relay_url, &self.owner_id, &self.l().trust).await
        {
            let told = crate::public::ack_erase(
                &self.connector,
                &self.relay_url,
                &order.erase_id,
                &self.l().g.client_id,
                &self.l().key,
            )
            .await;
            if let Err(e) = told {
                self.warn(format!("warning: telling the owner this agent is erasing: {e}"));
            }
            if let Err(e) = self.forget() {
                return e;
            }
            let mut f = Failure::exit(
                EXIT_DENIED,
                "revoked",
                format!("{err}: the owner erased everything; this computer's login is erased"),
            );
            f.class = err.class;
            return f.hint("run `aide auth login <server>` to log in to an owner again");
        }
        let mut f = Failure::exit(EXIT_DENIED, "revoked", err.to_string());
        (f.class, f.connect_message) = (err.class, err.connect_message);
        f.hint(format!("run `aide auth login {}` to ask the owner again", self.address()))
    }

    /// forget removes this agent's grant and key from this computer. A
    /// caller holding the credentials keeps them: there are no files.
    pub fn forget(&self) -> Result<bool> {
        if self.mem.is_some() { Ok(false) } else { self.home.forget() }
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
        check_name(r, &n.name)?;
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
        self.print(write_doc(err.as_ref(), data));
        match err {
            None => Ok(()),
            Some(e) => Err(e.reported()),
        }
    }
}

/// checkName refuses a machine that calls itself something else, over the
/// end-to-end connection, than the name the relay listed it under.
pub(crate) fn check_name(r: &MachineRef, presented: &str) -> Result<()> {
    if r.name == r.id || r.name == unnamed_machine(&r.id) || presented == r.name {
        return Ok(());
    }
    Err(Failure::exit(
        EXIT_UNAVAILABLE,
        "mismatch",
        format!("machine {} calls itself {}, but the list said {}: not using it", r.id, go_quote(presented), go_quote(&r.name)),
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

/// A stream as another's output, translated or not.
struct Written<'a>(&'a Stream, bool);

impl Write for Written<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.write(&String::from_utf8_lossy(b), self.1);
        Ok(b.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush(self.1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Embedded, an agent has no files to forget: its caller keeps the
    /// credentials, and the process's directory is not the agent's home.
    #[test]
    fn an_embedded_agent_forgets_no_files() {
        let identity = Identity {
            relay_url: String::new(),
            owner_id: String::new(),
            key: SoftwareKey::generate(),
            root_chain: Default::default(),
            grant: None,
            inbox_key: vec![],
            takes_messages: String::new(),
            inbox_registered: String::new(),
        };
        let connector = Connector::Network;
        let a = App::held(ExecOptions { identity, connector, peer: None, adopted: None, inbox_registered: None });
        assert!(!a.forget().unwrap());
    }

    fn machine(id: &str, name: &str) -> MachineRef {
        MachineRef { id: id.into(), name: name.into(), online: true, entry: None }
    }

    /// TestCheckName: an agent uses a machine picked by name only if the
    /// machine presents that name on the end-to-end connection, so a relay
    /// that swaps the names of an owner's machines cannot misdirect work.
    #[test]
    fn a_machine_is_held_to_its_name() {
        assert!(check_name(&machine("m_a", "prod"), "prod").is_ok());
        assert!(check_name(&machine("m_a", "prod"), "staging").is_err());
        // Listed without a name (by id): nothing to hold it to.
        assert!(check_name(&machine("m_a", "m_a"), "staging").is_ok());
        // Nor one the relay knows no name for, called so in plain words with
        // the last four of its id (TestUnnamedMachine).
        let unnamed = unnamed_machine("m_zxcz5wdiap4e56ys");
        assert!(unnamed.ends_with(" · 56ys") && !unnamed.contains("zxcz"), "{unnamed}");
        assert!(check_name(&machine("m_zxcz5wdiap4e56ys", &unnamed), "far-pc").is_ok());
    }

    /// TestNativeIDs: a DSH session's id leads to its machine as a session's
    /// does, gives DSH's own id back whole (underscores and all), and is
    /// never a session's.
    #[test]
    fn native_ids() {
        use crate::views::{dsh_id, is_native, native_id};
        let (work, other) = (machine("m_k3j9x2abcdefgh", "work"), machine("m_zz9x2abcdefgh", "other"));
        let id = native_id(&work.id, "ses_01_abc");
        assert_eq!(id, "dsh_k3j9x2ab_ses_01_abc");
        assert!(is_native(&id) && !is_native("s_k3j9x2ab_01abc"));
        assert_eq!(dsh_id(&id), "ses_01_abc");
        assert_eq!(resolve_machine(&[other, work], "", &id).unwrap().name, "work");
        let e = crate::cmd_session::read_only(&id);
        assert_eq!((e.kind().as_str(), e.exit_code()), ("invalid_state", EXIT_USAGE));
    }
}
