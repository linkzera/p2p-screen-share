use openh264::formats::YUVSource;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MediaError {
    #[error("Erro de codec de vídeo: {0}")]
    VideoCodec(String),
    #[error("Erro de codec de áudio: {0}")]
    AudioCodec(String),
    #[error("Erro de captura de tela: {0}")]
    Capture(String),
    #[error("Erro de áudio do sistema: {0}")]
    AudioIo(String),
    #[error("Fonte de vídeo não encontrada: {0}")]
    SourceNotFound(String),
    #[error("Recurso não suportado nesta plataforma: {0}")]
    UnsupportedPlatform(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceKind {
    Monitor,
    Window,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoSource {
    pub id: String,
    pub name: String,
    pub kind: SourceKind,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppAudioSource {
    pub pid: u32,
    pub app_name: String,
    pub binary: Option<String>,
    pub hwnds: Vec<usize>,
    pub has_audio: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AudioCaptureMode {
    #[default]
    System,
    App(u32),
    None,
}

#[derive(Debug, Clone)]
pub struct RawRgbaFrame {
    pub width: u32,
    pub height: u32,
    pub timestamp_us: u64,
    pub data: Vec<u8>,
}

/// Miniatura RGBA reduzida de uma fonte de vídeo (picker), no máximo do tamanho pedido.
#[derive(Debug, Clone)]
pub struct SourceThumbnail {
    pub source_id: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Reusable planar I420 buffer implementing [`openh264::formats::YUVSource`] with zero
/// per-frame allocations once sized.
#[derive(Debug, Default, Clone)]
pub struct I420Buffer {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    x_map: Vec<usize>,
    last_sw: usize,
    last_dw: usize,
}

// A conversão roda sequencial na thread dedicada de captura/encode: o
// trabalho é amostrado só nos pixels de destino (no máximo 1080p), então
// paralelizar com rayon só espalhava rajadas por todos os cores a cada
// frame — exatamente a contenção que travava o jogo sendo transmitido.

impl I420Buffer {
    pub fn ensure_size(&mut self, width: usize, height: usize) {
        let w = (width & !1).max(2);
        let h = (height & !1).max(2);
        if self.width == w && self.height == h {
            return;
        }
        self.width = w;
        self.height = h;
        let y_len = w * h;
        let uv_len = (w / 2) * (h / 2);
        self.y.resize(y_len, 0);
        self.u.resize(uv_len, 128);
        self.v.resize(uv_len, 128);
    }

    fn ensure_x_map(&mut self, sw: usize, dw: usize) {
        if self.last_sw == sw && self.last_dw == dw && self.x_map.len() == dw {
            return;
        }
        self.x_map.clear();
        self.x_map.extend((0..dw).map(|x| (x * sw) / dw));
        self.last_sw = sw;
        self.last_dw = dw;
    }
}

impl YUVSource for I420Buffer {
    fn dimensions_i32(&self) -> (i32, i32) {
        (self.width as i32, self.height as i32)
    }

    fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn strides(&self) -> (usize, usize, usize) {
        (self.width, self.width / 2, self.width / 2)
    }

    fn strides_i32(&self) -> (i32, i32, i32) {
        let w = self.width as i32;
        (w, w / 2, w / 2)
    }

    fn y(&self) -> &[u8] {
        &self.y
    }

    fn u(&self) -> &[u8] {
        &self.u
    }

    fn v(&self) -> &[u8] {
        &self.v
    }
}

/// Scales `(src_w, src_h)` down to fit within `(max_w, max_h)` while keeping aspect ratio
/// and even dimensions required by I420.
pub fn fit_even_dimensions(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 {
        return (2, 2);
    }
    if src_w <= max_w && src_h <= max_h {
        let w = (src_w & !1).max(2);
        let h = (src_h & !1).max(2);
        return (w, h);
    }
    let scale_x = max_w as f64 / src_w as f64;
    let scale_y = max_h as f64 / src_h as f64;
    let scale = scale_x.min(scale_y);
    let w = (((src_w as f64 * scale).round() as u32) & !1).max(2);
    let h = (((src_h as f64 * scale).round() as u32) & !1).max(2);
    (w, h)
}

/// Converts packed RGBA8 (`src_w * src_h * 4`) to planar I420 (`dst_w` x `dst_h`, even)
/// using fixed-point BT.601 math and nearest-neighbor scaling into a reusable [`I420Buffer`].
pub fn rgba_to_i420_scaled(
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    out: &mut I420Buffer,
) -> Result<(), MediaError> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let expected = sw.saturating_mul(sh).saturating_mul(4);
    if sw == 0 || sh == 0 || src_rgba.len() < expected {
        return Err(MediaError::VideoCodec(format!(
            "Buffer RGBA inválido: esperado {expected} bytes para {src_w}x{src_h}, obtido {}",
            src_rgba.len()
        )));
    }

    let dw = ((dst_w as usize) & !1).max(2);
    let dh = ((dst_h as usize) & !1).max(2);
    out.ensure_size(dw, dh);
    out.ensure_x_map(sw, dw);

    let uv_w = dw / 2;
    let I420Buffer {
        y: y_plane,
        u: u_plane,
        v: v_plane,
        x_map,
        ..
    } = out;

    let row_pairs = y_plane
        .chunks_exact_mut(dw * 2)
        .zip(u_plane.chunks_exact_mut(uv_w))
        .zip(v_plane.chunks_exact_mut(uv_w))
        .enumerate();

    for (pair_idx, ((y_pair, u_row), v_row)) in row_pairs {
        let dy0 = pair_idx * 2;
        let dy1 = dy0 + 1;
        let sy0 = (dy0 * sh) / dh;
        let sy1 = (dy1 * sh) / dh;
        let src_row0 = &src_rgba[sy0 * sw * 4..(sy0 + 1) * sw * 4];
        let src_row1 = &src_rgba[sy1 * sw * 4..(sy1 + 1) * sw * 4];
        let (y_row0, y_row1) = y_pair.split_at_mut(dw);

        for (dx, &sx) in x_map.iter().enumerate() {
            let p0 = sx * 4;
            let r0 = i32::from(src_row0[p0]);
            let g0 = i32::from(src_row0[p0 + 1]);
            let b0 = i32::from(src_row0[p0 + 2]);
            y_row0[dx] = (((66 * r0 + 129 * g0 + 25 * b0 + 128) >> 8) + 16).clamp(0, 255) as u8;

            if (dx & 1) == 0 {
                let u_val = ((-38 * r0 - 74 * g0 + 112 * b0 + 128) >> 8) + 128;
                let v_val = ((112 * r0 - 94 * g0 - 18 * b0 + 128) >> 8) + 128;
                let uv_idx = dx / 2;
                u_row[uv_idx] = u_val.clamp(0, 255) as u8;
                v_row[uv_idx] = v_val.clamp(0, 255) as u8;
            }

            let p1 = sx * 4;
            let r1 = i32::from(src_row1[p1]);
            let g1 = i32::from(src_row1[p1 + 1]);
            let b1 = i32::from(src_row1[p1 + 2]);
            y_row1[dx] = (((66 * r1 + 129 * g1 + 25 * b1 + 128) >> 8) + 16).clamp(0, 255) as u8;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_even_dimensions_preserving_aspect() {
        assert_eq!(fit_even_dimensions(3840, 2160, 1920, 1080), (1920, 1080));
        assert_eq!(fit_even_dimensions(1920, 1080, 1280, 720), (1280, 720));
        assert_eq!(fit_even_dimensions(1281, 721, 1920, 1080), (1280, 720));
    }

    #[test]
    fn converts_known_pixels_to_expected_i420_values() {
        // 2x2: vermelho, verde / azul, branco (RGBA opaco).
        let rgba: [u8; 16] = [
            255, 0, 0, 255, //
            0, 255, 0, 255, //
            0, 0, 255, 255, //
            255, 255, 255, 255,
        ];
        let mut i420 = I420Buffer::default();
        rgba_to_i420_scaled(&rgba, 2, 2, 2, 2, &mut i420).unwrap();
        assert_eq!(i420.y(), &[82, 144, 41, 235]);
        assert_eq!(i420.u(), &[90]);
        assert_eq!(i420.v(), &[240]);
    }

    #[test]
    fn converts_and_downscales_rgba_to_i420() {
        let src_w = 1920;
        let src_h = 1080;
        let rgba = vec![120_u8; (src_w * src_h * 4) as usize];
        let mut i420 = I420Buffer::default();
        rgba_to_i420_scaled(&rgba, src_w, src_h, 1280, 720, &mut i420).unwrap();
        assert_eq!(i420.dimensions(), (1280, 720));
        assert_eq!(i420.y().len(), 1280 * 720);
        assert_eq!(i420.u().len(), 640 * 360);
        assert_eq!(i420.v().len(), 640 * 360);
    }
}
