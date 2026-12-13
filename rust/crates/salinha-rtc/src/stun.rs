use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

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

/// Normaliza `host[:porta]` (hostname, IPv4 ou IPv6) anexando `default_port`
/// quando ausente. IPv6 entre colchetes já com porta é preservado; IPv6 sem
/// colchetes (forma inválida em URL, mas tolerada) ganha colchetes + porta
/// padrão em vez de ser confundido com `host:porta`.
fn normalize_host_port(host_port: &str, default_port: u16) -> String {
    let host_port = host_port.trim();
    if host_port.starts_with('[') {
        if host_port.contains("]:") {
            host_port.to_owned()
        } else {
            format!("{host_port}:{default_port}")
        }
    } else if host_port.parse::<SocketAddr>().is_ok() {
        host_port.to_owned()
    } else if host_port.parse::<Ipv6Addr>().is_ok() {
        format!("[{host_port}]:{default_port}")
    } else if host_port.contains(':') {
        host_port.to_owned()
    } else {
        format!("{host_port}:{default_port}")
    }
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
    Some(normalize_host_port(host_port, 3478))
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
///
/// `urls` contém **somente** `turn:` (UDP), que é o único transporte que
/// `TurnSession::establish` usa hoje — comportamento/compatibilidade
/// preservados. URLs `turns:` são parseadas/normalizadas em `tls_urls`
/// (porta padrão 5349) apenas como preparação: **não há transporte
/// TCP/TLS implementado**. Para usá-las falta, no integrador: socket TCP
/// dedicado + handshake TLS (rustls já é dependência do crate), framing
/// STUN/ChannelData sobre stream e roteamento no loop de recepção do
/// `peer_manager`, que hoje é um único socket UDP — fora do escopo da
/// Fase 2. Entradas só com `turns:` são devolvidas (com `urls` vazio)
/// para diagnóstico; `establish` as ignora na prática (nenhum URL UDP).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnServerConfig {
    pub urls: Vec<String>,
    /// URLs `turns:` normalizadas (`host:porta`), ainda sem transporte.
    pub tls_urls: Vec<String>,
    pub username: String,
    pub credential: String,
}

fn normalize_turn_url(raw_url: &str, tls: bool) -> Option<String> {
    let trimmed = raw_url.trim();
    let (rest, default_port) = if tls {
        (trimmed.strip_prefix("turns:")?, 5349)
    } else {
        (trimmed.strip_prefix("turn:")?, 3478)
    };
    let rest = rest.trim_start_matches('/').trim();
    if rest.is_empty() {
        return None;
    }
    let host_port = rest.split('?').next().unwrap_or(rest).trim();
    if host_port.is_empty() {
        return None;
    }
    Some(normalize_host_port(host_port, default_port))
}

