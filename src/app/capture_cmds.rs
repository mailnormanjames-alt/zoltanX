//! Phase 6 commands: webview with a persistent profile, Cloudflare wait and
//! one retry, capture script eval, spoiler clicks, cookie export, IPS image
//! finalize (thumb rule + HEAD + lightbox fallback), attribution and storage.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde::Serialize;
use tauri::{Emitter, Manager, State};
use tauri::{Url, WebviewUrl, WebviewWindowBuilder};

use crate::app::state::AppState;
use crate::capture::cookies::{self, WebCookie};
use crate::capture::ips::{self, CfAction, CfWait, ImageCandidate, PageStatus};
use crate::db::posts;

pub const CAPTURE_LABEL: &str = "capture";
const CAPTURE_JS: &str = include_str!("../capture/capture.js");
const INTERCEPT_JS: &str = include_str!("../capture/intercept.js");
const POLL_MS: u64 = 500;
const MAX_POLLS: usize = 90; // ~45 s per phase
const MAX_CF_POLLS: usize = 12; // ~6 s of challenge before the one retry

fn capture_js() -> &'static str {
    CAPTURE_JS
}

/// Folder that holds the persistent webview profile (step 6.1).
pub fn profile_dir(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("webview-profile")
}

/// Exported cookie jar path for yt-dlp `--cookies`.
pub fn cookies_path(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("cookies.txt")
}

fn check_http_url(raw: &str) -> Result<Url, String> {
    let u = Url::parse(raw.trim()).map_err(|e| format!("bad url: {e}"))?;
    if u.scheme() != "http" && u.scheme() != "https" {
        return Err("only http and https URLs are allowed".into());
    }
    Ok(u)
}

/// Open (or navigate) the capture webview with the persistent profile.
/// Step 6.1 and 6.8: `page` > 1 appends `/page/{n}/` to the topic URL.
#[tauri::command]
pub async fn open_capture_window(
    app: State<'_, AppState>,
    handle: tauri::AppHandle,
    url: String,
    site: Option<String>,
    page: Option<u32>,
) -> Result<String, String> {
    app.capture_cancel.store(false, Ordering::Relaxed);
    let raw = if let Some(p) = page.filter(|p| *p > 1) {
        ips::topic_page_url(&url, p)
    } else {
        url.trim().to_string()
    };
    let parsed = check_http_url(&raw)?;

    if let Some(win) = handle.get_webview_window(CAPTURE_LABEL) {
        win.navigate(parsed).map_err(|e| e.to_string())?;
        let _ = win.show();
        let _ = win.set_focus();
        tracing::info!(url = %raw, "capture window navigated");
        return Ok(CAPTURE_LABEL.to_string());
    }

    let dir = profile_dir(&app.data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let title = match site.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(s) => format!("ZOLTAN — capture: {s}"),
        None => "ZOLTAN — capture".to_string(),
    };
    let win = WebviewWindowBuilder::new(&handle, CAPTURE_LABEL, WebviewUrl::External(parsed))
        .title(title)
        .inner_size(1100.0, 800.0)
        .data_directory(dir)
        .initialization_script(capture_js())
        .build()
        .map_err(|e| format!("capture window: {e}"))?;
    let _ = win.set_focus();
    tracing::info!(url = %raw, "capture window opened");
    Ok(CAPTURE_LABEL.to_string())
}

async fn eval_json(win: &tauri::WebviewWindow, js: &str) -> Result<String, String> {
    let (tx, rx) = tokio::sync::oneshot::channel::<String>();
    // eval_with_callback takes an `Fn`, so the sender lives in a Mutex and is
    // taken once.
    let tx = std::sync::Mutex::new(Some(tx));
    win.eval_with_callback(js, move |s| {
        let sender = tx.lock().ok().and_then(|mut g| g.take());
        if let Some(t) = sender {
            let _ = t.send(s);
        }
    })
    .map_err(|e| e.to_string())?;
    let raw = tokio::time::timeout(Duration::from_secs(5), rx)
        .await
        .map_err(|_| "eval timeout".to_string())?
        .map_err(|_| "eval channel closed".to_string())?;
    Ok(ips::decode_eval_result(&raw))
}

