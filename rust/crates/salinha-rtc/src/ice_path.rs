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
    for line in remote_candidate_lines {
        if sdp_line_matches_addr(line, addr) {
            return sdp_typ_label(line).unwrap_or("unknown");
        }
    }
    if addr.ip().is_unspecified() {
        return "unknown";
    }
    "unknown"
}

fn sdp_typ_label(candidate: &str) -> Option<&'static str> {
    let lower = candidate.to_ascii_lowercase();
    if lower.contains(" typ relay") {
        Some("relay")
    } else if lower.contains(" typ srflx") {
        Some("srflx")
    } else if lower.contains(" typ prflx") {
        Some("prflx")
    } else if lower.contains(" typ host") {
        Some("host")
    } else {
        None
    }
}

fn sdp_line_matches_addr(candidate: &str, addr: SocketAddr) -> bool {
    let ip = addr.ip().to_string();
    let port = addr.port().to_string();
    candidate.contains(&ip) && candidate.contains(&port)
}

pub fn pair_changed(prev: Option<&IcePathSummary>, next: &IcePathSummary) -> bool {
    prev.map(|p| p != next).unwrap_or(true)
}
