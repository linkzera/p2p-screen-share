use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use tracing::{debug, warn};

const CACHE_TTL: Duration = Duration::from_secs(6 * 60 * 60);
/// Metered creds ~48h from issuance; signaling may cache ICE lists up to 12h before a client fetch.
const STALE_TURN_TTL: Duration = Duration::from_secs(126_000); // 48h − 12h − 1h safety margin
const PREFETCH_JOIN_WAIT: Duration = Duration::from_secs(4);

#[derive(Clone)]
struct CachedIce {
    json: String,
    signaling_key: String,
    has_turn: bool,
    fetched_at: Instant,
}

static RUNTIME_CACHE: OnceLock<RwLock<Option<CachedIce>>> = OnceLock::new();

fn runtime_cache() -> &'static RwLock<Option<CachedIce>> {
    RUNTIME_CACHE.get_or_init(|| RwLock::new(None))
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

pub fn effective_ice_servers_json() -> String {
    for var in ["SALINHA_ICE_SERVERS", "VITE_ICE_SERVERS"] {
        if let Ok(raw) = std::env::var(var) {
            if let Some(valid) = parse_valid_ice_json(&raw) {
                return valid;
            }
        }
    }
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

/// Fetches ICE/TURN servers from the signaling HTTP API unless env overrides exist.
pub async fn prefetch_ice_servers_from_signaling(signaling_ws_url: &str) {
    for var in ["SALINHA_ICE_SERVERS", "VITE_ICE_SERVERS"] {
        if let Ok(raw) = std::env::var(var) {
            if parse_valid_ice_json(&raw).is_some() {
                debug!("[ice] usando ICE servers de {var} (override de ambiente)");
                return;
            }
        }
    }
    if option_env!("VITE_ICE_SERVERS").is_some_and(|raw| parse_valid_ice_json(raw).is_some()) {
        debug!("[ice] usando VITE_ICE_SERVERS embutido no build");
        return;
    }
    let Some(signaling_key) = signaling_ws_to_http_base(signaling_ws_url) else {
        warn!("[ice] URL de sinalização inválida para buscar ICE servers");
        return;
    };
    if let Ok(guard) = runtime_cache().read() {
        if let Some(entry) = guard.as_ref() {
            if entry.signaling_key == signaling_key && entry.fetched_at.elapsed() <= CACHE_TTL {
                return;
            }
        }
    }
    let Some(url) = ice_servers_http_url(signaling_ws_url) else {
        return;
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let response = match client.get(url).send().await {
        Ok(res) => res,
        Err(_) => {
            warn!("[ice] falha de rede ao buscar ICE servers");
            return;
        }
    };
    if !response.status().is_success() {
        warn!("[ice] ICE servers HTTP {}", response.status());
        return;
    }
    let body = match response.text().await {
        Ok(text) => text,
        Err(_) => {
            warn!("[ice] falha ao ler corpo ICE servers");
            return;
        }
    };
    if parse_valid_ice_json(&body).is_some() && should_cache_signaling_response(&body) {
        set_cached_ice_servers_json(&signaling_key, body);
        debug!("[ice] ICE servers obtidos do servidor de sinalização");
    } else if parse_valid_ice_json(&body).is_some() {
        debug!("[ice] resposta ICE sem TURN/credenciais; não armazenada em cache");
    } else {
        warn!("[ice] resposta /api/ice-servers inválida");
    }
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
}