const JS_STATE: &str =
    "JSON.stringify(window.__zoltanCapture ? window.__zoltanCapture.pageState() : {ready:'loading',cf:false})";
const JS_SPOILERS: &str =
    "JSON.stringify(window.__zoltanCapture ? window.__zoltanCapture.openSpoilers() : 0)";
const JS_CAPTURE: &str =
    "JSON.stringify(window.__zoltanCapture ? window.__zoltanCapture.capture() : null)";

/// Wait for the page: poll readyState, hold while a Cloudflare challenge runs,
/// reload once after the wait, then fail with `blocked by Cloudflare`.
async fn wait_for_page(
    app: &AppState,
    win: &tauri::WebviewWindow,
) -> Result<bool, String> {
    let mut cf = CfWait::new(MAX_CF_POLLS);
    for _ in 0..MAX_POLLS {
        if app.capture_cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let state = match eval_json(win, JS_STATE).await {
            Ok(raw) => ips::parse_page_state(&raw),
            Err(_) => None,
        };
        let status = state
            .as_ref()
            .map(ips::status_of)
            .unwrap_or(PageStatus::Loading);
        match cf.on_status(status) {
            CfAction::Wait => {
                tokio::time::sleep(Duration::from_millis(POLL_MS)).await;
            }
            CfAction::Reload => {
                tracing::info!("cloudflare still up, reloading once");
                let _ = win.reload();
                tokio::time::sleep(Duration::from_millis(1200)).await;
                tokio::time::sleep(Duration::from_millis(POLL_MS)).await;
            }
            CfAction::Blocked => return Err("blocked by Cloudflare".into()),
            CfAction::Ready => return Ok(cf.retried()),
        }
    }
    Err("page did not finish loading".into())
}

/// Read webview cookies on a separate thread (WebView2 deadlocks on the main
/// thread), then write `cookies.txt` for yt-dlp and load them into the native
/// HTTP jar.
async fn export_cookies(
    app: &AppState,
    win: &tauri::WebviewWindow,
    page_url: &str,
) -> Result<usize, String> {
    let win2 = win.clone();
    let cookies = tokio::task::spawn_blocking(move || win2.cookies())
        .await
        .map_err(|e| format!("cookie task: {e}"))?
        .map_err(|e| format!("cookies: {e}"))?;
    let list: Vec<WebCookie> = cookies
        .iter()
        .map(|c| {
            let expires_unix = match c.expires() {
                Some(tauri::webview::cookie::Expiration::DateTime(dt)) => Some(dt.unix_timestamp()),
                _ => None,
            };
            WebCookie {
                name: c.name().to_string(),
                value: c.value().to_string(),
                domain: c.domain().unwrap_or("").to_string(),
                path: c.path().unwrap_or("/").to_string(),
                secure: c.secure().unwrap_or(false),
                expires_unix,
                http_only: c.http_only().unwrap_or(false),
            }
        })
        .collect();
    for c in &list {
        app.http.store_cookie_str(&cookies::jar_cookie_str(c), page_url);
    }
    let jar = cookies::netscape_jar(&list);
    let path = cookies_path(&app.data_dir);
    std::fs::write(&path, jar).map_err(|e| format!("write {}: {e}", path.display()))?;
    tracing::info!(cookies = list.len(), "webview cookies exported");
    Ok(list.len())
}

#[derive(Debug, Clone, Serialize)]
pub struct CaptureOutcome {
    pub stored: bool,
    pub post_id: Option<i64>,
    pub site: Option<String>,
    pub url: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub posted_at: Option<String>,
    pub embeds: Vec<String>,
    pub images: Vec<ImageCandidate>,
    pub spoilers_clicked: usize,
    pub cookies_exported: usize,
    pub cf_retried: bool,
}

