#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "linux")]
use std::sync::mpsc::SyncSender;
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::thread;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

use crate::types::MediaError;
#[cfg(target_os = "linux")]
use crate::types::SourceKind;
#[cfg(target_os = "linux")]
use crate::types::{RawRgbaFrame, VideoSource};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxPixelFormat {
    Rgba,
    Rgbx,
    Bgra,
    Bgrx,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortalErrorKind {
    Cancelled,
    PortalUnavailable(String),
    PermissionDenied(String),
    NoStream,
    StreamTerminated(String),
    PipeWire(String),
}

pub fn map_portal_error(err: PortalErrorKind) -> MediaError {
    match err {
        PortalErrorKind::Cancelled => {
            MediaError::Capture("Captura cancelada pelo usuário no portal".into())
        }
        PortalErrorKind::PortalUnavailable(detail) => MediaError::UnsupportedPlatform(format!(
            "xdg-desktop-portal ScreenCast indisponível: {detail}"
        )),
        PortalErrorKind::PermissionDenied(detail) => {
            MediaError::Capture(format!("Permissão negada no portal ScreenCast: {detail}"))
        }
        PortalErrorKind::NoStream => {
            MediaError::Capture("Portal ScreenCast não retornou nenhum stream PipeWire".into())
        }
        PortalErrorKind::StreamTerminated(detail) => {
            MediaError::Capture(format!("Stream PipeWire encerrado: {detail}"))
        }
        PortalErrorKind::PipeWire(detail) => {
            MediaError::Capture(format!("Erro no stream PipeWire: {detail}"))
        }
    }
}

/// Converts a raw PipeWire video frame buffer (with arbitrary row `stride` in bytes)
/// into tightly packed `RGBA8` (`width * height * 4` bytes) in `dst`.
pub fn convert_frame_to_rgba(
    src: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    format: LinuxPixelFormat,
    dst: &mut Vec<u8>,
) -> Result<(), MediaError> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 {
        return Err(MediaError::Capture(format!(
            "Dimensões inválidas no frame PipeWire: {width}x{height}"
        )));
    }

    let row_bytes = w
        .checked_mul(4)
        .ok_or_else(|| MediaError::Capture("Overflow ao calcular largura em bytes".into()))?;
    if stride < row_bytes {
        return Err(MediaError::Capture(format!(
            "Stride inválido ({stride}) menor que {row_bytes} bytes para largura {width}"
        )));
    }

    let required_bytes = (h - 1)
        .checked_mul(stride)
        .and_then(|prefix| prefix.checked_add(row_bytes))
        .ok_or_else(|| MediaError::Capture("Overflow ao calcular tamanho do buffer".into()))?;
    if src.len() < required_bytes {
        return Err(MediaError::Capture(format!(
            "Buffer PipeWire truncado: esperado pelo menos {required_bytes} bytes, obtido {}",
            src.len()
        )));
    }

    let out_len = row_bytes
        .checked_mul(h)
        .ok_or_else(|| MediaError::Capture("Overflow ao calcular buffer RGBA de saída".into()))?;
    dst.resize(out_len, 0);

    if format == LinuxPixelFormat::Rgba && stride == row_bytes {
        dst.copy_from_slice(&src[..out_len]);
        return Ok(());
    }

    for y in 0..h {
        let src_row = &src[y * stride..y * stride + row_bytes];
        let dst_row = &mut dst[y * row_bytes..(y + 1) * row_bytes];
        match format {
            LinuxPixelFormat::Rgba => dst_row.copy_from_slice(src_row),
            LinuxPixelFormat::Rgbx => {
                for (s, d) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    d[0] = s[0];
                    d[1] = s[1];
                    d[2] = s[2];
                    d[3] = 255;
                }
            }
            LinuxPixelFormat::Bgra => {
                for (s, d) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = s[3];
                }
            }
            LinuxPixelFormat::Bgrx => {
                for (s, d) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
            }
        }
    }

    Ok(())
}

#[cfg(target_os = "linux")]
pub const PORTAL_SOURCE_ID: &str = "portal:screencast";

#[cfg(target_os = "linux")]
pub struct LinuxCaptureControl {
    stop_tx: Option<tokio::sync::oneshot::Sender<()>>,
    join: Option<thread::JoinHandle<()>>,
}

