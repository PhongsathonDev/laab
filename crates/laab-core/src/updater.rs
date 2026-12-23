//! Self-updater compatible with Tauri's `latest.json` format and Minisign signatures.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use serde::{Deserialize, Serialize};

/// Minisign public key from `desktop/src-tauri/tauri.conf.json`.
pub const UPDATE_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDk0NUE3RTBEN0U5M0UxQUIKUldTcjRaTitEWDVhbEJiZHhPTjAwU3FHcG1uVktSdTJvTWFzRlJwNDM5bkJZb29Sc3QraEtqS1UK";

/// GitHub Releases `latest.json` endpoint from `desktop/src-tauri/tauri.conf.json`.
pub const UPDATE_ENDPOINT: &str =
    "https://github.com/softnetics/laab/releases/latest/download/latest.json";

/// Environment variable set on the spawned replacement process after a portable self-update
/// so it waits briefly for the exiting process to release the single-instance mutex.
pub const UPDATE_RESTART_WAIT_ENV: &str = "LAAB_UPDATE_RESTART_WAIT";

/// Preferred platform keys to look up in `latest.json` on Windows x86_64.
pub const WINDOWS_PLATFORM_KEYS: &[&str] = &[
    "windows-x86_64",
    "windows-x86_64-nsis",
    "windows-x86_64-portable",
];

/// Parsed `latest.json` release manifest.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LatestManifest {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub pub_date: Option<String>,
    #[serde(default)]
    pub platforms: HashMap<String, PlatformArtifact>,
}

/// A single platform entry inside `latest.json`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PlatformArtifact {
    pub url: String,
    pub signature: String,
}

/// Metadata for an available update newer than the running version.
#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub version: String,
    pub notes: Option<String>,
    pub url: String,
    pub signature: String,
    pub platform: String,
}

/// An update downloaded to disk and verified against the Minisign public key.
#[derive(Debug, Clone)]
pub struct DownloadedUpdate {
    pub version: String,
    pub notes: Option<String>,
    pub file_path: PathBuf,
    pub is_installer: bool,
}

/// Checks if a manifest offers a newer semver version for one of `platform_keys`.
pub fn select_update(
    current_version: &str,
    manifest: &LatestManifest,
    platform_keys: &[&str],
) -> Result<Option<UpdateInfo>> {
    let current = parse_version(current_version)
        .with_context(|| format!("invalid current version: {current_version}"))?;
    let latest = parse_version(&manifest.version)
        .with_context(|| format!("invalid manifest version: {}", manifest.version))?;
    if latest <= current {
        return Ok(None);
    }

    for &key in platform_keys {
        if let Some(art) = manifest.platforms.get(key) {
            return Ok(Some(UpdateInfo {
                version: manifest.version.trim_start_matches('v').to_string(),
                notes: manifest.notes.clone(),
                url: art.url.clone(),
                signature: art.signature.clone(),
                platform: key.to_string(),
            }));
        }
    }

    Err(anyhow!(
        "no Windows update artifact found in latest.json (version {})",
        manifest.version
    ))
}

fn parse_version(raw: &str) -> Result<Version> {
    let trimmed = raw.trim().trim_start_matches('v');
    Version::parse(trimmed).map_err(|e| anyhow!("{e}"))
}

/// Decodes a Minisign public key (either raw text or base64-encoded as in `tauri.conf.json`).
pub fn decode_public_key(pubkey: &str) -> Result<PublicKey> {
    let text = decode_maybe_base64(pubkey)?;
    PublicKey::decode(&text).map_err(|e| anyhow!("invalid minisign public key: {e}"))
}

/// Verifies `data` against a Minisign `signature` (raw text or base64-encoded)
/// and `pubkey` (raw text or base64-encoded).
pub fn verify_signature(data: &[u8], signature: &str, pubkey: &str) -> Result<()> {
    let pk = decode_public_key(pubkey)?;
    let sig_text = decode_maybe_base64(signature)?;
    let sig = Signature::decode(&sig_text).map_err(|e| anyhow!("invalid minisign signature: {e}"))?;
    pk.verify(data, &sig, false)
        .map_err(|e| anyhow!("signature verification failed: {e}"))
}

