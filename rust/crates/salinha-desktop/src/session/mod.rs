use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::thread;

use eframe::egui;
use tokio::sync::mpsc;

mod media_worker;
mod signaling_loop;
mod state;

pub use state::{
    ConnectionStatus, PeerRtcState, RemotePeerView, SessionCommand, SessionSnapshot,
    SharedVideoFrame,
};
pub(crate) use state::{PREVIEW_MODE_FULL, PREVIEW_MODE_LOW, PREVIEW_MODE_OFF};

pub struct SessionController {
    cmd_tx: mpsc::UnboundedSender<SessionCommand>,
    snapshot: Arc<Mutex<SessionSnapshot>>,
    _worker: Option<thread::JoinHandle<()>>,
}

impl SessionController {
    pub fn new(egui_ctx: egui::Context, preview_mode: Arc<AtomicU32>) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let snapshot = Arc::new(Mutex::new(SessionSnapshot::default()));
        let snap_clone = Arc::clone(&snapshot);

        let handle = thread::Builder::new()
            .name("salinha-session".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .expect("create tokio runtime");
                rt.block_on(signaling_loop::run_session_loop(
                    cmd_rx,
                    snap_clone,
                    egui_ctx,
                    preview_mode,
                ));
            })
            .expect("spawn session thread");

        Self {
            cmd_tx,
            snapshot,
            _worker: Some(handle),
        }
    }

    pub fn send(&self, cmd: SessionCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn command_sender(&self) -> mpsc::UnboundedSender<SessionCommand> {
        self.cmd_tx.clone()
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        self.snapshot.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl Drop for SessionController {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(SessionCommand::Shutdown);
        if let Some(handle) = self._worker.take() {
            let _ = handle.join();
        }
    }
}
