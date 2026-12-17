use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum QualityPreset {
    #[serde(rename = "720p15")]
    P720F15,
    #[serde(rename = "720p30")]
    #[default]
    P720F30,
    #[serde(rename = "1080p30")]
    P1080F30,
    #[serde(rename = "1080p60")]
    P1080F60,
}

impl QualityPreset {
    pub const ALL: [QualityPreset; 4] = [
        QualityPreset::P720F15,
        QualityPreset::P720F30,
        QualityPreset::P1080F30,
        QualityPreset::P1080F60,
    ];

    pub const fn dimensions(self) -> (u32, u32) {
        match self {
            QualityPreset::P720F15 | QualityPreset::P720F30 => (1280, 720),
            QualityPreset::P1080F30 | QualityPreset::P1080F60 => (1920, 1080),
        }
    }

    pub const fn fps(self) -> u32 {
        match self {
            QualityPreset::P720F15 => 15,
            QualityPreset::P720F30 | QualityPreset::P1080F30 => 30,
            QualityPreset::P1080F60 => 60,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            QualityPreset::P720F15 => "720p 15fps",
            QualityPreset::P720F30 => "720p 30fps",
            QualityPreset::P1080F30 => "1080p 30fps",
            QualityPreset::P1080F60 => "1080p 60fps",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DegradationPreference {
    Balanced,
    MaintainFramerate,
}

/// Upper bound for outbound video when the nominated ICE pair uses TURN relay.
pub const RELAY_MAX_BITRATE_BPS: u32 = 1_200_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutboundVideoEncoding {
    pub max_bitrate: u32,
    pub max_framerate: u32,
    pub scale_resolution_down_by: f32,
    pub degradation_preference: DegradationPreference,
}

/// Computes outbound WebRTC video encoding parameters scaled by active peer count
/// to avoid CPU/upload saturation in multi-peer mesh rooms.
pub fn compute_outbound_video_encoding(
    quality: QualityPreset,
    peer_count: usize,
) -> OutboundVideoEncoding {
    let (base_bitrate, base_fps, pref) = match quality {
        QualityPreset::P720F15 => (800_000_u32, 15, DegradationPreference::Balanced),
        QualityPreset::P720F30 => (1_500_000_u32, 30, DegradationPreference::Balanced),
        QualityPreset::P1080F30 => (2_500_000_u32, 30, DegradationPreference::Balanced),
        QualityPreset::P1080F60 => (4_000_000_u32, 60, DegradationPreference::MaintainFramerate),
    };

    let effective_peers = peer_count.max(1);

    match effective_peers {
        1 => OutboundVideoEncoding {
            max_bitrate: base_bitrate,
            max_framerate: base_fps,
            scale_resolution_down_by: 1.0,
            degradation_preference: pref,
        },
        2 => OutboundVideoEncoding {
            max_bitrate: ((base_bitrate as f64) * 0.8).round() as u32,
            max_framerate: base_fps,
            scale_resolution_down_by: 1.0,
            degradation_preference: pref,
        },
        3 => OutboundVideoEncoding {
            max_bitrate: ((base_bitrate as f64) * 0.65).round() as u32,
            max_framerate: base_fps,
            scale_resolution_down_by: 1.0,
            degradation_preference: pref,
        },
        _ => {
            let scaled = ((base_bitrate as f64) / (effective_peers as f64).sqrt()).round() as u32;
            let scale_down = matches!(quality, QualityPreset::P1080F30 | QualityPreset::P1080F60)
                .then_some(1.5)
                .unwrap_or(1.0);
            OutboundVideoEncoding {
                max_bitrate: scaled.max(450_000),
                max_framerate: base_fps,
                scale_resolution_down_by: scale_down,
                degradation_preference: pref,
            }
        }
    }
}

/// Applies the relay-safe bitrate ceiling when any outbound path is relayed.
pub fn apply_relay_bitrate_cap(
    mut encoding: OutboundVideoEncoding,
    relay_active: bool,
) -> OutboundVideoEncoding {
    if relay_active {
        encoding.max_bitrate = encoding.max_bitrate.min(RELAY_MAX_BITRATE_BPS);
    }
    encoding
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_bitrate_with_peer_count() {
        let single = compute_outbound_video_encoding(QualityPreset::P1080F60, 1);
        assert_eq!(single.max_bitrate, 4_000_000);
        assert_eq!(single.max_framerate, 60);
        assert_eq!(single.scale_resolution_down_by, 1.0);
        assert_eq!(
            single.degradation_preference,
            DegradationPreference::MaintainFramerate
        );

        let two = compute_outbound_video_encoding(QualityPreset::P1080F60, 2);
        assert_eq!(two.max_bitrate, 3_200_000);

        let three = compute_outbound_video_encoding(QualityPreset::P1080F60, 3);
        assert_eq!(three.max_bitrate, 2_600_000);

        let four = compute_outbound_video_encoding(QualityPreset::P1080F60, 4);
        assert_eq!(four.max_bitrate, 2_000_000);
        assert_eq!(four.scale_resolution_down_by, 1.5);
    }

    #[test]
    fn relay_cap_limits_high_preset() {
        let enc = compute_outbound_video_encoding(QualityPreset::P1080F60, 1);
        let capped = apply_relay_bitrate_cap(enc, true);
        assert_eq!(capped.max_bitrate, RELAY_MAX_BITRATE_BPS);
        let uncapped = apply_relay_bitrate_cap(enc, false);
        assert_eq!(uncapped.max_bitrate, 4_000_000);
    }
}
