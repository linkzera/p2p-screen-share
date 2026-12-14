//! Captura seletiva de áudio do sistema no Windows (paridade com o Electron).
//!
//! Espelha `runSelectiveSystemCapture` de `win_audio_capture.cpp`:
//! - **fast path**: nenhum app de voz de terceiros (Discord/Vesktop/…) rodando —
//!   um único loopback `EXCLUDE_TARGET_PROCESS_TREE` no próprio PID captura tudo,
//!   menos a própria árvore de processos.
//! - **mixer mode**: com app excluído detectado, um loopback `INCLUDE_TARGET_PROCESS_TREE`
//!   por PID raiz com áudio ativo (pulando excluídos), somados com clamp a cada 20 ms.
//!   A topologia é rechecada a cada 2 s com cooldown de 5 s por PID com falha.
//!   Uma vez em mixer mode, não volta ao fast path (igual ao C++).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
#[cfg(target_os = "windows")]
use std::thread;
use std::thread::JoinHandle;
#[cfg(target_os = "windows")]
use std::time::{Duration, Instant};

use crate::app_audio::{collect_ancestor_pids, is_pid_excluded, resolve_root_same_binary_pid};
use crate::audio_codec::OPUS_FRAME_SAMPLES;
#[cfg(target_os = "windows")]
use crate::audio_io::SystemAudioCapture;
use crate::types::MediaError;

#[cfg(target_os = "windows")]
use crate::app_audio::{
    build_process_snapshot_map, list_active_audio_session_pids, ComInitGuard, ProcessAudioCapture,
};

#[cfg(target_os = "windows")]
const TOPOLOGY_INTERVAL: Duration = Duration::from_secs(2);
#[cfg(target_os = "windows")]
const MIX_TICK: Duration = Duration::from_millis(20);
#[cfg(target_os = "windows")]
const FAIL_COOLDOWN: Duration = Duration::from_secs(5);
const FRAME_SAMPLES: usize = OPUS_FRAME_SAMPLES; // 20 ms estéreo @ 48 kHz (1920 amostras)

/// Calcula os PIDs raiz com áudio ativo que devem ser capturados no mixer mode,
/// pulando a própria árvore e apps com eco excluído. Puro e testável sem WASAPI.
pub(crate) fn compute_desired_roots(
    audio_pids: &[u32],
    snapshot: &HashMap<u32, (u32, String)>,
    self_pid: u32,
) -> HashSet<u32> {
    let empty_binaries = HashMap::new();
    let mut desired = HashSet::new();
    for &audio_pid in audio_pids {
        if audio_pid == 0 {
            continue;
        }
        if is_pid_excluded(audio_pid, self_pid, snapshot, &empty_binaries) {
            continue;
        }
        let root_pid = resolve_root_same_binary_pid(audio_pid, snapshot);
        if root_pid == 0 || is_pid_excluded(root_pid, self_pid, snapshot, &empty_binaries) {
            continue;
        }
        desired.insert(root_pid);
    }
    desired
}

/// Detecta se algum processo de terceiros com eco excluído está rodando
/// (fora da própria árvore). Puro e testável sem WASAPI.
pub(crate) fn has_third_party_excluded_process(
    snapshot: &HashMap<u32, (u32, String)>,
    self_pid: u32,
) -> bool {
    let empty_binaries = HashMap::new();
    for &pid in snapshot.keys() {
        if pid == 0 || pid == self_pid {
            continue;
        }
        let ancestors = collect_ancestor_pids(pid, snapshot, 10);
        if ancestors.contains(&self_pid) {
            continue;
        }
        if is_pid_excluded(pid, self_pid, snapshot, &empty_binaries) {
            return true;
        }
    }
    false
}

/// Soma `incoming` em `mix` com clamp em [-1, 1]. Frames de tamanhos distintos
/// somam até o menor comprimento; o restante de `mix` é preservado.
pub(crate) fn sum_mix_frames(mix: &mut [f32], incoming: &[f32]) {
    for (m, &s) in mix.iter_mut().zip(incoming.iter()) {
        *m = (*m + s).clamp(-1.0, 1.0);
    }
}

fn silence_frame() -> Vec<f32> {
    vec![0.0_f32; FRAME_SAMPLES]
}

