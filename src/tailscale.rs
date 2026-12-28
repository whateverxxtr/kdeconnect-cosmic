use serde_json::Value;
use std::collections::HashSet;
use std::net::{Ipv4Addr, UdpSocket};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct LocalIpv4Iface {
    pub name: String,
    pub ip: Ipv4Addr,
    pub prefix_len: u8,
    pub broadcast: Option<Ipv4Addr>,
}

#[derive(Debug, Clone)]
pub struct TailscalePeer {
    pub name: String,
    pub ip: String,
    pub os: String,
    pub online: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TailscaleInfo {
    pub available: bool,
    pub self_ip: Option<String>,
    pub self_name: Option<String>,
    pub peers: Vec<TailscalePeer>,
}

fn is_virtual_or_tunnel_iface(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "lo"
        || lower.starts_with("docker")
        || lower.starts_with("br-")
        || lower.starts_with("veth")
        || lower.starts_with("virbr")
        || lower.starts_with("podman")
        || lower.starts_with("cni")
        || lower.starts_with("flannel")
        || lower.starts_with("kube")
        || lower.starts_with("tailscale")
        || lower.starts_with("wg")
        || lower.starts_with("tun")
        || lower.starts_with("tap")
        || lower.starts_with("zt")
}

fn is_tailscale_cgnat(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (64..=127).contains(&o[1])
}

fn compute_directed_broadcast(ip: Ipv4Addr, prefix_len: u8) -> Option<Ipv4Addr> {
    if prefix_len == 0 || prefix_len >= 31 {
        return None;
    }
    let ip_u32 = u32::from(ip);
    let mask = !0u32 << (32 - prefix_len);
    let brd = ip_u32 | !mask;
    Some(Ipv4Addr::from(brd))
}

/// Dışarıya paket göndermeden işletim sistemi yönlendirme tablosundan
/// bilgisayarın aktif yerel ağ IPv4 adresini (ör. 192.168.1.109) okur.
pub fn detect_lan_ip() -> Option<String> {
    // Önce gerçek fiziksel/Wi-Fi LAN arayüzlerini tercih et (VPN/Tailscale yerine)
    let ifaces = list_local_ipv4_interfaces();
    if let Some(best) = ifaces
        .iter()
        .find(|i| !is_virtual_or_tunnel_iface(&i.name) && i.ip.is_private())
    {
        return Some(best.ip.to_string());
    }
    for target in ["1.1.1.1:80", "192.168.1.1:80", "10.0.0.1:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    let ip = addr.ip();
                    if !ip.is_loopback() && ip.is_ipv4() {
                        return Some(ip.to_string());
                    }
                }
            }
        }
    }
    ifaces.first().map(|i| i.ip.to_string())
}

