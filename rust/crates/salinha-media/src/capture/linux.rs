use crate::capture::CaptureHandle;
use crate::types::{MediaError, VideoSource};

pub fn list_sources() -> Result<Vec<VideoSource>, MediaError> {
    Ok(Vec::new())
}

pub fn start_capture() -> Result<CaptureHandle, MediaError> {
    Err(MediaError::UnsupportedPlatform(
        "Captura nativa PipeWire no Linux será habilitada via xdg-desktop-portal".into(),
    ))
}
