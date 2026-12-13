use std::collections::VecDeque;
use std::time::Instant;

use salinha_rtc::{QualityPreset, PROTOCOL_VERSION};

const MAX_LOG_LINES: usize = 200;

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
        let secs = self.started_at.elapsed().as_secs_f64();
        let line = format!("[+{secs:07.2}s] {}", msg.as_ref());
        if self.lines.len() >= MAX_LOG_LINES {
            self.lines.pop_front();
        }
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
        out.push_str(&format!("Sinalização: {signaling_url}\n"));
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
