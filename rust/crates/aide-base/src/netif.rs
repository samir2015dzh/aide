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

/// The addresses of the interfaces that are up, each with its interface's
/// name.
#[cfg(unix)]
pub fn interface_addrs() -> Vec<(String, IpAddr)> {
    let mut out = Vec::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills head with a list freed by freeifaddrs below;
    // each entry is read only while the list lives.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut p = head;
        while !p.is_null() {
            let ifa = &*p;
            p = ifa.ifa_next;
            if ifa.ifa_flags & libc::IFF_UP as u32 == 0 || ifa.ifa_addr.is_null() {
                continue;
            }
            let name = std::ffi::CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
            match (*ifa.ifa_addr).sa_family as i32 {
                libc::AF_INET => {
                    let a = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    out.push((name, IpAddr::from(u32::from_be(a.sin_addr.s_addr).to_be_bytes())));
                }
                libc::AF_INET6 => {
                    let a = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                    out.push((name, IpAddr::from(a.sin6_addr.s6_addr)));
                }
                _ => {}
            }
        }
        libc::freeifaddrs(head);
    }
    out
}

/// The addresses of the interfaces that are up, each with its interface's
/// name (Go names them by their friendly name).
#[cfg(windows)]
pub fn interface_addrs() -> Vec<(String, IpAddr)> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_INCLUDE_PREFIX, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6};

    let mut out = Vec::new();
    let mut size: u32 = 15_000;
    let mut buf: Vec<u64> = Vec::new();
    // SAFETY: the buffer is sized as GetAdaptersAddresses asks, aligned
    // for its structures, and read only while it lives.
    unsafe {
        loop {
            buf.resize((size as usize).div_ceil(8), 0);
            let r = GetAdaptersAddresses(
                AF_UNSPEC as u32,
                GAA_FLAG_INCLUDE_PREFIX,
                std::ptr::null(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut size,
            );
            if r == ERROR_BUFFER_OVERFLOW {
                continue;
            }
            if r != NO_ERROR {
                return out;
            }
            break;
        }
        let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !a.is_null() {
            let ad = &*a;
            a = ad.Next;
            if ad.OperStatus != IfOperStatusUp {
                continue;
            }
            let mut n = 0;
            while *ad.FriendlyName.add(n) != 0 {
                n += 1;
            }
            let name = String::from_utf16_lossy(std::slice::from_raw_parts(ad.FriendlyName, n));
            let mut u = ad.FirstUnicastAddress;
            while !u.is_null() {
                let sa = (*u).Address.lpSockaddr;
                u = (*u).Next;
                if sa.is_null() {
                    continue;
                }
                match (*sa).sa_family {
                    AF_INET => {
                        let s = &*(sa as *const SOCKADDR_IN);
                        out.push((name.clone(), IpAddr::from(s.sin_addr.S_un.S_addr.to_ne_bytes())));
                    }
                    AF_INET6 => {
                        let s = &*(sa as *const SOCKADDR_IN6);
                        out.push((name.clone(), IpAddr::from(s.sin6_addr.u.Byte)));
                    }
                    _ => {}
                }
            }
        }
    }
    out
}
