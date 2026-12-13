//! Cliente TURN (RFC 8656) sobre UDP para candidatos ICE relayed.
//!
//! O `str0m` é Sans-I/O e deixa o TURN (assim como STUN e enumeração de NIC)
//! para o embedder. Este módulo aloca um endereço relayed no servidor TURN
//! com o próprio socket UDP da sessão, publica-o como `Candidate::relayed` e
//! roteia os `Transmit`s do `str0m` cuja origem é o endereço relayed via
//! ChannelData (com Send/Data indications como fallback).
//!
//! Suportado: `turn:` sobre UDP com credenciais long-term. `turns:` (TLS) e
//! TCP são ignorados com aviso.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use thiserror::Error;
use tokio::net::{lookup_host, UdpSocket};
use tracing::{debug, warn};

use crate::stun::TurnServerConfig;

const MAGIC_COOKIE: u32 = 0x2112_A442;
const MAGIC_BYTES: [u8; 4] = MAGIC_COOKIE.to_be_bytes();

// Tipos de mensagem STUN (RFC 8489 §6).
const ALLOCATE_REQUEST: u16 = 0x0003;
const REFRESH_REQUEST: u16 = 0x0004;
const CREATE_PERMISSION_REQUEST: u16 = 0x0008;
const CHANNEL_BIND_REQUEST: u16 = 0x0009;
const SEND_INDICATION: u16 = 0x0016;
const DATA_INDICATION: u16 = 0x0017;

// Atributos.
const ATTR_USERNAME: u16 = 0x0006;
const ATTR_MESSAGE_INTEGRITY: u16 = 0x0008;
const ATTR_ERROR_CODE: u16 = 0x0009;
const ATTR_CHANNEL_NUMBER: u16 = 0x000C;
const ATTR_LIFETIME: u16 = 0x000D;
const ATTR_XOR_PEER_ADDRESS: u16 = 0x0012;
const ATTR_DATA: u16 = 0x0013;
const ATTR_REALM: u16 = 0x0014;
const ATTR_NONCE: u16 = 0x0015;
const ATTR_XOR_RELAYED_ADDRESS: u16 = 0x0016;
const ATTR_REQUESTED_TRANSPORT: u16 = 0x0019;
const ATTR_PASSWORD_ALGORITHM: u16 = 0x001D;
const ATTR_MESSAGE_INTEGRITY_SHA256: u16 = 0x001C;
const ATTR_PASSWORD_ALGORITHMS: u16 = 0x8002;
const PASSWORD_ALGORITHM_MD5: u16 = 0x0001;
const NONCE_COOKIE_PREFIX: &[u8] = b"obMatJos2";

const FIRST_CHANNEL_NUMBER: u16 = 0x4000;
const MAX_CHANNEL_NUMBER: u16 = 0x7FFE;
const PERMISSION_LIFETIME: Duration = Duration::from_secs(300);
const CHANNEL_LIFETIME: Duration = Duration::from_secs(600);
const CONTROL_TIMEOUT: Duration = Duration::from_millis(1500);
const CONTROL_RETRIES: u32 = 1;

#[derive(Debug, Error)]
pub enum TurnError {
    #[error("TURN timeout com {0}")]
    Timeout(SocketAddr),
    #[error("TURN recusou a alocação (erro {0})")]
    ServerError(u16),
    #[error("TURN: credenciais rejeitadas")]
    AuthFailed,
    #[error("TURN: resposta inválida ({0})")]
    Protocol(String),
    #[error("TURN expirado")]
    Expired,
    #[error("I/O TURN: {0}")]
    Io(#[from] std::io::Error),
}

/// Mídia recebida via relay.
#[derive(Debug)]
pub struct TurnMedia {
    pub peer: SocketAddr,
    pub payload: Vec<u8>,
}

// ---------------------------------------------------------------------------
// MD5 (RFC 1321) — somente para derivação da chave long-term do TURN
// (MD5(username ":" realm ":" password)). Implementação local para não
// puxar dependência nova; validada com os vetores da RFC 1321.
// ---------------------------------------------------------------------------

mod md5 {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, //
        5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, //
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, //
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];

    use std::sync::OnceLock;

