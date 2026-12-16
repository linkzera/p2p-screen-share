use eframe::egui::Color32;

/// OpenH264 entrega RGBA8; `Color32` usa o mesmo layout de bytes (r,g,b,a).
pub(crate) fn rgba_bytes_into_color32_pixels(rgba: Vec<u8>) -> Vec<Color32> {
    debug_assert_eq!(rgba.len() % 4, 0);
    let pixel_len = rgba.len() / 4;
    let cap = rgba.capacity();
    let ptr = rgba.as_ptr();
    std::mem::forget(rgba);
    // SAFETY: Color32 é #[repr(C)] com 4 bytes RGBA; o decoder preenche alpha opaco.
    unsafe { Vec::from_raw_parts(ptr as *mut Color32, pixel_len, cap) }
}

pub(crate) fn color32_pixels_into_rgba_bytes(pixels: Vec<Color32>) -> Vec<u8> {
    let byte_len = pixels.len() * 4;
    let cap = pixels.capacity();
    let ptr = pixels.as_ptr();
    std::mem::forget(pixels);
    unsafe { Vec::from_raw_parts(ptr as *mut u8, byte_len, cap) }
}
