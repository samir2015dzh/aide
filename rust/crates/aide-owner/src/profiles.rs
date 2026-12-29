//! `profiles.go`: `Device`, the owner role on one device, for every owner
//! it logged in to (docs/accounts.md §6). Each has a profile: a directory
//! of its own (its owner.db, device key and machine). One profile is
//! current at a time: it alone runs (its relay connection and its
//! machine), and the local API acts on it.
//!
//! Opening the profiles (and moving the one owner a device had before
//! profiles into one), the current one, listing them, closing (O1.1);
//! running the current profile, pausing and switching it, signing it out
//! and in and leaving (O1.2).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aide_base::{flock, gofile};
use aide_proto::aide::local::v1::Profile;
use tokio_util::sync::CancellationToken;

use crate::owner::{Config, K_MACHINE_DIR, Owner};
use crate::store::Store;
use crate::{Result, plain};

/// `Device`.
pub struct Device {
    pub(crate) cfg: Config,
    /// life: one stop-and-start of the profile that runs at a time, so that
    /// one starting while another waits for the stop does not leave a Run
    /// nothing stops (工单 #239 O-05).
    pub(crate) life: tokio::sync::Mutex<()>,
    /// `d.mu` and what it guards.
    pub(crate) inner: Mutex<DeviceState>,
    /// lock holds the data directory for this process.
    pub(crate) lock: Mutex<Option<flock::Lock>>,
    /// sock is the local API's endpoint, once served (ServeLocal): the CLI
    /// this device runs finds it there (localcli.go).
    pub(crate) sock: Mutex<String>,
    /// `nmu`, and the network this device is on: its addresses as last
    /// seen.
    pub(crate) addrs: Mutex<String>,
}

/// What `d.mu` guards.
#[derive(Default)]
pub(crate) struct DeviceState {
    pub profiles: HashMap<String, Arc<Owner>>,
    pub current: String,
    /// run: the device's run, while it runs (`runCtx`), and an id telling
    /// runs apart (Go compares the contexts).
    pub run: Option<tokio_util::sync::CancellationToken>,
    pub run_id: u64,
    /// stop_run and run_done: stopping the current profile's run, and its
    /// end.
    pub stop_run: Option<tokio_util::sync::CancellationToken>,
    pub run_done: Option<tokio::task::JoinHandle<()>>,
}

impl Device {
    /// `Open`: opens the device's profiles under cfg.data_dir, and an
    /// empty one to set up when there is none.
    pub fn open(cfg: Config) -> Result<Arc<Device>> {
        let lock = flock::acquire(&cfg.data_dir).map_err(plain)?;
        let d = Arc::new(Device {
            cfg,
            life: Default::default(),
            inner: Mutex::new(DeviceState::default()),
            lock: Mutex::new(Some(lock)),
            sock: Mutex::new(String::new()),
            addrs: Mutex::new(local_addresses()),
        });
        match d.open_all() {
            Ok(()) => Ok(d),
            Err(e) => {
                d.close();
                Err(e)
            }
        }
    }