    /// K[i] := floor(2^32 × abs(sin(i+1))) — definição da RFC 1321 §3.4.
    /// Calculado em runtime uma única vez: correto por construção, sem
    /// depender de transcrição manual da tabela.
    fn k_table() -> &'static [u32; 64] {
        static K: OnceLock<[u32; 64]> = OnceLock::new();
        K.get_or_init(|| {
            let mut k = [0u32; 64];
            for (i, v) in k.iter_mut().enumerate() {
                let s = ((i + 1) as f64).sin().abs();
                *v = (s * 4294967296.0) as u32;
            }
            k
        })
    }

    pub fn digest(input: &[u8]) -> [u8; 16] {
        let mut state = [0x6745_2301u32, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
        let mut msg = input.to_vec();
        let bit_len = (input.len() as u64).wrapping_mul(8);
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bit_len.to_le_bytes());

        // Padding acima garante múltiplo de 64.
        debug_assert!(msg.len().is_multiple_of(64));
        for chunk in msg.as_chunks::<64>().0 {
            let mut m = [0u32; 16];
            for (i, w) in m.iter_mut().enumerate() {
                *w = u32::from_le_bytes([
                    chunk[4 * i],
                    chunk[4 * i + 1],
                    chunk[4 * i + 2],
                    chunk[4 * i + 3],
                ]);
            }
            let (mut a, mut b, mut c, mut d) = (state[0], state[1], state[2], state[3]);
            let k = k_table();
            for i in 0..64 {
                let (f, g) = match i {
                    0..=15 => ((b & c) | ((!b) & d), i),
                    16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                    32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                    _ => (c ^ (b | (!d)), (7 * i) % 16),
                };
                let sum = a.wrapping_add(f).wrapping_add(k[i]).wrapping_add(m[g]);
                a = d;
                d = c;
                c = b;
                b = b.wrapping_add(sum.rotate_left(S[i]));
            }
            state[0] = state[0].wrapping_add(a);
            state[1] = state[1].wrapping_add(b);
            state[2] = state[2].wrapping_add(c);
            state[3] = state[3].wrapping_add(d);
        }

        let mut out = [0u8; 16];
        for (i, &w) in state.iter().enumerate() {
            out[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        out
    }
}

/// Chave long-term TURN: MD5(username ":" realm ":" password).
fn long_term_key(username: &str, realm: &[u8], password: &str) -> [u8; 16] {
    let mut input = Vec::with_capacity(username.len() + realm.len() + password.len() + 2);
    input.extend_from_slice(username.as_bytes());
    input.push(b':');
    input.extend_from_slice(realm);
    input.push(b':');
    input.extend_from_slice(password.as_bytes());
    md5::digest(&input)
}

type HmacSha1 = Hmac<Sha1>;

// ---------------------------------------------------------------------------
// Codec STUN mínimo para TURN
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Attr<'a> {
    Username(&'a [u8]),
    Realm(&'a [u8]),
    Nonce(&'a [u8]),
    RequestedTransportUdp,
    Lifetime(u32),
    PasswordAlgorithmMd5,
    PasswordAlgorithms(&'a [u8]),
    XorPeerAddress(SocketAddr),
    ChannelNumber(u16),
    Data(&'a [u8]),
}

fn put_attr(out: &mut Vec<u8>, attr_type: u16, value: &[u8]) {
    out.extend_from_slice(&attr_type.to_be_bytes());
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value);
    let pad = (4 - value.len() % 4) % 4;
    out.extend(std::iter::repeat_n(0, pad));
}

fn encode_xor_address(addr: SocketAddr, tx_id: &[u8; 12]) -> Vec<u8> {
    let mut val = Vec::with_capacity(20);
    match addr.ip() {
        IpAddr::V4(v4) => {
            val.push(0x00);
            val.push(0x01);
            val.extend_from_slice(&((addr.port() ^ ((MAGIC_COOKIE >> 16) as u16)).to_be_bytes()));
            for (i, &b) in v4.octets().iter().enumerate() {
                val.push(b ^ MAGIC_BYTES[i]);
            }
        }
        IpAddr::V6(v6) => {
            val.push(0x00);
            val.push(0x02);
            val.extend_from_slice(&((addr.port() ^ ((MAGIC_COOKIE >> 16) as u16)).to_be_bytes()));
            for (i, &b) in v6.octets().iter().enumerate() {
                let mask = if i < 4 { MAGIC_BYTES[i] } else { tx_id[i - 4] };
                val.push(b ^ mask);
            }
        }
    }
    val
}

fn encode_attr(attr: &Attr<'_>, tx_id: &[u8; 12], out: &mut Vec<u8>) {
    match attr {
        Attr::Username(v) => put_attr(out, ATTR_USERNAME, v),
        Attr::Realm(v) => put_attr(out, ATTR_REALM, v),
        Attr::Nonce(v) => put_attr(out, ATTR_NONCE, v),
        Attr::RequestedTransportUdp => {
            put_attr(out, ATTR_REQUESTED_TRANSPORT, &17u32.to_be_bytes())
        }
        Attr::Lifetime(secs) => put_attr(out, ATTR_LIFETIME, &secs.to_be_bytes()),
        Attr::PasswordAlgorithmMd5 => put_attr(
            out,
            ATTR_PASSWORD_ALGORITHM,
            &[0, PASSWORD_ALGORITHM_MD5 as u8, 0, 0],
        ),
        Attr::PasswordAlgorithms(value) => put_attr(out, ATTR_PASSWORD_ALGORITHMS, value),
        Attr::XorPeerAddress(addr) => put_attr(
            out,
            ATTR_XOR_PEER_ADDRESS,
            &encode_xor_address(*addr, tx_id),
        ),
        Attr::ChannelNumber(n) => {
            let mut v = [0u8; 4];
            v[0..2].copy_from_slice(&n.to_be_bytes());
            put_attr(out, ATTR_CHANNEL_NUMBER, &v);
        }
        Attr::Data(v) => put_attr(out, ATTR_DATA, v),
    }
}

/// HMAC da mensagem anterior ao atributo MESSAGE-INTEGRITY. O header length é
/// ajustado para incluir o atributo MI, mas o atributo e seu valor não entram
/// no cálculo (RFC 8489 §14.5).
fn message_integrity(prefix: &[u8], key: &[u8]) -> [u8; 20] {
    debug_assert!(prefix.len() >= 20);
    let message_len = (prefix.len() - 20 + 4 + 20) as u16;
    let mut covered = prefix.to_vec();
    covered[2..4].copy_from_slice(&message_len.to_be_bytes());

    let mut mac = HmacSha1::new_from_slice(key).expect("HMAC aceita qualquer tamanho de chave");
    mac.update(&covered);
    mac.finalize().into_bytes().into()
}

/// Monta request STUN com MESSAGE-INTEGRITY (HMAC-SHA1 com a chave dada).
/// A MI é sempre o último atributo (sem FINGERPRINT).
fn encode_request(msg_type: u16, tx_id: [u8; 12], attrs: &[Attr<'_>], key: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(128);
    buf.extend_from_slice(&msg_type.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());
    buf.extend_from_slice(&MAGIC_BYTES);
    buf.extend_from_slice(&tx_id);
    for attr in attrs {
        encode_attr(attr, &tx_id, &mut buf);
    }
    // O tamanho final inclui a MI; o HMAC cobre somente os bytes anteriores
    // ao atributo, usando esse length ajustado no header.
    let mac = message_integrity(&buf, key);
    let total_len = (buf.len() - 20 + 4 + 20) as u16;
    buf[2..4].copy_from_slice(&total_len.to_be_bytes());
    buf.extend_from_slice(&ATTR_MESSAGE_INTEGRITY.to_be_bytes());
    buf.extend_from_slice(&20u16.to_be_bytes());
    buf.extend_from_slice(&mac);
    buf
}

/// Monta indication STUN sem autenticação (Send/Data).
fn encode_indication(msg_type: u16, tx_id: [u8; 12], attrs: &[Attr<'_>]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(128);
    buf.extend_from_slice(&msg_type.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());
    buf.extend_from_slice(&MAGIC_BYTES);
    buf.extend_from_slice(&tx_id);
    for attr in attrs {
        encode_attr(attr, &tx_id, &mut buf);
    }
    let total_len = (buf.len() - 20) as u16;
    buf[2..4].copy_from_slice(&total_len.to_be_bytes());
    buf
}

fn is_stun_message(bytes: &[u8]) -> bool {
    bytes.len() >= 20 && bytes[0] & 0xC0 == 0x00 && bytes[4..8] == MAGIC_BYTES
}

fn msg_class(msg_type: u16) -> u8 {
    (((msg_type >> 4) & 0x01) | (((msg_type >> 8) & 0x01) << 1)) as u8
}

struct ParsedMessage<'a> {
    msg_type: u16,
    tx_id: [u8; 12],
    attrs: Vec<(u16, &'a [u8])>,
    raw: &'a [u8],
}

fn parse_message(raw: &[u8]) -> Option<ParsedMessage<'_>> {
    if !is_stun_message(raw) {
        return None;
    }
    let msg_type = u16::from_be_bytes([raw[0], raw[1]]);
    let msg_len = u16::from_be_bytes([raw[2], raw[3]]) as usize;
    if raw.len() < 20 + msg_len {
        return None;
    }
    let end = 20 + msg_len;
    let mut tx_id = [0u8; 12];
    tx_id.copy_from_slice(&raw[8..20]);
    let mut attrs = Vec::new();
    let mut offset = 20;
    let mut integrity_boundary_seen = false;
    while offset + 4 <= end {
        let attr_type = u16::from_be_bytes([raw[offset], raw[offset + 1]]);
        let attr_len = u16::from_be_bytes([raw[offset + 2], raw[offset + 3]]) as usize;
        let value_start = offset + 4;
        let value_end = value_start + attr_len;
        if value_end > end {
            return None;
        }
        if !integrity_boundary_seen {
            attrs.push((attr_type, &raw[value_start..value_end]));
        }
        if attr_type == ATTR_MESSAGE_INTEGRITY || attr_type == ATTR_MESSAGE_INTEGRITY_SHA256 {
            integrity_boundary_seen = true;
        }
        offset = value_start + ((attr_len + 3) & !3);
    }
    Some(ParsedMessage {
        msg_type,
        tx_id,
        attrs,
        raw: &raw[..end],
    })
}

fn find_attr<'a>(msg: &'a ParsedMessage<'a>, attr_type: u16) -> Option<&'a [u8]> {
    msg.attrs
        .iter()
        .find(|(t, _)| *t == attr_type)
        .map(|(_, v)| *v)
}

fn append_auth_attrs<'a>(
    attrs: &mut Vec<Attr<'a>>,
    username: &'a [u8],
    realm: &'a [u8],
    nonce: &'a [u8],
    password_algorithms: Option<&'a [u8]>,
) {
    attrs.push(Attr::Username(username));
    attrs.push(Attr::Realm(realm));
    attrs.push(Attr::Nonce(nonce));
    if let Some(algorithms) = password_algorithms {
        attrs.push(Attr::PasswordAlgorithms(algorithms));
        attrs.push(Attr::PasswordAlgorithmMd5);
    }
}

/// Returns `None` for malformed lists, otherwise whether MD5 with no
/// parameters is offered. SHA-256-only deployments are rejected rather than
/// silently downgraded because this client currently supports legacy MD5.
fn password_algorithms_support_md5(value: &[u8]) -> Option<bool> {
    let mut offset = 0;
    let mut supports_md5 = false;
    while offset < value.len() {
        if offset + 4 > value.len() {
            return None;
        }
        let algorithm = u16::from_be_bytes([value[offset], value[offset + 1]]);
        let parameters_len = u16::from_be_bytes([value[offset + 2], value[offset + 3]]) as usize;
        let padded_len = (parameters_len + 3) & !3;
        let parameters_start = offset + 4;
        if parameters_start + padded_len > value.len() {
            return None;
        }
        if algorithm == PASSWORD_ALGORITHM_MD5 && parameters_len == 0 {
            supports_md5 = true;
        }
        offset = parameters_start + padded_len;
    }
    Some(supports_md5)
}

#[derive(Debug, Clone, Copy)]
struct NonceSecurityFeatures {
    password_algorithms: bool,
    username_anonymity: bool,
}

fn base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn nonce_security_features(nonce: &[u8]) -> Result<Option<NonceSecurityFeatures>, TurnError> {
    if !nonce.starts_with(NONCE_COOKIE_PREFIX) {
        return Ok(None);
    }
    if nonce.len() < NONCE_COOKIE_PREFIX.len() + 4 {
        return Err(TurnError::Protocol("nonce cookie truncado".into()));
    }
    let encoded = &nonce[NONCE_COOKIE_PREFIX.len()..NONCE_COOKIE_PREFIX.len() + 4];
    let values = [
        base64_value(encoded[0]),
        base64_value(encoded[1]),
        base64_value(encoded[2]),
        base64_value(encoded[3]),
    ];
    let [Some(a), Some(b), Some(c), Some(d)] = values else {
        return Err(TurnError::Protocol("nonce cookie inválido".into()));
    };
    let feature_bytes = [(a << 2) | (b >> 4), (b << 4) | (c >> 2), (c << 6) | d];
    if feature_bytes[0] & 0x3f != 0 || feature_bytes[1] != 0 || feature_bytes[2] != 0 {
        return Err(TurnError::Protocol(
            "nonce cookie exige recurso TURN não suportado".into(),
        ));
    }
    Ok(Some(NonceSecurityFeatures {
        password_algorithms: feature_bytes[0] & 0x80 != 0,
        username_anonymity: feature_bytes[0] & 0x40 != 0,
    }))
}

fn negotiate_password_algorithms(
    nonce: &[u8],
    algorithms: Option<&[u8]>,
) -> Result<Option<Vec<u8>>, TurnError> {
    let features = nonce_security_features(nonce)?;
    if features.is_some_and(|f| f.username_anonymity) {
        return Err(TurnError::Protocol(
            "TURN exige username anônimo, não suportado".into(),
        ));
    }
    let feature_enabled = features.is_some_and(|f| f.password_algorithms);
    if feature_enabled != algorithms.is_some() {
        return Err(TurnError::Protocol(
            "PASSWORD-ALGORITHMS não corresponde ao nonce cookie".into(),
        ));
    }
    let Some(algorithms) = algorithms else {
        return Ok(None);
    };
    match password_algorithms_support_md5(algorithms) {
        Some(true) => Ok(Some(algorithms.to_vec())),
        Some(false) => Err(TurnError::Protocol(
            "servidor TURN não oferece o algoritmo de senha MD5 compatível".into(),
        )),
        None => Err(TurnError::Protocol("PASSWORD-ALGORITHMS inválido".into())),
    }
}

/// Verifica a MESSAGE-INTEGRITY com a chave long-term dada.
fn verify_integrity(msg: &ParsedMessage<'_>, key: &[u8]) -> bool {
    // Localiza a MI; seu header e valor não entram no HMAC. O header length
    // usado no cálculo, porém, inclui a MI (RFC 8489 §14.5).
    let mut offset = 20;
    let end = msg.raw.len();
    let mut mi_offsets = None;
    while offset + 4 <= end {
        let attr_type = u16::from_be_bytes([msg.raw[offset], msg.raw[offset + 1]]);
        let attr_len = u16::from_be_bytes([msg.raw[offset + 2], msg.raw[offset + 3]]) as usize;
        let value_start = offset + 4;
        if value_start + attr_len > end {
            return false;
        }
        if attr_type == ATTR_MESSAGE_INTEGRITY {
            if attr_len != 20 {
                return false;
            }
            mi_offsets = Some((offset, value_start));
            break;
        }
        offset = value_start + ((attr_len + 3) & !3);
    }
    let Some((mi_attr_offset, mi_value_offset)) = mi_offsets else {
        return false;
    };
    let expected = message_integrity(&msg.raw[..mi_attr_offset], key);
    expected.as_slice() == &msg.raw[mi_value_offset..mi_value_offset + 20]
}

fn parse_error_code(value: &[u8]) -> Option<u16> {
    if value.len() < 4 {
        return None;
    }
    let class = value[2];
    let number = value[3];
    if !(3..=6).contains(&class) || number > 99 {
        return None;
    }
    Some(u16::from(class) * 100 + u16::from(number))
}

fn decode_xor_address(value: &[u8], tx_id: &[u8; 12]) -> Option<SocketAddr> {
    if value.len() < 4 {
        return None;
    }
    let family = value[1];
    let port = u16::from_be_bytes([value[2], value[3]]) ^ ((MAGIC_COOKIE >> 16) as u16);
    match family {
        0x01 if value.len() >= 8 => {
            let ip = Ipv4Addr::new(
                value[4] ^ MAGIC_BYTES[0],
                value[5] ^ MAGIC_BYTES[1],
                value[6] ^ MAGIC_BYTES[2],
                value[7] ^ MAGIC_BYTES[3],
            );
            Some(SocketAddr::new(IpAddr::V4(ip), port))
        }
        0x02 if value.len() >= 20 => {
            let mut octets = [0u8; 16];
            for i in 0..16 {
                let mask = if i < 4 { MAGIC_BYTES[i] } else { tx_id[i - 4] };
                octets[i] = value[4 + i] ^ mask;
            }
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        _ => None,
    }
}

/// Monta ChannelData (RFC 8656 §3.6): número + tamanho + dados.
fn encode_channel_data(channel: u16, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + data.len());
    out.extend_from_slice(&channel.to_be_bytes());
    out.extend_from_slice(&(data.len() as u16).to_be_bytes());
    out.extend_from_slice(data);
    out
}

fn is_channel_data(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && (bytes[0] & 0xC0) == 0x40
}

// ---------------------------------------------------------------------------
// Sessão TURN vinculada a um socket UDP da sessão WebRTC
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct ChannelState {
    number: u16,
    refresh_at: Instant,
}

/// Datagrama recebido durante uma operação de controle, para reprocessamento
/// pelo loop principal (evita perda de mídia durante refresh/permission).
pub type BufferedDatagram = (SocketAddr, Vec<u8>);

pub struct TurnSession {
    server: SocketAddr,
    username: String,
    /// Senha em memória para re-derivar a chave se realm/nonce mudarem (401/438).
    password: String,
    key: [u8; 16],
    realm: Vec<u8>,
    nonce: Vec<u8>,
    password_algorithms: Option<Vec<u8>>,
    relayed: SocketAddr,
    refresh_at: Instant,
    permissions: HashMap<IpAddr, Instant>,
    channels: HashMap<SocketAddr, ChannelState>,
    channel_by_number: HashMap<u16, SocketAddr>,
    next_channel: u32,
    expired: bool,
}

fn update_session_auth(
    session: &mut TurnSession,
    response: &ParsedMessage<'_>,
) -> Result<(), TurnError> {
    let nonce = find_attr(response, ATTR_NONCE)
        .ok_or_else(|| TurnError::Protocol("resposta autenticada sem NONCE".into()))?;
    let algorithms =
        negotiate_password_algorithms(nonce, find_attr(response, ATTR_PASSWORD_ALGORITHMS))?;
    if let Some(realm) = find_attr(response, ATTR_REALM) {
        session.realm = realm.to_vec();
    }
    session.nonce = nonce.to_vec();
    session.password_algorithms = algorithms;
    session.key = long_term_key(&session.username, &session.realm, &session.password);
    Ok(())
}

impl TurnSession {
    pub fn server_addr(&self) -> SocketAddr {
        self.server
    }

    pub fn relayed_addr(&self) -> SocketAddr {
        self.relayed
    }

    pub fn is_expired(&self) -> bool {
        self.expired
    }

    /// Verdadeiro quando o `Transmit.source` do str0m é o endereço relayed —
    /// nesse caso o pacote deve sair encapsulado via TURN.
    pub fn is_relayed_source(&self, source: &SocketAddr) -> bool {
        !self.expired && *source == self.relayed
    }

    /// Próximo deadline de refresh da alocação (`None` se expirada).
    pub fn refresh_deadline(&self) -> Option<Instant> {
        (!self.expired).then_some(self.refresh_at)
    }

    #[cfg(test)]
    fn test_session(relayed: SocketAddr, server: SocketAddr) -> Self {
        Self {
            server,
            username: "user".into(),
            password: "pass".into(),
            key: [0x42u8; 16],
            realm: b"example.org".to_vec(),
            nonce: b"nonce".to_vec(),
            password_algorithms: None,
            relayed,
            refresh_at: Instant::now() + Duration::from_secs(300),
            permissions: HashMap::new(),
            channels: HashMap::new(),
            channel_by_number: HashMap::new(),
            next_channel: 0,
            expired: false,
        }
    }

    /// Aloca um endereço relayed usando o socket da sessão. Tenta os URLs do
    /// servidor em ordem; o primeiro que alocar vence. Falha é não-fatal para
    /// o chamador (segue sem relay).
    /// Limite atual: somente IPv4 (`turn:` sobre UDP). `turns:`/TCP/IPv6 são
    /// ignorados — o chamador segue com host/srflx.
    pub async fn establish(
        socket: &UdpSocket,
        config: &TurnServerConfig,
        buffered: &mut Vec<BufferedDatagram>,
    ) -> Result<Self, TurnError> {
        let mut last_err = TurnError::Protocol("nenhum URL TURN configurado".into());
        for url in &config.urls {
            let addrs: Vec<SocketAddr> = lookup_host(url.as_str())
                .await
                .map(|it| it.filter(|a| a.is_ipv4()).collect())
                .unwrap_or_default();
            if addrs.is_empty() {
                debug!("[turn] sem resolução para {url}");
                continue;
            }
            for server in addrs {
                match allocate_on_server(
                    socket,
                    server,
                    &config.username,
                    &config.credential,
                    buffered,
                )
                .await
                {
                    Ok(session) => {
                        debug!("[turn] alocação relayed {} via {server}", session.relayed);
                        return Ok(session);
                    }
                    Err(err) => {
                        debug!("[turn] {server} falhou: {err}");
                        last_err = err;
                    }
                }
            }
        }
        Err(last_err)
    }

    /// Garante permissão para um IP de peer (instala se ausente/expirada).
    /// Chamado ao aprender candidatos remotos (para não descartar mídia de
    /// entrada) e antes de cada envio relayed.
    pub async fn ensure_permission(
        &mut self,
        socket: &UdpSocket,
        peer_ip: IpAddr,
        buffered: &mut Vec<BufferedDatagram>,
    ) -> Result<(), TurnError> {
        if self.expired {
            return Err(TurnError::Expired);
        }
        let now = Instant::now();
        if self
            .permissions
            .get(&peer_ip)
            .is_some_and(|&exp| exp > now + Duration::from_secs(30))
        {
            return Ok(());
        }
        create_permission(socket, self, peer_ip, buffered).await?;
        self.permissions.insert(peer_ip, now + PERMISSION_LIFETIME);
        Ok(())
    }

    /// Envia mídia ao peer via relay (ChannelData; Send indication se o bind
    /// falhar). Instala/atualiza permission + channel conforme necessário.
    /// Nota: entre a expiração do nonce e a renovação da permission, os envios
    /// caem para Send indication (funciona, só com mais overhead) até o bind
    /// ser refeito com nonce fresco.
    pub async fn send_to(
        &mut self,
        socket: &UdpSocket,
        peer: &SocketAddr,
        data: &[u8],
        buffered: &mut Vec<BufferedDatagram>,
    ) -> Result<(), TurnError> {
        if self.expired {
            return Err(TurnError::Expired);
        }
        let now = Instant::now();
        self.ensure_permission(socket, peer.ip(), buffered).await?;
        let channel_ok = self
            .channels
            .get(peer)
            .is_some_and(|ch| ch.refresh_at > now + Duration::from_secs(30));
        if !channel_ok {
            match self.bind_channel(socket, peer, buffered).await {
                Ok(()) => {}
                Err(err) => {
                    warn!("[turn] channel bind falhou ({err}); usando Send indication");
                    return send_indication(socket, self, peer, data).await;
                }
            }
        }
        if let Some(ch) = self.channels.get(peer) {
            let pkt = encode_channel_data(ch.number, data);
            socket
                .send_to(&pkt, self.server)
                .await
                .map_err(TurnError::Io)?;
            Ok(())
        } else {
            send_indication(socket, self, peer, data).await
        }
    }

    async fn bind_channel(
        &mut self,
        socket: &UdpSocket,
        peer: &SocketAddr,
        buffered: &mut Vec<BufferedDatagram>,
    ) -> Result<(), TurnError> {
        let number = self.next_channel_number();
        let tx_id: [u8; 12] = rand::random();
        let mut attrs = vec![Attr::ChannelNumber(number), Attr::XorPeerAddress(*peer)];
        append_auth_attrs(
            &mut attrs,
            self.username.as_bytes(),
            &self.realm,
            &self.nonce,
            self.password_algorithms.as_deref(),
        );
        let req = encode_request(CHANNEL_BIND_REQUEST, tx_id, &attrs, &self.key);
        let resp = transact(socket, self.server, &req, tx_id, buffered).await?;
        check_success(&resp, &tx_id, &self.key)?;
        let refresh_at = Instant::now() + CHANNEL_LIFETIME - Duration::from_secs(60);
        self.channels
            .insert(*peer, ChannelState { number, refresh_at });
        self.channel_by_number.insert(number, *peer);
        Ok(())
    }

    fn next_channel_number(&mut self) -> u16 {
        let range = (MAX_CHANNEL_NUMBER - FIRST_CHANNEL_NUMBER + 1) as u32;
        let n = FIRST_CHANNEL_NUMBER + (self.next_channel % range) as u16;
        self.next_channel = self.next_channel.wrapping_add(1);
        n
    }

    /// Renova a alocação quando devida. Em falha marca como expirada
    /// (o tráfego passa a sair direto; sem derrubar a sessão).
    /// 401/438 uma vez com realm/nonce frescos antes de desistir.
    pub async fn refresh_if_due(
        &mut self,
        socket: &UdpSocket,
        buffered: &mut Vec<BufferedDatagram>,
    ) {
        if self.expired || Instant::now() < self.refresh_at {
            return;
        }
        for _ in 0..2 {
            let tx_id: [u8; 12] = rand::random();
            let mut attrs = vec![Attr::Lifetime(600)];
            append_auth_attrs(
                &mut attrs,
                self.username.as_bytes(),
                &self.realm,
                &self.nonce,
                self.password_algorithms.as_deref(),
            );
            let req = encode_request(REFRESH_REQUEST, tx_id, &attrs, &self.key);
            match transact(socket, self.server, &req, tx_id, buffered).await {
                Ok(resp) => match check_success(&resp, &tx_id, &self.key) {
                    Ok(parsed) => {
                        let lifetime = find_attr(&parsed, ATTR_LIFETIME)
                            .and_then(|v| {
                                (v.len() == 4).then(|| u32::from_be_bytes([v[0], v[1], v[2], v[3]]))
                            })
                            .unwrap_or(600);
                        self.refresh_at = Instant::now()
                            + Duration::from_secs(u64::from(lifetime) / 2)
                                .max(Duration::from_secs(60));
                        debug!("[turn] alocação renovada (lifetime {lifetime}s)");
                        return;
                    }
                    Err(TurnError::ServerError(438)) | Err(TurnError::AuthFailed) => {
                        // Nonce/realm girado: atualiza e repete uma vez.
                        if let Some(parsed) = parse_message(&resp) {
                            if let Err(err) = update_session_auth(self, &parsed) {
                                warn!("[turn] resposta de autenticação inválida: {err}");
                                self.expired = true;
                                return;
                            }
                            continue;
                        }
                    }
                    Err(err) => {
                        warn!("[turn] refresh rejeitado: {err}; relay desativado");
                    }
                },
                Err(err) => {
                    warn!("[turn] refresh falhou: {err}; relay desativado");
                }
            }
            self.expired = true;
            return;
        }
        // Esgotou as tentativas com 401/438 sem resposta parseável.
        warn!("[turn] refresh sem resposta válida; relay desativado");
        self.expired = true;
    }

    /// Classifica um datagrama vindo do servidor TURN.
    /// `None` = controle já consumido inline ou mensagem estranha.
    pub fn handle_incoming(&self, from: SocketAddr, bytes: &[u8]) -> Option<TurnMedia> {
        if from != self.server || self.expired {
            return None;
        }
        if is_channel_data(bytes) {
            let number = u16::from_be_bytes([bytes[0], bytes[1]]);
            let len = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
            if bytes.len() < 4 + len {
                return None;
            }
            let peer = self.channel_by_number.get(&number)?;
            return Some(TurnMedia {
                peer: *peer,
                payload: bytes[4..4 + len].to_vec(),
            });
        }
        let msg = parse_message(bytes)?;
        if msg.msg_type != DATA_INDICATION || msg_class(msg.msg_type) != 1 {
            return None;
        }
        let peer_bytes = find_attr(&msg, ATTR_XOR_PEER_ADDRESS)?;
        let peer = decode_xor_address(peer_bytes, &msg.tx_id)?;
        let data = find_attr(&msg, ATTR_DATA)?;
        Some(TurnMedia {
            peer,
            payload: data.to_vec(),
        })
    }
}

async fn allocate_on_server(
    socket: &UdpSocket,
    server: SocketAddr,
    username: &str,
    password: &str,
    buffered: &mut Vec<BufferedDatagram>,
) -> Result<TurnSession, TurnError> {
    // Tentativa sem credenciais para obter REALM + NONCE (espera-se 401).
    let tx1: [u8; 12] = rand::random();
    let mut req = Vec::with_capacity(32);
    req.extend_from_slice(&ALLOCATE_REQUEST.to_be_bytes());
    req.extend_from_slice(&0u16.to_be_bytes());
    req.extend_from_slice(&MAGIC_BYTES);
    req.extend_from_slice(&tx1);
    let mut tmp = Vec::new();
    encode_attr(&Attr::RequestedTransportUdp, &tx1, &mut tmp);
    req.extend_from_slice(&tmp);
    let len = (req.len() - 20) as u16;
    req[2..4].copy_from_slice(&len.to_be_bytes());
    socket.send_to(&req, server).await.map_err(TurnError::Io)?;

    let resp_raw = recv_matching(socket, server, &[tx1], buffered)
        .await
        .ok_or(TurnError::Timeout(server))?;
    let resp =
        parse_message(&resp_raw).ok_or_else(|| TurnError::Protocol("resposta ilegível".into()))?;

    let (realm, nonce, password_algorithms) = match msg_class(resp.msg_type) {
        2 => {
            return Err(TurnError::Protocol(
                "ALLOCATE teve sucesso sem autenticação".into(),
            ))
        }
        3 => {
            let code = find_attr(&resp, ATTR_ERROR_CODE)
                .and_then(parse_error_code)
                .unwrap_or(0);
            if code != 401 {
                return Err(if code == 403 {
                    TurnError::AuthFailed
                } else {
                    TurnError::ServerError(code)
                });
            }
            let realm = find_attr(&resp, ATTR_REALM)
                .ok_or_else(|| TurnError::Protocol("401 sem REALM".into()))?
                .to_vec();
            let nonce = find_attr(&resp, ATTR_NONCE)
                .ok_or_else(|| TurnError::Protocol("401 sem NONCE".into()))?
                .to_vec();
            let password_algorithms =
                negotiate_password_algorithms(&nonce, find_attr(&resp, ATTR_PASSWORD_ALGORITHMS))?;
            (realm, nonce, password_algorithms)
        }
        _ => return Err(TurnError::Protocol("classe inesperada".into())),
    };

    let key = long_term_key(username, &realm, password);
    // Tentativa com credenciais; 438 (stale nonce) delega a allocate_with_nonce.
    let tx: [u8; 12] = rand::random();
    let mut attrs = vec![Attr::RequestedTransportUdp];
    append_auth_attrs(
        &mut attrs,
        username.as_bytes(),
        &realm,
        &nonce,
        password_algorithms.as_deref(),
    );
    let req = encode_request(ALLOCATE_REQUEST, tx, &attrs, &key);
    socket.send_to(&req, server).await.map_err(TurnError::Io)?;
    let resp_raw = recv_matching(socket, server, &[tx], buffered)
        .await
        .ok_or(TurnError::Timeout(server))?;
    let resp = check_authenticated_response(&resp_raw, &tx, &key)?;
    match msg_class(resp.msg_type) {
        2 => {
            let relayed_raw = find_attr(&resp, ATTR_XOR_RELAYED_ADDRESS)
                .ok_or_else(|| TurnError::Protocol("sem XOR-RELAYED-ADDRESS".into()))?;
            let relayed = decode_xor_address(relayed_raw, &resp.tx_id)
                .ok_or_else(|| TurnError::Protocol("XOR-RELAYED-ADDRESS inválido".into()))?;
            let lifetime = find_attr(&resp, ATTR_LIFETIME)
                .and_then(|v| (v.len() == 4).then(|| u32::from_be_bytes([v[0], v[1], v[2], v[3]])))
                .unwrap_or(600);
            Ok(TurnSession {
                server,
                username: username.to_owned(),
                password: password.to_owned(),
                key,
                realm,
                nonce,
                password_algorithms,
                relayed,
                refresh_at: Instant::now()
                    + Duration::from_secs(u64::from(lifetime) / 2).max(Duration::from_secs(60)),
                permissions: HashMap::new(),
                channels: HashMap::new(),
                channel_by_number: HashMap::new(),
                next_channel: 0,
                expired: false,
            })
        }
        3 => {
            let code = find_attr(&resp, ATTR_ERROR_CODE)
                .and_then(parse_error_code)
                .unwrap_or(0);
            if code == 438 {
                // Stale nonce: repete uma vez com o nonce atualizado.
                if let Some(new_nonce) = find_attr(&resp, ATTR_NONCE).map(|n| n.to_vec()) {
                    let new_realm = find_attr(&resp, ATTR_REALM)
                        .map_or_else(|| realm.clone(), |value| value.to_vec());
                    let new_algorithms = negotiate_password_algorithms(
                        &new_nonce,
                        find_attr(&resp, ATTR_PASSWORD_ALGORITHMS),
                    )?;
                    debug!("[turn] stale nonce, repetindo allocate");
                    return allocate_with_nonce(
                        socket,
                        server,
                        username,
                        password,
                        new_realm,
                        new_nonce,
                        new_algorithms,
                        buffered,
                    )
                    .await;
                }
                return Err(TurnError::ServerError(438));
            }
            if code == 401 || code == 403 {
                return Err(TurnError::AuthFailed);
            }
            Err(TurnError::ServerError(code))
        }
        _ => Err(TurnError::Protocol("classe inesperada".into())),
    }
}

/// Continuação do allocate após 438 (stale nonce) com o nonce atualizado.
#[allow(clippy::too_many_arguments)]
async fn allocate_with_nonce(
    socket: &UdpSocket,
    server: SocketAddr,
    username: &str,
    password: &str,
    realm: Vec<u8>,
    nonce: Vec<u8>,
    password_algorithms: Option<Vec<u8>>,
    buffered: &mut Vec<BufferedDatagram>,
) -> Result<TurnSession, TurnError> {
    let key = long_term_key(username, &realm, password);
    let tx: [u8; 12] = rand::random();
    let mut attrs = vec![Attr::RequestedTransportUdp];
    append_auth_attrs(
        &mut attrs,
        username.as_bytes(),
        &realm,
        &nonce,
        password_algorithms.as_deref(),
    );
    let req = encode_request(ALLOCATE_REQUEST, tx, &attrs, &key);
    socket.send_to(&req, server).await.map_err(TurnError::Io)?;
    let resp_raw = recv_matching(socket, server, &[tx], buffered)
        .await
        .ok_or(TurnError::Timeout(server))?;
    let resp = check_success(&resp_raw, &tx, &key)?;
    let relayed_raw = find_attr(&resp, ATTR_XOR_RELAYED_ADDRESS)
        .ok_or_else(|| TurnError::Protocol("sem XOR-RELAYED-ADDRESS".into()))?;
    let relayed = decode_xor_address(relayed_raw, &resp.tx_id)
        .ok_or_else(|| TurnError::Protocol("XOR-RELAYED-ADDRESS inválido".into()))?;
    let lifetime = find_attr(&resp, ATTR_LIFETIME)
        .and_then(|v| (v.len() == 4).then(|| u32::from_be_bytes([v[0], v[1], v[2], v[3]])))
        .unwrap_or(600);
    Ok(TurnSession {
        server,
        username: username.to_owned(),
        password: password.to_owned(),
        key,
        realm,
        nonce,
        password_algorithms,
        relayed,
        refresh_at: Instant::now()
            + Duration::from_secs(u64::from(lifetime) / 2).max(Duration::from_secs(60)),
        permissions: HashMap::new(),
        channels: HashMap::new(),
        channel_by_number: HashMap::new(),
        next_channel: 0,
        expired: false,
    })
}

async fn create_permission(
    socket: &UdpSocket,
    session: &mut TurnSession,
    peer_ip: IpAddr,
    buffered: &mut Vec<BufferedDatagram>,
) -> Result<(), TurnError> {
    // Uma tentativa + uma repetição após 401/438 (nonce/realm atualizados).
    for _ in 0..2 {
        let peer = SocketAddr::new(peer_ip, 0);
        let tx: [u8; 12] = rand::random();
        let mut attrs = vec![Attr::XorPeerAddress(peer)];
        append_auth_attrs(
            &mut attrs,
            session.username.as_bytes(),
            &session.realm,
            &session.nonce,
            session.password_algorithms.as_deref(),
        );
        let req = encode_request(CREATE_PERMISSION_REQUEST, tx, &attrs, &session.key);
        let resp_raw = transact(socket, session.server, &req, tx, buffered).await?;
        match check_success(&resp_raw, &tx, &session.key) {
            Ok(_) => return Ok(()),
            Err(TurnError::ServerError(438)) | Err(TurnError::AuthFailed) => {
                // Tenta extrair realm/nonce frescos da resposta antes de repetir.
                if let Some(parsed) = parse_message(&resp_raw) {
                    update_session_auth(session, &parsed)?;
                    continue;
                }
                return Err(TurnError::ServerError(438));
            }
            Err(err) => return Err(err),
        }
    }
    Err(TurnError::ServerError(438))
}

async fn send_indication(
    socket: &UdpSocket,
    session: &TurnSession,
    peer: &SocketAddr,
    data: &[u8],
) -> Result<(), TurnError> {
    let tx: [u8; 12] = rand::random();
    let pkt = encode_indication(
        SEND_INDICATION,
        tx,
        &[Attr::XorPeerAddress(*peer), Attr::Data(data)],
    );
    socket
        .send_to(&pkt, session.server)
        .await
        .map_err(TurnError::Io)?;
    Ok(())
}

/// Envia um request e aguarda a resposta com o tx_id. Datagramas que não
/// casam vão para `buffered` (mídia/diretos) para reprocessamento.
async fn transact(
    socket: &UdpSocket,
    server: SocketAddr,
    req: &[u8],
    tx_id: [u8; 12],
    buffered: &mut Vec<BufferedDatagram>,
) -> Result<Vec<u8>, TurnError> {
    let mut last_err = TurnError::Timeout(server);
    for _ in 0..=CONTROL_RETRIES {
        socket.send_to(req, server).await.map_err(TurnError::Io)?;
        match recv_matching(socket, server, &[tx_id], buffered).await {
            Some(resp) => return Ok(resp),
            None => last_err = TurnError::Timeout(server),
        }
    }
    Err(last_err)
}

/// Recebe até o deadline (CONTROL_TIMEOUT) o primeiro datagrama STUN vindo
/// de `server` com um dos tx_ids. Todo o resto vai para `buffered`.
async fn recv_matching(
    socket: &UdpSocket,
    server: SocketAddr,
    tx_ids: &[[u8; 12]],
    buffered: &mut Vec<BufferedDatagram>,
) -> Option<Vec<u8>> {
    let deadline = Instant::now() + CONTROL_TIMEOUT;
    let mut buf = vec![0u8; 2048];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        match tokio::time::timeout(remaining, socket.recv_from(&mut buf)).await {
            Ok(Ok((len, from))) => {
                let pkt = buf[..len].to_vec();
                if from == server {
                    if let Some(msg) = parse_message(&pkt) {
                        if tx_ids.contains(&msg.tx_id) {
                            return Some(pkt);
                        }
                    }
                }
                buffered.push((from, pkt));
            }
            _ => return None,
        }
    }
}

fn check_authenticated_response<'a>(
    resp_raw: &'a [u8],
    tx_id: &[u8; 12],
    key: &[u8],
) -> Result<ParsedMessage<'a>, TurnError> {
    let resp =
        parse_message(resp_raw).ok_or_else(|| TurnError::Protocol("resposta ilegível".into()))?;
    if resp.tx_id != *tx_id {
        return Err(TurnError::Protocol("tx_id divergente".into()));
    }
    if !verify_integrity(&resp, key) {
        return Err(TurnError::Protocol(
            "MESSAGE-INTEGRITY ausente ou inválida".into(),
        ));
    }
    Ok(resp)
}

fn check_success<'a>(
    resp_raw: &'a [u8],
    tx_id: &[u8; 12],
    key: &[u8],
) -> Result<ParsedMessage<'a>, TurnError> {
    let resp = check_authenticated_response(resp_raw, tx_id, key)?;
    match msg_class(resp.msg_type) {
        2 => Ok(resp),
        3 => {
            let code = find_attr(&resp, ATTR_ERROR_CODE)
                .and_then(parse_error_code)
                .unwrap_or(0);
            Err(if code == 401 || code == 403 {
                TurnError::AuthFailed
            } else {
                TurnError::ServerError(code)
            })
        }
        _ => Err(TurnError::Protocol("classe inesperada".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Sanidade do HMAC-SHA1 (RFC 2202 vetor 1) — isola a dependência.
    #[test]
    fn hmac_sha1_matches_rfc2202_vector() {
        let mut mac = HmacSha1::new_from_slice(&[0x0bu8; 20]).expect("chave válida");
        mac.update(b"Hi There");
        let result = mac.finalize().into_bytes();
        assert_eq!(
            result.as_slice(),
            &[
                0xb6, 0x17, 0x31, 0x86, 0x55, 0x05, 0x72, 0x64, 0xe2, 0x8b, 0xc0, 0xb6, 0xfb, 0x37,
                0x8c, 0x8e, 0xf1, 0x46, 0xbe, 0x00
            ]
        );
    }

    // Vetores da RFC 1321 §A.5.
    #[test]
    fn md5_matches_rfc1321_vectors() {
        let hex = |d: [u8; 16]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(md5::digest(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(md5::digest(b"a")), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(hex(md5::digest(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            hex(md5::digest(b"message digest")),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
        assert_eq!(
            hex(md5::digest(
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"
            )),
            "d174ab98d277d9f5a5611c2c9f419d9f"
        );
        assert_eq!(
            hex(md5::digest(
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"
            )),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }

    #[test]
    fn parses_rfc5769_vectors_structurally() {
        // Vetor reqltc (§2.4) completo, incluindo a MI real da RFC.
        let reqltc_full: [u8; 116] = [
            0x00, 0x01, 0x00, 0x60, 0x21, 0x12, 0xa4, 0x42, 0x78, 0xad, 0x34, 0x33, 0xc6, 0xad,
            0x72, 0xc0, 0x29, 0xda, 0x41, 0x2e, 0x00, 0x06, 0x00, 0x12, 0xe3, 0x83, 0x9e, 0xe3,
            0x83, 0x88, 0xe3, 0x83, 0xaa, 0xe3, 0x83, 0x83, 0xe3, 0x82, 0xaf, 0xe3, 0x82, 0xb9,
            0x00, 0x00, 0x00, 0x15, 0x00, 0x1c, 0x66, 0x2f, 0x2f, 0x34, 0x39, 0x39, 0x6b, 0x39,
            0x35, 0x34, 0x64, 0x36, 0x4f, 0x4c, 0x33, 0x34, 0x6f, 0x4c, 0x39, 0x46, 0x53, 0x54,
            0x76, 0x79, 0x36, 0x34, 0x73, 0x41, 0x00, 0x14, 0x00, 0x0b, 0x65, 0x78, 0x61, 0x6d,
            0x70, 0x6c, 0x65, 0x2e, 0x6f, 0x72, 0x67, 0x00, 0x00, 0x08, 0x00, 0x14, 0xf6, 0x70,
            0x24, 0x65, 0x6d, 0xd6, 0x4a, 0x3e, 0x02, 0xb8, 0xe0, 0x71, 0x2e, 0x85, 0xc9, 0xa2,
            0x8c, 0xa8, 0x96, 0x66,
        ];
        let parsed = parse_message(&reqltc_full).expect("parse reqltc");
        assert_eq!(parsed.msg_type, 0x0001);
        assert_eq!(
            parsed.tx_id,
            [0x78, 0xad, 0x34, 0x33, 0xc6, 0xad, 0x72, 0xc0, 0x29, 0xda, 0x41, 0x2e]
        );
        assert_eq!(
            find_attr(&parsed, ATTR_USERNAME),
            Some(
                &[
                    0xe3u8, 0x83, 0x9e, 0xe3, 0x83, 0x88, 0xe3, 0x83, 0xaa, 0xe3, 0x83, 0x83, 0xe3,
                    0x82, 0xaf, 0xe3, 0x82, 0xb9
                ][..]
            )
        );
        assert_eq!(
            find_attr(&parsed, ATTR_NONCE),
            Some(b"f//499k954d6OL34oL9FSTvy64sA".as_slice())
        );
        assert_eq!(
            find_attr(&parsed, ATTR_REALM),
            Some(b"example.org".as_slice())
        );

        // Vetor req (§2.1) completo: confere USERNAME com padding e PRIORITY.
        let req_full: [u8; 108] = [
            0x00, 0x01, 0x00, 0x58, 0x21, 0x12, 0xa4, 0x42, 0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34,
            0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae, 0x80, 0x22, 0x00, 0x10, 0x53, 0x54, 0x55, 0x4e,
            0x20, 0x74, 0x65, 0x73, 0x74, 0x20, 0x63, 0x6c, 0x69, 0x65, 0x6e, 0x74, 0x00, 0x24,
            0x00, 0x04, 0x6e, 0x00, 0x01, 0xff, 0x80, 0x29, 0x00, 0x08, 0x93, 0x2f, 0xf9, 0xb1,
            0x51, 0x26, 0x3b, 0x36, 0x00, 0x06, 0x00, 0x09, 0x65, 0x76, 0x74, 0x6a, 0x3a, 0x68,
            0x36, 0x76, 0x59, 0x20, 0x20, 0x20, 0x00, 0x08, 0x00, 0x14, 0x9a, 0xea, 0xa7, 0x0c,
            0xbf, 0xd8, 0xcb, 0x56, 0x78, 0x1e, 0xf2, 0xb5, 0xb2, 0xd3, 0xf2, 0x49, 0xc1, 0xb5,
            0x71, 0xa2, 0x80, 0x28, 0x00, 0x04, 0xe5, 0x7b, 0x3b, 0xcf,
        ];
        let parsed = parse_message(&req_full).expect("parse req");
        assert_eq!(
            find_attr(&parsed, ATTR_USERNAME),
            Some(b"evtj:h6vY".as_slice())
        );
        assert!(verify_integrity(&parsed, b"VOkJxbRl1RmTxUk/WvJxBt"));
        // Resposta truncada é rejeitada.
        assert!(parse_message(&req_full[..19]).is_none());
    }

    #[test]
    fn decodes_stun_message_classes() {
        assert_eq!(msg_class(ALLOCATE_REQUEST), 0);
        assert_eq!(msg_class(SEND_INDICATION), 1);
        assert_eq!(msg_class(0x0103), 2); // Allocate success response
        assert_eq!(msg_class(0x0113), 3); // Allocate error response
    }

    #[test]
    fn negotiates_only_advertised_legacy_md5_password_algorithm() {
        let legacy_nonce = b"legacy-nonce";
        assert_eq!(
            negotiate_password_algorithms(legacy_nonce, None).unwrap(),
            None
        );

        let password_feature_nonce = b"obMatJos2gAAA-server-nonce";
        let algorithms = [0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00];
        assert_eq!(
            negotiate_password_algorithms(password_feature_nonce, Some(&algorithms)).unwrap(),
            Some(algorithms.to_vec())
        );
        assert!(negotiate_password_algorithms(password_feature_nonce, None).is_err());
        assert!(negotiate_password_algorithms(
            password_feature_nonce,
            Some(&[0x00, 0x02, 0x00, 0x00])
        )
        .is_err());
        assert!(negotiate_password_algorithms(b"obMatJos2QAAA-server-nonce", None).is_err());
        assert!(negotiate_password_algorithms(b"obMatJos2IAAA-server-nonce", None).is_err());
        assert!(negotiate_password_algorithms(password_feature_nonce, Some(&[0x00])).is_err());

        let key = long_term_key("alice", b"example.org", "s3cr3t");
        let tx_id = [0x22u8; 12];
        let mut attrs = Vec::new();
        append_auth_attrs(
            &mut attrs,
            b"alice",
            b"example.org",
            b"nonce",
            Some(&algorithms),
        );
        let request = encode_request(ALLOCATE_REQUEST, tx_id, &attrs, &key);
        let parsed = parse_message(&request).expect("parse request com algoritmo");
        assert_eq!(
            find_attr(&parsed, ATTR_PASSWORD_ALGORITHMS),
            Some(algorithms.as_slice())
        );
        assert_eq!(
            find_attr(&parsed, ATTR_PASSWORD_ALGORITHM),
            Some([0x00, PASSWORD_ALGORITHM_MD5 as u8, 0x00, 0x00].as_slice())
        );
        assert!(verify_integrity(&parsed, &key));
    }

    #[test]
    fn message_integrity_roundtrip_and_tamper_rejection() {
        let key = long_term_key("alice", b"example.org", "s3cr3t");
        let tx_id = [0x11u8; 12];
        let pkt = encode_request(
            0x0103,
            tx_id,
            &[
                Attr::RequestedTransportUdp,
                Attr::Username(b"alice"),
                Attr::Realm(b"example.org"),
                Attr::Nonce(b"nonce123"),
                Attr::Data(b"payload"),
            ],
            &key,
        );
        let parsed = parse_message(&pkt).expect("parse próprio pacote");
        assert_eq!(parsed.tx_id, tx_id);
        assert!(verify_integrity(&parsed, &key));
        assert_eq!(
            find_attr(&parsed, ATTR_MESSAGE_INTEGRITY),
            Some(
                &[
                    0xf0, 0x8e, 0xd5, 0xa7, 0x8e, 0xce, 0x5c, 0x1e, 0x87, 0x0a, 0xde, 0xff, 0x4f,
                    0xca, 0x71, 0xab, 0x3a, 0xbb, 0x7c, 0xea,
                ][..]
            )
        );
        assert!(check_success(&pkt, &tx_id, &key).is_ok());
        assert!(!verify_integrity(&parsed, &[0u8; 16]));

        // Qualquer bit adulterado num valor invalida a MI (byte 32 = 'a' de alice;
        // byte 30 seria o length do atributo e quebraria o framing — rejeição
        // correta, mas não é o que este teste verifica).
        let mut tampered = pkt.clone();
        tampered[32] ^= 0x01;
        let parsed = parse_message(&tampered).expect("parse pacote adulterado");
        assert!(!verify_integrity(&parsed, &key));
        assert!(check_success(&tampered, &tx_id, &key).is_err());

        let missing_mi = encode_indication(0x0103, tx_id, &[Attr::Data(b"payload")]);
        assert!(check_success(&missing_mi, &tx_id, &key).is_err());

        let valid_error = encode_request(0x0113, tx_id, &[Attr::Data(b"error")], &key);
        assert!(matches!(
            check_success(&valid_error, &tx_id, &key),
            Err(TurnError::ServerError(_))
        ));
        let mut invalid_error = valid_error.clone();
        invalid_error[24] ^= 0x01;
        assert!(matches!(
            check_success(&invalid_error, &tx_id, &key),
            Err(TurnError::Protocol(_))
        ));
        let missing_error_mi = encode_indication(0x0113, tx_id, &[Attr::Data(b"error")]);
        assert!(matches!(
            check_success(&missing_error_mi, &tx_id, &key),
            Err(TurnError::Protocol(_))
        ));

        let mut unauthenticated_suffix = pkt.clone();
        encode_attr(&Attr::Lifetime(1234), &tx_id, &mut unauthenticated_suffix);
        let new_len = (unauthenticated_suffix.len() - 20) as u16;
        unauthenticated_suffix[2..4].copy_from_slice(&new_len.to_be_bytes());
        let parsed = parse_message(&unauthenticated_suffix).expect("parse com sufixo");
        assert!(verify_integrity(&parsed, &key));
        assert_eq!(find_attr(&parsed, ATTR_LIFETIME), None);
    }

    #[test]
    fn parses_error_code_and_xor_addresses() {
        assert_eq!(parse_error_code(&[0x00, 0x00, 0x04, 0x01]), Some(401));
        assert_eq!(parse_error_code(&[0x00, 0x00, 0x04, 0x26]), Some(438));
        assert_eq!(parse_error_code(&[0x00]), None);

        let tx = [0x11u8; 12];
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 32853);
        let enc = encode_xor_address(addr, &tx);
        assert_eq!(decode_xor_address(&enc, &tx), Some(addr));

        let v6 = SocketAddr::new(
            Ipv6Addr::new(0x2001, 0xdb8, 0x1234, 0x5678, 0x11, 0x2233, 0x4455, 0x6677).into(),
            32853,
        );
        let enc6 = encode_xor_address(v6, &tx);
        assert_eq!(decode_xor_address(&enc6, &tx), Some(v6));
    }

    #[test]
    fn channel_data_roundtrip_and_classification() {
        let pkt = encode_channel_data(0x4001, &[1, 2, 3, 4, 5]);
        assert!(is_channel_data(&pkt));
        assert_eq!(u16::from_be_bytes([pkt[0], pkt[1]]), 0x4001);
        assert_eq!(u16::from_be_bytes([pkt[2], pkt[3]]), 5);
        assert!(!is_channel_data(&[0x00, 0x01, 0x00, 0x00]));

        // STUN Binding request não é ChannelData.
        let req = encode_indication(SEND_INDICATION, [0x22; 12], &[Attr::Data(&[9, 9])]);
        assert!(!is_channel_data(&req));
        let parsed = parse_message(&req).expect("parse indication");
        assert_eq!(parsed.msg_type, SEND_INDICATION);
        assert_eq!(msg_class(parsed.msg_type), 1);
        assert_eq!(find_attr(&parsed, ATTR_DATA), Some(&[9u8, 9][..]));
    }

    #[test]
    fn incoming_data_indication_maps_to_media() {
        let server: SocketAddr = "198.51.100.7:3478".parse().unwrap();
        let relayed: SocketAddr = "198.51.100.7:49160".parse().unwrap();
        let peer: SocketAddr = "203.0.113.9:54321".parse().unwrap();
        let session = TurnSession::test_session(relayed, server);

        let tx = [0x33u8; 12];
        let pkt = encode_indication(
            DATA_INDICATION,
            tx,
            &[Attr::XorPeerAddress(peer), Attr::Data(&[7, 8, 9])],
        );
        let media = session
            .handle_incoming(server, &pkt)
            .expect("data indication vira mídia");
        assert_eq!(media.peer, peer);
        assert_eq!(media.payload, vec![7u8, 8, 9]);

        // Servidor errado e ChannelData de canal desconhecido são ignorados.
        let other: SocketAddr = "198.51.100.99:3478".parse().unwrap();
        assert!(session.handle_incoming(other, &pkt).is_none());
        let unknown_ch = encode_channel_data(0x4005, &[1, 2, 3]);
        assert!(session.handle_incoming(server, &unknown_ch).is_none());
        // Truncado também é ignorado.
        assert!(session
            .handle_incoming(server, &[0x40, 0x00, 0x00])
            .is_none());
    }

    #[tokio::test]
    async fn refresh_skipped_when_not_due_or_expired() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server: SocketAddr = "127.0.0.1:3478".parse().unwrap();
        let relayed: SocketAddr = "127.0.0.1:49160".parse().unwrap();
        let mut session = TurnSession::test_session(relayed, server);
        let mut buffered = Vec::new();

        // Longe do deadline: sem I/O, sem mudança.
        session.refresh_if_due(&socket, &mut buffered).await;
        assert!(!session.is_expired());
        assert!(buffered.is_empty());

        // Expirada: também sem I/O.
        session.expired = true;
        session.refresh_at = Instant::now() - Duration::from_secs(1);
        session.refresh_if_due(&socket, &mut buffered).await;
        assert!(buffered.is_empty());
        assert!(session.refresh_deadline().is_none());
    }
}
