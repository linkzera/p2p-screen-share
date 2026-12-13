use std::collections::HashSet;

pub const ECHO_EXCLUDED_APP_TOKENS: &[&str] = &[
    "discord",
    "betterdiscord",
    "vesktop",
    "salinha",
    "vesalinha",
    "@p2pdesktop",
];

const GENERIC_BINARIES: &[&str] = &["electron", "chromium", "chrome", "exe"];

const CMDLINE_TOKENS: &[&str] = &[
    "discorddevelopment",
    "discordcanary",
    "discordptb",
    "discord",
    "vesktop",
    "salinha-p2p",
    "salinha",
    "vesalinha",
    "@p2p/desktop",
    "@p2p\\desktop",
    "@p2pdesktop",
];

#[derive(Debug, Default, Clone)]
pub struct ExcludedAppCandidate<'a> {
    pub app_name: Option<&'a str>,
    pub binary: Option<&'a str>,
    pub node_name: Option<&'a str>,
    pub cmdline: Option<&'a str>,
    pub pid: Option<u32>,
    pub ancestor_pids: Option<&'a HashSet<u32>>,
    pub self_pid: Option<u32>,
}

fn normalize_identifier(value: Option<&str>) -> String {
    let Some(raw) = value else {
        return String::new();
    };
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return String::new();
    }
    let base = match trimmed.rfind(['/', '\\']) {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed.as_str(),
    };
    base.strip_suffix(".exe").unwrap_or(base).to_owned()
}

/// Parses the parent PID (ppid) from `/proc/<pid>/stat` content.
/// Uses `rfind(')')` so process names containing spaces or parentheses are handled safely.
pub fn parse_linux_proc_stat_ppid(stat_content: &str) -> Option<u32> {
    let close_paren = stat_content.rfind(')')?;
    let after_comm = stat_content[close_paren + 1..].trim();
    if after_comm.is_empty() {
        return None;
    }
    let ppid_str = after_comm.split_whitespace().nth(1)?;
    let ppid: u32 = ppid_str.parse().ok()?;
    (ppid > 0).then_some(ppid)
}

/// Walks `/proc/<pid>/stat` up to `max_depth` levels to collect ancestor PIDs.
pub fn read_linux_ancestor_pids(pid: u32, max_depth: usize) -> HashSet<u32> {
    let mut ancestors = HashSet::new();
    if pid == 0 {
        return ancestors;
    }

    let mut current = pid;
    for _ in 0..max_depth {
        let path = format!("/proc/{current}/stat");
        let Ok(content) = std::fs::read_to_string(path) else {
            break;
        };
        let Some(ppid) = parse_linux_proc_stat_ppid(&content) else {
            break;
        };
        if ppid == current || ancestors.contains(&ppid) {
            break;
        }
        ancestors.insert(ppid);
        current = ppid;
    }

    ancestors
}

/// Reads `/proc/<pid>/cmdline` and normalizes NUL separators to spaces.
pub fn read_linux_cmdline(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let text = String::from_utf8_lossy(&raw);
    let normalized: String = text
        .split('\0')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = normalized.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn is_leading_boundary(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b'/' | b'\\' | b'=' | b':' | b'"' | b'\'')
}

fn is_trailing_boundary(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b'/' | b'\\' | b'.' | b'"' | b'\'' | b':')
}

fn matches_cmdline_excluded(cmdline: &str) -> bool {
    let lower = cmdline.to_ascii_lowercase();
    let bytes = lower.as_bytes();

    for token in CMDLINE_TOKENS {
        let mut search_from = 0;
        while let Some(rel_idx) = lower[search_from..].find(token) {
            let start = search_from + rel_idx;
            let end = start + token.len();
            let left_ok = start == 0 || is_leading_boundary(bytes[start - 1]);
            let right_ok = end == bytes.len() || is_trailing_boundary(bytes[end]);
            if left_ok && right_ok {
                return true;
            }
            search_from = start + 1;
        }
    }

    false
}

