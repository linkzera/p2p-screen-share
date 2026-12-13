use std::collections::HashMap;
use std::path::PathBuf;

use salinha_media::{AudioCaptureMode, SourceKind, VideoSource};
use salinha_rtc::QualityPreset;
use serde::{Deserialize, Serialize};

use crate::peer_audio::PeerAudioSettingsMap;

pub const MAX_SIGNALING_HISTORY: usize = 5;
pub const MAX_ROOM_HISTORY: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastCapture {
    pub source_id: String,
    pub kind: String,
    pub name: String,
    pub quality: QualityPreset,
    pub audio_mode: AudioCaptureMode,
}

impl LastCapture {
    pub fn new(source: &VideoSource, quality: QualityPreset, audio_mode: AudioCaptureMode) -> Self {
        Self {
            source_id: source.id.clone(),
            kind: source_kind_label(source.kind).to_owned(),
            name: source.name.clone(),
            quality,
            audio_mode,
        }
    }
}

pub fn source_kind_label(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Monitor => "monitor",
        SourceKind::Window => "window",
    }
}

pub fn source_kind_from_label(label: &str) -> Option<SourceKind> {
    match label.trim().to_ascii_lowercase().as_str() {
        "monitor" => Some(SourceKind::Monitor),
        "window" => Some(SourceKind::Window),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserPrefs {
    pub signaling_url: String,
    pub display_name: String,
    pub last_room_code: String,
    pub quality: QualityPreset,
    #[serde(default)]
    pub signaling_history: Vec<String>,
    #[serde(default)]
    pub room_history: Vec<String>,
    #[serde(default)]
    pub audio_mode: Option<AudioCaptureMode>,
    #[serde(default)]
    pub last_capture: Option<LastCapture>,
    #[serde(default)]
    pub disable_hw_accel: bool,
}

impl Default for UserPrefs {
    fn default() -> Self {
        Self {
            signaling_url: default_signaling_url(),
            display_name: String::new(),
            last_room_code: String::new(),
            quality: QualityPreset::P720F30,
            signaling_history: Vec::new(),
            room_history: Vec::new(),
            audio_mode: None,
            last_capture: None,
            disable_hw_accel: false,
        }
    }
}

/// Insere `value` no início do histórico (mais recente primeiro), removendo
/// duplicatas e respeitando o teto de entradas. Valores vazios são ignorados.
pub fn add_to_history(history: &mut Vec<String>, value: &str, max_entries: usize) {
    let value = value.trim();
    if value.is_empty() || max_entries == 0 {
        return;
    }
    history.retain(|existing| existing.trim() != value);
    history.insert(0, value.to_owned());
    history.truncate(max_entries);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSignalingUrl {
    pub is_secure: bool,
    pub host: String,
}

/// Faz parse de uma URL de sinalização `ws://`/`wss://` com host válido.
pub fn parse_signaling_url(url: &str) -> Option<ParsedSignalingUrl> {
    let url = url.trim();
    let (scheme, rest) = url.split_once("://")?;
    let is_secure = match scheme.to_ascii_lowercase().as_str() {
        "wss" => true,
        "ws" => false,
        _ => return None,
    };
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .filter(|authority| !authority.trim().is_empty())?;
    let authority = authority.trim();
    // Descarta userinfo (algo@host), se presente.
    let host_port = authority.rsplit('@').next()?;
    if host_port.is_empty() {
        return None;
    }
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        let end = bracketed.find(']')?;
        let host = &bracketed[..end];
        if host.is_empty()
            || !host
                .chars()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.' | '%'))
        {
            return None;
        }
        host
    } else {
        let host = host_port.split(':').next()?;
        if host.is_empty()
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        {
            return None;
        }
        host
    };
    Some(ParsedSignalingUrl {
        is_secure,
        host: host.to_owned(),
    })
}

/// `true` para hosts loopback (`localhost`, `127.0.0.0/8`, `::1`).
pub fn is_local_ws_host(host: &str) -> bool {
    let host = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    host == "localhost" || host.ends_with(".localhost") || host == "::1" || host.starts_with("127.")
}

/// Resolve a fonte da última transmissão: match exato por id; senão, único
/// match por nome + tipo.
pub fn resolve_retransmit_source<'a>(
    last: &LastCapture,
    sources: &'a [VideoSource],
) -> Option<&'a VideoSource> {
    if let Some(source) = sources.iter().find(|s| s.id == last.source_id) {
        return Some(source);
    }
    let kind = source_kind_from_label(&last.kind)?;
    let mut matches = sources
        .iter()
        .filter(|s| s.name == last.name && s.kind == kind);
    let first = matches.next()?;
    // Ambíguo (nome + tipo repetido): não adivinha.
    matches.next().is_none().then_some(first)
}

pub fn default_signaling_url() -> String {
    if let Ok(val) = std::env::var("SALINHA_SIGNALING_URL") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(val) = std::env::var("VITE_SIGNALING_URL") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Some(compile_time) = option_env!("VITE_SIGNALING_URL") {
        let trimmed = compile_time.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    "ws://127.0.0.1:8787".to_owned()
}

fn prefs_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("salinha-p2p").join("prefs.json"))
}

pub fn load_prefs() -> UserPrefs {
    let Some(path) = prefs_path() else {
        return UserPrefs::default();
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return UserPrefs::default();
    };
    let mut prefs: UserPrefs = serde_json::from_str(&raw).unwrap_or_default();
    if prefs.signaling_url.trim().is_empty() {
        prefs.signaling_url = default_signaling_url();
    }
    prefs.signaling_history.truncate(MAX_SIGNALING_HISTORY);
    prefs.room_history.truncate(MAX_ROOM_HISTORY);
    prefs
}

