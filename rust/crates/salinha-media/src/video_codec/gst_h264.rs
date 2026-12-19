use gstreamer as gst;
use gstreamer::prelude::*;

use crate::types::{I420Buffer, MediaError};

use super::EncodedH264Frame;

const HW_ENCODER_CANDIDATES: &[&str] = &[
    "vah264lpenc",
    "vah264enc",
    "nvh264enc",
    "vulkanh264enc",
    "vaapih264enc",
    "v4l2h264enc",
];

struct ActivePipeline {
    pipeline: gst::Pipeline,
    appsrc: gst::Element,
    encoder: gst::Element,
    appsink: gst::Element,
    width: u32,
    height: u32,
    first_frame: bool,
}

impl Drop for ActivePipeline {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

pub(super) struct GstH264Encoder {
    encoder_name: &'static str,
    bitrate_bps: u32,
    max_fps: u32,
    pending_keyframe: bool,
    active: Option<ActivePipeline>,
}

impl GstH264Encoder {
    pub(super) fn new(bitrate_bps: u32, max_fps: u32) -> Result<Self, MediaError> {
        gst::init().map_err(|e| {
            MediaError::VideoCodec(format!("Falha ao inicializar GStreamer para HW H.264: {e}"))
        })?;

        let encoder_name = find_hw_encoder()?;
        Ok(Self {
            encoder_name,
            bitrate_bps,
            max_fps: max_fps.max(1),
            pending_keyframe: false,
            active: None,
        })
    }

    pub(super) fn encoder_name(&self) -> &'static str {
        self.encoder_name
    }

    pub(super) fn set_target_bitrate(&mut self, bitrate_bps: u32) -> Result<(), MediaError> {
        self.bitrate_bps = bitrate_bps;
        if let Some(active) = &self.active {
            set_encoder_bitrate(&active.encoder, bitrate_bps);
        }
        Ok(())
    }

    pub(super) fn force_keyframe(&mut self) {
        self.pending_keyframe = true;
    }

    pub(super) fn encode_i420(
        &mut self,
        i420: &I420Buffer,
        timestamp_ms: u64,
    ) -> Result<Option<EncodedH264Frame>, MediaError> {
        let width = i420.width as u32;
        let height = i420.height as u32;
        if width == 0 || height == 0 {
            return Err(MediaError::VideoCodec(
                "Dimensões inválidas para encode HW GStreamer".into(),
            ));
        }

        let needs_rebuild = match &self.active {
            Some(active) => active.width != width || active.height != height,
            None => true,
        };
        if needs_rebuild {
            self.active = None;
            let active = build_pipeline(
                self.encoder_name,
                width,
                height,
                self.bitrate_bps,
                self.max_fps,
            )?;
            self.active = Some(active);
        }

        let active = self.active.as_mut().expect("pipeline initialized");

        if self.pending_keyframe {
            send_force_key_unit(&active.appsrc);
            self.pending_keyframe = false;
        }

        let frame_bytes = pack_i420_bytes(i420);
        let mut buffer = gst::Buffer::from_mut_slice(frame_bytes);
        {
            let buf_mut = buffer
                .get_mut()
                .expect("freshly allocated buffer is writable");
            buf_mut.set_pts(gst::ClockTime::from_mseconds(timestamp_ms));
            buf_mut.set_duration(gst::ClockTime::from_nseconds(
                1_000_000_000_u64 / u64::from(self.max_fps.max(1)),
            ));
        }

        let flow = active
            .appsrc
            .emit_by_name::<gst::FlowReturn>("push-buffer", &[&buffer]);
        if flow != gst::FlowReturn::Ok {
            return Err(MediaError::VideoCodec(format!(
                "GStreamer appsrc push-buffer falhou ({}): {flow:?}",
                self.encoder_name
            )));
        }

        let timeout_ns = if active.first_frame {
            1_000_000_000_u64
        } else {
            200_000_000_u64
        };
        let sample = active
            .appsink
            .emit_by_name::<Option<gst::Sample>>("try-pull-sample", &[&timeout_ns]);

        let Some(sample) = sample else {
            if active.first_frame {
                // Check bus for an explicit pipeline error before giving up on the first frame.
                if let Some(bus) = active.pipeline.bus() {
                    while let Some(msg) = bus.pop() {
                        if let gst::MessageView::Error(err) = msg.view() {
                            return Err(MediaError::VideoCodec(format!(
                                "GStreamer HW {} falhou: {} ({:?})",
                                self.encoder_name,
                                err.error(),
                                err.debug()
                            )));
                        }
                    }
                }
            }
            return Ok(None);
        };
        active.first_frame = false;

        let buffer = sample
            .buffer()
            .ok_or_else(|| MediaError::VideoCodec("Sample GStreamer sem buffer".into()))?;
        let map = buffer
            .map_readable()
            .map_err(|e| MediaError::VideoCodec(format!("Falha ao mapear buffer H.264: {e}")))?;
        let data = map.as_slice().to_vec();
        if data.is_empty() {
            return Ok(None);
        }

        let is_keyframe =
            !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT) || has_idr_nal(&data);

