pub mod pactl_parser;
pub mod pipewire_graph;

use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::io::Read;
#[cfg(target_os = "linux")]
use std::process::{Child, Command, Stdio};
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(target_os = "linux")]
use std::sync::mpsc::SyncSender;
#[cfg(target_os = "linux")]
use std::sync::{Arc, Mutex};
#[cfg(target_os = "linux")]
use std::thread::{self, JoinHandle};
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

use crate::excluded_apps::{is_echo_excluded_app, ExcludedAppCandidate};
use crate::types::{AppAudioSource, MediaError};

use self::pactl_parser::PactlSinkInput;
use self::pipewire_graph::{PipeWireGraph, PipeWireNode};

#[cfg(target_os = "linux")]
use self::pactl_parser::parse_pactl_sink_inputs;
#[cfg(target_os = "linux")]
use self::pipewire_graph::{compute_desired_links, parse_pipewire_graph};
#[cfg(target_os = "linux")]
use crate::audio_codec::OPUS_FRAME_SAMPLES;
#[cfg(target_os = "linux")]
use crate::excluded_apps::{read_linux_ancestor_pids, read_linux_cmdline};

#[cfg(target_os = "linux")]
const LINK_INIT_POLL_MS: u64 = 50;
#[cfg(target_os = "linux")]
const LINK_INIT_MAX_ATTEMPTS: usize = 20;
#[cfg(target_os = "linux")]
const LINK_RESYNC_INTERVAL: Duration = Duration::from_secs(2);

