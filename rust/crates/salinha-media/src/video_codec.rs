#[cfg(target_os = "linux")]
mod gst_h264;
#[cfg(target_os = "windows")]
mod mf_h264;

use std::sync::atomic::{AtomicBool, Ordering};

use openh264::decoder::Decoder;
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod,
    RateControlMode, SpsPpsStrategy, UsageType, VuiConfig,
};
use openh264::formats::YUVSource;
use openh264::{nal_units, OpenH264API, Timestamp};

use crate::types::{I420Buffer, MediaError, RawRgbaFrame};

#[derive(Debug, Clone)]
pub struct EncodedH264Frame {
    pub is_keyframe: bool,
    pub data: Vec<u8>,
}

static HW_ACCEL_DISABLED_OVERRIDE: AtomicBool = AtomicBool::new(false);

pub fn set_hw_accel_disabled(disabled: bool) {
    HW_ACCEL_DISABLED_OVERRIDE.store(disabled, Ordering::Relaxed);
}

pub fn is_hw_accel_disabled() -> bool {
    HW_ACCEL_DISABLED_OVERRIDE.load(Ordering::Relaxed) || env_hw_accel_disabled()
}

fn env_hw_accel_disabled() -> bool {
    std::env::var("SALINHA_DISABLE_HW_ACCEL")
        .ok()
        .map(|v| v.trim() == "1")
        .unwrap_or(false)
}

fn hw_accel_disabled() -> bool {
    is_hw_accel_disabled()
}

enum EncoderBackend {
    OpenH264(Box<Encoder>),
    #[cfg(target_os = "linux")]
    GstreamerHw(gst_h264::GstH264Encoder),
    #[cfg(target_os = "windows")]
    MediaFoundation(mf_h264::MfH264Encoder),
}

pub struct H264Encoder {
    backend: EncoderBackend,
    bitrate_bps: u32,
    max_fps: u32,
    pending_keyframe: bool,
}

impl H264Encoder {
    pub fn new(bitrate_bps: u32, max_fps: u32) -> Result<Self, MediaError> {
        Self::new_with_hw_allowed(bitrate_bps, max_fps, !hw_accel_disabled())
    }

