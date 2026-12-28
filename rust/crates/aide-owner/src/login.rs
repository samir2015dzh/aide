//! `login.go`: logging in (docs/accounts.md). This device logs in to the
//! owner's server with the account and password, and the server signs its
//! device cert, and its own machine's cert if it runs one. Nobody else
//! approves, nothing is compared, nothing is confirmed on this device. From
//! then on the server signs for this device whatever adding a machine or
//! an agent, or managing them, takes (signRoot).

use std::sync::Arc;

use aide_identity::pb::Signed;
use aide_identity::{Signer, SoftwareKey, Trust};
use aide_proto::aide::local::v1::{
    GetLoginResponse, LogInRequest, LogInResponse, SetLoginRequest, SetLoginResponse, SetupRequest, SetupResponse,
};
use aide_proto::aide::relay::v1::{
    GetInfoRequest, GetLoginRequest, JoinKind, Joiner, LogInResponse as RelayLogIn, SetLoginRequest as RelaySetLogin,
    SetUpRequest, SignRequest, Unsigned as RelayUnsigned,
};
use buffa::{Message, MessageField, MessageName};
use connectrpc::ErrorCode;

use crate::localmachine::MachineFiles;
use crate::machinebits::{check_log_in, log_in_to, sanitize_name};
use crate::owner::{K_ACCOUNT, K_MACHINE_ONLY, Owner, err_no_local_machine};
use crate::ownmachine::hostname;
use crate::relay::{err_left, normalize_relay_url};
use crate::{Error, Result, plain};

/// A message for the server to sign (signRoot): its type and its
/// deterministic encoding, and how to tell that what came back signed is
/// it.
#[derive(Clone)]
pub(crate) struct Unsigned {
    pub typ: String,
    pub body: Vec<u8>,
    check: Check,
}

/// How Unsigned tells what came back signed: whether it is the same
/// message, signed by the owner's root.
type Check = Arc<dyn Fn(&Trust, &Signed) -> std::result::Result<bool, aide_identity::Error> + Send + Sync>;

/// What a device logs in as: its joiner, its new key, and the machine it
/// brings, if any.
type Joining = (Joiner, SoftwareKey, Option<Box<dyn MachineFiles>>);

impl Unsigned {
    pub(crate) fn of<M: Message + MessageName + PartialEq + Clone + Send + Sync + 'static>(m: &M) -> Unsigned {
        let want = m.clone();
        Unsigned {
            typ: aide_identity::message_type::<M>(),
            body: m.encode_to_vec(),
            check: Arc::new(move |t, s| t.verify_root_signed::<M>(s).map(|got| got == want)),
        }
    }
}

/// `timestamppb.Now()`.
pub(crate) fn now_ts() -> buffa_types::google::protobuf::Timestamp {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    buffa_types::google::protobuf::Timestamp {
        seconds: d.as_secs() as i64,
        nanos: d.subsec_nanos() as i32,
        ..Default::default()
    }
}

impl Owner {
    /// `Setup` sets a new server up with the setup code it printed, the
    /// account and the password it will keep, and logs this device in to
    /// it.
    pub async fn setup(self: &Arc<Self>, req: &SetupRequest) -> Result<SetupResponse> {
        let relay_url = self.login_server(&req.relay_url, &req.local_machine_name).await?;
        let (j, device, nk) = self.joiner(&req.label, &req.platform, &req.local_machine_name)?;
        let res = self
            .public_client(&relay_url)
            .set_up(SetUpRequest {
                setup_code: req.setup_code.clone(),
                account: req.account.clone(),
                password: req.password.clone(),
                joiner: MessageField::some(j.clone()),
                ..Default::default()
            })
            .await
            .map(|r| r.into_owned());
        let res = match res {
            Ok(r) => r,
            Err(e) => {
                drop(nk);
                return Err(e);
            }
        };
        let owner_id = res.owner_id.clone();
        self.logged_in(&relay_url, res, &j, device, nk, &req.local_machine_name).await?;
        Ok(SetupResponse { owner_id, ..Default::default() })
    }

    /// `LogIn` logs this device in to the owner's server: as one of the
    /// owner's devices, or, with machine_only, as a machine only.
    pub async fn log_in(self: &Arc<Self>, req: &LogInRequest) -> Result<LogInResponse> {
        if req.machine_only {
            return self.log_in_as_machine(req).await;
        }
        let relay_url = self.login_server(&req.relay_url, &req.local_machine_name).await?;
        let (j, device, nk) = self.joiner(&req.label, &req.platform, &req.local_machine_name)?;
        // Refused (a wrong password, say): the machine opened for its key
        // is let go of (dropped), or the next try finds its data directory
        // in use.
        let res = log_in_to(&self.public_client(&relay_url), &req.account, &req.password, &j).await?;
        let owner_id = res.owner_id.clone();
        self.logged_in(&relay_url, res, &j, device, nk, &req.local_machine_name).await?;
        Ok(LogInResponse { owner_id, ..Default::default() })
    }

