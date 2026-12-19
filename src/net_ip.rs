use std::collections::HashMap;
use std::net::Ipv4Addr;

use network_interface::{Addr, NetworkInterface, NetworkInterfaceConfig};

const VIRTUAL_KEYWORDS: &[&str] = &[
    "vmware",
    "vmnet",
    "virtualbox",
    "vbox",
    "meta",
    "clash",
    "mihomo",
    "wintun",
    "tun",
    "tap",
    "wsl",
    "vethernet",
    "hyper-v",
    "zerotier",
    "tailscale",
    "vpn",
    "docker",
    "utun",
    "loopback",
];

fn ip_priority(ip: &str, adapter_name: &str) -> (u8, String) {
    let lower = adapter_name.to_lowercase();
    let is_virtual = VIRTUAL_KEYWORDS.iter().any(|k| lower.contains(k))
        || ip.starts_with("198.18.")
        || ip.starts_with("2.0.0.");

    let rank = if is_virtual {
        9
    } else if lower.contains("wlan")
        || lower.contains("wi-fi")
        || lower.contains("wifi")
        || lower.contains("无线")
        || lower == "en0"
    {
        0
    } else if lower.contains("ethernet") || lower.contains("以太网") || lower.starts_with("eth") {
        1
    } else if ip.starts_with("192.168.137.") {
        // Windows Mobile Hotspot / ICS
        2
    } else if ip.starts_with("192.168.") || ip.starts_with("10.") || is_172_private(ip) {
        3
    } else {
        5
    };

    (rank, ip.to_owned())
}

fn is_172_private(ip: &str) -> bool {
    ip.parse::<Ipv4Addr>()
        .map(|addr| {
            let octets = addr.octets();
            octets[0] == 172 && (16..=31).contains(&octets[1])
        })
        .unwrap_or(false)
}

/// Discover LAN IPv4 addresses natively via OS APIs (no ipconfig subprocess).
/// Returns `(best_ip, sorted_candidate_ips, ip_to_adapter_label)`.
pub fn get_lan_ips() -> (String, Vec<String>, HashMap<String, String>) {
    let mut labels: HashMap<String, String> = HashMap::new();
    let mut candidates: Vec<String> = Vec::new();

    if let Ok(ifaces) = NetworkInterface::show() {
        for iface in ifaces {
            let name = iface.name.trim().to_owned();
            for addr in iface.addr {
                if let Addr::V4(v4) = addr {
                    let ip = v4.ip;
                    if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() {
                        continue;
                    }
                    let ip_str = ip.to_string();
                    if !candidates.contains(&ip_str) {
                        candidates.push(ip_str.clone());
                        if !name.is_empty() {
                            labels.insert(ip_str, name.clone());
                        }
                    }
                }
            }
        }
    }

    candidates.sort_by_key(|ip| {
        let name = labels.get(ip).map(String::as_str).unwrap_or("");
        ip_priority(ip, name)
    });

    let best = candidates
        .first()
        .cloned()
        .unwrap_or_else(|| "127.0.0.1".to_owned());
    if !candidates.contains(&best) {
        candidates.insert(0, best.clone());
    }

    (best, candidates, labels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prioritizes_wlan_over_virtual_adapters() {
        assert!(ip_priority("192.168.1.50", "WLAN") < ip_priority("198.18.0.1", "Meta"));
        assert!(ip_priority("192.168.1.50", "Wi-Fi") < ip_priority("192.168.1.51", "Ethernet"));
        assert!(ip_priority("192.168.1.51", "Ethernet") < ip_priority("192.168.137.1", "Local"));
        assert!(ip_priority("192.168.137.1", "Local") < ip_priority("172.25.0.1", "vEthernet (WSL)"));
    }
}