#[cfg(target_os = "linux")]
static CAPTURE_NODE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Remove entradas de `APPDIR` de `LD_LIBRARY_PATH` para que binários do host
/// (`pw-record`, `pw-dump`, `pw-link`, `pactl`, `parecord`) resolvam as bibliotecas
/// do sistema corretamente quando executados de dentro de um AppImage.
pub fn filter_appimage_ld_library_path(
    app_dir: Option<&str>,
    ld_library_path: Option<&str>,
) -> Option<String> {
    let ld = ld_library_path?;
    let Some(app_dir) = app_dir.filter(|s| !s.is_empty()) else {
        return Some(ld.to_owned());
    };
    let prefix = format!("{app_dir}/");
    let filtered: Vec<&str> = ld
        .split(':')
        .filter(|entry| !entry.is_empty() && *entry != app_dir && !entry.starts_with(&prefix))
        .collect();
    (!filtered.is_empty()).then(|| filtered.join(":"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxCaptureCommand {
    pub program: String,
    pub args: Vec<String>,
    /// Quando `Some`, uma thread supervisora vincula os nós PipeWire desejados
    /// a este nó de captura (`pw-link`).
    pub managed_capture_node: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxCaptureKind {
    System,
    App { target_pid: u32 },
}

#[derive(Debug, Clone)]
pub struct LinuxToolAvailability {
    pub has_pw_record: bool,
    pub has_pw_dump: bool,
    pub has_pw_link: bool,
    pub has_parecord: bool,
    pub has_pactl: bool,
}

impl LinuxToolAvailability {
    pub fn can_use_pipewire_selective(&self) -> bool {
        self.has_pw_record && self.has_pw_dump && self.has_pw_link
    }
}

/// Seleciona o comando de captura Linux mais adequado para sistema ou aplicativo.
pub fn build_linux_capture_command(
    kind: LinuxCaptureKind,
    tools: &LinuxToolAvailability,
    capture_node_name: &str,
    pulse_sink_input_index: Option<u32>,
) -> Result<LinuxCaptureCommand, MediaError> {
    match kind {
        LinuxCaptureKind::System => {
            if tools.can_use_pipewire_selective() {
                return Ok(LinuxCaptureCommand {
                    program: "pw-record".into(),
                    args: vec![
                        "--raw".into(),
                        "--format=f32".into(),
                        "--rate=48000".into(),
                        "--channels=2".into(),
                        "--latency=20ms".into(),
                        "--target".into(),
                        "0".into(),
                        "-P".into(),
                        format!("node.name={capture_node_name}"),
                        "-".into(),
                    ],
                    managed_capture_node: Some(capture_node_name.to_owned()),
                });
            }

            if tools.has_parecord {
                return Ok(LinuxCaptureCommand {
                    program: "parecord".into(),
                    args: vec![
                        "--raw".into(),
                        "--format=float32le".into(),
                        "--rate=48000".into(),
                        "--channels=2".into(),
                        "--latency-msec=20".into(),
                        "-d".into(),
                        "@DEFAULT_MONITOR@".into(),
                    ],
                    managed_capture_node: None,
                });
            }

            Err(MediaError::AudioIo(
                "Ferramenta de captura de áudio Linux (pw-record/pw-link ou parecord) não encontrada."
                    .into(),
            ))
        }
        LinuxCaptureKind::App { target_pid } => {
            if target_pid == 0 {
                return Err(MediaError::AudioIo(
                    "PID inválido (0) para captura de áudio por aplicativo.".into(),
                ));
            }

            if tools.can_use_pipewire_selective() {
                return Ok(LinuxCaptureCommand {
                    program: "pw-record".into(),
                    args: vec![
                        "--raw".into(),
                        "--format=f32".into(),
                        "--rate=48000".into(),
                        "--channels=2".into(),
                        "--latency=20ms".into(),
                        "--target".into(),
                        "0".into(),
                        "-P".into(),
                        format!("node.name={capture_node_name}"),
                        "-".into(),
                    ],
                    managed_capture_node: Some(capture_node_name.to_owned()),
                });
            }

            if tools.has_parecord {
                let Some(index) = pulse_sink_input_index else {
                    return Err(MediaError::AudioIo(format!(
                        "Nenhum stream de áudio ativo encontrado no PulseAudio para o PID {target_pid}."
                    )));
                };
                return Ok(LinuxCaptureCommand {
                    program: "parecord".into(),
                    args: vec![
                        "--raw".into(),
                        "--format=float32le".into(),
                        "--rate=48000".into(),
                        "--channels=2".into(),
                        "--latency-msec=20".into(),
                        format!("--monitor-stream={index}"),
                    ],
                    managed_capture_node: None,
                });
            }

            Err(MediaError::AudioIo(
                "Ferramenta de captura de áudio por aplicativo (pw-record ou parecord) não encontrada."
                    .into(),
            ))
        }
    }
}

/// Constrói a lista deduplicada e ordenada de `AppAudioSource` a partir de um grafo PipeWire,
/// removendo o próprio processo e apps de eco excluídos.
pub fn collect_app_sources_from_graph<F>(
    graph: &PipeWireGraph,
    self_pid: u32,
    is_excluded_fn: F,
) -> Vec<AppAudioSource>
where
    F: Fn(&PipeWireNode) -> bool,
{
    let mut by_pid: HashMap<u32, AppAudioSource> = HashMap::new();

    for node in &graph.nodes {
        if node.media_class.as_deref() != Some("Stream/Output/Audio") {
            continue;
        }
        let Some(pid) = node.pid else {
            continue;
        };
        if pid == 0 || pid == self_pid {
            continue;
        }
        if is_excluded_fn(node) {
            continue;
        }

        let app_name = node
            .app_name
            .clone()
            .or_else(|| node.binary.clone())
            .or_else(|| node.node_name.clone())
            .unwrap_or_else(|| format!("PID {pid}"));

        by_pid.entry(pid).or_insert_with(|| AppAudioSource {
            pid,
            app_name,
            binary: node.binary.clone(),
            hwnds: Vec::new(),
            has_audio: true,
        });
    }

    let mut list: Vec<AppAudioSource> = by_pid.into_values().collect();
    list.sort_by(|a, b| {
        a.app_name
            .to_ascii_lowercase()
            .cmp(&b.app_name.to_ascii_lowercase())
            .then_with(|| a.pid.cmp(&b.pid))
    });
    list
}

/// Constrói a lista deduplicada e ordenada de `AppAudioSource` a partir da saída do `pactl`.
pub fn collect_app_sources_from_pactl(
    inputs: &[PactlSinkInput],
    self_pid: u32,
) -> Vec<AppAudioSource> {
    let mut by_pid: HashMap<u32, AppAudioSource> = HashMap::new();

    for item in inputs {
        let Some(pid) = item.pid else {
            continue;
        };
        if pid == 0 || pid == self_pid {
            continue;
        }
        let candidate = ExcludedAppCandidate {
            app_name: Some(item.app_name.as_str()),
            binary: item.binary.as_deref(),
            pid: Some(pid),
            self_pid: Some(self_pid),
            ..Default::default()
        };
        if is_echo_excluded_app(&candidate) {
            continue;
        }

        by_pid.entry(pid).or_insert_with(|| AppAudioSource {
            pid,
            app_name: item.app_name.clone(),
            binary: item.binary.clone(),
            hwnds: Vec::new(),
            has_audio: true,
        });
    }

    let mut list: Vec<AppAudioSource> = by_pid.into_values().collect();
    list.sort_by(|a, b| {
        a.app_name
            .to_ascii_lowercase()
            .cmp(&b.app_name.to_ascii_lowercase())
            .then_with(|| a.pid.cmp(&b.pid))
    });
    list
}

#[cfg(target_os = "linux")]
fn host_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    let app_dir = std::env::var("APPDIR").ok();
    let ld = std::env::var("LD_LIBRARY_PATH").ok();
    if app_dir.is_some() {
        match filter_appimage_ld_library_path(app_dir.as_deref(), ld.as_deref()) {
            Some(clean) => {
                cmd.env("LD_LIBRARY_PATH", clean);
            }
            None => {
                cmd.env_remove("LD_LIBRARY_PATH");
            }
        }
    }
    cmd
}

#[cfg(target_os = "linux")]
fn binary_exists_in_path(name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| {
        let candidate = dir.join(name);
        candidate.is_file()
    })
}

#[cfg(target_os = "linux")]
pub fn detect_linux_tools() -> LinuxToolAvailability {
    LinuxToolAvailability {
        has_pw_record: binary_exists_in_path("pw-record"),
        has_pw_dump: binary_exists_in_path("pw-dump"),
        has_pw_link: binary_exists_in_path("pw-link"),
        has_parecord: binary_exists_in_path("parecord"),
        has_pactl: binary_exists_in_path("pactl"),
    }
}

#[cfg(target_os = "linux")]
pub fn supports_system_audio_linux() -> bool {
    let tools = detect_linux_tools();
    tools.can_use_pipewire_selective() || tools.has_parecord
}

#[cfg(target_os = "linux")]
pub fn supports_app_audio_isolation_linux() -> bool {
    let tools = detect_linux_tools();
    tools.can_use_pipewire_selective() || (tools.has_parecord && tools.has_pactl)
}

#[cfg(target_os = "linux")]
fn is_pipewire_node_excluded(node: &PipeWireNode, self_pid: u32) -> bool {
    let ancestors = node.pid.map(|pid| read_linux_ancestor_pids(pid, 10));
    let cmdline = node.pid.and_then(read_linux_cmdline);
    let candidate = ExcludedAppCandidate {
        app_name: node.app_name.as_deref(),
        binary: node.binary.as_deref(),
        node_name: node.node_name.as_deref(),
        cmdline: cmdline.as_deref(),
        pid: node.pid,
        ancestor_pids: ancestors.as_ref(),
        self_pid: Some(self_pid),
    };
    is_echo_excluded_app(&candidate)
}

#[cfg(target_os = "linux")]
fn run_pw_dump() -> Option<PipeWireGraph> {
    let output = host_command("pw-dump")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Some(parse_pipewire_graph(&text))
}

#[cfg(target_os = "linux")]
fn run_pactl_sink_inputs() -> Vec<PactlSinkInput> {
    let Ok(output) = host_command("pactl")
        .args(["list", "sink-inputs"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_pactl_sink_inputs(&text)
}

#[cfg(target_os = "linux")]
pub fn list_audio_apps_linux() -> Vec<AppAudioSource> {
    let self_pid = std::process::id();
    let tools = detect_linux_tools();

    if tools.has_pw_dump {
        if let Some(graph) = run_pw_dump() {
            return collect_app_sources_from_graph(&graph, self_pid, |node| {
                is_pipewire_node_excluded(node, self_pid)
            });
        }
    }

    if tools.has_pactl {
        let inputs = run_pactl_sink_inputs();
        return collect_app_sources_from_pactl(&inputs, self_pid);
    }

    Vec::new()
}

#[cfg(target_os = "linux")]
fn apply_pipewire_links(capture_node_name: &str, kind: LinuxCaptureKind, self_pid: u32) -> bool {
    let Some(graph) = run_pw_dump() else {
        return false;
    };

    let plan = match kind {
        LinuxCaptureKind::System => compute_desired_links(&graph, capture_node_name, |node| {
            !is_pipewire_node_excluded(node, self_pid)
        }),
        LinuxCaptureKind::App { target_pid } => {
            compute_desired_links(&graph, capture_node_name, |node| {
                if is_pipewire_node_excluded(node, self_pid) {
                    return false;
                }
                let Some(node_pid) = node.pid else {
                    return false;
                };
                if node_pid == target_pid {
                    return true;
                }
                read_linux_ancestor_pids(node_pid, 10).contains(&target_pid)
            })
        }
    };

    if !plan.capture_node_found {
        return false;
    }

    for link_id in plan.to_remove {
        let _ = host_command("pw-link")
            .args(["-d", &link_id.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    for pair in plan.to_create {
        let _ = host_command("pw-link")
            .args([
                &pair.output_port_id.to_string(),
                &pair.input_port_id.to_string(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    true
}

/// Captura de áudio Linux via PipeWire (`pw-record` + `pw-link`) ou PulseAudio (`parecord`).
/// No modo PipeWire seletivo, uma thread supervisora re-sincroniza links periodicamente
/// sem encerrar a captura quando nenhum aplicativo está emitindo áudio.
#[cfg(target_os = "linux")]
pub struct LinuxAudioCapture {
    stop_flag: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    reader_thread: Option<JoinHandle<()>>,
    linker_thread: Option<JoinHandle<()>>,
}

#[cfg(target_os = "linux")]
impl LinuxAudioCapture {
    pub fn start(
        kind: LinuxCaptureKind,
        frame_tx: SyncSender<Vec<f32>>,
    ) -> Result<Self, MediaError> {
        let tools = detect_linux_tools();
        let seq = CAPTURE_NODE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let capture_node_name = format!("salinha-capture-{}-{seq}", std::process::id());

        let pulse_index = match kind {
            LinuxCaptureKind::App { target_pid }
                if !tools.can_use_pipewire_selective() && tools.has_pactl =>
            {
                run_pactl_sink_inputs()
                    .into_iter()
                    .find(|item| item.pid == Some(target_pid))
                    .map(|item| item.index)
            }
            _ => None,
        };

        let spec = build_linux_capture_command(kind, &tools, &capture_node_name, pulse_index)?;
        let mut child = host_command(&spec.program)
            .args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| MediaError::AudioIo(format!("Falha ao iniciar {}: {e}", spec.program)))?;

        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(MediaError::AudioIo(format!(
                "Não foi possível abrir stdout de {}",
                spec.program
            )));
        };

        let stop_flag = Arc::new(AtomicBool::new(false));
        let child_handle = Arc::new(Mutex::new(Some(child)));

        let reader_stop = Arc::clone(&stop_flag);
        let reader_thread = thread::Builder::new()
            .name("salinha-linux-audio-rx".into())
            .spawn(move || {
                let frame_bytes = OPUS_FRAME_SAMPLES * std::mem::size_of::<f32>();
                let mut buf = vec![0u8; frame_bytes];
                let mut filled = 0usize;

                while !reader_stop.load(Ordering::Relaxed) {
                    match stdout.read(&mut buf[filled..]) {
                        Ok(0) => break,
                        Ok(n) => {
                            filled += n;
                            if filled == frame_bytes {
                                let mut frame = Vec::with_capacity(OPUS_FRAME_SAMPLES);
                                for chunk in buf.chunks_exact(4) {
                                    frame.push(f32::from_le_bytes([
                                        chunk[0], chunk[1], chunk[2], chunk[3],
                                    ]));
                                }
                                let _ = frame_tx.try_send(frame);
                                filled = 0;
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(err) => {
                            if !reader_stop.load(Ordering::Relaxed) {
                                tracing::warn!("[linux-audio] erro ao ler PCM: {err}");
                            }
                            break;
                        }
                    }
                }
            })
            .map_err(|e| MediaError::AudioIo(format!("Falha ao iniciar leitor de áudio: {e}")))?;

        let linker_thread = if let Some(node_name) = spec.managed_capture_node {
            let linker_stop = Arc::clone(&stop_flag);
            let self_pid = std::process::id();
            Some(
                thread::Builder::new()
                    .name("salinha-linux-pw-link".into())
                    .spawn(move || {
                        // Poll inicial rápido até o nó do pw-record aparecer no grafo.
                        for _ in 0..LINK_INIT_MAX_ATTEMPTS {
                            if linker_stop.load(Ordering::Relaxed) {
                                return;
                            }
                            if apply_pipewire_links(&node_name, kind, self_pid) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(LINK_INIT_POLL_MS));
                        }

                        // Re-sincronização periódica: conecta novos apps e remove excluídos
                        // sem matar a captura quando ociosa.
                        let mut last_sync = Instant::now();
                        while !linker_stop.load(Ordering::Relaxed) {
                            thread::sleep(Duration::from_millis(200));
                            if linker_stop.load(Ordering::Relaxed) {
                                break;
                            }
                            if last_sync.elapsed() >= LINK_RESYNC_INTERVAL {
                                let _ = apply_pipewire_links(&node_name, kind, self_pid);
                                last_sync = Instant::now();
                            }
                        }
                    })
                    .map_err(|e| {
                        MediaError::AudioIo(format!("Falha ao iniciar supervisor PipeWire: {e}"))
                    })?,
            )
        } else {
            None
        };

        Ok(Self {
            stop_flag,
            child: child_handle,
            reader_thread: Some(reader_thread),
            linker_thread,
        })
    }
}

#[cfg(target_os = "linux")]
impl Drop for LinuxAudioCapture {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if let Some(handle) = self.reader_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.linker_thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux_audio::pipewire_graph::parse_pipewire_graph;

    #[test]
    fn strips_appdir_entries_from_ld_library_path() {
        assert_eq!(
            filter_appimage_ld_library_path(
                Some("/tmp/.mount_Sal123"),
                Some("/tmp/.mount_Sal123/usr/lib:/usr/lib:/tmp/.mount_Sal123")
            ),
            Some("/usr/lib".into())
        );
        assert_eq!(
            filter_appimage_ld_library_path(
                Some("/tmp/.mount_Sal123"),
                Some("/tmp/.mount_Sal123/usr/lib")
            ),
            None
        );
    }

    #[test]
    fn builds_pipewire_selective_command_when_available() {
        let tools = LinuxToolAvailability {
            has_pw_record: true,
            has_pw_dump: true,
            has_pw_link: true,
            has_parecord: true,
            has_pactl: true,
        };
        let cmd =
            build_linux_capture_command(LinuxCaptureKind::System, &tools, "salinha-cap", None)
                .expect("should build pw-record command");
        assert_eq!(cmd.program, "pw-record");
        assert_eq!(cmd.managed_capture_node.as_deref(), Some("salinha-cap"));
    }

    #[test]
    fn falls_back_to_parecord_when_pipewire_tools_missing() {
        let tools = LinuxToolAvailability {
            has_pw_record: false,
            has_pw_dump: false,
            has_pw_link: false,
            has_parecord: true,
            has_pactl: true,
        };
        let sys_cmd =
            build_linux_capture_command(LinuxCaptureKind::System, &tools, "salinha-cap", None)
                .expect("should build parecord system command");
        assert_eq!(sys_cmd.program, "parecord");
        assert!(sys_cmd.args.contains(&"@DEFAULT_MONITOR@".to_owned()));
        assert!(sys_cmd.managed_capture_node.is_none());

        let app_cmd = build_linux_capture_command(
            LinuxCaptureKind::App { target_pid: 1234 },
            &tools,
            "salinha-cap",
            Some(77),
        )
        .expect("should build parecord app command");
        assert_eq!(app_cmd.program, "parecord");
        assert!(app_cmd.args.contains(&"--monitor-stream=77".to_owned()));
    }

    #[test]
    fn collects_apps_excluding_echo_and_self() {
        let dump = r#"[
          {"id":1,"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Stream/Output/Audio","application.name":"Spotify","application.process.binary":"spotify","application.process.id":2000}}},
          {"id":2,"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Stream/Output/Audio","application.name":"Discord","application.process.binary":"Discord","application.process.id":3000}}},
          {"id":3,"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Stream/Output/Audio","application.name":"Firefox","application.process.binary":"firefox","application.process.id":1000}}}
        ]"#;
        let graph = parse_pipewire_graph(dump);
        let apps = collect_app_sources_from_graph(&graph, 9999, |node| {
            let candidate = ExcludedAppCandidate {
                app_name: node.app_name.as_deref(),
                binary: node.binary.as_deref(),
                pid: node.pid,
                self_pid: Some(9999),
                ..Default::default()
            };
            is_echo_excluded_app(&candidate)
        });
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].app_name, "Firefox");
        assert_eq!(apps[1].app_name, "Spotify");
    }

    #[test]
    fn collects_appimage_source_using_client_metadata() {
        let dump = r#"[
          {"id":10,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":"alsa_playback.app","media.class":"Stream/Output/Audio","client.id":20}}},
          {"id":20,"type":"PipeWire:Interface:Client","info":{"props":{"application.name":"CoolApp","application.process.binary":"CoolApp.AppImage","application.process.id":4321}}}
        ]"#;
        let graph = parse_pipewire_graph(dump);
        let apps = collect_app_sources_from_graph(&graph, 9999, |node| {
            let candidate = ExcludedAppCandidate {
                app_name: node.app_name.as_deref(),
                binary: node.binary.as_deref(),
                pid: node.pid,
                self_pid: Some(9999),
                ..Default::default()
            };
            is_echo_excluded_app(&candidate)
        });
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].pid, 4321);
        assert_eq!(apps[0].app_name, "CoolApp");
        assert_eq!(apps[0].binary.as_deref(), Some("CoolApp.AppImage"));
    }
}
