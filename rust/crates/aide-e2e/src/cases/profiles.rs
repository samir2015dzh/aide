use std::sync::Arc;

use aide_e2e::*;

/// A Mac's aided as its app runs it, its data and socket in one place.
struct Mac<'a> {
    t: &'a T,
    name: &'a str,
    data: String,
    sock: String,
}

impl<'a> Mac<'a> {
    fn new(t: &'a T, name: &'a str) -> Mac<'a> {
        let sock = join(&[&program::short_temp(t), "m.sock"]);
        Mac { t, name, data: join(&[&t.temp_dir(), name]), sock }
    }

    /// Starts it (again): the process, and its local API.
    #[track_caller]
    fn run(&self) -> (Arc<Proc>, Local) {
        let args = ["run", "--owner", "--data-dir", &self.data, "--socket", &self.sock];
        let aided = program(&bin_dir(self.t), "aided");
        let p = start(self.t, self.name, &["AIDE_FAKE_PROVIDERS=1"], &aided, &args);
        p.told_on_failure(self.t);
        (p, Local::connect(self.t, &self.sock))
    }
}

/// Sets relay up from app, as account, this Mac also its machine; the
/// owner's id.
#[track_caller]
fn set_up(t: &T, app: &Local, relay: &RelayServer, account: &str, machine: &str) -> String {
    let req = lv1::SetupRequest {
        relay_url: relay.url.clone(),
        setup_code: relay.setup_code(),
        account: account.into(),
        password: PASSWORD.into(),
        label: "mac".into(),
        platform: "macos".into(),
        local_machine_name: machine.into(),
        ..Default::default()
    };
    app.setup(req).or_fatal(t, format_args!("set up {account}")).owner_id
}

/// One Mac belongs to two owners, each on its own server, with a profile for
/// each (docs/accounts.md §6). It switches between them, each with its own
/// machine; it signs out and back in without another device; and, signed out,
/// it is signed out for good by another device of that owner, learns so when
/// it signs in, and leaves.
pub fn TestAccountsOnOneDevice(t: &T) {
    let (relay_a, relay_b) = (RelayServer::start(t), RelayServer::start(t));
    let mac = Mac::new(t, "mac");
    let (mac_proc, app) = mac.run();
    let profiles = |app: &Local| app.list_profiles(Default::default()).or_fatal(t, "profiles").profiles;
    let online = |app: &Local, name: &str, what: &str| {
        eventually(t, secs(30), what, || app.online(name));
    };
    let log_in_to_a = |app: &Local, label: &str, platform: &str| {
        app.log_in(lv1::LogInRequest {
            relay_url: relay_a.url.clone(),
            account: "a@example.com".into(),
            password: PASSWORD.into(),
            label: label.into(),
            platform: platform.into(),
            ..Default::default()
        })
    };
    let switch = |app: &Local, id: &str| {
        let req = lv1::SwitchProfileRequest { id: id.into(), ..Default::default() };
        app.switch_profile(req).or_fatal(t, "switch the profile");
    };

    // Account A, with this Mac as its machine.
    let owner_a = set_up(t, &app, &relay_a, "a@example.com", "mac-a");
    online(&app, "mac-a", "mac-a online");
    let device_a = app.status(t).device_key_id;

    // Account B, added: a new profile with its own key and its own machine.
    let added = app.add_profile(Default::default()).or_fatal(t, "add a profile").id;
    let st = app.status(t);
    if st.initialized || st.local_machine_enabled {
        fatal!(t, "an added profile is not empty: {st:?}");
    }
    let owner_b = set_up(t, &app, &relay_b, "b@example.com", "mac-b");
    let st = app.status(t);
    if st.owner_id != owner_b
        || st.device_key_id.is_empty()
        || st.device_key_id == device_a
        || st.account != "b@example.com"
    {
        fatal!(t, "status of B: {st:?}");
    }
    online(&app, "mac-b", "mac-b online");
    let ms = app.list_machines(Default::default()).or_fatal(t, "machines").machines;
    if ms.len() != 1 {
        fatal!(t, "B sees machines that are not its own: {ms:?}");
    }
    let ps = profiles(&app);
    if ps.len() != 2
        || (ps[0].owner_id.as_str(), ps[0].current, ps[0].account.as_str()) != (&owner_a, false, "a@example.com")
        || (&ps[1].id, &ps[1].owner_id, ps[1].current) != (&added, &owner_b, true)
    {
        fatal!(t, "profiles: {ps:?}");
    }
    let (id_a, id_b) = (ps[0].id.as_str(), ps[1].id.as_str());

    // Logging in to an owner this Mac already has is refused; the empty
    // profile that asked is not listed once another is current.
    app.add_profile(Default::default()).or_fatal(t, "add a profile");
    refused(t, "logging in to A again", log_in_to_a(&app, "mac", ""), ErrorCode::AlreadyExists, "");

    // Switching: A is back with its own machine; B's stops.
    switch(&app, id_a);
    let ps = profiles(&app);
    if ps.len() != 2 {
        fatal!(t, "the empty profile is listed: {ps:?}");
    }
    let st = app.status(t);
    if st.owner_id != owner_a {
        fatal!(t, "status after switching to A: {st:?}");
    }
    eventually(t, secs(30), "mac-a online again", || {
        app.online("mac-a") && app.status(t).local_machine_name == "mac-a"
    });

    // A second Mac logs in to A.
    let mac2 = Mac::new(t, "mac2");
    let (_, app2) = mac2.run();
    log_in_to_a(&app2, "mac2", "macos").or_fatal(t, "log mac2 in to A");
    online(&app2, "mac-a", "mac2 sees mac-a online");

    // Signing out keeps the keys but stops everything: no relay connection,
    // no machine, no calls that need the owner.
    app.sign_out(Default::default()).or_fatal(t, "sign out");
    let st = app.status(t);
    if !st.signed_out || !st.initialized || st.local_machine_enabled || st.relay_connected {
        fatal!(t, "status after signing out: {st:?}");
    }
    let ms = app.list_machines(Default::default());
    refused(t, "listing machines signed out", ms, ErrorCode::FailedPrecondition, "");
    eventually(t, secs(30), "mac2 sees mac-a offline", || !app2.online("mac-a"));
    // Signed out survives a restart.
    mac_proc.stop();
    let (mac_proc, app) = mac.run();
    let st = app.status(t);
    if !st.signed_out || st.owner_id != owner_a {
        fatal!(t, "status after a restart: {st:?}");
    }

    // Signing in again needs no other device (a self-hosted relay: no
    // browser sign-in either).
    app.sign_in(Default::default()).or_fatal(t, "sign in");
    let st = app.status(t);
    if st.signed_out || st.removed {
        fatal!(t, "status after signing in: {st:?}");
    }
    online(&app2, "mac-a", "mac2 sees mac-a online after signing in");

    // Signed out, the Mac is signed out for good from mac2: signing in, it
    // learns so, and leaves A. B is untouched.
    app.sign_out(Default::default()).or_fatal(t, "sign out");
    let req = lv1::RemoveDeviceRequest { key_id: device_a, ..Default::default() };
    app2.remove_device(req).or_fatal(t, "remove the Mac");
    app.sign_in(Default::default()).or_fatal(t, "sign in");
    eventually(t, secs(30), "the Mac learns it was signed out", || app.status(t).removed);
    app.leave(Default::default()).or_fatal(t, "leave A");
    let ps = profiles(&app);
    if ps.len() != 2
        || (ps[0].id.as_str(), ps[0].owner_id.as_str(), ps[0].current) != (id_a, "", true)
        || ps[1].id != id_b
    {
        fatal!(t, "profiles after leaving A: {ps:?}");
    }
    switch(&app, id_b);
    online(&app, "mac-b", "mac-b online after switching back");

    // The current profile survives a restart.
    mac_proc.stop();
    let (_, app) = mac.run();
    let st = app.status(t);
    if st.owner_id != owner_b || st.signed_out {
        fatal!(t, "status after a restart: {st:?}");
    }
    online(&app, "mac-b", "mac-b online after a restart");
}

