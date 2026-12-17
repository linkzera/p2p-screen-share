use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use salinha_media::{
    fit_even_dimensions, rgba_to_i420_scaled, start_screen_capture, AudioCapture, AudioCaptureMode,
    CaptureHandle, H264Decoder, H264Encoder, I420Buffer, OpusAudioEncoder, RawRgbaFrame,
};
use salinha_protocol::ClientMessage;
use salinha_rtc::{
    EncodedAudioFrame, EncodedVideoFrame, QualityPreset, RoomRtcManager, SignalingClientHandle,
};
use tokio::sync::mpsc;
use tracing::warn;

use crate::video_pixels::{fill_color32_pixels, fill_color32_pixels_scaled};

use super::state::{
    preview_interval_for_mode, InternalMediaMsg, SessionSnapshot, SharedVideoFrame,
};

/// Teto para aguardar threads de mídia no encerramento: um hang de driver
/// (WGC/WASAPI) não pode congelar o loop de sessão — o processo ficaria
/// vivo "segurando" a presença na sala sem janela para sair.
const MEDIA_JOIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Espera uma thread de mídia terminar com teto de espera. Em timeout, a
/// thread é abandonada (ela já recebeu o sinal de parada e termina sozinha
/// quando o driver liberar); o `JoinHandle` segue com a thread auxiliar.
fn join_media_thread_with_timeout(handle: thread::JoinHandle<()>, label: &str) {
    let (done_tx, done_rx) = std_mpsc::sync_channel::<()>(1);
    thread::spawn(move || {
        let _ = handle.join();
        let _ = done_tx.send(());
    });
    if done_rx.recv_timeout(MEDIA_JOIN_TIMEOUT).is_err() {
        warn!(
            "[media] thread {label} não encerrou em {:?}; seguindo sem ela",
            MEDIA_JOIN_TIMEOUT
        );
    }
}

pub(super) struct PeerDecodeWorker {
    tx: Option<std_mpsc::SyncSender<EncodedVideoFrame>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl PeerDecodeWorker {
    pub(super) fn spawn(
        peer_id: String,
        frame_slot: Arc<Mutex<Option<SharedVideoFrame>>>,
        snapshot: Arc<Mutex<SessionSnapshot>>,
        egui_ctx: egui::Context,
    ) -> Self {
        let (tx, rx) = std_mpsc::sync_channel::<EncodedVideoFrame>(8);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);

        let thread_name = format!("salinha-dec-{}", &peer_id[..peer_id.len().min(8)]);
        let handle = thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                let mut decoder = match H264Decoder::new() {
                    Ok(dec) => dec,
                    Err(err) => {
                        tracing::error!(
                            "Falha ao criar decoder H.264 para {peer_id}: {err}; transmissão remota parada"
                        );
                        return;
                    }
                };
                let mut rgba_buf = Vec::new();
                let mut revision = 0_u64;
                let mut last_dims = (0_u32, 0_u32);
                let mut decode_errs = 0_u32;

                while let Ok(mut frame) = rx.recv() {
                    if stop_clone.load(Ordering::Relaxed) {
                        break;
                    }
                    // Only jump ahead in the queue if a newer keyframe is already waiting,
                    // so inter-frame P-frame references stay intact.
                    while let Ok(newer) = rx.try_recv() {
                        if newer.is_keyframe {
                            frame = newer;
                        } else if frame.is_keyframe {
                            // Keep keyframe first, decode this P-frame right after by decoding frame first
                            match decoder.decode_into(&frame.data, &mut rgba_buf) {
                                Ok(Some((w, h))) => {
                                    revision += 1;
                                    swap_shared_frame(&frame_slot, w, h, revision, &rgba_buf);
                                    if last_dims != (w, h) {
                                        last_dims = (w, h);
                                        update_peer_dims(&snapshot, &peer_id, w, h);
                                    }
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    decode_errs += 1;
                                    if decode_errs == 1 || decode_errs.is_multiple_of(50) {
                                        tracing::warn!(
                                            "decode H.264 falhou para {peer_id} ({decode_errs}x): {err}"
                                        );
                                    }
                                }
                            }
                            frame = newer;
                        } else {
                            // Decode intermediate P-frame in sequence before `newer`
                            if let Err(err) = decoder.decode_into(&frame.data, &mut rgba_buf) {
                                decode_errs += 1;
                                if decode_errs == 1 || decode_errs.is_multiple_of(50) {
                                    tracing::warn!(
                                        "decode H.264 falhou para {peer_id} ({decode_errs}x): {err}"
                                    );
                                }
                            }
                            frame = newer;
                        }
                    }

                    if stop_clone.load(Ordering::Relaxed) {
                        break;
                    }

                    match decoder.decode_into(&frame.data, &mut rgba_buf) {
                        Ok(Some((w, h))) => {
                            revision += 1;
                            swap_shared_frame(&frame_slot, w, h, revision, &rgba_buf);
                            if last_dims != (w, h) {
                                last_dims = (w, h);
                                update_peer_dims(&snapshot, &peer_id, w, h);
                            }
                            egui_ctx.request_repaint();
                        }
                        Ok(None) => {}
                        Err(err) => {
                            decode_errs += 1;
                            if decode_errs == 1 || decode_errs.is_multiple_of(50) {
                                tracing::warn!(
                                    "decode H.264 falhou para {peer_id} ({decode_errs}x): {err}"
                                );
                            }
                        }
                    }
                }
            })
            .expect("spawn peer decode thread");

        Self {
            tx: Some(tx),
            stop,
            handle: Some(handle),
        }
    }

    pub(super) fn push(&self, frame: EncodedVideoFrame) {
        if let Some(tx) = self.tx.as_ref() {
            let _ = tx.try_send(frame);
        }
    }
}

