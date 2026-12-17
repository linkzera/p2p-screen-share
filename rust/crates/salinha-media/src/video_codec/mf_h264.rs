use std::cell::Cell;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows::core::{Interface, GUID};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_Base, CODECAPI_AVEncCommonMeanBitRate,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, ICodecAPI, IMF2DBuffer,
    IMFActivate, IMFMediaBuffer, IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFTransform,
    METransformHaveOutput, METransformNeedInput, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFMediaType_Video, MFSampleExtension_CleanPoint, MFShutdown, MFStartup,
    MFTEnumEx, MFT_ENUM_HARDWARE_URL_Attribute, MFVideoFormat_H264, MFVideoFormat_IYUV,
    MFVideoFormat_NV12, MFVideoInterlace_Progressive, MFSTARTUP_NOSOCKET,
    MFT_CATEGORY_VIDEO_DECODER, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_ASYNCMFT,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_INFO,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MF_EVENT_FLAG_NO_WAIT,
    MF_E_NO_EVENTS_AVAILABLE, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_LOW_LATENCY, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC,
    MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED,
};
use windows::Win32::System::Variant::VARIANT;

use crate::types::{I420Buffer, MediaError};
use crate::video_codec::EncodedH264Frame;

const MFSTARTUP_NOSOCKET_U32: u32 = MFSTARTUP_NOSOCKET;

fn mf_err(ctx: &str, e: windows::core::Error) -> MediaError {
    MediaError::VideoCodec(format!("{ctx}: {e}"))
}

thread_local! {
    static COM_INIT_GUARD: ComThreadGuard = ComThreadGuard::new();
}

struct ComThreadGuard {
    should_uninit: Cell<bool>,
}

impl ComThreadGuard {
    fn new() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let should_uninit = hr == S_OK || hr == S_FALSE;
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            tracing::debug!("CoInitializeEx retornou {:?} na thread de codec", hr);
        }
        Self {
            should_uninit: Cell::new(should_uninit),
        }
    }
}

impl Drop for ComThreadGuard {
    fn drop(&mut self) {
        if self.should_uninit.get() {
            unsafe { CoUninitialize() };
        }
    }
}

fn ensure_com_initialized() {
    COM_INIT_GUARD.with(|_| {});
}

struct MfSession {
    started: bool,
}

impl MfSession {
    fn new() -> Result<Self, MediaError> {
        ensure_com_initialized();
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET_U32) }
            .map_err(|e| MediaError::VideoCodec(format!("MFStartup falhou: {e}")))?;
        Ok(Self { started: true })
    }
}

impl Drop for MfSession {
    fn drop(&mut self) {
        if self.started {
            let _ = unsafe { MFShutdown() };
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PixelFormat {
    Nv12,
    Iyuv,
}

struct MftInstance {
    transform: IMFTransform,
    event_gen: Option<IMFMediaEventGenerator>,
    is_async: bool,
    pending_need_input: u32,
    pending_have_output: u32,
    provides_samples: bool,
}

unsafe impl Send for MftInstance {}

impl MftInstance {
    fn from_activate(activate: &IMFActivate) -> Result<Self, MediaError> {
        let transform: IMFTransform = unsafe { activate.ActivateObject() }
            .map_err(|e| MediaError::VideoCodec(format!("ActivateObject MFT falhou: {e}")))?;

        let is_async = unsafe {
            transform
                .GetAttributes()
                .ok()
                .and_then(|attrs| attrs.GetUINT32(&MF_TRANSFORM_ASYNC).ok())
                .unwrap_or(0)
                != 0
        };

        let event_gen = if is_async {
            if let Ok(attrs) = unsafe { transform.GetAttributes() } {
                unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }.map_err(|e| {
                    MediaError::VideoCodec(format!("MF_TRANSFORM_ASYNC_UNLOCK falhou: {e}"))
                })?;
            }
            Some(transform.cast::<IMFMediaEventGenerator>().map_err(|e| {
                MediaError::VideoCodec(format!("IMFMediaEventGenerator cast falhou: {e}"))
            })?)
        } else {
            None
        };

        Ok(Self {
            transform,
            event_gen,
            is_async,
            pending_need_input: 0,
            pending_have_output: 0,
            provides_samples: false,
        })
    }

    fn update_output_stream_info(&mut self) {
        let info: MFT_OUTPUT_STREAM_INFO =
            unsafe { self.transform.GetOutputStreamInfo(0) }.unwrap_or_default();
        self.provides_samples = (info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
    }

    fn start_streaming(&self) -> Result<(), MediaError> {
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| MediaError::VideoCodec(format!("BEGIN_STREAMING falhou: {e}")))?;
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|e| MediaError::VideoCodec(format!("START_OF_STREAM falhou: {e}")))?;
        }
        Ok(())
    }

