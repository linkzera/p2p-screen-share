#[cfg(not(target_os = "windows"))]
use std::sync::mpsc::SyncSender;

#[cfg(not(target_os = "windows"))]
use crate::types::MediaError;

#[cfg(not(target_os = "windows"))]
pub struct ProcessAudioCapture;

#[cfg(not(target_os = "windows"))]
impl ProcessAudioCapture {
    pub fn start(target_pid: u32, _frame_tx: SyncSender<Vec<f32>>) -> Result<Self, MediaError> {
        if target_pid == 0 {
            return Err(MediaError::AudioIo(
                "PID inválido (0) para captura de áudio por aplicativo".into(),
            ));
        }
        Err(MediaError::UnsupportedPlatform(
            "Captura de áudio isolada por aplicativo só é suportada no Windows".into(),
        ))
    }

    pub fn start_with_mode(
        target_pid: u32,
        _include_tree: bool,
        _frame_tx: SyncSender<Vec<f32>>,
    ) -> Result<Self, MediaError> {
        if target_pid == 0 {
            return Err(MediaError::AudioIo(
                "PID inválido (0) para captura de áudio por aplicativo".into(),
            ));
        }
        Err(MediaError::UnsupportedPlatform(
            "Captura de áudio isolada por aplicativo só é suportada no Windows".into(),
        ))
    }
}

#[cfg(target_os = "windows")]
mod win {
    use std::collections::VecDeque;
    use std::mem::ManuallyDrop;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::SyncSender;
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread::{self, JoinHandle};