impl Drop for PeerDecodeWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            join_media_thread_with_timeout(handle, "salinha-dec");
        }
    }
}

/// Publica o frame decodificado no slot reaproveitando o `Vec<Color32>` do
/// frame anterior (se a UI ainda não o consumiu). O buffer RGBA continua
/// sendo do decoder e é reutilizado entre `decode_into` sem conversão de
/// volta — antes, cada frame pagava coletar pixels novos, converter os
/// anteriores de volta para RGBA e clonar tudo na thread de UI.
fn swap_shared_frame(
    slot: &Arc<Mutex<Option<SharedVideoFrame>>>,
    width: u32,
    height: u32,
    revision: u64,
    rgba: &[u8],
) {
    let mut pixels = match slot.lock() {
        Ok(mut guard) => guard.take().map(|prev| prev.pixels).unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    fill_color32_pixels(rgba, &mut pixels);
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(SharedVideoFrame {
            width,
            height,
            revision,
            pixels,
        });
    }
}

fn update_peer_dims(snapshot: &Arc<Mutex<SessionSnapshot>>, peer_id: &str, w: u32, h: u32) {
    if let Ok(mut s) = snapshot.lock() {
        if let Some(p) = s.peers.iter_mut().find(|p| p.peer_id == peer_id) {
            p.stats.width = w;
            p.stats.height = h;
        }
    }
}

pub(super) struct ActiveStreamWorker {
    stop_flag: Arc<AtomicBool>,
    pub(super) force_keyframe: Arc<AtomicBool>,
    pub(super) target_bitrate: Arc<std::sync::atomic::AtomicU32>,
    pub(super) target_scale_thousandths: Arc<std::sync::atomic::AtomicU32>,
    _capture_thread: Option<thread::JoinHandle<()>>,
}

impl ActiveStreamWorker {
    pub(super) fn stop(mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self._capture_thread.take() {
            join_media_thread_with_timeout(handle, "salinha-capture-encode");
        }
    }
}