    fn end_streaming(&self) {
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
    }
}

fn find_hardware_mft(
    category: GUID,
    input_type: Option<MFT_REGISTER_TYPE_INFO>,
    output_type: Option<MFT_REGISTER_TYPE_INFO>,
) -> Result<MftInstance, MediaError> {
    let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
    let mut activates_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count: u32 = 0;

    unsafe {
        MFTEnumEx(
            category,
            flags,
            input_type.as_ref().map(|t| t as *const _),
            output_type.as_ref().map(|t| t as *const _),
            &mut activates_ptr,
            &mut count,
        )
    }
    .map_err(|e| MediaError::VideoCodec(format!("MFTEnumEx falhou: {e}")))?;

    let mut result = Err(MediaError::VideoCodec(
        "Nenhum MFT de hardware H.264 encontrado".to_string(),
    ));

    if !activates_ptr.is_null() && count > 0 {
        let slice = unsafe { std::slice::from_raw_parts(activates_ptr, count as usize) };
        for activate_opt in slice {
            let Some(activate) = activate_opt.as_ref() else {
                continue;
            };
            // Garante que é realmente um MFT de hardware (possui atributo HARDWARE_URL).
            let is_hw =
                unsafe { activate.GetStringLength(&MFT_ENUM_HARDWARE_URL_Attribute) }.is_ok();
            if !is_hw {
                continue;
            }
            if let Ok(instance) = MftInstance::from_activate(activate) {
                result = Ok(instance);
                break;
            }
        }
        // Libera as referências e o array alocado pelo COM.
        unsafe {
            for idx in 0..(count as usize) {
                std::ptr::drop_in_place(activates_ptr.add(idx));
            }
            CoTaskMemFree(Some(activates_ptr as *const c_void));
        }
    }

    result
}

fn pack_u32_pair(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | (low as u64)
}

fn unpack_u32_pair(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, (packed & 0xFFFF_FFFF) as u32)
}

fn create_sample_from_slice(
    data: &[u8],
    time_100ns: i64,
    duration_100ns: i64,
) -> Result<IMFSample, MediaError> {
    let sample = unsafe { MFCreateSample() }
        .map_err(|e| MediaError::VideoCodec(format!("MFCreateSample falhou: {e}")))?;
    let buffer = unsafe { MFCreateMemoryBuffer(data.len() as u32) }
        .map_err(|e| MediaError::VideoCodec(format!("MFCreateMemoryBuffer falhou: {e}")))?;

    let mut dst_ptr: *mut u8 = std::ptr::null_mut();
    unsafe { buffer.Lock(&mut dst_ptr, None, None) }
        .map_err(|e| MediaError::VideoCodec(format!("IMFMediaBuffer::Lock falhou: {e}")))?;
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), dst_ptr, data.len());
        let _ = buffer.Unlock();
        buffer
            .SetCurrentLength(data.len() as u32)
            .map_err(|e| MediaError::VideoCodec(format!("SetCurrentLength falhou: {e}")))?;
        sample
            .AddBuffer(&buffer)
            .map_err(|e| MediaError::VideoCodec(format!("AddBuffer falhou: {e}")))?;
        let _ = sample.SetSampleTime(time_100ns);
        let _ = sample.SetSampleDuration(duration_100ns);
    }

    Ok(sample)
}

fn create_output_sample(min_size: u32) -> Result<IMFSample, MediaError> {
    let sample = unsafe { MFCreateSample() }
        .map_err(|e| MediaError::VideoCodec(format!("MFCreateSample output falhou: {e}")))?;
    let buffer = unsafe { MFCreateMemoryBuffer(min_size.max(64 * 1024)) }
        .map_err(|e| MediaError::VideoCodec(format!("MFCreateMemoryBuffer output falhou: {e}")))?;
    unsafe {
        sample
            .AddBuffer(&buffer)
            .map_err(|e| MediaError::VideoCodec(format!("AddBuffer output falhou: {e}")))?;
    }
    Ok(sample)
}

pub struct MfH264Encoder {
    _session: MfSession,
    mft: MftInstance,
    codec_api: Option<ICodecAPI>,
    bitrate_bps: u32,
    max_fps: u32,
    configured_dims: Option<(u32, u32)>,
    input_format: PixelFormat,
    pending_keyframe: bool,
    nv12_scratch: Vec<u8>,
}

unsafe impl Send for MfH264Encoder {}