    /// `serverOwner` is the owner of the server typed, "" if it can't be
    /// told.
    pub(crate) async fn server_owner(&self, typed: &str) -> String {
        let server = aide_base::connaddr::server(typed);
        if server.is_empty() {
            return String::new();
        }
        match self.public_client(&normalize_relay_url(&server)).get_info(GetInfoRequest::default()).await {
            Ok(info) => info.into_owned().owner_id,
            Err(_) => String::new(),
        }
    }

    /// `loginServer` checks that this device can log in, and to which
    /// server.
    async fn login_server(&self, typed: &str, local_machine: &str) -> Result<String> {
        if self.initialized() {
            return Err(Error::new(ErrorCode::AlreadyExists, "this device already belongs to an owner"));
        }
        if self.cfg.no_local_machine && !local_machine.is_empty() {
            return Err(err_no_local_machine());
        }
        let server = aide_base::connaddr::server(typed);
        if server.is_empty() {
            return Err(Error::new(ErrorCode::InvalidArgument, "which server? type its address"));
        }
        let relay_url = normalize_relay_url(&server);
        self.check_relay(&relay_url).await?;
        Ok(relay_url)
    }

    /// `joiner` is what this device logs in as: a new device key, and, for
    /// a device that runs a machine, that machine's key. A machine-only
    /// device that logs in as a device keeps its machine (and its key).
    fn joiner(&self, label: &str, platform: &str, local_machine: &str) -> Result<Joining> {
        let label = match label.trim() {
            "" => hostname(),
            l => l.to_string(),
        };
        let platform = if platform.is_empty() { go_os().to_string() } else { platform.to_string() };
        let device = SoftwareKey::generate();
        let mut j = Joiner {
            kind: JoinKind::JOIN_KIND_DEVICE.into(),
            public_key: aide_identity::marshal_public_key(&device.public()),
            label,
            platform,
            ..Default::default()
        };
        if !local_machine.is_empty() {
            j.machine_name = sanitize_name(local_machine);
        }
        j.hostname = hostname();
        let mut n = None;
        if !local_machine.is_empty() || self.machine_only() {
            if let Some(running) = self.local() {
                j.machine_public_key = running.public_key_spki();
            } else {
                let opened = self.open_local_machine()?;
                j.machine_public_key = opened.public_key_spki();
                n = Some(opened);
            }
        }
        Ok((j, device, n))
    }

    /// `loggedIn` keeps what the server signed: this device's identity
    /// and, if it asked for one, its own machine, which it then starts.
    async fn logged_in(
        self: &Arc<Self>,
        relay_url: &str,
        res: RelayLogIn,
        j: &Joiner,
        device: SoftwareKey,
        n: Option<Box<dyn MachineFiles>>,
        local_machine: &str,
    ) -> Result<()> {
        check_log_in(&res, j)?;
        let was_machine = self.machine_only();
        // The device's id among the owner's devices is its device key's.
        let chain = res.root_chain.as_option().cloned().unwrap_or_default();
        let cred = res.credential.as_option().cloned().unwrap_or_default();
        self.save_identity(&res.owner_id, relay_url, &j.public_key, &chain, device, &cred, &res.account)?;
        let Some(cert) = res.machine_cert.as_option() else {
            return Ok(());
        };
        // Logged in from here on, whatever becomes of its own machine: one
        // that does not start is logged, the status shows none, and
        // SetLocalMachine tries again (工单 #239).
        let r = if was_machine {
            // It was a machine only: its machine, now the device's own.
            let _ = self.st.set(K_MACHINE_ONLY, b"");
            self.rebind_local_machine(&chain, cert).await
        } else {
            // Closed before the machine is installed, which opens it again.
            drop(n);
            let name = if res.machine_name.is_empty() { local_machine } else { &res.machine_name };
            self.install_local_machine(cert, name).await
        };
        if let Err(e) = r {
            self.warn_err("logged in, but this device's own machine did not start", &e);
        }
        Ok(())
    }