/// Extrai entradas TURN com credenciais do JSON de ICE Servers.
/// `turn:` vai para `urls`; `turns:` vai para `tls_urls` (sem transporte
/// ainda — ver [`TurnServerConfig`]). URLs `stun:`/`stuns:` são ignoradas
/// aqui (STUN é tratado à parte).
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
        let mut urls: Vec<String> = Vec::new();
        let mut tls_urls: Vec<String> = Vec::new();
        let all_urls: Vec<String> = match entry.urls {
            IceUrls::One(u) => vec![u],
            IceUrls::Many(list) => list,
        };
        for u in &all_urls {
            let is_tls = u.trim().starts_with("turns:");
            if let Some(norm) = normalize_turn_url(u, is_tls) {
                let list = if is_tls { &mut tls_urls } else { &mut urls };
                if !list.contains(&norm) {
                    list.push(norm);
                }
            }
        }
        if urls.is_empty() && tls_urls.is_empty() {
            continue;
        }
        if !tls_urls.is_empty() {
            debug!(
                "[stun] {} URL(s) turns: preservada(s) em tls_urls, ainda sem transporte TCP/TLS",
                tls_urls.len()
            );
        }
        out.push(TurnServerConfig {
            urls,
            tls_urls,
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

/// Remove duplicatas de candidatos host preservando a ordem da primeira
/// ocorrência. IPv6 mapeado em IPv4 (`::ffff:a.b.c.d`) é normalizado para
/// IPv4 antes da comparação, para o mesmo host não gerar dois candidatos.
///
/// Helper puro para o integrador alimentar com as interfaces reais da
/// máquina (multi-interface): esta função não enumera NICs sozinha.
pub fn dedupe_host_ip_candidates(ips: Vec<IpAddr>) -> Vec<IpAddr> {
    let mut out: Vec<IpAddr> = Vec::new();
    for ip in ips {
        let ip = match ip {
            IpAddr::V6(v6) => {
                let s = v6.segments();
                if s[..5] == [0, 0, 0, 0, 0] && s[5] == 0xffff {
                    IpAddr::V4(Ipv4Addr::from((u32::from(s[6]) << 16) | u32::from(s[7])))
                } else {
                    IpAddr::V6(v6)
                }
            }
            v4 @ IpAddr::V4(_) => v4,
        };
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    out
}

/// IPs locais pelo caminho de saída padrão, via `connect()` UDP (não envia
/// pacotes; o SO escolhe a rota/interface de saída e revela o endereço
/// local): `8.8.8.8:80` para IPv4 e `[2620:0:2d0::9]:80` para IPv6.
/// Retorna no máximo um IP por família, já dedupado por
/// [`dedupe_host_ip_candidates`]; offline degrada para `vec![]`.
///
/// Limitação honesta: isto **não** enumera todas as interfaces/NICs —
/// só o IP primário de saída por família. Múltiplas interfaces de verdade
/// exigem enumeração de plataforma no integrador (`peer_manager`), que
/// pode então dedupar com [`dedupe_host_ip_candidates`].
pub fn probe_local_ips() -> Vec<IpAddr> {
    let mut out = Vec::new();
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(local) = sock.local_addr() {
                out.push(local.ip());
            }
        }
    }
    if let Ok(sock) = std::net::UdpSocket::bind("[::]:0") {
        if sock.connect("[2620:0:2d0::9]:80").is_ok() {
            if let Ok(local) = sock.local_addr() {
                out.push(local.ip());
            }
        }
    }
    dedupe_host_ip_candidates(out)
}

/// Seleciona alvos de descoberta STUN a partir dos endereços resolvidos:
/// no máximo um IPv4 e um IPv6 (o primeiro de cada família, na ordem).
/// Função pura, testável sem rede.
pub fn select_discovery_targets(resolved: &[SocketAddr]) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    let mut seen_v4 = false;
    let mut seen_v6 = false;
    for addr in resolved {
        let seen = if addr.is_ipv6() {
            &mut seen_v6
        } else {
            &mut seen_v4
        };
        if !*seen {
            *seen = true;
            out.push(*addr);
        }
        if seen_v4 && seen_v6 {
            break;
        }
    }
    out
}

