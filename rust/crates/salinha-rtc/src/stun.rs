use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use serde::Deserialize;
use tokio::net::{lookup_host, UdpSocket};
use tracing::debug;

const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;
const STUN_MAGIC_COOKIE_BYTES: [u8; 4] = STUN_MAGIC_COOKIE.to_be_bytes();
const STUN_HEADER_LEN: usize = 20;
const STUN_BINDING_REQUEST: u16 = 0x0001;
const STUN_BINDING_RESPONSE: u16 = 0x0101;
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

const DEFAULT_STUN_SERVERS: &[&str] = &[
    "stun.l.google.com:19302",
    "stun1.l.google.com:19302",
    "stun.cloudflare.com:3478",
];

#[derive(Deserialize)]
#[serde(untagged)]
enum IceUrls {
    One(String),
    Many(Vec<String>),
}

fn normalize_stun_url(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    let rest = trimmed
        .strip_prefix("stun:")
        .or_else(|| trimmed.strip_prefix("stuns:"))?
        .trim_start_matches('/')
        .trim();
    if rest.is_empty() {
        return None;
    }
    let host_port = rest.split('?').next().unwrap_or(rest).trim();
    if host_port.is_empty() {
        return None;
    }

    if host_port.starts_with('[') {
        if host_port.contains("]:") {
            Some(host_port.to_owned())
        } else {
            Some(format!("{host_port}:3478"))
        }
    } else if host_port.contains(':') {
        Some(host_port.to_owned())
    } else {
        Some(format!("{host_port}:3478"))
    }
}

pub fn parse_stun_servers_from_json(raw: &str) -> Vec<String> {
    let Ok(entries) = serde_json::from_str::<Vec<IceServerEntry>>(raw.trim()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries {
        match entry.urls {
            IceUrls::One(u) => {
                if let Some(norm) = normalize_stun_url(&u) {
                    if !out.contains(&norm) {
                        out.push(norm);
                    }
                }
            }
            IceUrls::Many(list) => {
                for u in list {
                    if let Some(norm) = normalize_stun_url(&u) {
                        if !out.contains(&norm) {
                            out.push(norm);
                        }
                    }
                }
            }
        }
    }
    out
}

#[derive(Deserialize)]
struct IceServerEntry {
    urls: IceUrls,
    username: Option<String>,
    credential: Option<String>,
}

/// Configuração de servidor TURN extraída do mesmo JSON de ICE Servers
/// usado pelo Electron (`[{ urls, username, credential }]`).
/// `turns:` (TLS/TCP) não é suportado pelo cliente nativo e é ignorado
/// com log — somente `turn:` sobre UDP é utilizado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnServerConfig {
    pub urls: Vec<String>,
    pub username: String,
    pub credential: String,
}

fn normalize_turn_url(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    let rest = trimmed
        .strip_prefix("turn:")?
        .trim_start_matches('/')
        .trim();
    if rest.is_empty() {
        return None;
    }
    let host_port = rest.split('?').next().unwrap_or(rest).trim();
    if host_port.is_empty() {
        return None;
    }
    if host_port.starts_with('[') {
        if host_port.contains("]:") {
            Some(host_port.to_owned())
        } else {
            Some(format!("{host_port}:3478"))
        }
    } else if host_port.contains(':') {
        Some(host_port.to_owned())
    } else {
        Some(format!("{host_port}:3478"))
    }
}

