#[cfg(target_os = "windows")]
use futures_util::StreamExt;
use semver::Version;
#[cfg(target_os = "windows")]
use serde::Deserialize;
#[cfg(target_os = "windows")]
use sha2::{Digest, Sha256};
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
use std::process::{Command, Stdio};
#[cfg(target_os = "windows")]
use std::thread;
use std::time::Duration;
#[cfg(target_os = "windows")]
use std::time::Instant;

const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/linkzera/salinha-p2p-releases/releases/latest";
pub const RELEASES_URL: &str = "https://github.com/linkzera/salinha-p2p-releases/releases/latest";
#[cfg(target_os = "windows")]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
#[cfg(target_os = "windows")]
const MAX_UPDATE_SIZE: usize = 100 * 1024 * 1024;
#[cfg(target_os = "windows")]
const UPDATER_START_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const CHECK_INTERVAL: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateNotice {
    pub version: String,
    download_url: String,
    sha256: String,
}

#[cfg(target_os = "windows")]
#[derive(Deserialize)]
struct LatestRelease {
    tag_name: String,
    assets: Vec<ReleaseAsset>,
}

#[cfg(target_os = "windows")]
#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    digest: Option<String>,
}

pub fn check_for_update() -> Option<UpdateNotice> {
    check_for_update_detailed().ok().flatten()
}

/// Como [`check_for_update`], mas distingue "já atualizado" (`Ok(None)`)
/// de falha de rede/validação (`Err`) — usado pelo botão manual da topbar.
pub fn check_for_update_detailed() -> Result<Option<UpdateNotice>, String> {
    #[cfg(not(target_os = "windows"))]
    {
        Err("A verificação de atualização está disponível somente no Windows.".to_owned())
    }

    #[cfg(target_os = "windows")]
    {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "Não foi possível iniciar a verificação de atualização.".to_owned())?;

        runtime.block_on(async {
            let client = reqwest::Client::builder()
                .user_agent(concat!("Salinha-P2P/", env!("CARGO_PKG_VERSION")))
                .timeout(REQUEST_TIMEOUT)
                .build()
                .map_err(|_| {
                    "Não foi possível preparar a verificação de atualização.".to_owned()
                })?;
            let response = client
                .get(LATEST_RELEASE_API)
                .header("Accept", "application/vnd.github+json")
                .send()
                .await
                .map_err(|_| "Falha ao contatar o servidor de atualizações.".to_owned())?;
            let response = response
                .error_for_status()
                .map_err(|_| "O servidor de atualizações respondeu com erro.".to_owned())?;
            let release = response
                .json::<LatestRelease>()
                .await
                .map_err(|_| "Resposta de atualização inválida.".to_owned())?;

            let Some(mut notice) =
                update_notice_if_newer(env!("CARGO_PKG_VERSION"), &release.tag_name)
            else {
                return Ok(None);
            };
            let asset_name = format!("Salinha-P2P-{}-windows-x86_64.exe", notice.version);
            let asset = release
                .assets
                .iter()
                .find(|asset| asset.name == asset_name)
                .ok_or_else(|| "O instalador da nova versão não foi encontrado.".to_owned())?;
            let digest = asset
                .digest
                .as_deref()
                .and_then(|digest| digest.strip_prefix("sha256:"))
                .ok_or_else(|| "O instalador da nova versão não tem checksum.".to_owned())?;
            if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err("O checksum da atualização é inválido.".to_owned());
            }

            notice.download_url = format!(
                "https://github.com/linkzera/salinha-p2p-releases/releases/download/v{}/{}",
                notice.version, asset_name
            );
            notice.sha256 = digest.to_ascii_lowercase();
            Ok(Some(notice))
        })
    }
}

fn update_notice_if_newer(current: &str, latest_tag: &str) -> Option<UpdateNotice> {
    let latest = latest_tag.strip_prefix('v').unwrap_or(latest_tag);
    let current_version = Version::parse(current).ok()?;
    let latest_version = Version::parse(latest).ok()?;

    (latest_version > current_version).then(|| UpdateNotice {
        version: latest_version.to_string(),
        download_url: String::new(),
        sha256: String::new(),
    })
}

#[allow(dead_code)]
pub fn download_and_schedule_update(notice: &UpdateNotice) -> Result<(), String> {
    download_and_schedule_update_with_progress(notice, None)
}

