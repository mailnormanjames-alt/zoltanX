//! Verify downloaded duration with ffmpeg (step 4.8). Mismatch by more than
//! ±2 s marks the download `failed` with reason `truncated` and deletes it.

use std::path::Path;
use std::process::Command;

use crate::constants::DURATION_TOLERANCE_S;
use crate::error::Result;

/// Pull the duration in seconds from ffmpeg's banner:
/// `Duration: 00:01:02.50, start: ...`.
pub fn parse_ffmpeg_duration(stderr: &str) -> Option<f64> {
    let idx = stderr.find("Duration:")?;
    let rest = stderr[idx + "Duration:".len()..].trim_start();
    let token = rest.split(',').next()?.trim();
    if token.starts_with("N/A") {
        return None;
    }
    let parts: Vec<&str> = token.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let h: f64 = parts[0].parse().ok()?;
    let m: f64 = parts[1].parse().ok()?;
    let s: f64 = parts[2].parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s)
}

/// True when the measured duration is within ±2 s of the expected value.
pub fn within_tolerance(expected_s: i64, actual_s: f64) -> bool {
    ((actual_s - expected_s as f64).abs()) <= DURATION_TOLERANCE_S as f64
}

/// Run `ffmpeg -hide_banner -i <file>` and read the duration from stderr.
/// ffmpeg exits non-zero because there is no output file; that is expected.
pub fn probe_duration(ffmpeg: &Path, file: &Path) -> Result<Option<f64>> {
    let mut cmd = Command::new(ffmpeg);
    cmd.arg("-hide_banner").arg("-i").arg(file);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd
        .output()
        .map_err(|e| crate::error::ZError::Download(format!("ffmpeg spawn: {e}")))?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    Ok(parse_ffmpeg_duration(&stderr))
}

/// Verify a finished file against the expected duration. `Err` means the
/// probe could not run; `Ok(false)` means the file is truncated.
pub fn verify_file(ffmpeg: &Path, file: &Path, expected_s: i64) -> Result<bool> {
    match probe_duration(ffmpeg, file)? {
        Some(actual) => Ok(within_tolerance(expected_s, actual)),
        None => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ffmpeg_banner_duration() {
        let stderr = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'clip.mp4':\n  Metadata:\n  Duration: 00:01:02.50, start: 0.000000, bitrate: 844 kb/s\n";
        let d = parse_ffmpeg_duration(stderr).unwrap();
        assert!((d - 62.5).abs() < 1e-6);
        assert!(parse_ffmpeg_duration("Duration: N/A, start: 0").is_none());
        assert!(parse_ffmpeg_duration("no duration here").is_none());
    }

    #[test]
    fn tolerance_is_plus_minus_two_seconds() {
        assert!(within_tolerance(60, 58.0));
        assert!(within_tolerance(60, 62.0));
        assert!(within_tolerance(60, 60.5));
        assert!(!within_tolerance(60, 57.9));
        assert!(!within_tolerance(60, 62.1));
    }
}