/// Extrai somente entradas TURN com credenciais do JSON de ICE Servers.
/// URLs `stun:`/`stuns:`/`turns:` são ignoradas aqui (stun é tratado à parte).
pub fn parse_turn_servers_from_json(raw: &str) -> Vec<TurnServerConfig> {
    let Ok(entries) = serde_json::from_str::<Vec<IceServerEntry>>(raw.trim()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries {
        let username = entry.username.unwrap_or_default().trim().to_owned();
        let credential = entry.credential.unwrap_or_default();
        if username.is_empty() || credential.is_empty() {
            continue;
        }
        let mut urls = Vec::new();
        let push_url = |list: &mut Vec<String>, u: &str| {
            if let Some(norm) = normalize_turn_url(u) {
                if !list.contains(&norm) {
                    list.push(norm);
                }
            }
        };
        match entry.urls {
            IceUrls::One(u) => push_url(&mut urls, &u),
            IceUrls::Many(list) => {
                for u in &list {
                    push_url(&mut urls, u);
                }
            }
        }
        if urls.is_empty() {
            continue;
        }
        out.push(TurnServerConfig {
            urls,
            username,
            credential,
        });
    }
    out
}

pub fn parse_turn_servers_from_env() -> Vec<TurnServerConfig> {
    let mut servers = Vec::new();
    for var in ["SALINHA_ICE_SERVERS", "VITE_ICE_SERVERS"] {
        if let Ok(raw) = std::env::var(var) {
            for s in parse_turn_servers_from_json(&raw) {
                if !servers.contains(&s) {
                    servers.push(s);
                }
            }
        }
    }
    if let Some(compile_time) = option_env!("VITE_ICE_SERVERS") {
        for s in parse_turn_servers_from_json(compile_time) {
            if !servers.contains(&s) {
                servers.push(s);
            }
        }
    }
    servers
}

pub fn parse_stun_servers_from_env() -> Vec<String> {
    let mut servers = Vec::new();
    let push_unique = |list: &mut Vec<String>, item: String| {
        if !list.contains(&item) {
            list.push(item);
        }
    };

    for var in ["SALINHA_ICE_SERVERS", "VITE_ICE_SERVERS"] {
        if let Ok(raw) = std::env::var(var) {
            for s in parse_stun_servers_from_json(&raw) {
                push_unique(&mut servers, s);
            }
        }
    }
    if let Some(compile_time) = option_env!("VITE_ICE_SERVERS") {
        for s in parse_stun_servers_from_json(compile_time) {
            push_unique(&mut servers, s);
        }
    }
    for default in DEFAULT_STUN_SERVERS {
        push_unique(&mut servers, (*default).to_owned());
    }
    servers
}

pub fn build_binding_request(tx_id: [u8; 12]) -> [u8; STUN_HEADER_LEN] {
    let mut pkt = [0_u8; STUN_HEADER_LEN];
    pkt[0..2].copy_from_slice(&STUN_BINDING_REQUEST.to_be_bytes());
    pkt[2..4].copy_from_slice(&0_u16.to_be_bytes());
    pkt[4..8].copy_from_slice(&STUN_MAGIC_COOKIE_BYTES);
    pkt[8..20].copy_from_slice(&tx_id);
    pkt
}

pub fn parse_binding_response(packet: &[u8], expected_tx_id: &[u8; 12]) -> Option<SocketAddr> {
    if packet.len() < STUN_HEADER_LEN {
        return None;
    }
    let msg_type = u16::from_be_bytes([packet[0], packet[1]]);
    if msg_type != STUN_BINDING_RESPONSE {
        return None;
    }
    let msg_len = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    if packet[4..8] != STUN_MAGIC_COOKIE_BYTES || &packet[8..20] != expected_tx_id {
        return None;
    }

    let end = STUN_HEADER_LEN.saturating_add(msg_len).min(packet.len());
    let mut offset = STUN_HEADER_LEN;
    let mut fallback_mapped: Option<SocketAddr> = None;

    while offset + 4 <= end {
        let attr_type = u16::from_be_bytes([packet[offset], packet[offset + 1]]);
        let attr_len = u16::from_be_bytes([packet[offset + 2], packet[offset + 3]]) as usize;
        let value_start = offset + 4;
        let value_end = value_start.saturating_add(attr_len);
        if value_end > end {
            break;
        }
        let val = &packet[value_start..value_end];

        if attr_type == ATTR_XOR_MAPPED_ADDRESS {
            if let Some(addr) = parse_xor_mapped_address(val, expected_tx_id) {
                return Some(addr);
            }
        } else if attr_type == ATTR_MAPPED_ADDRESS && fallback_mapped.is_none() {
            fallback_mapped = parse_mapped_address(val);
        }

        let padded = (attr_len + 3) & !3;
        offset = value_start.saturating_add(padded);
    }

    fallback_mapped
}

fn parse_mapped_address(val: &[u8]) -> Option<SocketAddr> {
    if val.len() < 4 {
        return None;
    }
    let family = val[1];
    let port = u16::from_be_bytes([val[2], val[3]]);
    match family {
        0x01 if val.len() >= 8 => {
            let ip = Ipv4Addr::new(val[4], val[5], val[6], val[7]);
            Some(SocketAddr::new(IpAddr::V4(ip), port))
        }
        0x02 if val.len() >= 20 => {
            let mut octets = [0_u8; 16];
            octets.copy_from_slice(&val[4..20]);
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        _ => None,
    }
}

fn parse_xor_mapped_address(val: &[u8], tx_id: &[u8; 12]) -> Option<SocketAddr> {
    if val.len() < 4 {
        return None;
    }
    let family = val[1];
    let port = u16::from_be_bytes([val[2], val[3]]) ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
    match family {
        0x01 if val.len() >= 8 => {
            let ip = Ipv4Addr::new(
                val[4] ^ STUN_MAGIC_COOKIE_BYTES[0],
                val[5] ^ STUN_MAGIC_COOKIE_BYTES[1],
                val[6] ^ STUN_MAGIC_COOKIE_BYTES[2],
                val[7] ^ STUN_MAGIC_COOKIE_BYTES[3],
            );
            Some(SocketAddr::new(IpAddr::V4(ip), port))
        }
        0x02 if val.len() >= 20 => {
            let mut octets = [0_u8; 16];
            for i in 0..4 {
                octets[i] = val[4 + i] ^ STUN_MAGIC_COOKIE_BYTES[i];
            }
            for i in 0..12 {
                octets[4 + i] = val[8 + i] ^ tx_id[i];
            }
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        _ => None,
    }
}

/// Discovers the socket's public reflexive IPv4 address using STUN Binding Requests within
/// `timeout`. Returns `None` gracefully when offline or if no STUN server responds in time.
pub async fn discover_public_addr(
    socket: &UdpSocket,
    stun_servers: &[String],
    timeout: Duration,
) -> Option<SocketAddr> {
    if stun_servers.is_empty() || timeout.is_zero() {
        return None;
    }

    tokio::time::timeout(timeout, async {
        let mut resolved_targets = Vec::new();
        for server in stun_servers {
            if let Ok(addrs) = lookup_host(server.as_str()).await {
                if let Some(v4) = addrs.filter(|a| a.is_ipv4()).take(1).next() {
                    if !resolved_targets.contains(&v4) {
                        resolved_targets.push(v4);
                    }
                    if resolved_targets.len() >= 2 {
                        break;
                    }
                }
            }
        }

        if resolved_targets.is_empty() {
            return None;
        }

        let tx_id: [u8; 12] = rand::random();
        let req = build_binding_request(tx_id);

        let mut sent_any = false;
        for target in resolved_targets {
            if socket.send_to(&req, target).await.is_ok() {
                sent_any = true;
            }
        }
        if !sent_any {
            return None;
        }

        let mut buf = [0_u8; 512];
        loop {
            match socket.recv_from(&mut buf).await {
                Ok((len, _from)) => {
                    if let Some(mapped) = parse_binding_response(&buf[..len], &tx_id) {
                        debug!("[stun] discovered srflx address {mapped}");
                        return Some(mapped);
                    }
                }
                Err(err) => {
                    debug!("[stun] recv_from error during discovery: {err}");
                    return None;
                }
            }
        }
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_stun_binding_request() {
        let tx_id = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let req = build_binding_request(tx_id);
        assert_eq!(req.len(), 20);
        assert_eq!(&req[0..2], &[0x00, 0x01]);
        assert_eq!(&req[2..4], &[0x00, 0x00]);
        assert_eq!(&req[4..8], &STUN_MAGIC_COOKIE_BYTES);
        assert_eq!(&req[8..20], &tx_id);
    }

    #[test]
    fn parses_xor_mapped_and_mapped_addresses_and_rejects_invalid_packets() {
        let tx_id = [0xaa; 12];
        let expected_ip = Ipv4Addr::new(203, 0, 113, 45);
        let expected_port: u16 = 54321;

        let xport = (expected_port ^ ((STUN_MAGIC_COOKIE >> 16) as u16)).to_be_bytes();
        let ip_octets = expected_ip.octets();
        let xip = [
            ip_octets[0] ^ STUN_MAGIC_COOKIE_BYTES[0],
            ip_octets[1] ^ STUN_MAGIC_COOKIE_BYTES[1],
            ip_octets[2] ^ STUN_MAGIC_COOKIE_BYTES[2],
            ip_octets[3] ^ STUN_MAGIC_COOKIE_BYTES[3],
        ];

        // XOR-MAPPED-ADDRESS response
        let mut xor_pkt = Vec::new();
        xor_pkt.extend_from_slice(&STUN_BINDING_RESPONSE.to_be_bytes());
        xor_pkt.extend_from_slice(&12_u16.to_be_bytes());
        xor_pkt.extend_from_slice(&STUN_MAGIC_COOKIE_BYTES);
        xor_pkt.extend_from_slice(&tx_id);
        xor_pkt.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
        xor_pkt.extend_from_slice(&8_u16.to_be_bytes());
        xor_pkt.extend_from_slice(&[0x00, 0x01]);
        xor_pkt.extend_from_slice(&xport);
        xor_pkt.extend_from_slice(&xip);

        assert_eq!(
            parse_binding_response(&xor_pkt, &tx_id),
            Some(SocketAddr::new(IpAddr::V4(expected_ip), expected_port))
        );

        // Mismatched tx_id rejected
        assert_eq!(parse_binding_response(&xor_pkt, &[0xbb; 12]), None);

        // Truncated packet rejected
        assert_eq!(parse_binding_response(&xor_pkt[..19], &tx_id), None);

        // MAPPED-ADDRESS fallback
        let mut mapped_pkt = Vec::new();
        mapped_pkt.extend_from_slice(&STUN_BINDING_RESPONSE.to_be_bytes());
        mapped_pkt.extend_from_slice(&12_u16.to_be_bytes());
        mapped_pkt.extend_from_slice(&STUN_MAGIC_COOKIE_BYTES);
        mapped_pkt.extend_from_slice(&tx_id);
        mapped_pkt.extend_from_slice(&ATTR_MAPPED_ADDRESS.to_be_bytes());
        mapped_pkt.extend_from_slice(&8_u16.to_be_bytes());
        mapped_pkt.extend_from_slice(&[0x00, 0x01]);
        mapped_pkt.extend_from_slice(&expected_port.to_be_bytes());
        mapped_pkt.extend_from_slice(&ip_octets);

        assert_eq!(
            parse_binding_response(&mapped_pkt, &tx_id),
            Some(SocketAddr::new(IpAddr::V4(expected_ip), expected_port))
        );
    }

    #[test]
    fn parses_stun_urls_from_ice_servers_json() {
        let json = r#"[
            {"urls": "stun:stun.example.com"},
            {"urls": ["stuns:turn.example.com:5349?transport=tcp", "turn:relay.example.com:3478"]},
            {"urls": "stun:stun.example.com:3478"}
        ]"#;
        assert_eq!(
            parse_stun_servers_from_json(json),
            vec![
                "stun.example.com:3478".to_owned(),
                "turn.example.com:5349".to_owned(),
            ]
        );
        assert!(parse_stun_servers_from_json("not-json").is_empty());
    }

    #[test]
    fn parses_turn_servers_with_credentials_and_skips_incomplete_entries() {
        let json = r#"[
            {"urls": "stun:stun.example.com"},
            {"urls": ["turn:relay.example.com", "turns:relay.example.com:5349", "turn:relay2.example.com:3478?transport=udp"],
             "username": "user1", "credential": "pass1"},
            {"urls": "turn:nocreds.example.com:3478"},
            {"urls": "turn:nouser.example.com:3478", "credential": "x"}
        ]"#;
        assert_eq!(
            parse_turn_servers_from_json(json),
            vec![TurnServerConfig {
                urls: vec![
                    "relay.example.com:3478".to_owned(),
                    "relay2.example.com:3478".to_owned(),
                ],
                username: "user1".to_owned(),
                credential: "pass1".to_owned(),
            }]
        );
        assert!(parse_turn_servers_from_json("not-json").is_empty());
    }
}