/// Sistemdeki tüm aktif (UP) IPv4 ağ arayüzlerini ve yönlendirilmiş yayın (broadcast) adreslerini listeler.
pub fn list_local_ipv4_interfaces() -> Vec<LocalIpv4Iface> {
    let mut out_list = Vec::new();
    let mut seen_ips = HashSet::new();

    if let Ok(output) = Command::new("ip")
        .args(["-4", "-o", "addr", "show", "up"])
        .output()
    {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                let tokens: Vec<&str> = line.split_whitespace().collect();
                if tokens.len() < 4 {
                    continue;
                }
                let iface_name = tokens[1].trim_end_matches(':').to_string();
                let Some(inet_idx) = tokens.iter().position(|&t| t == "inet") else {
                    continue;
                };
                let Some(cidr) = tokens.get(inet_idx + 1) else {
                    continue;
                };
                let mut parts = cidr.split('/');
                let Some(ip_str) = parts.next() else { continue };
                let Ok(ip) = ip_str.parse::<Ipv4Addr>() else { continue };
                if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() {
                    continue;
                }
                let prefix_len = parts
                    .next()
                    .and_then(|p| p.parse::<u8>().ok())
                    .unwrap_or(24);

                let explicit_brd = tokens
                    .iter()
                    .position(|&t| t == "brd")
                    .and_then(|i| tokens.get(i + 1))
                    .and_then(|s| s.parse::<Ipv4Addr>().ok())
                    .filter(|b| !b.is_unspecified() && *b != ip);

                let broadcast = explicit_brd.or_else(|| compute_directed_broadcast(ip, prefix_len));
                if seen_ips.insert(ip) {
                    out_list.push(LocalIpv4Iface {
                        name: iface_name,
                        ip,
                        prefix_len,
                        broadcast,
                    });
                }
            }
        }
    }

    // Fallback: `ip` komutu yoksa veya boş döndüyse yönlendirme tablosundan bul
    if out_list.is_empty() {
        for target in ["192.168.1.1:80", "10.0.0.1:80", "1.1.1.1:80"] {
            if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
                if sock.connect(target).is_ok() {
                    if let Ok(addr) = sock.local_addr() {
                        if let std::net::IpAddr::V4(ip) = addr.ip() {
                            if !ip.is_loopback() && !ip.is_link_local() && seen_ips.insert(ip) {
                                out_list.push(LocalIpv4Iface {
                                    name: "default".to_string(),
                                    ip,
                                    prefix_len: 24,
                                    broadcast: compute_directed_broadcast(ip, 24),
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    // Fiziksel LAN arayüzlerini (wlan/eth/enp/wlp) öne al
    out_list.sort_by_key(|i| {
        let virt = is_virtual_or_tunnel_iface(&i.name) || is_tailscale_cgnat(i.ip);
        (virt, i.name.clone())
    });

    out_list
}

/// Linux ARP tablosu (`/proc/net/arp` ve `ip -4 neigh`) üzerinden yerel ağdaki aktif cihaz IP'lerini okur.
/// Yayın (broadcast) paketlerini engelleyen modemlerde telefona doğrudan unicast/TCP ulaşmayı sağlar.
pub fn list_arp_neighbors(exclude_ips: &[Ipv4Addr]) -> Vec<Ipv4Addr> {
    let exclude: HashSet<Ipv4Addr> = exclude_ips.iter().copied().collect();
    let mut found = Vec::new();
    let mut seen = HashSet::new();

    let mut push_candidate = |ip: Ipv4Addr, dev: Option<&str>| {
        if ip.is_loopback()
            || ip.is_multicast()
            || ip.is_broadcast()
            || ip.is_unspecified()
            || ip.is_link_local()
            || exclude.contains(&ip)
        {
            return;
        }
        if let Some(d) = dev {
            if is_virtual_or_tunnel_iface(d) {
                return;
            }
        }
        if seen.insert(ip) {
            found.push(ip);
        }
    };

    if let Ok(content) = std::fs::read_to_string("/proc/net/arp") {
        for line in content.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 6 {
                continue;
            }
            let flags = cols[2];
            let mac = cols[3];
            let dev = cols[5];
            if flags == "0x0" || mac == "00:00:00:00:00:00" {
                continue;
            }
            if let Ok(ip) = cols[0].parse::<Ipv4Addr>() {
                push_candidate(ip, Some(dev));
            }
        }
    }

    if let Ok(out) = Command::new("ip").args(["-4", "neigh", "show"]).output() {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.is_empty() {
                    continue;
                }
                if line.contains("FAILED") || line.contains("INCOMPLETE") {
                    continue;
                }
                let dev = cols
                    .iter()
                    .position(|&t| t == "dev")
                    .and_then(|i| cols.get(i + 1))
                    .copied();
                if let Ok(ip) = cols[0].parse::<Ipv4Addr>() {
                    push_candidate(ip, dev);
                }
            }
        }
    }

    found
}

/// Yayın + mDNS engellenmiş ve telefon henüz ARP tablosunda görünmüyorsa,
/// yalnızca fiziksel yerel ağın `/24` alt ağındaki (en fazla 253) olası host IP'lerini üretir.
pub fn lan_subnet_hosts(ifaces: &[LocalIpv4Iface], exclude: &[Ipv4Addr]) -> Vec<Ipv4Addr> {
    let mut skip: HashSet<Ipv4Addr> = exclude.iter().copied().collect();
    let mut hosts = Vec::new();

    for iface in ifaces {
        if is_virtual_or_tunnel_iface(&iface.name) || is_tailscale_cgnat(iface.ip) || !iface.ip.is_private() {
            continue;
        }
        skip.insert(iface.ip);
        if let Some(b) = iface.broadcast {
            skip.insert(b);
        }

        let oct = iface.ip.octets();
        let net_mask_len = iface.prefix_len.clamp(24, 30);
        let mask = !0u32 << (32 - net_mask_len);
        let base = u32::from(iface.ip) & mask;
        let bcast = base | !mask;
        if bcast <= base + 1 {
            continue;
        }

        // Alt ağ çok büyükse (ör. /16) yalnızca cihazın kendi /24 bloğunu tara
        let (start, end) = if iface.prefix_len < 24 {
            let s = u32::from(Ipv4Addr::new(oct[0], oct[1], oct[2], 1));
            let e = u32::from(Ipv4Addr::new(oct[0], oct[1], oct[2], 254));
            (s, e)
        } else {
            (base + 1, bcast - 1)
        };

        for raw in start..=end {
            let ip = Ipv4Addr::from(raw);
            if skip.insert(ip) {
                hosts.push(ip);
            }
            if hosts.len() >= 512 {
                return hosts;
            }
        }
    }

    hosts
}

/// `tailscale status --json` çıktısından bilgisayarın 100.x IP'sini ve
/// Tailscale ağındaki diğer cihazları (mobil cihazlar öncelikli) listeler.
pub fn query_tailscale() -> TailscaleInfo {
    let Ok(out) = Command::new("tailscale")
        .args(["status", "--json"])
        .output()
    else {
        return TailscaleInfo::default();
    };
    if !out.status.success() {
        return TailscaleInfo::default();
    }

    let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) else {
        return TailscaleInfo::default();
    };

    let backend_state = v["BackendState"].as_str().unwrap_or("");
    if backend_state != "Running" {
        return TailscaleInfo::default();
    }

    let self_ip = v["Self"]["TailscaleIPs"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find_map(|x| x.as_str().filter(|ip| ip.contains('.')))
        })
        .map(|s| s.to_string());

    let self_name = v["Self"]["HostName"].as_str().map(|s| s.to_string());

    let mut peers = Vec::new();
    if let Some(map) = v["Peer"].as_object() {
        for peer in map.values() {
            let Some(ip) = peer["TailscaleIPs"].as_array().and_then(|arr| {
                arr.iter()
                    .find_map(|x| x.as_str().filter(|ip| ip.contains('.')))
            }) else {
                continue;
            };
            let name = peer["HostName"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("Tailscale Cihazı")
                .to_string();
            let os = peer["OS"].as_str().unwrap_or("").to_string();
            let online = peer["Online"].as_bool().unwrap_or(false);

            peers.push(TailscalePeer {
                name,
                ip: ip.to_string(),
                os,
                online,
            });
        }
    }

    // Çevrimiçi Android/iOS cihazları en üstte sırala
    peers.sort_by(|a, b| {
        let rank = |p: &TailscalePeer| -> u8 {
            let mobile = p.os.eq_ignore_ascii_case("android") || p.os.eq_ignore_ascii_case("ios");
            match (p.online, mobile) {
                (true, true) => 0,
                (true, false) => 1,
                (false, true) => 2,
                (false, false) => 3,
            }
        };
        rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name))
    });

    TailscaleInfo {
        available: self_ip.is_some(),
        self_ip,
        self_name,
        peers,
    }
}
