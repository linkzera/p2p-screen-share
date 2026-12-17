use eframe::egui::Color32;

/// Preenche `out` com os pixels RGBA8 (1:1) já no formato da textura egui.
/// Reusa a capacidade de `out` — quem chama fica com o buffer entre frames
/// em vez de alocar um `Vec<Color32>` novo por frame.
pub(crate) fn fill_color32_pixels(rgba: &[u8], out: &mut Vec<Color32>) {
    debug_assert_eq!(rgba.len() % 4, 0);
    out.clear();
    out.extend(
        rgba.as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| Color32::from_rgba_unmultiplied(chunk[0], chunk[1], chunk[2], chunk[3])),
    );
}

/// Igual a [`fill_color32_pixels`], mas amostrando (nearest-neighbor) de
/// `src_w`x`src_h` para `dst_w`x`dst_h`. Usado no preview local: converte só
/// os pixels do tamanho do encode/tile, não o frame nativo da captura.
pub(crate) fn fill_color32_pixels_scaled(
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    out: &mut Vec<Color32>,
) {
    let (sw, sh) = (src_w as usize, src_h as usize);
    let (dw, dh) = (dst_w as usize, dst_h as usize);
    out.clear();
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || rgba.len() < sw * sh * 4 {
        return;
    }
    out.reserve(dw * dh);
    for dy in 0..dh {
        let sy = (dy * sh) / dh;
        let row = &rgba[sy * sw * 4..(sy + 1) * sw * 4];
        for dx in 0..dw {
            let sx = (dx * sw) / dw;
            let p = sx * 4;
            out.push(Color32::from_rgba_unmultiplied(
                row[p],
                row[p + 1],
                row[p + 2],
                row[p + 3],
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_pixels_converts_rgba_in_order() {
        let rgba = [255_u8, 0, 0, 255, 0, 0, 255, 255];
        let mut out = vec![Color32::TRANSPARENT];
        fill_color32_pixels(&rgba, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].to_array(), [255, 0, 0, 255]);
        assert_eq!(out[1].to_array(), [0, 0, 255, 255]);
    }

    #[test]
    fn fill_pixels_scaled_downsamples_and_reuses_buffer() {
        // 4x1: apenas os samples x=0 e x=2 entram no destino 2x1.
        let rgba: [u8; 16] = [
            10, 0, 0, 255, //
            20, 0, 0, 255, //
            30, 0, 0, 255, //
            40, 0, 0, 255,
        ];
        let mut out = Vec::with_capacity(64);
        fill_color32_pixels_scaled(&rgba, 4, 1, 2, 1, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].to_array()[0], 10);
        assert_eq!(out[1].to_array()[0], 30);
        assert!(out.capacity() >= 64, "capacidade deve ser reaproveitada");
    }

    #[test]
    fn fill_pixels_scaled_rejects_truncated_source() {
        let mut out = vec![Color32::WHITE];
        fill_color32_pixels_scaled(&[0_u8; 4], 4, 4, 2, 2, &mut out);
        assert!(out.is_empty());
    }
}
