pub mod app_audio;
pub mod audio_codec;
pub mod audio_io;
pub mod capture;
pub mod excluded_apps;
pub mod linux_audio;
pub mod selective_system;
pub mod types;
pub mod video_codec;

pub use app_audio::{
    list_audio_apps, supports_app_audio_isolation, supports_system_audio, AudioCapture,
    ProcessAudioCapture,
};
pub use audio_codec::{
    OpusAudioDecoder, OpusAudioEncoder, OPUS_CHANNELS, OPUS_FRAME_SAMPLES, OPUS_FRAME_SIZE,
    OPUS_SAMPLE_RATE,
};
pub use audio_io::{AudioPlayer, SystemAudioCapture};
pub use capture::{
    capture_thumbnail, downscale_rgba_nearest, list_video_sources, spawn_thumbnail_workers,
    start_screen_capture, CaptureHandle,
};
pub use selective_system::SelectiveSystemCapture;
pub use types::{
    fit_even_dimensions, rgba_to_i420_scaled, AppAudioSource, AudioCaptureMode, I420Buffer,
    MediaError, RawRgbaFrame, SourceKind, SourceThumbnail, VideoSource,
};
pub use video_codec::{
    is_hw_accel_disabled, set_hw_accel_disabled, EncodedH264Frame, H264Decoder, H264Encoder,
};