#[cfg(target_os = "linux")]
impl LinuxCaptureControl {
    pub fn stop(mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(target_os = "linux")]
pub fn list_sources() -> Result<Vec<VideoSource>, MediaError> {
    Ok(vec![VideoSource {
        id: PORTAL_SOURCE_ID.to_owned(),
        name: "Tela ou Janela (Portal do Sistema)".to_owned(),
        kind: SourceKind::Monitor,
        width: 0,
        height: 0,
    }])
}

#[cfg(target_os = "linux")]
pub fn start_capture(
    target_fps: u32,
    frame_tx: SyncSender<RawRgbaFrame>,
) -> Result<(LinuxCaptureControl, Arc<AtomicBool>), MediaError> {
    use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
    use ashpd::desktop::PersistMode;
    use gstreamer as gst;
    use gstreamer::prelude::*;

    gst::init().map_err(|e| {
        map_portal_error(PortalErrorKind::PipeWire(format!(
            "falha ao inicializar GStreamer: {e}"
        )))
    })?;

    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), MediaError>>(1);
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let closed = Arc::new(AtomicBool::new(false));
    let closed_worker = Arc::clone(&closed);
    let fps = target_fps.max(1);

    let join =
        thread::Builder::new()
            .name("salinha-linux-capture".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    let _ =
                        ready_tx.send(Err(map_portal_error(PortalErrorKind::PortalUnavailable(
                            "falha ao iniciar runtime Tokio para captura".into(),
                        ))));
                    return;
                };