pub fn save_prefs(prefs: &UserPrefs) {
    let Some(path) = prefs_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(prefs) {
        let _ = std::fs::write(path, json);
    }
}

fn peer_audio_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("salinha-p2p").join("peer_audio.json"))
}

/// Preferências de volume/mute por nome normalizado de participante.
/// Arquivo separado do `prefs.json`: pertence ao loop de sessão (único escritor),
/// então nunca disputa com o `persist_prefs` da UI.
pub fn load_peer_audio_map() -> PeerAudioSettingsMap {
    let Some(path) = peer_audio_path() else {
        return HashMap::new();
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_peer_audio_map(map: &PeerAudioSettingsMap) {
    let Some(path) = peer_audio_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(map) {
        let _ = std::fs::write(path, json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_source(id: &str, name: &str, kind: SourceKind) -> VideoSource {
        VideoSource {
            id: id.to_owned(),
            name: name.to_owned(),
            kind,
            width: 1920,
            height: 1080,
        }
    }

    #[test]
    fn add_to_history_dedups_moves_to_front_and_caps() {
        let mut history = vec!["b".to_owned(), "a".to_owned()];
        add_to_history(&mut history, " c ", 2);
        assert_eq!(history, vec!["c".to_owned(), "b".to_owned()]);
        add_to_history(&mut history, "b", 2);
        assert_eq!(history, vec!["b".to_owned(), "c".to_owned()]);
        add_to_history(&mut history, "   ", 2);
        assert_eq!(history.len(), 2);
        add_to_history(&mut history, "d", 0);
        assert_eq!(history.len(), 2);
    }

    #[test]
    fn parse_signaling_url_accepts_only_ws_and_wss_with_host() {
        let parsed = parse_signaling_url("wss://meet.example.com:443/sala?x=1").expect("wss");
        assert!(parsed.is_secure);
        assert_eq!(parsed.host, "meet.example.com");

        let parsed = parse_signaling_url(" ws://127.0.0.1:8787 ").expect("ws local");
        assert!(!parsed.is_secure);
        assert_eq!(parsed.host, "127.0.0.1");

        let parsed = parse_signaling_url("ws://[::1]:8787").expect("ipv6");
        assert_eq!(parsed.host, "::1");

        assert!(parse_signaling_url("http://example.com").is_none());
        assert!(parse_signaling_url("example.com:8787").is_none());
        assert!(parse_signaling_url("ws://").is_none());
        assert!(parse_signaling_url("ws://:8787").is_none());
        assert!(parse_signaling_url("").is_none());
    }

    #[test]
    fn is_local_ws_host_recognizes_loopback_only() {
        assert!(is_local_ws_host("localhost"));
        assert!(is_local_ws_host("api.localhost"));
        assert!(is_local_ws_host("127.0.0.1"));
        assert!(is_local_ws_host("127.1.2.3"));
        assert!(is_local_ws_host("::1"));
        assert!(is_local_ws_host("[::1]"));
        assert!(!is_local_ws_host("meet.example.com"));
        assert!(!is_local_ws_host("192.168.0.10"));
        assert!(!is_local_ws_host("localhost.evil.com"));
    }

    #[test]
    fn resolve_retransmit_prefers_exact_id_then_unique_name_and_kind() {
        let sources = vec![
            test_source("screen:1", "Monitor A", SourceKind::Monitor),
            test_source("window:2", "Editor", SourceKind::Window),
            test_source("window:3", "Editor", SourceKind::Window),
            test_source("window:4", "Terminal", SourceKind::Window),
        ];
        let last = LastCapture {
            source_id: "window:4".to_owned(),
            kind: "window".to_owned(),
            name: "Outro nome".to_owned(),
            quality: QualityPreset::P720F30,
            audio_mode: AudioCaptureMode::System,
        };
        assert_eq!(
            resolve_retransmit_source(&last, &sources).map(|s| s.id.as_str()),
            Some("window:4")
        );

        // Id sumiu, mas nome+tipo único resolve.
        let last = LastCapture {
            source_id: "window:99".to_owned(),
            kind: "window".to_owned(),
            name: "Terminal".to_owned(),
            ..last.clone()
        };
        assert_eq!(
            resolve_retransmit_source(&last, &sources).map(|s| s.id.as_str()),
            Some("window:4")
        );

        // Nome+tipo ambíguo não resolve.
        let last = LastCapture {
            name: "Editor".to_owned(),
            ..last.clone()
        };
        assert!(resolve_retransmit_source(&last, &sources).is_none());

        // Tipo errado não resolve.
        let last = LastCapture {
            kind: "monitor".to_owned(),
            name: "Terminal".to_owned(),
            ..last
        };
        assert!(resolve_retransmit_source(&last, &sources).is_none());
    }

    #[test]
    fn prefs_without_new_fields_still_deserialize() {
        let raw = r#"{
            "signalingUrl": "wss://meet.example.com",
            "displayName": "Link",
            "lastRoomCode": "ABC123",
            "quality": "720p30"
        }"#;
        let prefs: UserPrefs = serde_json::from_str(raw).expect("legacy prefs");
        assert_eq!(prefs.signaling_url, "wss://meet.example.com");
        assert!(prefs.signaling_history.is_empty());
        assert!(prefs.room_history.is_empty());
        assert_eq!(prefs.audio_mode, None);
        assert_eq!(prefs.last_capture, None);
        assert!(!prefs.disable_hw_accel);
    }

    #[test]
    fn last_capture_new_uses_monitor_window_labels() {
        let source = test_source("window:7", "Jogo", SourceKind::Window);
        let last = LastCapture::new(&source, QualityPreset::P1080F60, AudioCaptureMode::App(42));
        assert_eq!(last.kind, "window");
        assert_eq!(source_kind_from_label(&last.kind), Some(SourceKind::Window));
    }
}
