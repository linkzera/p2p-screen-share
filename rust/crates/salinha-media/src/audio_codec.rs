use opus1::{Application, Channels, OpusDecoder, OpusEncoder, SampleRate};

use crate::types::MediaError;

pub const OPUS_SAMPLE_RATE: u32 = 48_000;
pub const OPUS_CHANNELS: usize = 2;
/// 20 ms at 48 kHz per channel.
pub const OPUS_FRAME_SIZE: usize = 960;
/// Total interleaved samples per 20 ms stereo frame.
pub const OPUS_FRAME_SAMPLES: usize = OPUS_FRAME_SIZE * OPUS_CHANNELS;

pub struct OpusAudioEncoder {
    encoder: OpusEncoder,
    packet_buf: [u8; 1500],
}

impl OpusAudioEncoder {
    pub fn new() -> Result<Self, MediaError> {
        let encoder = OpusEncoder::new(SampleRate::Hz48000, Channels::Stereo, Application::Audio)
            .map_err(|e| {
            MediaError::AudioCodec(format!("Falha ao iniciar Opus encoder: {e:?}"))
        })?;
        Ok(Self {
            encoder,
            packet_buf: [0_u8; 1500],
        })
    }

    pub fn encode_frame(&mut self, pcm_interleaved: &[f32]) -> Result<Vec<u8>, MediaError> {
        if pcm_interleaved.len() < OPUS_FRAME_SAMPLES {
            return Err(MediaError::AudioCodec(format!(
                "Frame Opus inválido: esperado {OPUS_FRAME_SAMPLES} amostras, obtido {}",
                pcm_interleaved.len()
            )));
        }
        let len = self
            .encoder
            .encode(
                &pcm_interleaved[..OPUS_FRAME_SAMPLES],
                OPUS_FRAME_SIZE,
                &mut self.packet_buf,
            )
            .map_err(|e| MediaError::AudioCodec(format!("Opus encode falhou: {e:?}")))?;
        Ok(self.packet_buf[..len].to_vec())
    }
}

pub struct OpusAudioDecoder {
    decoder: OpusDecoder,
    pcm_buf: Vec<f32>,
}

impl OpusAudioDecoder {
    pub fn new() -> Result<Self, MediaError> {
        let decoder = OpusDecoder::new(SampleRate::Hz48000, Channels::Stereo)
            .map_err(|e| MediaError::AudioCodec(format!("Falha ao iniciar Opus decoder: {e:?}")))?;
        Ok(Self {
            decoder,
            pcm_buf: vec![0.0_f32; OPUS_FRAME_SAMPLES],
        })
    }

    pub fn decode_packet(&mut self, packet: &[u8]) -> Result<&[f32], MediaError> {
        let decoded_per_channel = self
            .decoder
            .decode(packet, OPUS_FRAME_SIZE, &mut self.pcm_buf)
            .map_err(|e| MediaError::AudioCodec(format!("Opus decode falhou: {e:?}")))?;
        let total = decoded_per_channel.saturating_mul(OPUS_CHANNELS);
        Ok(&self.pcm_buf[..total.min(self.pcm_buf.len())])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_round_trip_encodes_and_decodes_440hz_stereo() {
        let mut encoder = OpusAudioEncoder::new().unwrap();
        let mut decoder = OpusAudioDecoder::new().unwrap();

        let mut pcm = vec![0.0_f32; OPUS_FRAME_SAMPLES];
        for i in 0..OPUS_FRAME_SIZE {
            let t = (i as f32) / (OPUS_SAMPLE_RATE as f32);
            let sample = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.4;
            pcm[i * 2] = sample;
            pcm[i * 2 + 1] = sample;
        }

        // Encode 2 frames so Opus warms up past initial MDCT overlap
        let mut last_energy = 0.0_f32;
        for _ in 0..3 {
            let pkt = encoder.encode_frame(&pcm).unwrap();
            assert!(!pkt.is_empty());
            let decoded = decoder.decode_packet(&pkt).unwrap();
            assert_eq!(decoded.len(), OPUS_FRAME_SAMPLES);
            last_energy = decoded.iter().map(|s| s.abs()).sum();
        }
        assert!(last_energy > 1.0, "decoded signal should not be silent");
    }
}
