//! Local network interface discovery for LAN sessions and for selecting a safe bind address.
//! The embedded server is *never* bound to "all interfaces" (0.0.0.0 / ::): the host picks a
//! concrete Tailscale or LAN address, which the runtime enforces.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LocalInterface {
    pub name: String,
    pub ip: IpAddr,
    /// True for Tailscale CGNAT addresses (100.64.0.0/10) or Tailscale IPv6 (fd7a:115c:a1e0::/48).
    pub is_tailscale: bool,
    pub is_loopback: bool,
    pub is_private_lan: bool,
}

/// Enumerate non-loopback IPv4/IPv6 interface addresses.
pub fn list_interfaces() -> Vec<LocalInterface> {
    let mut out = Vec::new();
    if let Ok(addrs) = if_addrs::get_if_addrs() {
        for a in addrs {
            let ip = a.ip();
            if ip.is_loopback() {
                continue;
            }
            // Link-local IPv6 requires a scope id and is not usable for our bind address.
            if let IpAddr::V6(v6) = ip {
                if (v6.segments()[0] & 0xffc0) == 0xfe80 {
                    continue;
                }
            }
            out.push(LocalInterface {
                name: a.name.clone(),
                ip,
                is_tailscale: is_tailscale_ip(ip),
                is_loopback: false,
                is_private_lan: is_private_lan_ip(ip),
            });
        }
    }
    out.sort_by(|a, b| b.is_tailscale.cmp(&a.is_tailscale).then(a.ip.to_string().cmp(&b.ip.to_string())));
    out
}

/// Tailscale IPv4 range is 100.64.0.0/10; Tailscale IPv6 range commonly uses fd7a:115c:a1e0::/48.
pub fn is_tailscale_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (64..=127).contains(&o[1])
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

/// Private-range LAN address (RFC1918) or IPv6 ULA (fc00::/7).
pub fn is_private_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 10 || (o[0] == 172 && (16..=31).contains(&o[1])) || (o[0] == 192 && o[1] == 168)
        }
        IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00) == 0xfc00,
    }
}

pub fn tailscale_interfaces() -> Vec<LocalInterface> {
    list_interfaces().into_iter().filter(|i| i.is_tailscale).collect()
}

/// True for virtual bridge/container interfaces (docker0, br-…, veth…, virbr…) that are
/// usually not reachable from other devices on the real LAN.
fn is_virtual_bridge_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.starts_with("docker") || n.starts_with("br-") || n.starts_with("veth") || n.starts_with("virbr") || n.starts_with("podman") || n.starts_with("cni") || n.starts_with("flannel")
}

/// Private LAN interfaces, with real (physical / Wi-Fi) interfaces listed before virtual bridges
/// so the automatic bind choice prefers the address other devices on the LAN can actually reach.
pub fn lan_interfaces() -> Vec<LocalInterface> {
    let mut v: Vec<LocalInterface> = list_interfaces().into_iter().filter(|i| i.is_private_lan && !i.is_tailscale).collect();
    v.sort_by_key(|i| (is_virtual_bridge_name(&i.name), i.name.clone()));
    v
}

/// Guard used before binding the embedded server: refuse wildcard / public addresses.
pub fn is_allowed_bind_ip(ip: IpAddr) -> bool {
    if ip.is_unspecified() {
        return false;
    }
    ip.is_loopback() || is_tailscale_ip(ip) || is_private_lan_ip(ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tailscale_and_private_ranges() {
        assert!(is_tailscale_ip("100.64.0.1".parse().unwrap()));
        assert!(is_tailscale_ip("100.127.255.254".parse().unwrap()));
        assert!(!is_tailscale_ip("100.63.0.1".parse().unwrap()));
        assert!(!is_tailscale_ip("100.128.0.1".parse().unwrap()));
        assert!(is_tailscale_ip("fd7a:115c:a1e0::1".parse().unwrap()));
        assert!(!is_tailscale_ip("fd00::1".parse().unwrap()));

        assert!(is_private_lan_ip("192.168.1.5".parse().unwrap()));
        assert!(is_private_lan_ip("10.0.0.8".parse().unwrap()));
        assert!(is_private_lan_ip("172.20.1.1".parse().unwrap()));
        assert!(!is_private_lan_ip("172.32.1.1".parse().unwrap()));
        assert!(!is_private_lan_ip("8.8.8.8".parse().unwrap()));
        assert!(is_private_lan_ip("fd00::5".parse().unwrap()));
    }

    #[test]
    fn bind_guard_refuses_wildcard_and_public_addresses() {
        assert!(!is_allowed_bind_ip("0.0.0.0".parse().unwrap()));
        assert!(!is_allowed_bind_ip("::".parse().unwrap()));
        assert!(!is_allowed_bind_ip("8.8.8.8".parse().unwrap()));
        assert!(is_allowed_bind_ip("100.101.102.103".parse().unwrap()));
        assert!(is_allowed_bind_ip("192.168.1.20".parse().unwrap()));
        assert!(is_allowed_bind_ip("127.0.0.1".parse().unwrap()));
    }

    #[test]
    fn listing_does_not_panic() {
        let all = list_interfaces();
        for i in &all {
            assert!(!i.ip.is_loopback());
            assert!(is_allowed_bind_ip(i.ip));
        }
        // Tailscale interfaces come first.
        let first_non_ts = all.iter().position(|i| !i.is_tailscale);
        if let Some(pos) = first_non_ts {
            assert!(all[pos..].iter().all(|i| !i.is_tailscale));
        }
    }
}
