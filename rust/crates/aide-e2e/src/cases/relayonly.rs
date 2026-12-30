use aide_e2e::*;

/// The owner's device and a second machine on the same network (here the
/// same host, which any address reaches) find each other through the
/// self-hosted relay only (工单 #252). The machine announces no address of
/// its own and listens on none (only loopback, for its metrics); the owner's
/// device reaches it while the relay is up, not at all while it is down, and
/// again once it is back.
pub fn TestMachinesOnlyThroughRelay(t: &T) {
    let (w, vps) = OwnerMac::far_with_vps(t, millis(0));
    let machines = w.app().list_machines(Default::default()).or_fatal(t, "machines").machines;
    for m in &machines {
        if !m.status.direct_addrs.is_empty() {
            fatal!(t, "{} announces addresses to dial it by: {:?}", m.machine_name, m.status.direct_addrs);
        }
    }
    #[cfg(target_os = "linux")]
    for p in [vps.proc(), w.owner()] {
        let open = tcp_listeners(t, p.pid());
        if !open.is_empty() {
            fatal!(t, "{} listens on the network: {open:?}", p.name());
        }
    }
    let add_project = |id: &str, limit| {
        let repo = git_repo(t, &[("README.md", &format!("# {id}\n"))]);
        w.app().within(limit).new_project(&vps.id, id, &repo)
    };
    // Each tunnel vps-1 serves is one the relay spliced (the owner's device
    // reaches its own machine in process, not by a tunnel).
    let through_relay = |when: &str| {
        eventually(t, secs(30), &format!("vps-1's tunnels all through the relay, {when}"), || {
            let at = metric(t, &vps.debug, "aide_machine_tunnels_active");
            at > 0 && metric(t, &w.relay_debug, "aide_relay_tunnels_active") >= at
        });
    };

    add_project("up", secs(30)).or_fatal(t, "vps-1 through the relay");
    through_relay("the relay up");

    // The relay down: vps-1 is out of reach, though it runs on the same
    // host as the owner's device.
    w.relay().stop();
    if add_project("down", secs(10)).is_ok() {
        t.fatal("the owner reached vps-1 with the relay down");
    }

    // The relay back: vps-1 is reached through it again.
    w.start_relay();
    eventually(t, MINUTE, "vps-1 through the relay again", || add_project("back", secs(10)).is_ok());
    through_relay("the relay back");
}

/// The TCP addresses process pid listens on other than loopback ones, as
/// /proc has them.
#[cfg(target_os = "linux")]
fn tcp_listeners(t: &T, pid: u32) -> Vec<String> {
    let fds = std::fs::read_dir(format!("/proc/{pid}/fd")).or_fatal(t, "its open files");
    let links = fds.flatten().filter_map(|fd| std::fs::read_link(fd.path()).ok());
    let inodes: Vec<String> =
        links.filter_map(|l| Some(l.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?.to_string())).collect();
    let mut open = vec![];
    for table in ["tcp", "tcp6"] {
        // No tcp6 where IPv6 is off.
        let all = std::fs::read_to_string(format!("/proc/{pid}/net/{table}")).unwrap_or_default();
        for line in all.lines().skip(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            // 0A: LISTEN. The address is hex, each 32-bit word of it
            // little-endian: 127.0.0.1 is 0100007F.
            if f.len() < 10 || f[3] != "0A" || !inodes.iter().any(|i| i == f[9]) {
                continue;
            }
            let host = f[1].split(':').next().unwrap_or("");
            let v4 = host.strip_prefix("0000000000000000FFFF0000").unwrap_or(host);
            let loopback = (v4.len() == 8 && v4.ends_with("7F")) || host == "00000000000000000000000001000000";
            if !loopback {
                open.push(format!("{} ({table})", f[1]));
            }
        }
    }
    open
}
