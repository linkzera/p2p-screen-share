#![cfg(target_os = "linux")]

use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use salinha_media::{
    list_audio_apps, supports_app_audio_isolation, supports_system_audio, AudioCapture,
    AudioCaptureMode, OPUS_FRAME_SAMPLES,
};

struct DetachedPlayer {
    pid: u32,
}

impl Drop for DetachedPlayer {
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .args(["-TERM", &self.pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Spawna `gst-launch-1.0` desacoplado (reparentado para systemd/init) para que
/// não tenha `self_pid` como ancestral e não seja excluído pelo filtro anti-eco.
fn spawn_test_tone_player() -> DetachedPlayer {
    let output = Command::new("sh")
        .args([
            "-c",
            "nohup gst-launch-1.0 -q audiotestsrc wave=sine freq=440 volume=0.04 ! audio/x-raw,rate=48000,channels=2 ! pulsesink </dev/null >/dev/null 2>&1 & echo $!",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .expect("falha ao iniciar gst-launch-1.0 desacoplado");
    assert!(output.status.success(), "sh falhou ao iniciar player");
    let pid: u32 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .expect("PID inválido retornado pelo shell");
    DetachedPlayer { pid }
}

fn measure_capture_peak(rx: &mpsc::Receiver<Vec<f32>>, duration: Duration) -> (usize, f32) {
    let deadline = Instant::now() + duration;
    let mut frames = 0usize;
    let mut max_abs = 0.0_f32;

    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining.min(Duration::from_millis(100))) {
            Ok(frame) => {
                assert_eq!(frame.len(), OPUS_FRAME_SAMPLES);
                frames += 1;
                for sample in frame {
                    let abs = sample.abs();
                    if abs > max_abs {
                        max_abs = abs;
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    (frames, max_abs)
}

#[test]
#[ignore = "requer sessão PipeWire/PulseAudio ao vivo e gst-launch-1.0"]
fn live_pipewire_system_and_per_app_capture() {
    assert!(
        supports_system_audio(),
        "supports_system_audio() deveria ser true"
    );
    assert!(
        supports_app_audio_isolation(),
        "supports_app_audio_isolation() deveria ser true"
    );

    let player = spawn_test_tone_player();
    let player_pid = player.pid;

    // Aguarda o stream do player aparecer no grafo PipeWire.
    let mut found_in_list = false;
    for _ in 0..30 {
        let apps = list_audio_apps();
        if apps.iter().any(|a| a.pid == player_pid) {
            found_in_list = true;
            println!("[live] list_audio_apps encontrou PID {player_pid}: {apps:?}");
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    assert!(
        found_in_list,
        "list_audio_apps() não encontrou o player real (PID {player_pid})"
    );

    // 1. Captura do sistema inteiro (PipeWire seletivo com exclusão de eco)
    let (sys_tx, sys_rx) = mpsc::sync_channel(64);
    let sys_cap = AudioCapture::start(AudioCaptureMode::System, sys_tx)
        .expect("AudioCapture::start(System) falhou");
    let (sys_frames, sys_peak) = measure_capture_peak(&sys_rx, Duration::from_millis(1500));
    println!("[live] System capture: frames={sys_frames}, peak={sys_peak:.4}");
    assert!(
        sys_frames >= 10,
        "poucos frames na captura de sistema: {sys_frames}"
    );
    assert!(
        sys_peak > 0.005,
        "áudio de sistema veio silencioso (peak={sys_peak:.6})"
    );
    drop(sys_cap);

    // 2. Captura isolada por aplicativo (PID do player)
    let (app_tx, app_rx) = mpsc::sync_channel(64);
    let app_cap = AudioCapture::start(AudioCaptureMode::App(player_pid), app_tx)
        .expect("AudioCapture::start(App) falhou");
    let (app_frames, app_peak) = measure_capture_peak(&app_rx, Duration::from_millis(1500));
    println!("[live] App capture (PID {player_pid}): frames={app_frames}, peak={app_peak:.4}");
    assert!(
        app_frames >= 10,
        "poucos frames na captura por app: {app_frames}"
    );
    assert!(
        app_peak > 0.005,
        "áudio por app veio silencioso (peak={app_peak:.6})"
    );

    // 3. Encerra o player e confirma que a captura não desconecta quando ociosa (> 2s)
    drop(player);
    thread::sleep(Duration::from_millis(2300));
    assert!(
        !matches!(app_rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)),
        "captura desconectou indevidamente quando ociosa"
    );
    drop(app_cap);
}
