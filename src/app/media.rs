//! Post resolve (Phase 3 wired), download commands (Phase 4 wired) and the
//! sidecar gate. All network and yt-dlp work runs off the UI thread.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tauri::{Emitter, Manager, State};

use crate::app::state::AppState;
use crate::capture::filter;
use crate::db::downloads::{self, Download, DownloadState};
use crate::download::progress::Progress;
use crate::download::runner::{self, RunEnd, RunSpec};
use crate::download::writer;
use crate::download::{check_space, SpaceVerdict};
use crate::resolve::hosts::{self, HostKind};
use crate::resolve::{self, ResolveInfo};
use crate::sidecar::{self, Sidecars};

/// Pause and cancel flags for one running download.
#[derive(Default)]
pub struct DownloadCtl {
    pub cancel: AtomicBool,
    pub pause: AtomicBool,
}

/// Inline image row for the Post pane.
#[derive(Debug, Clone, Serialize)]
pub struct InlineImage {
    pub url: String,
    pub state: String,
    pub reason: Option<String>,
}

/// Format row for the Post pane.
#[derive(Debug, Clone, Serialize)]
pub struct FormatRow {
    pub format_id: Option<String>,
    pub ext: Option<String>,
    pub filesize: Option<i64>,
    pub url: String,
    pub selected: bool,
}

/// Everything the Post pane shows for one post.
#[derive(Debug, Clone, Serialize)]
pub struct PostDetail {
    pub post_id: i64,
    pub url: String,
    pub title: Option<String>,
    pub duration: Option<i64>,
    pub views: Option<i64>,
    pub description: Option<String>,
    pub poster: Option<String>,
    pub embed_url: Option<String>,
    pub host_kind: String,
    pub direct_mp4: bool,
    pub inline_images: Vec<InlineImage>,
    pub direct_url: Option<String>,
    pub format_id: Option<String>,
    pub filesize: Option<i64>,
    pub formats: Vec<FormatRow>,
    pub cache_hit: bool,
    pub resolve_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SidecarStatus {
    pub yt_dlp: Option<String>,
    pub ffmpeg: Option<String>,
    pub ready: bool,
    pub missing: Vec<String>,
    /// Latest yt-dlp release tag from the launch-time check (step 8.3).
    pub yt_latest: Option<String>,
    pub yt_outdated: bool,
    pub yt_checked: bool,
    pub yt_check_error: Option<String>,
}

fn build_sidecar_status(app: &AppState, sidecars: State<'_, Mutex<Sidecars>>) -> SidecarStatus {
    let s = sidecars.lock().map(|g| g.clone()).unwrap_or_default();
    let check = app.yt_check.lock().map(|g| g.clone()).unwrap_or_default();
    let yt_outdated = match (&check.latest, &s.yt_dlp) {
        (Some(latest), Some(cur)) => sidecar::version_is_newer(latest, cur),
        _ => false,
    };
    SidecarStatus {
        yt_dlp: s.yt_dlp.clone(),
        ffmpeg: s.ffmpeg.clone(),
        ready: s.download_ready(),
        missing: s.missing().into_iter().map(str::to_string).collect(),
        yt_latest: check.latest,
        yt_outdated,
        yt_checked: check.checked,
        yt_check_error: check.error,
    }
}

#[tauri::command]
pub fn sidecar_status(
    app: State<'_, AppState>,
    sidecars: State<'_, Mutex<Sidecars>>,
) -> SidecarStatus {
    build_sidecar_status(app.inner(), sidecars)
}

/// Step 8.3: check the latest yt-dlp release now (off the UI thread).
#[tauri::command]
pub async fn check_yt_dlp_update(
    app: State<'_, AppState>,
    sidecars: State<'_, Mutex<Sidecars>>,
    handle: tauri::AppHandle,
) -> Result<SidecarStatus, String> {
    match sidecar::fetch_latest_yt_dlp(&app.http).await {
        Ok(latest) => {
            if let Ok(mut c) = app.yt_check.lock() {
                c.latest = Some(latest.clone());
                c.error = None;
                c.checked = true;
            }
            tracing::info!(%latest, "yt-dlp latest version checked");
        }
        Err(e) => {
            if let Ok(mut c) = app.yt_check.lock() {
                c.error = Some(e.to_string());
                c.checked = true;
            }
            tracing::warn!(error = %e, "yt-dlp version check failed");
        }
    }
    let _ = handle.emit("yt-check-done", ());
    Ok(build_sidecar_status(app.inner(), sidecars))
}

/// Step 8.3: one-click update. Runs `yt-dlp -U` on the blocking pool, then
/// re-probes the binary and returns the fresh sidecar status.
#[tauri::command]
pub async fn update_yt_dlp(
    app: State<'_, AppState>,
    sidecars: State<'_, Mutex<Sidecars>>,
    handle: tauri::AppHandle,
) -> Result<SidecarStatus, String> {
    let path = sidecar::binary_path(sidecar::YT_DLP);
    let update_res = tokio::task::spawn_blocking(move || sidecar::run_yt_dlp_update(&path))
        .await
        .map_err(|e| format!("update task: {e}"))?;
    // Re-probe after the attempt so the UI shows the real binary state.
    let yt_ver = sidecar::probe_bin(
        &sidecar::binary_path(sidecar::YT_DLP),
        "--version",
        sidecar::YT_DLP,
    );
    if let Ok(mut s) = sidecars.lock() {
        s.yt_dlp = yt_ver;
    }
    let new_version = update_res?;
    if let Ok(mut c) = app.yt_check.lock() {
        c.latest = Some(new_version.clone());
        c.error = None;
        c.checked = true;
    }
    tracing::info!(version = %new_version, "yt-dlp updated");
    let _ = handle.emit("yt-check-done", ());
    Ok(build_sidecar_status(app.inner(), sidecars))
}

fn kind_label(kind: HostKind) -> &'static str {
    match kind {
        HostKind::Doodstream => "doodstream",
        HostKind::Streamtape => "streamtape",
        HostKind::Mixdrop => "mixdrop",
        HostKind::Filemoon => "filemoon",
        HostKind::Voe => "voe",
        HostKind::Generic => "generic",
    }
}

