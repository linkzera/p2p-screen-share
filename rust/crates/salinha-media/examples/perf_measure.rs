//! Medições headless de decode H.264 e custo de conversão para textura egui.
//! `cargo run --release --locked -p salinha-media --example perf_measure`

use std::hint::black_box;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use salinha_media::types::{rgba_to_i420_scaled, I420Buffer};
use salinha_media::{list_video_sources, H264Decoder, H264Encoder};

fn bench<F: FnMut()>(name: &str, warmup: u32, iterations: u32, mut f: F) -> f64 {
    for _ in 0..warmup {
        f();
    }
    let start = Instant::now();
    for _ in 0..iterations {
        f();
    }
    let elapsed = start.elapsed();
    let per_op_ms = elapsed.as_secs_f64() * 1000.0 / f64::from(iterations);
    println!(
        "{name}: {per_op_ms:.4} ms/op ({iterations} iters, total {:.2} ms)",
        elapsed.as_secs_f64() * 1000.0
    );
    per_op_ms
}

/// Mesmo trabalho que `ColorImage::from_rgba_unmultiplied` (alpha opaco).
fn rgba_to_color32_pixels(rgba: &[u8]) -> Vec<u32> {
    let mut out = Vec::with_capacity(rgba.len() / 4);
    for px in rgba.chunks_exact(4) {
        let [r, g, b, a] = [px[0], px[1], px[2], px[3]];
        let a_f = a as f32 / 255.0;
        let unmul = |c: u8| {
            if a == 255 {
                c
            } else if a == 0 {
                0
            } else {
                ((c as f32 / a_f).min(255.0)) as u8
            }
        };
        let color = u32::from_le_bytes([unmul(r), unmul(g), unmul(b), a]);
        out.push(color);
    }
    out
}

fn make_synthetic_i420(w: u32, h: u32, shift: u32) -> I420Buffer {
    let mut rgba = vec![0_u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            rgba[idx] = (((x + shift) * 255) / w.max(1)) as u8;
            rgba[idx + 1] = (((y + shift) * 255) / h.max(1)) as u8;
            rgba[idx + 2] = 180;
            rgba[idx + 3] = 255;
        }
    }
    let mut i420 = I420Buffer::default();
    rgba_to_i420_scaled(&rgba, w, h, w, h, &mut i420).expect("i420");
    i420
}

fn h264_payload(w: u32, h: u32, frames: u32) -> Vec<Vec<u8>> {
    let i420 = make_synthetic_i420(w, h, 0);
    let mut encoder = H264Encoder::new(2_500_000, 30).expect("encoder");
    let mut packets = Vec::new();
    for i in 0..frames {
        if let Some(enc) = encoder
            .encode_i420(&i420, u64::from(i) * 33)
            .expect("encode")
        {
            packets.push(enc.data);
        }
    }
    assert!(!packets.is_empty());
    packets
}

/// Espelha o custo de clonar metadados de peers no snapshot da UI (sem mutex dos frames).
#[derive(Clone)]
struct PeerMeta {
    peer_id: String,
    display_name: String,
    frame_slot: Arc<Mutex<()>>,
}

#[derive(Clone)]
struct SnapshotMeta {
    room_code: Option<String>,
    display_name: String,
    peers: Vec<PeerMeta>,
}

fn main() {
    println!("=== perf_measure salinha-media (headless) ===\n");

    let t0 = Instant::now();
    let _ = list_video_sources().unwrap_or_default();
    println!(
        "startup_list_video_sources: {:.2} ms",
        t0.elapsed().as_secs_f64() * 1000.0
    );

    for (w, h) in [(1280_u32, 720_u32), (1920, 1080)] {
        let packets = h264_payload(w, h, 8);
        let mut decoder = H264Decoder::new().expect("decoder");
        let mut rgba = Vec::new();
        bench(&format!("h264_decode_cycle_{w}x{h}"), 3, 100, || {
            for pkt in &packets {
                black_box(decoder.decode_into(pkt, &mut rgba).expect("decode"));
            }
        });

        if let Some((dw, dh)) = decoder.decode_into(&packets[0], &mut rgba).unwrap() {
            rgba.resize((dw * dh * 4) as usize, 255);
        }
        let color_pixels = rgba_to_color32_pixels(&rgba);
        bench(
            &format!("ui_rgba_to_color32_pixels_{w}x{h}"),
            3,
            150,
            || {
                black_box(rgba_to_color32_pixels(&rgba));
            },
        );
        bench(
            &format!("ui_texture_pixels_clone_{w}x{h}"),
            3,
            150,
            || {
                black_box(color_pixels.clone());
            },
        );
    }

    let snap = SnapshotMeta {
        room_code: Some("ABCD12".into()),
        display_name: "Bench User".into(),
        peers: (0..12)
            .map(|i| PeerMeta {
                peer_id: format!("peer-{i}"),
                display_name: format!("Participante {i}"),
                frame_slot: Arc::new(Mutex::new(())),
            })
            .collect(),
    };
    let arc = Arc::new(Mutex::new(snap));
    bench("snapshot_full_clone_12_peers", 10, 3000, || {
        black_box(arc.lock().unwrap().clone());
    });
    bench("snapshot_lock_peek_room_code_12_peers", 10, 3000, || {
        black_box(
            arc.lock()
                .unwrap()
                .room_code
                .as_deref()
                .unwrap_or("")
                .to_owned(),
        );
    });

    println!("\nDone.");
}