/// Captura de áudio do sistema com exclusão automática de eco (Windows).
/// Fora do Windows, `start` retorna `UnsupportedPlatform` e o chamador
/// deve usar o loopback de endpoint (`SystemAudioCapture`).
pub struct SelectiveSystemCapture {
    stop_flag: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SelectiveSystemCapture {
    #[cfg(target_os = "windows")]
    pub fn start(frame_tx: SyncSender<Vec<f32>>) -> Result<Self, MediaError> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_flag);
        let thread = thread::Builder::new()
            .name("salinha-selective-sys".into())
            .spawn(move || run_supervisor(worker_stop, frame_tx))
            .map_err(|e| MediaError::AudioIo(format!("Falha ao iniciar captura seletiva: {e}")))?;
        Ok(Self {
            stop_flag,
            thread: Some(thread),
        })
    }

    #[cfg(not(target_os = "windows"))]
    pub fn start(_frame_tx: SyncSender<Vec<f32>>) -> Result<Self, MediaError> {
        Err(MediaError::UnsupportedPlatform(
            "Captura seletiva de sistema só é suportada no Windows".into(),
        ))
    }
}

impl Drop for SelectiveSystemCapture {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(target_os = "windows")]
fn current_process_id() -> u32 {
    // SAFETY: GetCurrentProcessId não falha e não usa recursos compartilhados.
    unsafe { windows::Win32::System::Threading::GetCurrentProcessId() }
}

