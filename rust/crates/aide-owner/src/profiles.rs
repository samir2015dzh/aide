//! `profiles.go`: `Device`, the owner role on one device, for every owner
//! it logged in to (docs/accounts.md §6). Each has a profile: a directory
//! of its own (its owner.db, device key and machine). One profile is
//! current at a time: it alone runs (its relay connection and its
//! machine), and the local API acts on it.
//!
//! Here: opening the profiles (and moving the one owner a device had before
//! profiles into one), the current one, listing them, closing. Running the
//! current profile and switching are in O1.2, with the relay connection.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aide_base::{flock, gofile};
use aide_proto::aide::local::v1::Profile;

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
    /// run: the device's run, while it runs (`runCtx`).
    pub run: Option<tokio_util::sync::CancellationToken>,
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
    let mut out: Vec<String> = crate::proc::interface_addrs()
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