pub(super) fn stop_local_stream(
    stream_worker: &mut Option<ActiveStreamWorker>,
    rtc_mgr: &mut Option<RoomRtcManager>,
    sig_handle: Option<&SignalingClientHandle>,
    local_preview_slot: &Arc<Mutex<Option<SharedVideoFrame>>>,
    snapshot: &Arc<Mutex<SessionSnapshot>>,
    egui_ctx: &egui::Context,
) {
    if let Some(worker) = stream_worker.take() {
        worker.stop();
    }
    if let Some(mgr) = rtc_mgr.as_mut() {
        mgr.set_streaming(false);
    }
    if let Some(handle) = sig_handle {
        let _ = handle.send(ClientMessage::StreamState {
            is_streaming: false,
        });
    }
    if let Ok(mut preview) = local_preview_slot.lock() {
        *preview = None;
    }
    if let Ok(mut s) = snapshot.lock() {
        s.is_streaming = false;
        s.push_diag("Transmissão encerrada");
    }
    egui_ctx.request_repaint();
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_media_capture_worker(
    source_id: String,
    quality: QualityPreset,
    audio_mode: AudioCaptureMode,
    stop_flag: Arc<AtomicBool>,
    force_keyframe: Arc<AtomicBool>,
    target_bitrate: Arc<std::sync::atomic::AtomicU32>,
    target_scale_thousandths: Arc<std::sync::atomic::AtomicU32>,
    local_preview_slot: Arc<Mutex<Option<SharedVideoFrame>>>,
    preview_mode: Arc<AtomicU32>,
    media_tx: mpsc::Sender<InternalMediaMsg>,
    egui_ctx: egui::Context,
) -> ActiveStreamWorker {
    let stop_clone = Arc::clone(&stop_flag);
    let fk_clone = Arc::clone(&force_keyframe);
    let bitrate_clone = Arc::clone(&target_bitrate);
    let scale_clone = Arc::clone(&target_scale_thousandths);
    let preview_clone = Arc::clone(&preview_mode);

    let capture_thread = thread::Builder::new()
        .name("salinha-capture-encode".into())
        .spawn(move || {
            let (raw_tx, raw_rx) = std_mpsc::sync_channel::<RawRgbaFrame>(2);
            let mut capture: CaptureHandle =
                match start_screen_capture(&source_id, quality.fps(), raw_tx) {
                    Ok(h) => h,
                    Err(err) => {
                        let _ = media_tx
                            .blocking_send(InternalMediaMsg::StreamStopped(Some(err.to_string())));
                        return;
                    }
                };

            let initial_bps = bitrate_clone.load(Ordering::Relaxed);
            let mut h264 = match H264Encoder::new(initial_bps, quality.fps()) {
                Ok(enc) => enc,
                Err(err) => {
                    capture.stop();
                    let _ = media_tx
                        .blocking_send(InternalMediaMsg::StreamStopped(Some(err.to_string())));
                    return;
                }
            };

            // Optional system or per-app audio loopback thread
            let audio_thread = if audio_mode != AudioCaptureMode::None {
                let stop_audio = Arc::clone(&stop_clone);
                let audio_tx = media_tx.clone();
                Some(
                    thread::Builder::new()
                        .name("salinha-audio-encode".into())
                        .spawn(move || {
                            let (pcm_tx, pcm_rx) = std_mpsc::sync_channel::<Vec<f32>>(16);
                            let _audio_cap = match AudioCapture::start(audio_mode, pcm_tx) {
                                Ok(cap) => cap,
                                Err(err) => {
                                    tracing::warn!(
                                        "Falha ao iniciar captura de áudio ({audio_mode:?}): {err}"
                                    );
                                    let _ = audio_tx.try_send(InternalMediaMsg::Error(format!(
                                        "Falha ao iniciar a captura de áudio: {err}"
                                    )));
                                    return;
                                }
                            };
                            let Ok(mut opus) = OpusAudioEncoder::new() else {
                                tracing::error!(
                                    "Falha ao criar encoder Opus; áudio da transmissão encerrado"
                                );
                                let _ = audio_tx.try_send(InternalMediaMsg::Error(
                                    "Falha ao iniciar o codificador de áudio (Opus).".into(),
                                ));
                                return;
                            };
                            let started = Instant::now();
                            let mut opus_encode_errs = 0_u32;
                            while !stop_audio.load(Ordering::Relaxed) {
                                match pcm_rx.recv_timeout(Duration::from_millis(50)) {
                                    Ok(pcm) => {
                                        match opus.encode_frame(&pcm) {
                                            Ok(pkt) => {
                                                let frame = Arc::new(EncodedAudioFrame {
                                                    timestamp_us: started.elapsed().as_micros()
                                                        as u64,
                                                    data: Arc::from(pkt),
                                                });
                                                let _ = audio_tx
                                                    .try_send(InternalMediaMsg::Audio(frame));
                                            }
                                            Err(err) => {
                                                opus_encode_errs += 1;
                                                if opus_encode_errs == 1
                                                    || opus_encode_errs.is_multiple_of(50)
                                                {
                                                    tracing::warn!(
                                                        "encode Opus falhou ({opus_encode_errs}x): {err}"
                                                    );
                                                }
                                            }
                                        }
                                    }
                                    Err(std_mpsc::RecvTimeoutError::Timeout) => continue,
                                    Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                                }
                            }
                        })
                        .expect("spawn audio encode thread"),
                )
            } else {
                None
            };

            let (max_w, max_h) = quality.dimensions();
            let mut i420 = I420Buffer::default();
            let mut preview_rev = 0_u64;
            let mut last_preview_at = Instant::now();
            let mut convert_errs = 0_u32;
            let mut encode_errs = 0_u32;

            while !stop_clone.load(Ordering::Relaxed) {
                if capture.is_capture_closed() {
                    break;
                }
                match raw_rx.recv_timeout(Duration::from_millis(40)) {
                    Ok(mut frame) => {
                        // Drain to newest frame if a second frame queued up while encoding.
                        while let Ok(newer) = raw_rx.try_recv() {
                            frame = newer;
                        }

                        let scale_thousandths = scale_clone.load(Ordering::Relaxed).max(1000);
                        let eff_w = ((max_w as u64 * 1000) / scale_thousandths as u64).max(320) as u32;
                        let eff_h = ((max_h as u64 * 1000) / scale_thousandths as u64).max(180) as u32;
                        let (dst_w, dst_h) =
                            fit_even_dimensions(frame.width, frame.height, eff_w, eff_h);
                        if rgba_to_i420_scaled(
                            &frame.data,
                            frame.width,
                            frame.height,
                            dst_w,
                            dst_h,
                            &mut i420,
                        )
                        .is_err()
                        {
                            convert_errs += 1;
                            if convert_errs == 1 || convert_errs.is_multiple_of(50) {
                                tracing::warn!(
                                    "conversão RGBA→I420 falhou ({convert_errs}x, {}x{})",
                                    frame.width,
                                    frame.height
                                );
                            }
                            continue;
                        }

                        let desired_bps = bitrate_clone.load(Ordering::Relaxed);
                        let _ = h264.set_target_bitrate(desired_bps);

                        if fk_clone.swap(false, Ordering::Relaxed) {
                            h264.force_keyframe();
                        }

                        match h264.encode_i420(&i420, frame.timestamp_us / 1000) {
                            Ok(Some(encoded)) => {
                                let packet = Arc::new(EncodedVideoFrame {
                                    timestamp_us: frame.timestamp_us,
                                    is_keyframe: encoded.is_keyframe,
                                    data: Arc::from(encoded.data),
                                });
                                let _ = media_tx.try_send(InternalMediaMsg::Video(packet));
                            }
                            Ok(None) => {
                                encode_errs += 1;
                                if encode_errs == 1 || encode_errs.is_multiple_of(50) {
                                    tracing::warn!(
                                        "encoder H.264 não produziu quadro ({encode_errs}x)"
                                    );
                                }
                            }
                            Err(err) => {
                                encode_errs += 1;
                                if encode_errs == 1 || encode_errs.is_multiple_of(50) {
                                    tracing::warn!(
                                        "encode H.264 falhou ({encode_errs}x): {err}"
                                    );
                                }
                            }
                        }

                        // Preview local no tamanho do encode (não no da
                        // captura nativa) e só no ritmo que a UI publicou:
                        // desligado ou reduzido, converte e envia nada.
                        if let Some(interval) =
                            preview_interval_for_mode(preview_clone.load(Ordering::Relaxed))
                        {
                            if last_preview_at.elapsed() >= interval {
                                last_preview_at = Instant::now();
                                preview_rev += 1;
                                let mut pixels = match local_preview_slot.lock() {
                                    Ok(mut guard) => guard
                                        .take()
                                        .map(|prev| prev.pixels)
                                        .unwrap_or_default(),
                                    Err(_) => Vec::new(),
                                };
                                fill_color32_pixels_scaled(
                                    &frame.data,
                                    frame.width,
                                    frame.height,
                                    dst_w,
                                    dst_h,
                                    &mut pixels,
                                );
                                if pixels.len() == (dst_w as usize) * (dst_h as usize) {
                                    if let Ok(mut slot) = local_preview_slot.lock() {
                                        *slot = Some(SharedVideoFrame {
                                            width: dst_w,
                                            height: dst_h,
                                            revision: preview_rev,
                                            pixels,
                                        });
                                    }
                                    egui_ctx.request_repaint();
                                }
                            }
                        }
                    }
                    Err(std_mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }

            capture.stop();
            if !stop_clone.load(Ordering::SeqCst) {
                // Envia antes do join do áudio (a sessão libera a thread de
                // áudio ao processar este aviso); tenta de novo se o canal
                // estiver cheio, abandonando se a sessão já pediu a parada.
                let mut msg = InternalMediaMsg::StreamStopped(Some(
                    "A janela ou tela compartilhada foi fechada.".to_owned(),
                ));
                loop {
                    match media_tx.try_send(msg) {
                        Ok(()) => break,
                        Err(mpsc::error::TrySendError::Full(returned)) => {
                            if stop_clone.load(Ordering::SeqCst) {
                                break;
                            }
                            msg = returned;
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => break,
                    }
                }
            }
            if let Some(at) = audio_thread {
                let _ = at.join();
            }
        })
        .expect("spawn capture encode thread");

    ActiveStreamWorker {
        stop_flag,
        force_keyframe,
        target_bitrate,
        target_scale_thousandths,
        _capture_thread: Some(capture_thread),
    }
}
