use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::mpsc::SyncSender;

use crate::audio_io::SystemAudioCapture;
use crate::excluded_apps::{is_echo_excluded_app, ExcludedAppCandidate};
use crate::selective_system::SelectiveSystemCapture;
use crate::types::{AppAudioSource, AudioCaptureMode, MediaError};

#[cfg(target_os = "windows")]
pub fn supports_app_audio_isolation() -> bool {
    true
}

#[cfg(not(target_os = "windows"))]
pub fn supports_app_audio_isolation() -> bool {
    false
}

/// Lists desktop applications and active audio sessions available for isolated capture.
pub fn list_audio_apps() -> Vec<AppAudioSource> {
    #[cfg(target_os = "windows")]
    {
        win::list_audio_apps_impl()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// Unified audio capture handle supporting system-wide loopback or per-process loopback.
pub enum AudioCapture {
    System(SystemAudioCapture),
    /// Áudio do sistema com exclusão automática de eco (Windows, paridade Electron).
    SystemSelective(SelectiveSystemCapture),
    App(ProcessAudioCapture),
}

impl AudioCapture {
    pub fn start(
        mode: AudioCaptureMode,
        frame_tx: SyncSender<Vec<f32>>,
    ) -> Result<Self, MediaError> {
        match mode {
            AudioCaptureMode::System => {
                #[cfg(target_os = "windows")]
                {
                    match SelectiveSystemCapture::start(frame_tx.clone()) {
                        Ok(cap) => Ok(Self::SystemSelective(cap)),
                        Err(err) => {
                            tracing::warn!(
                                "[audio] captura seletiva indisponível ({err}); usando loopback de endpoint"
                            );
                            SystemAudioCapture::start(frame_tx).map(Self::System)
                        }
                    }
                }
                #[cfg(not(target_os = "windows"))]
                {
                    SystemAudioCapture::start(frame_tx).map(Self::System)
                }
            }
            AudioCaptureMode::App(0) => Err(MediaError::AudioIo(
                "PID inválido (0) para captura de áudio por aplicativo".into(),
            )),
            AudioCaptureMode::App(pid) => ProcessAudioCapture::start(pid, frame_tx).map(Self::App),
            AudioCaptureMode::None => Err(MediaError::AudioIo(
                "Captura de áudio desabilitada (AudioCaptureMode::None)".into(),
            )),
        }
    }
}

#[cfg(target_os = "windows")]
pub use win::ProcessAudioCapture;

#[cfg(target_os = "windows")]
pub(crate) use win::{build_process_snapshot_map, list_active_audio_session_pids, ComInitGuard};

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

pub(crate) fn strip_exe_suffix(name: &str) -> String {
    if name.len() > 4 && name[name.len() - 4..].eq_ignore_ascii_case(".exe") {
        name[..name.len() - 4].to_owned()
    } else {
        name.to_owned()
    }
}

/// Walks parent processes up to 8 levels while the parent shares the same executable name
/// (case-insensitive), collapsing multi-process apps such as browsers into their root PID.
pub(crate) fn resolve_root_same_binary_pid(
    pid: u32,
    snapshot: &HashMap<u32, (u32, String)>,
) -> u32 {
    if pid == 0 {
        return 0;
    }
    let Some((_, child_exe)) = snapshot.get(&pid) else {
        return pid;
    };
    if child_exe.is_empty() {
        return pid;
    }

    let mut root = pid;
    let mut cursor = pid;
    for _ in 0..8 {
        let Some(&(parent_pid, _)) = snapshot.get(&cursor) else {
            break;
        };
        if parent_pid == 0 || parent_pid == cursor || parent_pid == pid {
            break;
        }
        let Some((_, parent_exe)) = snapshot.get(&parent_pid) else {
            break;
        };
        if parent_exe.eq_ignore_ascii_case(child_exe) {
            root = parent_pid;
            cursor = parent_pid;
        } else {
            break;
        }
    }
    root
}

pub(crate) fn collect_ancestor_pids(
    pid: u32,
    snapshot: &HashMap<u32, (u32, String)>,
    max_depth: usize,
) -> HashSet<u32> {
    let mut ancestors = HashSet::new();
    if pid == 0 {
        return ancestors;
    }
    let mut cursor = pid;
    for _ in 0..max_depth {
        let Some(&(parent_pid, _)) = snapshot.get(&cursor) else {
            break;
        };
        if parent_pid == 0 || parent_pid == cursor || ancestors.contains(&parent_pid) {
            break;
        }
        ancestors.insert(parent_pid);
        cursor = parent_pid;
    }
    ancestors
}

pub(crate) fn is_pid_excluded(
    pid: u32,
    self_pid: u32,
    snapshot: &HashMap<u32, (u32, String)>,
    extra_binaries: &HashMap<u32, String>,
) -> bool {
    if pid == 0 || (self_pid != 0 && pid == self_pid) {
        return true;
    }

    let ancestors = collect_ancestor_pids(pid, snapshot, 10);
    let binary = snapshot
        .get(&pid)
        .map(|(_, exe)| exe.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| extra_binaries.get(&pid).map(String::as_str));
    let app_name = binary.map(strip_exe_suffix);

    if is_echo_excluded_app(&ExcludedAppCandidate {
        app_name: app_name.as_deref(),
        binary,
        pid: Some(pid),
        ancestor_pids: Some(&ancestors),
        self_pid: (self_pid != 0).then_some(self_pid),
        ..Default::default()
    }) {
        return true;
    }

    for &anc_pid in &ancestors {
        let anc_bin = snapshot
            .get(&anc_pid)
            .map(|(_, exe)| exe.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| extra_binaries.get(&anc_pid).map(String::as_str));
        if let Some(anc_bin) = anc_bin {
            let anc_app = strip_exe_suffix(anc_bin);
            if is_echo_excluded_app(&ExcludedAppCandidate {
                app_name: Some(&anc_app),
                binary: Some(anc_bin),
                pid: Some(anc_pid),
                self_pid: (self_pid != 0).then_some(self_pid),
                ..Default::default()
            }) {
                return true;
            }
        }
    }

    false
}

pub(crate) fn sort_app_audio_sources(sources: &mut [AppAudioSource]) {
    sources.sort_by(|a, b| {
        b.has_audio
            .cmp(&a.has_audio)
            .then_with(|| {
                a.app_name
                    .to_ascii_lowercase()
                    .cmp(&b.app_name.to_ascii_lowercase())
            })
            .then_with(|| a.pid.cmp(&b.pid))
    });
}

pub(crate) fn aggregate_and_sort_app_sources(
    windows: &[(u32, usize)],
    audio_pids: &[u32],
    snapshot: &HashMap<u32, (u32, String)>,
    extra_binaries: &HashMap<u32, String>,
    self_pid: u32,
) -> Vec<AppAudioSource> {
    let mut items_by_pid: BTreeMap<u32, AppAudioSource> = BTreeMap::new();

    for &(raw_pid, hwnd) in windows {
        if raw_pid == 0 {
            continue;
        }
        let root_pid = resolve_root_same_binary_pid(raw_pid, snapshot);
        if is_pid_excluded(raw_pid, self_pid, snapshot, extra_binaries)
            || is_pid_excluded(root_pid, self_pid, snapshot, extra_binaries)
        {
            continue;
        }
        let entry = ensure_app_entry(&mut items_by_pid, root_pid, snapshot, extra_binaries);
        if !entry.hwnds.contains(&hwnd) {
            entry.hwnds.push(hwnd);
        }
    }

    for &audio_pid in audio_pids {
        if audio_pid == 0 {
            continue;
        }
        let root_pid = resolve_root_same_binary_pid(audio_pid, snapshot);
        if is_pid_excluded(audio_pid, self_pid, snapshot, extra_binaries)
            || is_pid_excluded(root_pid, self_pid, snapshot, extra_binaries)
        {
            continue;
        }
        let entry = ensure_app_entry(&mut items_by_pid, root_pid, snapshot, extra_binaries);
        entry.has_audio = true;
    }

    let mut result: Vec<AppAudioSource> = items_by_pid.into_values().collect();
    sort_app_audio_sources(&mut result);
    result
}

fn ensure_app_entry<'a>(
    map: &'a mut BTreeMap<u32, AppAudioSource>,
    root_pid: u32,
    snapshot: &HashMap<u32, (u32, String)>,
    extra_binaries: &HashMap<u32, String>,
) -> &'a mut AppAudioSource {
    map.entry(root_pid).or_insert_with(|| {
        let binary = snapshot
            .get(&root_pid)
            .map(|(_, exe)| exe.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| extra_binaries.get(&root_pid).map(String::as_str))
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let app_name = match binary.as_deref() {
            Some(bin) => strip_exe_suffix(bin),
            None => format!("PID {root_pid}"),
        };
        AppAudioSource {
            pid: root_pid,
            app_name,
            binary,
            hwnds: Vec::new(),
            has_audio: false,
        }
    })
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use std::collections::VecDeque;
    use std::ffi::c_void;
    use std::mem::ManuallyDrop;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread::{self, JoinHandle};

    use windows::Win32::Foundation::{
        CloseHandle, E_FAIL, E_POINTER, HANDLE, HWND, LPARAM, S_FALSE, S_OK, WAIT_EVENT,
        WAIT_OBJECT_0,
    };
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows::Win32::Media::Audio::{
        eConsole, eRender, ActivateAudioInterfaceAsync, AudioSessionStateExpired,
        IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
        IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
        IAudioSessionControl2, IAudioSessionEnumerator, IAudioSessionManager2, IMMDevice,
        IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT,
        AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
        AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
        AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        WAVEFORMATEX, WAVE_FORMAT_PCM,
    };
    use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
    use windows::Win32::System::Com::StructuredStorage::{
        PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IAgileObject, IAgileObject_Impl, BLOB,
        CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, SetEvent,
        WaitForMultipleObjects, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::System::Variant::VT_BLOB;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, EnumWindows, GetClassNameW, GetWindowLongPtrW, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, GWL_EXSTYLE,
        WS_EX_TOOLWINDOW,
    };
    use windows_core::{ComObject, Interface, BOOL, HRESULT, PWSTR};

    use crate::audio_codec::{OPUS_CHANNELS, OPUS_FRAME_SAMPLES, OPUS_SAMPLE_RATE};
    use crate::audio_io::push_captured_samples;

    pub(crate) struct ComInitGuard {
        should_uninit: bool,
    }

    impl ComInitGuard {
        pub(crate) fn init_multithreaded() -> Self {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            Self {
                should_uninit: hr == S_OK || hr == S_FALSE,
            }
        }
    }

    impl Drop for ComInitGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    struct SafeEventHandle(isize);

    impl SafeEventHandle {
        fn new(manual_reset: bool, initial_state: bool) -> Result<Self, MediaError> {
            let handle = unsafe { CreateEventW(None, manual_reset, initial_state, None) }
                .map_err(|e| MediaError::AudioIo(format!("Falha ao criar evento Win32: {e}")))?;
            Ok(Self(handle.0 as isize))
        }

        fn as_handle(&self) -> HANDLE {
            HANDLE(self.0 as *mut c_void)
        }

        fn signal(&self) {
            unsafe {
                let _ = SetEvent(self.as_handle());
            }
        }
    }

    impl Drop for SafeEventHandle {
        fn drop(&mut self) {
            let handle = self.as_handle();
            if !handle.is_invalid() {
                unsafe {
                    let _ = CloseHandle(handle);
                }
            }
        }
    }

    pub(crate) fn build_process_snapshot_map() -> HashMap<u32, (u32, String)> {
        let mut map = HashMap::new();
        let Ok(raw_snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
            return map;
        };
        let snap = OwnedHandle(raw_snap);

        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        if unsafe { Process32FirstW(snap.0, &mut entry) }.is_ok() {
            loop {
                let nul_pos = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..nul_pos]);
                map.insert(entry.th32ProcessID, (entry.th32ParentProcessID, exe_name));

                if unsafe { Process32NextW(snap.0, &mut entry) }.is_err() {
                    break;
                }
            }
        }

        map
    }

    fn query_process_binary_name(pid: u32) -> Option<String> {
        if pid == 0 {
            return None;
        }
        let raw_proc =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let proc_handle = OwnedHandle(raw_proc);

        let mut buf = vec![0_u16; 1024];
        let mut size = buf.len() as u32;
        unsafe {
            QueryFullProcessImageNameW(
                proc_handle.0,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut size,
            )
        }
        .ok()?;

        if size == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..size as usize]);
        let file_name = path.rsplit(['\\', '/']).next().unwrap_or(&path);
        (!file_name.is_empty()).then(|| file_name.to_owned())
    }

    pub(crate) fn list_active_audio_session_pids() -> Vec<u32> {
        let mut pids = Vec::new();
        let Ok(enumerator): windows_core::Result<IMMDeviceEnumerator> =
            (unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) })
        else {
            return pids;
        };

        let Ok(device): windows_core::Result<IMMDevice> =
            (unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) })
        else {
            return pids;
        };

        let Ok(session_mgr): windows_core::Result<IAudioSessionManager2> =
            (unsafe { device.Activate(CLSCTX_ALL, None) })
        else {
            return pids;
        };

        let Ok(session_enum): windows_core::Result<IAudioSessionEnumerator> =
            (unsafe { session_mgr.GetSessionEnumerator() })
        else {
            return pids;
        };

        let Ok(count) = (unsafe { session_enum.GetCount() }) else {
            return pids;
        };

        for i in 0..count {
            let Ok(ctrl) = (unsafe { session_enum.GetSession(i) }) else {
                continue;
            };
            let Ok(state) = (unsafe { ctrl.GetState() }) else {
                continue;
            };
            if state == AudioSessionStateExpired {
                continue;
            }
            let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                continue;
            };
            if let Ok(pid) = unsafe { ctrl2.GetProcessId() } {
                if pid != 0 {
                    pids.push(pid);
                }
            }
        }

        pids
    }

    struct UwpChildSearch {
        host_pid: u32,
        core_window_pid: u32,
        fallback_child_pid: u32,
    }

    unsafe extern "system" fn enum_child_proc_for_uwp(child: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut UwpChildSearch);
        let mut child_pid = 0_u32;
        GetWindowThreadProcessId(child, Some(&mut child_pid));
        if child_pid != 0 && child_pid != ctx.host_pid {
            let mut class_buf = [0_u16; 128];
            let len = GetClassNameW(child, &mut class_buf);
            if len > 0 {
                let class_name = String::from_utf16_lossy(&class_buf[..len as usize]);
                if class_name == "Windows.UI.Core.CoreWindow" {
                    ctx.core_window_pid = child_pid;
                    return BOOL::from(false);
                }
            }
            if ctx.fallback_child_pid == 0 {
                ctx.fallback_child_pid = child_pid;
            }
        }
        BOOL::from(true)
    }

    struct WindowEnumCtx<'a> {
        snapshot: &'a HashMap<u32, (u32, String)>,
        windows: Vec<(u32, usize)>,
    }

    fn resolve_window_pid(hwnd: HWND, snapshot: &HashMap<u32, (u32, String)>) -> u32 {
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return 0;
            }
            let mut pid = 0_u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 {
                return 0;
            }

            let is_app_frame_host = snapshot
                .get(&pid)
                .map(|(_, exe)| exe.eq_ignore_ascii_case("applicationframehost.exe"))
                .unwrap_or_else(|| {
                    query_process_binary_name(pid)
                        .is_some_and(|b| b.eq_ignore_ascii_case("applicationframehost.exe"))
                });

            if is_app_frame_host {
                let mut search = UwpChildSearch {
                    host_pid: pid,
                    core_window_pid: 0,
                    fallback_child_pid: 0,
                };
                let _ = EnumChildWindows(
                    Some(hwnd),
                    Some(enum_child_proc_for_uwp),
                    LPARAM(&mut search as *mut UwpChildSearch as isize),
                );
                if search.core_window_pid != 0 {
                    return search.core_window_pid;
                }
                if search.fallback_child_pid != 0 {
                    return search.fallback_child_pid;
                }
            }

            pid
        }
    }

    unsafe extern "system" fn enum_top_level_windows(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL::from(true);
        }

        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if (ex_style as u32 & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL::from(true);
        }

        let mut cloaked = 0_i32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut i32).cast::<c_void>(),
            std::mem::size_of::<i32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return BOOL::from(true);
        }

        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return BOOL::from(true);
        }

        let mut title_buf = vec![0_u16; (len as usize) + 1];
        let copied = GetWindowTextW(hwnd, &mut title_buf);
        if copied <= 0 {
            return BOOL::from(true);
        }

        let ctx = &mut *(lparam.0 as *mut WindowEnumCtx<'_>);
        let pid = resolve_window_pid(hwnd, ctx.snapshot);
        if pid != 0 {
            ctx.windows.push((pid, hwnd.0 as usize));
        }

        BOOL::from(true)
    }

    pub fn list_audio_apps_impl() -> Vec<AppAudioSource> {
        let _com = ComInitGuard::init_multithreaded();
        let snapshot = build_process_snapshot_map();
        let audio_pids = list_active_audio_session_pids();

        let mut ctx = WindowEnumCtx {
            snapshot: &snapshot,
            windows: Vec::new(),
        };
        unsafe {
            let _ = EnumWindows(
                Some(enum_top_level_windows),
                LPARAM(&mut ctx as *mut WindowEnumCtx<'_> as isize),
            );
        }

        let mut extra_binaries = HashMap::new();
        for &(pid, _) in &ctx.windows {
            if pid != 0 && !snapshot.contains_key(&pid) && !extra_binaries.contains_key(&pid) {
                if let Some(bin) = query_process_binary_name(pid) {
                    extra_binaries.insert(pid, bin);
                }
            }
        }
        for &pid in &audio_pids {
            if pid != 0 && !snapshot.contains_key(&pid) && !extra_binaries.contains_key(&pid) {
                if let Some(bin) = query_process_binary_name(pid) {
                    extra_binaries.insert(pid, bin);
                }
            }
        }

        let self_pid = unsafe { GetCurrentProcessId() };
        aggregate_and_sort_app_sources(
            &ctx.windows,
            &audio_pids,
            &snapshot,
            &extra_binaries,
            self_pid,
        )
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_root_same_binary_pid_across_hierarchy() {
        let mut snapshot = HashMap::new();
        snapshot.insert(10, (1, "explorer.exe".to_owned()));
        snapshot.insert(100, (10, "msedge.exe".to_owned()));
        snapshot.insert(200, (100, "MSEdge.exe".to_owned()));
        snapshot.insert(300, (200, "msedge.exe".to_owned()));
        snapshot.insert(400, (10, "Spotify.exe".to_owned()));

        assert_eq!(resolve_root_same_binary_pid(300, &snapshot), 100);
        assert_eq!(resolve_root_same_binary_pid(200, &snapshot), 100);
        assert_eq!(resolve_root_same_binary_pid(100, &snapshot), 100);
        assert_eq!(resolve_root_same_binary_pid(400, &snapshot), 400);
        assert_eq!(resolve_root_same_binary_pid(999, &snapshot), 999);
        assert_eq!(resolve_root_same_binary_pid(0, &snapshot), 0);
    }

    #[test]
    fn resolves_root_same_binary_pid_stops_at_depth_limit_and_cycles() {
        let mut snapshot = HashMap::new();
        // Chain of 12 same-binary processes: pid 12 -> 11 -> ... -> 1
        snapshot.insert(1, (0, "chrome.exe".to_owned()));
        for pid in 2..=12 {
            snapshot.insert(pid, (pid - 1, "chrome.exe".to_owned()));
        }
        // Depth limit of 8 walks 12 -> 11 -> 10 -> 9 -> 8 -> 7 -> 6 -> 5 -> 4
        assert_eq!(resolve_root_same_binary_pid(12, &snapshot), 4);

        // Cycle: 50 -> 51 -> 50
        let mut cyclic = HashMap::new();
        cyclic.insert(50, (51, "app.exe".to_owned()));
        cyclic.insert(51, (50, "app.exe".to_owned()));
        let resolved = resolve_root_same_binary_pid(50, &cyclic);
        assert!(resolved == 50 || resolved == 51);
    }

    #[test]
    fn aggregates_and_sorts_app_audio_sources_excluding_self_and_echo_apps() {
        let mut snapshot = HashMap::new();
        snapshot.insert(1, (0, "explorer.exe".to_owned()));
        snapshot.insert(100, (1, "msedge.exe".to_owned()));
        snapshot.insert(101, (100, "msedge.exe".to_owned()));
        snapshot.insert(200, (1, "notepad.exe".to_owned()));
        snapshot.insert(300, (1, "vlc.exe".to_owned()));
        snapshot.insert(400, (1, "Discord.exe".to_owned()));
        snapshot.insert(401, (400, "helper.exe".to_owned()));
        snapshot.insert(500, (1, "salinha-desktop.exe".to_owned()));
        snapshot.insert(501, (500, "child.exe".to_owned()));

        let windows = vec![
            (100, 1111),
            (100, 1111), // duplicate HWND should deduplicate
            (200, 2222),
            (400, 4444), // Discord excluded
            (500, 5555), // self excluded
        ];
        let audio_pids = vec![
            101, // maps to root 100 (msedge)
            300, // audio-only vlc
            401, // ancestor is Discord.exe -> excluded
            501, // ancestor is self (500) -> excluded
        ];

        let apps =
            aggregate_and_sort_app_sources(&windows, &audio_pids, &snapshot, &HashMap::new(), 500);

        assert_eq!(
            apps,
            vec![
                AppAudioSource {
                    pid: 100,
                    app_name: "msedge".to_owned(),
                    binary: Some("msedge.exe".to_owned()),
                    hwnds: vec![1111],
                    has_audio: true,
                },
                AppAudioSource {
                    pid: 300,
                    app_name: "vlc".to_owned(),
                    binary: Some("vlc.exe".to_owned()),
                    hwnds: vec![],
                    has_audio: true,
                },
                AppAudioSource {
                    pid: 200,
                    app_name: "notepad".to_owned(),
                    binary: Some("notepad.exe".to_owned()),
                    hwnds: vec![2222],
                    has_audio: false,
                },
            ]
        );
    }

    #[test]
    fn audio_capture_start_rejects_none_and_zero_pid() {
        let (tx, _rx) = std::sync::mpsc::sync_channel(4);
        assert!(AudioCapture::start(AudioCaptureMode::None, tx.clone()).is_err());
        assert!(AudioCapture::start(AudioCaptureMode::App(0), tx).is_err());
    }
}
