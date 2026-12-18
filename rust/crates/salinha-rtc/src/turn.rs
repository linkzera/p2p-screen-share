//! Cliente TURN (RFC 8656) sobre UDP para candidatos ICE relayed.
//!
//! O `str0m` é Sans-I/O e deixa o TURN (assim como STUN e enumeração de NIC)
//! para o embedder. Este módulo aloca um endereço relayed no servidor TURN
//! com o próprio socket UDP da sessão, publica-o como `Candidate::relayed` e
//! roteia os `Transmit`s do `str0m` cuja origem é o endereço relayed via
//! ChannelData (com Send/Data indications como fallback).
//!
//! Suportado: `turn:` sobre UDP e `turns:` sobre TLS/TCP, ambos com
//! credenciais long-term, incluindo a negociação RFC 8489
//! (`PASSWORD-ALGORITHMS`/`PASSWORD-ALGORITHM` com MESSAGE-INTEGRITY-SHA256
//! e USERHASH — ver [`negotiate_auth`]). O transporte sobre stream usa uma
//! task pump que lê frames (STUN/ChannelData, RFC 8656 §11) para um canal;
//! o `peer_manager` é acordado via `Notify` para drenar a mídia relayed.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{lookup_host, TcpStream, UdpSocket};
use tokio::sync::{mpsc, Mutex, Notify};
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
const ATTR_REQUESTED_ADDRESS_FAMILY: u16 = 0x0017;
const ATTR_REQUESTED_TRANSPORT: u16 = 0x0019;
#[cfg(test)]
const ADDRESS_FAMILY_IPV4: u8 = 0x01;
const ADDRESS_FAMILY_IPV6: u8 = 0x02;
const ATTR_MESSAGE_INTEGRITY_SHA256: u16 = 0x001C;
const ATTR_PASSWORD_ALGORITHM: u16 = 0x001D;
const ATTR_USERHASH: u16 = 0x001E;
const ATTR_PASSWORD_ALGORITHMS: u16 = 0x8002;
const NONCE_COOKIE_PREFIX: &[u8] = b"obMatJos2";

const FIRST_CHANNEL_NUMBER: u16 = 0x4000;
const MAX_CHANNEL_NUMBER: u16 = 0x7FFE;
const PERMISSION_LIFETIME: Duration = Duration::from_secs(300);
const CHANNEL_LIFETIME: Duration = Duration::from_secs(600);
const CONTROL_TIMEOUT: Duration = Duration::from_millis(1500);
const CONTROL_RETRIES: u32 = 1;
/// Após uma falha de permission/channel-bind, não repete a transação de
/// controle (até 3 s de estalo no loop do peer) antes deste intervalo.
const CONTROL_RETRY_BACKOFF: Duration = Duration::from_secs(10);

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

/// HMAC-SHA256 (RFC 2104) manual sobre `sha2`: o `sha2` do workspace
/// (0.10, `digest` 0.10) é incompatível em traits com `hmac` 0.13
/// (`digest` 0.11), então `Hmac<Sha256>` não compila neste crate.
/// Construção padrão: chave (hasheada se > 64 bytes) XOR ipad/opad,
/// dois passes SHA-256. Validado contra o vetor 1 da RFC 4231 em teste.
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK_LEN: usize = 64;
    let mut key_block = [0u8; BLOCK_LEN];
    if key.len() > BLOCK_LEN {
        let hashed = Sha256::digest(key);
        key_block[..hashed.len()].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner_pad = [0u8; BLOCK_LEN];
    let mut outer_pad = [0u8; BLOCK_LEN];
    for (i, &b) in key_block.iter().enumerate() {
        inner_pad[i] = b ^ 0x36;
        outer_pad[i] = b ^ 0x5c;
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(message);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_hash);
    outer.finalize().into()
}

/// Chave long-term TURN (algoritmo de senha SHA-256, RFC 8489 §18.5.1.2):
/// `SHA-256(username ":" realm ":" password)`, 32 bytes.
///
/// Não confundir com SCRAM-SHA-256 (§RFC 7677 deriva outra chave com
/// salt/iterações) nem com `SHA-256(password)`: a forma acima é a que o
/// vetor corrigido do Apêndice B.1 (Errata ID 6268) usa — verificado em
/// teste. Como no legado MD5, username/realm/password são usados como
/// recebidos (sem OpaqueString/PRECIS — identidade para credenciais
/// ASCII típicas de ICE servers; limitação documentada para Unicode).
pub fn long_term_key_sha256(username: &str, realm: &[u8], password: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(username.as_bytes());
    hasher.update(b":");
    hasher.update(realm);
    hasher.update(b":");
    hasher.update(password.as_bytes());
    hasher.finalize().into()
}

/// USERHASH (RFC 8489 §14.4): `SHA-256(username ":" realm)`, usado no
/// lugar de USERNAME quando o nonce pede anonimato de username.
pub fn compute_userhash(username: &[u8], realm: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(username);
    hasher.update(b":");
    hasher.update(realm);
    hasher.finalize().into()
}

/// Algoritmo de derivação da chave long-term (registro RFC 8489 §18.5):
/// `0x0001` = MD5 (legado), `0x0002` = SHA-256. Ambos têm parâmetros
/// vazios (§18.5.1); parâmetros não-vazios são recusados na negociação.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordAlgorithm {
    Md5,
    Sha256,
}

impl PasswordAlgorithm {
    pub const fn code(self) -> u16 {
        match self {
            Self::Md5 => 0x0001,
            Self::Sha256 => 0x0002,
        }
    }

    pub const fn from_code(code: u16) -> Option<Self> {
        match code {
            0x0001 => Some(Self::Md5),
            0x0002 => Some(Self::Sha256),
            _ => None,
        }
    }

    /// Deriva a chave HMAC (16 bytes p/ MD5, 32 bytes p/ SHA-256).
    pub fn derive_key(self, username: &str, realm: &[u8], password: &str) -> Vec<u8> {
        match self {
            Self::Md5 => long_term_key(username, realm, password).to_vec(),
            Self::Sha256 => long_term_key_sha256(username, realm, password).to_vec(),
        }
    }
}

/// Algoritmo do atributo de integridade da mensagem: MESSAGE-INTEGRITY
/// (HMAC-SHA1, 20 bytes, tipo `0x0008`) ou MESSAGE-INTEGRITY-SHA256
/// (HMAC-SHA256, 32 bytes sem truncamento, tipo `0x001C`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrityAlgorithm {
    Sha1,
    Sha256,
}

impl IntegrityAlgorithm {
    pub const fn attr_type(self) -> u16 {
        match self {
            Self::Sha1 => ATTR_MESSAGE_INTEGRITY,
            Self::Sha256 => ATTR_MESSAGE_INTEGRITY_SHA256,
        }
    }

    pub const fn mac_len(self) -> usize {
        match self {
            Self::Sha1 => 20,
            Self::Sha256 => 32,
        }
    }
}

/// Uma entrada de PASSWORD-ALGORITHMS/PASSWORD-ALGORITHM (§14.11/§14.12):
/// número do algoritmo + parâmetros (vazios para MD5/SHA-256).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordAlgorithmEntry {
    pub algorithm: u16,
    pub parameters: Vec<u8>,
}

