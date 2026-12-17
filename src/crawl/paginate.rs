//! Listing pagination (step 1.4): follow the registry next control or the
//! `/page/{n}/` template, and stop on the guard limits.
//!
//! Phase 8: drift warning on zero captures for a known-good site (8.2),
//! family fallback and served host logging (8.4).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use reqwest::Url;
use rusqlite::Connection;
use scraper::Html;
use serde::{Deserialize, Serialize};

use crate::constants::{MAX_ASSETS, MAX_PAGES};
use crate::crawl::http::Http;
use crate::crawl::listing::{fetch_next_page, fetch_page, page_url};
use crate::crawl::parse::{parse_cards, selectors, store_cards};
use crate::db::posts;
use crate::error::Result;
use crate::registry::Site;

/// Why the crawl loop stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    MaxPages,
    MaxAssets,
    MissingNext,
    ZeroYieldLoop,
    Cancelled,
}

/// Step 8.2: the page loaded but the card selector captured nothing on a
/// site that is known good (already produced posts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DriftWarning {
    pub site: String,
    pub page: usize,
    pub url: String,
    pub reason: String,
    pub detail: String,
}

/// Progress sent to the UI after each parsed page.
#[derive(Debug, Clone, Serialize)]
pub struct PageProgress {
    pub site: String,
    pub page: usize,
    pub fresh: usize,
    pub new_posts: usize,
    pub assets: usize,
    /// Set when a selector drift warning was raised on this page.
    pub drift: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CrawlOutcome {
    pub pages: usize,
    pub new_posts: usize,
    pub assets: usize,
    pub stop: StopReason,
    pub warnings: Vec<DriftWarning>,
    /// Hosts that served listing pages during this crawl.
    pub served_hosts: Vec<String>,
}

/// Host (with port when present and scheme prefix for non-https test hosts).
fn origin_of(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    let authority = match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    };
    Some(if url.scheme() == "https" {
        authority
    } else {
        format!("{}://{authority}", url.scheme())
    })
}

/// Next page URL: first match of the registry `pagination` selector, else the
/// `/page/{n}/` template on the host that served this page.
pub fn next_page_url(html: &str, current_url: &str, site: &Site, page_no: usize) -> Option<String> {
    let current = Url::parse(current_url).ok()?;
    let doc = Html::parse_document(html);
    if let Ok(sels) = selectors(&site.pagination) {
        for sel in sels {
            if let Some(a) = doc.select(&sel).next() {
                if let Some(href) = a.value().attr("href") {
                    let href = href.trim();
                    if !href.is_empty() && !href.starts_with('#') {
                        if let Ok(u) = current.join(href) {
                            return Some(u.to_string());
                        }
                    }
                }
            }
        }
    }
    if site.listing.contains("{n}") {
        let origin = origin_of(&current)?;
        return Some(page_url(&origin, &site.listing, page_no + 1));
    }
    None
}

/// Saved crawl position for restart recovery (step 9.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CrawlCursor {
    page: usize,
    next_url: Option<String>,
    referer: Option<String>,
}

fn cursor_key(site: &str) -> String {
    format!("crawl_cursor:{site}")
}

fn load_cursor(conn: &Mutex<Connection>, site: &str) -> Option<CrawlCursor> {
    let c = conn.lock().unwrap_or_else(|e| e.into_inner());
    let raw: Option<String> = c
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            [cursor_key(site)],
            |r| r.get(0),
        )
        .ok();
    raw.and_then(|s| serde_json::from_str::<CrawlCursor>(&s).ok())
        .filter(|c| c.page > 0)
}

fn save_cursor(conn: &Mutex<Connection>, site: &str, cursor: &CrawlCursor) {
    let Ok(raw) = serde_json::to_string(cursor) else {
        return;
    };
    let c = conn.lock().unwrap_or_else(|e| e.into_inner());
    let _ = c.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![cursor_key(site), raw],
    );
}

fn clear_cursor(conn: &Mutex<Connection>, site: &str) {
    let c = conn.lock().unwrap_or_else(|e| e.into_inner());
    let _ = c.execute("DELETE FROM settings WHERE key = ?1", [cursor_key(site)]);
}

