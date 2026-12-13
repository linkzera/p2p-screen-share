use std::collections::{BTreeMap, HashMap, HashSet};

use crate::excluded_apps::{is_echo_excluded_app, ExcludedAppCandidate};
use crate::types::AppAudioSource;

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
    use super::super::win_common::{ComInitGuard, OwnedHandle};
    use super::*;
    use std::ffi::c_void;

    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows::Win32::Media::Audio::{
        eConsole, eRender, AudioSessionStateExpired, IAudioSessionControl2,
        IAudioSessionEnumerator, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
        MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, EnumWindows, GetClassNameW, GetWindowLongPtrW, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, GWL_EXSTYLE,
        WS_EX_TOOLWINDOW,
    };
    use windows_core::{Interface, BOOL, PWSTR};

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
}

#[cfg(target_os = "windows")]
pub(crate) use win::{
    build_process_snapshot_map, list_active_audio_session_pids, list_audio_apps_impl,
};