    /// `logInAsMachine` makes this computer a machine of the owner's only:
    /// it runs the owner's tasks, but is not one of the owner's devices.
    async fn log_in_as_machine(self: &Arc<Self>, req: &LogInRequest) -> Result<LogInResponse> {
        if self.cfg.no_local_machine || self.cfg.machine.is_none() {
            return Err(err_no_local_machine());
        }
        if self.machine_only() {
            return Err(Error::new(ErrorCode::AlreadyExists, "this computer is already a machine of an owner"));
        }
        let relay_url = self.login_server(&req.relay_url, "").await?;
        let n = self.open_local_machine()?;
        let r = n.log_in(&relay_url, &req.account, &req.password, &req.label).await;
        let owner = n.owner_id();
        drop(n);
        r?;
        self.st.set(K_MACHINE_ONLY, b"1")?;
        let account = req.account.trim().to_string();
        let _ = self.st.set(K_ACCOUNT, account.as_bytes());
        self.state.lock().unwrap().account = account;
        self.start_local_machine()?;
        Ok(LogInResponse { owner_id: owner, ..Default::default() })
    }

    /// `signRoot` has the server sign msgs for this device
    /// (OwnerControl.Sign): what adding a machine or an agent, or managing
    /// one, takes.
    pub(crate) async fn sign_root(self: &Arc<Self>, msgs: &[Unsigned]) -> Result<Vec<Signed>> {
        let hook = self.sign_hook.lock().unwrap().clone();
        if let Some(h) = hook {
            return h(msgs);
        }
        let (ctl, _) = self.control().await?;
        let req = SignRequest {
            messages: msgs
                .iter()
                .map(|m| RelayUnsigned { r#type: m.typ.clone(), body: m.body.clone(), ..Default::default() })
                .collect(),
            ..Default::default()
        };
        let res = ctl.sign(req).await?.into_owned();
        if res.signed.len() != msgs.len() {
            return Err(plain(format!("the server signed {} of {}", res.signed.len(), msgs.len())));
        }
        for (sg, m) in res.signed.iter().zip(msgs) {
            let Some(trust) = self.state.lock().unwrap().trust.clone() else {
                return Err(err_left()); // it left while the server signed (工单 #239)
            };
            let same = match (m.check)(&trust, sg) {
                Ok(same) => same,
                Err(_) => {
                    // The server's key may be newer than the chain held.
                    let _ = self.latest_chain().await;
                    (m.check)(&trust, sg)
                        .map_err(|e| plain(format!("what the server signed does not check out: {e}")))?
                }
            };
            if !same {
                return Err(plain("the server signed something else"));
            }
        }
        Ok(res.signed)
    }

    /// `GetLogin` is the account, as the server keeps it.
    pub async fn get_login(self: &Arc<Self>) -> Result<GetLoginResponse> {
        self.require_init()?;
        let (ctl, _) = self.control().await?;
        let res = ctl.get_login(GetLoginRequest::default()).await?.into_owned();
        let server = {
            let s = self.state.lock().unwrap();
            s.relay_url.strip_prefix("https://").unwrap_or(&s.relay_url).to_string()
        };
        if !res.account.is_empty() && !res.convert {
            let changed = {
                let mut s = self.state.lock().unwrap();
                let changed = s.account != res.account;
                s.account = res.account.clone();
                changed
            };
            if changed {
                let _ = self.st.set(K_ACCOUNT, res.account.as_bytes());
            }
        }
        Ok(GetLoginResponse { account: res.account, server, convert: res.convert, off: res.off, ..Default::default() })
    }

    /// `SetLogin` changes the account's name or password, given the
    /// current password; a new password signs out every other device and
    /// agent that logged in. It also converts a password login from before
    /// accounts.
    pub async fn set_login(self: &Arc<Self>, req: &SetLoginRequest) -> Result<SetLoginResponse> {
        self.require_init()?;
        if req.current_password.is_empty() {
            return Err(Error::new(ErrorCode::InvalidArgument, "type the current password"));
        }
        let (ctl, _) = self.control().await?;
        let keep = {
            let s = self.state.lock().unwrap();
            s.device.as_ref().map(|d| aide_identity::key_id(&d.public())).unwrap_or_default()
        };
        let res = ctl
            .set_login(RelaySetLogin {
                current_password: req.current_password.clone(),
                account: req.account.clone(),
                new_password: req.new_password.clone(),
                off: req.off,
                device_key: keep,
                ..Default::default()
            })
            .await?
            .into_owned();
        self.state.lock().unwrap().account = res.account.clone();
        let _ = self.st.set(K_ACCOUNT, res.account.as_bytes());
        // The server's key may be new (a conversion): the longer chain.
        let _ = self.latest_chain().await;
        Ok(SetLoginResponse { signed_out: res.signed_out, ..Default::default() })
    }
}

/// Go's `runtime.GOOS`.
pub(crate) fn go_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    }
}
