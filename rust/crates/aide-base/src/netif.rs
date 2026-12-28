//! `internal/netif`: the network interfaces and addresses whose change
//! means the computer moved to another network (the owner's devices
//! reconnect then).

use std::net::IpAddr;

/// `UsableInterface`: an interface that carries the computer's traffic:
/// not Apple's peer-to-peer links, tunnels and bridges, nor a virtual
/// machine's or container's, nor a phone's second cellular context.
pub fn usable_interface(name: &str) -> bool {
    const SKIP: &[&str] = &[
        "awdl", "llw", "anpi", "anri", "ap", "nan", "gif", "stf", "ipsec", "bridge", "vnic", "vmnet", "vboxnet",
        "vmenet", "virbr", "docker",
    ];
    if SKIP.iter().any(|p| name.starts_with(p)) {
        return false;
    }
    !(name.starts_with("pdp_ip") && name != "pdp_ip0")
}

/// `UsableInterfaceIP`: an address another network gives: not link-local,
/// not the benchmark range VPNs and proxies use (198.18.0.0/15), and, for
/// IPv6, not a unique local one.
pub fn usable_interface_ip(ip: IpAddr) -> bool {
    // Go's To4: IPv4, or IPv4 mapped into IPv6.
    let v4 = match ip {
        IpAddr::V4(a) => Some(a),
        IpAddr::V6(a) => a.to_ipv4_mapped(),
    };
    if let Some(a) = v4 {
        let o = a.octets();
        // IsLinkLocalUnicast, IsLinkLocalMulticast.
        if o[0] == 169 && o[1] == 254 || o[0] == 224 && o[1] == 0 && o[2] == 0 {
            return false;
        }
        return !(o[0] == 198 && (o[1] == 18 || o[1] == 19));
    }
    let IpAddr::V6(a) = ip else { unreachable!() };
    let o = a.octets();
    let link_local_unicast = o[0] == 0xfe && o[1] & 0xc0 == 0x80;
    let link_local_multicast = o[0] == 0xff && o[1] & 0x0f == 0x02;
    let private = o[0] & 0xfe == 0xfc;
    !(link_local_unicast || link_local_multicast || private)
}