/// Saved crawl cursors for the UI resume line (step 9.1).
pub fn list_cursors(conn: &Connection) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let Ok(mut stmt) = conn
        .prepare("SELECT key, value FROM settings WHERE key LIKE 'crawl_cursor:%' ORDER BY key")
    else {
        return out;
    };
    if let Ok(rows) = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    }) {
        for (k, v) in rows.flatten() {
            if let Some(site) = k.strip_prefix("crawl_cursor:") {
                if let Ok(c) = serde_json::from_str::<CrawlCursor>(&v) {
                    if c.page > 0 {
                        out.push((site.to_string(), c.page));
                    }
                }
            }
        }
    }
    out
}

/// Crawl listing pages for a site, storing posts as they arrive.
/// Stops on 50 pages, 1000 assets, a missing next page, or 3 pages in a row
/// that add no new post URL. A page with zero captures on a known-good site
/// raises a `selector drift` warning and keeps crawling. A saved cursor from an
/// interrupted run resumes at the next page (step 9.1).
pub async fn crawl_site(
    http: &Http,
    conn: &Mutex<Connection>,
    site: &Site,
    max_pages: usize,
    cancel: Option<&AtomicBool>,
    on_page: Option<&(dyn Fn(PageProgress) + Send + Sync)>,
) -> Result<CrawlOutcome> {
    let (site_id, mut known_good) = {
        let c = conn.lock().unwrap_or_else(|e| e.into_inner());
        let id = posts::ensure_site(&c, site)?;
        let known = posts::count_posts_for_site(&c, id)? > 0;
        (id, known)
    };
    let max_pages = max_pages.min(MAX_PAGES);

    let mut page_no = 0usize;
    let mut run_pages = 0usize;
    let mut new_posts = 0usize;
    let mut assets = 0usize;
    let mut zero_streak = 0usize;
    let mut next_url: Option<String> = None;
    let mut referer: Option<String> = None;
    if let Some(c) = load_cursor(conn, &site.name) {
        page_no = c.page;
        next_url = c.next_url;
        referer = c.referer;
        tracing::info!(site = %site.name, page = page_no, "resuming crawl from saved cursor");
    }
    let mut dedup = crate::crawl::Dedup::new();
    let mut warnings: Vec<DriftWarning> = Vec::new();
    let mut served_hosts: Vec<String> = Vec::new();

    loop {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            return Ok(CrawlOutcome {
                pages: run_pages,
                new_posts,
                assets,
                stop: StopReason::Cancelled,
                warnings,
                served_hosts,
            });
        }
        if run_pages >= max_pages {
            return Ok(CrawlOutcome {
                pages: run_pages,
                new_posts,
                assets,
                stop: StopReason::MaxPages,
                warnings,
                served_hosts,
            });
        }
        let this_page = page_no + 1;

        // Page 1 uses the site template. Later pages follow the next control
        // or the template; family fallback applies on failure (step 8.4).
        let fetched = match &next_url {
            None => fetch_page(http, site, this_page).await,
            Some(url) => {
                fetch_next_page(http, site, url, referer.as_deref(), this_page).await
            }
        };
        let page = match fetched {
            Ok(p) => p,
            Err(e) => {
                if this_page == 1 {
                    return Err(e);
                }
                tracing::warn!(site = %site.name, page = this_page, error = %e, "no next page");
                clear_cursor(conn, &site.name);
                return Ok(CrawlOutcome {
                    pages: run_pages,
                    new_posts,
                    assets,
                    stop: StopReason::MissingNext,
                    warnings,
                    served_hosts,
                });
            }
        };

        page_no = this_page;
        run_pages += 1;
        if !served_hosts.contains(&page.served_host) {
            served_hosts.push(page.served_host.clone());
        }
        let parsed = parse_cards(&page.html, &page.url, site)?;

        // The host that served is logged on every asset (PROJECT.md §5).
        for card in &parsed {
            tracing::info!(
                site = %site.name,
                served_host = %page.served_host,
                asset = %card.post_url,
                poster = ?card.poster_url,
                "asset from served host"
            );
        }

        // Global URL dedup: checked before insert (step 1.5).
        let cards: Vec<_> = parsed
            .iter()
            .filter(|c| dedup.accept(&c.post_url))
            .cloned()
            .collect();

        // Step 8.2: zero captures on a known-good page means selector drift.
        let drift = if parsed.is_empty() && known_good {
            let warning = DriftWarning {
                site: site.name.clone(),
                page: page_no,
                url: page.url.clone(),
                reason: "selector drift".into(),
                detail: "zero captures on a known-good page".into(),
            };
            tracing::warn!(
                site = %site.name,
                page = page_no,
                url = %page.url,
                reason = "selector drift",
                "zero captures on a known-good page"
            );
            let text = format!(
                "selector drift: zero captures on a known-good page ({} page {page_no})",
                site.name
            );
            warnings.push(warning);
            Some(text)
        } else {
            None
        };

        let (inserted, total_assets) = {
            let c = conn.lock().unwrap_or_else(|e| e.into_inner());
            let inserted = store_cards(&c, site_id, &cards)?;
            let total_assets = posts::count_assets_for_site(&c, site_id)?;
            (inserted, total_assets)
        };
        if inserted > 0 {
            known_good = true;
        }
        new_posts += inserted;
        assets = total_assets as usize;

        tracing::info!(
            site = %site.name,
            page = page_no,
            served_host = %page.served_host,
            fresh = cards.len(),
            new_posts = inserted,
            assets,
            "page parsed"
        );
        if let Some(cb) = on_page {
            cb(PageProgress {
                site: site.name.clone(),
                page: page_no,
                fresh: cards.len(),
                new_posts,
                assets,
                drift,
            });
        }

        if inserted == 0 {
            zero_streak += 1;
        } else {
            zero_streak = 0;
        }
        if zero_streak >= 3 {
            clear_cursor(conn, &site.name);
            return Ok(CrawlOutcome {
                pages: run_pages,
                new_posts,
                assets,
                stop: StopReason::ZeroYieldLoop,
                warnings,
                served_hosts,
            });
        }
        if assets >= MAX_ASSETS {
            clear_cursor(conn, &site.name);
            return Ok(CrawlOutcome {
                pages: run_pages,
                new_posts,
                assets,
                stop: StopReason::MaxAssets,
                warnings,
                served_hosts,
            });
        }

        match next_page_url(&page.html, &page.url, site, page_no) {
            Some(u) => {
                // Step 9.1: persist the cursor so the next launch / crawl resumes here.
                save_cursor(
                    conn,
                    &site.name,
                    &CrawlCursor {
                        page: page_no,
                        next_url: Some(u.clone()),
                        referer: Some(page.url.clone()),
                    },
                );
                referer = Some(page.url.clone());
                next_url = Some(u);
            }
            None => {
                clear_cursor(conn, &site.name);
                return Ok(CrawlOutcome {
                    pages: run_pages,
                    new_posts,
                    assets,
                    stop: StopReason::MissingNext,
                    warnings,
                    served_hosts,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crawl::http::Http;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;

    const REG: &str = include_str!("../../registry/sites.toml");

    fn site_with_host(host: &str) -> Site {
        let mut site = crate::registry::parse(REG).unwrap().remove("fsiblog").unwrap();
        site.family = vec![host.to_string()];
        site
    }

    fn temp_db(tag: &str) -> (std::path::PathBuf, Connection) {
        let dir = std::env::temp_dir().join(format!("zoltan-page-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let conn = crate::db::open(&dir.join("zoltan.db")).unwrap();
        (dir, conn)
    }

    /// Tiny HTTP server: calls `make(page)` on /page/{N}/ requests, `None` -> 404.
    fn spawn_server<F>(make: F) -> String
    where
        F: Fn(usize) -> Option<String> + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let make = Arc::new(make);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                let page = path
                    .trim_matches('/')
                    .strip_prefix("page/")
                    .and_then(|p| p.trim_end_matches('/').parse::<usize>().ok());
                let html = page.and_then(|p| make(p));
                let resp = match html {
                    Some(body) => format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    ),
                    None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                };
                let _ = s.write_all(resp.as_bytes());
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    /// Server that returns the same 200 HTML for every request.
    fn spawn_static(body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    /// Base URL of a port with no listener (connection refused = dead host).
    fn dead_origin() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        format!("http://127.0.0.1:{port}")
    }

    fn card_html(n: usize) -> String {
        format!(
            r#"<html><body><article class="loop-video" data-main-thumb="/t{n}.jpg">
               <a href="/post-{n}/">Post {n}</a></article></body></html>"#
        )
    }

    #[tokio::test]
    async fn stops_on_missing_next_page() {
        let host = spawn_server(|p| (p <= 3).then(|| card_html(p)));
        let site = site_with_host(&host);
        let (dir, conn) = temp_db("missing");
        let shared = Mutex::new(conn);
        let http = Http::new().unwrap();

        let out = crawl_site(&http, &shared, &site, 50, None, None).await.unwrap();
        assert_eq!(out.stop, StopReason::MissingNext);
        assert_eq!(out.pages, 3);
        assert_eq!(out.new_posts, 3);
        assert_eq!(out.assets, 3);

        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn loop_guard_fires_on_repeat_page() {
        // Every page returns the same single card: zero new URLs after page 1.
        let host = spawn_server(|_| Some(card_html(1)));
        let site = site_with_host(&host);
        let (dir, conn) = temp_db("loop");
        let shared = Mutex::new(conn);
        let http = Http::new().unwrap();

        let out = crawl_site(&http, &shared, &site, 50, None, None).await.unwrap();
        assert_eq!(out.stop, StopReason::ZeroYieldLoop);
        assert_eq!(out.pages, 4); // 1 new page + 3 zero-yield pages
        assert_eq!(out.new_posts, 1);

        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stops_on_page_limit() {
        let host = spawn_server(|p| Some(card_html(p)));
        let site = site_with_host(&host);
        let (dir, conn) = temp_db("max");
        let shared = Mutex::new(conn);
        let http = Http::new().unwrap();

        let out = crawl_site(&http, &shared, &site, 5, None, None).await.unwrap();
        assert_eq!(out.stop, StopReason::MaxPages);
        assert_eq!(out.pages, 5);
        assert_eq!(out.new_posts, 5);

        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 8.4: a dead family member falls through to the next member.
    #[tokio::test]
    async fn dead_family_falls_through_to_next_member() {
        let good = spawn_server(|p| (p <= 2).then(|| card_html(p)));
        let dead = dead_origin();
        let mut site = site_with_host(&good);
        site.family = vec![dead, good.clone()];
        let (dir, conn) = temp_db("family-dead");
        let shared = Mutex::new(conn);
        let http = Http::new().unwrap();

        let out = crawl_site(&http, &shared, &site, 50, None, None).await.unwrap();
        assert_eq!(out.stop, StopReason::MissingNext);
        assert_eq!(out.pages, 2);
        assert_eq!(out.new_posts, 2);
        assert!(out.warnings.is_empty(), "a healthy fallback is not drift");
        assert_eq!(out.served_hosts, ["127.0.0.1"]);
        // Cards came from the live member.
        let first_url: String = shared
            .lock()
            .unwrap()
            .query_row("SELECT url FROM posts ORDER BY id LIMIT 1", [], |r| r.get(0))
            .unwrap();
        assert!(first_url.starts_with(&good), "{first_url}");

        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 8.4: a Cloudflare 200 challenge falls through to the next member.
    #[tokio::test]
    async fn cloudflare_challenge_falls_through_to_next_member() {
        let cf = spawn_static(
            r#"<html><head><title>Just a moment...</title></head><body><div id="challenge-form"></div><script src="https://challenges.cloudflare.com/x"></script></body></html>"#,
        );
        let good = spawn_server(|p| (p <= 1).then(|| card_html(p)));
        let mut site = site_with_host(&good);
        site.family = vec![cf, good.clone()];
        let (dir, conn) = temp_db("family-cf");
        let shared = Mutex::new(conn);
        let http = Http::new().unwrap();

        let out = crawl_site(&http, &shared, &site, 50, None, None).await.unwrap();
        assert_eq!(out.new_posts, 1);
        assert_eq!(out.pages, 1);
        assert_eq!(out.stop, StopReason::MissingNext);
        assert!(out.warnings.is_empty());

        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 8.2 check: a broken selector on a known-good site raises the
    /// drift warning, keeps the old posts, and keeps crawling.
    #[tokio::test]
    async fn broken_selector_raises_drift_warning_on_known_good_site() {
        // First crawl stores one post, so the site is known good.
        let host = spawn_server(|_| Some(card_html(1)));
        let mut site = site_with_host(&host);
        let (dir, conn) = temp_db("drift");
        let shared = Mutex::new(conn);
        let http = Http::new().unwrap();
        let first = crawl_site(&http, &shared, &site, 1, None, None).await.unwrap();
        assert_eq!(first.new_posts, 1);
        assert!(first.warnings.is_empty());
        // Drop the saved cursor so this run starts fresh at page 1.
        shared
            .lock()
            .unwrap()
            .execute("DELETE FROM settings", [])
            .unwrap();

        // Break the card selector: the page now parses zero cards.
        site.card_sel = "article.card-that-does-not-exist".into();

        let seen_drift: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = seen_drift.clone();
        let cb = move |p: PageProgress| {
            sink.lock().unwrap().push(p.drift);
        };
        let out = crawl_site(&http, &shared, &site, 10, None, Some(&cb)).await.unwrap();
        let seen_drift = seen_drift.lock().unwrap();
        assert_eq!(out.stop, StopReason::ZeroYieldLoop);
        assert_eq!(out.pages, 3); // keeps crawling until the loop guard
        assert_eq!(out.warnings.len(), 3);
        assert_eq!(out.warnings[0].reason, "selector drift");
        assert_eq!(out.warnings[0].detail, "zero captures on a known-good page");
        assert_eq!(out.warnings[0].site, "fsiblog");
        assert_eq!(out.warnings[0].page, 1);
        assert!(seen_drift.iter().all(|d| d.is_some()));

        // The earlier post is still in the database.
        let count: i64 = shared
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM posts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);

        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A new site with zero captures on its first page is not called drift.
    #[tokio::test]
    async fn first_crawl_with_zero_cards_is_not_drift() {
        let host = spawn_server(|_| Some("<html><body>no cards here</body></html>".into()));
        let site = site_with_host(&host);
        let (dir, conn) = temp_db("drift-new");
        let shared = Mutex::new(conn);
        let http = Http::new().unwrap();
        let out = crawl_site(&http, &shared, &site, 2, None, None).await.unwrap();
        assert!(out.warnings.is_empty());
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Step 9.1: an interrupted crawl resumes from its saved cursor after a
    /// restart, and clears the cursor when the listing ends.
    #[tokio::test]
    async fn crawl_resumes_after_restart_from_saved_cursor() {
        let host = spawn_server(|p| (p <= 4).then(|| card_html(p)));
        let site = site_with_host(&host);
        let (dir, conn) = temp_db("resume");
        let shared = Mutex::new(conn);
        let http = Http::new().unwrap();

        let first = crawl_site(&http, &shared, &site, 2, None, None).await.unwrap();
        assert_eq!((first.pages, first.new_posts), (2, 2));
        assert_eq!(first.stop, StopReason::MaxPages);
        assert_eq!(
            list_cursors(&shared.lock().unwrap()),
            vec![("fsiblog".to_string(), 2)]
        );

        // Simulated restart: same DB, the next crawl starts at page 3.
        let second = crawl_site(&http, &shared, &site, 2, None, None).await.unwrap();
        assert_eq!((second.pages, second.new_posts), (2, 2));
        assert_eq!(second.stop, StopReason::MaxPages);
        assert_eq!(
            list_cursors(&shared.lock().unwrap()),
            vec![("fsiblog".to_string(), 4)]
        );

        // Third run reaches page 5 (404): MissingNext and the cursor is cleared.
        let third = crawl_site(&http, &shared, &site, 2, None, None).await.unwrap();
        assert_eq!(third.stop, StopReason::MissingNext);
        assert_eq!(third.pages, 0);
        assert!(list_cursors(&shared.lock().unwrap()).is_empty());
        let total: i64 = shared
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM posts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, 4);

        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 1 check on the live site. Run with:
    /// cargo test live_fsiblog -- --ignored --nocapture
    #[tokio::test]
    #[ignore = "live network: fsiblog.dog"]
    async fn live_fsiblog_ten_pages() {
        let site = crate::registry::parse(REG).unwrap().remove("fsiblog").unwrap();
        let (dir, conn) = temp_db("live");
        let shared = Mutex::new(conn);
        let http = Http::new().unwrap();

        let out = crawl_site(&http, &shared, &site, 10, None, None).await.unwrap();
        let c = shared.lock().unwrap();
        let total: i64 = posts::count_posts(&c).unwrap();
        let distinct: i64 = c
            .query_row("SELECT COUNT(DISTINCT url) FROM posts", [], |r| r.get(0))
            .unwrap();
        println!("live outcome: {out:?} total={total} distinct={distinct}");
        assert_eq!(out.stop, StopReason::MaxPages);
        assert_eq!(out.pages, 10);
        assert_eq!(total, distinct, "duplicate post URLs");
        assert_eq!(total, out.new_posts as i64);
        drop(c);
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn follows_pagination_selector_when_present() {
        let site = site_with_host("example.test");
        let html = r#"<html><body>
            <a class="next" href="/page/7/">Next</a>
        </body></html>"#;
        assert_eq!(
            next_page_url(html, "https://example.test/page/6/", &site, 6).as_deref(),
            Some("https://example.test/page/7/")
        );
        // With no next control, the template on the serving host is used.
        assert_eq!(
            next_page_url("<html></html>", "https://example.test/page/6/", &site, 6).as_deref(),
            Some("https://example.test/page/7/")
        );
    }
}
