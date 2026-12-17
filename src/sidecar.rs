use std::path::{Path, PathBuf};
use std::process::Command;

use crate::crawl::http::Http;
use crate::error::{Result as ZResult, ZError};

pub const YT_DLP: &str = "yt-dlp";
pub const FFMPEG: &str = "ffmpeg";
pub const YT_DLP_LATEST_URL: &str =
    "https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest";

/// Version strings found at boot. `None` means the sidecar is missing or broken.
#[derive(Debug, Clone, Default)]
pub struct Sidecars {
    #[allow(dead_code)] // shown on the download screen (Phase 4)
    pub yt_dlp: Option<String>,
    #[allow(dead_code)] // shown on the download screen (Phase 4)
    pub ffmpeg: Option<String>,
}

impl Sidecars {
    /// Downloads need both sidecars. The download UI asks this before it enables.
    #[allow(dead_code)] // gates the download UI (Phase 4)
    pub fn download_ready(&self) -> bool {
        self.yt_dlp.is_some() && self.ffmpeg.is_some()
    }

    #[allow(dead_code)] // names the missing sidecar on the download screen (Phase 4)
    pub fn missing(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.yt_dlp.is_none() {
            out.push(YT_DLP);
        }
        if self.ffmpeg.is_none() {
            out.push(FFMPEG);
        }
        out
    }
}

/// Folder that holds the app exe. Tauri copies the sidecars beside it at build time.
pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn exe_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Full path of a bundled sidecar beside the app exe.
#[allow(dead_code)] // used by the resolve and download steps
pub fn binary_path(name: &str) -> PathBuf {
    exe_dir().join(exe_name(name))
}

/// Run `<bin> <flag>` and return the version string. None on missing file, spawn error or bad exit.
pub fn probe_bin(path: &Path, flag: &str, name: &str) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    let mut cmd = Command::new(path);
    cmd.arg(flag);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_version(name, &String::from_utf8_lossy(&out.stdout))
}

/// Pull the version token out of `--version` stdout.
pub fn parse_version(name: &str, stdout: &str) -> Option<String> {
    let first = stdout.lines().next()?.trim();
    if first.is_empty() {
        return None;
    }
    match name {
        FFMPEG => {
            // "ffmpeg version N-125505-gc57660fb18-20260708 Copyright (c) ..."
            let rest = first.strip_prefix("ffmpeg version ")?;
            rest.split_whitespace().next().map(str::to_string)
        }
        _ => Some(first.to_string()),
    }
}

/// Compare yt-dlp date versions (`2026.12.12`). True only when `latest` is
/// strictly newer. Unparseable input never reports outdated.
pub fn version_is_newer(latest: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        let s = s.trim().trim_start_matches('v');
        s.split('.')
            .map_while(|p| p.trim().parse::<u64>().ok())
            .collect()
    };
    let a = parse(latest);
    let b = parse(current);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}