/// Step 9.2: normalize raw error text to the failure names in PROJECT.md §15
/// (`blocked by Cloudflare`, `extractor outdated`, `unsupported host`,
/// `insufficient space`, `expired`, `truncated`). Other text is returned unchanged.
pub fn normalize_reason(raw: &str) -> String {
    let l = raw.to_ascii_lowercase();
    if l.contains("cloudflare") || l.contains("challenge") {
        return "blocked by Cloudflare".into();
    }
    if l.contains("unsupported url") {
        return "unsupported host".into();
    }
    if l.contains("unable to extract") || l.contains("no video formats") {
        return "extractor outdated".into();
    }
    if l.contains("insufficient space")
        || l.contains("no space left")
        || l.contains("disk full")
        || l.contains("errno 28")
    {
        return "insufficient space".into();
    }
    if l.contains("403") || l.contains("forbidden") || l.contains("expired") {
        return "expired".into();
    }
    if l.contains("truncated") {
        return "truncated".into();
    }
    raw.to_string()
}

/// Map yt-dlp and fetch errors to the failure names in PROJECT.md §15.
fn map_resolve_error(raw: String) -> String {
    let normalized = normalize_reason(&raw);
    if normalized == "extractor outdated" {
        format!("extractor outdated: {raw}")
    } else {
        normalized
    }
}