    use windows::Win32::Foundation::{E_FAIL, E_POINTER, WAIT_EVENT, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::{
        ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
        IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
        IAudioCaptureClient, IAudioClient, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
        AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
        AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
        AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        WAVEFORMATEX, WAVE_FORMAT_PCM,
    };
    use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
    use windows::Win32::System::Com::StructuredStorage::{
        PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
    };
    use windows::Win32::System::Com::{IAgileObject, IAgileObject_Impl, BLOB};
    use windows::Win32::System::Threading::WaitForMultipleObjects;
    use windows::Win32::System::Variant::VT_BLOB;
    use windows_core::{ComObject, Interface, HRESULT};

    use super::super::win_common::{ComInitGuard, SafeEventHandle};
    use crate::audio_codec::{OPUS_CHANNELS, OPUS_FRAME_SAMPLES, OPUS_SAMPLE_RATE};
    use crate::audio_io::push_captured_samples;
    use crate::types::MediaError;

    struct SendAudioClient(IAudioClient);

    // Safety: The worker thread initializes COM with COINIT_MULTITHREADED, so the
    // process-loopback IAudioClient is MTA-agile and safe to transfer to the worker thread.
    unsafe impl Send for SendAudioClient {}
    unsafe impl Sync for SendAudioClient {}

    #[windows_core::implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
    struct ActivationHandler {
        result: Mutex<(Option<SendAudioClient>, HRESULT)>,
        activate_event: Arc<SafeEventHandle>,
    }

    impl IAgileObject_Impl for ActivationHandler_Impl {}

    impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationHandler_Impl {
        fn ActivateCompleted(
            &self,
            activateoperation: windows_core::Ref<'_, IActivateAudioInterfaceAsyncOperation>,
        ) -> windows_core::Result<()> {
            let mut client_opt = None;
            let out_hr;

            if let Some(op) = activateoperation.as_ref() {
                let mut activate_hr = E_FAIL;
                let mut unknown: Option<windows_core::IUnknown> = None;
                match unsafe { op.GetActivateResult(&mut activate_hr, &mut unknown) } {
                    Ok(()) => {
                        if activate_hr.is_ok() {
                            if let Some(unk) = unknown {
                                match unk.cast::<IAudioClient>() {
                                    Ok(client) => {
                                        client_opt = Some(SendAudioClient(client));
                                        out_hr = activate_hr;
                                    }
                                    Err(err) => {
                                        out_hr = err.code();
                                    }
                                }
                            } else {
                                out_hr = E_FAIL;
                            }
                        } else {
                            out_hr = activate_hr;
                        }
                    }
                    Err(err) => {
                        out_hr = err.code();
                    }
                }
            } else {
                out_hr = E_POINTER;
            }

            if let Ok(mut guard) = self.result.lock() {
                *guard = (client_opt, out_hr);
            }
            self.activate_event.signal();
            Ok(())
        }
    }

    /// Captures audio from a specific Windows process tree via WASAPI process loopback and
    /// emits 20 ms 48 kHz stereo `f32` frames.
    pub struct ProcessAudioCapture {
        stop_flag: Arc<AtomicBool>,
        stop_event: Arc<SafeEventHandle>,
        thread: Option<JoinHandle<()>>,
    }

    impl ProcessAudioCapture {
        pub fn start(target_pid: u32, frame_tx: SyncSender<Vec<f32>>) -> Result<Self, MediaError> {
            Self::start_with_mode(target_pid, true, frame_tx)
        }

        /// Inicia loopback WASAPI por processo. `include_tree = true` captura a
        /// árvore do PID alvo (modo app isolado); `false` captura tudo EXCETO a
        /// árvore do PID (fast path do áudio de sistema seletivo).
        pub fn start_with_mode(
            target_pid: u32,
            include_tree: bool,
            frame_tx: SyncSender<Vec<f32>>,
        ) -> Result<Self, MediaError> {
            if target_pid == 0 {
                return Err(MediaError::AudioIo(
                    "PID inválido (0) para captura de áudio por aplicativo".into(),
                ));
            }

            let stop_flag = Arc::new(AtomicBool::new(false));
            let stop_event = Arc::new(SafeEventHandle::new(true, false)?);
            let (startup_tx, startup_rx) = mpsc::sync_channel::<Result<(), MediaError>>(1);

            let worker_stop_flag = Arc::clone(&stop_flag);
            let worker_stop_event = Arc::clone(&stop_event);

            let thread = thread::Builder::new()
                .name("salinha-wasapi-proc".into())
                .spawn(move || {
                    run_process_loopback_worker(
                        target_pid,
                        include_tree,
                        frame_tx,
                        worker_stop_flag,
                        worker_stop_event,
                        startup_tx,
                    );
                })
                .map_err(|e| MediaError::AudioIo(format!("Falha ao iniciar thread WASAPI: {e}")))?;

            match startup_rx.recv() {
                Ok(Ok(())) => Ok(Self {
                    stop_flag,
                    stop_event,
                    thread: Some(thread),
                }),
                Ok(Err(err)) => {
                    stop_flag.store(true, Ordering::SeqCst);
                    stop_event.signal();
                    let _ = thread.join();
                    Err(err)
                }
                Err(_) => {
                    stop_flag.store(true, Ordering::SeqCst);
                    stop_event.signal();
                    let _ = thread.join();
                    Err(MediaError::AudioIo(
                        "Thread de captura WASAPI encerrou durante a inicialização".into(),
                    ))
                }
            }
        }
    }

    impl Drop for ProcessAudioCapture {
        fn drop(&mut self) {
            self.stop_flag.store(true, Ordering::SeqCst);
            self.stop_event.signal();
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn run_process_loopback_worker(
        target_pid: u32,
        include_tree: bool,
        frame_tx: SyncSender<Vec<f32>>,
        stop_flag: Arc<AtomicBool>,
        stop_event: Arc<SafeEventHandle>,
        startup_tx: mpsc::SyncSender<Result<(), MediaError>>,
    ) {
        let _com = ComInitGuard::init_multithreaded();

        let activate_event = match SafeEventHandle::new(true, false) {
            Ok(ev) => Arc::new(ev),
            Err(err) => {
                let _ = startup_tx.send(Err(err));
                return;
            }
        };
        let sample_event = match SafeEventHandle::new(false, false) {
            Ok(ev) => ev,
            Err(err) => {
                let _ = startup_tx.send(Err(err));
                return;
            }
        };

        let handler_obj = ComObject::new(ActivationHandler {
            result: Mutex::new((None, E_FAIL)),
            activate_event: Arc::clone(&activate_event),
        });
        let handler_iface: IActivateAudioInterfaceCompletionHandler = handler_obj.to_interface();

        let mut activation_params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: target_pid,
                    ProcessLoopbackMode: if include_tree {
                        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
                    } else {
                        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
                    },
                },
            },
        };

        // Wrapped in ManuallyDrop so Drop never invokes PropVariantClear/CoTaskMemFree on stack memory.
        let propvariant = ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_BLOB,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 {
                        blob: BLOB {
                            cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                            pBlobData: (&mut activation_params
                                as *mut AUDIOCLIENT_ACTIVATION_PARAMS)
                                .cast::<u8>(),
                        },
                    },
                }),
            },
        });

        let async_op = match unsafe {
            ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some(&*propvariant),
                &handler_iface,
            )
        } {
            Ok(op) => op,
            Err(err) => {
                let _ = startup_tx.send(Err(MediaError::AudioIo(format!(
                    "ActivateAudioInterfaceAsync falhou para PID {target_pid}: {err}"
                ))));
                return;
            }
        };

        let activate_handles = [activate_event.as_handle(), stop_event.as_handle()];
        let wait_res = unsafe { WaitForMultipleObjects(&activate_handles, false, 10_000) };
        drop(async_op);

        if wait_res != WAIT_OBJECT_0 {
            let msg = if wait_res == WAIT_EVENT(WAIT_OBJECT_0.0 + 1) {
                "Ativação WASAPI cancelada".to_owned()
            } else {
                format!("Timeout ao ativar loopback WASAPI para PID {target_pid}")
            };
            let _ = startup_tx.send(Err(MediaError::AudioIo(msg)));
            return;
        }

        let (audio_client_opt, activate_hr) = match handler_obj.get().result.lock() {
            Ok(mut guard) => (guard.0.take().map(|s| s.0), guard.1),
            Err(_) => (None, E_FAIL),
        };

        let Some(audio_client) = audio_client_opt else {
            let _ = startup_tx.send(Err(MediaError::AudioIo(format!(
                "Falha na ativação WASAPI para PID {target_pid} (hr=0x{:08x})",
                activate_hr.0 as u32
            ))));
            return;
        };
        if activate_hr.is_err() {
            let _ = startup_tx.send(Err(MediaError::AudioIo(format!(
                "Ativação WASAPI retornou erro para PID {target_pid} (hr=0x{:08x})",
                activate_hr.0 as u32
            ))));
            return;
        }

        const SAMPLE_RATE: u32 = OPUS_SAMPLE_RATE;
        const CHANNELS: u16 = OPUS_CHANNELS as u16;
        const BUFFER_DURATION_100NS: i64 = 200_000; // 20 ms

        let float_format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
            nChannels: CHANNELS,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * u32::from(CHANNELS * 4),
            nBlockAlign: CHANNELS * 4,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let pcm16_format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: CHANNELS,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * u32::from(CHANNELS * 2),
            nBlockAlign: CHANNELS * 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };

        let base_flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
        let convert_flags = base_flags
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

        let mut is_int16_fallback = false;
        let mut init_res = unsafe {
            audio_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                base_flags,
                BUFFER_DURATION_100NS,
                0,
                &float_format,
                None,
            )
        };
        if init_res.is_err() {
            init_res = unsafe {
                audio_client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    convert_flags,
                    BUFFER_DURATION_100NS,
                    0,
                    &float_format,
                    None,
                )
            };
        }
        if init_res.is_err() {
            init_res = unsafe {
                audio_client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    convert_flags,
                    BUFFER_DURATION_100NS,
                    0,
                    &pcm16_format,
                    None,
                )
            };
            is_int16_fallback = init_res.is_ok();
        }

        if let Err(err) = init_res {
            let _ = startup_tx.send(Err(MediaError::AudioIo(format!(
                "IAudioClient::Initialize falhou para PID {target_pid}: {err}"
            ))));
            return;
        }

        if let Err(err) = unsafe { audio_client.SetEventHandle(sample_event.as_handle()) } {
            let _ = startup_tx.send(Err(MediaError::AudioIo(format!(
                "IAudioClient::SetEventHandle falhou: {err}"
            ))));
            return;
        }

        let capture_client: IAudioCaptureClient = match unsafe { audio_client.GetService() } {
            Ok(client) => client,
            Err(err) => {
                let _ = startup_tx.send(Err(MediaError::AudioIo(format!(
                    "Falha ao obter IAudioCaptureClient: {err}"
                ))));
                return;
            }
        };

        if let Err(err) = unsafe { audio_client.Start() } {
            let _ = startup_tx.send(Err(MediaError::AudioIo(format!(
                "IAudioClient::Start falhou: {err}"
            ))));
            return;
        }

        let _ = startup_tx.send(Ok(()));

        let accumulator = Arc::new(Mutex::new(VecDeque::<f32>::with_capacity(
            OPUS_FRAME_SAMPLES * 4,
        )));
        let mut sample_buf = Vec::<f32>::new();
        let loop_handles = [sample_event.as_handle(), stop_event.as_handle()];

        while !stop_flag.load(Ordering::Relaxed) {
            let wait = unsafe { WaitForMultipleObjects(&loop_handles, false, 50) };
            if wait == WAIT_EVENT(WAIT_OBJECT_0.0 + 1) || stop_flag.load(Ordering::Relaxed) {
                break;
            }

            while let Ok(packet_frames) = unsafe { capture_client.GetNextPacketSize() } {
                if packet_frames == 0 {
                    break;
                }

                let mut data: *mut u8 = std::ptr::null_mut();
                let mut num_frames = 0_u32;
                let mut flags = 0_u32;
                let buf_res = unsafe {
                    capture_client.GetBuffer(&mut data, &mut num_frames, &mut flags, None, None)
                };
                if buf_res.is_err() {
                    break;
                }

                let total_samples = (num_frames as usize) * (CHANNELS as usize);
                if total_samples > 0 {
                    if (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || data.is_null() {
                        sample_buf.resize(total_samples, 0.0_f32);
                        sample_buf.fill(0.0_f32);
                    } else if is_int16_fallback {
                        sample_buf.clear();
                        sample_buf.reserve(total_samples);
                        let src = data.cast::<i16>();
                        for i in 0..total_samples {
                            let sample = unsafe { std::ptr::read_unaligned(src.add(i)) };
                            sample_buf.push(f32::from(sample) / 32768.0);
                        }
                    } else {
                        sample_buf.resize(total_samples, 0.0_f32);
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                data,
                                sample_buf.as_mut_ptr().cast::<u8>(),
                                total_samples * std::mem::size_of::<f32>(),
                            );
                        }
                    }
                } else {
                    sample_buf.clear();
                }

                unsafe {
                    let _ = capture_client.ReleaseBuffer(num_frames);
                }

                if !sample_buf.is_empty() {
                    push_captured_samples(
                        &sample_buf,
                        SAMPLE_RATE,
                        CHANNELS as usize,
                        &accumulator,
                        &frame_tx,
                    );
                }
            }
        }

        unsafe {
            let _ = audio_client.Stop();
        }
        drop(capture_client);
        drop(audio_client);
    }
}

#[cfg(target_os = "windows")]
pub use win::ProcessAudioCapture;