impl MfH264Encoder {
    pub fn new(bitrate_bps: u32, max_fps: u32) -> Result<Self, MediaError> {
        let session = MfSession::new()?;
        let output_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let mft = find_hardware_mft(MFT_CATEGORY_VIDEO_ENCODER, None, Some(output_info))?;
        let codec_api = mft.transform.cast::<ICodecAPI>().ok();

        Ok(Self {
            _session: session,
            mft,
            codec_api,
            bitrate_bps: bitrate_bps.max(200_000),
            max_fps: max_fps.max(1),
            configured_dims: None,
            input_format: PixelFormat::Nv12,
            pending_keyframe: false,
            nv12_scratch: Vec::new(),
        })
    }

    pub fn set_target_bitrate(&mut self, bitrate_bps: u32) -> Result<(), MediaError> {
        let target = bitrate_bps.max(200_000);
        let diff = self.bitrate_bps.abs_diff(target);
        if diff <= self.bitrate_bps / 7 {
            return Ok(());
        }
        self.bitrate_bps = target;
        if let Some(api) = &self.codec_api {
            let val = VARIANT::from(target);
            if let Err(err) = unsafe { api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &val) } {
                tracing::debug!(
                    "ICodecAPI bitrate live update falhou ({err}); mantendo próximo frame"
                );
            }
        }
        Ok(())
    }

    pub fn force_keyframe(&mut self) {
        self.pending_keyframe = true;
    }

    pub fn encode_i420(
        &mut self,
        i420: &I420Buffer,
        timestamp_ms: u64,
    ) -> Result<Option<EncodedH264Frame>, MediaError> {
        let w = i420.width as u32;
        let h = i420.height as u32;
        if w < 2 || h < 2 {
            return Err(MediaError::VideoCodec(
                "Dimensões I420 inválidas para codificação MF".to_string(),
            ));
        }

        if self.configured_dims != Some((w, h)) {
            if self.configured_dims.is_some() {
                self.recreate_mft()?;
            }
            self.configure_for_dimensions(w, h)?;
        }

        if self.pending_keyframe {
            if let Some(api) = &self.codec_api {
                let val = VARIANT::from(1_u32);
                let _ = unsafe { api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &val) };
            }
            self.pending_keyframe = false;
        }

        let input_bytes = match self.input_format {
            PixelFormat::Iyuv => {
                let total = i420.y.len() + i420.u.len() + i420.v.len();
                self.nv12_scratch.resize(total, 0);
                let y_len = i420.y.len();
                let u_len = i420.u.len();
                self.nv12_scratch[..y_len].copy_from_slice(&i420.y);
                self.nv12_scratch[y_len..y_len + u_len].copy_from_slice(&i420.u);
                self.nv12_scratch[y_len + u_len..].copy_from_slice(&i420.v);
                &self.nv12_scratch
            }
            PixelFormat::Nv12 => {
                i420_to_nv12(i420, &mut self.nv12_scratch);
                &self.nv12_scratch
            }
        };

        let time_100ns = (timestamp_ms as i64).saturating_mul(10_000);
        let duration_100ns = (10_000_000_i64) / (self.max_fps as i64);
        let sample = create_sample_from_slice(input_bytes, time_100ns, duration_100ns)?;

        self.feed_input(&sample)?;
        self.drain_encoder_output()
    }

    fn recreate_mft(&mut self) -> Result<(), MediaError> {
        self.mft.end_streaming();
        let output_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let mft = find_hardware_mft(MFT_CATEGORY_VIDEO_ENCODER, None, Some(output_info))?;
        self.codec_api = mft.transform.cast::<ICodecAPI>().ok();
        self.mft = mft;
        self.configured_dims = None;
        Ok(())
    }

    fn configure_for_dimensions(&mut self, w: u32, h: u32) -> Result<(), MediaError> {
        // 1. Configura tipo de saída H.264 primeiro (requisito padrão do MF para encoders).
        let out_type: IMFMediaType = unsafe { MFCreateMediaType() }
            .map_err(|e| MediaError::VideoCodec(format!("MFCreateMediaType out falhou: {e}")))?;
        unsafe {
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| mf_err("SetGUID out major", e))?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| mf_err("SetGUID out subtype", e))?;
            out_type
                .SetUINT32(&MF_MT_AVG_BITRATE, self.bitrate_bps)
                .map_err(|e| mf_err("SetUINT32 bitrate", e))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(w, h))
                .map_err(|e| mf_err("SetUINT64 frame size", e))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(self.max_fps, 1))
                .map_err(|e| mf_err("SetUINT64 frame rate", e))?;
            out_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| mf_err("SetUINT32 interlace", e))?;
            out_type
                .SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)
                .map_err(|e| mf_err("SetUINT32 profile", e))?;
            self.mft
                .transform
                .SetOutputType(0, &out_type, 0)
                .map_err(|e| mf_err("SetOutputType H264 falhou", e))?;
        }

        // 2. Descobre formato de entrada suportado (IYUV ou NV12).
        let mut chosen_subtype = None;
        for idx in 0..16_u32 {
            let Ok(avail) = (unsafe { self.mft.transform.GetInputAvailableType(0, idx) }) else {
                break;
            };
            if let Ok(sub) = unsafe { avail.GetGUID(&MF_MT_SUBTYPE) } {
                if sub == MFVideoFormat_IYUV {
                    chosen_subtype = Some((PixelFormat::Iyuv, MFVideoFormat_IYUV));
                    break;
                }
                if sub == MFVideoFormat_NV12 && chosen_subtype.is_none() {
                    chosen_subtype = Some((PixelFormat::Nv12, MFVideoFormat_NV12));
                }
            }
        }
        let (pix_fmt, sub_guid) = chosen_subtype.unwrap_or((PixelFormat::Nv12, MFVideoFormat_NV12));
        self.input_format = pix_fmt;

        let in_type: IMFMediaType = unsafe { MFCreateMediaType() }
            .map_err(|e| MediaError::VideoCodec(format!("MFCreateMediaType in falhou: {e}")))?;
        unsafe {
            in_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| mf_err("SetGUID in major", e))?;
            in_type
                .SetGUID(&MF_MT_SUBTYPE, &sub_guid)
                .map_err(|e| mf_err("SetGUID in subtype", e))?;
            in_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(w, h))
                .map_err(|e| mf_err("SetUINT64 in frame size", e))?;
            in_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(self.max_fps, 1))
                .map_err(|e| mf_err("SetUINT64 in frame rate", e))?;
            in_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| mf_err("SetUINT32 in interlace", e))?;
            self.mft
                .transform
                .SetInputType(0, &in_type, 0)
                .map_err(|e| mf_err("SetInputType YUV falhou", e))?;
        }

        // 3. Configura baixa latência, CBR e GOP via ICodecAPI (best-effort).
        if let Some(api) = &self.codec_api {
            let _ = unsafe { api.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(true)) };
            let _ = unsafe {
                api.SetValue(
                    &CODECAPI_AVEncCommonRateControlMode,
                    &VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32),
                )
            };
            let _ = unsafe {
                api.SetValue(
                    &CODECAPI_AVEncCommonMeanBitRate,
                    &VARIANT::from(self.bitrate_bps),
                )
            };
            let _ = unsafe {
                api.SetValue(&CODECAPI_AVEncMPVGOPSize, &VARIANT::from(self.max_fps * 4))
            };
        }

        self.mft.update_output_stream_info();
        self.mft.start_streaming()?;
        self.configured_dims = Some((w, h));
        Ok(())
    }

    fn feed_input(&mut self, sample: &IMFSample) -> Result<(), MediaError> {
        if self.mft.is_async {
            let deadline = Instant::now() + Duration::from_millis(200);
            while self.mft.pending_need_input == 0 {
                if Instant::now() >= deadline {
                    return Err(MediaError::VideoCodec(
                        "Timeout aguardando METransformNeedInput no encoder MF".to_string(),
                    ));
                }
                let Some(event_gen) = &self.mft.event_gen else {
                    break;
                };
                match unsafe { event_gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                    Ok(ev) => {
                        let ev_type = unsafe { ev.GetType() }.unwrap_or(0);
                        if ev_type == METransformNeedInput.0 as u32 {
                            self.mft.pending_need_input += 1;
                        } else if ev_type == METransformHaveOutput.0 as u32 {
                            self.mft.pending_have_output += 1;
                        }
                    }
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => {
                        return Err(MediaError::VideoCodec(format!(
                            "GetEvent encoder falhou: {e}"
                        )));
                    }
                }
            }
            self.mft.pending_need_input = self.mft.pending_need_input.saturating_sub(1);
        }

        unsafe { self.mft.transform.ProcessInput(0, sample, 0) }
            .map_err(|e| MediaError::VideoCodec(format!("ProcessInput encoder falhou: {e}")))?;
        Ok(())
    }

    fn drain_encoder_output(&mut self) -> Result<Option<EncodedH264Frame>, MediaError> {
        let mut out_data = Vec::new();
        let mut is_keyframe = false;

        if self.mft.is_async {
            if self.mft.pending_have_output > 0 {
                self.mft.pending_have_output -= 1;
                if let Some((bytes, kf)) = self.pull_one_output()? {
                    is_keyframe |= kf;
                    out_data.extend_from_slice(&bytes);
                }
            } else {
                let deadline = Instant::now() + Duration::from_millis(40);
                while let Some(event_gen) = &self.mft.event_gen {
                    match unsafe { event_gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                        Ok(ev) => {
                            let ev_type = unsafe { ev.GetType() }.unwrap_or(0);
                            if ev_type == METransformNeedInput.0 as u32 {
                                self.mft.pending_need_input += 1;
                            } else if ev_type == METransformHaveOutput.0 as u32 {
                                if let Some((bytes, kf)) = self.pull_one_output()? {
                                    is_keyframe |= kf;
                                    out_data.extend_from_slice(&bytes);
                                }
                                break;
                            }
                        }
                        Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                            if Instant::now() >= deadline {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(e) => {
                            return Err(MediaError::VideoCodec(format!(
                                "GetEvent output encoder falhou: {e}"
                            )));
                        }
                    }
                }
            }
        } else {
            while let Some((bytes, kf)) = self.pull_one_output()? {
                is_keyframe |= kf;
                out_data.extend_from_slice(&bytes);
            }
        }

        if out_data.is_empty() {
            return Ok(None);
        }
        if !is_keyframe {
            is_keyframe = annex_b_has_idr(&out_data);
        }
        Ok(Some(EncodedH264Frame {
            is_keyframe,
            data: out_data,
        }))
    }

    fn pull_one_output(&self) -> Result<Option<(Vec<u8>, bool)>, MediaError> {
        let sample_holder = if self.mft.provides_samples {
            None
        } else {
            Some(create_output_sample(512 * 1024)?)
        };
        let mut out_buf = MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: std::mem::ManuallyDrop::new(sample_holder),
            dwStatus: 0,
            pEvents: std::mem::ManuallyDrop::new(None),
        };
        let mut status = 0_u32;
        let res = unsafe {
            self.mft
                .transform
                .ProcessOutput(0, std::slice::from_mut(&mut out_buf), &mut status)
        };

        // Garante liberação do pSample e pEvents mesmo em erro.
        let sample_out = unsafe { std::mem::ManuallyDrop::take(&mut out_buf.pSample) };
        let _events_out = unsafe { std::mem::ManuallyDrop::take(&mut out_buf.pEvents) };

        match res {
            Ok(()) => {
                let Some(sample) = sample_out else {
                    return Ok(None);
                };
                let kf =
                    unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0;
                let buf: IMFMediaBuffer =
                    unsafe { sample.ConvertToContiguousBuffer() }.map_err(|e| {
                        MediaError::VideoCodec(format!("ConvertToContiguousBuffer falhou: {e}"))
                    })?;
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut cur_len: u32 = 0;
                unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }.map_err(|e| {
                    MediaError::VideoCodec(format!("Lock output encoder falhou: {e}"))
                })?;
                let bytes = if !ptr.is_null() && cur_len > 0 {
                    unsafe { std::slice::from_raw_parts(ptr, cur_len as usize) }.to_vec()
                } else {
                    Vec::new()
                };
                unsafe {
                    let _ = buf.Unlock();
                }
                Ok(Some((bytes, kf)))
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(None),
            Err(e) => Err(MediaError::VideoCodec(format!(
                "ProcessOutput encoder falhou: {e}"
            ))),
        }
    }
}