/// Pull `tag_name` out of the GitHub release JSON.
pub fn parse_latest_tag(body: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let tag = v.get("tag_name")?.as_str()?.trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

/// Launch-time version check (step 8.3): ask GitHub for the latest yt-dlp tag.
pub async fn fetch_latest_yt_dlp(http: &Http) -> ZResult<String> {
    let resp = http.get(YT_DLP_LATEST_URL, None).await?;
    if resp.status != 200 {
        return Err(ZError::Http(format!(
            "yt-dlp release check HTTP {}",
            resp.status
        )));
    }
    parse_latest_tag(&resp.body)
        .ok_or_else(|| ZError::Http("yt-dlp release check: no tag_name".into()))
}

/// One-click update (step 8.3): run `yt-dlp -U` and return the new version.
pub fn run_yt_dlp_update(path: &Path) -> std::result::Result<String, String> {
    if !path.is_file() {
        return Err("yt-dlp binary is missing".into());
    }
    let mut cmd = Command::new(path);
    cmd.arg("-U");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| format!("yt-dlp -U: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if !out.status.success() {
        let msg = format!("{stdout}\n{stderr}");
        let msg = msg.trim().to_string();
        return Err(if msg.is_empty() {
            "yt-dlp -U failed".into()
        } else {
            msg
        });
    }
    probe_bin(path, "--version", YT_DLP)
        .or_else(|| {
            stdout
                .lines()
                .rev()
                .find_map(|l| l.split_whitespace().last().map(str::to_string))
        })
        .ok_or_else(|| "yt-dlp -U finished but no version was reported".to_string())
}

/// Probe both sidecars from the folder beside the app exe.
pub fn probe() -> Sidecars {
    probe_in(&exe_dir())
}

pub fn probe_in(dir: &Path) -> Sidecars {
    Sidecars {
        yt_dlp: probe_bin(&dir.join(exe_name(YT_DLP)), "--version", YT_DLP),
        ffmpeg: probe_bin(&dir.join(exe_name(FFMPEG)), "-version", FFMPEG),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_yt_dlp_version() {
        assert_eq!(parse_version(YT_DLP, "2026.12.12\r\n").as_deref(), Some("2026.12.12"));
        assert_eq!(parse_version(YT_DLP, ""), None);
    }

    #[test]
    fn parses_ffmpeg_version() {
        let out = "ffmpeg version N-125505-gc57660fb18-20260708 Copyright (c) 2000-2026 the FFmpeg developers\n  built with gcc";
        assert_eq!(parse_version(FFMPEG, out).as_deref(), Some("N-125505-gc57660fb18-20260708"));
        assert_eq!(parse_version(FFMPEG, "not ffmpeg"), None);
    }

    #[test]
    fn missing_binary_is_none_and_blocks_downloads() {
        let dir = std::env::temp_dir().join("zoltan-sidecar-empty");
        let _ = std::fs::create_dir_all(&dir);
        let s = probe_in(&dir);
        assert!(s.yt_dlp.is_none() && s.ffmpeg.is_none());
        assert!(!s.download_ready());
        assert_eq!(s.missing(), vec![YT_DLP, FFMPEG]);
    }

    #[test]
    fn version_compare_detects_newer_yt_dlp() {
        assert!(version_is_newer("2026.12.14", "2026.12.12"));
        assert!(version_is_newer("2027.01.02", "2026.12.31"));
        assert!(version_is_newer("2026.12.12.1", "2026.12.12"));
        assert!(!version_is_newer("2026.12.12", "2026.12.12"));
        assert!(!version_is_newer("2026.12.10", "2026.12.12"));
        assert!(!version_is_newer("nightly", "2026.12.12"));
        assert!(!version_is_newer("2026.12.14", "garbage"));
    }

    #[test]
    fn parses_latest_release_tag_and_rejects_bad_json() {
        assert_eq!(
            parse_latest_tag(r#"{"tag_name":"2026.12.14","name":"x"}"#).as_deref(),
            Some("2026.12.14")
        );
        assert_eq!(parse_latest_tag("{}"), None);
        assert_eq!(parse_latest_tag(r#"{"tag_name":"  "}"#), None);
        assert_eq!(parse_latest_tag("not json"), None);
    }

    #[test]
    fn probes_bundled_binaries_when_present() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("binaries");
        let yt = dir.join(format!("{YT_DLP}-x86_64-pc-windows-msvc.exe"));
        let ff = dir.join(format!("{FFMPEG}-x86_64-pc-windows-msvc.exe"));
        if yt.is_file() {
            let v = probe_bin(&yt, "--version", YT_DLP).expect("yt-dlp --version");
            assert!(!v.is_empty());
        }
        if ff.is_file() {
            let v = probe_bin(&ff, "-version", FFMPEG).expect("ffmpeg -version");
            assert!(!v.is_empty());
        }
    }
}
