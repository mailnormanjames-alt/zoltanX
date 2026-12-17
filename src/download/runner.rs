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
/// -f "<format>" -o "<dir>/<slug>.mp4" <url>`. yt-dlp writes its own
/// `<slug>.mp4.part` (the same path `writer::part_path` uses), so the file
/// on disk is always `.part` until the download finishes.
pub fn args(spec: &RunSpec<'_>) -> Vec<String> {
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
    args.push(spec.final_path.to_string_lossy().into_owned());
    args.push(spec.url.into());
    args
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEnd {
    Done,
    Cancelled,
    Paused,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub end: RunEnd,
    #[allow(dead_code)] // read by tests and later resume checks
    pub bytes_part: u64,
}

/// Run yt-dlp for one download. Creates the `.part` before spawning. On
/// cancel or failure the child is killed and the `.part` is deleted. On
/// success the `.part` stays for verify; the caller renames or deletes it.
#[allow(dead_code)] // thin wrapper used by tests
pub fn run(
    spec: &RunSpec<'_>,
    cancel: Option<&AtomicBool>,
    on_progress: impl FnMut(Progress),
) -> Result<RunOutcome> {
    run_controlled(spec, cancel, None, on_progress)
}

/// Like `run`, with a second flag for pause. Pause stops yt-dlp and keeps the
/// `.part` so a later resume continues with `-c`. Cancel deletes the `.part`.
pub fn run_controlled(
    spec: &RunSpec<'_>,
    cancel: Option<&AtomicBool>,
    pause: Option<&AtomicBool>,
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
    let paused = || pause.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false);
    let mut was_cancelled = false;
    let mut was_paused = false;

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
        if paused() {
            was_paused = true;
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
    if was_paused {
        return Ok(RunOutcome {
            end: RunEnd::Paused,
            bytes_part: writer::part_len(spec.final_path),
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
    // On success yt-dlp renames its `.part` to the final path. Some runs may
    // leave the `.part` for the caller; report whichever exists.
    let bytes = if spec.final_path.is_file() {
        std::fs::metadata(spec.final_path).map(|m| m.len()).unwrap_or(0)
    } else {
        writer::part_len(spec.final_path)
    };
    Ok(RunOutcome {
        end: RunEnd::Done,
        bytes_part: bytes,
    })
}

/// Reopen yt-dlp resume offset: bytes already in the `.part`.
#[allow(dead_code)] // read by tests and resume diagnostics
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
        assert!(a[o + 1].ends_with("clip.mp4"));
        assert!(!a[o + 1].ends_with(".part"), "yt-dlp adds .part itself");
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

    /// Phase 4 check with the bundled sidecars and a local HTTP server.
    /// Run with: cargo test live_local_download -- --ignored --nocapture
    #[test]
    #[ignore = "local live: bundled yt-dlp and ffmpeg + local HTTP server"]
    fn live_local_download_verifies_cancels_and_catches_truncation() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::AtomicBool;

        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let yt = manifest.join("target/debug/yt-dlp.exe");
        let ff = manifest.join("target/debug/ffmpeg.exe");
        assert!(yt.is_file(), "missing {}", yt.display());
        assert!(ff.is_file(), "missing {}", ff.display());

        let dir = std::env::temp_dir().join(format!("zoltan-live-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.mp4");
        let status = Command::new(&ff)
            .args([
                "-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i",
                "testsrc=duration=2:size=160x120:rate=10", "-c:v", "libx264", "-pix_fmt",
                "yuv420p",
            ])
            .arg(&src)
            .status()
            .expect("ffmpeg spawn");
        assert!(status.success(), "ffmpeg sample create failed");
        let data = std::fs::read(&src).unwrap();
        assert!(data.len() > 1000, "sample too small: {}", data.len());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let payload = data.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(&payload);
            }
        });
        let url = format!("http://127.0.0.1:{port}/clip.mp4");

        // 1. Full download to Done, verify passes, rename leaves no .part.
        let final_path = dir.join("out").join("clip.mp4");
        let spec = RunSpec {
            yt_dlp: &yt,
            url: &url,
            referer: "http://127.0.0.1/",
            cookies: None,
            final_path: &final_path,
        };
        let out = run(&spec, None, |_| {}).expect("run");
        println!("full run: {:?}", out);
        assert_eq!(out.end, RunEnd::Done, "full download must finish");
        // yt-dlp renames its .part to final on success; if a .part is left,
        // the caller finishes it. Verify runs on whichever exists.
        let part = writer::part_path(&final_path);
        assert!(final_path.is_file() || part.is_file(), "file must exist after Done");
        let produced = if final_path.is_file() {
            final_path.clone()
        } else {
            writer::finish_part(&final_path).unwrap()
        };
        let ok = crate::download::verify::verify_file(&ff, &produced, 2).expect("ffmpeg probe");
        println!("verify ok: {ok}");
        assert!(ok, "duration must be within 2 s");
        assert!(!part.exists());
        assert_eq!(std::fs::metadata(&produced).unwrap().len(), data.len() as u64);

        // 2. Truncated file fails verify.
        let truncated = dir.join("trunc.mp4");
        std::fs::write(&truncated, &data[..data.len() * 2 / 5]).unwrap();
        let v = crate::download::verify::verify_file(&ff, &truncated, 2).expect("probe");
        println!("truncated verify: {v}");
        assert!(!v, "truncated file must fail verify");

        // 3. Cancel deletes the .part and leaves no final file.
        let cancel = AtomicBool::new(true);
        let final2 = dir.join("out2").join("clip2.mp4");
        let spec2 = RunSpec {
            final_path: &final2,
            ..spec
        };
        let out2 = run(&spec2, Some(&cancel), |_| {}).expect("cancel run");
        println!("cancel run: {:?}", out2);
        assert_eq!(out2.end, RunEnd::Cancelled);
        assert!(!writer::part_path(&final2).exists());
        assert!(!final2.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
