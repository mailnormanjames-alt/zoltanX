//! Listing pagination (step 1.4): follow the registry next control or the
//! `/page/{n}/` template, and stop on the guard limits.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use reqwest::Url;
use serde::Serialize;
use rusqlite::Connection;
use scraper::Html;

use crate::constants::{MAX_ASSETS, MAX_PAGES};
use crate::crawl::http::Http;
use crate::crawl::listing::{fetch_page, page_url};
use crate::crawl::parse::{parse_cards, selectors, store_cards};
use crate::db::posts;
use crate::error::{Result, ZError};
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

/// Progress sent to the UI after each parsed page.
#[derive(Debug, Clone, Serialize)]
pub struct PageProgress {
    pub site: String,
    pub page: usize,
    pub fresh: usize,
    pub new_posts: usize,
    pub assets: usize,
}

#[derive(Debug, Clone)]
pub struct CrawlOutcome {
    pub pages: usize,
    pub new_posts: usize,
    pub assets: usize,
    pub stop: StopReason,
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

/// Crawl listing pages for a site, storing posts as they arrive.
/// Stops on 50 pages, 1000 assets, a missing next page, or 3 pages in a row
/// that add no new post URL.
pub async fn crawl_site(
    http: &Http,
    conn: &Mutex<Connection>,
    site: &Site,
    max_pages: usize,
    cancel: Option<&AtomicBool>,
    on_page: Option<&(dyn Fn(PageProgress) + Send + Sync)>,
) -> Result<CrawlOutcome> {
    let site_id = {
        let c = conn.lock().unwrap_or_else(|e| e.into_inner());
        posts::ensure_site(&c, site)?
    };
    let max_pages = max_pages.min(MAX_PAGES);

    let mut page_no = 0usize;
    let mut new_posts = 0usize;
    let mut assets = 0usize;
    let mut zero_streak = 0usize;
    let mut next_url: Option<String> = None;
    let mut referer: Option<String> = None;
    let mut dedup = crate::crawl::Dedup::new();

    loop {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            return Ok(CrawlOutcome {
                pages: page_no,
                new_posts,
                assets,
                stop: StopReason::Cancelled,
            });
        }
        if page_no >= max_pages {
            return Ok(CrawlOutcome {
                pages: page_no,
                new_posts,
                assets,
                stop: StopReason::MaxPages,
            });
        }
        let this_page = page_no + 1;

        // Page 1 uses the site template. Later pages follow the next control
        // or the template on the host that served the previous page.
        let fetched = match &next_url {
            None => fetch_page(http, site, this_page).await,
            Some(url) => match http.get(url, referer.as_deref()).await {
                Ok(resp) if (200..300).contains(&resp.status) => Ok(crate::crawl::listing::ListingPage {
                    page_no: this_page,
                    url: resp.url,
                    html: resp.body,
                }),
                Ok(resp) => Err(ZError::Http(format!("HTTP {} from {url}", resp.status))),
                Err(e) => Err(e),
            },
        };
        let page = match fetched {
            Ok(p) => p,
            Err(e) => {
                if this_page == 1 {
                    return Err(e);
                }
                tracing::warn!(site = %site.name, page = this_page, error = %e, "no next page");
                return Ok(CrawlOutcome {
                    pages: page_no,
                    new_posts,
                    assets,
                    stop: StopReason::MissingNext,
                });
            }
        };

        page_no = this_page;
        let parsed = parse_cards(&page.html, &page.url, site)?;
        // Global URL dedup: checked before insert (step 1.5).
        let cards: Vec<_> = parsed
            .into_iter()
            .filter(|c| dedup.accept(&c.post_url))
            .collect();
        let (inserted, total_assets) = {
            let c = conn.lock().unwrap_or_else(|e| e.into_inner());
            let inserted = store_cards(&c, site_id, &cards)?;
            let total_assets = posts::count_assets_for_site(&c, site_id)?;
            (inserted, total_assets)
        };
        new_posts += inserted;
        assets = total_assets as usize;

        tracing::info!(
            site = %site.name,
            page = page_no,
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
            });
        }

        if inserted == 0 {
            zero_streak += 1;
        } else {
            zero_streak = 0;
        }
        if zero_streak >= 3 {
            return Ok(CrawlOutcome {
                pages: page_no,
                new_posts,
                assets,
                stop: StopReason::ZeroYieldLoop,
            });
        }
        if assets >= MAX_ASSETS {
            return Ok(CrawlOutcome {
                pages: page_no,
                new_posts,
                assets,
                stop: StopReason::MaxAssets,
            });
        }

        match next_page_url(&page.html, &page.url, site, page_no) {
            Some(u) => {
                referer = Some(page.url.clone());
                next_url = Some(u);
            }
            None => {
                return Ok(CrawlOutcome {
                    pages: page_no,
                    new_posts,
                    assets,
                    stop: StopReason::MissingNext,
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
