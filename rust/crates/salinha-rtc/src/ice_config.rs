use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use tracing::{debug, warn};

const CACHE_TTL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Clone)]
struct CachedIce {
    json: String,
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

fn default_stun_only_json() -> String {
    r#"[{"urls":"stun:stun.l.google.com:19302"},{"urls":"stun:stun.cloudflare.com:3478"}]"#
        .to_owned()
}

pub fn set_cached_ice_servers_json(json: String) {
    if parse_valid_ice_json(&json).is_none() {
        return;
    }
    if let Ok(mut guard) = runtime_cache().write() {
        *guard = Some(CachedIce {
            json,
            fetched_at: Instant::now(),
        });
    }
}

pub fn cached_ice_servers_json() -> Option<String> {
    let guard = runtime_cache().read().ok()?;
    let entry = guard.as_ref()?;
    if entry.fetched_at.elapsed() > CACHE_TTL {
        return None;
    }
    Some(entry.json.clone())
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
    if cached_ice_servers_json().is_some() {
        return;
    }
    let Some(url) = ice_servers_http_url(signaling_ws_url) else {
        warn!("[ice] URL de sinalização inválida para buscar ICE servers");
        return;
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let response = match client.get(url).send().await {
        Ok(res) => res,
        Err(err) => {
            warn!("[ice] falha ao buscar ICE servers: {err}");
            return;
        }
    };
    if !response.status().is_success() {
        warn!("[ice] ICE servers HTTP {}", response.status());
        return;
    }
    let body = match response.text().await {
        Ok(text) => text,
        Err(err) => {
            warn!("[ice] falha ao ler corpo ICE servers: {err}");
            return;
        }
    };
    if parse_valid_ice_json(&body).is_some() {
        set_cached_ice_servers_json(body);
        debug!("[ice] ICE servers obtidos do servidor de sinalização");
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
