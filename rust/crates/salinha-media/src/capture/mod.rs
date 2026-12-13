#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "windows")]
mod windows;

use std::sync::mpsc::SyncSender;

use crate::types::{MediaError, RawRgbaFrame, VideoSource};

pub struct CaptureHandle {
    #[cfg(target_os = "windows")]
    inner: Option<windows::WindowsCaptureControl>,
    #[cfg(not(target_os = "windows"))]
    _unused: (),
}

impl CaptureHandle {
    pub fn stop(&mut self) {
        #[cfg(target_os = "windows")]
        if let Some(ctrl) = self.inner.take() {
            ctrl.stop();
        }
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn list_video_sources() -> Result<Vec<VideoSource>, MediaError> {
    #[cfg(target_os = "windows")]
    {
        windows::list_sources()
    }
    #[cfg(target_os = "linux")]
    {
        linux::list_sources()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        Err(MediaError::UnsupportedPlatform(
            "Captura nativa suportada apenas no Windows e Linux".into(),
        ))
    }
}

pub fn start_screen_capture(
    source_id: &str,
    target_fps: u32,
    frame_tx: SyncSender<RawRgbaFrame>,
) -> Result<CaptureHandle, MediaError> {
    #[cfg(target_os = "windows")]
    {
        let ctrl = windows::start_capture(source_id, target_fps, frame_tx)?;
        Ok(CaptureHandle { inner: Some(ctrl) })
    }
    #[cfg(target_os = "linux")]
    {
        let _ = (source_id, target_fps, frame_tx);
        linux::start_capture()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = (source_id, target_fps, frame_tx);
        Err(MediaError::UnsupportedPlatform(
            "Captura nativa suportada apenas no Windows e Linux".into(),
        ))
    }
}
