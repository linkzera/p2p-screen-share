#[cfg(target_os = "linux")]
use crate::capture::CaptureHandle;
use crate::types::MediaError;
#[cfg(target_os = "linux")]
use crate::types::VideoSource;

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
pub fn list_sources() -> Result<Vec<VideoSource>, MediaError> {
    Ok(Vec::new())
}

#[cfg(target_os = "linux")]
pub fn start_capture() -> Result<CaptureHandle, MediaError> {
    Err(map_portal_error(PortalErrorKind::PortalUnavailable(
        "integração ashpd/pipewire pendente de atualização do Cargo.lock".into(),
    )))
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