/// Returns `true` if the audio source belongs to Discord, Vesktop, Salinha, or our own
/// process tree so it can be automatically excluded to prevent voice/stream echo.
/// Never inspects media/window titles so unrelated browsers playing videos are not muted.
pub fn is_echo_excluded_app(candidate: &ExcludedAppCandidate<'_>) -> bool {
    if let Some(self_pid) = candidate.self_pid.filter(|&p| p > 0) {
        if candidate.pid == Some(self_pid)
            || candidate
                .ancestor_pids
                .is_some_and(|ancestors| ancestors.contains(&self_pid))
        {
            return true;
        }
    }

    let identifiers = [
        normalize_identifier(candidate.app_name),
        normalize_identifier(candidate.binary),
        normalize_identifier(candidate.node_name),
    ];

    for id in identifiers.iter().filter(|id| !id.is_empty()) {
        if ECHO_EXCLUDED_APP_TOKENS
            .iter()
            .any(|token| id.contains(token))
        {
            return true;
        }
    }

    let normalized_binary = normalize_identifier(candidate.binary);
    let is_generic_or_empty =
        normalized_binary.is_empty() || GENERIC_BINARIES.contains(&normalized_binary.as_str());

    if is_generic_or_empty {
        if let Some(cmdline) = candidate.cmdline {
            if matches_cmdline_excluded(cmdline) {
                return true;
            }
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_discord_vesktop_and_salinha_identifiers() {
        assert!(is_echo_excluded_app(&ExcludedAppCandidate {
            app_name: Some("Discord"),
            ..Default::default()
        }));
        assert!(is_echo_excluded_app(&ExcludedAppCandidate {
            binary: Some(r"C:\Users\link\AppData\Local\Discord\Discord.exe"),
            ..Default::default()
        }));
        assert!(is_echo_excluded_app(&ExcludedAppCandidate {
            node_name: Some("vesktop-audio"),
            ..Default::default()
        }));
        assert!(is_echo_excluded_app(&ExcludedAppCandidate {
            binary: Some("/usr/bin/salinha-p2p"),
            ..Default::default()
        }));
    }

    #[test]
    fn excludes_betterdiscord_installer_and_runtime_names() {
        assert!(is_echo_excluded_app(&ExcludedAppCandidate {
            binary: Some(r"C:\Users\user\AppData\Local\BetterDiscord\BetterDiscord.exe"),
            ..Default::default()
        }));
        assert!(is_echo_excluded_app(&ExcludedAppCandidate {
            app_name: Some("BetterDiscord"),
            ..Default::default()
        }));
    }

    #[test]
    fn excludes_own_process_tree() {
        let mut ancestors = HashSet::new();
        ancestors.insert(4242);

        assert!(is_echo_excluded_app(&ExcludedAppCandidate {
            pid: Some(4242),
            self_pid: Some(4242),
            ..Default::default()
        }));
        assert!(is_echo_excluded_app(&ExcludedAppCandidate {
            pid: Some(9999),
            ancestor_pids: Some(&ancestors),
            self_pid: Some(4242),
            ..Default::default()
        }));
    }

    #[test]
    fn excludes_generic_electron_cmdline_without_false_positives() {
        assert!(is_echo_excluded_app(&ExcludedAppCandidate {
            binary: Some("electron"),
            cmdline: Some("/usr/lib/electron /opt/vesktop/app.asar"),
            ..Default::default()
        }));
        assert!(is_echo_excluded_app(&ExcludedAppCandidate {
            binary: Some("chrome.exe"),
            cmdline: Some(r"C:\app\@p2p\desktop\main.js"),
            ..Default::default()
        }));
        assert!(!is_echo_excluded_app(&ExcludedAppCandidate {
            app_name: Some("Firefox"),
            binary: Some("firefox"),
            cmdline: Some("/usr/lib/firefox/firefox https://discord.com"),
            ..Default::default()
        }));
        assert!(!is_echo_excluded_app(&ExcludedAppCandidate {
            binary: Some("electron"),
            cmdline: Some("/usr/lib/electron /opt/obsidian/app.asar"),
            ..Default::default()
        }));
    }

    #[test]
    fn parses_proc_stat_ppid_with_spaces_and_parens() {
        let stat = "1234 (Web Content (1)) S 567 1234 1234 0 -1";
        assert_eq!(parse_linux_proc_stat_ppid(stat), Some(567));
        assert_eq!(parse_linux_proc_stat_ppid("invalid"), None);
    }
}
