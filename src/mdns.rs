use crate::packet::{sanitize_device_name, PROTOCOL_VERSION};
use crate::tailscale::LocalIpv4Iface;
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddrV4};
use tokio::net::UdpSocket;

pub const MDNS_MULTICAST_IP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
pub const MDNS_PORT: u16 = 5353;
pub const KDECONNECT_SERVICE_NAME: &str = "_kdeconnect._udp.local";

const TYPE_A: u16 = 1;
const TYPE_PTR: u16 = 12;
const TYPE_TXT: u16 = 16;
const TYPE_SRV: u16 = 33;
const TYPE_ANY: u16 = 255;
const CLASS_IN: u16 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdnsPeer {
    pub device_id: String,
    pub device_name: Option<String>,
    pub device_type: Option<String>,
    pub ip: Ipv4Addr,
    pub tcp_port: u16,
    pub protocol_version: u64,
}

/// `SO_REUSEADDR` + `SO_REUSEPORT` ile `avahi-daemon` / `systemd-resolved` ile çakışmadan
/// `224.0.0.251:5353` mDNS grubuna katılan UDP soketi oluşturur.
pub fn bind_mdns_socket(ifaces: &[LocalIpv4Iface]) -> Option<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).ok()?;
    let _ = sock.set_reuse_address(true);
    #[cfg(unix)]
    let _ = sock.set_reuse_port(true);
    let _ = sock.set_nonblocking(true);

    let bind_addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, MDNS_PORT);
    sock.bind(&bind_addr.into()).ok()?;

    let _ = sock.set_multicast_loop_v4(true);
    let _ = sock.set_multicast_ttl_v4(255);
    let _ = sock.join_multicast_v4(&MDNS_MULTICAST_IP, &Ipv4Addr::UNSPECIFIED);
    for iface in ifaces {
        let _ = sock.join_multicast_v4(&MDNS_MULTICAST_IP, &iface.ip);
    }

    let std_udp: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_udp).ok()
}

fn push_dns_name(buf: &mut Vec<u8>, name: &str) {
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() {
            continue;
        }
        let bytes = label.as_bytes();
        let len = bytes.len().min(63);
        buf.push(len as u8);
        buf.extend_from_slice(&bytes[..len]);
    }
    buf.push(0);
}

fn read_dns_name(packet: &[u8], offset: &mut usize) -> Option<String> {
    let mut labels: Vec<String> = Vec::new();
    let mut pos = *offset;
    let mut jumped = false;
    let mut hops = 0usize;

    loop {
        if pos >= packet.len() || hops > 32 {
            return None;
        }
        let len = packet[pos];
        if len == 0 {
            if !jumped {
                *offset = pos + 1;
            }
            break;
        }
        if len & 0xC0 == 0xC0 {
            if pos + 1 >= packet.len() {
                return None;
            }
            let ptr = (((len & 0x3F) as usize) << 8) | (packet[pos + 1] as usize);
            if ptr >= packet.len() {
                return None;
            }
            if !jumped {
                *offset = pos + 2;
                jumped = true;
            }
            pos = ptr;
            hops += 1;
        } else {
            let l = len as usize;
            if pos + 1 + l > packet.len() {
                return None;
            }
            let s = String::from_utf8_lossy(&packet[pos + 1..pos + 1 + l]).into_owned();
            labels.push(s);
            pos += 1 + l;
        }
    }

    Some(labels.join("."))
}

fn read_u16(packet: &[u8], offset: &mut usize) -> Option<u16> {
    if *offset + 2 > packet.len() {
        return None;
    }
    let val = u16::from_be_bytes([packet[*offset], packet[*offset + 1]]);
    *offset += 2;
    Some(val)
}

fn read_u32(packet: &[u8], offset: &mut usize) -> Option<u32> {
    if *offset + 4 > packet.len() {
        return None;
    }
    let val = u32::from_be_bytes([
        packet[*offset],
        packet[*offset + 1],
        packet[*offset + 2],
        packet[*offset + 3],
    ]);
    *offset += 4;
    Some(val)
}

