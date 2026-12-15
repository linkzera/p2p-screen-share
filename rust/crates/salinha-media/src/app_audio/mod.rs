use std::sync::mpsc::SyncSender;

use crate::audio_io::SystemAudioCapture;
use crate::selective_system::SelectiveSystemCapture;
use crate::types::{AppAudioSource, AudioCaptureMode, MediaError};

mod capture;
mod discovery;
#[cfg(target_os = "windows")]
mod win_common;

pub use capture::ProcessAudioCapture;

#[cfg(target_os = "windows")]
pub(crate) use discovery::{build_process_snapshot_map, list_active_audio_session_pids};
#[cfg(target_os = "windows")]
pub(crate) use win_common::ComInitGuard;

#[allow(unused_imports)]
pub(crate) use discovery::{
    aggregate_and_sort_app_sources, collect_ancestor_pids, is_pid_excluded,
    resolve_root_same_binary_pid, sort_app_audio_sources, strip_exe_suffix,
};

#[cfg(target_os = "windows")]
pub fn supports_app_audio_isolation() -> bool {
    true
}

#[cfg(target_os = "linux")]
pub fn supports_app_audio_isolation() -> bool {
    crate::linux_audio::supports_app_audio_isolation_linux()
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub fn supports_app_audio_isolation() -> bool {
    false
}

/// `true` quando a captura de áudio do sistema (loopback/monitor) está
/// implementada e disponível na plataforma (Windows WASAPI ou Linux PipeWire/PulseAudio).
pub fn supports_system_audio() -> bool {
    #[cfg(target_os = "windows")]
    {
        true
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux_audio::supports_system_audio_linux()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

/// Lists desktop applications and active audio sessions available for isolated capture.
pub fn list_audio_apps() -> Vec<AppAudioSource> {
    #[cfg(target_os = "windows")]
    {
        discovery::list_audio_apps_impl()
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux_audio::list_audio_apps_linux()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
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
    /// Captura de áudio Linux via PipeWire (`pw-record`/`pw-link`) ou PulseAudio (`parecord`).
    #[cfg(target_os = "linux")]
    Linux(crate::linux_audio::LinuxAudioCapture),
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
                #[cfg(target_os = "linux")]
                {
                    crate::linux_audio::LinuxAudioCapture::start(
                        crate::linux_audio::LinuxCaptureKind::System,
                        frame_tx,
                    )
                    .map(Self::Linux)
                }
                #[cfg(not(any(target_os = "windows", target_os = "linux")))]
                {
                    let _ = frame_tx;
                    Err(MediaError::UnsupportedPlatform(
                        "Captura de áudio do sistema não é suportada nesta plataforma".into(),
                    ))
                }
            }
            AudioCaptureMode::App(0) => Err(MediaError::AudioIo(
                "PID inválido (0) para captura de áudio por aplicativo".into(),
            )),
            AudioCaptureMode::App(pid) => {
                #[cfg(target_os = "linux")]
                {
                    crate::linux_audio::LinuxAudioCapture::start(
                        crate::linux_audio::LinuxCaptureKind::App { target_pid: pid },
                        frame_tx,
                    )
                    .map(Self::Linux)
                }
                #[cfg(not(target_os = "linux"))]
                {
                    ProcessAudioCapture::start(pid, frame_tx).map(Self::App)
                }
            }
            AudioCaptureMode::None => Err(MediaError::AudioIo(
                "Captura de áudio desabilitada (AudioCaptureMode::None)".into(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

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