impl Drop for MfH264Encoder {
    fn drop(&mut self) {
        self.mft.end_streaming();
    }
}

pub struct MfH264Decoder {
    _session: MfSession,
    mft: MftInstance,
    output_format: PixelFormat,
    width: u32,
    height: u32,
    stride: u32,
}

unsafe impl Send for MfH264Decoder {}

impl MfH264Decoder {
    pub fn new() -> Result<Self, MediaError> {
        let session = MfSession::new()?;
        let input_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let mut mft = find_hardware_mft(MFT_CATEGORY_VIDEO_DECODER, Some(input_info), None)?;

        if let Ok(attrs) = unsafe { mft.transform.GetAttributes() } {
            let _ = unsafe { attrs.SetUINT32(&MF_LOW_LATENCY, 1) };
        }

        let in_type: IMFMediaType = unsafe { MFCreateMediaType() }
            .map_err(|e| MediaError::VideoCodec(format!("MFCreateMediaType dec in falhou: {e}")))?;
        unsafe {
            in_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| mf_err("SetGUID dec in major", e))?;
            in_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| mf_err("SetGUID dec in subtype", e))?;
            in_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| mf_err("SetUINT32 dec in interlace", e))?;
            mft.transform
                .SetInputType(0, &in_type, 0)
                .map_err(|e| mf_err("SetInputType dec H264 falhou", e))?;
        }

        let (output_format, width, height, stride) = select_decoder_output_type(&mft.transform)?;
        mft.update_output_stream_info();
        mft.start_streaming()?;

        Ok(Self {
            _session: session,
            mft,
            output_format,
            width,
            height,
            stride,
        })
    }

    pub fn decode_into(
        &mut self,
        annex_b: &[u8],
        out_rgba: &mut Vec<u8>,
    ) -> Result<Option<(u32, u32)>, MediaError> {
        if annex_b.is_empty() {
            return Ok(None);
        }

        let sample = create_sample_from_slice(annex_b, 0, 0)?;
        self.feed_input(&sample)?;
        self.drain_decoder_output(out_rgba)
    }

    fn feed_input(&mut self, sample: &IMFSample) -> Result<(), MediaError> {
        if self.mft.is_async {
            let deadline = Instant::now() + Duration::from_millis(200);
            while self.mft.pending_need_input == 0 {
                if Instant::now() >= deadline {
                    return Err(MediaError::VideoCodec(
                        "Timeout aguardando METransformNeedInput no decoder MF".to_string(),
                    ));
                }
                let Some(event_gen) = &self.mft.event_gen else {
                    break;
                };
                match unsafe { event_gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                    Ok(ev) => {
                        let ev_type = unsafe { ev.GetType() }.unwrap_or(0);
                        if ev_type == METransformNeedInput.0 as u32 {
                            self.mft.pending_need_input += 1;
                        } else if ev_type == METransformHaveOutput.0 as u32 {
                            self.mft.pending_have_output += 1;
                        }
                    }
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => {
                        return Err(MediaError::VideoCodec(format!(
                            "GetEvent decoder falhou: {e}"
                        )));
                    }
                }
            }
            self.mft.pending_need_input = self.mft.pending_need_input.saturating_sub(1);
        }

        unsafe { self.mft.transform.ProcessInput(0, sample, 0) }
            .map_err(|e| MediaError::VideoCodec(format!("ProcessInput decoder falhou: {e}")))?;
        Ok(())
    }

    fn drain_decoder_output(
        &mut self,
        out_rgba: &mut Vec<u8>,
    ) -> Result<Option<(u32, u32)>, MediaError> {
        let mut latest_dims: Option<(u32, u32)> = None;

        if self.mft.is_async {
            if self.mft.pending_have_output > 0 {
                self.mft.pending_have_output -= 1;
                if let Some(dims) = self.pull_one_decoded_frame(out_rgba)? {
                    latest_dims = Some(dims);
                }
            } else {
                let deadline = Instant::now() + Duration::from_millis(40);
                while let Some(event_gen) = &self.mft.event_gen {
                    match unsafe { event_gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                        Ok(ev) => {
                            let ev_type = unsafe { ev.GetType() }.unwrap_or(0);
                            if ev_type == METransformNeedInput.0 as u32 {
                                self.mft.pending_need_input += 1;
                            } else if ev_type == METransformHaveOutput.0 as u32 {
                                if let Some(dims) = self.pull_one_decoded_frame(out_rgba)? {
                                    latest_dims = Some(dims);
                                }
                                break;
                            }
                        }
                        Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                            if Instant::now() >= deadline {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(e) => {
                            return Err(MediaError::VideoCodec(format!(
                                "GetEvent output decoder falhou: {e}"
                            )));
                        }
                    }
                }
            }
        } else {
            while let Some(dims) = self.pull_one_decoded_frame(out_rgba)? {
                latest_dims = Some(dims);
            }
        }

        Ok(latest_dims)
    }

    fn pull_one_decoded_frame(
        &mut self,
        out_rgba: &mut Vec<u8>,
    ) -> Result<Option<(u32, u32)>, MediaError> {
        for _attempt in 0..2 {
            let sample_holder = if self.mft.provides_samples {
                None
            } else {
                let buf_bytes = (self.width.max(1920) * self.height.max(1080) * 3) / 2;
                Some(create_output_sample(buf_bytes)?)
            };
            let mut out_buf = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(sample_holder),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            };
            let mut status = 0_u32;
            let res = unsafe {
                self.mft
                    .transform
                    .ProcessOutput(0, std::slice::from_mut(&mut out_buf), &mut status)
            };

            let sample_out = unsafe { std::mem::ManuallyDrop::take(&mut out_buf.pSample) };
            let _events_out = unsafe { std::mem::ManuallyDrop::take(&mut out_buf.pEvents) };

            match res {
                Ok(()) => {
                    let Some(sample) = sample_out else {
                        return Ok(None);
                    };
                    if self.width == 0 || self.height == 0 {
                        if let Ok(cur_type) = unsafe { self.mft.transform.GetOutputCurrentType(0) }
                        {
                            if let Ok(sz) = unsafe { cur_type.GetUINT64(&MF_MT_FRAME_SIZE) } {
                                let (w, h) = unpack_u32_pair(sz);
                                self.width = w;
                                self.height = h;
                                self.stride = unsafe { cur_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
                                    .unwrap_or(w);
                            }
                        }
                    }
                    let (w, h) = (self.width, self.height);
                    if w == 0 || h == 0 {
                        return Ok(None);
                    }
                    let buf: IMFMediaBuffer = unsafe { sample.ConvertToContiguousBuffer() }
                        .map_err(|e| {
                            MediaError::VideoCodec(format!(
                                "ConvertToContiguousBuffer dec falhou: {e}"
                            ))
                        })?;
                    self.copy_decoded_buffer_to_rgba(&buf, w, h, out_rgba)?;
                    return Ok(Some((w, h)));
                }
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let (fmt, w, h, stride) = select_decoder_output_type(&self.mft.transform)?;
                    self.output_format = fmt;
                    self.width = w;
                    self.height = h;
                    self.stride = stride;
                    self.mft.update_output_stream_info();
                    continue;
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) => {
                    return Err(MediaError::VideoCodec(format!(
                        "ProcessOutput decoder falhou: {e}"
                    )));
                }
            }
        }
        Ok(None)
    }

    fn copy_decoded_buffer_to_rgba(
        &self,
        buf: &IMFMediaBuffer,
        w: u32,
        h: u32,
        out_rgba: &mut Vec<u8>,
    ) -> Result<(), MediaError> {
        if let Ok(buf2d) = buf.cast::<IMF2DBuffer>() {
            let mut scanline0: *mut u8 = std::ptr::null_mut();
            let mut pitch: i32 = 0;
            if unsafe { buf2d.Lock2D(&mut scanline0, &mut pitch) }.is_ok() {
                let stride = pitch.unsigned_abs().max(w) as usize;
                let min_len = stride * (h as usize) * 3 / 2;
                let data = unsafe { std::slice::from_raw_parts(scanline0, min_len) };
                match self.output_format {
                    PixelFormat::Nv12 => {
                        nv12_to_rgba(data, w as usize, h as usize, stride, out_rgba)
                    }
                    PixelFormat::Iyuv => {
                        iyuv_to_rgba(data, w as usize, h as usize, stride, out_rgba)
                    }
                }
                unsafe {
                    let _ = buf2d.Unlock2D();
                }
                return Ok(());
            }
        }

        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut cur_len: u32 = 0;
        unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }
            .map_err(|e| MediaError::VideoCodec(format!("Lock dec buffer falhou: {e}")))?;
        let stride = self.stride.max(w) as usize;
        let data = if !ptr.is_null() && cur_len > 0 {
            unsafe { std::slice::from_raw_parts(ptr, cur_len as usize) }
        } else {
            &[]
        };
        match self.output_format {
            PixelFormat::Nv12 => nv12_to_rgba(data, w as usize, h as usize, stride, out_rgba),
            PixelFormat::Iyuv => iyuv_to_rgba(data, w as usize, h as usize, stride, out_rgba),
        }
        unsafe {
            let _ = buf.Unlock();
        }
        Ok(())
    }
}