/// `_kdeconnect._udp.local` PTR sorgu paketi üretir (Android NsdManager buna anında yanıt verir).
pub fn build_ptr_query(unicast_reply: bool) -> Vec<u8> {
    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&0u16.to_be_bytes()); // ID = 0
    buf.extend_from_slice(&0u16.to_be_bytes()); // Flags = standard query
    buf.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT = 1
    buf.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT
    buf.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    buf.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT

    push_dns_name(&mut buf, KDECONNECT_SERVICE_NAME);
    buf.extend_from_slice(&TYPE_PTR.to_be_bytes());
    let qclass = if unicast_reply {
        CLASS_IN | 0x8000
    } else {
        CLASS_IN
    };
    buf.extend_from_slice(&qclass.to_be_bytes());
    buf
}

fn push_rr(buf: &mut Vec<u8>, name: &str, rtype: u16, class: u16, ttl: u32, rdata: &[u8]) {
    push_dns_name(buf, name);
    buf.extend_from_slice(&rtype.to_be_bytes());
    buf.extend_from_slice(&class.to_be_bytes());
    buf.extend_from_slice(&ttl.to_be_bytes());
    buf.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
    buf.extend_from_slice(rdata);
}

/// PC'yi `_kdeconnect._udp.local` mDNS servisi olarak duyuran yanıt paketi üretir.
pub fn build_announcement(
    device_id: &str,
    device_name: &str,
    tcp_port: u16,
    local_ip: Ipv4Addr,
) -> Vec<u8> {
    let instance_name = format!("{}.{}", device_id, KDECONNECT_SERVICE_NAME);
    let host_name = format!("{}.local", device_id);
    let safe_name = sanitize_device_name(device_name);

    let mut buf = Vec::with_capacity(320);
    buf.extend_from_slice(&0u16.to_be_bytes()); // ID
    buf.extend_from_slice(&0x8400u16.to_be_bytes()); // QR=1, AA=1
    buf.extend_from_slice(&0u16.to_be_bytes()); // QDCOUNT
    buf.extend_from_slice(&4u16.to_be_bytes()); // ANCOUNT (PTR, SRV, TXT, A)
    buf.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    buf.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT

    // 1. PTR
    let mut ptr_rdata = Vec::new();
    push_dns_name(&mut ptr_rdata, &instance_name);
    push_rr(&mut buf, KDECONNECT_SERVICE_NAME, TYPE_PTR, CLASS_IN, 120, &ptr_rdata);

    // 2. SRV
    let mut srv_rdata = Vec::new();
    srv_rdata.extend_from_slice(&0u16.to_be_bytes()); // priority
    srv_rdata.extend_from_slice(&0u16.to_be_bytes()); // weight
    srv_rdata.extend_from_slice(&tcp_port.to_be_bytes());
    push_dns_name(&mut srv_rdata, &host_name);
    push_rr(&mut buf, &instance_name, TYPE_SRV, CLASS_IN | 0x8000, 120, &srv_rdata);

    // 3. TXT (KDE Connect mDNS alanları: id, name, type, protocol)
    let txt_entries = [
        format!("id={}", device_id),
        format!("name={}", safe_name),
        "type=desktop".to_string(),
        format!("protocol={}", PROTOCOL_VERSION),
    ];
    let mut txt_rdata = Vec::new();
    for entry in &txt_entries {
        let bytes = entry.as_bytes();
        let len = bytes.len().min(255);
        txt_rdata.push(len as u8);
        txt_rdata.extend_from_slice(&bytes[..len]);
    }
    push_rr(&mut buf, &instance_name, TYPE_TXT, CLASS_IN | 0x8000, 120, &txt_rdata);

    // 4. A
    push_rr(
        &mut buf,
        &host_name,
        TYPE_A,
        CLASS_IN | 0x8000,
        120,
        &local_ip.octets(),
    );

    buf
}

