use std::collections::HashMap;
use std::path::PathBuf;

use salinha_rtc::QualityPreset;
use serde::{Deserialize, Serialize};

use crate::peer_audio::PeerAudioSettingsMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserPrefs {
    pub signaling_url: String,
    pub display_name: String,
    pub last_room_code: String,
    pub quality: QualityPreset,
}

impl Default for UserPrefs {
    fn default() -> Self {
        Self {
            signaling_url: default_signaling_url(),
            display_name: String::new(),
            last_room_code: String::new(),
            quality: QualityPreset::P720F30,
        }
    }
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