/// Descobre endereços públicos reflexivos (srflx) via STUN Binding
/// Requests dentro de `timeout`, retornando no máximo um IPv4 e um IPv6.
///
/// O envio respeita a **família do socket do chamador**: um request só sai
/// para alvo da mesma família do `local_addr` do socket. Com o socket atual
/// do `peer_manager` (`0.0.0.0:0`, IPv4-only), alvos IPv6 são pulados (com
/// log) e nenhum srflx v6 é descoberto — para obtê-lo o integrador precisa
/// passar um socket IPv6/dual-stack. O parser XOR-MAPPED já aceita IPv6, e
/// a família do endereço mapeado nem sempre coincide com a do alvo
/// (RFC 8489 §6.3.3/§12), então o resultado é deduplicado pela família do
/// endereço *mapeado*, não do alvo.
///
/// Termina cedo quando todos os alvos que receberam o request responderam
/// (sem esperar o timeout à toa); senão coleta até `timeout` e devolve o
/// que chegou. Offline/sem resposta degrada para `vec![]`.
pub async fn discover_public_addrs(
    socket: &UdpSocket,
    stun_servers: &[String],
    timeout: Duration,
) -> Vec<SocketAddr> {
    if stun_servers.is_empty() || timeout.is_zero() {
        return Vec::new();
    }
    let deadline = Instant::now() + timeout;

    let mut resolved: Vec<SocketAddr> = Vec::new();
    for server in stun_servers {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        if let Ok(Ok(addrs)) = tokio::time::timeout(remaining, lookup_host(server.as_str())).await {
            resolved.extend(addrs);
        }
    }

    let targets = select_discovery_targets(&resolved);
    if targets.is_empty() {
        return Vec::new();
    }
    let Ok(local) = socket.local_addr() else {
        return Vec::new();
    };
    let local_is_v6 = local.is_ipv6();
    let skipped = targets
        .iter()
        .filter(|t| t.is_ipv6() != local_is_v6)
        .count();
    if skipped > 0 {
        debug!(
            "[stun] {skipped} alvo(s) de família diferente do socket ({local}) ignorado(s); IPv6 só é descoberto com socket IPv6/dual-stack"
        );
    }
    let send_targets: Vec<SocketAddr> = targets
        .into_iter()
        .filter(|t| t.is_ipv6() == local_is_v6)
        .collect();
    if send_targets.is_empty() {
        return Vec::new();
    }

    let tx_id: [u8; 12] = rand::random();
    let req = build_binding_request(tx_id);
    let mut sent: HashSet<SocketAddr> = HashSet::new();
    for target in &send_targets {
        if socket.send_to(&req, *target).await.is_ok() {
            sent.insert(*target);
        }
    }
    if sent.is_empty() {
        return Vec::new();
    }

    let mut collected: Vec<SocketAddr> = Vec::new();
    let mut responded: HashSet<SocketAddr> = HashSet::new();
    let mut buf = [0_u8; 512];
    loop {
        if sent.is_subset(&responded) {
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, socket.recv_from(&mut buf)).await {
            Ok(Ok((len, from))) => {
                responded.insert(from);
                if let Some(mapped) = parse_binding_response(&buf[..len], &tx_id) {
                    if !collected.iter().any(|a| a.is_ipv6() == mapped.is_ipv6()) {
                        debug!("[stun] discovered srflx address {mapped}");
                        collected.push(mapped);
                    }
                }
            }
            Ok(Err(err)) => {
                debug!("[stun] recv_from error during discovery: {err}");
                break;
            }
            Err(_) => break,
        }
    }
    collected
}

