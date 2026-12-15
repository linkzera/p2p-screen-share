use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use tracing::warn;

use crate::audio_codec::{OPUS_CHANNELS, OPUS_SAMPLE_RATE};
use crate::types::MediaError;

const MAX_PLAYBACK_QUEUE_SAMPLES: usize = OPUS_SAMPLE_RATE as usize * OPUS_CHANNELS / 8; // 125 ms @ 48 kHz

fn max_playback_queue_samples(sample_rate: u32) -> usize {
    (sample_rate as usize * OPUS_CHANNELS / 8).max(MAX_PLAYBACK_QUEUE_SAMPLES)
}

#[derive(Default)]
struct PeerPlaybackState {
    volume: f32,
    muted: bool,
    samples: VecDeque<f32>,
}

struct PlayerMixerState {
    peers: HashMap<String, PeerPlaybackState>,
    device_sample_rate: u32,
    device_channels: usize,
}

/// Cross-platform audio output mixer (`cpal`) supporting per-peer volume/mute and capped
/// ring-buffer latency.
pub struct AudioPlayer {
    state: Arc<Mutex<PlayerMixerState>>,
    _stream: Stream,
}

impl AudioPlayer {
    pub fn new() -> Result<Self, MediaError> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or_else(|| {
            MediaError::AudioIo("Nenhum dispositivo de saída de áudio encontrado".into())
        })?;
        let supported = device
            .default_output_config()
            .map_err(|e| MediaError::AudioIo(format!("Falha ao consultar config de áudio: {e}")))?;

        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let device_sample_rate = config.sample_rate;
        let device_channels = (config.channels as usize).max(1);

        let state = Arc::new(Mutex::new(PlayerMixerState {
            peers: HashMap::new(),
            device_sample_rate,
            device_channels,
        }));
        let cb_state = Arc::clone(&state);

        let err_fn = |err| {
            warn!("[audio-out] stream error: {err}");
        };

        let stream = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                config,
                move |out: &mut [f32], _| mix_into_output(out, &cb_state),
                err_fn,
                None,
            ),
            SampleFormat::I16 => {
                let mut tmp = Vec::new();
                device.build_output_stream(
                    config,
                    move |out: &mut [i16], _| {
                        tmp.resize(out.len(), 0.0);
                        tmp.fill(0.0);
                        mix_into_output(&mut tmp, &cb_state);
                        for (dst, &src) in out.iter_mut().zip(tmp.iter()) {
                            *dst = (src.clamp(-1.0, 1.0) * (i16::MAX as f32)) as i16;
                        }
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::U16 => {
                let mut tmp = Vec::new();
                device.build_output_stream(
                    config,
                    move |out: &mut [u16], _| {
                        tmp.resize(out.len(), 0.0);
                        tmp.fill(0.0);
                        mix_into_output(&mut tmp, &cb_state);
                        for (dst, &src) in out.iter_mut().zip(tmp.iter()) {
                            *dst =
                                (((src.clamp(-1.0, 1.0) + 1.0) * 0.5) * (u16::MAX as f32)) as u16;
                        }
                    },
                    err_fn,
                    None,
                )
            }
            other => {
                return Err(MediaError::AudioIo(format!(
                    "Formato de saída de áudio não suportado: {other:?}"
                )));
            }
        }
        .map_err(|e| MediaError::AudioIo(format!("Falha ao abrir saída de áudio: {e}")))?;

        stream.play().map_err(|e| {
            MediaError::AudioIo(format!("Falha ao iniciar reprodução de áudio: {e}"))
        })?;

        Ok(Self {
            state,
            _stream: stream,
        })
    }

    pub fn push_opus_pcm_48k_stereo(&self, peer_id: &str, samples_48k_stereo: &[f32]) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        let target_rate = guard.device_sample_rate;
        let peer = guard
            .peers
            .entry(peer_id.to_owned())
            .or_insert_with(|| PeerPlaybackState {
                // Paridade com o Electron: peers novos começam mutados a 50%.
                volume: 0.5,
                muted: true,
                samples: VecDeque::with_capacity(MAX_PLAYBACK_QUEUE_SAMPLES),
            });

        if target_rate == OPUS_SAMPLE_RATE {
            peer.samples.extend(samples_48k_stereo.iter().copied());
        } else {
            resample_stereo_linear(
                samples_48k_stereo,
                OPUS_SAMPLE_RATE,
                target_rate,
                &mut peer.samples,
            );
        }

        let max_queue = max_playback_queue_samples(target_rate);
        while peer.samples.len() > max_queue {
            peer.samples.pop_front();
        }
    }

    pub fn set_peer_volume(&self, peer_id: &str, volume: f32) {
        if let Ok(mut guard) = self.state.lock() {
            let entry =
                guard
                    .peers
                    .entry(peer_id.to_owned())
                    .or_insert_with(|| PeerPlaybackState {
                        volume: 0.5,
                        muted: true,
                        samples: VecDeque::new(),
                    });
            // Headroom até 1.5 (boost); a UI limita o slider a 1.0.
            entry.volume = volume.clamp(0.0, 1.5);
        }
    }

    pub fn set_peer_muted(&self, peer_id: &str, muted: bool) {
        if let Ok(mut guard) = self.state.lock() {
            let entry =
                guard
                    .peers
                    .entry(peer_id.to_owned())
                    .or_insert_with(|| PeerPlaybackState {
                        volume: 0.5,
                        muted: true,
                        samples: VecDeque::new(),
                    });
            entry.muted = muted;
        }
    }

    pub fn remove_peer(&self, peer_id: &str) {
        if let Ok(mut guard) = self.state.lock() {
            guard.peers.remove(peer_id);
        }
    }
}

