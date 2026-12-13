use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Volume aplicado ao desmutar um peer cujo volume atual é zero.
/// Paridade com o Electron (`DEFAULT_PEER_AUDIO_SETTING`).
pub const DEFAULT_PEER_VOLUME: f32 = 0.5;

/// Peers novos sempre começam mutados (paridade com o Electron v0.3.1+).
pub const DEFAULT_PEER_MUTED: bool = true;

/// Teto de entradas persistidas por nome de participante.
pub const MAX_SAVED_PEER_AUDIO_SETTINGS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PeerAudioSetting {
    pub volume: f32,
    pub muted: bool,
}

impl Default for PeerAudioSetting {
    fn default() -> Self {
        Self {
            volume: DEFAULT_PEER_VOLUME,
            muted: DEFAULT_PEER_MUTED,
        }
    }
}

pub type PeerAudioSettingsMap = HashMap<String, PeerAudioSetting>;

pub fn clamp_volume(value: f32) -> f32 {
    if !value.is_finite() {
        return DEFAULT_PEER_VOLUME;
    }
    value.clamp(0.0, 1.0)
}

/// Normaliza nome de exibição para chave estável (case-insensitive, trim).
pub fn normalize_peer_audio_key(display_name: &str) -> String {
    display_name.trim().to_lowercase()
}

/// Resolve o setting efetivo de um peer:
/// 1) override da sessão atual (por peer_id)
/// 2) preferência salva por nome normalizado (sobrevive a reconnects)
/// 3) default mutado a 50%.
pub fn resolve_peer_audio_setting(
    session_map: &PeerAudioSettingsMap,
    saved_by_name: &PeerAudioSettingsMap,
    peer_id: &str,
    display_name: &str,
) -> PeerAudioSetting {
    if let Some(setting) = session_map.get(peer_id) {
        return *setting;
    }
    let key = normalize_peer_audio_key(display_name);
    if !key.is_empty() {
        if let Some(setting) = saved_by_name.get(&key) {
            return *setting;
        }
    }
    PeerAudioSetting::default()
}

/// Aplica mudança de volume vinda do slider: volume > 0 desmuta;
/// volume 0 preserva o estado atual de mute.
pub fn set_peer_volume(current: PeerAudioSetting, volume: f32) -> PeerAudioSetting {
    let clamped = clamp_volume(volume);
    PeerAudioSetting {
        volume: clamped,
        muted: if clamped > 0.0 { false } else { current.muted },
    }
}

/// Alterna mute; ao desmutar com volume 0, restaura o volume base de 50%.
pub fn toggle_peer_mute(current: PeerAudioSetting) -> PeerAudioSetting {
    let next_muted = !current.muted;
    PeerAudioSetting {
        volume: if !next_muted && current.volume <= 0.0 {
            DEFAULT_PEER_VOLUME
        } else {
            current.volume
        },
        muted: next_muted,
    }
}

/// Insere/atualiza a preferência salva por nome normalizado, com teto de entradas.
/// A evicção ao atingir o teto é arbitrária (o mapa não guarda ordem de
/// inserção e o JSON não a preserva entre execuções); o teto existe só como
/// trava de segurança contra crescimento, não como cache LRU.
pub fn upsert_saved_peer_audio_setting(
    saved_by_name: &mut PeerAudioSettingsMap,
    display_name: &str,
    setting: PeerAudioSetting,
) {
    let key = normalize_peer_audio_key(display_name);
    if key.is_empty() {
        return;
    }
    saved_by_name.remove(&key);
    // Sem ordem de inserção no mapa: remove uma entrada arbitrária.
    // (Ver doc de `upsert_saved_peer_audio_setting`.)
    while saved_by_name.len() >= MAX_SAVED_PEER_AUDIO_SETTINGS {
        if let Some(oldest) = saved_by_name.keys().next().cloned() {
            saved_by_name.remove(&oldest);
        } else {
            break;
        }
    }
    saved_by_name.insert(
        key,
        PeerAudioSetting {
            volume: clamp_volume(setting.volume),
            muted: setting.muted,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_peers_start_muted_at_half_volume() {
        assert_eq!(
            PeerAudioSetting::default(),
            PeerAudioSetting {
                volume: 0.5,
                muted: true
            }
        );
        assert_eq!(
            resolve_peer_audio_setting(&HashMap::new(), &HashMap::new(), "p1", "Alice"),
            PeerAudioSetting {
                volume: 0.5,
                muted: true
            }
        );
    }

    #[test]
    fn resolves_session_override_then_saved_name_then_default() {
        let session: PeerAudioSettingsMap = [(
            "p1".to_owned(),
            PeerAudioSetting {
                volume: 0.9,
                muted: true,
            },
        )]
        .into_iter()
        .collect();
        let saved: PeerAudioSettingsMap = [(
            "alice".to_owned(),
            PeerAudioSetting {
                volume: 0.25,
                muted: false,
            },
        )]
        .into_iter()
        .collect();

        assert_eq!(
            resolve_peer_audio_setting(&session, &saved, "p1", "Alice"),
            PeerAudioSetting {
                volume: 0.9,
                muted: true
            }
        );
        assert_eq!(
            resolve_peer_audio_setting(&session, &saved, "p2", "  ALICE  "),
            PeerAudioSetting {
                volume: 0.25,
                muted: false
            }
        );
        assert_eq!(
            resolve_peer_audio_setting(&session, &saved, "p3", "Bob"),
            PeerAudioSetting::default()
        );
    }

    #[test]
    fn volume_change_unmutes_above_zero_and_keeps_mute_at_zero() {
        let muted = PeerAudioSetting::default();
        assert_eq!(
            set_peer_volume(muted, 0.35),
            PeerAudioSetting {
                volume: 0.35,
                muted: false
            }
        );
        assert_eq!(
            set_peer_volume(muted, 0.0),
            PeerAudioSetting {
                volume: 0.0,
                muted: true
            }
        );
        assert_eq!(
            set_peer_volume(muted, f32::NAN),
            PeerAudioSetting {
                volume: DEFAULT_PEER_VOLUME,
                // NaN cai no volume base (0.5 > 0), que desmuta.
                muted: false
            }
        );
    }

    #[test]
    fn toggle_mute_restores_base_volume_from_zero() {
        let muted = PeerAudioSetting::default();
        assert_eq!(
            toggle_peer_mute(muted),
            PeerAudioSetting {
                volume: 0.5,
                muted: false
            }
        );
        let zero_unmuted = PeerAudioSetting {
            volume: 0.0,
            muted: false,
        };
        assert_eq!(
            toggle_peer_mute(zero_unmuted),
            PeerAudioSetting {
                volume: 0.0,
                muted: true
            }
        );
        let back = toggle_peer_mute(PeerAudioSetting {
            volume: 0.0,
            muted: true,
        });
        assert_eq!(
            back,
            PeerAudioSetting {
                volume: DEFAULT_PEER_VOLUME,
                muted: false
            }
        );
    }

    #[test]
    fn upsert_normalizes_caps_and_ignores_blank_names() {
        let mut saved = PeerAudioSettingsMap::new();
        upsert_saved_peer_audio_setting(
            &mut saved,
            "  Alice  ",
            PeerAudioSetting {
                volume: 0.7,
                muted: false,
            },
        );
        upsert_saved_peer_audio_setting(
            &mut saved,
            "   ",
            PeerAudioSetting {
                volume: 0.9,
                muted: false,
            },
        );
        assert_eq!(saved.len(), 1);
        assert_eq!(
            saved["alice"],
            PeerAudioSetting {
                volume: 0.7,
                muted: false
            }
        );
    }
}
