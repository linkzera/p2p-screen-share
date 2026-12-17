use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tracing::warn;
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl};
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;

use crate::types::{MediaError, RawRgbaFrame, SourceKind, VideoSource};

pub enum WindowsCaptureControl {
    Monitor(CaptureControl<FrameForwarder, CaptureError>),
    Window(CaptureControl<FrameForwarder, CaptureError>),
}

impl WindowsCaptureControl {
    pub fn stop(self) {
        match self {
            WindowsCaptureControl::Monitor(ctrl) => {
                let _ = ctrl.stop();
            }
            WindowsCaptureControl::Window(ctrl) => {
                let _ = ctrl.stop();
            }
        }
    }
}

#[derive(Debug)]
pub struct CaptureError(String);

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CaptureError {}

pub struct CaptureFlags {
    frame_tx: SyncSender<RawRgbaFrame>,
    min_frame_interval: Duration,
    closed: Arc<AtomicBool>,
}

pub struct FrameForwarder {
    frame_tx: SyncSender<RawRgbaFrame>,
    min_frame_interval: Duration,
    started_at: Instant,
    last_sent_at: Option<Instant>,
    scratch: Vec<u8>,
    closed: Arc<AtomicBool>,
}

impl GraphicsCaptureApiHandler for FrameForwarder {
    type Flags = CaptureFlags;
    type Error = CaptureError;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            frame_tx: ctx.flags.frame_tx,
            min_frame_interval: ctx.flags.min_frame_interval,
            started_at: Instant::now(),
            last_sent_at: None,
            scratch: Vec::new(),
            closed: ctx.flags.closed,
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _capture_control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let now = Instant::now();
        if let Some(last) = self.last_sent_at {
            if now.saturating_duration_since(last) < self.min_frame_interval {
                return Ok(());
            }
        }

        let buffer = frame
            .buffer()
            .map_err(|e| CaptureError(format!("Falha ao mapear frame WGC: {e}")))?;
        let width = buffer.width();
        let height = buffer.height();
        if width == 0 || height == 0 {
            return Ok(());
        }

        let timestamp_us = now.saturating_duration_since(self.started_at).as_micros() as u64;

        // Com padding, as_nopadding_buffer já copiou o frame empacotado para
        // o scratch: movemos o buffer em vez de copiar outra vez (truncando
        // para o tamanho empacotado, pois o scratch pode ser maior de um
        // frame anterior). Sem padding, ela devolve o buffer cru do frame e
        // o scratch fica vazio — aí a cópia única é necessária.
        let data = if buffer.has_padding() {
            let packed_len = buffer.as_nopadding_buffer(&mut self.scratch).len();
            let mut data = std::mem::take(&mut self.scratch);
            data.truncate(packed_len);
            data
        } else {
            buffer.as_nopadding_buffer(&mut self.scratch).to_vec()
        };

        // Non-blocking send: drop frame if encoder is busy so RAM never accumulates.
        let _ = self.frame_tx.try_send(RawRgbaFrame {
            width,
            height,
            timestamp_us,
            data,
        });
        self.last_sent_at = Some(now);
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        warn!("[wgc] capture target closed");
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
}

pub fn list_sources() -> Result<Vec<VideoSource>, MediaError> {
    let mut sources = Vec::new();

    let monitors = Monitor::enumerate()
        .map_err(|e| MediaError::Capture(format!("Falha ao listar monitores: {e}")))?;
    for (idx, monitor) in monitors.into_iter().enumerate() {
        let one_based = idx + 1;
        let width = monitor.width().unwrap_or(0);
        let height = monitor.height().unwrap_or(0);
        let friendly = monitor
            .name()
            .ok()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| format!("Monitor {one_based}"));
        sources.push(VideoSource {
            id: format!("screen:{one_based}"),
            name: format!("Tela {one_based} — {friendly} ({width}x{height})"),
            kind: SourceKind::Monitor,
            width,
            height,
        });
    }

    if let Ok(windows) = Window::enumerate() {
        for win in windows {
            let Ok(title) = win.title() else {
                continue;
            };
            let trimmed = title.trim();
            if trimmed.is_empty() {
                continue;
            }
            let w = win.width().unwrap_or(0);
            let h = win.height().unwrap_or(0);
            if w <= 0 || h <= 0 {
                continue;
            }
            let hwnd = win.as_raw_hwnd() as usize;
            sources.push(VideoSource {
                id: format!("window:{hwnd}"),
                name: trimmed.to_owned(),
                kind: SourceKind::Window,
                width: w as u32,
                height: h as u32,
            });
        }
    }

    Ok(sources)
}

pub fn start_capture(
    source_id: &str,
    target_fps: u32,
    frame_tx: SyncSender<RawRgbaFrame>,
) -> Result<(WindowsCaptureControl, Arc<AtomicBool>), MediaError> {
    let fps = target_fps.max(1);
    // Use 0.85x frame interval so slight compositor jitter never drops 60Hz frames down to 30fps.
    let min_interval = Duration::from_secs_f64(0.85 / (fps as f64));
    let closed = Arc::new(AtomicBool::new(false));
    let flags = CaptureFlags {
        frame_tx,
        min_frame_interval: min_interval,
        closed: Arc::clone(&closed),
    };

    if let Some(idx_str) = source_id.strip_prefix("screen:") {
        let idx: usize = idx_str
            .parse()
            .map_err(|_| MediaError::SourceNotFound(source_id.to_owned()))?;
        let monitor = Monitor::from_index(idx)
            .map_err(|e| MediaError::SourceNotFound(format!("{source_id}: {e}")))?;
        let border_settings = border_settings_without_capture_outline();

        let settings = Settings::new(
            monitor,
            CursorCaptureSettings::WithCursor,
            border_settings,
            SecondaryWindowSettings::Default,
            MinimumUpdateIntervalSettings::Default,
            DirtyRegionSettings::Default,
            ColorFormat::Rgba8,
            flags,
        );

        let ctrl = FrameForwarder::start_free_threaded(settings).map_err(|e| {
            MediaError::Capture(format!("Falha ao iniciar captura do monitor: {e}"))
        })?;
        return Ok((WindowsCaptureControl::Monitor(ctrl), closed));
    }

    if let Some(hwnd_str) = source_id.strip_prefix("window:") {
        let hwnd_val: usize = hwnd_str
            .parse()
            .map_err(|_| MediaError::SourceNotFound(source_id.to_owned()))?;
        let window = Window::from_raw_hwnd(hwnd_val as *mut c_void);
        if !window.is_valid() {
            return Err(MediaError::SourceNotFound(source_id.to_owned()));
        }
        let border_settings = border_settings_without_capture_outline();

        let settings = Settings::new(
            window,
            CursorCaptureSettings::WithCursor,
            border_settings,
            SecondaryWindowSettings::Default,
            MinimumUpdateIntervalSettings::Default,
            DirtyRegionSettings::Default,
            ColorFormat::Rgba8,
            flags,
        );

        let ctrl = FrameForwarder::start_free_threaded(settings)
            .map_err(|e| MediaError::Capture(format!("Falha ao iniciar captura da janela: {e}")))?;
        return Ok((WindowsCaptureControl::Window(ctrl), closed));
    }

    Err(MediaError::SourceNotFound(source_id.to_owned()))
}

fn border_settings_without_capture_outline() -> DrawBorderSettings {
    if GraphicsCaptureApi::is_border_settings_supported().unwrap_or(false) {
        DrawBorderSettings::WithoutBorder
    } else {
        // Keep capture working on older Windows builds that cannot disable the
        // system capture outline.
        DrawBorderSettings::Default
    }
}
