use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use tracing::{debug, warn};

const CACHE_TTL: Duration = Duration::from_secs(6 * 60 * 60);
/// Metered creds ~48h from issuance; signaling may cache ICE lists up to 12h before a client fetch.
const STALE_TURN_TTL: Duration = Duration::from_secs(126_000); // 48h − 12h − 1h safety margin
const PREFETCH_JOIN_WAIT: Duration = Duration::from_secs(4);
/// Após uma falha de credenciais no TURN, tenta renovar do servidor no máximo
/// uma vez por janela (sessões outbound/inbound falham quase juntas).
const REFRESH_ON_FAILURE_COOLDOWN: Duration = Duration::from_secs(30);
const REFRESH_ON_FAILURE_WAIT: Duration = Duration::from_secs(4);

#[derive(Clone)]
struct CachedIce {
    json: String,
    signaling_key: String,
    has_turn: bool,
    fetched_at: Instant,
}

static RUNTIME_CACHE: OnceLock<RwLock<Option<CachedIce>>> = OnceLock::new();
/// Última base HTTP(s) de sinalização vista, preservada mesmo após invalidar o
/// cache, para renovar credenciais TURN sem novo join.
static LAST_SIGNALING_KEY: OnceLock<RwLock<Option<String>>> = OnceLock::new();
static LAST_REFRESH_ATTEMPT: OnceLock<RwLock<Option<Instant>>> = OnceLock::new();

fn runtime_cache() -> &'static RwLock<Option<CachedIce>> {
    RUNTIME_CACHE.get_or_init(|| RwLock::new(None))
}

fn last_signaling_key() -> &'static RwLock<Option<String>> {
    LAST_SIGNALING_KEY.get_or_init(|| RwLock::new(None))
}

fn last_refresh_attempt() -> &'static RwLock<Option<Instant>> {
    LAST_REFRESH_ATTEMPT.get_or_init(|| RwLock::new(None))
}

/// Signaling WebSocket URL (`ws://` / `wss://`) to HTTP(S) base for REST endpoints.
pub fn signaling_ws_to_http_base(signaling_ws_url: &str) -> Option<String> {
    let trimmed = signaling_ws_url.trim();
    let rest = trimmed
        .strip_prefix("wss://")
        .or_else(|| trimmed.strip_prefix("ws://"))?;
    let host_and_path = rest.split('?').next()?.trim();
    if host_and_path.is_empty() {
        return None;
    }
    let scheme = if trimmed.starts_with("wss://") {
        "https"
    } else {
        "http"
    };
    Some(format!("{scheme}://{host_and_path}"))
}

pub fn ice_servers_http_url(signaling_ws_url: &str) -> Option<String> {
    signaling_ws_to_http_base(signaling_ws_url).map(|base| {
        let base = base.trim_end_matches('/');
        format!("{base}/api/ice-servers")
    })
}

fn parse_valid_ice_json(raw: &str) -> Option<String> {
    let value: Value = serde_json::from_str(raw.trim()).ok()?;
    let arr = value.as_array()?;
    if arr.is_empty() || arr.len() > 10 {
        return None;
    }
    Some(raw.trim().to_owned())
}

fn json_has_turn(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("turn:") || lower.contains("turns:")
}

pub fn signaling_ice_cache_is_fresh(signaling_ws_url: &str) -> bool {
    let Some(signaling_key) = signaling_ws_to_http_base(signaling_ws_url) else {
        return false;
    };
    let Ok(guard) = runtime_cache().read() else {
        return false;
    };
    let Some(entry) = guard.as_ref() else {
        return false;
    };
    entry.signaling_key == signaling_key && entry.fetched_at.elapsed() <= CACHE_TTL
}

fn json_has_turn_credentials(raw: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(raw.trim()) else {
        return false;
    };
    let Some(arr) = value.as_array() else {
        return false;
    };
    arr.iter().any(|item| {
        item.get("username")
            .and_then(|v| v.as_str())
            .is_some_and(|u| !u.is_empty())
            && item
                .get("credential")
                .and_then(|v| v.as_str())
                .is_some_and(|c| !c.is_empty())
    })
}