                rt.block_on(async move {
                let setup = async {
                    let proxy = Screencast::new().await.map_err(|e| {
                        map_portal_error(PortalErrorKind::PortalUnavailable(e.to_string()))
                    })?;
                    let session = proxy.create_session().await.map_err(|e| {
                        map_portal_error(PortalErrorKind::PortalUnavailable(e.to_string()))
                    })?;
                    proxy
                        .select_sources(
                            &session,
                            CursorMode::Embedded,
                            SourceType::Monitor | SourceType::Window,
                            false,
                            None,
                            PersistMode::DoNot,
                        )
                        .await
                        .map_err(|e| {
                            map_portal_error(PortalErrorKind::PermissionDenied(e.to_string()))
                        })?;

                    let response = proxy
                        .start(&session, None)
                        .await
                        .map_err(|_e| map_portal_error(PortalErrorKind::Cancelled))?
                        .response()
                        .map_err(|_| map_portal_error(PortalErrorKind::Cancelled))?;

                    let node_id = response
                        .streams()
                        .first()
                        .map(|s| s.pipe_wire_node_id())
                        .ok_or_else(|| map_portal_error(PortalErrorKind::NoStream))?;

                    let pw_fd = proxy.open_pipe_wire_remote(&session).await.map_err(|e| {
                        map_portal_error(PortalErrorKind::PipeWire(e.to_string()))
                    })?;

                    let pipeline = gst::Pipeline::new();
                    let src = gst::ElementFactory::make("pipewiresrc")
                        .property("fd", pw_fd.as_raw_fd())
                        .property("path", node_id.to_string())
                        .property("do-timestamp", true)
                        .property("keepalive-time", 1000_i32)
                        .build()
                        .map_err(|e| {
                            map_portal_error(PortalErrorKind::PipeWire(format!(
                                "pipewiresrc indisponível: {e}"
                            )))
                        })?;
                    let convert = gst::ElementFactory::make("videoconvert").build().map_err(|e| {
                        map_portal_error(PortalErrorKind::PipeWire(format!("videoconvert: {e}")))
                    })?;
                    if convert.has_property("n-threads") {
                        convert.set_property("n-threads", 0_u32);
                    }
                    let rate = gst::ElementFactory::make("videorate")
                        .property("drop-only", true)
                        .property("max-rate", fps as i32)
                        .build()
                        .map_err(|e| {
                            map_portal_error(PortalErrorKind::PipeWire(format!("videorate: {e}")))
                        })?;
                    let rgba_caps = gst::Caps::builder("video/x-raw")
                        .field("format", "RGBA")
                        .build();
                    let capsfilter = gst::ElementFactory::make("capsfilter")
                        .property("caps", &rgba_caps)
                        .build()
                        .map_err(|e| {
                            map_portal_error(PortalErrorKind::PipeWire(format!("capsfilter: {e}")))
                        })?;
                    let queue = gst::ElementFactory::make("queue")
                        .property_from_str("leaky", "downstream")
                        .property("max-size-buffers", 2_u32)
                        .property("max-size-time", 0_u64)
                        .property("max-size-bytes", 0_u32)
                        .build()
                        .map_err(|e| {
                            map_portal_error(PortalErrorKind::PipeWire(format!("queue: {e}")))
                        })?;
                    let appsink = gst::ElementFactory::make("appsink")
                        .property("emit-signals", true)
                        .property("max-buffers", 1_u32)
                        .property("drop", true)
                        .property("sync", false)
                        .build()
                        .map_err(|e| {
                            map_portal_error(PortalErrorKind::PipeWire(format!("appsink: {e}")))
                        })?;

                    pipeline
                        .add_many([&src, &rate, &convert, &capsfilter, &queue, &appsink])
                        .map_err(|e| {
                            map_portal_error(PortalErrorKind::PipeWire(format!("add_many: {e}")))
                        })?;
                    gst::Element::link_many([&src, &rate, &convert, &capsfilter, &queue, &appsink])
                        .map_err(|e| {
                            map_portal_error(PortalErrorKind::PipeWire(format!("link_many: {e}")))
                        })?;

                    let started_at = Instant::now();
                    let scratch = std::sync::Mutex::new(Vec::<u8>::new());
                    appsink.connect("new-sample", false, move |args| {
                        let sink = args[0].get::<gst::Element>().ok()?;
                        let sample =
                            sink.emit_by_name::<Option<gst::Sample>>("pull-sample", &[])?;
                        let caps = sample.caps()?;
                        let s = caps.structure(0)?;
                        let width = s.get::<i32>("width").ok()?.max(1) as u32;
                        let height = s.get::<i32>("height").ok()?.max(1) as u32;
                        let buffer = sample.buffer()?;
                        let map = buffer.map_readable().ok()?;
                        let src_bytes = map.as_slice();
                        let row_bytes = (width as usize).checked_mul(4)?;
                        let out_len = row_bytes.checked_mul(height as usize)?;
                        let stride = src_bytes.len() / (height as usize);
                        let timestamp_us = buffer
                            .pts()
                            .map(|pts| pts.useconds())
                            .unwrap_or_else(|| started_at.elapsed().as_micros() as u64);

                        if stride == row_bytes && src_bytes.len() >= out_len {
                            let _ = frame_tx.try_send(RawRgbaFrame {
                                width,
                                height,
                                timestamp_us,
                                data: src_bytes[..out_len].to_vec(),
                            });
                            return Some(gst::FlowReturn::Ok.to_value());
                        }

                        let mut guard = scratch.lock().ok()?;
                        if convert_frame_to_rgba(
                            src_bytes,
                            width,
                            height,
                            stride,
                            LinuxPixelFormat::Rgba,
                            &mut guard,
                        )
                        .is_ok()
                        {
                            let _ = frame_tx.try_send(RawRgbaFrame {
                                width,
                                height,
                                timestamp_us,
                                // Move em vez de clonar o frame inteiro; a
                                // próxima conversão realoca o buffer.
                                data: std::mem::take(&mut *guard),
                            });
                        }
                        Some(gst::FlowReturn::Ok.to_value())
                    });

                    pipeline.set_state(gst::State::Playing).map_err(|e| {
                        map_portal_error(PortalErrorKind::PipeWire(format!(
                            "falha ao iniciar pipeline PipeWire: {e}"
                        )))
                    })?;

                    Ok::<_, MediaError>((session, pw_fd, pipeline))
                }
                .await;

                match setup {
                    Ok((session, _pw_fd, pipeline)) => {
                        let _ = ready_tx.send(Ok(()));
                        let bus = pipeline.bus();
                        let mut stop_rx = stop_rx;
                        loop {
                            tokio::select! {
                                _ = &mut stop_rx => break,
                                _ = tokio::time::sleep(Duration::from_millis(100)) => {
                                    if let Some(bus) = &bus {
                                        while let Some(msg) = bus.pop() {
                                            match msg.view() {
                                                gst::MessageView::Eos(_)
                                                | gst::MessageView::Error(_) => {
                                                    closed_worker.store(true, Ordering::SeqCst);
                                                    let _ = pipeline.set_state(gst::State::Null);
                                                    let _ = session.close().await;
                                                    return;
                                                }
                                                _ => {}
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        let _ = pipeline.set_state(gst::State::Null);
                        let _ = session.close().await;
                    }
                    Err(err) => {
                        closed_worker.store(true, Ordering::SeqCst);
                        let _ = ready_tx.send(Err(err));
                    }
                }
            });
            })
            .map_err(|e| {
                map_portal_error(PortalErrorKind::PipeWire(format!(
                    "falha ao criar thread de captura: {e}"
                )))
            })?;

    match ready_rx.recv() {
        Ok(Ok(())) => Ok((
            LinuxCaptureControl {
                stop_tx: Some(stop_tx),
                join: Some(join),
            },
            closed,
        )),
        Ok(Err(err)) => {
            let _ = join.join();
            Err(err)
        }
        Err(_) => {
            let _ = join.join();
            Err(map_portal_error(PortalErrorKind::StreamTerminated(
                "thread de captura encerrou inesperadamente".into(),
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_packed_rgba_preserving_pixels() {
        let src = vec![10, 20, 30, 40, 50, 60, 70, 80];
        let mut dst = Vec::new();
        convert_frame_to_rgba(&src, 2, 1, 8, LinuxPixelFormat::Rgba, &mut dst).unwrap();
        assert_eq!(dst, src);
    }

    #[test]
    fn converts_strided_bgra_and_bgrx_to_packed_rgba() {
        // 2x2 image with stride = 12 (8 pixel bytes + 4 padding bytes per row)
        let src = vec![
            10, 20, 30, 40, 50, 60, 70, 80, 99, 99, 99, 99, // row 0 + padding
            11, 21, 31, 41, 51, 61, 71, 81, 88, 88, 88, 88, // row 1 + padding
        ];
        let mut dst = Vec::new();

        convert_frame_to_rgba(&src, 2, 2, 12, LinuxPixelFormat::Bgra, &mut dst).unwrap();
        assert_eq!(
            dst,
            vec![
                30, 20, 10, 40, 70, 60, 50, 80, // row 0
                31, 21, 11, 41, 71, 61, 51, 81, // row 1
            ]
        );

        convert_frame_to_rgba(&src, 2, 2, 12, LinuxPixelFormat::Bgrx, &mut dst).unwrap();
        assert_eq!(
            dst,
            vec![
                30, 20, 10, 255, 70, 60, 50, 255, // row 0
                31, 21, 11, 255, 71, 61, 51, 255, // row 1
            ]
        );
    }

    #[test]
    fn converts_rgbx_forcing_opaque_alpha() {
        let src = vec![1, 2, 3, 0, 4, 5, 6, 12];
        let mut dst = Vec::new();
        convert_frame_to_rgba(&src, 2, 1, 8, LinuxPixelFormat::Rgbx, &mut dst).unwrap();
        assert_eq!(dst, vec![1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn rejects_invalid_dimensions_stride_and_truncated_buffers() {
        let src = vec![0u8; 16];
        let mut dst = Vec::new();

        assert!(matches!(
            convert_frame_to_rgba(&src, 0, 2, 8, LinuxPixelFormat::Rgba, &mut dst),
            Err(MediaError::Capture(_))
        ));
        assert!(matches!(
            convert_frame_to_rgba(&src, 2, 2, 4, LinuxPixelFormat::Rgba, &mut dst),
            Err(MediaError::Capture(_))
        ));
        assert!(matches!(
            convert_frame_to_rgba(&src[..12], 2, 2, 8, LinuxPixelFormat::Rgba, &mut dst),
            Err(MediaError::Capture(_))
        ));
    }

    #[test]
    fn maps_portal_and_stream_errors_to_typed_media_errors() {
        assert!(matches!(
            map_portal_error(PortalErrorKind::Cancelled),
            MediaError::Capture(msg) if msg.contains("cancelada")
        ));
        assert!(matches!(
            map_portal_error(PortalErrorKind::PortalUnavailable("no dbus".into())),
            MediaError::UnsupportedPlatform(msg) if msg.contains("no dbus")
        ));
        assert!(matches!(
            map_portal_error(PortalErrorKind::PermissionDenied("denied".into())),
            MediaError::Capture(msg) if msg.contains("denied")
        ));
        assert!(matches!(
            map_portal_error(PortalErrorKind::NoStream),
            MediaError::Capture(msg) if msg.contains("PipeWire")
        ));
        assert!(matches!(
            map_portal_error(PortalErrorKind::StreamTerminated("eof".into())),
            MediaError::Capture(msg) if msg.contains("eof")
        ));
        assert!(matches!(
            map_portal_error(PortalErrorKind::PipeWire("disconnect".into())),
            MediaError::Capture(msg) if msg.contains("disconnect")
        ));
    }
}