fn decode_maybe_base64(input: &str) -> Result<String> {
    let trimmed = input.trim();
    if trimmed.starts_with("untrusted comment:") {
        return Ok(trimmed.to_string());
    }
    let bytes = BASE64
        .decode(trimmed)
        .context("failed to decode base64 minisign data")?;
    String::from_utf8(bytes).context("minisign data is not valid UTF-8")
}

/// Returns true if the URL filename looks like an NSIS/WiX installer rather than a portable `.exe`.
pub fn is_installer_url(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    name.contains("setup") || name.contains("installer") || name.ends_with(".msi")
}

/// Fetches `latest.json` from `endpoint` and checks whether a newer Windows release exists.
pub async fn check_for_update(current_version: &str, endpoint: &str) -> Result<Option<UpdateInfo>> {
    let client = reqwest::Client::builder()
        .user_agent(format!("LAAB/{current_version}"))
        .build()
        .context("build HTTP client")?;
    let resp = client
        .get(endpoint)
        .send()
        .await
        .context("fetch latest.json")?;
    if !resp.status().is_success() {
        return Err(anyhow!("HTTP {} while checking updates", resp.status()));
    }
    let manifest: LatestManifest = resp.json().await.context("parse latest.json")?;
    select_update(current_version, &manifest, WINDOWS_PLATFORM_KEYS)
}