fn model_err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// Resolve a post: fetch the post page, find the embed, run yt-dlp when the
/// embed is not a direct `.mp4`, and cache the result in memory. A second
/// call returns the cached detail with no network. `force` drops the cache
/// first (for example after a CDN 403).
#[tauri::command]
pub async fn resolve_post(
    app: State<'_, AppState>,
    handle: tauri::AppHandle,
    post_id: i64,
    force: Option<bool>,
) -> Result<PostDetail, String> {
    let force = force.unwrap_or(false);
    if !force {
        if let Some(mut detail) = app
            .post_details
            .lock()
            .map_err(|_| "cache lock poisoned".to_string())?
            .get(&post_id)
            .cloned()
        {
            // Second open: served from the memory cache, no network.
            detail.cache_hit = true;
            return Ok(detail);
        }
    } else {
        // Forced re-resolve (for example after a CDN 403): drop both caches.
        if let Ok(mut cache) = app.resolve_cache.lock() {
            cache.on_cdn_403(post_id);
        }
        if let Ok(mut d) = app.post_details.lock() {
            d.remove(&post_id);
        }
    }
    let cached = if force {
        None
    } else {
        app.resolve_cache
            .lock()
            .ok()
            .and_then(|mut c| c.get(post_id))
    };

    let (url, title, duration, views, platform, site_name) = {
        let conn = app
            .conn
            .lock()
            .map_err(|_| "database lock poisoned".to_string())?;
        conn.query_row(
            "SELECT p.url, p.title, p.duration, p.views, s.platform, s.name
             FROM posts p JOIN sites s ON s.id = p.site_id WHERE p.id = ?1",
            [post_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )
        .map_err(model_err)?
    };

    // Phase 7: gallery posts have no embed. The image set comes from the
    // page JSON-LD ImageGallery data and skips yt-dlp entirely.
    if platform == "gallery" {
        let family = app
            .site(&site_name)
            .map(|s| s.family)
            .unwrap_or_default();
        let set = if family.is_empty() {
            crate::capture::gallery::fetch_gallery_set(&app.http, &url).await
        } else {
            crate::capture::gallery::fetch_gallery_set_family(&app.http, &url, &family).await
        }
        .map_err(|e| map_resolve_error(e.to_string()))?;
        if let Ok(conn) = app.conn.lock() {
            let _ = conn.execute(
                "UPDATE posts SET
                    title = COALESCE(?2, title),
                    author = COALESCE(?3, author),
                    posted_at = COALESCE(?4, posted_at)
                 WHERE id = ?1",
                rusqlite::params![post_id, set.title, set.author, set.posted_at],
            );
            let _ = crate::capture::gallery::replace_inline_assets(&conn, post_id, &set.images);
        }
        let inline_images = set
            .images
            .iter()
            .map(|img| InlineImage {
                url: img.url.clone(),
                state: img.state.clone(),
                reason: img.reason.clone(),
            })
            .collect();
        let detail = PostDetail {
            post_id,
            url,
            title: set.title.or(title),
            duration: None,
            views,
            description: None,
            poster: None,
            embed_url: None,
            host_kind: "gallery".into(),
            direct_mp4: false,
            inline_images,
            direct_url: None,
            format_id: None,
            filesize: None,
            formats: vec![],
            cache_hit: false,
            resolve_error: None,
        };
        if let Ok(mut d) = app.post_details.lock() {
            d.insert(post_id, detail.clone());
        }
        return Ok(detail);
    }

    let page = resolve::fetch_post(&app.http, &url)
        .await
        .map_err(|e| map_resolve_error(e.to_string()))?;

    let mut cache_hit = false;
    let mut resolve_info: Option<ResolveInfo> = cached;
    let mut resolve_error: Option<String> = None;
    let mut direct_mp4 = false;
    let mut embed_url: Option<String> = None;
    let mut host_kind = "none".to_string();

    if let Some(embed) = page.embed.clone() {
        embed_url = Some(embed.url.clone());
        host_kind = kind_label(hosts::match_host(&embed.url)).to_string();
        direct_mp4 = hosts::is_direct_mp4(&embed.url);
    }
    if resolve_info.is_some() {
        cache_hit = true;
    } else if let Some(embed) = page.embed.clone() {
        if direct_mp4 {
            resolve_info = Some(ResolveInfo {
                direct_url: embed.url.clone(),
                format_id: Some("direct".into()),
                filesize: None,
                duration,
                title: page.title.clone(),
                formats: vec![],
            });
        } else {
            let yt = sidecar::binary_path(sidecar::YT_DLP);
            let embed_for_task = embed.url.clone();
            let referer = url.clone();
            let jar = crate::app::capture_cmds::cookies_path(&app.data_dir);
            let cookies = if jar.is_file() { Some(jar) } else { None };
            let res = tokio::task::spawn_blocking(move || {
                resolve::resolve_with_yt_dlp(
                    &yt,
                    &embed_for_task,
                    &referer,
                    cookies.as_deref(),
                )
            })
            .await
            .map_err(|e| format!("resolve task: {e}"))?;
            match res {
                Ok(info) => resolve_info = Some(info),
                Err(e) => {
                    let raw_error = e.to_string();
                    let reason = normalize_reason(&raw_error);
                    let lower_error = raw_error.to_ascii_lowercase();

                    if reason == "unsupported host"
                        || reason == "extractor outdated"
                        || lower_error.contains("unsupported")
                        || lower_error.contains("extractor")
                        || lower_error.contains("outdated")
                    {
                        tracing::error!(url = %url, error = %e, "Track B triggered because yt-dlp failed with this error");
                        tracing::info!(url = %embed.url, reason = %reason, "yt-dlp failed, attempting Track B network intercept");

                        match crate::app::capture_cmds::intercept_video_url(
                            app.clone(),
                            handle.clone(),
                            embed.url.clone(),
                        )
                        .await
                        {
                            Ok(intercepted_url) => {
                                tracing::info!(intercepted_url = %intercepted_url, "Track B intercept successful");
                                resolve_info = Some(ResolveInfo {
                                    direct_url: intercepted_url,
                                    format_id: Some("intercept".into()),
                                    filesize: None,
                                    duration,
                                    title: page.title.clone(),
                                    formats: vec![],
                                });
                                resolve_error = None;
                            }
                            Err(intercept_error) => {
                                tracing::warn!(url = %embed.url, error = %intercept_error, "Track B intercept failed");
                                resolve_error = Some(format!(
                                    "Track B fallback failed: {}",
                                    intercept_error
                                ));
                            }
                        }
                    } else {
                        resolve_error = Some(map_resolve_error(raw_error));
                    }
                }
            }
        }
    } else {
        resolve_error = Some("no embed found on post page".into());
    }

    if !cache_hit {
        if let (Some(info), Ok(mut cache)) = (resolve_info.clone(), app.resolve_cache.lock()) {
            cache.put(post_id, info);
        }
    }

    let inline_images = page
        .inline_images
        .iter()
        .map(|u| match filter::check_url(u) {
            Some(reason) => InlineImage {
                url: u.clone(),
                state: "rejected".into(),
                reason: Some(reason.to_string()),
            },
            None => InlineImage {
                url: u.clone(),
                state: "eligible".into(),
                reason: None,
            },
        })
        .collect();

    let mut formats = Vec::new();
    if let Some(info) = &resolve_info {
        formats.push(FormatRow {
            format_id: info.format_id.clone().or_else(|| Some("direct".into())),
            ext: Some("mp4".into()),
            filesize: info.filesize,
            url: info.direct_url.clone(),
            selected: true,
        });
        for f in &info.formats {
            let Some(u) = &f.url else { continue };
            if f.ext.as_deref().is_some_and(|e| e != "mp4") {
                continue;
            }
            let is_dup = formats.iter().any(|r| r.url == *u);
            if is_dup {
                continue;
            }
            formats.push(FormatRow {
                format_id: f.format_id.clone(),
                ext: f.ext.clone(),
                filesize: f.filesize,
                url: u.clone(),
                selected: false,
            });
        }
        if formats.len() > 25 {
            formats.truncate(25);
        }
    }

    let detail = PostDetail {
        post_id,
        url,
        title: page.title.clone().or(title),
        duration: resolve_info
            .as_ref()
            .and_then(|i| i.duration)
            .or(duration),
        views,
        description: page.description.clone(),
        poster: page.poster.clone(),
        embed_url,
        host_kind,
        direct_mp4,
        inline_images,
        direct_url: resolve_info.as_ref().map(|i| i.direct_url.clone()),
        format_id: resolve_info.as_ref().and_then(|i| i.format_id.clone()),
        filesize: resolve_info.as_ref().and_then(|i| i.filesize),
        formats,
        cache_hit,
        resolve_error,
    };
    if let Ok(mut d) = app.post_details.lock() {
        d.insert(post_id, detail.clone());
    }
    Ok(detail)
}

/// Fetch one inline image through the paced client with the post as referer.
/// Filter rules apply. Bytes go back to the webview as a blob; nothing hotlinks.
#[tauri::command]
pub async fn get_image(
    app: State<'_, AppState>,
    url: String,
    post_id: Option<i64>,
) -> Result<tauri::ipc::Response, String> {
    let referer = match post_id {
        Some(id) => {
            let conn = app
                .conn
                .lock()
                .map_err(|_| "database lock poisoned".to_string())?;
            conn.query_row("SELECT url FROM posts WHERE id = ?1", [id], |r| {
                r.get::<_, String>(0)
            })
            .ok()
        }
        None => None,
    };
    if let Some(reason) = filter::check_url(&url) {
        return Err(reason.to_string());
    }
    let resp = app
        .http
        .get_bytes(&url, referer.as_deref())
        .await
        .map_err(model_err)?;
    if resp.status != 200 {
        return Err(format!("http {}", resp.status));
    }
    if let Some(reason) = filter::check_bytes(&resp.bytes) {
        return Err(reason.to_string());
    }
    if let Some((w, h)) = filter::image_dims(&resp.bytes) {
        if let Some(reason) = filter::check_dims(w, h) {
            return Err(reason.to_string());
        }
    }
    Ok(tauri::ipc::Response::new(resp.bytes))
}

// ---------- downloads ----------

fn slugify(title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars() {
        let ch = if c.is_ascii_alphanumeric() {
            c.to_ascii_lowercase()
        } else {
            '-'
        };
        if ch == '-' && slug.ends_with('-') {
            continue;
        }
        slug.push(ch);
    }
    slug = slug.trim_matches('-').to_string();
    if slug.len() > 60 {
        slug.truncate(60);
    }
    if slug.is_empty() {
        "video".into()
    } else {
        slug
    }
}

/// Pick a free `.mp4` path under `dir`.
fn plan_path(dir: &Path, title: &str, format_id: Option<&str>) -> PathBuf {
    let mut stem = slugify(title);
    if let Some(f) = format_id {
        let clean: String = f
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if !clean.is_empty() && clean != "direct" {
            stem.push('-');
            stem.push_str(&clean);
        }
    }
    let mut p = dir.join(format!("{stem}.mp4"));
    let mut n = 1;
    while p.exists() || writer::part_path(&p).exists() {
        p = dir.join(format!("{stem}-{n}.mp4"));
        n += 1;
    }
    p
}

struct DownloadJob {
    id: i64,
    url: String,
    referer: String,
    final_path: PathBuf,
    host: String,
    expected_s: Option<i64>,
    filesize: Option<i64>,
    /// Exported webview cookie jar, when one exists.
    cookies: Option<PathBuf>,
}

#[derive(Clone, Serialize)]
struct DownloadProgressEvent {
    id: i64,
    bytes_done: i64,
    bytes_total: Option<i64>,
    percent: f64,
    speed: Option<String>,
    eta: Option<String>,
}

fn set_db_state(app: &AppState, id: i64, state: DownloadState, reason: Option<&str>) {
    if let Ok(conn) = app.conn.lock() {
        let _ = downloads::set_state(&conn, id, state, reason);
    }
}

fn clear_ctl(app: &AppState, id: i64) {
    if let Ok(mut m) = app.download_ctl.lock() {
        m.remove(&id);
    }
}

/// Run one download job on the blocking pool: wait for the semaphores, run
/// yt-dlp into the `.part`, verify with ffmpeg when the duration is known,
/// then rename or delete. Every state change goes to the DB and the UI.
fn spawn_job(handle: tauri::AppHandle, job: DownloadJob) {
    tauri::async_runtime::spawn(async move {
        let app = handle.state::<AppState>();
        let ctl = app
            .download_ctl
            .lock()
            .ok()
            .and_then(|m| m.get(&job.id).cloned());
        let Some(ctl) = ctl else { return };

        let permit = match app.limiter.acquire(&job.host).await {
            Ok(p) => p,
            Err(e) => {
                set_db_state(&app, job.id, DownloadState::Failed, Some(&e.to_string()));
                clear_ctl(&app, job.id);
                let _ = handle.emit("downloads-changed", ());
                return;
            }
        };
        if ctl.cancel.load(Ordering::Relaxed) {
            set_db_state(&app, job.id, DownloadState::Failed, Some("cancelled"));
            clear_ctl(&app, job.id);
            let _ = handle.emit("downloads-changed", ());
            return;
        }
        if ctl.pause.load(Ordering::Relaxed) {
            set_db_state(&app, job.id, DownloadState::Paused, None);
            clear_ctl(&app, job.id);
            let _ = handle.emit("downloads-changed", ());
            return;
        }

        set_db_state(&app, job.id, DownloadState::Active, None);
        let _ = handle.emit("downloads-changed", ());

        let yt = sidecar::binary_path(sidecar::YT_DLP);
        let ff = sidecar::binary_path(sidecar::FFMPEG);
        let id = job.id;
        let url = job.url.clone();
        let referer = job.referer.clone();
        let path = job.final_path.clone();
        let ctl_run = ctl.clone();
        let ctl_pause = ctl.clone();
        let prog_handle = handle.clone();
        let job_total = job.filesize;
        let job_cookies = job.cookies.clone();
        // Step 9.3: set when the progress check pauses for low disk space.
        let disk_low = Arc::new(AtomicBool::new(false));
        let disk_low_run = disk_low.clone();
        let download_dir = job
            .final_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| runner::default_download_dir(&app.data_dir));

        let outcome = tokio::task::spawn_blocking(move || {
            let spec = RunSpec {
                yt_dlp: &yt,
                url: &url,
                referer: &referer,
                cookies: job_cookies.as_deref(),
                final_path: &path,
            };
            runner::run_controlled(
                &spec,
                Some(&ctl_run.cancel),
                Some(&ctl_run.pause),
                move |p: Progress| {
                    let st = prog_handle.state::<AppState>();
                    let total = p
                        .total_bytes
                        .map(|v| v as i64)
                        .or(job_total);
                    let done = total
                        .map(|t| ((p.percent / 100.0) * t as f64) as i64)
                        .unwrap_or(0);
                    // Step 9.3: pause the job when free space is below the 1.2x
                    // rule for the bytes still to write.
                    if let Some(t) = total {
                        if t > done {
                            let remaining = (t - done).max(0) as u64;
                            if crate::download::is_disk_low(&download_dir, Some(remaining)) {
                                disk_low_run.store(true, Ordering::Relaxed);
                                ctl_pause.pause.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                    {
                        if let Ok(conn) = st.conn.lock() {
                            let _ = downloads::update_progress(&conn, id, done, total);
                        }
                    }
                    let _ = prog_handle.emit(
                        "download-progress",
                        DownloadProgressEvent {
                            id,
                            bytes_done: done,
                            bytes_total: total,
                            percent: p.percent,
                            speed: p.speed,
                            eta: p.eta,
                        },
                    );
                },
            )
        })
        .await;

        let outcome = match outcome {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => {
                writer::delete_part(&job.final_path);
                set_db_state(&app, id, DownloadState::Failed, Some(&e.to_string()));
                clear_ctl(&app, id);
                let _ = handle.emit("downloads-changed", ());
                return;
            }
            Err(e) => {
                writer::delete_part(&job.final_path);
                set_db_state(
                    &app,
                    id,
                    DownloadState::Failed,
                    Some(&format!("download task: {e}")),
                );
                clear_ctl(&app, id);
                let _ = handle.emit("downloads-changed", ());
                return;
            }
        };

        match outcome.end {
            RunEnd::Done => {
                let part = writer::part_path(&job.final_path);
                let final_exists = job.final_path.is_file();
                let part_exists = part.is_file();
                if !final_exists && !part_exists {
                    set_db_state(&app, id, DownloadState::Failed, Some("no file after yt-dlp"));
                    clear_ctl(&app, id);
                    let _ = handle.emit("downloads-changed", ());
                    return;
                }
                // yt-dlp renames its .part to the final path on success. If a
                // .part is left, verify it before the rename.
                let verify_target = if final_exists && !part_exists {
                    job.final_path.clone()
                } else {
                    part.clone()
                };
                if let Some(expected) = job.expected_s {
                    let path_v = verify_target.clone();
                    let probe = tokio::task::spawn_blocking(move || {
                        crate::download::verify::verify_file(&ff, &path_v, expected)
                    })
                    .await;
                    let ok = matches!(probe, Ok(Ok(true)));
                    if !ok {
                        writer::delete_part(&job.final_path);
                        let _ = std::fs::remove_file(&job.final_path);
                        set_db_state(&app, id, DownloadState::Failed, Some("truncated"));
                        clear_ctl(&app, id);
                        let _ = handle.emit("downloads-changed", ());
                        return;
                    }
                }
                let finished = if verify_target == part {
                    writer::finish_part(&job.final_path)
                } else {
                    Ok(verify_target)
                };
                match finished {
                    Ok(final_p) => {
                        let len = std::fs::metadata(&final_p).map(|m| m.len() as i64).ok();
                        if let Ok(conn) = app.conn.lock() {
                            let _ = downloads::update_progress(&conn, id, len.unwrap_or(0), len);
                        }
                        set_db_state(&app, id, DownloadState::Done, None);
                    }
                    Err(e) => {
                        set_db_state(&app, id, DownloadState::Failed, Some(&e.to_string()));
                    }
                }
            }
            RunEnd::Paused => {
                let len = writer::part_len(&job.final_path) as i64;
                if let Ok(conn) = app.conn.lock() {
                    let _ = downloads::update_progress(&conn, id, len, job.filesize);
                }
                let reason = if disk_low.load(Ordering::Relaxed) {
                    Some("insufficient space")
                } else {
                    None
                };
                set_db_state(&app, id, DownloadState::Paused, reason);
            }
            RunEnd::Cancelled => {
                let len = writer::part_len(&job.final_path) as i64;
                if let Ok(conn) = app.conn.lock() {
                    let _ = downloads::update_progress(&conn, id, len, job.filesize);
                }
                set_db_state(&app, id, DownloadState::Failed, Some("cancelled"));
            }
            RunEnd::Failed(msg) => {
                let reason = normalize_reason(&msg);
                if reason == "insufficient space" {
                    set_db_state(&app, id, DownloadState::Paused, Some(&reason));
                } else {
                    set_db_state(&app, id, DownloadState::Failed, Some(&reason));
                }
            }
        }
        clear_ctl(&app, id);
        drop(permit);
        let _ = handle.emit("downloads-changed", ());
    });
}

/// Queue a download from the Post pane. `url` is the chosen direct or embed
/// URL. Free space is checked before any row or `.part` is made.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn start_download(
    app: State<'_, AppState>,
    handle: tauri::AppHandle,
    post_id: i64,
    url: String,
    format_id: Option<String>,
    filesize: Option<i64>,
    duration: Option<i64>,
    title: Option<String>,
) -> Result<Download, String> {
    let (post_url, post_title, post_duration) = {
        let conn = app
            .conn
            .lock()
            .map_err(|_| "database lock poisoned".to_string())?;
        conn.query_row(
            "SELECT url, title, duration FROM posts WHERE id = ?1",
            [post_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                ))
            },
        )
        .map_err(model_err)?
    };
    let dir = runner::default_download_dir(&app.data_dir);
    std::fs::create_dir_all(&dir).map_err(model_err)?;
    let size_u = filesize.map(|v| v.max(0) as u64);
    match check_space(&dir, size_u).map_err(model_err)? {
        SpaceVerdict::Enough => {}
        SpaceVerdict::Insufficient { free, needed } => {
            return Err(format!(
                "insufficient space (need {} free {})",
                needed, free
            ));
        }
    }
    let display_title = title
        .clone()
        .filter(|t| !t.trim().is_empty())
        .or(post_title)
        .unwrap_or_else(|| "video".into());
    let final_path = plan_path(&dir, &display_title, format_id.as_deref());
    let path_str = final_path.to_string_lossy().into_owned();

    let (download, referer) = {
        let conn = app
            .conn
            .lock()
            .map_err(|_| "database lock poisoned".to_string())?;
        conn.execute(
            "INSERT INTO assets (post_id, kind, source_url, state)
             VALUES (?1, 'video', ?2, 'eligible')",
            rusqlite::params![post_id, url],
        )
        .map_err(model_err)?;
        let asset_id = conn.last_insert_rowid();
        let d = downloads::create(&conn, asset_id, &path_str).map_err(model_err)?;
        (d, post_url)
    };

    let host = reqwest::Url::parse(&url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".into());
    let jar = crate::app::capture_cmds::cookies_path(&app.data_dir);
    let job = DownloadJob {
        id: download.id,
        url,
        referer,
        final_path,
        host,
        expected_s: duration.or(post_duration),
        filesize,
        cookies: if jar.is_file() { Some(jar) } else { None },
    };
    if let Ok(mut m) = app.download_ctl.lock() {
        m.insert(download.id, Arc::new(DownloadCtl::default()));
    }
    spawn_job(handle, job);
    let _ = &app; // keep state lifetime clear
    Ok(download)
}

/// Pause an active download. The `.part` stays for resume.
#[tauri::command]
pub fn pause_download(app: State<'_, AppState>, id: i64) -> bool {
    if let Ok(m) = app.download_ctl.lock() {
        if let Some(ctl) = m.get(&id) {
            ctl.pause.store(true, Ordering::Relaxed);
            return true;
        }
    }
    false
}

/// Cancel a download: yt-dlp is stopped and the `.part` is deleted.
#[tauri::command]
pub fn cancel_download(app: State<'_, AppState>, id: i64) -> bool {
    if let Ok(m) = app.download_ctl.lock() {
        if let Some(ctl) = m.get(&id) {
            ctl.cancel.store(true, Ordering::Relaxed);
            return true;
        }
    }
    false
}

/// Resume a paused or failed row from its `.part` (`-c` in yt-dlp).
#[tauri::command]
pub fn resume_download(
    app: State<'_, AppState>,
    handle: tauri::AppHandle,
    id: i64,
) -> Result<Download, String> {
    resume_row(app.inner(), &handle, id)
}

/// Resume one row (command, boot queue recovery, space watcher). Gallery rows
/// use the native fetch writer; other rows run yt-dlp from the `.part`.
pub fn resume_row(
    app: &AppState,
    handle: &tauri::AppHandle,
    id: i64,
) -> Result<Download, String> {
    let (download, url, referer, expected_s, asset_id, kind) = {
        let conn = app
            .conn
            .lock()
            .map_err(|_| "database lock poisoned".to_string())?;
        let d = downloads::get(&conn, id)
            .map_err(model_err)?
            .ok_or_else(|| format!("download {id} not found"))?;
        if matches!(
            d.state,
            DownloadState::Active | DownloadState::Queued | DownloadState::Done
        ) {
            return Err(format!("download {id} cannot resume from {:?}", d.state));
        }
        let (asset_id, kind, url, post_url, post_duration): (i64, String, String, String, Option<i64>) = conn
            .query_row(
                "SELECT a.id, a.kind, a.source_url, p.url, p.duration
                 FROM downloads d
                 JOIN assets a ON a.id = d.asset_id
                 JOIN posts p ON p.id = a.post_id
                 WHERE d.id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .map_err(model_err)?;
        downloads::set_state(&conn, id, DownloadState::Queued, None).map_err(model_err)?;
        let d = downloads::get(&conn, id)
            .map_err(model_err)?
            .ok_or_else(|| format!("download {id} missing after update"))?;
        (d, url, post_url, post_duration, asset_id, kind)
    };

    // Gallery image rows retry through the native fetch writer, not yt-dlp.
    if kind == "inline" {
        let final_path = PathBuf::from(&download.path);
        if let Some(dir) = final_path.parent() {
            std::fs::create_dir_all(dir).map_err(model_err)?;
        }
        let host = reqwest::Url::parse(&url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_else(|| "unknown".into());
        if let Ok(mut m) = app.download_ctl.lock() {
            m.insert(id, Arc::new(DownloadCtl::default()));
        }
        crate::app::gallery_cmds::spawn_image_job(
            handle.clone(),
            crate::app::gallery_cmds::ImageJob {
                id,
                url,
                referer,
                final_path,
                asset_id,
                host,
            },
        );
        return Ok(download);
    }

    let final_path = PathBuf::from(&download.path);
    let dir = final_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| runner::default_download_dir(&app.data_dir));
    std::fs::create_dir_all(&dir).map_err(model_err)?;
    let host = reqwest::Url::parse(&url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".into());

    let jar = crate::app::capture_cmds::cookies_path(&app.data_dir);
    let job = DownloadJob {
        id,
        url,
        referer,
        final_path,
        host,
        expected_s,
        filesize: download.bytes_total,
        cookies: if jar.is_file() { Some(jar) } else { None },
    };
    if let Ok(mut m) = app.download_ctl.lock() {
        m.insert(id, Arc::new(DownloadCtl::default()));
    }
    spawn_job(handle.clone(), job);
    let _ = &app;
    Ok(download)
}

/// Step 9.1: on boot, restart rows that were still queued when the app closed.
pub fn recover_queue(handle: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let app = handle.state::<AppState>();
        let ids: Vec<i64> = {
            let Ok(conn) = app.conn.lock() else {
                return;
            };
            downloads::ids_in_state(&conn, DownloadState::Queued).unwrap_or_default()
        };
        if ids.is_empty() {
            return;
        }
        tracing::info!(queued = ids.len(), "recovering queued downloads on boot");
        for id in ids {
            if let Err(e) = resume_row(app.inner(), &handle, id) {
                tracing::warn!(id, error = %e, "queued download recover failed");
            }
        }
        let _ = handle.emit("downloads-changed", ());
    });
}

/// Step 9.3: while the app runs, resume downloads paused with reason
/// `insufficient space` once free space is enough again.
pub fn spawn_space_watcher(handle: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            let app = handle.state::<AppState>();
            let dir = runner::default_download_dir(&app.data_dir);
            let candidates: Vec<(i64, Option<i64>)> = {
                let Ok(conn) = app.conn.lock() else {
                    continue;
                };
                let Ok(mut stmt) = conn.prepare(
                    "SELECT id, bytes_total FROM downloads
                     WHERE state = 'paused' AND reason = 'insufficient space'",
                ) else {
                    continue;
                };
                match stmt.query_map([], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?))
                }) {
                    Ok(rows) => rows.filter_map(std::result::Result::ok).collect(),
                    Err(_) => continue,
                }
            };
            if candidates.is_empty() {
                continue;
            }
            let Ok(free) = crate::download::free_space(&dir) else {
                continue;
            };
            let mut resumed = false;
            for (id, total) in candidates {
                let enough = match total {
                    Some(t) if t > 0 => {
                        !crate::download::should_pause_for_space(free, t as u64)
                    }
                    _ => free > 0,
                };
                if !enough {
                    continue;
                }
                match resume_row(app.inner(), &handle, id) {
                    Ok(_) => {
                        resumed = true;
                        tracing::info!(id, "resumed download paused for low disk space");
                    }
                    Err(e) => tracing::warn!(id, error = %e, "space resume failed"),
                }
            }
            if resumed {
                let _ = handle.emit("downloads-changed", ());
            }
        }
    });
}