/// Wrapper de compatibilidade sobre [`discover_public_addrs`]: retorna um
/// único endereço, preferindo IPv4 quando presente (comportamento prático
/// anterior, pensado para o socket IPv4 do `peer_manager`).
pub async fn discover_public_addr(
    socket: &UdpSocket,
    stun_servers: &[String],
    timeout: Duration,
) -> Option<SocketAddr> {
    let addrs = discover_public_addrs(socket, stun_servers, timeout).await;
    let v4 = addrs.iter().find(|a| !a.is_ipv6()).copied();
    v4.or_else(|| addrs.into_iter().next())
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
                tls_urls: vec!["relay.example.com:5349".to_owned()],
                username: "user1".to_owned(),
                credential: "pass1".to_owned(),
            }]
        );
        assert!(parse_turn_servers_from_json("not-json").is_empty());
    }

    #[test]
    fn parses_turns_only_entries_and_ipv6_url_normalization() {
        let json = r#"[
            {"urls": ["turns:secure.example.com", "turns:[2001:db8::10]", "turns:[2001:db8::11]:5350", "turn:[2001:db8::12]", "turn:2001:db8::13"],
             "username": "u", "credential": "p"},
            {"urls": "turns:only-tls.example.com:5349", "username": "u2", "credential": "p2"}
        ]"#;
        let parsed = parse_turn_servers_from_json(json);
        assert_eq!(parsed.len(), 2);
        // turns: sem porta ganha 5349; [v6] sem porta idem.
        assert_eq!(
            parsed[0].tls_urls,
            vec![
                "secure.example.com:5349".to_owned(),
                "[2001:db8::10]:5349".to_owned(),
                "[2001:db8::11]:5350".to_owned(),
            ]
        );
        // turn: [v6] sem porta ganha 3478; v6 sem colchetes é tolerado.
        assert_eq!(
            parsed[0].urls,
            vec![
                "[2001:db8::12]:3478".to_owned(),
                "[2001:db8::13]:3478".to_owned(),
            ]
        );
        // Entrada só com turns: é preservada (urls vazio) para o integrador.
        assert!(parsed[1].urls.is_empty());
        assert_eq!(
            parsed[1].tls_urls,
            vec!["only-tls.example.com:5349".to_owned()]
        );

        // STUN: mesma normalização IPv6, porta padrão 3478.
        let stun = parse_stun_servers_from_json(
            r#"[{"urls": ["stun:[2001:db8::1]", "stun:2001:db8::2", "stun:[2001:db8::3]:5353"]}]"#,
        );
        assert_eq!(
            stun,
            vec![
                "[2001:db8::1]:3478".to_owned(),
                "[2001:db8::2]:3478".to_owned(),
                "[2001:db8::3]:5353".to_owned(),
            ]
        );
    }

    #[test]
    fn parses_ipv6_xor_mapped_address() {
        let tx_id = [0x5au8; 12];
        let expected = SocketAddr::new(
            IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0x1234, 0x5678, 1, 2, 3, 4)),
            62000,
        );
        let xport = (62000u16 ^ ((STUN_MAGIC_COOKIE >> 16) as u16)).to_be_bytes();
        let mut xip = [0u8; 16];
        if let IpAddr::V6(v6) = expected.ip() {
            for (i, b) in v6.octets().iter().enumerate() {
                let mask = if i < 4 {
                    STUN_MAGIC_COOKIE_BYTES[i]
                } else {
                    tx_id[i - 4]
                };
                xip[i] = b ^ mask;
            }
        }
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&STUN_BINDING_RESPONSE.to_be_bytes());
        pkt.extend_from_slice(&24_u16.to_be_bytes());
        pkt.extend_from_slice(&STUN_MAGIC_COOKIE_BYTES);
        pkt.extend_from_slice(&tx_id);
        pkt.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
        pkt.extend_from_slice(&20_u16.to_be_bytes());
        pkt.extend_from_slice(&[0x00, 0x02]);
        pkt.extend_from_slice(&xport);
        pkt.extend_from_slice(&xip);
        assert_eq!(parse_binding_response(&pkt, &tx_id), Some(expected));
    }

    #[test]
    fn dedupes_host_candidates_preserving_order_and_normalizing_mapped() {
        let v4: IpAddr = "192.0.2.1".parse().unwrap();
        let mapped: IpAddr = "::ffff:192.0.2.1".parse().unwrap();
        let v6: IpAddr = "2001:db8::1".parse().unwrap();
        assert_eq!(
            dedupe_host_ip_candidates(vec![v4, mapped, v6, v4, v6]),
            vec![v4, v6]
        );
        assert!(dedupe_host_ip_candidates(vec![]).is_empty());
    }

    #[test]
    fn probes_local_ips_without_panicking_and_deduped() {
        let ips = probe_local_ips();
        assert_eq!(ips.len(), dedupe_host_ip_candidates(ips.clone()).len());
        assert!(ips.iter().all(|ip| !ip.is_unspecified()));
    }

    #[test]
    fn selects_at_most_one_target_per_family() {
        let v4a: SocketAddr = "192.0.2.1:3478".parse().unwrap();
        let v4b: SocketAddr = "192.0.2.2:3478".parse().unwrap();
        let v6a: SocketAddr = "[2001:db8::1]:3478".parse().unwrap();
        let v6b: SocketAddr = "[2001:db8::2]:3478".parse().unwrap();
        assert_eq!(
            select_discovery_targets(&[v4a, v6a, v4b, v6b, v4a]),
            vec![v4a, v6a]
        );
        assert_eq!(select_discovery_targets(&[v6b]), vec![v6b]);
        assert!(select_discovery_targets(&[]).is_empty());
    }

    /// Sobe um servidor STUN falso em loopback que responde com `mapped`.
    async fn spawn_fake_stun_server(mapped: SocketAddr) -> SocketAddr {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            loop {
                let Ok((len, from)) = server.recv_from(&mut buf).await else {
                    return;
                };
                if len < 20 {
                    continue;
                }
                let mut tx_id = [0u8; 12];
                tx_id.copy_from_slice(&buf[8..20]);
                let mut resp = Vec::new();
                resp.extend_from_slice(&STUN_BINDING_RESPONSE.to_be_bytes());
                let value = match mapped.ip() {
                    IpAddr::V4(v4) => {
                        let mut v = vec![0x00, 0x01];
                        v.extend_from_slice(
                            &(mapped.port() ^ ((STUN_MAGIC_COOKIE >> 16) as u16)).to_be_bytes(),
                        );
                        for (i, b) in v4.octets().iter().enumerate() {
                            v.push(b ^ STUN_MAGIC_COOKIE_BYTES[i]);
                        }
                        v
                    }
                    IpAddr::V6(v6) => {
                        let mut v = vec![0x00, 0x02];
                        v.extend_from_slice(
                            &(mapped.port() ^ ((STUN_MAGIC_COOKIE >> 16) as u16)).to_be_bytes(),
                        );
                        for (i, b) in v6.octets().iter().enumerate() {
                            let mask = if i < 4 {
                                STUN_MAGIC_COOKIE_BYTES[i]
                            } else {
                                tx_id[i - 4]
                            };
                            v.push(b ^ mask);
                        }
                        v
                    }
                };
                resp.extend_from_slice(&((value.len() + 4) as u16).to_be_bytes());
                resp.extend_from_slice(&STUN_MAGIC_COOKIE_BYTES);
                resp.extend_from_slice(&tx_id);
                resp.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
                resp.extend_from_slice(&(value.len() as u16).to_be_bytes());
                resp.extend_from_slice(&value);
                let _ = server.send_to(&resp, from).await;
            }
        });
        addr
    }

    #[tokio::test]
    async fn discovers_public_addrs_ipv4_and_wrapper() {
        let expected: SocketAddr = "203.0.113.45:54321".parse().unwrap();
        let server_addr = spawn_fake_stun_server(expected).await;
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let servers = vec![server_addr.to_string()];
        let found = discover_public_addrs(&socket, &servers, Duration::from_secs(2)).await;
        assert_eq!(found, vec![expected]);
        let single = discover_public_addr(&socket, &servers, Duration::from_secs(2)).await;
        assert_eq!(single, Some(expected));
    }

    #[tokio::test]
    async fn discovers_ipv6_mapped_addr_over_ipv4_socket() {
        // Família do mapeado independe da do alvo (RFC 8489 §6.3.3): mesmo
        // com socket IPv4, um XOR-MAPPED IPv6 na resposta é aceito.
        let expected: SocketAddr = "[2001:db8:1::99]:62000".parse().unwrap();
        let server_addr = spawn_fake_stun_server(expected).await;
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let found =
            discover_public_addrs(&socket, &[server_addr.to_string()], Duration::from_secs(2))
                .await;
        assert_eq!(found, vec![expected]);
    }
}