impl Drop for MfH264Decoder {
    fn drop(&mut self) {
        self.mft.end_streaming();
    }
}

fn select_decoder_output_type(
    transform: &IMFTransform,
) -> Result<(PixelFormat, u32, u32, u32), MediaError> {
    let mut chosen: Option<(PixelFormat, IMFMediaType)> = None;
    for idx in 0..16_u32 {
        let Ok(avail) = (unsafe { transform.GetOutputAvailableType(0, idx) }) else {
            break;
        };
        if let Ok(sub) = unsafe { avail.GetGUID(&MF_MT_SUBTYPE) } {
            if sub == MFVideoFormat_NV12 {
                chosen = Some((PixelFormat::Nv12, avail));
                break;
            }
            if sub == MFVideoFormat_IYUV && chosen.is_none() {
                chosen = Some((PixelFormat::Iyuv, avail));
            }
        }
    }

    let (fmt, media_type) = chosen.ok_or_else(|| {
        MediaError::VideoCodec("Decoder MF não oferece saída NV12 ou IYUV".to_string())
    })?;
    unsafe { transform.SetOutputType(0, &media_type, 0) }
        .map_err(|e| MediaError::VideoCodec(format!("SetOutputType dec falhou: {e}")))?;

    let (w, h) = unsafe { media_type.GetUINT64(&MF_MT_FRAME_SIZE) }
        .map(unpack_u32_pair)
        .unwrap_or((0, 0));
    let stride = unsafe { media_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) }.unwrap_or(w);
    Ok((fmt, w, h, stride))
}