    fn new_with_hw_allowed(
        bitrate_bps: u32,
        max_fps: u32,
        allow_hw: bool,
    ) -> Result<Self, MediaError> {
        #[cfg(target_os = "windows")]
        if allow_hw {
            match mf_h264::MfH264Encoder::new(bitrate_bps, max_fps) {
                Ok(mf) => {
                    tracing::info!("H264Encoder usando backend de hardware Media Foundation");
                    return Ok(Self {
                        backend: EncoderBackend::MediaFoundation(mf),
                        bitrate_bps,
                        max_fps,
                        pending_keyframe: false,
                    });
                }
                Err(err) => {
                    tracing::info!("H264Encoder HW indisponível ({err}); usando fallback OpenH264");
                }
            }
        }
        #[cfg(target_os = "linux")]
        if allow_hw {
            match gst_h264::GstH264Encoder::new(bitrate_bps, max_fps) {
                Ok(gst_enc) => {
                    tracing::info!(
                        "H264Encoder usando backend de hardware GStreamer ({})",
                        gst_enc.encoder_name()
                    );
                    return Ok(Self {
                        backend: EncoderBackend::GstreamerHw(gst_enc),
                        bitrate_bps,
                        max_fps,
                        pending_keyframe: false,
                    });
                }
                Err(err) => {
                    tracing::info!("H264Encoder HW indisponível ({err}); usando fallback OpenH264");
                }
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        let _ = allow_hw;

        let encoder = build_encoder(bitrate_bps, max_fps)?;
        Ok(Self {
            backend: EncoderBackend::OpenH264(Box::new(encoder)),
            bitrate_bps,
            max_fps,
            pending_keyframe: false,
        })
    }

    pub fn is_hardware_accelerated(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            matches!(self.backend, EncoderBackend::MediaFoundation(_))
        }
        #[cfg(target_os = "linux")]
        {
            matches!(self.backend, EncoderBackend::GstreamerHw(_))
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            false
        }
    }

    pub fn set_target_bitrate(&mut self, bitrate_bps: u32) -> Result<(), MediaError> {
        match &mut self.backend {
            EncoderBackend::OpenH264(encoder) => {
                let diff = self.bitrate_bps.abs_diff(bitrate_bps);
                if diff <= self.bitrate_bps / 7 {
                    return Ok(());
                }
                **encoder = build_encoder(bitrate_bps, self.max_fps)?;
                self.bitrate_bps = bitrate_bps;
                Ok(())
            }
            #[cfg(target_os = "linux")]
            EncoderBackend::GstreamerHw(gst_enc) => {
                gst_enc.set_target_bitrate(bitrate_bps)?;
                self.bitrate_bps = bitrate_bps;
                Ok(())
            }
            #[cfg(target_os = "windows")]
            EncoderBackend::MediaFoundation(mf) => {
                mf.set_target_bitrate(bitrate_bps)?;
                self.bitrate_bps = bitrate_bps;
                Ok(())
            }
        }
    }

    pub fn force_keyframe(&mut self) {
        self.pending_keyframe = true;
        match &mut self.backend {
            EncoderBackend::OpenH264(encoder) => {
                encoder.force_intra_frame();
                self.pending_keyframe = false;
            }
            #[cfg(target_os = "linux")]
            EncoderBackend::GstreamerHw(gst_enc) => {
                gst_enc.force_keyframe();
            }
            #[cfg(target_os = "windows")]
            EncoderBackend::MediaFoundation(mf) => {
                mf.force_keyframe();
            }
        }
    }

    pub fn encode_i420(
        &mut self,
        i420: &I420Buffer,
        timestamp_ms: u64,
    ) -> Result<Option<EncodedH264Frame>, MediaError> {
        #[cfg(target_os = "linux")]
        if let EncoderBackend::GstreamerHw(gst_enc) = &mut self.backend {
            match gst_enc.encode_i420(i420, timestamp_ms) {
                Ok(frame) => {
                    self.pending_keyframe = false;
                    return Ok(frame);
                }
                Err(err) => {
                    tracing::warn!(
                        "Falha no encoder HW GStreamer ({err}); revertendo para OpenH264"
                    );
                    let mut sw = build_encoder(self.bitrate_bps, self.max_fps)?;
                    if self.pending_keyframe {
                        sw.force_intra_frame();
                        self.pending_keyframe = false;
                    }
                    self.backend = EncoderBackend::OpenH264(Box::new(sw));
                }
            }
        }

        #[cfg(target_os = "windows")]
        if let EncoderBackend::MediaFoundation(mf) = &mut self.backend {
            match mf.encode_i420(i420, timestamp_ms) {
                Ok(frame) => {
                    self.pending_keyframe = false;
                    return Ok(frame);
                }
                Err(err) => {
                    tracing::warn!(
                        "Falha no encoder HW Media Foundation ({err}); revertendo para OpenH264"
                    );
                    let mut sw = build_encoder(self.bitrate_bps, self.max_fps)?;
                    if self.pending_keyframe {
                        sw.force_intra_frame();
                        self.pending_keyframe = false;
                    }
                    self.backend = EncoderBackend::OpenH264(Box::new(sw));
                }
            }
        }

        let EncoderBackend::OpenH264(encoder) = &mut self.backend else {
            unreachable!();
        };
        encode_openh264(encoder, i420, timestamp_ms)
    }
}

fn encode_openh264(
    encoder: &mut Encoder,
    i420: &I420Buffer,
    timestamp_ms: u64,
) -> Result<Option<EncodedH264Frame>, MediaError> {
    let ts = Timestamp::from_millis(timestamp_ms);
    let bitstream = encoder
        .encode_at(i420, ts)
        .map_err(|e| MediaError::VideoCodec(format!("OpenH264 encode falhou: {e}")))?;

    let frame_type = bitstream.frame_type();
    if matches!(frame_type, FrameType::Skip | FrameType::Invalid) {
        return Ok(None);
    }

    let mut data = Vec::new();
    bitstream.write_vec(&mut data);
    if data.is_empty() {
        return Ok(None);
    }

    let is_keyframe = matches!(frame_type, FrameType::IDR | FrameType::I);
    Ok(Some(EncodedH264Frame { is_keyframe, data }))
}

fn build_encoder(bitrate_bps: u32, max_fps: u32) -> Result<Encoder, MediaError> {
    let fps = max_fps.max(1);
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 6) as u16)
        .unwrap_or(4);
    let config = EncoderConfig::new()
        .bitrate(BitRate::from_bps(bitrate_bps.max(200_000)))
        .max_frame_rate(FrameRate::from_hz(fps as f32))
        .rate_control_mode(RateControlMode::Bitrate)
        .usage_type(UsageType::ScreenContentRealTime)
        .complexity(Complexity::Low)
        .num_threads(threads)
        .sps_pps_strategy(SpsPpsStrategy::ConstantId)
        .intra_frame_period(IntraFramePeriod::from_num_frames(fps * 2))
        .skip_frames(false)
        .vui(VuiConfig::srgb())
        .debug(false);

    Encoder::with_api_config(OpenH264API::from_source(), config)
        .map_err(|e| MediaError::VideoCodec(format!("Falha ao inicializar OpenH264 encoder: {e}")))
}