/// Gelen mDNS paketinin `_kdeconnect._udp.local` sorgusu olup olmadığını kontrol eder.
pub fn is_kdeconnect_query(packet: &[u8]) -> bool {
    if packet.len() < 12 {
        return false;
    }
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    if flags & 0x8000 != 0 {
        return false; // Response, not query
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]);
    let mut off = 12usize;
    for _ in 0..qdcount {
        let Some(qname) = read_dns_name(packet, &mut off) else {
            return false;
        };
        let Some(qtype) = read_u16(packet, &mut off) else {
            return false;
        };
        let Some(_qclass) = read_u16(packet, &mut off) else {
            return false;
        };
        let qlow = qname.to_ascii_lowercase();
        if (qlow == KDECONNECT_SERVICE_NAME || qlow.ends_with(".kdeconnect._udp.local") || qlow.ends_with("._kdeconnect._udp.local"))
            && matches!(qtype, TYPE_PTR | TYPE_SRV | TYPE_TXT | TYPE_ANY)
        {
            return true;
        }
    }
    false
}

/// Gelen mDNS yanıtından tüm `_kdeconnect._udp.local` cihazlarını çıkarır.
pub fn parse_mdns_response(packet: &[u8], src_ip: Ipv4Addr) -> Vec<MdnsPeer> {
    if packet.len() < 12 {
        return Vec::new();
    }
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    if flags & 0x8000 == 0 {
        return Vec::new(); // Query, not response
    }

    let qdcount = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let ancount = u16::from_be_bytes([packet[6], packet[7]]) as usize;
    let nscount = u16::from_be_bytes([packet[8], packet[9]]) as usize;
    let arcount = u16::from_be_bytes([packet[10], packet[11]]) as usize;

    let mut off = 12usize;
    for _ in 0..qdcount {
        if read_dns_name(packet, &mut off).is_none()
            || read_u16(packet, &mut off).is_none()
            || read_u16(packet, &mut off).is_none()
        {
            return Vec::new();
        }
    }

    let mut instances: Vec<String> = Vec::new();
    let mut srv_map: HashMap<String, (u16, String)> = HashMap::new();
    let mut txt_map: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut a_map: HashMap<String, Ipv4Addr> = HashMap::new();

    let total_rr = ancount.saturating_add(nscount).saturating_add(arcount);
    for _ in 0..total_rr {
        let Some(name) = read_dns_name(packet, &mut off) else { break };
        let Some(rtype) = read_u16(packet, &mut off) else { break };
        let Some(_rclass) = read_u16(packet, &mut off) else { break };
        let Some(_ttl) = read_u32(packet, &mut off) else { break };
        let Some(rdlen) = read_u16(packet, &mut off) else { break };
        let rdata_start = off;
        let rdata_end = rdata_start.saturating_add(rdlen as usize);
        if rdata_end > packet.len() {
            break;
        }

        let name_low = name.to_ascii_lowercase();

        match rtype {
            TYPE_PTR if name_low == KDECONNECT_SERVICE_NAME => {
                let mut r_off = rdata_start;
                if let Some(target) = read_dns_name(packet, &mut r_off) {
                    if !instances.iter().any(|x| x.eq_ignore_ascii_case(&target)) {
                        instances.push(target);
                    }
                }
            }
            TYPE_SRV if name_low.ends_with("._kdeconnect._udp.local") => {
                let mut r_off = rdata_start;
                if read_u16(packet, &mut r_off).is_some() // priority
                    && read_u16(packet, &mut r_off).is_some() // weight
                {
                    if let (Some(port), Some(target)) =
                        (read_u16(packet, &mut r_off), read_dns_name(packet, &mut r_off))
                    {
                        srv_map.insert(name_low.clone(), (port, target.to_ascii_lowercase()));
                        if !instances.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
                            instances.push(name);
                        }
                    }
                }
            }
            TYPE_TXT if name_low.ends_with("._kdeconnect._udp.local") => {
                let mut kv = HashMap::new();
                let mut p = rdata_start;
                while p < rdata_end {
                    let l = packet[p] as usize;
                    p += 1;
                    if p + l > rdata_end {
                        break;
                    }
                    if let Ok(entry) = std::str::from_utf8(&packet[p..p + l]) {
                        if let Some((k, v)) = entry.split_once('=') {
                            kv.insert(k.to_ascii_lowercase(), v.to_string());
                        }
                    }
                    p += l;
                }
                txt_map.insert(name_low.clone(), kv);
                if !instances.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
                    instances.push(name);
                }
            }
            TYPE_A if rdlen == 4 => {
                let ip = Ipv4Addr::new(
                    packet[rdata_start],
                    packet[rdata_start + 1],
                    packet[rdata_start + 2],
                    packet[rdata_start + 3],
                );
                if !ip.is_loopback() && !ip.is_unspecified() {
                    a_map.insert(name_low, ip);
                }
            }
            _ => {}
        }

        off = rdata_end;
    }

    let mut peers = Vec::new();
    for inst in instances {
        let key = inst.to_ascii_lowercase();
        let txt = txt_map.get(&key);
        let srv = srv_map.get(&key);

        let fallback_id = inst
            .split("._kdeconnect._udp.local")
            .next()
            .unwrap_or("")
            .trim()
            .to_string();

        let device_id = txt
            .and_then(|m| m.get("id"))
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or(fallback_id);

        if device_id.is_empty() {
            continue;
        }

        let tcp_port = srv.map(|(p, _)| *p).filter(|&p| p > 0).unwrap_or(1716);
        let ip = srv
            .and_then(|(_, host)| a_map.get(host).copied())
            .unwrap_or(src_ip);
        let device_name = txt
            .and_then(|m| m.get("name"))
            .filter(|s| !s.is_empty())
            .cloned();
        let device_type = txt
            .and_then(|m| m.get("type"))
            .filter(|s| !s.is_empty())
            .cloned();
        let protocol_version = txt
            .and_then(|m| m.get("protocol"))
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(7);

        peers.push(MdnsPeer {
            device_id,
            device_name,
            device_type,
            ip,
            tcp_port,
            protocol_version,
        });
    }

    peers
}