    fn open_all(self: &Arc<Self>) -> Result<()> {
        self.migrate().map_err(|e| plain(format!("moving the owner into a profile: {}", crate::text(&e))))?;
        let mut names = Vec::new();
        match std::fs::read_dir(self.profiles_dir()) {
            Ok(rd) => {
                for e in rd {
                    let e = e.map_err(plain)?;
                    // os.ReadDir's DirEntry.IsDir: the entry itself, a link
                    // not followed.
                    if e.file_type().map_err(plain)?.is_dir() {
                        names.push(e.file_name().to_string_lossy().into_owned());
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(plain(gofile::path_error("open", &self.profiles_dir(), e))),
        }
        // os.ReadDir: sorted by name.
        names.sort();
        for name in names {
            let o = self.open_profile(&name)?;
            self.inner.lock().unwrap().profiles.insert(name, o);
        }
        let cur = std::fs::read(self.current_file()).unwrap_or_default();
        let cur = String::from_utf8_lossy(&cur).trim().to_string();
        let mut g = self.inner.lock().unwrap();
        g.current = cur;
        if !g.profiles.contains_key(&g.current) {
            let id = self.empty_profile(&mut g)?;
            self.set_current(&mut g, &id)?;
        }
        Ok(())
    }

    /// `migrate`: moves the one owner a device had before profiles
    /// (owner.db and keys at the top of the data directory) into a profile
    /// of its own, made current. Its machine stays where it was, beside the
    /// data directory, since the git metadata of its worktrees names that
    /// path: the profile records it (K_MACHINE_DIR).
    fn migrate(&self) -> Result<()> {
        let top = &self.cfg.data_dir;
        if std::fs::metadata(top.join("owner.db")).is_err() {
            return Ok(());
        }
        let id = crate::ulid::make();
        let dir = self.profiles_dir().join(&id);
        gofile::mkdir_all(&dir, 0o700).map_err(plain)?;
        // owner.db last: it marks what is left to move.
        for name in ["keys", "owner.db-wal", "owner.db-shm", "owner.db"] {
            let (from, to) = (top.join(name), dir.join(name));
            if let Err(e) = gofile::rename(&from, &to)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(plain(e));
            }
        }
        let machine_dir = gofile::dir(top).join("machine");
        if std::fs::metadata(&machine_dir).is_ok() {
            let st = Store::open(&dir.join("owner.db"))?;
            let r = st.set(K_MACHINE_DIR, machine_dir.to_string_lossy().as_bytes());
            st.close();
            r?;
        }
        (self.cfg.log)(
            "INFO",
            "moved the owner into a profile",
            &[("profile", id.clone()), ("machine", machine_dir.to_string_lossy().into_owned())],
        );
        write_file(&self.current_file(), id.as_bytes())
    }

    pub(crate) fn profiles_dir(&self) -> PathBuf {
        self.cfg.data_dir.join("profiles")
    }

    pub(crate) fn current_file(&self) -> PathBuf {
        self.cfg.data_dir.join("current")
    }

    /// `openProfile`: the profile id, opened.
    pub(crate) fn open_profile(self: &Arc<Self>, id: &str) -> Result<Arc<Owner>> {
        let mut cfg = self.cfg.clone();
        cfg.data_dir = self.profiles_dir().join(id);
        let o = Owner::open_profile(cfg)?;
        let d = Arc::downgrade(self);
        let _ = o.on_erase.set(Box::new(move |o, erase_id, by| {
            if let Some(d) = d.upgrade() {
                d.erased_by(o, erase_id, by);
            }
        }));
        Ok(o)
    }

    /// `emptyProfile`: a profile that is not set up, opening a new one when
    /// there is none. The caller holds `inner`, or owns the device alone.
    pub(crate) fn empty_profile(self: &Arc<Self>, g: &mut DeviceState) -> Result<String> {
        for id in ids(g) {
            let o = &g.profiles[&id];
            if !o.initialized() && !o.machine_only() {
                return Ok(id);
            }
        }
        let id = crate::ulid::make();
        let o = self.open_profile(&id)?;
        g.profiles.insert(id.clone(), o);
        Ok(id)
    }

    /// `setCurrent`.
    pub(crate) fn set_current(&self, g: &mut DeviceState, id: &str) -> Result<()> {
        write_file(&self.current_file(), id.as_bytes())?;
        g.current = id.to_string();
        Ok(())
    }

    /// `owner`: the current profile.
    /// The sessions a restart would stop: its own machine's, while it runs
    /// one.
    pub fn busy(&self) -> usize {
        self.owner().local().map_or(0, |n| n.busy())
    }

    pub fn owner(&self) -> Arc<Owner> {
        let g = self.inner.lock().unwrap();
        g.profiles[&g.current].clone()
    }

    /// The current profile's id.
    pub fn current(&self) -> String {
        self.inner.lock().unwrap().current.clone()
    }

    /// `Close`: lets go of the data directory: the profiles' databases and
    /// the locks. aided exits instead; tests and the phone's core close.
    pub fn close(&self) {
        let g = self.inner.lock().unwrap();
        for o in g.profiles.values() {
            o.close();
        }
        if let Some(l) = self.lock.lock().unwrap().take() {
            l.release();
        }
    }

    /// `ListProfiles`: the profiles that are set up, and the current one.
    pub fn list_profiles(&self) -> Vec<Profile> {
        let (list, cur) = {
            let g = self.inner.lock().unwrap();
            (ids(&g).into_iter().map(|id| (g.profiles[&id].clone(), id)).collect::<Vec<_>>(), g.current.clone())
        };
        let mut out = Vec::new();
        for (o, id) in list {
            let (initialized, mut owner_id, mut relay_url, account, signed_out) = {
                let s = o.state.lock().unwrap();
                (!s.owner_id.is_empty(), s.owner_id.clone(), s.relay_url.clone(), s.account.clone(), s.signed_out)
            };
            // Status: MachineOnly only of a profile not set up, with the
            // owner and relay of its machine (machineOnlyStatus).
            let machine_only = !initialized && o.machine_only();
            if machine_only && let Some(n) = o.local() {
                (owner_id, relay_url) = (n.owner_id(), n.relay_url());
            }
            if !initialized && !machine_only && id != cur {
                continue;
            }
            out.push(Profile {
                current: id == cur,
                id,
                owner_id,
                relay_url,
                account,
                signed_out,
                machine_only,
                ..Default::default()
            });
        }
        out
    }

    /// `checkNewOwner`: refuses logging in to an owner another profile
    /// already belongs to.
    pub(crate) fn check_new_owner(&self, owner_id: &str) -> Result<()> {
        let g = self.inner.lock().unwrap();
        for (id, o) in &g.profiles {
            if *id == g.current {
                continue;
            }
            let s = o.state.lock().unwrap();
            if !s.owner_id.is_empty() && s.owner_id == owner_id {
                return Err(crate::Error::new(
                    connectrpc::ErrorCode::AlreadyExists,
                    "this device already has this account; switch to it",
                ));
            }
        }
        Ok(())
    }
}

impl Device {
    /// `Run` runs the current profile until ctx is cancelled, and the one
    /// current after a switch.
    pub async fn run(self: &Arc<Self>, ctx: CancellationToken) {
        let id = crate::relay::next_id();
        {
            let _life = self.life.lock().await;
            self.stop().await;
            let mut g = self.inner.lock().unwrap();
            g.run = Some(ctx.clone());
            g.run_id = id;
            Self::start_locked(&mut g);
        }
        self.path_changed();
        ctx.cancelled().await;
        let _life = self.life.lock().await;
        let same = {
            let mut g = self.inner.lock().unwrap();
            let same = g.run_id == id;
            if same {
                g.run = None;
                g.run_id = 0;
            }
            same
        };
        if same {
            self.stop().await;
        }
    }

    /// `startLocked` starts the current profile when the device runs.
    /// Callers hold `inner`, and stopped the profile that ran before.
    pub(crate) fn start_locked(g: &mut DeviceState) {
        let Some(run) = g.run.as_ref().filter(|r| !r.is_cancelled()) else {
            return;
        };
        let ctx = run.child_token();
        let o = g.profiles[&g.current].clone();
        // It connects again, from now (工单 #239 O-03).
        o.state.lock().unwrap().stopped = false;
        let c = ctx.clone();
        g.run_done = Some(tokio::spawn(async move { o.run(c).await }));
        g.stop_run = Some(ctx);
    }

    /// `stop` stops the profile that runs, and waits until it did. Callers
    /// hold `life`.
    pub(crate) async fn stop(&self) {
        let (cancel, done) = {
            let mut g = self.inner.lock().unwrap();
            (g.stop_run.take(), g.run_done.take())
        };
        if let Some(c) = cancel {
            c.cancel();
            if let Some(d) = done {
                let _ = d.await;
            }
        }
    }

    /// `Pause` stops what keeps the current profile's world current, its
    /// replica's sources, keeping what they hold, and keeps its relay
    /// connection to be tried again (connectOrKeep): the iPhone app left
    /// the front and is about to be suspended. Run, the next watch or list
    /// start them again; Run, stopped after Pause, leaves the connection
    /// open.
    pub fn pause(&self) {
        let o = self.owner();
        o.rep.pause();
        o.keep_relay();
    }

    /// `Reconnect` drops the current profile's relay connection and follows
    /// its machines again from what it holds: the network changed, and the
    /// connections made on the old one may be dead without anything
    /// noticing.
    pub fn reconnect(&self) {
        *self.addrs.lock().unwrap() = local_addresses();
        self.owner().reconnect();
    }

    /// `PathChanged` is Reconnect when this device's addresses are not the
    /// ones last seen: the system says something about the network
    /// changed, which need not be the interfaces (an interface that kept
    /// its name on another network, an address that came later).
    pub fn path_changed(&self) {
        let now = local_addresses();
        let same = {
            let mut a = self.addrs.lock().unwrap();
            let same = *a == now;
            *a = now;
            same
        };
        if !same {
            self.owner().reconnect();
        }
    }

    /// `restart` runs the current profile again, as it now is (signed in
    /// or out).
    async fn restart(&self) {
        let _life = self.life.lock().await;
        self.stop().await;
        Self::start_locked(&mut self.inner.lock().unwrap());
    }

    /// `switchTo` makes the profile id current.
    async fn switch_to(&self, id: &str) -> Result<()> {
        let _life = self.life.lock().await;
        if self.inner.lock().unwrap().current == id {
            return Ok(());
        }
        self.stop().await;
        let mut g = self.inner.lock().unwrap();
        let r = self.set_current(&mut g, id);
        Self::start_locked(&mut g);
        r
    }

    /// `SwitchProfile` makes a profile that is set up current.
    pub async fn switch_profile(&self, id: &str) -> Result<()> {
        let o = self.inner.lock().unwrap().profiles.get(id).cloned();
        match o {
            Some(o) if o.initialized() || o.machine_only() => self.switch_to(id).await,
            _ => Err(crate::Error::new(connectrpc::ErrorCode::NotFound, "no such account on this device")),
        }
    }

    /// `AddProfile` makes an empty profile current, to set up or join an
    /// owner.
    pub async fn add_profile(self: &Arc<Self>) -> Result<String> {
        let id = {
            let mut g = self.inner.lock().unwrap();
            self.empty_profile(&mut g)?
        };
        self.switch_to(&id).await?;
        Ok(id)
    }

    /// `SignOut` signs the current profile out.
    pub async fn sign_out(&self) -> Result<()> {
        self.owner().sign_out().await?;
        self.restart().await;
        Ok(())
    }

    /// `SignIn` signs the current profile in again.
    pub async fn sign_in(&self, req: &aide_proto::aide::local::v1::SignInRequest) -> Result<()> {
        self.owner().sign_in(req).await?;
        self.restart().await;
        Ok(())
    }

    /// `Leave` forgets the current profile's owner, with the profile
    /// stopped so that its machine is not starting while it is retired. A
    /// machine only leaves while it runs: its machine asks the relay to
    /// remove it.
    pub async fn leave(&self) -> Result<()> {
        let o = self.owner();
        if !o.initialized() {
            return o.leave().await;
        }
        let _life = self.life.lock().await;
        self.stop().await;
        let r = o.leave().await;
        Self::start_locked(&mut self.inner.lock().unwrap());
        r
    }
}

/// `ids`: the profiles oldest first (their ids are ULIDs).
pub(crate) fn ids(g: &DeviceState) -> Vec<String> {
    let mut ids: Vec<String> = g.profiles.keys().cloned().collect();
    ids.sort();
    ids
}

/// `os.WriteFile(path, b, 0o600)`.
fn write_file(path: &std::path::Path, b: &[u8]) -> Result<()> {
    gofile::write_file(path, b, 0o600).map_err(plain)
}

/// `localAddresses`: the addresses this device has on its networks, but
/// for those that say nothing of which network it is on (loopback,
/// link-local), in one string to compare.
pub(crate) fn local_addresses() -> String {
    let mut out: Vec<String> = aide_base::netif::interface_addrs()
        .into_iter()
        .filter(|(name, ip)| {
            aide_base::netif::usable_interface(name)
                && is_global_unicast(*ip)
                && aide_base::netif::usable_interface_ip(*ip)
        })
        .map(|(_, ip)| go_ip(ip))
        .collect();
    out.sort();
    out.join(",")
}

/// `net.IP.IsGlobalUnicast`.
fn is_global_unicast(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(a) => {
            !(a.is_unspecified() || a.is_loopback() || a.is_multicast() || a.is_broadcast() || a.is_link_local())
        }
        IpAddr::V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return is_global_unicast(IpAddr::V4(v4));
            }
            let o = a.octets();
            !(a.is_unspecified() || a.is_loopback() || a.is_multicast() || (o[0] == 0xfe && o[1] & 0xc0 == 0x80))
        }
    }
}

/// `net.IP.String`: an IPv4 address (mapped too) in dots.
fn go_ip(ip: std::net::IpAddr) -> String {
    match ip {
        std::net::IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => a.to_string(),
        },
        v4 => v4.to_string(),
    }
}
