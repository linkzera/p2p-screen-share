use std::net::SocketAddr;

use str0m::stats::CandidatePairStats;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IcePathSummary {
    pub local_kind: &'static str,
    pub remote_kind: &'static str,
    pub transport: &'static str,
    pub local_addr: SocketAddr,
    pub remote_addr: SocketAddr,
}

impl IcePathSummary {
    pub fn uses_turn_relay(&self) -> bool {
        self.local_kind == "relay" || self.remote_kind == "relay"
    }

    pub fn log_label(&self) -> String {
        format!(
            "ICE par selecionado peer {} local={} remote={} transport={} ({} <-> {})",
            "path",
            self.local_kind,
            self.remote_kind,
            self.transport,
            self.local_addr,
            self.remote_addr
        )
    }
}

fn transport_label(proto: str0m::net::Protocol) -> &'static str {
    match proto {
        str0m::net::Protocol::Udp => "udp",
        str0m::net::Protocol::Tcp => "tcp",
        _ => "unknown",
    }
}

/// Infers candidate kinds by matching selected pair addresses with known locals
/// and parsing remote SDP candidates when available.
pub fn summarize_selected_pair(
    pair: &CandidatePairStats,
    local_turn_relayed: Option<SocketAddr>,
    remote_candidate_lines: &[String],
) -> IcePathSummary {
    let local_kind = classify_local(pair.local.addr, local_turn_relayed);
    let remote_kind = classify_remote(pair.remote.addr, remote_candidate_lines);
    IcePathSummary {
        local_kind,
        remote_kind,
        transport: transport_label(pair.protocol),
        local_addr: pair.local.addr,
        remote_addr: pair.remote.addr,
    }
}

fn classify_local(addr: SocketAddr, turn_relayed: Option<SocketAddr>) -> &'static str {
    if turn_relayed == Some(addr) {
        return "relay";
    }
    if addr.ip().is_loopback() {
        return "host";
    }
    "host"
}

fn classify_remote(addr: SocketAddr, remote_candidate_lines: &[String]) -> &'static str {
    let mut fallback = "unknown";
    for line in remote_candidate_lines {
        if let Some((typ, matched)) = sdp_typ_for_endpoint(line, addr) {
            if matched {
                if typ.eq_ignore_ascii_case("relay") {
                    return "relay";
                }
                fallback = sdp_typ_label(typ).unwrap_or(fallback);
            }
        }
    }
    if fallback != "unknown" {
        return fallback;
    }
    if addr.ip().is_unspecified() {
        return "unknown";
    }
    "unknown"
}

fn sdp_typ_label(typ: &str) -> Option<&'static str> {
    match typ.to_ascii_lowercase().as_str() {
        "relay" => Some("relay"),
        "srflx" => Some("srflx"),
        "prflx" => Some("prflx"),
        "host" => Some("host"),
        _ => None,
    }
}

fn sdp_typ_for_endpoint(candidate: &str, addr: SocketAddr) -> Option<(&str, bool)> {
    let lower = candidate.to_ascii_lowercase();
    if !lower.contains("candidate:") {
        return None;
    }
    let parts: Vec<&str> = candidate.split_whitespace().collect();
    if parts.len() < 8 {
        return None;
    }
    let ip = parts.get(4)?;
    let port: u16 = parts.get(5)?.parse().ok()?;
    let typ_idx = parts.iter().position(|p| *p == "typ")?;
    let typ = parts.get(typ_idx + 1)?;
    let matched = endpoint_matches_addr(addr, ip, port);
    Some((typ, matched))
}

fn endpoint_matches_addr(addr: SocketAddr, ip: &str, port: u16) -> bool {
    if addr.port() != port {
        return false;
    }
    match addr.ip() {
        std::net::IpAddr::V4(v4) => ip == v4.to_string(),
        std::net::IpAddr::V6(v6) => {
            if ip == v6.to_string() {
                return true;
            }
            if let Ok(parsed) = ip.parse::<std::net::IpAddr>() {
                parsed == std::net::IpAddr::V6(v6)
            } else {
                false
            }
        }
    }
}

pub fn pair_changed(prev: Option<&IcePathSummary>, next: &IcePathSummary) -> bool {
    prev.map(|p| p != next).unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn matches_candidate_endpoint_not_substring() {
        let line =
            "candidate:1 1 udp 2130706431 192.168.1.10 54321 typ host generation 0".to_string();
        let addr = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 10), 54321));
        let remote = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 1), 9));
        assert_eq!(classify_remote(addr, &[line.clone()]), "host");
        assert_eq!(classify_remote(remote, &[line]), "unknown");
    }

    #[test]
    fn prefers_relay_when_endpoint_matches() {
        let relay = "candidate:2 1 udp 1 10.0.0.2 9 typ relay raddr 0.0.0.0 rport 0".to_string();
        let addr = SocketAddr::from((Ipv4Addr::new(10, 0, 0, 2), 9));
        assert_eq!(classify_remote(addr, &[relay]), "relay");
    }

    #[test]
    fn ipv6_endpoint_match() {
        let line = "candidate:1 1 udp 1 2001:db8::1 3478 typ srflx".to_string();
        let addr = SocketAddr::from((Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 1), 3478));
        assert_eq!(classify_remote(addr, &[line]), "srflx");
    }
}
