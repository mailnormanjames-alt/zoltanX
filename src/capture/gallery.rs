//! Gallery path (Phase 7): image-set capture for `gallery` sites.
//!
//! The set is read from the page `ImageGallery` JSON-LD block (`contentUrl` /
//! `url` entries). No `img.src` is read. The URL filter pass from PROJECT.md
//! §11 runs here; rejected images stay in the set with a reason.

use std::collections::HashSet;

use reqwest::Url;
use rusqlite::Connection;
use scraper::{Html, Selector};
use serde::Serialize;
use serde_json::Value;

use crate::capture::filter;
use crate::crawl::http::Http;
use crate::db::posts;
use crate::error::{Result, ZError};
use crate::registry::Site;

/// One image of a gallery set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GalleryImage {
    pub url: String,
    /// `eligible` or `rejected`.
    pub state: String,
    pub reason: Option<String>,
}

/// One parsed gallery set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GallerySet {
    pub url: String,
    /// Host that served the gallery page (logged on every asset).
    pub served_host: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub posted_at: Option<String>,
    pub images: Vec<GalleryImage>,
}

fn meta_content(doc: &Html, property: &str) -> Option<String> {
    let sel = Selector::parse(&format!("meta[property=\"{property}\"]")).ok()?;
    doc.select(&sel)
        .next()
        .and_then(|el| el.value().attr("content"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn is_gallery_type(v: &Value) -> bool {
    match v.get("@type") {
        Some(Value::String(s)) => s == "ImageGallery",
        Some(Value::Array(a)) => a.iter().any(|x| x.as_str() == Some("ImageGallery")),
        _ => false,
    }
}

fn find_image_gallery(v: &Value) -> Option<&Value> {
    match v {
        Value::Array(a) => a.iter().find_map(find_image_gallery),
        Value::Object(_) => {
            if is_gallery_type(v) {
                return Some(v);
            }
            v.get("@graph").and_then(find_image_gallery)
        }
        _ => None,
    }
}

fn image_url_from_item(item: &Value) -> Option<&str> {
    match item {
        Value::String(s) => Some(s.as_str()),
        Value::Object(_) => item
            .get("contentUrl")
            .and_then(|v| v.as_str())
            .or_else(|| item.get("url").and_then(|v| v.as_str())),
        _ => None,
    }
}

/// Parse a gallery page into an image set. Errors when the page has no
/// `ImageGallery` data or no image URLs (no silent zero).
pub fn parse_gallery_set(html: &str, page_url: &str) -> Result<GallerySet> {
    let base = Url::parse(page_url).map_err(|e| ZError::Crawl(format!("url {page_url}: {e}")))?;
    let doc = Html::parse_document(html);

    let mut gallery: Option<Value> = None;
    if let Ok(sel) = Selector::parse(r#"script[type="application/ld+json"]"#) {
        for el in doc.select(&sel) {
            let text: String = el.text().collect();
            let Ok(v) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if let Some(g) = find_image_gallery(&v) {
                gallery = Some(g.clone());
                break;
            }
        }
    }
    let g = gallery.ok_or_else(|| ZError::Crawl("gallery: no ImageGallery data on page".into()))?;

    let canonical = Selector::parse(r#"link[rel="canonical"]"#)
        .ok()
        .and_then(|sel| doc.select(&sel).next())
        .and_then(|el| el.value().attr("href"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let url = canonical
        .and_then(|c| base.join(&c).ok())
        .map(|u| u.to_string())
        .unwrap_or_else(|| page_url.to_string());

    let h1 = Selector::parse("h1")
        .ok()
        .and_then(|sel| doc.select(&sel).next())
        .map(|el| el.text().collect::<String>())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    let title = g
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| meta_content(&doc, "og:title"))
        .or(h1);

    let json_author = g.get("author").and_then(|a| match a {
        Value::String(s) => Some(s.clone()),
        Value::Object(_) => a.get("name").and_then(|n| n.as_str()).map(str::to_string),
        _ => None,
    });
    let html_author = Selector::parse(r#"a[href*="/author/"]"#)
        .ok()
        .and_then(|sel| doc.select(&sel).next())
        .map(|el| el.text().collect::<String>())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    let author = json_author
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or(html_author);

    let html_time = Selector::parse("time[datetime]")
        .ok()
        .and_then(|sel| doc.select(&sel).next())
        .and_then(|el| el.value().attr("datetime"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let posted_at = g
        .get("datePublished")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(html_time);

    let mut raw_urls: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |raw: &str| {
        let raw = raw.trim();
        if raw.is_empty() {
            return;
        }
        if let Ok(u) = base.join(raw) {
            let s = u.to_string();
            if seen.insert(s.clone()) {
                raw_urls.push(s);
            }
        }
    };
    match g.get("image") {
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(u) = image_url_from_item(item) {
                    push(u);
                }
            }
        }
        Some(v @ (Value::String(_) | Value::Object(_))) => {
            if let Some(u) = image_url_from_item(v) {
                push(u);
            }
        }
        _ => {}
    }
    if raw_urls.is_empty() {
        return Err(ZError::Crawl(
            "gallery: no image URLs in ImageGallery data".into(),
        ));
    }

    let images = raw_urls
        .into_iter()
        .map(|u| match filter::check_url(&u) {
            Some(reason) => GalleryImage {
                url: u,
                state: "rejected".into(),
                reason: Some(reason.to_string()),
            },
            None => GalleryImage {
                url: u,
                state: "eligible".into(),
                reason: None,
            },
        })
        .collect();

    let served_host = base.host_str().unwrap_or("").to_string();
    Ok(GallerySet {
        url,
        served_host,
        title,
        author,
        posted_at,
        images,
    })
}

/// Fetch a gallery page with the paced HTTP client and parse its image set.
pub async fn fetch_gallery_set(http: &Http, url: &str) -> Result<GallerySet> {
    let resp = http.get(url, None).await?;
    if resp.status != 200 {
        return Err(ZError::Crawl(format!(
            "gallery page HTTP {} from {url}",
            resp.status
        )));
    }
    parse_gallery_set(&resp.body, &resp.url)
}

/// Swap the host of `original` for a family member. A member may be a plain
/// domain or a full origin (local tests).
fn swap_host(original: &Url, member: &str) -> Option<Url> {
    let member = member.trim();
    if member.is_empty() {
        return None;
    }
    if member.contains("://") {
        let mut base = Url::parse(member).ok()?;
        base.set_path(original.path());
        base.set_query(original.query());
        return Some(base);
    }
    let base = Url::parse(&format!("https://{member}")).ok()?;
    let mut out = original.clone();
    out.set_host(base.host_str()).ok()?;
    match base.port() {
        Some(p) => out.set_port(Some(p)).ok()?,
        None => out.set_port(None).ok()?,
    }
    out.set_scheme(base.scheme()).ok()?;
    Some(out)
}

/// Fetch a gallery set with family fallback (step 8.4): try the URL, then
/// the same path on each family member when DNS, HTTP, Cloudflare or parse
/// fails. The served host is logged.
pub async fn fetch_gallery_set_family(http: &Http, url: &str, family: &[String]) -> Result<GallerySet> {
    let original = Url::parse(url).map_err(|e| ZError::Crawl(format!("url {url}: {e}")))?;
    let mut tried: Vec<String> = vec![url.to_string()];
    for member in family {
        if let Some(u) = swap_host(&original, member) {
            let s = u.to_string();
            if !tried.contains(&s) {
                tried.push(s);
            }
        }
    }
    let mut last_err: Option<ZError> = None;
    for target in tried {
        match http.get(&target, None).await {
            Ok(resp) if resp.status == 200 && crate::crawl::listing::looks_like_challenge(&resp.body) => {
                tracing::warn!(
                    failed_host = %target,
                    reason = "Cloudflare challenge",
                    "gallery family member failed, trying next"
                );
                last_err = Some(ZError::Crawl(format!("Cloudflare challenge from {target}")));
            }
            Ok(resp) if resp.status == 200 => match parse_gallery_set(&resp.body, &resp.url) {
                Ok(set) => {
                    tracing::info!(
                        served_host = %set.served_host,
                        url = %target,
                        "gallery fetched"
                    );
                    return Ok(set);
                }
                Err(e) => {
                    tracing::warn!(failed_host = %target, reason = %e, "gallery page rejected, trying next");
                    last_err = Some(e);
                }
            },
            Ok(resp) => {
                tracing::warn!(
                    failed_host = %target,
                    status = resp.status,
                    "gallery family member failed, trying next"
                );
                last_err = Some(ZError::Crawl(format!(
                    "gallery page HTTP {} from {target}",
                    resp.status
                )));
            }
            Err(e) => {
                tracing::warn!(
                    failed_host = %target,
                    error = %e,
                    "gallery family member failed, trying next"
                );
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| ZError::Crawl(format!("gallery page failed: {url}"))))
}

/// Replace the inline asset rows of one post with this image set. Rejected
/// images are stored with their reason and kept visible.
pub fn replace_inline_assets(
    conn: &Connection,
    post_id: i64,
    images: &[GalleryImage],
) -> Result<()> {
    conn.execute(
        "DELETE FROM assets WHERE post_id = ?1 AND kind = 'inline'",
        [post_id],
    )?;
    for img in images {
        posts::insert_asset(
            conn,
            post_id,
            "inline",
            &img.url,
            &img.state,
            img.reason.as_deref(),
        )?;
    }
    Ok(())
}

/// Store a captured gallery set as a post plus inline asset rows. Returns the
/// post id.
pub fn store_gallery_set(conn: &Connection, site: &Site, set: &GallerySet) -> Result<i64> {
    let site_id = posts::ensure_site(conn, site)?;
    let post_id = match posts::insert_post(conn, site_id, &set.url, set.title.as_deref(), None, None)?
    {
        Some(id) => id,
        None => conn.query_row("SELECT id FROM posts WHERE url = ?1", [&set.url], |r| r.get(0))?,
    };
    conn.execute(
        "UPDATE posts SET
            title = COALESCE(?2, title),
            author = COALESCE(?3, author),
            posted_at = COALESCE(?4, posted_at)
         WHERE id = ?1",
        rusqlite::params![post_id, set.title, set.author, set.posted_at],
    )?;
    for img in &set.images {
        tracing::info!(
            site = %site.name,
            served_host = %set.served_host,
            asset = %img.url,
            state = %img.state,
            "gallery asset from served host"
        );
    }
    replace_inline_assets(conn, post_id, &set.images)?;
    Ok(post_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTML: &str = r#"<html><head>
        <link rel="canonical" href="https://g.test/gallery/set-one/">
        <meta property="og:title" content="OG Title">
        <script type="application/ld+json">{"@context":"https://schema.org","@type":"WebSite","name":"G"}</script>
        <script type="application/ld+json">{
            "@context":"https://schema.org","@type":"ImageGallery","name":"Set One",
            "datePublished":"2026-12-17T03:01:27+00:00","numberOfItems":3,
            "image":[
                {"@type":"ImageObject","contentUrl":"https://g.test/images/01.jpg"},
                {"@type":"ImageObject","contentUrl":"/images/02.jpg"},
                {"@type":"ImageObject","url":"https://g.test/avatar/03.png"}
            ]
        }</script>
    </head><body>
        <h1>Set One</h1>
        <div class="gallery-byline">Curated by <a href="/author/neha/" rel="author">Neha Gupta</a>
        <time datetime="2026-12-17">Dec 17, 2026</time></div>
        <img src="/images/01.jpg"><img data-src="/images/04.jpg">
    </body></html>"#;

    #[test]
    fn parses_jsonld_image_set_and_applies_url_filter() {
        let set = parse_gallery_set(HTML, "https://g.test/gallery/set-one/").unwrap();
        assert_eq!(set.url, "https://g.test/gallery/set-one/");
        assert_eq!(set.title.as_deref(), Some("Set One"));
        assert_eq!(set.author.as_deref(), Some("Neha Gupta"));
        assert_eq!(set.posted_at.as_deref(), Some("2026-12-17T03:01:27+00:00"));
        assert_eq!(set.images.len(), 3);
        assert_eq!(set.images[0].url, "https://g.test/images/01.jpg");
        assert_eq!(set.images[0].state, "eligible");
        assert_eq!(set.images[1].url, "https://g.test/images/02.jpg");
        assert_eq!(set.images[1].state, "eligible");
        // Avatar URL is rejected but stays in the set with a reason.
        assert_eq!(set.images[2].url, "https://g.test/avatar/03.png");
        assert_eq!(set.images[2].state, "rejected");
        assert_eq!(set.images[2].reason.as_deref(), Some("avatar"));
        // No img src and no data-src outside the JSON-LD set leaked in.
        assert!(!set.images.iter().any(|i| i.url.ends_with("04.jpg")));
    }

    #[test]
    fn duplicate_urls_are_dropped_and_missing_jsonld_errors() {
        let html = r#"<html><body><script type="application/ld+json">
            {"@type":"ImageGallery","name":"Dup","image":["/a.jpg","/a.jpg","/b.jpg"]}
        </script></body></html>"#;
        let set = parse_gallery_set(html, "https://g.test/g/x/").unwrap();
        assert_eq!(set.images.len(), 2);
        assert_eq!(set.author, None);
        assert_eq!(set.posted_at, None);

        let err = parse_gallery_set("<html><body>plain</body></html>", "https://g.test/g/x/");
        assert!(err.is_err());
        let empty = r#"<script type="application/ld+json">{"@type":"ImageGallery","name":"E","image":[]}</script>"#;
        assert!(parse_gallery_set(empty, "https://g.test/g/x/").is_err());
    }

    fn spawn_static(body: &'static str) -> String {
        use std::io::{Read, Write};
        use std::net::TcpListener;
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

    /// Step 8.4: a Cloudflare challenge on the first family member falls
    /// through to the next member and logs the served host.
    #[tokio::test]
    async fn family_fallback_skips_challenge_host_and_fetches_next() {
        let cf = spawn_static(
            r#"<html><head><title>Just a moment...</title></head><body><div id=\"challenge-form\"></div></body></html>"#,
        );
        let good = spawn_static(HTML);
        let http = Http::new().unwrap();
        let family = vec![cf.clone(), good.clone()];
        let set = fetch_gallery_set_family(&http, &format!("{cf}/gallery/set-one/"), &family)
            .await
            .unwrap();
        assert_eq!(set.served_host, "127.0.0.1");
        assert_eq!(set.images.len(), 3);
    }

    #[test]
    fn store_replaces_inline_assets_and_keeps_poster() {
        let dir = std::env::temp_dir().join(format!("zoltan-gallery-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let conn = crate::db::open(&dir.join("zoltan.db")).unwrap();
        let site = crate::registry::parse(include_str!("../../registry/sites.toml"))
            .unwrap()
            .remove("sexsagar")
            .unwrap();
        let set = parse_gallery_set(HTML, "https://g.test/gallery/set-one/").unwrap();
        let post_id = store_gallery_set(&conn, &site, &set).unwrap();
        posts::insert_asset(&conn, post_id, "poster", "https://g.test/p.jpg", "eligible", None).unwrap();

        let again = store_gallery_set(&conn, &site, &set).unwrap();
        assert_eq!(again, post_id);
        let inline: i64 = conn
            .query_row("SELECT COUNT(*) FROM assets WHERE kind = 'inline'", [], |r| r.get(0))
            .unwrap();
        let posters: i64 = conn
            .query_row("SELECT COUNT(*) FROM assets WHERE kind = 'poster'", [], |r| r.get(0))
            .unwrap();
        let rejected: i64 = conn
            .query_row("SELECT COUNT(*) FROM assets WHERE kind = 'inline' AND state = 'rejected' AND reason = 'avatar'", [], |r| r.get(0))
            .unwrap();
        assert_eq!((inline, posters, rejected), (3, 1, 1));
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
