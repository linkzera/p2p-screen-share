pub mod audio_codec;
pub mod audio_io;
pub mod capture;
pub mod excluded_apps;
pub mod types;
pub mod video_codec;

pub use audio_codec::{
    OpusAudioDecoder, OpusAudioEncoder, OPUS_CHANNELS, OPUS_FRAME_SAMPLES, OPUS_FRAME_SIZE,
    OPUS_SAMPLE_RATE,
};
pub use audio_io::{AudioPlayer, SystemAudioCapture};
pub use capture::{list_video_sources, start_screen_capture, CaptureHandle};
pub use types::{
    fit_even_dimensions, rgba_to_i420_scaled, AudioCaptureMode, I420Buffer, MediaError,
    RawRgbaFrame, SourceKind, VideoSource,
};
pub use video_codec::{EncodedH264Frame, H264Decoder, H264Encoder};