/// Tüm aktif LAN arayüzlerinden mDNS sorgusu + kendi duyurusunu gönderir.
pub async fn send_mdns_probe(
    ifaces: &[LocalIpv4Iface],
    device_id: &str,
    device_name: &str,
    tcp_port: u16,
) -> usize {
    let query_qm = build_ptr_query(false);
    let query_qu = build_ptr_query(true);
    let dest = SocketAddrV4::new(MDNS_MULTICAST_IP, MDNS_PORT);
    let mut sent = 0usize;

    for iface in ifaces {
        let Ok(sock) = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)) else {
            continue;
        };
        let _ = sock.set_reuse_address(true);
        let _ = sock.set_nonblocking(true);
        if sock.bind(&SocketAddrV4::new(iface.ip, 0).into()).is_err() {
            continue;
        }
        let _ = sock.set_multicast_if_v4(&iface.ip);
        let _ = sock.set_multicast_ttl_v4(255);
        let std_udp: std::net::UdpSocket = sock.into();
        let Ok(udp) = UdpSocket::from_std(std_udp) else {
            continue;
        };

        if udp.send_to(&query_qm, dest).await.is_ok() {
            sent += 1;
        }
        let _ = udp.send_to(&query_qu, dest).await;

        let ann = build_announcement(device_id, device_name, tcp_port, iface.ip);
        let _ = udp.send_to(&ann, dest).await;
    }

    sent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mdns_announcement_roundtrip() {
        let ip = Ipv4Addr::new(192, 168, 1, 55);
        let pkt = build_announcement("a1b2c3d4_e5f6_4789_8abc_def012345678", "Pixel 9", 1717, ip);
        let peers = parse_mdns_response(&pkt, Ipv4Addr::new(192, 168, 1, 99));
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].device_id, "a1b2c3d4_e5f6_4789_8abc_def012345678");
        assert_eq!(peers[0].device_name.as_deref(), Some("Pixel 9"));
        assert_eq!(peers[0].tcp_port, 1717);
        assert_eq!(peers[0].ip, ip);
        assert_eq!(peers[0].protocol_version, PROTOCOL_VERSION);
    }

    #[test]
    fn mdns_query_detection() {
        let q = build_ptr_query(false);
        assert!(is_kdeconnect_query(&q));
        let ann = build_announcement("dev123456789012345678901234567890", "PC", 1716, Ipv4Addr::new(10, 0, 0, 5));
        assert!(!is_kdeconnect_query(&ann));
    }
}