pub fn download_and_schedule_update_with_progress(
    notice: &UpdateNotice,
    progress: Option<&(dyn Fn(u8) + Send + Sync)>,
) -> Result<(), String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (notice, progress);
        return Err("A atualização automática está disponível somente no Windows.".to_owned());
    }

    #[cfg(target_os = "windows")]
    {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "Não foi possível iniciar o download da atualização.".to_owned())?;
        let bytes = runtime.block_on(async {
            let client = reqwest::Client::builder()
                .user_agent(concat!("Salinha-P2P/", env!("CARGO_PKG_VERSION")))
                .timeout(Duration::from_secs(180))
                .build()
                .map_err(|_| "Não foi possível preparar o download.".to_owned())?;
            let response = client
                .get(&notice.download_url)
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(|_| "Falha ao baixar a atualização.".to_owned())?;
            if response
                .content_length()
                .is_some_and(|length| length > MAX_UPDATE_SIZE as u64)
            {
                return Err("O arquivo de atualização excede o tamanho permitido.".to_owned());
            }
            let total = response.content_length();
            if let Some(callback) = progress {
                callback(0);
            }
            let mut stream = response.bytes_stream();
            let mut bytes = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk =
                    chunk.map_err(|_| "Falha ao receber o arquivo de atualização.".to_owned())?;
                if bytes.len().saturating_add(chunk.len()) > MAX_UPDATE_SIZE {
                    return Err("O arquivo de atualização excede o tamanho permitido.".to_owned());
                }
                bytes.extend_from_slice(&chunk);
                if let (Some(callback), Some(total)) = (progress, total) {
                    if let Some(percent) =
                        (bytes.len() as u64).saturating_mul(100).checked_div(total)
                    {
                        callback(percent.min(100) as u8);
                    }
                }
            }
            if bytes.is_empty() {
                return Err("O arquivo de atualização tem um tamanho inválido.".to_owned());
            }
            if let Some(callback) = progress {
                callback(100);
            }
            Ok::<Vec<u8>, String>(bytes)
        })?;

        let digest = format!("{:x}", Sha256::digest(&bytes));
        if digest != notice.sha256 {
            return Err("A verificação de integridade da atualização falhou.".to_owned());
        }

        let executable = std::env::current_exe()
            .map_err(|_| "Não foi possível localizar o aplicativo instalado.".to_owned())?;
        let parent = executable
            .parent()
            .ok_or_else(|| "Não foi possível localizar a pasta do aplicativo.".to_owned())?;
        let staged = parent.join(format!(".salinha-p2p-update-{}.exe", notice.version));
        std::fs::write(&staged, &bytes)
            .map_err(|_| "Sem permissão para preparar a atualização nesta pasta.".to_owned())?;

        let script =
            std::env::temp_dir().join(format!("salinha-update-{}.ps1", std::process::id()));
        let ready =
            std::env::temp_dir().join(format!("salinha-update-ready-{}.txt", std::process::id()));
        std::fs::write(&script, UPDATE_SCRIPT).map_err(|_| {
            let _ = std::fs::remove_file(&staged);
            "Não foi possível preparar a instalação da atualização.".to_owned()
        })?;

        let mut child = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&script)
            .arg(&staged)
            .arg(&executable)
            .arg(&ready)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|_| {
                let _ = std::fs::remove_file(&staged);
                let _ = std::fs::remove_file(&script);
                let _ = std::fs::remove_file(&ready);
                "Não foi possível iniciar o instalador da atualização.".to_owned()
            })?;

        let deadline = Instant::now() + UPDATER_START_TIMEOUT;
        loop {
            if ready.exists() {
                let _ = std::fs::remove_file(&ready);
                return Ok(());
            }
            let updater_running = match child.try_wait() {
                Ok(Some(_)) => false,
                Ok(None) => true,
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = std::fs::remove_file(&staged);
                    let _ = std::fs::remove_file(&script);
                    let _ = std::fs::remove_file(&ready);
                    return Err(
                        "Não foi possível confirmar o instalador da atualização.".to_owned()
                    );
                }
            };
            if !updater_running {
                let _ = std::fs::remove_file(&staged);
                let _ = std::fs::remove_file(&script);
                let _ = std::fs::remove_file(&ready);
                return Err("O instalador não iniciou; baixe a atualização manualmente.".to_owned());
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&staged);
                let _ = std::fs::remove_file(&script);
                let _ = std::fs::remove_file(&ready);
                return Err("O instalador não confirmou a atualização.".to_owned());
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(target_os = "windows")]
const UPDATE_SCRIPT: &str = r#"
param([string]$Staged, [string]$Target, [string]$Ready)
$ErrorActionPreference = 'Stop'
$Backup = "$Target.salinha-backup"
function Test-AppRunning {
    $targetName = [System.IO.Path]::GetFileNameWithoutExtension($Target)
    foreach ($process in [System.Diagnostics.Process]::GetProcessesByName($targetName)) {
        try {
            if ([System.IO.Path]::GetFullPath($process.MainModule.FileName) -ieq [System.IO.Path]::GetFullPath($Target)) {
                return $true
            }
        } catch {
            # If we cannot identify a same-named process, wait rather than risk
            # replacing an executable that may still be in use.
            return $true
        } finally {
            $process.Dispose()
        }
    }
    return $false
}
try {
    while (Test-AppRunning) {
        if (-not (Test-Path -LiteralPath $Ready)) {
            [System.IO.File]::WriteAllText($Ready, 'ready')
        }
        Start-Sleep -Milliseconds 500
    }
    if (Test-Path -LiteralPath $Backup) {
        Remove-Item -LiteralPath $Backup -Force
    }
    Move-Item -LiteralPath $Target -Destination $Backup -Force
    try {
        Move-Item -LiteralPath $Staged -Destination $Target -Force
        Start-Process -FilePath $Target
        Remove-Item -LiteralPath $Backup -Force
    } catch {
        if (Test-Path -LiteralPath $Target) {
            Remove-Item -LiteralPath $Target -Force
        }
        if (Test-Path -LiteralPath $Backup) {
            Move-Item -LiteralPath $Backup -Destination $Target -Force
        }
        throw
    }
} finally {
    Remove-Item -LiteralPath $Staged -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $Ready -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifies_when_latest_release_is_newer() {
        assert_eq!(
            update_notice_if_newer("0.5.2", "v0.5.3"),
            Some(UpdateNotice {
                version: "0.5.3".to_owned(),
                download_url: String::new(),
                sha256: String::new(),
            })
        );
    }

    #[test]
    fn does_not_notify_for_current_or_older_versions() {
        assert_eq!(update_notice_if_newer("0.5.3", "v0.5.3"), None);
        assert_eq!(update_notice_if_newer("0.5.3", "v0.5.2"), None);
    }

    #[test]
    fn ignores_invalid_release_tags() {
        assert_eq!(update_notice_if_newer("0.5.3", "latest"), None);
    }
}
