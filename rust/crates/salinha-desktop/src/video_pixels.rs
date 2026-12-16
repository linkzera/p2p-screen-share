use eframe::egui::Color32;

/// Converte buffer RGBA8 do decoder em pixels egui na thread de decode (não na UI).
pub(crate) fn rgba_bytes_into_color32_pixels(rgba: Vec<u8>) -> Vec<Color32> {
    debug_assert_eq!(rgba.len() % 4, 0);
    rgba.chunks_exact(4)
        .map(|chunk| {
            Color32::from_rgba_unmultiplied(chunk[0], chunk[1], chunk[2], chunk[3])
        })
        .collect()
}

/// Recicla buffer RGBA para o próximo `decode_into`.
pub(crate) fn color32_pixels_into_rgba_bytes(pixels: Vec<Color32>) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(pixels.len().saturating_mul(4));
    for p in pixels {
        rgba.extend_from_slice(&p.to_array());
    }
    rgba
}