enum DecoderBackend {
    OpenH264(Decoder),
    #[cfg(target_os = "windows")]
    MediaFoundation(mf_h264::MfH264Decoder),
}

pub struct H264Decoder {
    backend: DecoderBackend,
    rgba_scratch: Vec<u8>,
}

impl H264Decoder {
    pub fn new() -> Result<Self, MediaError> {
        Self::new_with_hw_allowed(!hw_accel_disabled())
    }

    fn new_with_hw_allowed(allow_hw: bool) -> Result<Self, MediaError> {
        #[cfg(target_os = "windows")]
        if allow_hw {
            match mf_h264::MfH264Decoder::new() {
                Ok(mf) => {
                    tracing::info!("H264Decoder usando backend de hardware Media Foundation");
                    return Ok(Self {
                        backend: DecoderBackend::MediaFoundation(mf),
                        rgba_scratch: Vec::new(),
                    });
                }
                Err(err) => {
                    tracing::info!("H264Decoder HW indisponível ({err}); usando fallback OpenH264");
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        let _ = allow_hw;

        let decoder = build_decoder()?;
        Ok(Self {
            backend: DecoderBackend::OpenH264(decoder),
            rgba_scratch: Vec::new(),
        })
    }

    pub fn is_hardware_accelerated(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            matches!(self.backend, DecoderBackend::MediaFoundation(_))
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    /// Decodes an H.264 Annex-B frame directly into `out_rgba` without extra buffer clones.
    pub fn decode_into(
        &mut self,
        annex_b: &[u8],
        out_rgba: &mut Vec<u8>,
    ) -> Result<Option<(u32, u32)>, MediaError> {
        #[cfg(target_os = "windows")]
        if let DecoderBackend::MediaFoundation(mf) = &mut self.backend {
            match mf.decode_into(annex_b, out_rgba) {
                Ok(dims) => return Ok(dims),
                Err(err) => {
                    tracing::warn!(
                        "Falha no decoder HW Media Foundation ({err}); revertendo para OpenH264"
                    );
                    self.backend = DecoderBackend::OpenH264(build_decoder()?);
                }
            }
        }

        let DecoderBackend::OpenH264(decoder) = &mut self.backend else {
            unreachable!();
        };
        decode_openh264(decoder, annex_b, out_rgba)
    }

    /// Decodes an H.264 Annex-B frame into an RGBA8 [`RawRgbaFrame`], reusing internal memory.
    pub fn decode_annex_b(
        &mut self,
        annex_b: &[u8],
        timestamp_us: u64,
    ) -> Result<Option<RawRgbaFrame>, MediaError> {
        let mut temp = std::mem::take(&mut self.rgba_scratch);
        let dims = self.decode_into(annex_b, &mut temp)?;
        let out = dims.map(|(width, height)| RawRgbaFrame {
            width,
            height,
            timestamp_us,
            data: temp.clone(),
        });
        self.rgba_scratch = temp;
        Ok(out)
    }
}

fn build_decoder() -> Result<Decoder, MediaError> {
    Decoder::new()
        .map_err(|e| MediaError::VideoCodec(format!("Falha ao inicializar OpenH264 decoder: {e}")))
}

fn decode_openh264(
    decoder: &mut Decoder,
    annex_b: &[u8],
    out_rgba: &mut Vec<u8>,
) -> Result<Option<(u32, u32)>, MediaError> {
    use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
    // Quadros com todos os NALs rejeitados = vídeo congelado sem erro visível;
    // loga throttled para não spammar o arquivo de log.
    static ALL_NALS_FAILED_LOGS: AtomicU32 = AtomicU32::new(0);

    let mut latest_dims: Option<(u32, u32)> = None;
    let mut nals = 0_u32;
    let mut failed = 0_u32;

    for nal in nal_units(annex_b) {
        nals += 1;
        match decoder.decode(nal) {
            Ok(Some(yuv)) => {
                let (w, h) = yuv.dimensions();
                if w > 0 && h > 0 {
                    let needed = w * h * 4;
                    if out_rgba.len() != needed {
                        out_rgba.resize(needed, 0);
                    }
                    yuv.write_rgba8(out_rgba);
                    latest_dims = Some((w as u32, h as u32));
                }
            }
            Ok(None) => {}
            Err(_) => failed += 1,
        }
    }

    if nals > 0 && failed == nals {
        let count = ALL_NALS_FAILED_LOGS.fetch_add(1, AtomicOrdering::Relaxed);
        if count == 0 || count.is_multiple_of(50) {
            tracing::warn!(
                "OpenH264 rejeitou todos os NALs de um quadro ({}x)",
                count + 1
            );
        }
    }

    Ok(latest_dims)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::rgba_to_i420_scaled;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn make_synthetic_i420(w: u32, h: u32, shift: u32) -> I420Buffer {
        let mut rgba = vec![0_u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                rgba[idx] = (((x + shift) * 255) / w) as u8;
                rgba[idx + 1] = (((y + shift) * 255) / h) as u8;
                rgba[idx + 2] = 180;
                rgba[idx + 3] = 255;
            }
        }
        let mut i420 = I420Buffer::default();
        rgba_to_i420_scaled(&rgba, w, h, w, h, &mut i420).unwrap();
        i420
    }

    #[test]
    fn h264_round_trip_encodes_and_decodes_synthetic_frame() {
        let w = 320_u32;
        let h = 180_u32;
        let i420 = make_synthetic_i420(w, h, 0);

        let mut encoder = H264Encoder::new(800_000, 30).unwrap();
        let mut decoder = H264Decoder::new().unwrap();

        let mut decoded = None;
        for frame_idx in 0..5_u64 {
            if let Some(encoded) = encoder.encode_i420(&i420, frame_idx * 33).unwrap() {
                assert!(!encoded.data.is_empty());
                if let Some(frame) = decoder
                    .decode_annex_b(&encoded.data, frame_idx * 33_333)
                    .unwrap()
                {
                    decoded = Some(frame);
                }
            }
        }

        let frame = decoded.expect("decoded video frame");
        assert_eq!(frame.width, w);
        assert_eq!(frame.height, h);
        assert_eq!(frame.data.len(), (w * h * 4) as usize);
    }

    #[test]
    fn h264_smoke_test_keyframe_and_delta_frames() {
        let w = 320_u32;
        let h = 180_u32;
        let mut encoder = H264Encoder::new(800_000, 30).unwrap();
        let mut decoder = H264Decoder::new().unwrap();

        let mut saw_keyframe = false;
        let mut decoded_count = 0_u32;

        for frame_idx in 0..6_u64 {
            if frame_idx == 3 {
                encoder.set_target_bitrate(1_500_000).unwrap();
                encoder.force_keyframe();
            }
            let i420 = make_synthetic_i420(w, h, frame_idx as u32 * 4);
            if let Some(encoded) = encoder.encode_i420(&i420, frame_idx * 33).unwrap() {
                assert!(!encoded.data.is_empty());
                if encoded.is_keyframe {
                    saw_keyframe = true;
                }
                if let Some(frame) = decoder
                    .decode_annex_b(&encoded.data, frame_idx * 33_333)
                    .unwrap()
                {
                    assert_eq!(frame.width, w);
                    assert_eq!(frame.height, h);
                    assert_eq!(frame.data.len(), (w * h * 4) as usize);
                    decoded_count += 1;
                }
            }
        }

        assert!(saw_keyframe, "esperado ao menos um keyframe");
        assert!(
            decoded_count >= 1,
            "esperado ao menos um frame decodificado"
        );
    }

    #[test]
    fn h264_falls_back_to_openh264_when_hw_accel_disabled() {
        let _guard = ENV_LOCK.lock().unwrap();
        let prev = std::env::var_os("SALINHA_DISABLE_HW_ACCEL");
        std::env::set_var("SALINHA_DISABLE_HW_ACCEL", "1");

        let enc_res = H264Encoder::new(800_000, 30);
        let dec_res = H264Decoder::new();

        match prev {
            Some(v) => std::env::set_var("SALINHA_DISABLE_HW_ACCEL", v),
            None => std::env::remove_var("SALINHA_DISABLE_HW_ACCEL"),
        }

        let mut encoder = enc_res.unwrap();
        let mut decoder = dec_res.unwrap();
        assert!(!encoder.is_hardware_accelerated());
        assert!(!decoder.is_hardware_accelerated());

        let i420 = make_synthetic_i420(320, 180, 0);
        let encoded = encoder.encode_i420(&i420, 0).unwrap().unwrap();
        assert!(encoded.is_keyframe);
        let decoded = decoder.decode_annex_b(&encoded.data, 0).unwrap().unwrap();
        assert_eq!((decoded.width, decoded.height), (320, 180));
    }

    #[test]
    fn h264_falls_back_to_openh264_when_runtime_override_disabled() {
        let _guard = ENV_LOCK.lock().unwrap();
        let prev = is_hw_accel_disabled();
        set_hw_accel_disabled(true);
        assert!(is_hw_accel_disabled());

        let enc_res = H264Encoder::new(800_000, 30);
        let dec_res = H264Decoder::new();

        set_hw_accel_disabled(prev);

        let encoder = enc_res.unwrap();
        let decoder = dec_res.unwrap();
        assert!(!encoder.is_hardware_accelerated());
        assert!(!decoder.is_hardware_accelerated());
    }
}