fn should_cache_signaling_response(raw: &str) -> bool {
    json_has_turn(raw) || json_has_turn_credentials(raw)
}

fn default_stun_only_json() -> String {
    r#"[{"urls":"stun:stun.l.google.com:19302"},{"urls":"stun:stun.cloudflare.com:3478"}]"#
        .to_owned()
}

pub fn set_cached_ice_servers_json(signaling_key: &str, json: String) {
    if parse_valid_ice_json(&json).is_none() {
        return;
    }
    if let Ok(mut guard) = runtime_cache().write() {
        *guard = Some(CachedIce {
            has_turn: json_has_turn(&json),
            json,
            signaling_key: signaling_key.to_owned(),
            fetched_at: Instant::now(),
        });
    }
}

pub fn cached_ice_servers_json() -> Option<String> {
    let guard = runtime_cache().read().ok()?;
    let entry = guard.as_ref()?;
    let age = entry.fetched_at.elapsed();
    if age <= CACHE_TTL {
        return Some(entry.json.clone());
    }
    if entry.has_turn && age <= STALE_TURN_TTL {
        return Some(entry.json.clone());
    }
    None
}

fn env_ice_servers_override() -> Option<String> {
    for var in ["SALINHA_ICE_SERVERS", "VITE_ICE_SERVERS"] {
        if let Ok(raw) = std::env::var(var) {
            if let Some(valid) = parse_valid_ice_json(&raw) {
                debug!("[ice] usando ICE servers de {var} (override de ambiente)");
                return Some(valid);
            }
        }
    }
    None
}

pub fn effective_ice_servers_json() -> String {
    if let Some(override_json) = env_ice_servers_override() {
        return override_json;
    }
    // Credenciais TURN do servidor (renovadas em runtime) têm precedência
    // sobre um VITE_ICE_SERVERS embutido no build: builds antigos podem
    // carregar credenciais já expiradas e travar toda a alocação TURN.
    if let Some(cached) = cached_ice_servers_json() {
        return cached;
    }
    if let Some(compile_time) = option_env!("VITE_ICE_SERVERS") {
        if let Some(valid) = parse_valid_ice_json(compile_time) {
            return valid;
        }
    }
    default_stun_only_json()
}

/// Waits up to [`PREFETCH_JOIN_WAIT`] for ICE when cache is cold, then continues prefetch in background.
pub async fn prefetch_ice_servers_for_join(signaling_ws_url: &str) {
    if signaling_ice_cache_is_fresh(signaling_ws_url) {
        return;
    }
    let url = signaling_ws_url.to_owned();
    match tokio::time::timeout(
        PREFETCH_JOIN_WAIT,
        prefetch_ice_servers_from_signaling(&url),
    )
    .await
    {
        Ok(()) => {}
        Err(_) => {
            let url = signaling_ws_url.to_owned();
            tokio::spawn(async move {
                prefetch_ice_servers_from_signaling(&url).await;
            });
        }
    }
}

