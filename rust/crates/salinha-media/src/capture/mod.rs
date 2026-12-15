#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(target_os = "windows")]
mod windows;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use crate::types::{MediaError, RawRgbaFrame, SourceThumbnail, VideoSource};

pub struct CaptureHandle {
    #[cfg(target_os = "windows")]
    inner: Option<windows::WindowsCaptureControl>,
    #[cfg(target_os = "linux")]
    inner: Option<linux::LinuxCaptureControl>,
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    closed: Option<Arc<AtomicBool>>,
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    _unused: (),
}

impl CaptureHandle {
    pub fn stop(&mut self) {
        #[cfg(target_os = "windows")]
        if let Some(ctrl) = self.inner.take() {
            ctrl.stop();
        }
        #[cfg(target_os = "linux")]
        if let Some(ctrl) = self.inner.take() {
            ctrl.stop();
        }
    }

    /// `true` quando o alvo da captura foi fechado (ex.: janela compartilhada
    /// encerrada) e nenhum frame novo chegará — paridade com o `track ended`
    /// do Electron, que encerra a transmissão local.
    pub fn is_capture_closed(&self) -> bool {
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        {
            self.closed
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::SeqCst))
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            false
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
    frame_tx: std::sync::mpsc::SyncSender<RawRgbaFrame>,
) -> Result<CaptureHandle, MediaError> {
    #[cfg(target_os = "windows")]
    {
        let (ctrl, closed) = windows::start_capture(source_id, target_fps, frame_tx)?;
        Ok(CaptureHandle {
            inner: Some(ctrl),
            closed: Some(closed),
        })
    }
    #[cfg(target_os = "linux")]
    {
        let _ = source_id;
        let (ctrl, closed) = linux::start_capture(target_fps, frame_tx)?;
        Ok(CaptureHandle {
            inner: Some(ctrl),
            closed: Some(closed),
        })
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = (source_id, target_fps, frame_tx);
        Err(MediaError::UnsupportedPlatform(
            "Captura nativa suportada apenas no Windows e Linux".into(),
        ))
    }
}

/// Reduz um frame RGBA para no máximo `max_w`×`max_h` por amostragem direta
/// (nearest por centro de célula): lê só os pixels de saída, sem copiar o
/// frame inteiro — pensado para miniaturas de 192×108.
pub fn downscale_rgba_nearest(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    max_w: u32,
    max_h: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    if src_w == 0 || src_h == 0 || max_w == 0 || max_h == 0 {
        return None;
    }
    let expected = (src_w as usize)
        .checked_mul(src_h as usize)?
        .checked_mul(4)?;
    if src.len() < expected {
        return None;
    }
    let scale = ((max_w as f64) / (src_w as f64))
        .min((max_h as f64) / (src_h as f64))
        .min(1.0);
    let dst_w = (((src_w as f64) * scale).round() as u32).clamp(1, max_w);
    let dst_h = (((src_h as f64) * scale).round() as u32).clamp(1, max_h);
    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    for dy in 0..dst_h {
        let sy = (((dy as f64) + 0.5) * (src_h as f64) / (dst_h as f64)) as u32;
        let sy = sy.min(src_h - 1) as usize;
        let src_row = sy * (src_w as usize) * 4;
        let dst_row = (dy as usize) * (dst_w as usize) * 4;
        for dx in 0..dst_w {
            let sx = (((dx as f64) + 0.5) * (src_w as f64) / (dst_w as f64)) as u32;
            let sx = sx.min(src_w - 1) as usize;
            let s = src_row + sx * 4;
            let d = dst_row + (dx as usize) * 4;
            out[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    Some((dst_w, dst_h, out))
}

/// Captura **um** frame da fonte e devolve a miniatura reduzida. Retorna
/// `None` em timeout/erro (ex.: janela minimizada que nunca entrega frame);
/// o chamador deve mostrar tile de texto nesse caso.
pub fn capture_thumbnail(
    source_id: &str,
    max_w: u32,
    max_h: u32,
    timeout: Duration,
) -> Option<SourceThumbnail> {
    if source_id.starts_with("portal:") {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel::<RawRgbaFrame>(1);
    let mut handle = start_screen_capture(source_id, 30, tx).ok()?;
    let frame = rx.recv_timeout(timeout).ok()?;
    handle.stop();
    let (width, height, rgba) =
        downscale_rgba_nearest(&frame.data, frame.width, frame.height, max_w, max_h)?;
    Some(SourceThumbnail {
        source_id: source_id.to_owned(),
        width,
        height,
        rgba,
    })
}

/// Gera miniaturas em threads workers limitadas, enviando cada resultado
/// assim que fica pronto (progressivo: o picker não espera todas).
/// Retorna o receptor; o envio termina quando as threads encerram.
pub fn spawn_thumbnail_workers(
    source_ids: Vec<String>,
    max_w: u32,
    max_h: u32,
    timeout: Duration,
    workers: usize,
) -> mpsc::Receiver<SourceThumbnail> {
    let (tx, rx) = mpsc::channel::<SourceThumbnail>();
    let total = source_ids.len();
    let source_ids = Arc::new(source_ids);
    let next = Arc::new(AtomicUsize::new(0));
    let worker_count = workers.max(1).min(total.max(1));
    for _ in 0..worker_count {
        let tx = tx.clone();
        let source_ids = Arc::clone(&source_ids);
        let next = Arc::clone(&next);
        let _ = std::thread::Builder::new()
            .name("salinha-thumbs".into())
            .spawn(move || loop {
                let idx = next.fetch_add(1, Ordering::SeqCst);
                if idx >= total {
                    break;
                }
                if let Some(thumb) = capture_thumbnail(&source_ids[idx], max_w, max_h, timeout) {
                    let _ = tx.send(thumb);
                }
            });
    }
    drop(tx);
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscale_preserves_aspect_within_box() {
        // 4x2 -> max 2x2: scale 0.5 => 2x1
        let src: Vec<u8> = (0..32u8).collect();
        let (w, h, out) = downscale_rgba_nearest(&src, 4, 2, 2, 2).expect("thumb");
        assert_eq!((w, h), (2, 1));
        assert_eq!(out.len(), 8);
        // first output pixel samples source x=1,y=1 (center of first cell)
        let src_w = 4usize;
        let s = (src_w + 1) * 4;
        assert_eq!(&out[0..4], &src[s..s + 4]);
    }

    #[test]
    fn downscale_never_upscales_and_rejects_bad_input() {
        let src = vec![7u8; 2 * 2 * 4];
        let (w, h, _) = downscale_rgba_nearest(&src, 2, 2, 192, 108).expect("thumb");
        assert_eq!((w, h), (2, 2));
        assert!(downscale_rgba_nearest(&src, 0, 2, 10, 10).is_none());
        assert!(downscale_rgba_nearest(&src[..4], 2, 2, 10, 10).is_none());
    }
}