fn i420_to_nv12(i420: &I420Buffer, out: &mut Vec<u8>) {
    let y_len = i420.y.len();
    let uv_len = i420.u.len().min(i420.v.len());
    out.resize(y_len + uv_len * 2, 0);
    out[..y_len].copy_from_slice(&i420.y);
    let uv_dst = &mut out[y_len..];
    for (dst, (&u, &v)) in uv_dst
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(i420.u[..uv_len].iter().zip(&i420.v[..uv_len]))
    {
        dst[0] = u;
        dst[1] = v;
    }
}

#[inline]
fn write_yuv_pixel_rgba(y_raw: u8, u_raw: u8, v_raw: u8, dst: &mut [u8]) {
    let y_val = i32::from(y_raw) - 16;
    let u_val = i32::from(u_raw) - 128;
    let v_val = i32::from(v_raw) - 128;
    let c = 298 * y_val;
    dst[0] = ((c + 409 * v_val + 128) >> 8).clamp(0, 255) as u8;
    dst[1] = ((c - 100 * u_val - 208 * v_val + 128) >> 8).clamp(0, 255) as u8;
    dst[2] = ((c + 516 * u_val + 128) >> 8).clamp(0, 255) as u8;
    dst[3] = 255;
}

fn nv12_to_rgba(nv12: &[u8], w: usize, h: usize, stride: usize, out_rgba: &mut Vec<u8>) {
    let y_plane_size = stride * h;
    if nv12.len() < y_plane_size + stride * (h / 2) {
        return;
    }
    let needed = w * h * 4;
    if out_rgba.len() != needed {
        out_rgba.resize(needed, 255);
    }
    let y_plane = &nv12[..y_plane_size];
    let uv_plane = &nv12[y_plane_size..];

    for y in 0..h {
        let y_row = &y_plane[y * stride..y * stride + w];
        let uv_row = &uv_plane[(y / 2) * stride..(y / 2) * stride + w];
        let rgba_row = &mut out_rgba[y * w * 4..(y + 1) * w * 4];
        for (x, &y_px) in y_row.iter().enumerate() {
            let uv_idx = x & !1;
            let uv_idx_v = (uv_idx + 1).min(w.saturating_sub(1));
            write_yuv_pixel_rgba(
                y_px,
                uv_row[uv_idx],
                uv_row[uv_idx_v],
                &mut rgba_row[x * 4..x * 4 + 4],
            );
        }
    }
}

