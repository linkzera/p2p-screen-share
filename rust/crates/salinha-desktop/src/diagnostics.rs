use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use salinha_rtc::{QualityPreset, PROTOCOL_VERSION};
use tracing_subscriber::fmt::MakeWriter;

use crate::config::parse_signaling_url;

const MAX_LOG_LINES: usize = 200;
pub const LOG_MAX_BYTES: u64 = 1024 * 1024;

pub fn log_file_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("salinha-p2p").join("logs").join("salinha.log"))
}

fn rotate_log_if_needed(path: &Path) {
    let Ok(metadata) = std::fs::metadata(path) else {
        return;
    };
    if metadata.len() < LOG_MAX_BYTES {
        return;
    }
    let rotated = path.with_extension("log.1");
    let _ = std::fs::remove_file(&rotated);
    let _ = std::fs::rename(path, rotated);
}

fn open_log_append(path: &Path) -> Option<File> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    rotate_log_if_needed(path);
    OpenOptions::new().create(true).append(true).open(path).ok()
}

/// `MakeWriter` do `tracing-subscriber` que anexa tudo no mesmo
/// `salinha.log` (com rotação de 1 MB), best-effort e sem pânico.
#[derive(Debug, Default, Clone, Copy)]
pub struct FileLogMakeWriter;

pub struct FileLogWriter {
    path: Option<PathBuf>,
    file: Option<File>,
}

impl FileLogWriter {
    fn new() -> Self {
        let path = log_file_path();
        let file = path.as_deref().and_then(open_log_append);
        Self { path, file }
    }

    fn reopen(&mut self) {
        self.file = self.path.as_deref().and_then(open_log_append);
    }
}

impl Write for FileLogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(file) = self.file.as_ref() {
            let current = file.metadata().map(|m| m.len()).unwrap_or(0);
            if current.saturating_add(buf.len() as u64) >= LOG_MAX_BYTES {
                self.file = None;
                if let Some(path) = self.path.as_deref() {
                    // Rotação fora do handle aberto (rename com destino já removido).
                    rotate_log_if_needed(path);
                }
                self.reopen();
            }
        } else {
            self.reopen();
        }
        if let Some(file) = self.file.as_mut() {
            let _ = file.write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

static SHARED_LOG_WRITER: std::sync::OnceLock<std::sync::Mutex<FileLogWriter>> =
    std::sync::OnceLock::new();

pub struct LockedFileLogWriter;

impl Write for LockedFileLogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let writer = SHARED_LOG_WRITER.get_or_init(|| std::sync::Mutex::new(FileLogWriter::new()));
        if let Ok(mut guard) = writer.lock() {
            guard.write(buf)
        } else {
            Ok(buf.len())
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(writer) = SHARED_LOG_WRITER.get() {
            if let Ok(mut guard) = writer.lock() {
                return guard.flush();
            }
        }
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for FileLogMakeWriter {
    type Writer = LockedFileLogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        LockedFileLogWriter
    }
}

#[derive(Debug, Clone)]
pub struct DiagnosticsLog {
    started_at: Instant,
    lines: VecDeque<String>,
}

impl Default for DiagnosticsLog {
    fn default() -> Self {
        Self {
            started_at: Instant::now(),
            lines: VecDeque::with_capacity(MAX_LOG_LINES),
        }
    }
}

impl DiagnosticsLog {
    /// Appends a sanitized operational log line (never pass passwords, tokens, or SDPs).
    pub fn push(&mut self, msg: impl AsRef<str>) {
        let text = msg.as_ref();
        let secs = self.started_at.elapsed().as_secs_f64();
        let line = format!("[+{secs:07.2}s] {text}");
        if self.lines.len() >= MAX_LOG_LINES {
            self.lines.pop_front();
        }
        // O FileLogMakeWriter do tracing já persiste em salinha.log sem I/O síncrono sob lock de snapshot.
        tracing::info!(target: "salinha_diag", "{text}");
        self.lines.push_back(line);
    }

    pub fn format_report(
        &self,
        signaling_url: &str,
        room_code: Option<&str>,
        peer_id: Option<&str>,
        quality: QualityPreset,
        peer_count: usize,
    ) -> String {
        let mut out = String::new();
        out.push_str("=== Salinha P2P (Rust) Diagnóstico ===\n");
        out.push_str(&format!(
            "Versão: {} | Protocolo: v{} | OS: {} ({})\n",
            env!("CARGO_PKG_VERSION"),
            PROTOCOL_VERSION,
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        // Só o host (nunca userinfo/credenciais embutidas na URL digitada).
        let signaling_host = parse_signaling_url(signaling_url)
            .map(|parsed| parsed.host)
            .unwrap_or_else(|| "<url-invalida>".to_owned());
        out.push_str(&format!("Sinalização: {signaling_host}\n"));
        out.push_str(&format!(
            "Sala: {} | PeerId: {} | Peers: {} | Qualidade: {}\n",
            room_code.unwrap_or("-"),
            peer_id.unwrap_or("-"),
            peer_count,
            quality.label()
        ));
        out.push_str("--- Eventos ---\n");
        for line in &self.lines {
            out.push_str(line);
            out.push('\n');
        }
        out
    }
}