/// Delete stale `.part` files for rows that are done or failed.
#[tauri::command]
pub fn cleanup_parts(app: State<'_, AppState>) -> Result<usize, String> {
    let rows = {
        let conn = app
            .conn
            .lock()
            .map_err(|_| "database lock poisoned".to_string())?;
        downloads::list(&conn).map_err(model_err)?
    };
    let mut cleaned = 0usize;
    for d in rows {
        if !matches!(d.state, DownloadState::Done | DownloadState::Failed) {
            continue;
        }
        let p = writer::part_path(Path::new(&d.path));
        if p.exists() {
            let _ = std::fs::remove_file(&p);
            cleaned += 1;
        }
    }
    Ok(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_path_slugifies_and_avoids_collisions() {
        let dir = std::env::temp_dir().join(format!("zoltan-plan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let p = plan_path(&dir, "Hot Desi Clip! (720p)", Some("http-720"));
        assert_eq!(p.file_name().unwrap().to_string_lossy(), "hot-desi-clip-720p-http-720.mp4");

        std::fs::write(&p, b"x").unwrap();
        let p2 = plan_path(&dir, "Hot Desi Clip! (720p)", Some("http-720"));
        assert_eq!(p2.file_name().unwrap().to_string_lossy(), "hot-desi-clip-720p-http-720-1.mp4");

        let p3 = plan_path(&dir, "!!!", Some("direct"));
        assert_eq!(p3.file_name().unwrap().to_string_lossy(), "video.mp4");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn errors_map_to_failure_taxonomy() {
        assert_eq!(map_resolve_error("ERROR: Unsupported URL: x".into()), "unsupported host");
        assert_eq!(
            map_resolve_error("blocked by cloudflare challenge".into()),
            "blocked by Cloudflare"
        );
        assert_eq!(map_resolve_error("boom".into()), "boom");
    }

    #[test]
    fn failure_taxonomy_normalizes_known_errors() {
        assert_eq!(normalize_reason("ERROR: Unsupported URL: x"), "unsupported host");
        assert_eq!(normalize_reason("blocked by cloudflare challenge"), "blocked by Cloudflare");
        assert_eq!(normalize_reason("HTTP 403 Forbidden"), "expired");
        assert_eq!(normalize_reason("No space left on device"), "insufficient space");
        assert_eq!(normalize_reason("truncated"), "truncated");
        assert_eq!(normalize_reason("boom"), "boom");
    }

    #[test]
    fn host_kind_labels_match_project() {
        assert_eq!(kind_label(HostKind::Doodstream), "doodstream");
        assert_eq!(kind_label(HostKind::Streamtape), "streamtape");
        assert_eq!(kind_label(HostKind::Mixdrop), "mixdrop");
        assert_eq!(kind_label(HostKind::Filemoon), "filemoon");
        assert_eq!(kind_label(HostKind::Voe), "voe");
        assert_eq!(kind_label(HostKind::Generic), "generic");
    }
}