fn iyuv_to_rgba(iyuv: &[u8], w: usize, h: usize, stride: usize, out_rgba: &mut Vec<u8>) {
    let uv_stride = stride / 2;
    let y_size = stride * h;
    let uv_size = uv_stride * (h / 2);
    if iyuv.len() < y_size + uv_size * 2 {
        return;
    }
    let needed = w * h * 4;
    if out_rgba.len() != needed {
        out_rgba.resize(needed, 255);
    }
    let y_plane = &iyuv[..y_size];
    let u_plane = &iyuv[y_size..y_size + uv_size];
    let v_plane = &iyuv[y_size + uv_size..y_size + uv_size * 2];

    for y in 0..h {
        let y_row = &y_plane[y * stride..y * stride + w];
        let u_row = &u_plane[(y / 2) * uv_stride..];
        let v_row = &v_plane[(y / 2) * uv_stride..];
        let rgba_row = &mut out_rgba[y * w * 4..(y + 1) * w * 4];
        for (x, &y_px) in y_row.iter().enumerate() {
            write_yuv_pixel_rgba(
                y_px,
                u_row[x / 2],
                v_row[x / 2],
                &mut rgba_row[x * 4..x * 4 + 4],
            );
        }
    }
}

fn annex_b_has_idr(annex_b: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < annex_b.len() {
        let start_len = if annex_b[i..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if annex_b[i..].starts_with(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };
        let nal_idx = i + start_len;
        if nal_idx < annex_b.len() {
            let nal_type = annex_b[nal_idx] & 0x1F;
            if nal_type == 5 {
                return true;
            }
        }
        i = nal_idx;
    }
    false
}