/// Click spoilers, capture the page, finalize images and store the post when
/// the site is in the registry. Never returns zero on a CF block: it errors.
#[tauri::command]
pub async fn capture_page(
    app: State<'_, AppState>,
    handle: tauri::AppHandle,
    site: Option<String>,
) -> Result<CaptureOutcome, String> {
    let win = handle
        .get_webview_window(CAPTURE_LABEL)
        .ok_or_else(|| "capture window is not open".to_string())?;
    app.capture_cancel.store(false, Ordering::Relaxed);

    let cf_retried = wait_for_page(&app, &win).await?;

    // Step 6.5: open spoilers in one batch, then let lazy content settle.
    let spoilers_clicked = eval_json(&win, JS_SPOILERS)
        .await
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .unwrap_or(0);
    if spoilers_clicked > 0 {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    // Step 6.3: candidate URLs and metadata from the injected script.
    let raw = eval_json(&win, JS_CAPTURE)
        .await
        .map_err(|e| format!("capture eval: {e}"))?;
    if raw.trim() == "null" || raw.trim().is_empty() {
        return Err("capture script is not loaded in the page".into());
    }
    let cap = ips::parse_capture(&raw).map_err(|e| e.to_string())?;
    if cap.cf {
        return Err("blocked by Cloudflare".into());
    }

    // Step 6.4: cookie jar for native fetch and yt-dlp.
    let cookies_exported = export_cookies(&app, &win, &cap.url).await.unwrap_or(0);

    // Step 6.6: thumb rule, HEAD check, lightbox fallback.
    let thumb_rule = site
        .as_deref()
        .and_then(|name| app.site(name))
        .map(|s| s.thumb_rule)
        .unwrap_or_else(|| "none".to_string());
    let images = ips::finalize_images(&app.http, &cap.url, &thumb_rule, &cap.images).await;

    let author = ips::clean_attr(&cap.author);
    let posted_at = ips::clean_attr(&cap.posted_at);

    // Store when the site is a registry site. An unknown site still returns
    // the capture to the UI but writes no rows.
    let mut stored = false;
    let mut post_id = None;
    if let Some(name) = site.as_deref() {
        if let Some(reg_site) = app.site(name) {
            let conn = app
                .conn
                .lock()
                .map_err(|_| "database lock poisoned".to_string())?;
            match store_capture(
                &conn,
                &reg_site,
                &cap,
                author.as_deref(),
                posted_at.as_deref(),
                &images,
            ) {
                Ok(id) => {
                    stored = true;
                    post_id = Some(id);
                }
                Err(e) => {
                    tracing::warn!(error = %e, "capture store failed");
                }
            }
        }
    }

    let outcome = CaptureOutcome {
        stored,
        post_id,
        site: site.clone(),
        url: cap.url.clone(),
        title: cap.title.clone(),
        author,
        posted_at,
        embeds: cap.embeds.clone(),
        images,
        spoilers_clicked,
        cookies_exported,
        cf_retried,
    };
    tracing::info!(
        site = ?site,
        stored,
        images = outcome.images.len(),
        spoilers = spoilers_clicked,
        cookies = cookies_exported,
        "capture done"
    );
    let _ = handle.emit("capture-done", &outcome);
    Ok(outcome)
}

fn store_capture(
    conn: &rusqlite::Connection,
    site: &crate::registry::Site,
    cap: &ips::RawCapture,
    author: Option<&str>,
    posted_at: Option<&str>,
    images: &[ImageCandidate],
) -> Result<i64, String> {
    let site_id = posts::ensure_site(conn, site).map_err(|e| e.to_string())?;
    let title = ips::clean_attr(&cap.title);
    let post_id = match posts::insert_post(
        conn,
        site_id,
        &cap.url,
        title.as_deref(),
        None,
        None,
    )
    .map_err(|e| e.to_string())?
    {
        Some(id) => id,
        None => conn
            .query_row("SELECT id FROM posts WHERE url = ?1", [&cap.url], |r| r.get(0))
            .map_err(|e| e.to_string())?,
    };
    conn.execute(
        "UPDATE posts SET
            title = COALESCE(?2, title),
            author = COALESCE(?3, author),
            posted_at = COALESCE(?4, posted_at)
         WHERE id = ?1",
        rusqlite::params![post_id, title, author, posted_at],
    )
    .map_err(|e| e.to_string())?;

    // Replace earlier capture rows for this post, keep the poster row.
    conn.execute(
        "DELETE FROM assets WHERE post_id = ?1 AND kind IN ('inline', 'video')",
        [post_id],
    )
    .map_err(|e| e.to_string())?;
    for img in images {
        posts::insert_asset(
            conn,
            post_id,
            "inline",
            &img.url,
            &img.state,
            img.reason.as_deref(),
        )
        .map_err(|e| e.to_string())?;
    }
    for e in &cap.embeds {
        posts::insert_asset(conn, post_id, "video", e, "eligible", None).map_err(|e| e.to_string())?;
    }
    Ok(post_id)
}

/// Esc / Cancel: stop the capture wait loop. No `.part` is created by this path.
#[tauri::command]
pub fn cancel_capture(app: State<'_, AppState>) -> bool {
    app.capture_cancel.store(true, Ordering::Relaxed);
    true
}

/// Export webview cookies to `cookies.txt` for one URL, standalone (step 6.4).
#[tauri::command]
pub async fn export_capture_cookies(
    app: State<'_, AppState>,
    handle: tauri::AppHandle,
    url: String,
) -> Result<usize, String> {
    let parsed = check_http_url(&url)?;
    let win = handle
        .get_webview_window(CAPTURE_LABEL)
        .ok_or_else(|| "capture window is not open".to_string())?;
    export_cookies(&app, &win, parsed.as_str()).await
}

/// Try to extract a direct video URL from an embed page using a hidden
/// webview when yt-dlp cannot handle the host.
#[tauri::command]
pub async fn intercept_video_url(
    app: State<'_, AppState>,
    handle: tauri::AppHandle,
    embed_url: String,
) -> Result<String, String> {
    let parsed = check_http_url(&embed_url)?;
    const LABEL: &str = "intercept";
    if let Some(win) = handle.get_webview_window(LABEL) {
        let _ = win.close();
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let dir = profile_dir(&app.data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let init = format!("{}\n{}", capture_js(), INTERCEPT_JS);
    let win = WebviewWindowBuilder::new(&handle, LABEL, WebviewUrl::External(parsed.clone()))
        .title("ZOLTAN — intercept")
        .inner_size(800.0, 600.0)
        .visible(false)
        .data_directory(dir)
        .initialization_script(&init)
        .build()
        .map_err(|e| format!("intercept window: {e}"))?;

    let mut found: Option<String> = None;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let js = "JSON.stringify(window.__zoltanVideoUrls || [])";
        if let Ok(raw) = eval_json(&win, js).await {
            if let Ok(urls) = serde_json::from_str::<Vec<String>>(&raw) {
                if let Some(u) = urls.into_iter().find(|u| u.contains(".m3u8") || u.contains(".mp4")) {
                    found = Some(u);
                    break;
                }
            }
        }
    }
    let _ = win.close();
    found.ok_or_else(|| "no video url intercepted".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_urls_pass() {
        assert!(check_http_url("https://dropmms.com/topic/1-x/").is_ok());
        assert!(check_http_url("http://forum.test/t/").is_ok());
        assert!(check_http_url("javascript:alert(1)").is_err());
        assert!(check_http_url("file:///C:/x").is_err());
        assert!(check_http_url("not a url").is_err());
    }

    #[test]
    fn profile_and_jar_paths_live_under_data_dir() {
        let dir = std::path::Path::new("C:/data/zoltan");
        assert_eq!(profile_dir(dir), dir.join("webview-profile"));
        assert_eq!(cookies_path(dir), dir.join("cookies.txt"));
    }

    #[test]
    fn capture_script_is_embedded_and_never_reads_img_src() {
        assert!(CAPTURE_JS.contains("window.__zoltanCapture"));
        assert!(CAPTURE_JS.contains("data-orig-file"));
        assert!(CAPTURE_JS.contains("data-src"));
        assert!(CAPTURE_JS.contains(r#"[data-role="spoilerToggle"]"#));
        assert!(CAPTURE_JS.contains(".ipsSpoiler"));
        assert!(CAPTURE_JS.contains(r#"a[href*="/profile/"]"#));
        assert!(CAPTURE_JS.contains("time[datetime]"));
        assert!(!CAPTURE_JS.contains(".src"), "capture.js must not read img.src");
        assert!(CAPTURE_JS.contains("challenges.cloudflare.com"));
    }
}