fn parse_algorithm_entries(value: &[u8]) -> Option<Vec<PasswordAlgorithmEntry>> {
    if value.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    let mut offset = 0;
    while offset < value.len() {
        if offset + 4 > value.len() {
            return None;
        }
        let algorithm = u16::from_be_bytes([value[offset], value[offset + 1]]);
        let params_len = u16::from_be_bytes([value[offset + 2], value[offset + 3]]) as usize;
        let start = offset + 4;
        let end = start.checked_add(params_len)?;
        if end > value.len() {
            return None;
        }
        out.push(PasswordAlgorithmEntry {
            algorithm,
            parameters: value[start..end].to_vec(),
        });
        // Parâmetros são preenchidos até fronteira de 32 bits dentro da
        // lista; na última entrada o padding pode ficar só no padding do
        // atributo (fora do valor), então basta encerrar se já passou.
        offset = start + ((params_len + 3) & !3);
        if offset >= value.len() {
            break;
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Parseia o valor de PASSWORD-ALGORITHMS (`0x8002`, lista ordenada de
/// preferência do servidor). `None` se malformado/truncado.
pub fn parse_password_algorithms(value: &[u8]) -> Option<Vec<PasswordAlgorithmEntry>> {
    parse_algorithm_entries(value)
}

/// Parseia o valor de PASSWORD-ALGORITHM (`0x001D`, entrada única).
/// `None` se malformado/truncado ou se houver mais de uma entrada.
pub fn parse_password_algorithm(value: &[u8]) -> Option<PasswordAlgorithmEntry> {
    let mut entries = parse_algorithm_entries(value)?;
    if entries.len() == 1 {
        entries.pop()
    } else {
        None
    }
}

/// Codifica o valor de PASSWORD-ALGORITHM para `algorithm` (parâmetros
/// vazios, como exigem MD5/SHA-256): `[algoritmo, 0x0000]`.
pub fn encode_password_algorithm(algorithm: PasswordAlgorithm) -> Vec<u8> {
    let mut out = Vec::with_capacity(4);
    out.extend_from_slice(&algorithm.code().to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out
}

/// Codifica uma lista no formato de PASSWORD-ALGORITHMS, com parâmetros
/// de cada entrada preenchidos até fronteira de 32 bits (§14.11).
pub fn encode_password_algorithms(entries: &[PasswordAlgorithmEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in entries {
        out.extend_from_slice(&entry.algorithm.to_be_bytes());
        out.extend_from_slice(&(entry.parameters.len() as u16).to_be_bytes());
        out.extend_from_slice(&entry.parameters);
        let pad = (4 - entry.parameters.len() % 4) % 4;
        out.extend(std::iter::repeat_n(0, pad));
    }
    out
}

// ---------------------------------------------------------------------------
// Codec STUN mínimo para TURN
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Attr<'a> {
    Username(&'a [u8]),
    UserHash(&'a [u8]),
    Realm(&'a [u8]),
    Nonce(&'a [u8]),
    PasswordAlgorithms(&'a [u8]),
    PasswordAlgorithm(&'a [u8]),
    RequestedTransportUdp,
    RequestedAddressFamily(u8),
    Lifetime(u32),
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
        Attr::UserHash(v) => put_attr(out, ATTR_USERHASH, v),
        Attr::PasswordAlgorithms(v) => put_attr(out, ATTR_PASSWORD_ALGORITHMS, v),
        Attr::PasswordAlgorithm(v) => put_attr(out, ATTR_PASSWORD_ALGORITHM, v),
        Attr::Realm(v) => put_attr(out, ATTR_REALM, v),
        Attr::Nonce(v) => put_attr(out, ATTR_NONCE, v),
        Attr::RequestedTransportUdp => {
            // O número do protocolo (17 = UDP) vai no PRIMEIRO byte; os
            // outros três são reservados (RFC 8656 §7.3). Servidores
            // estritos rejeitam `[0,0,0,17]` com 442.
            put_attr(out, ATTR_REQUESTED_TRANSPORT, &[17, 0, 0, 0])
        }
        Attr::RequestedAddressFamily(family) => {
            put_attr(out, ATTR_REQUESTED_ADDRESS_FAMILY, &[*family, 0, 0, 0])
        }
        Attr::Lifetime(secs) => put_attr(out, ATTR_LIFETIME, &secs.to_be_bytes()),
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

/// HMAC parametrizado da mensagem anterior ao atributo de integridade.
/// O header length é ajustado para incluir o atributo, mas o atributo e
/// seu valor não entram no cálculo (RFC 8489 §14.5 p/ SHA1, §14.6 p/
/// SHA256; o length **exclui** o header de 20 bytes — §5, conforme a
/// Errata ID 6268 ao vetor B.1). SHA256 usa o HMAC completo (32 bytes,
/// sem truncamento — §14.6 só permite truncar se o uso STUN permitir).
fn integrity_mac(prefix: &[u8], key: &[u8], algo: IntegrityAlgorithm) -> Vec<u8> {
    debug_assert!(prefix.len() >= 20);
    let message_len = (prefix.len() - 20 + 4 + algo.mac_len()) as u16;
    let mut covered = prefix.to_vec();
    covered[2..4].copy_from_slice(&message_len.to_be_bytes());
    match algo {
        IntegrityAlgorithm::Sha1 => {
            let mut mac =
                HmacSha1::new_from_slice(key).expect("HMAC aceita qualquer tamanho de chave");
            mac.update(&covered);
            mac.finalize().into_bytes().to_vec()
        }
        IntegrityAlgorithm::Sha256 => hmac_sha256(key, &covered).to_vec(),
    }
}

/// MAC (20 ou 32 bytes) de `prefix` (header STUN + atributos anteriores
/// ao atributo de integridade) com `algo`. Helper público e puro para
/// o integrador construir/verificar MESSAGE-INTEGRITY{,-SHA256}.
pub fn compute_integrity(prefix: &[u8], key: &[u8], algo: IntegrityAlgorithm) -> Vec<u8> {
    integrity_mac(prefix, key, algo)
}

/// HMAC-SHA256 da mensagem anterior ao atributo MESSAGE-INTEGRITY-SHA256 (§14.6).
#[cfg(test)]
fn message_integrity_sha256(prefix: &[u8], key: &[u8]) -> [u8; 32] {
    let mac = integrity_mac(prefix, key, IntegrityAlgorithm::Sha256);
    let mut out = [0u8; 32];
    out.copy_from_slice(&mac);
    out
}

/// Monta request STUN com o atributo de integridade de `algo` como
/// último atributo (sem FINGERPRINT). O HMAC cobre somente os bytes
/// anteriores ao atributo, com o length do header ajustado para incluí-lo.
fn encode_request_with_integrity(
    msg_type: u16,
    tx_id: [u8; 12],
    attrs: &[Attr<'_>],
    key: &[u8],
    algo: IntegrityAlgorithm,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(128);
    buf.extend_from_slice(&msg_type.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());
    buf.extend_from_slice(&MAGIC_BYTES);
    buf.extend_from_slice(&tx_id);
    for attr in attrs {
        encode_attr(attr, &tx_id, &mut buf);
    }
    let mac = integrity_mac(&buf, key, algo);
    let total_len = (buf.len() - 20 + 4 + mac.len()) as u16;
    buf[2..4].copy_from_slice(&total_len.to_be_bytes());
    put_attr(&mut buf, algo.attr_type(), &mac);
    buf
}

/// Monta request STUN com MESSAGE-INTEGRITY (HMAC-SHA1 com a chave dada).
/// A MI é sempre o último atributo (sem FINGERPRINT).
#[cfg(test)]
fn encode_request(msg_type: u16, tx_id: [u8; 12], attrs: &[Attr<'_>], key: &[u8]) -> Vec<u8> {
    encode_request_with_integrity(msg_type, tx_id, attrs, key, IntegrityAlgorithm::Sha1)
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

#[cfg(test)]
fn append_auth_attrs<'a>(
    attrs: &mut Vec<Attr<'a>>,
    username: &'a [u8],
    realm: &'a [u8],
    nonce: &'a [u8],
) {
    attrs.push(Attr::Username(username));
    attrs.push(Attr::Realm(realm));
    attrs.push(Attr::Nonce(nonce));
}

/// Atributos de autenticação já negociados (RFC 8489 §9.2.5): USERHASH ou
/// USERNAME, REALM, NONCE e, havendo negociação, o eco verbatim de
/// PASSWORD-ALGORITHMS + PASSWORD-ALGORITHM escolhido — nessa ordem,
/// sempre antes do atributo de integridade (que vai por último).
#[allow(clippy::too_many_arguments)]
fn append_negotiated_auth_attrs<'a>(
    attrs: &mut Vec<Attr<'a>>,
    username: &'a [u8],
    userhash: Option<&'a [u8]>,
    realm: &'a [u8],
    nonce: &'a [u8],
    password_algorithms: Option<&'a [u8]>,
    password_algorithm: Option<&'a [u8]>,
) {
    if let Some(hash) = userhash {
        attrs.push(Attr::UserHash(hash));
    } else {
        attrs.push(Attr::Username(username));
    }
    attrs.push(Attr::Realm(realm));
    attrs.push(Attr::Nonce(nonce));
    if let Some(raw) = password_algorithms {
        attrs.push(Attr::PasswordAlgorithms(raw));
    }
    if let Some(raw) = password_algorithm {
        attrs.push(Attr::PasswordAlgorithm(raw));
    }
}

/// Resultado puro da negociação de credenciais long-term com um desafio
/// 401/438 (RFC 8489 §9.2.5), para o integrador/callers reutilizarem sem
/// reimplementar a derivação. Nenhum campo contém a senha.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegotiatedAuth {
    /// Algoritmo de derivação da chave (define `key`).
    pub password_algorithm: PasswordAlgorithm,
    /// MESSAGE-INTEGRITY (SHA1) ou MESSAGE-INTEGRITY-SHA256.
    pub integrity: IntegrityAlgorithm,
    /// Chave HMAC derivada (16 bytes MD5 / 32 bytes SHA-256).
    pub key: Vec<u8>,
    /// Valor bruto de PASSWORD-ALGORITHMS do desafio, para ecoar verbatim
    /// no próximo request (§9.2.5); `None` no fluxo legado sem negociação.
    pub password_algorithms: Option<Vec<u8>>,
    /// Valor codificado de PASSWORD-ALGORITHM escolhido; `None` no legado.
    pub password_algorithm_attr: Option<Vec<u8>>,
    /// USERHASH a enviar no lugar de USERNAME, quando o nonce pede
    /// anonimato (§9.2.5); `None` = enviar USERNAME.
    pub userhash: Option<[u8; 32]>,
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

/// Negocia as credenciais long-term a partir de um desafio 401/438
/// (realm/nonce + PASSWORD-ALGORITHMS opcional), seguindo o RFC 8489:
///
/// - Sem PASSWORD-ALGORITHMS e sem o bit "Password algorithms" no cookie
///   do nonce: legado MD5 + HMAC-SHA1 (`key = MD5(user:realm:pass)`).
/// - Com PASSWORD-ALGORITHMS (gatilho é a *presença* do atributo,
///   §9.2.5): eco verbatim do atributo, PASSWORD-ALGORITHM = **primeiro
///   algoritmo suportado da lista** (MD5 `0x0001` ou SHA-256 `0x0002`;
///   parâmetros devem ser vazios, §18.5.1) e integridade SHA256 daí em
///   diante (§9.2.5: "all subsequent requests MUST be authenticated
///   using MESSAGE-INTEGRITY-SHA256 only"; coerente com §9.2.4 no
///   servidor). A chave SHA-256 é `SHA-256(user:realm:pass)` (§18.5.1.2)
///   — **não** é chave SCRAM nem `SHA-256(password)` isolado.
/// - Cookie com bit de password-algorithms mas sem o atributo: recusa
///   (bid-down, §9.2.5 "MUST NOT retry"). Lista sem algoritmo suportado
///   ou com parâmetros: recusa idem. Lista malformada: erro de protocolo.
/// - Bit "Username anonymity" no cookie: USERHASH em vez de USERNAME
///   (§9.2.5/§14.4), combinável com qualquer esquema acima.
///
/// Só loga o esquema escolhido, nunca credenciais/chaves.
pub fn negotiate_auth(
    username: &str,
    realm: &[u8],
    password: &str,
    nonce: &[u8],
    password_algorithms_attr: Option<&[u8]>,
) -> Result<NegotiatedAuth, TurnError> {
    let features = nonce_security_features(nonce)?;
    let password_algorithms_bit = features.is_some_and(|f| f.password_algorithms);
    let username_anonymity_bit = features.is_some_and(|f| f.username_anonymity);
    let userhash = username_anonymity_bit.then(|| compute_userhash(username.as_bytes(), realm));

    let (password_algorithm, integrity, echo, algorithm_attr) = match password_algorithms_attr {
        Some(raw) => {
            let entries = parse_password_algorithms(raw).ok_or_else(|| {
                warn!("[turn] PASSWORD-ALGORITHMS malformado no desafio; não vou repetir");
                TurnError::Protocol("PASSWORD-ALGORITHMS malformado".into())
            })?;
            let chosen = entries
                .iter()
                .find_map(|e| PasswordAlgorithm::from_code(e.algorithm).map(|a| (a, e)));
            let Some((chosen_algo, chosen_entry)) = chosen else {
                warn!("[turn] desafio sem MD5/SHA-256 em PASSWORD-ALGORITHMS; não vou repetir o request");
                return Err(TurnError::Protocol(
                    "PASSWORD-ALGORITHMS sem algoritmo de senha suportado (MD5/SHA-256)".into(),
                ));
            };
            if !chosen_entry.parameters.is_empty() {
                warn!("[turn] PASSWORD-ALGORITHMS com parâmetros não suportados para o algoritmo escolhido; não vou repetir");
                return Err(TurnError::Protocol(
                    "PASSWORD-ALGORITHMS com parâmetros não suportados".into(),
                ));
            }
            (
                chosen_algo,
                IntegrityAlgorithm::Sha256,
                Some(raw.to_vec()),
                Some(encode_password_algorithm(chosen_algo)),
            )
        }
        None if password_algorithms_bit => {
            warn!("[turn] nonce exige PASSWORD-ALGORITHMS (proteção bid-down RFC 8489 §9.2.5) mas o atributo está ausente; não vou repetir");
            return Err(TurnError::Protocol(
                    "desafio com bit Password algorithms no nonce mas sem PASSWORD-ALGORITHMS (bid-down RFC 8489 §9.2.5)"
                        .into(),
                ));
        }
        None => (PasswordAlgorithm::Md5, IntegrityAlgorithm::Sha1, None, None),
    };

    let key = password_algorithm.derive_key(username, realm, password);
    debug!(
        "[turn] credenciais negociadas: password_algorithm={password_algorithm:?} integrity={integrity:?} userhash={} negociado={}",
        userhash.is_some(),
        echo.is_some()
    );
    Ok(NegotiatedAuth {
        password_algorithm,
        integrity,
        key,
        password_algorithms: echo,
        password_algorithm_attr: algorithm_attr,
        userhash,
    })
}

/// Verifica o atributo de integridade de `algo` com a chave dada.
/// SHA1 exige exatamente 20 bytes; SHA256 aceita 16..=32 múltiplo de 4
/// (§14.6 permite truncamento da cauda — comparamos só o prefixo
/// presente), embora geremos sempre os 32 bytes completos.
fn verify_integrity_with_algorithm(
    msg: &ParsedMessage<'_>,
    key: &[u8],
    algo: IntegrityAlgorithm,
) -> bool {
    // Localiza o atributo; seu header e valor não entram no HMAC. O header
    // length usado no cálculo, porém, inclui o atributo (§14.5/§14.6).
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
        if attr_type == algo.attr_type() {
            let len_ok = match algo {
                IntegrityAlgorithm::Sha1 => attr_len == 20,
                IntegrityAlgorithm::Sha256 => {
                    (16..=32).contains(&attr_len) && attr_len.is_multiple_of(4)
                }
            };
            if !len_ok {
                return false;
            }
            mi_offsets = Some((offset, value_start, attr_len));
            break;
        }
        offset = value_start + ((attr_len + 3) & !3);
    }
    let Some((mi_attr_offset, mi_value_offset, attr_len)) = mi_offsets else {
        return false;
    };
    let expected = integrity_mac(&msg.raw[..mi_attr_offset], key, algo);
    expected[..attr_len] == msg.raw[mi_value_offset..mi_value_offset + attr_len]
}

/// Verifica a MESSAGE-INTEGRITY (HMAC-SHA1) com a chave long-term dada.
#[cfg(test)]
fn verify_integrity(msg: &ParsedMessage<'_>, key: &[u8]) -> bool {
    verify_integrity_with_algorithm(msg, key, IntegrityAlgorithm::Sha1)
}

/// Verifica MESSAGE-INTEGRITY{,-SHA256} de um pacote STUN bruto com
/// `algo`. Helper público para o integrador validar respostas sem
/// expor o parser interno.
pub fn verify_message_integrity(raw: &[u8], key: &[u8], algo: IntegrityAlgorithm) -> bool {
    let Some(msg) = parse_message(raw) else {
        return false;
    };
    verify_integrity_with_algorithm(&msg, key, algo)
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

/// Stream TCP/TLS cru (caixa para unificar TCP puro e TLS sobre TCP).
type BoxStream = Pin<Box<dyn AsyncReadWriteBoxed + Send>>;
trait AsyncReadWriteBoxed: AsyncRead + AsyncWrite {}
impl<T: AsyncRead + AsyncWrite + ?Sized> AsyncReadWriteBoxed for T {}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Transporte sobre stream de uma sessão TURN (`turns:`/TCP): leitura roda
/// numa pump task que entrega frames crus; escrita é serializada por mutex.
/// Handles são clonáveis para permitir `TurnIo` independente da sessão.
#[derive(Clone)]
pub struct TcpParts {
    writer: Arc<Mutex<tokio::io::WriteHalf<BoxStream>>>,
    rx: Arc<Mutex<mpsc::Receiver<Vec<u8>>>>,
    notify: Arc<Notify>,
    _pump_guard: Arc<AbortOnDrop>,
}

enum TcpFrameParse {
    Frame(Vec<u8>, usize),
    Incomplete,
    Invalid,
}

/// Próximo frame de um stream TURN (RFC 8656 §11): ChannelData tem primeiro
/// byte em 64..=127 (length nos bytes 2..4, padding até múltiplo de 4);
/// qualquer outro frame é STUN (length nos bytes 2..4 sobre o restante).
/// Devolve os bytes do frame (sem o padding do ChannelData) e o consumido.
fn next_tcp_frame(buf: &[u8]) -> TcpFrameParse {
    if buf.len() < 4 {
        return TcpFrameParse::Incomplete;
    }
    let len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    if (64..=127).contains(&buf[0]) {
        let padded = 4 + len.div_ceil(4) * 4;
        if buf.len() < padded {
            return TcpFrameParse::Incomplete;
        }
        TcpFrameParse::Frame(buf[..4 + len].to_vec(), padded)
    } else if buf[0] < 0x40 {
        if buf.len() < 20 {
            return TcpFrameParse::Incomplete;
        }
        let total = 20 + len;
        if buf.len() < total {
            return TcpFrameParse::Incomplete;
        }
        TcpFrameParse::Frame(buf[..total].to_vec(), total)
    } else {
        TcpFrameParse::Invalid
    }
}

const TCP_FRAME_CHANNEL_CAPACITY: usize = 512;
const TCP_FRAME_MAX_BYTES: usize = 64 * 1024;

/// Pump de leitura do stream TURN: acumula bytes, extrai frames e entrega
/// ao canal da sessão, avisando o loop principal a cada entrega.
async fn pump_tcp_reader(
    mut reader: tokio::io::ReadHalf<BoxStream>,
    tx: mpsc::Sender<Vec<u8>>,
    notify: Arc<Notify>,
) {
    let mut pending: Vec<u8> = Vec::with_capacity(8192);
    let mut chunk = vec![0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                pending.extend_from_slice(&chunk[..n]);
                if pending.len() > TCP_FRAME_MAX_BYTES * 4 {
                    warn!("[turn] stream TCP com dados demais sem frame completo; encerrando");
                    break;
                }
                loop {
                    match next_tcp_frame(&pending) {
                        TcpFrameParse::Frame(frame, consumed) => {
                            pending.drain(..consumed);
                            if tx.send(frame).await.is_err() {
                                return;
                            }
                            notify.notify_one();
                        }
                        TcpFrameParse::Incomplete => break,
                        TcpFrameParse::Invalid => {
                            warn!("[turn] frame inválido no stream TCP/TURN; encerrando pump");
                            return;
                        }
                    }
                }
            }
        }
    }
}

/// Monta as partes TCP a partir de um stream já conectado (TCP puro ou TLS)
/// e dispara a pump de leitura.
fn tcp_parts_from_stream(stream: BoxStream) -> TcpParts {
    let (reader, writer) = tokio::io::split(stream);
    let notify = Arc::new(Notify::new());
    let (tx, rx) = mpsc::channel::<Vec<u8>>(TCP_FRAME_CHANNEL_CAPACITY);
    let pump_notify = Arc::clone(&notify);
    let pump_handle = tokio::spawn(async move {
        pump_tcp_reader(reader, tx, pump_notify).await;
    });
    TcpParts {
        writer: Arc::new(Mutex::new(writer)),
        rx: Arc::new(Mutex::new(rx)),
        notify,
        _pump_guard: Arc::new(AbortOnDrop(pump_handle.abort_handle())),
    }
}

/// E/S de controle de uma sessão TURN: ou o socket UDP compartilhado da
/// sessão ICE, ou as partes TCP da conexão `turns:`. Unifica
/// transact/recv_matching/envios dos dois transportes.
enum TurnIo<'a> {
    Udp(&'a UdpSocket),
    Tcp(TcpParts),
}

impl<'a> TurnIo<'a> {
    async fn send(&mut self, server: SocketAddr, bytes: &[u8]) -> Result<(), TurnError> {
        match self {
            TurnIo::Udp(socket) => socket
                .send_to(bytes, server)
                .await
                .map(|_| ())
                .map_err(TurnError::Io),
            TurnIo::Tcp(parts) => {
                let mut writer = parts.writer.lock().await;
                writer.write_all(bytes).await.map_err(TurnError::Io)?;
                writer.flush().await.map_err(TurnError::Io)
            }
        }
    }

    /// Próximo frame cru do transporte (UDP: datagrama com origem; TCP:
    /// frame do stream, origem = servidor TURN).
    async fn recv_raw(
        &mut self,
        server: SocketAddr,
        timeout: Duration,
        buf: &mut [u8],
    ) -> Option<(SocketAddr, Vec<u8>)> {
        match self {
            TurnIo::Udp(socket) => {
                match tokio::time::timeout(timeout, socket.recv_from(buf)).await {
                    Ok(Ok((len, from))) => Some((from, buf[..len].to_vec())),
                    _ => None,
                }
            }
            TurnIo::Tcp(parts) => {
                let mut rx = parts.rx.lock().await;
                match tokio::time::timeout(timeout, rx.recv()).await {
                    Ok(Some(frame)) => Some((server, frame)),
                    _ => None,
                }
            }
        }
    }

    /// Recebe até o deadline o primeiro frame STUN do servidor com um dos
    /// tx_ids. Todo o resto vai para `buffered` (mídia).
    async fn recv_matching(
        &mut self,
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
            match self.recv_raw(server, remaining, &mut buf).await {
                Some((from, pkt)) => {
                    if from == server {
                        if let Some(msg) = parse_message(&pkt) {
                            if tx_ids.contains(&msg.tx_id) {
                                return Some(pkt);
                            }
                        }
                    }
                    buffered.push((from, pkt));
                }
                None => return None,
            }
        }
    }

    /// Envia um request e aguarda a resposta com o tx_id (com retries).
    async fn transact(
        &mut self,
        server: SocketAddr,
        req: &[u8],
        tx_id: [u8; 12],
        buffered: &mut Vec<BufferedDatagram>,
    ) -> Result<Vec<u8>, TurnError> {
        let mut last_err = TurnError::Timeout(server);
        for _ in 0..=CONTROL_RETRIES {
            self.send(server, req).await?;
            match self.recv_matching(server, &[tx_id], buffered).await {
                Some(resp) => return Ok(resp),
                None => last_err = TurnError::Timeout(server),
            }
        }
        Err(last_err)
    }
}

fn ensure_rustls_provider() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Conecta ao servidor `turns:` (TCP + TLS com verificação webpki) e devolve
/// as partes TCP prontas para o allocate. `host` é só para o SNI/validação;
/// `addr` é o destino já resolvido.
#[allow(deprecated)]
async fn connect_turn_tls(addr: SocketAddr, host: &str) -> Result<TcpParts, TurnError> {
    ensure_rustls_provider();
    let tcp = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr))
        .await
        .map_err(|_| {
            TurnError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "connect TURN TLS",
            ))
        })?
        .map_err(TurnError::Io)?;
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let server_name = rustls::pki_types::ServerName::try_from(host.to_owned())
        .map_err(|_| TurnError::Protocol("host TLS inválido".into()))?;
    let tls = tokio::time::timeout(Duration::from_secs(5), connector.connect(server_name, tcp))
        .await
        .map_err(|_| {
            TurnError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "handshake TURN TLS",
            ))
        })?
        .map_err(TurnError::Io)?;
    Ok(tcp_parts_from_stream(Box::pin(tls)))
}

pub struct TurnSession {
    server: SocketAddr,
    username: String,
    /// Senha em memória para re-derivar a chave se realm/nonce mudarem (401/438).
    password: String,
    key: Vec<u8>,
    integrity: IntegrityAlgorithm,
    password_algorithm: PasswordAlgorithm,
    password_algorithms: Option<Vec<u8>>,
    password_algorithm_attr: Option<Vec<u8>>,
    userhash: Option<[u8; 32]>,
    realm: Vec<u8>,
    nonce: Vec<u8>,
    relayed: SocketAddr,
    refresh_at: Instant,
    permissions: HashMap<IpAddr, Instant>,
    channels: HashMap<SocketAddr, ChannelState>,
    channel_by_number: HashMap<u16, SocketAddr>,
    /// Backoff após falha de CREATE-CHANNEL-BIND/PERMISSION por alvo
    /// (evita estolos de 3 s por pacote/indicativo contra servidor adverso).
    permission_backoff: HashMap<IpAddr, Instant>,
    channel_backoff: HashMap<SocketAddr, Instant>,
    next_channel: u32,
    expired: bool,
    /// Transporte sobre stream (`turns:`/TCP); `None` = UDP no socket da sessão ICE.
    tcp_parts: Option<TcpParts>,
}

fn sanitize_stun_bytes(mut value: Vec<u8>) -> Vec<u8> {
    while value.last() == Some(&0) {
        value.pop();
    }
    value
}

fn verify_response_integrity(
    msg: &ParsedMessage<'_>,
    key: &[u8],
    preferred: IntegrityAlgorithm,
) -> Option<IntegrityAlgorithm> {
    let order = match preferred {
        IntegrityAlgorithm::Sha256 => [preferred, IntegrityAlgorithm::Sha1],
        IntegrityAlgorithm::Sha1 => [preferred, IntegrityAlgorithm::Sha256],
    };
    order
        .into_iter()
        .find(|&algo| verify_integrity_with_algorithm(msg, key, algo))
}

fn update_session_auth(
    session: &mut TurnSession,
    response: &ParsedMessage<'_>,
) -> Result<(), TurnError> {
    let nonce = find_attr(response, ATTR_NONCE)
        .ok_or_else(|| TurnError::Protocol("resposta autenticada sem NONCE".into()))?;
    let realm: Vec<u8> = find_attr(response, ATTR_REALM).map_or_else(
        || session.realm.clone(),
        |value| sanitize_stun_bytes(value.to_vec()),
    );
    let negotiated = negotiate_auth(
        &session.username,
        &realm,
        &session.password,
        nonce,
        find_attr(response, ATTR_PASSWORD_ALGORITHMS),
    )?;
    session.realm = realm;
    session.nonce = sanitize_stun_bytes(nonce.to_vec());
    session.key = negotiated.key;
    session.integrity = negotiated.integrity;
    session.password_algorithm = negotiated.password_algorithm;
    session.password_algorithms = negotiated.password_algorithms;
    session.password_algorithm_attr = negotiated.password_algorithm_attr;
    session.userhash = negotiated.userhash;
    Ok(())
}

impl TurnSession {
    /// Anexa os atributos de autenticação negociados desta sessão.
    fn append_session_auth_attrs<'a>(&'a self, attrs: &mut Vec<Attr<'a>>) {
        append_negotiated_auth_attrs(
            attrs,
            self.username.as_bytes(),
            self.userhash.as_ref().map(|h| h.as_slice()),
            &self.realm,
            &self.nonce,
            self.password_algorithms.as_deref(),
            self.password_algorithm_attr.as_deref(),
        );
    }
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
            key: vec![0x42u8; 16],
            integrity: IntegrityAlgorithm::Sha1,
            password_algorithm: PasswordAlgorithm::Md5,
            password_algorithms: None,
            password_algorithm_attr: None,
            userhash: None,
            realm: b"example.org".to_vec(),
            nonce: b"nonce".to_vec(),
            relayed,
            refresh_at: Instant::now() + Duration::from_secs(300),
            permissions: HashMap::new(),
            channels: HashMap::new(),
            channel_by_number: HashMap::new(),
            permission_backoff: HashMap::new(),
            channel_backoff: HashMap::new(),
            next_channel: 0,
            expired: false,
            tcp_parts: None,
        }
    }

    /// E/S desta sessão sobre o socket UDP dado (ou sobre o stream TCP/TLS,
    /// quando a alocação foi feita via `turns:`).
    fn io<'a>(&self, socket: &'a UdpSocket) -> TurnIo<'a> {
        match &self.tcp_parts {
            Some(parts) => TurnIo::Tcp(parts.clone()),
            None => TurnIo::Udp(socket),
        }
    }

    /// `true` quando a alocação vive sobre stream TCP/TLS.
    pub fn is_tcp(&self) -> bool {
        self.tcp_parts.is_some()
    }

    /// Acorda o loop do peer quando a pump TCP entrega um frame novo.
    pub fn tcp_notify(&self) -> Option<Arc<Notify>> {
        self.tcp_parts
            .as_ref()
            .map(|parts| Arc::clone(&parts.notify))
    }

    /// Drena (sem esperar) os frames já entregues pela pump TCP. Canal
    /// fechado (pump encerrada) marca a sessão como expirada.
    pub fn drain_tcp_messages(&mut self) -> Vec<Vec<u8>> {
        let Some(parts) = self.tcp_parts.clone() else {
            return Vec::new();
        };
        let Ok(mut rx) = parts.rx.try_lock() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        loop {
            match rx.try_recv() {
                Ok(frame) => out.push(frame),
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.expired = true;
                    break;
                }
            }
        }
        out
    }

    /// Aloca um endereço relayed. Tenta os URLs do servidor em ordem
    /// (`turn:` UDP no socket IPv4 ou IPv6 da sessão; depois `turns:` TLS/TCP
    /// com conexão própria); o primeiro que alocar vence. Falha é não-fatal
    /// para o chamador (segue sem relay).
    /// Sobre UDP IPv6, tenta alocar família IPv6 (`REQUESTED-ADDRESS-FAMILY`)
    /// e faz fallback gracioso para IPv4 se o servidor retornar 440/420.
    pub async fn establish(
        socket_v4: &UdpSocket,
        socket_v6: Option<&UdpSocket>,
        config: &TurnServerConfig,
        buffered: &mut Vec<BufferedDatagram>,
    ) -> Result<Self, TurnError> {
        let mut last_err = TurnError::Protocol("nenhum URL TURN configurado".into());
        for url in &config.urls {
            let addrs: Vec<SocketAddr> = lookup_host(url.as_str())
                .await
                .map(|it| {
                    it.filter(|a| a.is_ipv4() || (a.is_ipv6() && socket_v6.is_some()))
                        .collect()
                })
                .unwrap_or_default();
            if addrs.is_empty() {
                debug!("[turn] sem resolução para {url}");
                continue;
            }
            for server in addrs {
                let socket = if server.is_ipv6() {
                    match socket_v6 {
                        Some(v6) => v6,
                        None => continue,
                    }
                } else {
                    socket_v4
                };
                match allocate_udp_on_server(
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
        for host_port in &config.tls_urls {
            let addrs: Vec<SocketAddr> = lookup_host(host_port.as_str())
                .await
                .map(|it| it.collect())
                .unwrap_or_default();
            if addrs.is_empty() {
                debug!("[turn] sem resolução para turns: {host_port}");
                continue;
            }
            let host = tls_host_for_server_name(host_port);
            for server in addrs {
                let parts = match connect_turn_tls(server, &host).await {
                    Ok(parts) => parts,
                    Err(err) => {
                        debug!("[turn] conexão turns: para {server} falhou: {err}");
                        last_err = err;
                        continue;
                    }
                };
                let mut io = TurnIo::Tcp(parts.clone());
                match allocate_on_server(
                    &mut io,
                    server,
                    &config.username,
                    &config.credential,
                    buffered,
                    Some(parts),
                    None,
                )
                .await
                {
                    Ok(session) => {
                        debug!(
                            "[turn] alocação relayed {} via turns: {server}",
                            session.relayed
                        );
                        return Ok(session);
                    }
                    Err(err) => {
                        debug!("[turn] turns: {server} falhou: {err}");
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
        if self
            .permission_backoff
            .get(&peer_ip)
            .is_some_and(|&retry| retry > now)
        {
            // Falha recente: não repete a transação (até 3 s de estalo no
            // loop do peer) antes do fim do backoff.
            return Err(TurnError::Protocol(
                "permission em backoff após falha recente".into(),
            ));
        }
        let mut io = self.io(socket);
        match create_permission(&mut io, self, peer_ip, buffered).await {
            Ok(()) => {
                self.permission_backoff.remove(&peer_ip);
                self.permissions.insert(peer_ip, now + PERMISSION_LIFETIME);
                Ok(())
            }
            Err(err) => {
                self.permission_backoff
                    .insert(peer_ip, now + CONTROL_RETRY_BACKOFF);
                Err(err)
            }
        }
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
        let bind_in_backoff = self
            .channel_backoff
            .get(peer)
            .is_some_and(|&retry| retry > now);
        if !channel_ok && !bind_in_backoff {
            match self.bind_channel(socket, peer, buffered).await {
                Ok(()) => {
                    self.channel_backoff.remove(peer);
                }
                Err(err) => {
                    self.channel_backoff
                        .insert(*peer, now + CONTROL_RETRY_BACKOFF);
                    // Canal antigo (se restar) está inválido/expirado: remove
                    // para os envios caírem em Send indication durante o backoff.
                    if let Some(old) = self.channels.remove(peer) {
                        self.channel_by_number.remove(&old.number);
                    }
                    warn!("[turn] channel bind falhou ({err}); usando Send indication");
                    let mut io = self.io(socket);
                    return send_indication(&mut io, self, peer, data).await;
                }
            }
        }
        // Só usa ChannelData com canal válido; durante backoff (ou sem canal)
        // cai em Send indication, como após falha de bind.
        if let Some(ch) = self
            .channels
            .get(peer)
            .filter(|ch| ch.refresh_at > now + Duration::from_secs(30))
        {
            let mut pkt = encode_channel_data(ch.number, data);
            // RFC 8656 §11: sobre stream, ChannelData é preenchido até
            // múltiplo de 4 (o padding não entra no campo length).
            if self.is_tcp() {
                while !pkt.len().is_multiple_of(4) {
                    pkt.push(0);
                }
            }
            let mut io = self.io(socket);
            io.send(self.server, &pkt).await?;
            Ok(())
        } else {
            let mut io = self.io(socket);
            send_indication(&mut io, self, peer, data).await
        }
    }

    async fn bind_channel(
        &mut self,
        socket: &UdpSocket,
        peer: &SocketAddr,
        buffered: &mut Vec<BufferedDatagram>,
    ) -> Result<(), TurnError> {
        let number = self.next_channel_number();
        // Uma tentativa + uma repetição após 401/438 (nonce/realm atualizados).
        for _ in 0..2 {
            let tx_id: [u8; 12] = rand::random();
            let mut attrs = vec![Attr::ChannelNumber(number), Attr::XorPeerAddress(*peer)];
            self.append_session_auth_attrs(&mut attrs);
            let req = encode_request_with_integrity(
                CHANNEL_BIND_REQUEST,
                tx_id,
                &attrs,
                &self.key,
                self.integrity,
            );
            let resp = {
                let mut io = self.io(socket);
                io.transact(self.server, &req, tx_id, buffered).await?
            };
            match check_success_with_integrity(&resp, &tx_id, &self.key, self.integrity) {
                Ok(_) => {
                    let refresh_at = Instant::now() + CHANNEL_LIFETIME - Duration::from_secs(60);
                    self.channels
                        .insert(*peer, ChannelState { number, refresh_at });
                    self.channel_by_number.insert(number, *peer);
                    return Ok(());
                }
                Err(TurnError::ServerError(438)) | Err(TurnError::AuthFailed) => {
                    if let Some(parsed) = parse_message(&resp) {
                        update_session_auth(self, &parsed)?;
                        continue;
                    }
                    return Err(TurnError::ServerError(438));
                }
                Err(err) => return Err(err),
            }
        }
        Err(TurnError::ServerError(438))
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
            self.append_session_auth_attrs(&mut attrs);
            let req = encode_request_with_integrity(
                REFRESH_REQUEST,
                tx_id,
                &attrs,
                &self.key,
                self.integrity,
            );
            let mut io = self.io(socket);
            match io.transact(self.server, &req, tx_id, buffered).await {
                Ok(resp) => {
                    match check_success_with_integrity(&resp, &tx_id, &self.key, self.integrity) {
                        Ok(parsed) => {
                            let lifetime = find_attr(&parsed, ATTR_LIFETIME)
                                .and_then(|v| {
                                    (v.len() == 4)
                                        .then(|| u32::from_be_bytes([v[0], v[1], v[2], v[3]]))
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
                    }
                }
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

fn tls_host_for_server_name(host_port: &str) -> String {
    if let Some(rest) = host_port.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            return rest[..end].to_owned();
        }
    }
    match host_port.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() => {
            host.to_owned()
        }
        _ => host_port.to_owned(),
    }
}

async fn allocate_udp_on_server(
    socket: &UdpSocket,
    server: SocketAddr,
    username: &str,
    password: &str,
    buffered: &mut Vec<BufferedDatagram>,
) -> Result<TurnSession, TurnError> {
    let mut io = TurnIo::Udp(socket);
    if server.is_ipv6() {
        match allocate_on_server(
            &mut io,
            server,
            username,
            password,
            buffered,
            None,
            Some(ADDRESS_FAMILY_IPV6),
        )
        .await
        {
            Ok(session) => return Ok(session),
            Err(TurnError::ServerError(code @ (440 | 420))) => {
                debug!(
                    "[turn] {server} não suporta alocação IPv6 (erro {code}); tentando fallback IPv4"
                );
            }
            Err(err) => return Err(err),
        }
    }
    allocate_on_server(&mut io, server, username, password, buffered, None, None).await
}

async fn allocate_on_server(
    io: &mut TurnIo<'_>,
    server: SocketAddr,
    username: &str,
    password: &str,
    buffered: &mut Vec<BufferedDatagram>,
    tcp_parts: Option<TcpParts>,
    requested_family: Option<u8>,
) -> Result<TurnSession, TurnError> {
    // Tentativa sem credenciais para obter REALM + NONCE (espera-se 401).
    let tx1: [u8; 12] = rand::random();
    let mut req = Vec::with_capacity(40);
    req.extend_from_slice(&ALLOCATE_REQUEST.to_be_bytes());
    req.extend_from_slice(&0u16.to_be_bytes());
    req.extend_from_slice(&MAGIC_BYTES);
    req.extend_from_slice(&tx1);
    let mut tmp = Vec::new();
    encode_attr(&Attr::RequestedTransportUdp, &tx1, &mut tmp);
    if let Some(family) = requested_family {
        encode_attr(&Attr::RequestedAddressFamily(family), &tx1, &mut tmp);
    }
    req.extend_from_slice(&tmp);
    let len = (req.len() - 20) as u16;
    req[2..4].copy_from_slice(&len.to_be_bytes());
    io.send(server, &req).await?;

    let resp_raw = io
        .recv_matching(server, &[tx1], buffered)
        .await
        .ok_or(TurnError::Timeout(server))?;
    let resp =
        parse_message(&resp_raw).ok_or_else(|| TurnError::Protocol("resposta ilegível".into()))?;

    let (realm, nonce, negotiated) = match msg_class(resp.msg_type) {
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
                return Err(TurnError::ServerError(code));
            }
            let realm = sanitize_stun_bytes(
                find_attr(&resp, ATTR_REALM)
                    .ok_or_else(|| TurnError::Protocol("401 sem REALM".into()))?
                    .to_vec(),
            );
            let nonce = sanitize_stun_bytes(
                find_attr(&resp, ATTR_NONCE)
                    .ok_or_else(|| TurnError::Protocol("401 sem NONCE".into()))?
                    .to_vec(),
            );
            let negotiated = negotiate_auth(
                username,
                &realm,
                password,
                &nonce,
                find_attr(&resp, ATTR_PASSWORD_ALGORITHMS),
            )?;
            (realm, nonce, negotiated)
        }
        _ => return Err(TurnError::Protocol("classe inesperada".into())),
    };

    // Tentativa com credenciais; 438 (stale nonce) delega a allocate_with_nonce.
    let tx: [u8; 12] = rand::random();
    let mut attrs = vec![Attr::RequestedTransportUdp];
    if let Some(family) = requested_family {
        attrs.push(Attr::RequestedAddressFamily(family));
    }
    append_negotiated_auth_attrs(
        &mut attrs,
        username.as_bytes(),
        negotiated.userhash.as_ref().map(|h| h.as_slice()),
        &realm,
        &nonce,
        negotiated.password_algorithms.as_deref(),
        negotiated.password_algorithm_attr.as_deref(),
    );
    let req = encode_request_with_integrity(
        ALLOCATE_REQUEST,
        tx,
        &attrs,
        &negotiated.key,
        negotiated.integrity,
    );
    io.send(server, &req).await?;
    let resp_raw = io
        .recv_matching(server, &[tx], buffered)
        .await
        .ok_or(TurnError::Timeout(server))?;
    let (resp, verified_integrity) = check_authenticated_response_integrity_flexible(
        &resp_raw,
        &tx,
        &negotiated.key,
        negotiated.integrity,
    )?;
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
                key: negotiated.key,
                integrity: verified_integrity,
                password_algorithm: negotiated.password_algorithm,
                password_algorithms: negotiated.password_algorithms,
                password_algorithm_attr: negotiated.password_algorithm_attr,
                userhash: negotiated.userhash,
                realm,
                nonce,
                relayed,
                refresh_at: Instant::now()
                    + Duration::from_secs(u64::from(lifetime) / 2).max(Duration::from_secs(60)),
                permissions: HashMap::new(),
                channels: HashMap::new(),
                channel_by_number: HashMap::new(),
                permission_backoff: HashMap::new(),
                channel_backoff: HashMap::new(),
                next_channel: 0,
                expired: false,
                tcp_parts,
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
                    let new_negotiated = negotiate_auth(
                        username,
                        &new_realm,
                        password,
                        &new_nonce,
                        find_attr(&resp, ATTR_PASSWORD_ALGORITHMS),
                    )?;
                    debug!("[turn] stale nonce, repetindo allocate");
                    return allocate_with_nonce(
                        io,
                        server,
                        username,
                        password,
                        new_realm,
                        new_nonce,
                        new_negotiated,
                        buffered,
                        tcp_parts,
                        requested_family,
                    )
                    .await;
                }
                return Err(TurnError::ServerError(438));
            }
            if code == 401 {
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
    io: &mut TurnIo<'_>,
    server: SocketAddr,
    username: &str,
    password: &str,
    realm: Vec<u8>,
    nonce: Vec<u8>,
    negotiated: NegotiatedAuth,
    buffered: &mut Vec<BufferedDatagram>,
    tcp_parts: Option<TcpParts>,
    requested_family: Option<u8>,
) -> Result<TurnSession, TurnError> {
    let tx: [u8; 12] = rand::random();
    let mut attrs = vec![Attr::RequestedTransportUdp];
    if let Some(family) = requested_family {
        attrs.push(Attr::RequestedAddressFamily(family));
    }
    append_negotiated_auth_attrs(
        &mut attrs,
        username.as_bytes(),
        negotiated.userhash.as_ref().map(|h| h.as_slice()),
        &realm,
        &nonce,
        negotiated.password_algorithms.as_deref(),
        negotiated.password_algorithm_attr.as_deref(),
    );
    let req = encode_request_with_integrity(
        ALLOCATE_REQUEST,
        tx,
        &attrs,
        &negotiated.key,
        negotiated.integrity,
    );
    io.send(server, &req).await?;
    let resp_raw = io
        .recv_matching(server, &[tx], buffered)
        .await
        .ok_or(TurnError::Timeout(server))?;
    let resp = check_success_with_integrity(&resp_raw, &tx, &negotiated.key, negotiated.integrity)?;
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
        key: negotiated.key,
        integrity: negotiated.integrity,
        password_algorithm: negotiated.password_algorithm,
        password_algorithms: negotiated.password_algorithms,
        password_algorithm_attr: negotiated.password_algorithm_attr,
        userhash: negotiated.userhash,
        realm,
        nonce,
        relayed,
        refresh_at: Instant::now()
            + Duration::from_secs(u64::from(lifetime) / 2).max(Duration::from_secs(60)),
        permissions: HashMap::new(),
        channels: HashMap::new(),
        channel_by_number: HashMap::new(),
        permission_backoff: HashMap::new(),
        channel_backoff: HashMap::new(),
        next_channel: 0,
        expired: false,
        tcp_parts,
    })
}

async fn create_permission(
    io: &mut TurnIo<'_>,
    session: &mut TurnSession,
    peer_ip: IpAddr,
    buffered: &mut Vec<BufferedDatagram>,
) -> Result<(), TurnError> {
    // Uma tentativa + uma repetição após 401/438 (nonce/realm atualizados).
    for _ in 0..2 {
        let peer = SocketAddr::new(peer_ip, 0);
        let tx: [u8; 12] = rand::random();
        let mut attrs = vec![Attr::XorPeerAddress(peer)];
        session.append_session_auth_attrs(&mut attrs);
        let req = encode_request_with_integrity(
            CREATE_PERMISSION_REQUEST,
            tx,
            &attrs,
            &session.key,
            session.integrity,
        );
        let resp_raw = io.transact(session.server, &req, tx, buffered).await?;
        match check_success_with_integrity(&resp_raw, &tx, &session.key, session.integrity) {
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
    io: &mut TurnIo<'_>,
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
    io.send(session.server, &pkt).await
}

/// 401/438/403 sem integridade válida normalmente significa credenciais
/// rejeitadas/rotacionadas no servidor (a resposta de erro é assinada com a
/// chave atual, que difere da nossa se estivermos com credencial antiga).
fn auth_error_from_unverified(resp: &ParsedMessage<'_>) -> Option<TurnError> {
    if msg_class(resp.msg_type) != 3 {
        return None;
    }
    let code = find_attr(resp, ATTR_ERROR_CODE).and_then(parse_error_code)?;
    match code {
        401 | 438 => Some(TurnError::AuthFailed),
        403 => Some(TurnError::ServerError(403)),
        _ => None,
    }
}

fn check_authenticated_response_with_integrity<'a>(
    resp_raw: &'a [u8],
    tx_id: &[u8; 12],
    key: &[u8],
    algo: IntegrityAlgorithm,
) -> Result<ParsedMessage<'a>, TurnError> {
    let resp =
        parse_message(resp_raw).ok_or_else(|| TurnError::Protocol("resposta ilegível".into()))?;
    if resp.tx_id != *tx_id {
        return Err(TurnError::Protocol("tx_id divergente".into()));
    }
    if !verify_integrity_with_algorithm(&resp, key, algo) {
        if let Some(err) = auth_error_from_unverified(&resp) {
            return Err(err);
        }
        return Err(TurnError::Protocol(
            "MESSAGE-INTEGRITY ausente ou inválida para o esquema negociado".into(),
        ));
    }
    Ok(resp)
}

fn check_authenticated_response_integrity_flexible<'a>(
    resp_raw: &'a [u8],
    tx_id: &[u8; 12],
    key: &[u8],
    algo: IntegrityAlgorithm,
) -> Result<(ParsedMessage<'a>, IntegrityAlgorithm), TurnError> {
    let resp =
        parse_message(resp_raw).ok_or_else(|| TurnError::Protocol("resposta ilegível".into()))?;
    if resp.tx_id != *tx_id {
        return Err(TurnError::Protocol("tx_id divergente".into()));
    }
    let verified = match verify_response_integrity(&resp, key, algo) {
        Some(algo) => algo,
        None => {
            if let Some(err) = auth_error_from_unverified(&resp) {
                return Err(err);
            }
            return Err(TurnError::Protocol(
                "MESSAGE-INTEGRITY ausente ou inválida para o esquema negociado".into(),
            ));
        }
    };
    Ok((resp, verified))
}

fn check_success_with_integrity<'a>(
    resp_raw: &'a [u8],
    tx_id: &[u8; 12],
    key: &[u8],
    algo: IntegrityAlgorithm,
) -> Result<ParsedMessage<'a>, TurnError> {
    let resp = check_authenticated_response_with_integrity(resp_raw, tx_id, key, algo)?;
    match msg_class(resp.msg_type) {
        2 => Ok(resp),
        3 => {
            let code = find_attr(&resp, ATTR_ERROR_CODE)
                .and_then(parse_error_code)
                .unwrap_or(0);
            Err(if code == 401 {
                TurnError::AuthFailed
            } else {
                TurnError::ServerError(code)
            })
        }
        _ => Err(TurnError::Protocol("classe inesperada".into())),
    }
}

/// Compatibilidade legada (testes): sucesso exigindo MESSAGE-INTEGRITY-SHA1.
#[cfg(test)]
fn check_success<'a>(
    resp_raw: &'a [u8],
    tx_id: &[u8; 12],
    key: &[u8],
) -> Result<ParsedMessage<'a>, TurnError> {
    check_success_with_integrity(resp_raw, tx_id, key, IntegrityAlgorithm::Sha1)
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
    fn requested_transport_udp_encodes_protocol_in_first_byte() {
        let mut out = Vec::new();
        encode_attr(&Attr::RequestedTransportUdp, &[0u8; 12], &mut out);
        assert_eq!(out, vec![0x00, 0x19, 0x00, 0x04, 17, 0, 0, 0]);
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
    fn hmac_sha256_matches_rfc4231_vector1() {
        let result = hmac_sha256(&[0x0bu8; 20], b"Hi There");
        assert_eq!(
            result.as_slice(),
            &[
                0xb0, 0x34, 0x4c, 0x61, 0xd8, 0xdb, 0x38, 0x53, 0x5c, 0xa8, 0xaf, 0xce, 0xaf, 0x0b,
                0xf1, 0x2b, 0x88, 0x1d, 0xc2, 0x00, 0xc9, 0x83, 0x3d, 0xa7, 0x26, 0xe9, 0x37, 0x6c,
                0x2e, 0x32, 0xcf, 0xf7,
            ]
        );
    }

    #[test]
    fn sha256_long_term_key_and_userhash_known_answers() {
        // SHA-256("alice:example.org:s3cr3t") / SHA-256("alice:example.org")
        // calculados independentemente da implementação (RFC 8489 §18.5.1.2/§14.4).
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let expected_key = long_term_key_sha256("alice", b"example.org", "s3cr3t");
        assert_eq!(
            hex(&expected_key),
            "bd7274828596eaeec107cd305385c8497bf4e67ad69aafe15a16f9cc9938c9bb"
        );
        assert_eq!(
            PasswordAlgorithm::Sha256.derive_key("alice", b"example.org", "s3cr3t"),
            expected_key.to_vec()
        );
        assert_eq!(
            PasswordAlgorithm::Md5.derive_key("alice", b"example.org", "s3cr3t"),
            long_term_key("alice", b"example.org", "s3cr3t").to_vec()
        );
        assert_eq!(
            hex(&compute_userhash(b"alice", b"example.org")),
            "435b7933096a304d3c734cfb833ec9075bd47ab1c0160321aed31c06a8c7009e"
        );
    }

    #[test]
    fn password_algorithms_codec_roundtrip_and_malformed() {
        let entries = vec![
            PasswordAlgorithmEntry {
                algorithm: 0x0002,
                parameters: vec![],
            },
            PasswordAlgorithmEntry {
                algorithm: 0x0001,
                parameters: vec![9, 9],
            },
            PasswordAlgorithmEntry {
                algorithm: 0x0009,
                parameters: vec![1, 2, 3, 4, 5],
            },
        ];
        let encoded = encode_password_algorithms(&entries);
        assert_eq!(
            encoded,
            vec![
                0x00, 0x02, 0x00, 0x00, // SHA-256, sem parâmetros
                0x00, 0x01, 0x00, 0x02, 9, 9, 0, 0, // MD5, params+padding
                0x00, 0x09, 0x00, 0x05, 1, 2, 3, 4, 5, 0, 0, 0,
            ]
        );
        assert_eq!(parse_password_algorithms(&encoded), Some(entries));
        assert_eq!(parse_password_algorithms(&[]), None);
        assert_eq!(parse_password_algorithms(&[0x00]), None);
        assert_eq!(parse_password_algorithms(&[0x00, 0x02, 0x00]), None);
        assert_eq!(
            parse_password_algorithms(&[0x00, 0x02, 0x00, 0x04, 0x01]),
            None
        );

        assert_eq!(
            parse_password_algorithm(&[0x00, 0x02, 0x00, 0x00]),
            Some(PasswordAlgorithmEntry {
                algorithm: 0x0002,
                parameters: vec![],
            })
        );
        assert_eq!(parse_password_algorithm(&encoded), None);
        assert_eq!(
            encode_password_algorithm(PasswordAlgorithm::Sha256),
            vec![0x00, 0x02, 0x00, 0x00]
        );
        assert_eq!(
            encode_password_algorithm(PasswordAlgorithm::Md5),
            vec![0x00, 0x01, 0x00, 0x00]
        );
    }

    #[test]
    fn negotiate_auth_schemes_and_refusals() {
        let user = "alice";
        let realm = b"example.org";
        let pass = "s3cr3t";
        let legacy_nonce = b"legacy-nonce";

        // Legado: sem atributo e sem bits no cookie → MD5 + SHA1.
        let legacy = negotiate_auth(user, realm, pass, legacy_nonce, None).expect("legado");
        assert_eq!(legacy.password_algorithm, PasswordAlgorithm::Md5);
        assert_eq!(legacy.integrity, IntegrityAlgorithm::Sha1);
        assert_eq!(legacy.key, long_term_key(user, realm, pass).to_vec());
        assert_eq!(legacy.password_algorithms, None);
        assert_eq!(legacy.password_algorithm_attr, None);
        assert_eq!(legacy.userhash, None);
        let zero_cookie = negotiate_auth(user, realm, pass, b"obMatJos2AAAA-server-nonce", None)
            .expect("cookie 0");
        assert_eq!(zero_cookie.password_algorithm, PasswordAlgorithm::Md5);

        // SHA-256 primeiro da lista → chave SHA-256 + MI-SHA256 + eco.
        let raw256 = encode_password_algorithms(&[
            PasswordAlgorithmEntry {
                algorithm: 0x0002,
                parameters: vec![],
            },
            PasswordAlgorithmEntry {
                algorithm: 0x0001,
                parameters: vec![],
            },
        ]);
        let sha256 =
            negotiate_auth(user, realm, pass, legacy_nonce, Some(&raw256)).expect("sha256");
        assert_eq!(sha256.password_algorithm, PasswordAlgorithm::Sha256);
        assert_eq!(sha256.integrity, IntegrityAlgorithm::Sha256);
        assert_eq!(sha256.key, long_term_key_sha256(user, realm, pass).to_vec());
        assert_eq!(sha256.password_algorithms, Some(raw256.clone()));
        assert_eq!(
            sha256.password_algorithm_attr,
            Some(vec![0x00, 0x02, 0x00, 0x00])
        );

        // MD5 primeiro → chave MD5, mas integridade SHA256 (§9.2.5).
        let raw_md5_first = encode_password_algorithms(&[
            PasswordAlgorithmEntry {
                algorithm: 0x0001,
                parameters: vec![],
            },
            PasswordAlgorithmEntry {
                algorithm: 0x0002,
                parameters: vec![],
            },
        ]);
        let md5_first =
            negotiate_auth(user, realm, pass, legacy_nonce, Some(&raw_md5_first)).expect("md5 1º");
        assert_eq!(md5_first.password_algorithm, PasswordAlgorithm::Md5);
        assert_eq!(md5_first.integrity, IntegrityAlgorithm::Sha256);
        assert_eq!(md5_first.key, long_term_key(user, realm, pass).to_vec());

        // Primeiro *suportado* da lista (desconhecido à frente é pulado).
        let raw_unknown_first = encode_password_algorithms(&[
            PasswordAlgorithmEntry {
                algorithm: 0x0009,
                parameters: vec![],
            },
            PasswordAlgorithmEntry {
                algorithm: 0x0002,
                parameters: vec![],
            },
        ]);
        let skipped = negotiate_auth(user, realm, pass, legacy_nonce, Some(&raw_unknown_first))
            .expect("pula desconhecido");
        assert_eq!(skipped.password_algorithm, PasswordAlgorithm::Sha256);

        // Recusas: sem suportado, parâmetros, malformado, bid-down.
        let raw_none = encode_password_algorithms(&[PasswordAlgorithmEntry {
            algorithm: 0x0009,
            parameters: vec![],
        }]);
        assert!(negotiate_auth(user, realm, pass, legacy_nonce, Some(&raw_none)).is_err());
        let raw_params = encode_password_algorithms(&[PasswordAlgorithmEntry {
            algorithm: 0x0002,
            parameters: vec![1],
        }]);
        assert!(negotiate_auth(user, realm, pass, legacy_nonce, Some(&raw_params)).is_err());
        assert!(negotiate_auth(user, realm, pass, legacy_nonce, Some(&[0x00])).is_err());
        assert!(negotiate_auth(user, realm, pass, b"obMatJos2gAAA-server-nonce", None).is_err());
        assert!(negotiate_auth(user, realm, pass, b"obMatJos2gAA-server-nonce", None).is_err());

        // Anonimato de username (bit 0x40) sozinho: legado + USERHASH.
        let anon =
            negotiate_auth(user, realm, pass, b"obMatJos2QAAA-server-nonce", None).expect("anon");
        assert_eq!(anon.password_algorithm, PasswordAlgorithm::Md5);
        assert_eq!(
            anon.userhash,
            Some(compute_userhash(user.as_bytes(), realm))
        );

        // Ambos os bits (0xC0 = 'w'): USERHASH + negociação SHA-256.
        let both = negotiate_auth(
            user,
            realm,
            pass,
            b"obMatJos2wAAA-server-nonce",
            Some(&raw256),
        )
        .expect("ambos os bits");
        assert_eq!(both.password_algorithm, PasswordAlgorithm::Sha256);
        assert_eq!(
            both.userhash,
            Some(compute_userhash(user.as_bytes(), realm))
        );
        assert!(negotiate_auth(user, realm, pass, b"obMatJos2wAAA-server-nonce", None).is_err());

        // Legado continua montável/verificável pelo caminho antigo.
        let key = long_term_key("alice", b"example.org", "s3cr3t");
        let tx_id = [0x22u8; 12];
        let mut attrs = Vec::new();
        append_auth_attrs(&mut attrs, b"alice", b"example.org", b"nonce");
        let request = encode_request(ALLOCATE_REQUEST, tx_id, &attrs, &key);
        let parsed = parse_message(&request).expect("parse legacy request");
        assert_eq!(find_attr(&parsed, ATTR_PASSWORD_ALGORITHMS), None);
        assert!(verify_integrity(&parsed, &key));
    }

    #[test]
    fn sha256_integrity_roundtrip_tamper_truncated_and_negotiated_attrs() {
        let key = long_term_key_sha256("alice", b"example.org", "s3cr3t");
        let tx_id = [0x33u8; 12];
        let raw_algos = encode_password_algorithms(&[PasswordAlgorithmEntry {
            algorithm: 0x0002,
            parameters: vec![],
        }]);
        let algo_attr = encode_password_algorithm(PasswordAlgorithm::Sha256);
        let mut attrs = vec![Attr::RequestedTransportUdp];
        append_negotiated_auth_attrs(
            &mut attrs,
            b"alice",
            None,
            b"example.org",
            b"nonce123",
            Some(&raw_algos),
            Some(&algo_attr),
        );
        // Tipo 0x0103 (success response) para exercitar check_success*.
        let pkt =
            encode_request_with_integrity(0x0103, tx_id, &attrs, &key, IntegrityAlgorithm::Sha256);
        let parsed = parse_message(&pkt).expect("parse sha256");
        assert_eq!(
            find_attr(&parsed, ATTR_PASSWORD_ALGORITHMS),
            Some(raw_algos.as_slice())
        );
        assert_eq!(
            find_attr(&parsed, ATTR_PASSWORD_ALGORITHM),
            Some(&[0x00, 0x02, 0x00, 0x00][..])
        );
        assert_eq!(
            find_attr(&parsed, ATTR_MESSAGE_INTEGRITY_SHA256).map(|v| v.len()),
            Some(32)
        );
        assert!(verify_integrity_with_algorithm(
            &parsed,
            &key,
            IntegrityAlgorithm::Sha256
        ));
        assert!(verify_message_integrity(
            &pkt,
            &key,
            IntegrityAlgorithm::Sha256
        ));
        assert!(!verify_integrity(&parsed, &key));
        assert!(!verify_message_integrity(
            &pkt,
            &key,
            IntegrityAlgorithm::Sha1
        ));
        assert!(!verify_integrity_with_algorithm(
            &parsed,
            &[0u8; 32],
            IntegrityAlgorithm::Sha256
        ));
        assert!(
            check_success_with_integrity(&pkt, &tx_id, &key, IntegrityAlgorithm::Sha256).is_ok()
        );
        assert!(check_success(&pkt, &tx_id, &key).is_err());

        // compute_integrity sobre o prefixo reproduz o MAC embutido.
        let mi_off = pkt
            .windows(4)
            .position(|w| w == [0x00, 0x1c, 0x00, 0x20])
            .expect("atributo MI-SHA256");
        assert_eq!(
            compute_integrity(&pkt[..mi_off], &key, IntegrityAlgorithm::Sha256),
            pkt[mi_off + 4..mi_off + 36].to_vec()
        );
        assert_eq!(
            message_integrity_sha256(&pkt[..mi_off], &key).to_vec(),
            pkt[mi_off + 4..mi_off + 36].to_vec()
        );

        // Adulteração invalida; truncamento a 16 bytes ainda verifica (§14.6).
        let mut tampered = pkt.clone();
        tampered[32] ^= 0x01;
        let parsed_tampered = parse_message(&tampered).expect("parse adulterado");
        assert!(!verify_integrity_with_algorithm(
            &parsed_tampered,
            &key,
            IntegrityAlgorithm::Sha256
        ));

        let mut truncated = pkt[..mi_off + 4 + 16].to_vec();
        truncated[mi_off + 2..mi_off + 4].copy_from_slice(&16u16.to_be_bytes());
        let new_len = (truncated.len() - 20) as u16;
        truncated[2..4].copy_from_slice(&new_len.to_be_bytes());
        let parsed_trunc = parse_message(&truncated).expect("parse truncado");
        assert!(verify_integrity_with_algorithm(
            &parsed_trunc,
            &key,
            IntegrityAlgorithm::Sha256
        ));
    }

    #[test]
    fn rfc8489_appendix_b1_corrected_vector_verifies() {
        // Vetor do Apêndice B.1 **corrigido pela Errata ID 6268** (o texto
        // impresso traz length absoluto 0x9c e omite PASSWORD-ALGORITHM):
        // USERHASH + NONCE + REALM + PASSWORD-ALGORITHM(SHA-256) +
        // MESSAGE-INTEGRITY-SHA256 b5c7bf00…, length 0x0090 (sem o header).
        // Username マトリックス (U+30DE U+30C8 U+30EA U+30C3 U+30AF U+30B9),
        // senha pós-OpaqueString "TheMatrIX", realm "example.org".
        let username = "\u{30de}\u{30c8}\u{30ea}\u{30c3}\u{30af}\u{30b9}";
        let expected_userhash: [u8; 32] = [
            0x4a, 0x3c, 0xf3, 0x8f, 0xef, 0x69, 0x92, 0xbd, 0xa9, 0x52, 0xc6, 0x78, 0x04, 0x17,
            0xda, 0x0f, 0x24, 0x81, 0x94, 0x15, 0x56, 0x9e, 0x60, 0xb2, 0x05, 0xc4, 0x6e, 0x41,
            0x40, 0x7f, 0x17, 0x04,
        ];
        assert_eq!(
            compute_userhash(username.as_bytes(), b"example.org"),
            expected_userhash
        );
        let key = long_term_key_sha256(username, b"example.org", "TheMatrIX");
        let expected_mac: [u8; 32] = [
            0xb5, 0xc7, 0xbf, 0x00, 0x5b, 0x6c, 0x52, 0xa2, 0x1c, 0x51, 0xc5, 0xe8, 0x92, 0xf8,
            0x19, 0x24, 0x13, 0x62, 0x96, 0xcb, 0x92, 0x7c, 0x43, 0x14, 0x93, 0x09, 0x27, 0x8c,
            0xc6, 0x51, 0x8e, 0x65,
        ];

        let tx_id: [u8; 12] = [
            0x78, 0xad, 0x34, 0x33, 0xc6, 0xad, 0x72, 0xc0, 0x29, 0xda, 0x41, 0x2e,
        ];
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&0x0001u16.to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes());
        pkt.extend_from_slice(&MAGIC_BYTES);
        pkt.extend_from_slice(&tx_id);
        put_attr(&mut pkt, ATTR_USERHASH, &expected_userhash);
        put_attr(
            &mut pkt,
            ATTR_NONCE,
            b"obMatJos2AAACf//499k954d6OL34oL9FSTvy64sA",
        );
        put_attr(&mut pkt, ATTR_REALM, b"example.org");
        put_attr(&mut pkt, ATTR_PASSWORD_ALGORITHM, &[0x00, 0x02, 0x00, 0x00]);
        let msg_len = (pkt.len() - 20 + 36) as u16;
        assert_eq!(msg_len, 0x0090);
        pkt[2..4].copy_from_slice(&msg_len.to_be_bytes());
        put_attr(&mut pkt, ATTR_MESSAGE_INTEGRITY_SHA256, &expected_mac);

        let parsed = parse_message(&pkt).expect("parse B.1 corrigido");
        assert_eq!(parsed.tx_id, tx_id);
        assert_eq!(
            find_attr(&parsed, ATTR_USERHASH),
            Some(&expected_userhash[..])
        );
        assert_eq!(
            find_attr(&parsed, ATTR_PASSWORD_ALGORITHM),
            Some(&[0x00, 0x02, 0x00, 0x00][..])
        );
        assert!(verify_integrity_with_algorithm(
            &parsed,
            &key,
            IntegrityAlgorithm::Sha256
        ));
        assert!(verify_message_integrity(
            &pkt,
            &key,
            IntegrityAlgorithm::Sha256
        ));
        assert_eq!(
            compute_integrity(&pkt[..pkt.len() - 36], &key, IntegrityAlgorithm::Sha256),
            expected_mac.to_vec()
        );
    }

    #[test]
    fn verify_response_integrity_accepts_alternate_algorithm() {
        let key_sha256 =
            PasswordAlgorithm::Sha256.derive_key("metered", b"metered.live", "test-secret");
        let tx_id = [9u8; 12];
        let pkt = encode_request_with_integrity(
            0x0103,
            tx_id,
            &[
                Attr::Username(b"metered"),
                Attr::Realm(b"metered.live"),
                Attr::Nonce(b"nonce"),
            ],
            &key_sha256,
            IntegrityAlgorithm::Sha256,
        );
        let parsed = parse_message(&pkt).expect("parse");
        assert_eq!(
            verify_response_integrity(&parsed, &key_sha256, IntegrityAlgorithm::Sha1),
            Some(IntegrityAlgorithm::Sha256)
        );
    }

    #[test]
    fn sanitize_realm_trailing_nul_affects_key_derivation() {
        let with_nul = b"example.org\0".to_vec();
        let clean = sanitize_stun_bytes(with_nul);
        assert_eq!(clean, b"example.org");
        let k1 = long_term_key("user", b"example.org", "pass");
        let k2 = long_term_key("user", &clean, "pass");
        assert_eq!(k1, k2);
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
                    0x71, 0xcd, 0x6d, 0x78, 0x8d, 0xf3, 0x17, 0x06, 0xaf, 0x9e, 0xd4, 0x17, 0x2f,
                    0x5a, 0xae, 0x96, 0xd1, 0x8f, 0x5d, 0x84,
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
    fn authenticated_errors_keep_403_distinct_from_auth_and_stale_nonce() {
        let key = [0x42u8; 16];
        let tx_id = [0x5Au8; 12];
        let error_response = |code: u16| {
            let mut raw = Vec::new();
            let number = (code % 100) as u8;
            put_attr(
                &mut raw,
                ATTR_ERROR_CODE,
                &[0, 0, (code / 100) as u8, number],
            );
            build_response_with_integrity(0x0113, tx_id, &raw, &key)
        };
        let response_401 = error_response(401);
        assert!(matches!(
            check_success_with_integrity(&response_401, &tx_id, &key, IntegrityAlgorithm::Sha1),
            Err(TurnError::AuthFailed)
        ));
        let response_403 = error_response(403);
        assert!(matches!(
            check_success_with_integrity(&response_403, &tx_id, &key, IntegrityAlgorithm::Sha1),
            Err(TurnError::ServerError(403))
        ));
        let response_438 = error_response(438);
        assert!(matches!(
            check_success_with_integrity(&response_438, &tx_id, &key, IntegrityAlgorithm::Sha1),
            Err(TurnError::ServerError(438))
        ));
    }

    #[test]
    fn unverified_401_and_438_map_to_auth_failed_for_credential_refresh() {
        let key = [0x42u8; 16];
        let stale_key = [0x43u8; 16];
        let tx_id = [0x5Au8; 12];
        let error_response = |code: u16, signing_key: &[u8]| {
            let mut raw = Vec::new();
            let number = (code % 100) as u8;
            put_attr(
                &mut raw,
                ATTR_ERROR_CODE,
                &[0, 0, (code / 100) as u8, number],
            );
            build_response_with_integrity(0x0113, tx_id, &raw, signing_key)
        };
        for code in [401u16, 438] {
            let resp = error_response(code, &stale_key);
            assert!(matches!(
                check_success_with_integrity(&resp, &tx_id, &key, IntegrityAlgorithm::Sha1),
                Err(TurnError::AuthFailed)
            ));
            assert!(matches!(
                check_authenticated_response_integrity_flexible(
                    &resp,
                    &tx_id,
                    &key,
                    IntegrityAlgorithm::Sha1
                ),
                Err(TurnError::AuthFailed)
            ));
        }
        // 403 sem integridade preserva o código de política para o retry.
        let forbidden = error_response(403, &stale_key);
        assert!(matches!(
            check_authenticated_response_integrity_flexible(
                &forbidden,
                &tx_id,
                &key,
                IntegrityAlgorithm::Sha1
            ),
            Err(TurnError::ServerError(403))
        ));
        // Demais erros sem integridade válida continuam sendo protocolo.
        let other = error_response(400, &stale_key);
        assert!(matches!(
            check_authenticated_response_integrity_flexible(
                &other,
                &tx_id,
                &key,
                IntegrityAlgorithm::Sha1
            ),
            Err(TurnError::Protocol(_))
        ));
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

    #[test]
    fn tcp_frame_parser_handles_stun_channeldata_padding_and_splits() {
        // ChannelData canal 0x4001, payload 3 bytes -> padding até 8 bytes total.
        let mut buf = encode_channel_data(0x4001, &[9, 8, 7]);
        buf.push(0); // padding TCP até múltiplo de 4 (RFC 8656 §11)
        let stun = encode_request(
            ALLOCATE_REQUEST,
            [0x11u8; 12],
            &[Attr::RequestedTransportUdp],
            &[0x42u8; 16],
        );
        buf.extend_from_slice(&stun);
        match next_tcp_frame(&buf) {
            TcpFrameParse::Frame(frame, consumed) => {
                assert_eq!(&frame[..4], &[0x40, 0x01, 0x00, 0x03]);
                assert_eq!(&frame[4..], &[9, 8, 7]);
                assert_eq!(consumed, 8);
                match next_tcp_frame(&buf[consumed..]) {
                    TcpFrameParse::Frame(frame2, consumed2) => {
                        assert_eq!(frame2, stun);
                        assert_eq!(consumed2, stun.len());
                    }
                    _ => panic!("segundo frame STUN esperado"),
                }
            }
            _ => panic!("ChannelData esperado"),
        }
        // Split no meio do header e do payload: Incomplete, nunca Invalid.
        assert!(matches!(
            next_tcp_frame(&buf[..3]),
            TcpFrameParse::Incomplete
        ));
        assert!(matches!(
            next_tcp_frame(&buf[..6]),
            TcpFrameParse::Incomplete
        ));
        // Primeiro byte reservado (0xC0+) é inválido.
        assert!(matches!(
            next_tcp_frame(&[0xC0, 0x00, 0x00, 0x00]),
            TcpFrameParse::Invalid
        ));
    }

    fn build_response_with_integrity(
        msg_type: u16,
        tx_id: [u8; 12],
        raw_attrs: &[u8],
        key: &[u8],
    ) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&msg_type.to_be_bytes());
        buf.extend_from_slice(&0u16.to_be_bytes());
        buf.extend_from_slice(&MAGIC_BYTES);
        buf.extend_from_slice(&tx_id);
        buf.extend_from_slice(raw_attrs);
        let mac = integrity_mac(&buf, key, IntegrityAlgorithm::Sha1);
        let total_len = (buf.len() - 20 + 4 + mac.len()) as u16;
        buf[2..4].copy_from_slice(&total_len.to_be_bytes());
        put_attr(&mut buf, ATTR_MESSAGE_INTEGRITY, &mac);
        buf
    }

    #[tokio::test]
    async fn tcp_turn_allocate_permission_bind_and_relay_echo() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listen");
        let server_addr = listener.local_addr().expect("addr");
        let key = md5::digest(b"user:example.org:pass").to_vec();
        let relayed: SocketAddr = "127.0.0.1:50000".parse().expect("relayed");

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let (mut reader, mut writer) = tokio::io::split(stream);
            let mut pending: Vec<u8> = Vec::new();
            let mut chunk = vec![0u8; 4096];
            loop {
                let n = match reader.read(&mut chunk).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => n,
                };
                pending.extend_from_slice(&chunk[..n]);
                loop {
                    let (frame, consumed) = match next_tcp_frame(&pending) {
                        TcpFrameParse::Frame(f, c) => (f, c),
                        TcpFrameParse::Incomplete => break,
                        TcpFrameParse::Invalid => return,
                    };
                    pending.drain(..consumed);
                    if is_channel_data(&frame) {
                        // Ecoa o ChannelData de volta (simula o peer remoto),
                        // com o padding de stream até múltiplo de 4.
                        let mut echo = frame.clone();
                        while echo.len() % 4 != 0 {
                            echo.push(0);
                        }
                        writer.write_all(&echo).await.expect("eco");
                        writer.flush().await.expect("flush eco");
                        continue;
                    }
                    let msg = match parse_message(&frame) {
                        Some(m) => m,
                        None => continue,
                    };
                    let tx_id: [u8; 12] = msg.tx_id.to_vec().try_into().expect("tx");
                    let has_user = find_attr(&msg, ATTR_USERNAME).is_some();
                    let resp = match msg.msg_type {
                        ALLOCATE_REQUEST if !has_user => {
                            let mut raw = Vec::new();
                            put_attr(&mut raw, ATTR_ERROR_CODE, &[0, 0, 4, 1]);
                            put_attr(&mut raw, ATTR_REALM, b"example.org");
                            put_attr(&mut raw, ATTR_NONCE, b"legacy-nonce");
                            // 401 sem integridade (não autenticada ainda).
                            let mut buf = Vec::new();
                            buf.extend_from_slice(&0x0113u16.to_be_bytes());
                            let len = raw.len() as u16;
                            buf.extend_from_slice(&len.to_be_bytes());
                            buf.extend_from_slice(&MAGIC_BYTES);
                            buf.extend_from_slice(&tx_id);
                            buf.extend_from_slice(&raw);
                            buf
                        }
                        ALLOCATE_REQUEST => {
                            let mut raw = Vec::new();
                            put_attr(
                                &mut raw,
                                ATTR_XOR_RELAYED_ADDRESS,
                                &encode_xor_address(relayed, &tx_id),
                            );
                            put_attr(&mut raw, ATTR_LIFETIME, &600u32.to_be_bytes());
                            build_response_with_integrity(0x0103, tx_id, &raw, &key)
                        }
                        CREATE_PERMISSION_REQUEST => {
                            build_response_with_integrity(0x0108, tx_id, &[], &key)
                        }
                        CHANNEL_BIND_REQUEST => {
                            build_response_with_integrity(0x0109, tx_id, &[], &key)
                        }
                        REFRESH_REQUEST => {
                            let mut raw = Vec::new();
                            put_attr(&mut raw, ATTR_LIFETIME, &600u32.to_be_bytes());
                            build_response_with_integrity(0x0104, tx_id, &raw, &key)
                        }
                        _ => continue,
                    };
                    writer.write_all(&resp).await.expect("resp");
                    writer.flush().await.expect("flush resp");
                }
            }
        });

        let stream = TcpStream::connect(server_addr).await.expect("connect");
        let parts = tcp_parts_from_stream(Box::pin(stream));
        let mut io = TurnIo::Tcp(parts.clone());
        let mut buffered: Vec<BufferedDatagram> = Vec::new();
        let mut session = allocate_on_server(
            &mut io,
            server_addr,
            "user",
            "pass",
            &mut buffered,
            Some(parts),
            None,
        )
        .await
        .expect("allocate via TCP");
        assert!(session.is_tcp());
        assert_eq!(session.relayed_addr(), relayed);

        let udp_dummy = UdpSocket::bind("127.0.0.1:0").await.expect("udp");
        let peer: SocketAddr = "127.0.0.1:60000".parse().expect("peer");
        session
            .send_to(&udp_dummy, &peer, b"hello-turn", &mut buffered)
            .await
            .expect("send_to via TCP relay");

        // O eco do servidor chega pela pump; drena até aparecer.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut media = None;
        while Instant::now() < deadline && media.is_none() {
            for frame in session.drain_tcp_messages() {
                if let Some(m) = session.handle_incoming(server_addr, &frame) {
                    media = Some(m);
                }
            }
            if media.is_none() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        let media = media.expect("mídia ecoada via ChannelData TCP");
        assert_eq!(media.peer, peer);
        assert_eq!(media.payload, b"hello-turn");

        drop(session);
        server_task.abort();
    }

    #[test]
    fn ipv6_xor_addresses_and_requested_address_family() {
        let tx = [0xA5u8; 12];
        let v6_peer: SocketAddr = "[2001:db8:85a3::8a2e:370:7334]:54321".parse().unwrap();
        let v6_zero_port: SocketAddr = "[::1]:0".parse().unwrap();

        let enc_peer = encode_xor_address(v6_peer, &tx);
        assert_eq!(enc_peer.len(), 20);
        assert_eq!(enc_peer[0], 0x00);
        assert_eq!(enc_peer[1], 0x02);
        assert_eq!(decode_xor_address(&enc_peer, &tx), Some(v6_peer));

        let enc_zero = encode_xor_address(v6_zero_port, &tx);
        assert_eq!(decode_xor_address(&enc_zero, &tx), Some(v6_zero_port));

        // Valor truncado (< 20 bytes) para família IPv6 deve retornar None.
        assert_eq!(decode_xor_address(&enc_peer[..19], &tx), None);

        // REQUESTED-ADDRESS-FAMILY (RFC 8656 §14.10): 0x0017, len 4, [family, 0, 0, 0].
        let mut raw = Vec::new();
        encode_attr(
            &Attr::RequestedAddressFamily(ADDRESS_FAMILY_IPV6),
            &tx,
            &mut raw,
        );
        assert_eq!(raw, [0x00, 0x17, 0x00, 0x04, 0x02, 0x00, 0x00, 0x00]);

        raw.clear();
        encode_attr(
            &Attr::RequestedAddressFamily(ADDRESS_FAMILY_IPV4),
            &tx,
            &mut raw,
        );
        assert_eq!(raw, [0x00, 0x17, 0x00, 0x04, 0x01, 0x00, 0x00, 0x00]);
    }

    #[tokio::test]
    async fn udp_ipv6_turn_allocate_permission_bind_and_relay_echo() {
        let server_sock = match UdpSocket::bind("[::1]:0").await {
            Ok(s) => s,
            Err(_) => return,
        };
        let server_addr = server_sock.local_addr().expect("server addr");
        let client_v4 = UdpSocket::bind("127.0.0.1:0").await.expect("v4 dummy");
        let client_v6 = UdpSocket::bind("[::1]:0").await.expect("v6 client");

        let key = md5::digest(b"user:example.org:pass").to_vec();
        let relayed: SocketAddr = "[2001:db8::1]:49160".parse().expect("relayed v6");
        let peer: SocketAddr = "[2001:db8::2]:60000".parse().expect("peer v6");

        let server_task = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            loop {
                let (n, from) = match server_sock.recv_from(&mut buf).await {
                    Ok(v) => v,
                    Err(_) => return,
                };
                let pkt = &buf[..n];
                if is_channel_data(pkt) {
                    server_sock.send_to(pkt, from).await.expect("echo");
                    continue;
                }
                let Some(msg) = parse_message(pkt) else {
                    continue;
                };
                let tx_id: [u8; 12] = msg.tx_id.to_vec().try_into().expect("tx");
                let has_user = find_attr(&msg, ATTR_USERNAME).is_some();
                let resp = match msg.msg_type {
                    ALLOCATE_REQUEST if !has_user => {
                        assert_eq!(
                            find_attr(&msg, ATTR_REQUESTED_ADDRESS_FAMILY),
                            Some(&[ADDRESS_FAMILY_IPV6, 0, 0, 0][..])
                        );
                        let mut raw = Vec::new();
                        put_attr(&mut raw, ATTR_ERROR_CODE, &[0, 0, 4, 1]);
                        put_attr(&mut raw, ATTR_REALM, b"example.org");
                        put_attr(&mut raw, ATTR_NONCE, b"v6-nonce");
                        let mut out = Vec::new();
                        out.extend_from_slice(&0x0113u16.to_be_bytes());
                        out.extend_from_slice(&(raw.len() as u16).to_be_bytes());
                        out.extend_from_slice(&MAGIC_BYTES);
                        out.extend_from_slice(&tx_id);
                        out.extend_from_slice(&raw);
                        out
                    }
                    ALLOCATE_REQUEST => {
                        assert_eq!(
                            find_attr(&msg, ATTR_REQUESTED_ADDRESS_FAMILY),
                            Some(&[ADDRESS_FAMILY_IPV6, 0, 0, 0][..])
                        );
                        let mut raw = Vec::new();
                        put_attr(
                            &mut raw,
                            ATTR_XOR_RELAYED_ADDRESS,
                            &encode_xor_address(relayed, &tx_id),
                        );
                        put_attr(&mut raw, ATTR_LIFETIME, &600u32.to_be_bytes());
                        build_response_with_integrity(0x0103, tx_id, &raw, &key)
                    }
                    CREATE_PERMISSION_REQUEST => {
                        let xor_peer =
                            find_attr(&msg, ATTR_XOR_PEER_ADDRESS).expect("xor peer perm");
                        let decoded = decode_xor_address(xor_peer, &tx_id).expect("decode peer");
                        assert_eq!(decoded, SocketAddr::new(peer.ip(), 0));
                        build_response_with_integrity(0x0108, tx_id, &[], &key)
                    }
                    CHANNEL_BIND_REQUEST => {
                        let xor_peer =
                            find_attr(&msg, ATTR_XOR_PEER_ADDRESS).expect("xor peer bind");
                        let decoded = decode_xor_address(xor_peer, &tx_id).expect("decode peer");
                        assert_eq!(decoded, peer);
                        build_response_with_integrity(0x0109, tx_id, &[], &key)
                    }
                    _ => continue,
                };
                server_sock.send_to(&resp, from).await.expect("send resp");
            }
        });

        let config = TurnServerConfig {
            urls: vec![server_addr.to_string()],
            tls_urls: Vec::new(),
            username: "user".into(),
            credential: "pass".into(),
        };
        let mut buffered = Vec::new();
        let mut session =
            TurnSession::establish(&client_v4, Some(&client_v6), &config, &mut buffered)
                .await
                .expect("allocate via UDP IPv6");
        assert!(!session.is_tcp());
        assert_eq!(session.server_addr(), server_addr);
        assert_eq!(session.relayed_addr(), relayed);

        session
            .send_to(&client_v6, &peer, b"hello-v6", &mut buffered)
            .await
            .expect("send_to via UDP IPv6");

        let mut recv_buf = [0u8; 2048];
        let (len, from) =
            tokio::time::timeout(Duration::from_secs(2), client_v6.recv_from(&mut recv_buf))
                .await
                .expect("echo timeout")
                .expect("echo recv");
        let media = session
            .handle_incoming(from, &recv_buf[..len])
            .expect("media from IPv6 ChannelData");
        assert_eq!(media.peer, peer);
        assert_eq!(media.payload, b"hello-v6");

        drop(session);
        server_task.abort();
    }

    #[tokio::test]
    async fn udp_ipv6_turn_falls_back_to_ipv4_on_440() {
        let server_sock = match UdpSocket::bind("[::1]:0").await {
            Ok(s) => s,
            Err(_) => return,
        };
        let server_addr = server_sock.local_addr().expect("server addr");
        let client_v4 = UdpSocket::bind("127.0.0.1:0").await.expect("v4 dummy");
        let client_v6 = UdpSocket::bind("[::1]:0").await.expect("v6 client");

        let key = md5::digest(b"user:example.org:pass").to_vec();
        let relayed_v4: SocketAddr = "198.51.100.10:49160".parse().expect("relayed v4");

        let server_task = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            loop {
                let (n, from) = match server_sock.recv_from(&mut buf).await {
                    Ok(v) => v,
                    Err(_) => return,
                };
                let Some(msg) = parse_message(&buf[..n]) else {
                    continue;
                };
                if msg.msg_type != ALLOCATE_REQUEST {
                    continue;
                }
                let tx_id: [u8; 12] = msg.tx_id.to_vec().try_into().expect("tx");
                let requested_v6 = find_attr(&msg, ATTR_REQUESTED_ADDRESS_FAMILY)
                    == Some(&[ADDRESS_FAMILY_IPV6, 0, 0, 0][..]);
                let resp = if requested_v6 {
                    // 440 Address Family not Supported.
                    let mut raw = Vec::new();
                    put_attr(&mut raw, ATTR_ERROR_CODE, &[0, 0, 4, 40]);
                    let mut out = Vec::new();
                    out.extend_from_slice(&0x0113u16.to_be_bytes());
                    out.extend_from_slice(&(raw.len() as u16).to_be_bytes());
                    out.extend_from_slice(&MAGIC_BYTES);
                    out.extend_from_slice(&tx_id);
                    out.extend_from_slice(&raw);
                    out
                } else if find_attr(&msg, ATTR_USERNAME).is_none() {
                    let mut raw = Vec::new();
                    put_attr(&mut raw, ATTR_ERROR_CODE, &[0, 0, 4, 1]);
                    put_attr(&mut raw, ATTR_REALM, b"example.org");
                    put_attr(&mut raw, ATTR_NONCE, b"fallback-nonce");
                    let mut out = Vec::new();
                    out.extend_from_slice(&0x0113u16.to_be_bytes());
                    out.extend_from_slice(&(raw.len() as u16).to_be_bytes());
                    out.extend_from_slice(&MAGIC_BYTES);
                    out.extend_from_slice(&tx_id);
                    out.extend_from_slice(&raw);
                    out
                } else {
                    let mut raw = Vec::new();
                    put_attr(
                        &mut raw,
                        ATTR_XOR_RELAYED_ADDRESS,
                        &encode_xor_address(relayed_v4, &tx_id),
                    );
                    put_attr(&mut raw, ATTR_LIFETIME, &600u32.to_be_bytes());
                    build_response_with_integrity(0x0103, tx_id, &raw, &key)
                };
                server_sock.send_to(&resp, from).await.expect("send resp");
            }
        });

        let config = TurnServerConfig {
            urls: vec![server_addr.to_string()],
            tls_urls: Vec::new(),
            username: "user".into(),
            credential: "pass".into(),
        };
        let mut buffered = Vec::new();
        let session = TurnSession::establish(&client_v4, Some(&client_v6), &config, &mut buffered)
            .await
            .expect("fallback IPv4 allocation");
        assert_eq!(session.server_addr(), server_addr);
        assert_eq!(session.relayed_addr(), relayed_v4);

        drop(session);
        server_task.abort();
    }
}
