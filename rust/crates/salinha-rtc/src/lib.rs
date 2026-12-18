pub mod encoding;
pub mod ice_config;
pub mod ice_path;
pub mod peer_manager;
pub mod signaling;
pub mod stun;
pub mod turn;

use std::sync::Arc;

pub use salinha_protocol::{ClientMessage, PeerInfo, ServerMessage, PROTOCOL_VERSION};

pub use encoding::{
    apply_relay_bitrate_cap, compute_outbound_video_encoding, DegradationPreference,
    OutboundVideoEncoding, QualityPreset, RELAY_MAX_BITRATE_BPS,
};
pub use ice_config::{
    effective_ice_servers_json, ice_servers_http_url, invalidate_ice_servers_cache,
    prefetch_ice_servers_for_join, prefetch_ice_servers_from_signaling,
    refresh_ice_servers_after_turn_failure, set_cached_ice_servers_json,
    signaling_ice_cache_is_fresh,
};
pub use ice_path::IcePathSummary;
pub use peer_manager::{RoomRtcManager, RtcError, RtcEvent};
pub use signaling::{
    compute_reconnect_delay_ms, SignalingClient, SignalingClientConfig, SignalingClientHandle,
    SignalingEvent,
};
pub use stun::{parse_stun_servers_from_env, parse_turn_servers_from_env};
pub use turn::{BufferedDatagram, TurnError, TurnMedia, TurnSession};

/// H.264 Annex-B encoded video frame ready for zero-copy fan-out across peers.
#[derive(Debug, Clone)]
pub struct EncodedVideoFrame {
    pub timestamp_us: u64,
    pub is_keyframe: bool,
    pub data: Arc<[u8]>,
}

/// Opus encoded audio frame (48 kHz stereo, 20 ms) ready for zero-copy fan-out.
#[derive(Debug, Clone)]
pub struct EncodedAudioFrame {
    pub timestamp_us: u64,
    pub data: Arc<[u8]>,
}

#[derive(Debug, Clone, Default)]
pub struct InboundVideoStats {
    pub kbps: u32,
    pub fps: u32,
    pub width: u32,
    pub height: u32,
    pub loss_pct: f32,
    pub jitter_ms: u32,
}

pub fn protocol_version() -> u32 {
    PROTOCOL_VERSION
}