async fn fetch_and_cache_ice_servers(signaling_key: &str, timeout: Duration) -> bool {
    let url = format!("{}/api/ice-servers", signaling_key.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let response = match client.get(url).send().await {
        Ok(res) => res,
        Err(_) => {
            warn!("[ice] falha de rede ao buscar ICE servers");
            return false;
        }
    };
    if !response.status().is_success() {
        warn!("[ice] ICE servers HTTP {}", response.status());
        return false;
    }
    let body = match response.text().await {
        Ok(text) => text,
        Err(_) => {
            warn!("[ice] falha ao ler corpo ICE servers");
            return false;
        }
    };
    if parse_valid_ice_json(&body).is_some() && should_cache_signaling_response(&body) {
        set_cached_ice_servers_json(signaling_key, body);
        debug!("[ice] ICE servers obtidos do servidor de sinalização");
        true
    } else if parse_valid_ice_json(&body).is_some() {
        debug!("[ice] resposta ICE sem TURN/credenciais; não armazenada em cache");
        false
    } else {
        warn!("[ice] resposta /api/ice-servers inválida");
        false
    }
}

/// Fetches ICE/TURN servers from the signaling HTTP API unless env overrides exist.
pub async fn prefetch_ice_servers_from_signaling(signaling_ws_url: &str) {
    if env_ice_servers_override().is_some() {
        return;
    }
    let Some(signaling_key) = signaling_ws_to_http_base(signaling_ws_url) else {
        warn!("[ice] URL de sinalização inválida para buscar ICE servers");
        return;
    };
    if let Ok(mut guard) = last_signaling_key().write() {
        *guard = Some(signaling_key.clone());
    }
    if let Ok(guard) = runtime_cache().read() {
        if let Some(entry) = guard.as_ref() {
            if entry.signaling_key == signaling_key && entry.fetched_at.elapsed() <= CACHE_TTL {
                return;
            }
        }
    }
    let _ = fetch_and_cache_ice_servers(&signaling_key, Duration::from_secs(12)).await;
}

/// Invalida o cache em memória (ex.: TURN rejeitou as credenciais atuais).
pub fn invalidate_ice_servers_cache() {
    if let Ok(mut guard) = runtime_cache().write() {
        *guard = None;
    }
}

/// Renova as credenciais ICE do servidor depois de uma falha de alocação TURN
/// (ex.: credenciais rotacionadas/expiradas no servidor). Throttle para não
/// transformar falha de rede em enxurrada de requisições; `true` quando o
/// cache foi atualizado e vale tentar o TURN de novo.
pub async fn refresh_ice_servers_after_turn_failure() -> bool {
    if env_ice_servers_override().is_some() {
        return false;
    }
    let Some(signaling_key) = last_signaling_key()
        .read()
        .ok()
        .and_then(|guard| guard.clone())
    else {
        return false;
    };
    {
        let Ok(mut guard) = last_refresh_attempt().write() else {
            return false;
        };
        if guard.is_some_and(|last| last.elapsed() < REFRESH_ON_FAILURE_COOLDOWN) {
            return false;
        }
        *guard = Some(Instant::now());
    }
    // Descarta credenciais antigas antes de buscar: se o refetch falhar, o
    // próximo join não reutiliza um TURN sabidamente rejeitado.
    invalidate_ice_servers_cache();
    let refreshed = fetch_and_cache_ice_servers(&signaling_key, REFRESH_ON_FAILURE_WAIT).await;
    if refreshed {
        debug!("[ice] credenciais ICE renovadas após falha no TURN");
    }
    refreshed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_signaling_ws_to_ice_url() {
        assert_eq!(
            ice_servers_http_url("wss://signaling.example.com/ws").as_deref(),
            Some("https://signaling.example.com/ws/api/ice-servers")
        );
        assert_eq!(
            ice_servers_http_url("ws://127.0.0.1:8787").as_deref(),
            Some("http://127.0.0.1:8787/api/ice-servers")
        );
    }

    #[tokio::test]
    async fn refreshes_cached_turn_credentials_after_failure() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let base = format!("http://{addr}");
        let server = tokio::spawn(async move {
            for body in [
                r#"[{"urls":"turn:antigo.example.com:80","username":"u1","credential":"c1"}]"#,
                r#"[{"urls":"turn:novo.example.com:80","username":"u2","credential":"c2"}]"#,
            ] {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(resp.as_bytes()).await.expect("write");
            }
        });

        *last_signaling_key().write().expect("key lock") = Some(base.clone());
        *last_refresh_attempt().write().expect("attempt lock") = None;
        invalidate_ice_servers_cache();

        assert!(fetch_and_cache_ice_servers(&base, Duration::from_secs(2)).await);
        assert!(cached_ice_servers_json()
            .expect("cache")
            .contains("antigo.example.com"));

        assert!(refresh_ice_servers_after_turn_failure().await);
        assert!(cached_ice_servers_json()
            .expect("cache novo")
            .contains("novo.example.com"));

        // Throttle: uma segunda falha imediata não busca de novo.
        assert!(!refresh_ice_servers_after_turn_failure().await);

        server.await.expect("server task");
        invalidate_ice_servers_cache();
        *last_signaling_key().write().expect("key lock") = None;
        *last_refresh_attempt().write().expect("attempt lock") = None;
    }
}
