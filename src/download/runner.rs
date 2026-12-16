//! yt-dlp download runner (step 4.2), cancel (4.6) and resume (4.7).

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use crate::download::progress::{self, Progress};
use crate::download::writer;
use crate::error::Result;

pub const FORMAT_SELECTOR: &str = "bv*[ext=mp4]+ba[ext=m4a]/b[ext=mp4]/b";

/// What one download run needs.
pub struct RunSpec<'a> {
    pub yt_dlp: &'a Path,
    pub url: &'a str,
    pub referer: &'a str,
    pub cookies: Option<&'a Path>,
    pub final_path: &'a Path,
}

/// yt-dlp arguments: `-c --no-playlist --newline --referer <post> --cookies <jar>
/// -f "<format>" -o "<dir>/<slug>.part" <url>`.
pub fn args(spec: &RunSpec<'_>) -> Vec<String> {
    let part = writer::part_path(spec.final_path);
    let mut args: Vec<String> = vec![
        "-c".into(),
        "--no-playlist".into(),
        "--newline".into(),
        "--referer".into(),
        spec.referer.into(),
    ];
    if let Some(jar) = spec.cookies {
        args.push("--cookies".into());
        args.push(jar.to_string_lossy().into_owned());
    }
    args.push("-f".into());
    args.push(FORMAT_SELECTOR.into());
    args.push("-o".into());
    args.push(part.to_string_lossy().into_owned());
    args.push(spec.url.into());
    args
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEnd {
    Done,
    Cancelled,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub end: RunEnd,
    pub bytes_part: u64,
}

/// Run yt-dlp for one download. Creates the `.part` before spawning. On
/// cancel or failure the child is killed and the `.part` is deleted. On
/// success the `.part` stays for verify; the caller renames or deletes it.
pub fn run(
    spec: &RunSpec<'_>,
    cancel: Option<&AtomicBool>,
    mut on_progress: impl FnMut(Progress),
) -> Result<RunOutcome> {
    if !spec.yt_dlp.is_file() {
        return Err(crate::error::ZError::Download(format!(
            "yt-dlp missing at {}",
            spec.yt_dlp.display()
        )));
    }
    // Rule: `.part` before downloads.
    writer::create_part(spec.final_path)?;

    let mut cmd = Command::new(spec.yt_dlp);
    cmd.args(args(spec))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| crate::error::ZError::Download(format!("yt-dlp spawn: {e}")))?;

    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");

    let (tx, rx) = mpsc::channel::<String>();
    let out_reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(std::result::Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let err_reader = std::thread::spawn(move || {
        let mut tail = String::new();
        for line in BufReader::new(stderr).lines().map_while(std::result::Result::ok) {
            tail.push_str(&line);
            tail.push('\n');
            if tail.len() > 4096 {
                let cut = tail.len() - 4096;
                let cut = (cut..tail.len())
                    .find(|i| tail.is_char_boundary(*i))
                    .unwrap_or(tail.len());
                tail.drain(..cut);
            }
        }
        tail
    });

    let cancelled = || cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false);
    let mut was_cancelled = false;

    loop {
        // Drain available progress lines.
        match rx.recv_timeout(Duration::from_millis(120)) {
            Ok(line) => {
                if let Some(p) = progress::parse_line(&line) {
                    on_progress(p);
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {}
        }
        if cancelled() {
            was_cancelled = true;
            let _ = child.kill();
            break;
        }
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {}
            Err(_) => break,
        }
    }
    // Drain the rest of stdout.
    while let Ok(line) = rx.try_recv() {
        if let Some(p) = progress::parse_line(&line) {
            on_progress(p);
        }
    }
    let _ = out_reader.join();
    let status = child.wait().ok();
    let stderr_tail = err_reader.join().unwrap_or_default();

    if was_cancelled {
        writer::delete_part(spec.final_path);
        return Ok(RunOutcome {
            end: RunEnd::Cancelled,
            bytes_part: 0,
        });
    }
    let ok = status.map(|s| s.success()).unwrap_or(false);
    if !ok {
        writer::delete_part(spec.final_path);
        let msg = stderr_tail
            .lines()
            .rev()
            .filter(|l| !l.trim().is_empty())
            .take(2)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" | ");
        return Ok(RunOutcome {
            end: RunEnd::Failed(if msg.is_empty() { "yt-dlp failed".into() } else { msg }),
            bytes_part: 0,
        });
    }
    Ok(RunOutcome {
        end: RunEnd::Done,
        bytes_part: writer::part_len(spec.final_path),
    })
}

/// Reopen yt-dlp resume offset: bytes already in the `.part`.
pub fn resume_offset(final_path: &Path) -> u64 {
    writer::part_len(final_path)
}

/// Build the default download folder: `<home>/Downloads/ZOLTAN`.
#[allow(dead_code)] // wired to the download command
pub fn default_download_dir(fallback: &Path) -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let p = PathBuf::from(profile);
        if p.is_dir() {
            return p.join("Downloads").join("ZOLTAN");
        }
    }
    fallback.join("downloads")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_spec_command_line() {
        let spec = RunSpec {
            yt_dlp: Path::new("yt-dlp.exe"),
            url: "https://cdn.test/v.mp4",
            referer: "https://fsiblog.dog/post/",
            cookies: Some(Path::new("jar.txt")),
            final_path: Path::new("C:/out/clip.mp4"),
        };
        let a = args(&spec);
        assert_eq!(a[0], "-c");
        assert_eq!(a[1], "--no-playlist");
        assert_eq!(a[2], "--newline");
        assert!(a.contains(&"--referer".to_string()));
        assert!(a.contains(&"--cookies".to_string()));
        assert!(a.contains(&"jar.txt".to_string()));
        let f = a.iter().position(|x| x == "-f").unwrap();
        assert_eq!(a[f + 1], "bv*[ext=mp4]+ba[ext=m4a]/b[ext=mp4]/b");
        let o = a.iter().position(|x| x == "-o").unwrap();
        assert!(a[o + 1].ends_with("clip.mp4.part"));
        assert_eq!(a.last().unwrap(), "https://cdn.test/v.mp4");
    }

    #[test]
    fn missing_yt_dlp_fails_without_part() {
        let dir = std::env::temp_dir().join(format!("zoltan-runner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let final_path = dir.join("clip.mp4");
        let spec = RunSpec {
            yt_dlp: &dir.join("nope.exe"),
            url: "https://cdn.test/v.mp4",
            referer: "https://site.test/",
            cookies: None,
            final_path: &final_path,
        };
        assert!(run(&spec, None, |_| {}).is_err());
        assert!(!writer::part_path(&final_path).exists());
    }

    #[test]
    fn resume_offset_reads_part_length() {
        let dir = std::env::temp_dir().join(format!("zoltan-offset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let final_path = dir.join("clip.mp4");
        writer::create_part(&final_path).unwrap();
        std::fs::write(writer::part_path(&final_path), b"12345").unwrap();
        assert_eq!(resume_offset(&final_path), 5);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