#[cfg(target_os = "windows")]
fn run_supervisor(stop_flag: Arc<AtomicBool>, frame_tx: SyncSender<Vec<f32>>) {
    // COM MTA é exigido na thread que enumera sessões de áudio
    // (`list_active_audio_session_pids` usa CoCreateInstance). Sem isto, a
    // enumeração falha sempre e o mixer misturaria silêncio.
    let _com = ComInitGuard::init_multithreaded();
    let self_pid = current_process_id();
    let mut mixer_mode = false;
    let mut fast_session: Option<ProcessAudioCapture> = None;
    // Fallback para Windows sem loopback por processo (pré-19041): loopback de
    // endpoint via cpal (sem exclusão de eco, mas nunca silêncio).
    let mut endpoint_fallback: Option<SystemAudioCapture> = None;
    let mut app_sessions: HashMap<u32, (ProcessAudioCapture, std::sync::mpsc::Receiver<Vec<f32>>)> =
        HashMap::new();
    let mut failed_until: HashMap<u32, Instant> = HashMap::new();
    let mut last_topology = Instant::now() - TOPOLOGY_INTERVAL;

    while !stop_flag.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now.duration_since(last_topology) >= TOPOLOGY_INTERVAL {
            last_topology = now;
            let snapshot = build_process_snapshot_map();

            // Sem loopback por processo (fallback de endpoint ativo), o mixer é
            // impossível: permanece no endpoint (sem exclusão, mas com áudio).
            if !mixer_mode
                && endpoint_fallback.is_none()
                && has_third_party_excluded_process(&snapshot, self_pid)
            {
                fast_session.take();
                mixer_mode = true;
            }

            if !mixer_mode && fast_session.is_none() && endpoint_fallback.is_none() {
                match ProcessAudioCapture::start_with_mode(self_pid, false, frame_tx.clone()) {
                    Ok(session) => fast_session = Some(session),
                    Err(err) => {
                        tracing::warn!(
                            "[selective-sys] loopback por processo indisponível ({err}); usando endpoint"
                        );
                        match SystemAudioCapture::start(frame_tx.clone()) {
                            Ok(fallback) => endpoint_fallback = Some(fallback),
                            Err(fb_err) => {
                                tracing::warn!(
                                    "[selective-sys] fallback de endpoint falhou: {fb_err}"
                                );
                                failed_until.insert(self_pid, now + FAIL_COOLDOWN);
                            }
                        }
                    }
                }
            } else if mixer_mode {
                let audio_pids = list_active_audio_session_pids();
                let desired = compute_desired_roots(&audio_pids, &snapshot, self_pid);

                app_sessions.retain(|pid, _| desired.contains(pid));
                for root_pid in desired {
                    if app_sessions.contains_key(&root_pid) {
                        continue;
                    }
                    if failed_until.get(&root_pid).is_some_and(|&t| now < t) {
                        continue;
                    }
                    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<f32>>(16);
                    match ProcessAudioCapture::start_with_mode(root_pid, true, tx) {
                        Ok(session) => {
                            app_sessions.insert(root_pid, (session, rx));
                        }
                        Err(err) => {
                            tracing::debug!(
                                "[selective-sys] loopback do PID {root_pid} falhou: {err}"
                            );
                            failed_until.insert(root_pid, now + FAIL_COOLDOWN);
                        }
                    }
                }
            }
        }

        if mixer_mode {
            let tick_start = Instant::now();
            let mut mix = silence_frame();
            // Remove sessões cujo canal foi desconectado (processo encerrado).
            let mut dead: Vec<u32> = Vec::new();
            for (pid, (_, rx)) in app_sessions.iter() {
                let mut frames: Vec<Vec<f32>> = Vec::new();
                loop {
                    match rx.try_recv() {
                        Ok(frame) => frames.push(frame),
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            dead.push(*pid);
                            break;
                        }
                    }
                }
                // Evita descarte silencioso quando chegam múltiplos pacotes no mesmo tick;
                // limita o backlog a 2 frames para não acumular latência em rajadas.
                let start = frames.len().saturating_sub(2);
                for frame in &frames[start..] {
                    sum_mix_frames(&mut mix, frame);
                }
            }
            for pid in dead {
                app_sessions.remove(&pid);
            }
            let _ = frame_tx.try_send(mix);
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            let elapsed = tick_start.elapsed();
            if elapsed < MIX_TICK {
                thread::sleep(MIX_TICK - elapsed);
            }
        } else if stop_flag.load(Ordering::Relaxed) {
            break;
        } else {
            thread::sleep(MIX_TICK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_codec::OPUS_SAMPLE_RATE;

    fn snapshot_with(entries: &[(u32, u32, &str)]) -> HashMap<u32, (u32, String)> {
        entries
            .iter()
            .map(|(pid, ppid, exe)| (*pid, (*ppid, (*exe).to_owned())))
            .collect()
    }

    #[test]
    fn detects_third_party_voice_apps_but_ignores_own_tree() {
        // self=500 (salinha), filho próprio 501, Discord 400, helper do Discord 401.
        let snap = snapshot_with(&[
            (1, 0, "explorer.exe"),
            (400, 1, "Discord.exe"),
            (401, 400, "helper.exe"),
            (500, 1, "salinha-desktop.exe"),
            (501, 500, "child.exe"),
        ]);
        assert!(has_third_party_excluded_process(&snap, 500));

        let clean = snapshot_with(&[
            (1, 0, "explorer.exe"),
            (300, 1, "vlc.exe"),
            (500, 1, "salinha-desktop.exe"),
            (501, 500, "child.exe"),
        ]);
        assert!(!has_third_party_excluded_process(&clean, 500));
    }

    #[test]
    fn desired_roots_skip_excluded_and_group_same_binary() {
        let snap = snapshot_with(&[
            (1, 0, "explorer.exe"),
            (100, 1, "msedge.exe"),
            (101, 100, "msedge.exe"),
            (300, 1, "vlc.exe"),
            (400, 1, "Discord.exe"),
            (500, 1, "salinha-desktop.exe"),
        ]);
        // msedge (janela 100 + sessão 101), vlc, Discord excluído, self excluído.
        let desired = compute_desired_roots(&[101, 300, 400, 500], &snap, 500);
        assert_eq!(desired, HashSet::from([100, 300]));
        assert!(compute_desired_roots(&[0], &snap, 500).is_empty());
    }

    #[test]
    fn mix_sums_and_clamps_to_unit_range() {
        let mut mix = vec![0.5_f32, -0.9, 0.0];
        sum_mix_frames(&mut mix, &[0.7, -0.5, 0.25]);
        assert_eq!(mix, vec![1.0, -1.0, 0.25]);

        let mut short = vec![0.1_f32, 0.2, 0.3];
        sum_mix_frames(&mut short, &[0.1]);
        assert_eq!(short, vec![0.2, 0.2, 0.3]);
    }

    #[test]
    fn silence_frame_matches_opus_20ms_stereo() {
        assert_eq!(silence_frame().len(), OPUS_FRAME_SAMPLES);
        assert_eq!(OPUS_SAMPLE_RATE, 48_000);
    }
}
