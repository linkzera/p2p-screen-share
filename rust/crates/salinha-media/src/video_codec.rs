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

pub struct H264Encoder {
    encoder: Encoder,
    bitrate_bps: u32,
    max_fps: u32,
}

impl H264Encoder {
    pub fn new(bitrate_bps: u32, max_fps: u32) -> Result<Self, MediaError> {
        let encoder = build_encoder(bitrate_bps, max_fps)?;
        Ok(Self {
            encoder,
            bitrate_bps,
            max_fps,
        })
    }

    pub fn set_target_bitrate(&mut self, bitrate_bps: u32) -> Result<(), MediaError> {
        let diff = self.bitrate_bps.abs_diff(bitrate_bps);
        if diff <= self.bitrate_bps / 7 {
            return Ok(());
        }
        self.encoder = build_encoder(bitrate_bps, self.max_fps)?;
        self.bitrate_bps = bitrate_bps;
        Ok(())
    }

    pub fn force_keyframe(&mut self) {
        self.encoder.force_intra_frame();
    }

    pub fn encode_i420(
        &mut self,
        i420: &I420Buffer,
        timestamp_ms: u64,
    ) -> Result<Option<EncodedH264Frame>, MediaError> {
        let ts = Timestamp::from_millis(timestamp_ms);
        let bitstream = self
            .encoder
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
        .usage_type(UsageType::CameraVideoRealTime)
        .complexity(Complexity::Low)
        .num_threads(threads)
        .sps_pps_strategy(SpsPpsStrategy::ConstantId)
        .intra_frame_period(IntraFramePeriod::from_num_frames(fps * 4))
        .skip_frames(false)
        .vui(VuiConfig::srgb())
        .debug(false);

    Encoder::with_api_config(OpenH264API::from_source(), config)
        .map_err(|e| MediaError::VideoCodec(format!("Falha ao inicializar OpenH264 encoder: {e}")))
}

pub struct H264Decoder {
    decoder: Decoder,
    rgba_scratch: Vec<u8>,
}

impl H264Decoder {
    pub fn new() -> Result<Self, MediaError> {
        let decoder = Decoder::new().map_err(|e| {
            MediaError::VideoCodec(format!("Falha ao inicializar OpenH264 decoder: {e}"))
        })?;
        Ok(Self {
            decoder,
            rgba_scratch: Vec::new(),
        })
    }

    /// Decodes an H.264 Annex-B frame directly into `out_rgba` without extra buffer clones.
    pub fn decode_into(
        &mut self,
        annex_b: &[u8],
        out_rgba: &mut Vec<u8>,
    ) -> Result<Option<(u32, u32)>, MediaError> {
        let mut latest_dims: Option<(u32, u32)> = None;

        for nal in nal_units(annex_b) {
            if let Ok(Some(yuv)) = self.decoder.decode(nal) {
                let (w, h) = yuv.dimensions();
                if w > 0 && h > 0 {
                    let needed = w * h * 4;
                    if out_rgba.len() != needed {
                        out_rgba.resize(needed, 255);
                    }
                    yuv.write_rgba8(out_rgba);
                    latest_dims = Some((w as u32, h as u32));
                }
            }
        }

        Ok(latest_dims)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::rgba_to_i420_scaled;

    #[test]
    fn h264_round_trip_encodes_and_decodes_synthetic_frame() {
        let w = 320_u32;
        let h = 180_u32;
        let mut rgba = vec![0_u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                rgba[idx] = ((x * 255) / w) as u8;
                rgba[idx + 1] = ((y * 255) / h) as u8;
                rgba[idx + 2] = 180;
                rgba[idx + 3] = 255;
            }
        }

        let mut i420 = I420Buffer::default();
        rgba_to_i420_scaled(&rgba, w, h, w, h, &mut i420).unwrap();

        let mut encoder = H264Encoder::new(800_000, 30).unwrap();
        let mut decoder = H264Decoder::new().unwrap();

        let mut decoded = None;
        for frame_idx in 0..3_u64 {
            let encoded = encoder
                .encode_i420(&i420, frame_idx * 33)
                .unwrap()
                .expect("encoded h264 frame");
            assert!(!encoded.data.is_empty());
            if let Some(frame) = decoder
                .decode_annex_b(&encoded.data, frame_idx * 33_333)
                .unwrap()
            {
                decoded = Some(frame);
            }
        }

        let frame = decoded.expect("decoded video frame");
        assert_eq!(frame.width, w);
        assert_eq!(frame.height, h);
        assert_eq!(frame.data.len(), (w * h * 4) as usize);
    }
}