/// Downloads the update artifact, verifies its Minisign signature, and saves it to a temp file.
pub async fn download_and_verify(info: &UpdateInfo, pubkey: &str) -> Result<DownloadedUpdate> {
    if !info.url.starts_with("https://") {
        return Err(anyhow!("refusing non-https update URL"));
    }

    let client = reqwest::Client::builder()
        .user_agent(format!("LAAB/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .context("build HTTP client")?;
    let resp = client
        .get(&info.url)
        .send()
        .await
        .context("download update")?;
    if !resp.status().is_success() {
        return Err(anyhow!("HTTP {} while downloading update", resp.status()));
    }
    let bytes = resp.bytes().await.context("read update body")?;
    verify_signature(&bytes, &info.signature, pubkey)?;

    let is_installer = is_installer_url(&info.url);
    let ext = if info.url.to_ascii_lowercase().contains(".msi") {
        "msi"
    } else {
        "exe"
    };
    let dir = std::env::temp_dir().join("laab-updates");
    std::fs::create_dir_all(&dir).context("create update temp directory")?;
    let file_path = dir.join(format!("laab-{}.{ext}", info.version));
    std::fs::write(&file_path, &bytes).context("write verified update file")?;

    Ok(DownloadedUpdate {
        version: info.version.clone(),
        notes: info.notes.clone(),
        file_path,
        is_installer,
    })
}

fn restart_args(args: impl IntoIterator<Item = String>) -> Vec<String> {
    args.into_iter()
        .filter(|a| !a.trim_start().to_ascii_lowercase().starts_with("laab://"))
        .collect()
}

/// Launches the verified installer or atomically replaces the running portable executable
/// and spawns the new process. Callers should exit the current process on `Ok(())`.
pub fn apply_update_and_spawn(update: &DownloadedUpdate) -> Result<()> {
    if update.is_installer {
        let mut cmd = if update
            .file_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("msi"))
        {
            let mut c = std::process::Command::new("msiexec");
            c.arg("/i").arg(&update.file_path);
            c
        } else {
            std::process::Command::new(&update.file_path)
        };
        cmd.spawn().context("launch update installer")?;
        return Ok(());
    }

    let current_exe = std::env::current_exe().context("resolve current executable")?;
    let backup = old_exe_path(&current_exe);
    if backup.exists() {
        let _ = std::fs::remove_file(&backup);
    }
    std::fs::rename(&current_exe, &backup).context("move running exe to backup")?;
    if let Err(err) = std::fs::copy(&update.file_path, &current_exe) {
        // Restore original executable if copying the replacement fails.
        let _ = std::fs::rename(&backup, &current_exe);
        return Err(err).context("install new executable");
    }
    let _ = std::fs::remove_file(&update.file_path);

    let args = restart_args(std::env::args().skip(1));
    std::process::Command::new(&current_exe)
        .args(args)
        .env(UPDATE_RESTART_WAIT_ENV, "1")
        .spawn()
        .context("restart updated executable")?;
    Ok(())
}

/// Removes a leftover `.old` executable created during a previous self-update.
pub fn cleanup_old_exe() {
    if let Ok(exe) = std::env::current_exe() {
        let backup = old_exe_path(&exe);
        if backup.exists() {
            let _ = std::fs::remove_file(&backup);
        }
    }
}

fn old_exe_path(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    exe.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_manifest(version: &str) -> LatestManifest {
        let mut platforms = HashMap::new();
        platforms.insert(
            "windows-x86_64".into(),
            PlatformArtifact {
                url: format!("https://github.com/softnetics/laab/releases/download/v{version}/laab-{version}-setup.exe"),
                signature: "sig".into(),
            },
        );
        LatestManifest {
            version: version.into(),
            notes: Some("Fixed stuff".into()),
            pub_date: None,
            platforms,
        }
    }

    #[test]
    fn tauri_pubkey_decodes_cleanly() {
        let pk = decode_public_key(UPDATE_PUBKEY).expect("valid minisign pubkey");
        let _ = pk;
    }

    #[test]
    fn select_update_compares_semver() {
        let m = sample_manifest("0.2.0");
        let found = select_update("0.1.0", &m, WINDOWS_PLATFORM_KEYS)
            .unwrap()
            .expect("should find update");
        assert_eq!(found.version, "0.2.0");
        assert_eq!(found.platform, "windows-x86_64");

        assert!(select_update("0.2.0", &m, WINDOWS_PLATFORM_KEYS).unwrap().is_none());
        assert!(select_update("0.3.0", &m, WINDOWS_PLATFORM_KEYS).unwrap().is_none());
    }

    #[test]
    fn select_update_strips_v_prefix() {
        let m = sample_manifest("v1.0.1");
        let found = select_update("v1.0.0", &m, WINDOWS_PLATFORM_KEYS)
            .unwrap()
            .expect("should find update");
        assert_eq!(found.version, "1.0.1");
    }

    #[test]
    fn select_update_errors_when_windows_missing() {
        let mut platforms = HashMap::new();
        platforms.insert(
            "darwin-aarch64".into(),
            PlatformArtifact {
                url: "https://example.com/app.tar.gz".into(),
                signature: "sig".into(),
            },
        );
        let m = LatestManifest {
            version: "2.0.0".into(),
            notes: None,
            pub_date: None,
            platforms,
        };
        assert!(select_update("1.0.0", &m, WINDOWS_PLATFORM_KEYS).is_err());
    }

    #[test]
    fn verify_signature_rejects_bad_data() {
        assert!(verify_signature(b"hello", "not-a-valid-signature", UPDATE_PUBKEY).is_err());
    }

    #[test]
    fn detects_installer_vs_portable_urls() {
        assert!(is_installer_url("https://example.com/LAAB_0.2.0_x64-setup.exe"));
        assert!(is_installer_url("https://example.com/laab-installer.exe?token=1"));
        assert!(is_installer_url("https://example.com/laab.msi"));
        assert!(!is_installer_url("https://example.com/laab.exe"));
    }

    #[test]
    fn restart_args_strips_stale_deep_links() {
        let args = restart_args([
            "--demo".into(),
            "laab://chat/u123?message=m1".into(),
            "LAAB://chat/c456".into(),
            "--other".into(),
        ]);
        assert_eq!(args, vec!["--demo", "--other"]);
    }
}