        Ok(Some(EncodedH264Frame { is_keyframe, data }))
    }
}

fn find_hw_encoder() -> Result<&'static str, MediaError> {
    for &name in HW_ENCODER_CANDIDATES {
        if gst::ElementFactory::find(name).is_none() {
            continue;
        }
        if name == "vulkanh264enc" && gst::ElementFactory::find("vulkanupload").is_none() {
            continue;
        }
        return Ok(name);
    }
    Err(MediaError::VideoCodec(
        "Nenhum encoder H.264 por hardware GStreamer disponível".into(),
    ))
}

fn set_encoder_bitrate(encoder: &gst::Element, bitrate_bps: u32) {
    let kbps = (bitrate_bps / 1000).max(200);
    if encoder.has_property("bitrate") {
        encoder.set_property_from_str("bitrate", &kbps.to_string());
    }
}

fn configure_encoder(encoder: &gst::Element, bitrate_bps: u32, max_fps: u32) {
    let fps = max_fps.max(1);
    let gop = fps * 2;
    set_encoder_bitrate(encoder, bitrate_bps);
    if encoder.has_property("b-frames") {
        encoder.set_property_from_str("b-frames", "0");
    } else if encoder.has_property("bframes") {
        encoder.set_property_from_str("bframes", "0");
    }
    if encoder.has_property("idr-period") {
        encoder.set_property_from_str("idr-period", &gop.to_string());
    } else if encoder.has_property("key-int-max") {
        encoder.set_property_from_str("key-int-max", &gop.to_string());
    } else if encoder.has_property("gop-size") {
        encoder.set_property_from_str("gop-size", &gop.to_string());
    }
}

