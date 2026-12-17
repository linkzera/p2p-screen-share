use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Mutex;
use tracing::warn;

const ROTATION_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const METERED_CREDENTIAL_EXPIRY_SECS: u64 = 172_800;
const CACHE_TTL: Duration = Duration::from_secs(12 * 60 * 60);
fn credential_refresh_mutex() -> &'static tokio::sync::Mutex<()> {
    static MUTEX: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    MUTEX.get_or_init(|| tokio::sync::Mutex::new(()))
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct IceServerEntry {
    pub urls: IceUrls,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(untagged)]
pub enum IceUrls {
    One(String),
    Many(Vec<String>),
}

fn default_stun_servers() -> Vec<IceServerEntry> {
    vec![
        IceServerEntry {
            urls: IceUrls::One("stun:stun.l.google.com:19302".into()),
            username: None,
            credential: None,
        },
        IceServerEntry {
            urls: IceUrls::One("stun:stun.cloudflare.com:3478".into()),
            username: None,
            credential: None,
        },
    ]
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn env_trim(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

fn validate_ice_servers(value: &Value) -> Option<Vec<IceServerEntry>> {
    let arr = value.as_array()?;
    if arr.is_empty() || arr.len() > 10 {
        return None;
    }
    let mut out = Vec::new();
    for item in arr {
        let obj = item.as_object()?;
        let urls_val = obj.get("urls")?;
        let urls = if let Some(s) = urls_val.as_str() {
            IceUrls::One(s.to_owned())
        } else {
            let list = urls_val.as_array()?;
            let mut parsed = Vec::new();
            for u in list {
                parsed.push(u.as_str()?.to_owned());
            }
            if parsed.is_empty() {
                return None;
            }
            IceUrls::Many(parsed)
        };
        let check_url = |u: &str| {
            let lower = u.to_lowercase();
            lower.starts_with("stun:") || lower.starts_with("turn:") || lower.starts_with("turns:")
        };
        match &urls {
            IceUrls::One(u) => {
                if !check_url(u) {
                    return None;
                }
            }
            IceUrls::Many(list) => {
                if list.iter().any(|u| !check_url(u)) {
                    return None;
                }
            }
        }
        let username = obj
            .get("username")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let credential = obj
            .get("credential")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        if username.is_some() ^ credential.is_some() {
            return None;
        }
        out.push(IceServerEntry {
            urls,
            username,
            credential,
        });
    }
    Some(out)
}

fn url_is_turn_or_turns(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("turn:") || lower.starts_with("turns:")
}

fn servers_have_turn(servers: &[IceServerEntry]) -> bool {
    servers.iter().any(|entry| match &entry.urls {
        IceUrls::One(u) => url_is_turn_or_turns(u),
        IceUrls::Many(list) => list.iter().any(|u| url_is_turn_or_turns(u)),
    })
}

fn stale_turn_cache_allowed(fetched_at: Instant) -> bool {
    fetched_at.elapsed() < Duration::from_secs(METERED_CREDENTIAL_EXPIRY_SECS)
}

fn metered_configured() -> bool {
    env_trim("METERED_APP_NAME").is_some()
        && (env_trim("METERED_SECRET_KEY").is_some() || env_trim("METERED_API_KEY").is_some())
}

fn network_error(context: &str) -> String {
    format!("{context}: falha de rede")
}

async fn http_error(context: &str, response: reqwest::Response) -> String {
    format!("{context}: HTTP {}", response.status())
}

#[derive(Deserialize)]
struct MeteredCredentialCreated {
    #[serde(default, rename = "apiKey")]
    api_key: Option<String>,
}

struct RotatingCredential {
    api_key: String,
    expires_at: Instant,
}

struct IceCacheEntry {
    servers: Vec<IceServerEntry>,
    fetched_at: Instant,
    refresh_after: Instant,
}

struct IceServersState {
    cache: Option<IceCacheEntry>,
    rotating: Option<RotatingCredential>,
}

impl Default for IceServersState {
    fn default() -> Self {
        Self {
            cache: None,
            rotating: None,
        }
    }
}

pub struct IceServersProvider {
    http: reqwest::Client,
    state: Mutex<IceServersState>,
}

impl IceServersProvider {
    pub fn new() -> Self {
        Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            state: Mutex::new(IceServersState::default()),
        }
    }

    pub async fn get_ice_servers(&self) -> Result<Vec<IceServerEntry>, ()> {
        let guard = self.state.lock().await;
        if let Some(entry) = &guard.cache {
            if Instant::now() < entry.refresh_after {
                return Ok(entry.servers.clone());
            }
        }
        let stale = guard.cache.as_ref().and_then(|entry| {
            if servers_have_turn(&entry.servers) && stale_turn_cache_allowed(entry.fetched_at) {
                Some(entry.servers.clone())
            } else {
                None
            }
        });
        drop(guard);

        match self.resolve_uncached().await {
            Ok(servers) => {
                let has_turn = servers_have_turn(&servers);
                let mut guard = self.state.lock().await;
                if has_turn || !metered_configured() {
                    let now = Instant::now();
                    guard.cache = Some(IceCacheEntry {
                        servers: servers.clone(),
                        fetched_at: now,
                        refresh_after: now + CACHE_TTL,
                    });
                }
                Ok(servers)
            }
            Err(err) => {
                warn!("[signaling] ICE servers indisponíveis: {err}");
                if let Some(servers) = stale {
                    return Ok(servers);
                }
                if metered_configured() {
                    Err(())
                } else {
                    Ok(default_stun_servers())
                }
            }
        }
    }

    async fn resolve_uncached(&self) -> Result<Vec<IceServerEntry>, String> {
        if let Some(raw) = env_trim("ICE_SERVERS_JSON") {
            let value: Value = serde_json::from_str(&raw)
                .map_err(|e| format!("ICE_SERVERS_JSON inválido: {e}"))?;
            return validate_ice_servers(&value)
                .ok_or_else(|| "ICE_SERVERS_JSON não passou na validação".to_string());
        }

        let app_name = env_trim("METERED_APP_NAME");
        let secret = env_trim("METERED_SECRET_KEY");
        let api_key = env_trim("METERED_API_KEY");

        if let (Some(app), Some(secret_key)) = (app_name.clone(), secret) {
            let key = self.ensure_rotating_api_key(&app, &secret_key).await?;
            return self.fetch_metered_credentials(&app, &key).await;
        }

        if let (Some(app), Some(key)) = (app_name, api_key) {
            return self.fetch_metered_credentials(&app, &key).await;
        }

        Ok(default_stun_servers())
    }

    async fn ensure_rotating_api_key(
        &self,
        app_name: &str,
        secret_key: &str,
    ) -> Result<String, String> {
        let guard = self.state.lock().await;
        let now = Instant::now();
        if let Some(rot) = &guard.rotating {
            if rot.expires_at > now + ROTATION_INTERVAL / 2 {
                return Ok(rot.api_key.clone());
            }
        }
        drop(guard);

        let _refresh_guard = credential_refresh_mutex().lock().await;
        let guard = self.state.lock().await;
        let now = Instant::now();
        if let Some(rot) = &guard.rotating {
            if rot.expires_at > now + ROTATION_INTERVAL / 2 {
                return Ok(rot.api_key.clone());
            }
        }
        drop(guard);

        let url = format!("https://{app_name}.metered.live/api/v1/turn/credential");
        let response = self
            .http
            .post(url)
            .query(&[("secretKey", secret_key)])
            .json(&serde_json::json!({
                "expiryInSeconds": METERED_CREDENTIAL_EXPIRY_SECS,
                "label": "salinha-signaling",
            }))
            .send()
            .await
            .map_err(|_| network_error("Metered credential create"))?;
        if !response.status().is_success() {
            return Err(http_error("Metered credential create", response).await);
        }
        let created: MeteredCredentialCreated = response
            .json()
            .await
            .map_err(|_| "Metered credential create: resposta inválida".to_string())?;

        let api_key = created
            .api_key
            .filter(|k| !k.trim().is_empty())
            .ok_or_else(|| "resposta Metered sem apiKey".to_string())?;

        let mut guard = self.state.lock().await;
        guard.rotating = Some(RotatingCredential {
            api_key: api_key.clone(),
            expires_at: Instant::now() + ROTATION_INTERVAL,
        });
        Ok(api_key)
    }

    async fn fetch_metered_credentials(
        &self,
        app_name: &str,
        api_key: &str,
    ) -> Result<Vec<IceServerEntry>, String> {
        let url = format!(
            "https://{app_name}.metered.live/api/v1/turn/credentials?apiKey={}",
            percent_encode(api_key)
        );
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|_| network_error("Metered credentials"))?;
        if !response.status().is_success() {
            return Err(http_error("Metered credentials", response).await);
        }
        let value: Value = response
            .json()
            .await
            .map_err(|_| "Metered credentials: resposta inválida".to_string())?;
        validate_ice_servers(&value).ok_or_else(|| "lista ICE Metered inválida".to_string())
    }
}

impl Default for IceServersProvider {
    fn default() -> Self {
        Self::new()
    }
}

pub fn shared_ice_servers_provider() -> Arc<IceServersProvider> {
    static PROVIDER: std::sync::OnceLock<Arc<IceServersProvider>> = std::sync::OnceLock::new();
    PROVIDER
        .get_or_init(|| Arc::new(IceServersProvider::new()))
        .clone()
}

#[cfg(test)]
pub fn reset_ice_servers_state_for_tests() {
    // Tests use a fresh provider via IceServersProvider::new() directly.
}