fn mix_into_output(out: &mut [f32], state: &Arc<Mutex<PlayerMixerState>>) {
    out.fill(0.0);
    let Ok(mut guard) = state.lock() else {
        return;
    };
    let channels = guard.device_channels.max(1);
    let frames = out.len() / channels;

    for peer in guard.peers.values_mut() {
        let gain = if peer.muted { 0.0 } else { peer.volume };
        for frame_idx in 0..frames {
            let l = peer.samples.pop_front().unwrap_or(0.0);
            let r = peer.samples.pop_front().unwrap_or(l);
            if gain == 0.0 {
                continue;
            }
            let base = frame_idx * channels;
            if channels == 1 {
                out[base] += (l + r) * 0.5 * gain;
            } else {
                out[base] += l * gain;
                out[base + 1] += r * gain;
            }
        }
    }

    for sample in out.iter_mut() {
        *sample = sample.clamp(-1.0, 1.0);
    }
}

/// Captures system audio (WASAPI loopback on Windows) and emits 20 ms 48 kHz stereo `f32` frames.
pub struct SystemAudioCapture {
    _stream: Stream,
}

impl SystemAudioCapture {
    pub fn start(frame_tx: SyncSender<Vec<f32>>) -> Result<Self, MediaError> {
        #[cfg(not(target_os = "windows"))]
        {
            let _ = frame_tx;
            Err(MediaError::UnsupportedPlatform(
                "Captura de áudio do sistema não é suportada nesta plataforma".into(),
            ))
        }
        #[cfg(target_os = "windows")]
        {
            use crate::audio_codec::OPUS_FRAME_SAMPLES;

            let host = cpal::default_host();
            let device = host.default_output_device().ok_or_else(|| {
                MediaError::AudioIo("Nenhum dispositivo de saída para loopback".into())
            })?;
            let supported = device.default_output_config().map_err(|e| {
                MediaError::AudioIo(format!("Falha ao consultar formato loopback: {e}"))
            })?;

            let sample_format = supported.sample_format();
            let config: StreamConfig = supported.into();
            let src_rate = config.sample_rate;
            let src_channels = (config.channels as usize).max(1);

            let accumulator = Arc::new(Mutex::new(VecDeque::<f32>::with_capacity(
                OPUS_FRAME_SAMPLES * 4,
            )));

            let err_fn = |err| {
                warn!("[audio-loopback] stream error: {err}");
            };

            let acc_f32 = Arc::clone(&accumulator);
            let tx_f32 = frame_tx.clone();
            let acc_i16 = Arc::clone(&accumulator);
            let tx_i16 = frame_tx.clone();
            let acc_u16 = Arc::clone(&accumulator);
            let tx_u16 = frame_tx;

            let stream = match sample_format {
                SampleFormat::F32 => device.build_input_stream(
                    config,
                    move |data: &[f32], _| {
                        push_captured_samples(data, src_rate, src_channels, &acc_f32, &tx_f32);
                    },
                    err_fn,
                    None,
                ),
                SampleFormat::I16 => {
                    let mut converted = Vec::new();
                    device.build_input_stream(
                        config,
                        move |data: &[i16], _| {
                            converted.clear();
                            converted.extend(data.iter().map(|&s| f32::from(s) / 32768.0));
                            push_captured_samples(
                                &converted,
                                src_rate,
                                src_channels,
                                &acc_i16,
                                &tx_i16,
                            );
                        },
                        err_fn,
                        None,
                    )
                }
                SampleFormat::U16 => {
                    let mut converted = Vec::new();
                    device.build_input_stream(
                        config,
                        move |data: &[u16], _| {
                            converted.clear();
                            converted.extend(data.iter().map(|&s| (f32::from(s) / 32768.0) - 1.0));
                            push_captured_samples(
                                &converted,
                                src_rate,
                                src_channels,
                                &acc_u16,
                                &tx_u16,
                            );
                        },
                        err_fn,
                        None,
                    )
                }
                other => {
                    return Err(MediaError::AudioIo(format!(
                        "Formato loopback não suportado: {other:?}"
                    )));
                }
            }
            .map_err(|e| MediaError::AudioIo(format!("Falha ao iniciar captura loopback: {e}")))?;

            stream.play().map_err(|e| {
                MediaError::AudioIo(format!("Falha ao rodar captura loopback: {e}"))
            })?;

            Ok(Self { _stream: stream })
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn push_captured_samples(
    interleaved: &[f32],
    src_rate: u32,
    src_channels: usize,
    accumulator: &Arc<Mutex<VecDeque<f32>>>,
    frame_tx: &SyncSender<Vec<f32>>,
) {
    use crate::audio_codec::OPUS_FRAME_SAMPLES;

    let stereo_src: Vec<f32> = if src_channels == 2 {
        interleaved.to_vec()
    } else if src_channels == 1 {
        let mut out = Vec::with_capacity(interleaved.len() * 2);
        for &s in interleaved {
            out.push(s);
            out.push(s);
        }
        out
    } else {
        let frames = interleaved.len() / src_channels;
        let mut out = Vec::with_capacity(frames * 2);
        for f in 0..frames {
            let base = f * src_channels;
            out.push(interleaved[base]);
            out.push(interleaved[base + 1]);
        }
        out
    };

    let Ok(mut guard) = accumulator.lock() else {
        return;
    };

    if src_rate == OPUS_SAMPLE_RATE {
        guard.extend(stereo_src);
    } else {
        resample_stereo_linear(&stereo_src, src_rate, OPUS_SAMPLE_RATE, &mut guard);
    }

    while guard.len() >= OPUS_FRAME_SAMPLES {
        let chunk: Vec<f32> = guard.drain(..OPUS_FRAME_SAMPLES).collect();
        let _ = frame_tx.try_send(chunk);
    }

    while guard.len() > OPUS_FRAME_SAMPLES * 8 {
        guard.pop_front();
    }
}

fn resample_stereo_linear(
    src_stereo: &[f32],
    src_rate: u32,
    dst_rate: u32,
    dst: &mut VecDeque<f32>,
) {
    let src_frames = src_stereo.len() / 2;
    if src_frames == 0 || src_rate == 0 || dst_rate == 0 {
        return;
    }
    let ratio = src_rate as f64 / dst_rate as f64;
    let dst_frames = ((src_frames as f64) * (dst_rate as f64) / (src_rate as f64)).round() as usize;

    for i in 0..dst_frames {
        let pos = (i as f64) * ratio;
        let idx0 = (pos.floor() as usize).min(src_frames - 1);
        let idx1 = (idx0 + 1).min(src_frames - 1);
        let frac = (pos - (idx0 as f64)) as f32;

        let l0 = src_stereo[idx0 * 2];
        let r0 = src_stereo[idx0 * 2 + 1];
        let l1 = src_stereo[idx1 * 2];
        let r1 = src_stereo[idx1 * 2 + 1];

        dst.push_back(l0 + (l1 - l0) * frac);
        dst.push_back(r0 + (r1 - r0) * frac);
    }
}