/// A Mac set up before profiles (owner.db and keys at the top of the owner
/// directory, its machine beside it) keeps its owner and its machine: aided
/// moves the owner into a profile, and the machine, whose worktrees name its
/// path, stays where it is.
pub fn TestOwnerFromBeforeProfiles(t: &T) {
    let relay = RelayServer::start(t);
    let mac = Mac::new(t, "mac");
    let (p, app) = mac.run();
    let owner = set_up(t, &app, &relay, ACCOUNT, "mac");
    let before = app.status(t);
    if before.local_machine_id.is_empty() {
        fatal!(t, "status: {before:?}");
    }
    p.stop();

    // The layout from before profiles.
    let top = join(&[&mac.data, "owner"]);
    let current = read(t, &join(&[&top, "current"]));
    let profile = join(&[&top, "profiles", &current]);
    let moves = [
        ("owner.db", "owner/owner.db"),
        ("owner.db-wal", "owner/owner.db-wal"),
        ("owner.db-shm", "owner/owner.db-shm"),
        ("keys", "owner/keys"),
        ("machine", "machine"),
    ];
    for (from, to) in moves {
        let from = join(&[&profile, from]);
        if exists(&from) {
            std::fs::rename(&from, join(&[&mac.data, to])).or_fatal(t, from);
        }
    }
    let _ = std::fs::remove_dir_all(join(&[&top, "profiles"]));
    let _ = std::fs::remove_file(join(&[&top, "current"]));

    let (_, app) = mac.run();
    let st = app.status(t);
    if st.owner_id != owner || st.device_key_id != before.device_key_id || st.signed_out {
        fatal!(t, "status after moving: {st:?}");
    }
    eventually(t, secs(30), "its machine online, under the same id", || {
        app.machine(&before.local_machine_id).is_some_and(|m| m.online)
    });
    if exists(&join(&[&top, "owner.db"])) {
        t.fatal("owner.db left at the top");
    }
    if !exists(&join(&[&mac.data, "machine", "aided.db"])) {
        t.fatal("the machine moved");
    }
    let ps = app.list_profiles(Default::default()).or_fatal(t, "profiles").profiles;
    if ps.len() != 1 || ps[0].owner_id != owner || !ps[0].current {
        fatal!(t, "profiles: {ps:?}");
    }
}