fn build_pipeline(
    encoder_name: &'static str,
    width: u32,
    height: u32,
    bitrate_bps: u32,
    max_fps: u32,
) -> Result<ActivePipeline, MediaError> {
    let fps = max_fps.max(1);
    let pipeline = gst::Pipeline::new();

    let src_caps = gst::Caps::builder("video/x-raw")
        .field("format", "I420")
        .field("width", width as i32)
        .field("height", height as i32)
        .field("framerate", gst::Fraction::new(fps as i32, 1))
        .build();
    let appsrc = gst::ElementFactory::make("appsrc")
        .property("caps", &src_caps)
        .property("is-live", true)
        .property("do-timestamp", false)
        .property_from_str("format", "time")
        .build()
        .map_err(|e| MediaError::VideoCodec(format!("appsrc indisponível: {e}")))?;

    let convert = gst::ElementFactory::make("videoconvert")
        .build()
        .map_err(|e| MediaError::VideoCodec(format!("videoconvert indisponível: {e}")))?;
    if convert.has_property("n-threads") {
        convert.set_property("n-threads", 0_u32);
    }

    let encoder = gst::ElementFactory::make(encoder_name)
        .build()
        .map_err(|e| MediaError::VideoCodec(format!("{encoder_name} indisponível: {e}")))?;
    configure_encoder(&encoder, bitrate_bps, fps);

    let parse = gst::ElementFactory::make("h264parse")
        .property("config-interval", -1_i32)
        .build()
        .map_err(|e| MediaError::VideoCodec(format!("h264parse indisponível: {e}")))?;

    let out_caps = gst::Caps::builder("video/x-h264")
        .field("stream-format", "byte-stream")
        .field("alignment", "au")
        .build();
    let out_capsfilter = gst::ElementFactory::make("capsfilter")
        .property("caps", &out_caps)
        .build()
        .map_err(|e| MediaError::VideoCodec(format!("capsfilter saída indisponível: {e}")))?;

    let appsink = gst::ElementFactory::make("appsink")
        .property("sync", false)
        .property("max-buffers", 4_u32)
        .property("drop", false)
        .build()
        .map_err(|e| MediaError::VideoCodec(format!("appsink indisponível: {e}")))?;

    if encoder_name == "vulkanh264enc" {
        let nv12_caps = gst::Caps::builder("video/x-raw")
            .field("format", "NV12")
            .build();
        let nv12_filter = gst::ElementFactory::make("capsfilter")
            .property("caps", &nv12_caps)
            .build()
            .map_err(|e| MediaError::VideoCodec(format!("capsfilter NV12 indisponível: {e}")))?;
        let upload = gst::ElementFactory::make("vulkanupload")
            .build()
            .map_err(|e| MediaError::VideoCodec(format!("vulkanupload indisponível: {e}")))?;

        let elements = [
            &appsrc,
            &convert,
            &nv12_filter,
            &upload,
            &encoder,
            &parse,
            &out_capsfilter,
            &appsink,
        ];
        pipeline
            .add_many(elements)
            .map_err(|e| MediaError::VideoCodec(format!("add_many falhou: {e}")))?;
        gst::Element::link_many(elements).map_err(|e| {
            MediaError::VideoCodec(format!("link_many ({encoder_name}) falhou: {e}"))
        })?;
    } else {
        let elements = [
            &appsrc,
            &convert,
            &encoder,
            &parse,
            &out_capsfilter,
            &appsink,
        ];
        pipeline
            .add_many(elements)
            .map_err(|e| MediaError::VideoCodec(format!("add_many falhou: {e}")))?;
        gst::Element::link_many(elements).map_err(|e| {
            MediaError::VideoCodec(format!("link_many ({encoder_name}) falhou: {e}"))
        })?;
    }

    pipeline.set_state(gst::State::Playing).map_err(|e| {
        MediaError::VideoCodec(format!("Falha ao iniciar pipeline HW {encoder_name}: {e}"))
    })?;

    Ok(ActivePipeline {
        pipeline,
        appsrc,
        encoder,
        appsink,
        width,
        height,
        first_frame: true,
    })
}

fn pack_i420_bytes(i420: &I420Buffer) -> Vec<u8> {
    let mut out = Vec::with_capacity(i420.y.len() + i420.u.len() + i420.v.len());
    out.extend_from_slice(&i420.y);
    out.extend_from_slice(&i420.u);
    out.extend_from_slice(&i420.v);
    out
}

fn send_force_key_unit(appsrc: &gst::Element) {
    let structure = gst::Structure::builder("GstForceKeyUnit")
        .field("all-headers", true)
        .build();
    let event = gst::event::CustomDownstream::new(structure);
    let _ = appsrc.send_event(event);
}

fn has_idr_nal(data: &[u8]) -> bool {
    openh264::nal_units(data).any(|unit| {
        unit.iter()
            .find(|&&b| b != 0 && b != 1)
            .map(|&hdr| (hdr & 0x1F) == 5)
            .unwrap_or(false)
    })
}
