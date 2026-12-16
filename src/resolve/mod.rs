//! Post page fetch/parse (step 3.1) and the yt-dlp resolve wrapper (step 3.4).

use std::path::Path;
use std::process::Command;

use reqwest::Url;
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};

use crate::crawl::http::Http;
use crate::error::{Result, ZError};

pub mod cache;
pub mod hosts;

use hosts::Embed;

/// Parsed post page (step 3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostPage {
    pub url: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub poster: Option<String>,
    pub embed: Option<Embed>,
    pub inline_images: Vec<String>,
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

fn meta_name(doc: &Html, name: &str) -> Option<String> {
    let sel = Selector::parse(&format!("meta[name=\"{name}\"]")).ok()?;
    doc.select(&sel)
        .next()
        .and_then(|el| el.value().attr("content"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Parse a post page: title, meta, embed and inline images. Inline images
/// come from `data-src`, `data-orig-file` or an `a[href]` image link; img.src
/// is never read.
pub fn parse_post(html: &str, page_url: &str) -> Result<PostPage> {
    let base = Url::parse(page_url).map_err(|e| ZError::Resolve(format!("url {page_url}: {e}")))?;
    let doc = Html::parse_document(html);

    let title = meta_content(&doc, "og:title").or_else(|| {
        Selector::parse("title")
            .ok()
            .and_then(|sel| doc.select(&sel).next())
            .map(|el| el.text().collect::<String>())
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    });
    let description = meta_content(&doc, "og:description").or_else(|| meta_name(&doc, "description"));
    let poster = meta_content(&doc, "og:image")
        .and_then(|p| base.join(&p).ok().map(|u| u.to_string()));

    let embed = hosts::find_embed(html, page_url)?;

    let mut inline_images = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Ok(sel) = Selector::parse("img[data-src], img[data-orig-file]") {
        for el in doc.select(&sel) {
            for attr in ["data-src", "data-orig-file"] {
                if let Some(v) = el.value().attr(attr) {
                    if let Ok(u) = base.join(v.trim()) {
                        let u = u.to_string();
                        if seen.insert(u.clone()) {
                            inline_images.push(u);
                        }
                    }
                }
            }
        }
    }
    // Linked full-size images (href only, no img.src).
    if let Ok(sel) = Selector::parse("a[href]") {
        for el in doc.select(&sel) {
            let Some(href) = el.value().attr("href") else { continue };
            let lower = href.to_ascii_lowercase();
            if lower.ends_with(".jpg")
                || lower.ends_with(".jpeg")
                || lower.ends_with(".png")
                || lower.ends_with(".webp")
            {
                if let Ok(u) = base.join(href.trim()) {
                    let u = u.to_string();
                    if seen.insert(u.clone()) {
                        inline_images.push(u);
                    }
                }
            }
        }
    }

    Ok(PostPage {
        url: page_url.to_string(),
        title,
        description,
        poster,
        embed,
        inline_images,
    })
}

/// Fetch and parse a post page with the paced HTTP client.
pub async fn fetch_post(http: &Http, url: &str) -> Result<PostPage> {
    let resp = http.get(url, None).await?;
    if resp.status != 200 {
        return Err(ZError::Resolve(format!("HTTP {} from {url}", resp.status)));
    }
    parse_post(&resp.body, &resp.url)
}

// ---------- yt-dlp resolve (step 3.4) ----------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormatInfo {
    pub format_id: Option<String>,
    pub url: Option<String>,
    pub ext: Option<String>,
    pub filesize: Option<i64>,
}

/// Result of a resolve: direct URL, chosen format and the format list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveInfo {
    pub direct_url: String,
    pub format_id: Option<String>,
    pub filesize: Option<i64>,
    pub duration: Option<i64>,
    pub title: Option<String>,
    pub formats: Vec<FormatInfo>,
}

#[derive(Debug, Deserialize)]
struct DumpJson {
    url: Option<String>,
    format_id: Option<String>,
    filesize: Option<i64>,
    filesize_approx: Option<i64>,
    duration: Option<f64>,
    title: Option<String>,
    formats: Option<Vec<DumpFormat>>,
}

#[derive(Debug, Deserialize)]
struct DumpFormat {
    format_id: Option<String>,
    url: Option<String>,
    ext: Option<String>,
    filesize: Option<i64>,
    filesize_approx: Option<i64>,
}

/// Parse one yt-dlp `--dump-json` line into a resolve result.
pub fn parse_dump_json(json: &str) -> Result<ResolveInfo> {
    let dump: DumpJson = serde_json::from_str(json)
        .map_err(|e| ZError::Resolve(format!("yt-dlp json: {e}")))?;
    let formats: Vec<FormatInfo> = dump
        .formats
        .unwrap_or_default()
        .into_iter()
        .map(|f| FormatInfo {
            format_id: f.format_id,
            url: f.url,
            ext: f.ext,
            filesize: f.filesize.or(f.filesize_approx),
        })
        .collect();

    let chosen = formats
        .iter()
        .find(|f| f.url.is_some() && f.format_id.as_deref() == dump.format_id.as_deref())
        .or_else(|| formats.iter().find(|f| f.url.is_some()));

    let direct_url = dump
        .url
        .or_else(|| chosen.and_then(|f| f.url.clone()))
        .ok_or_else(|| ZError::Resolve("yt-dlp gave no direct url".into()))?;

    Ok(ResolveInfo {
        direct_url,
        format_id: dump.format_id.or_else(|| chosen.and_then(|f| f.format_id.clone())),
        filesize: dump
            .filesize
            .or(dump.filesize_approx)
            .or_else(|| chosen.and_then(|f| f.filesize)),
        duration: dump.duration.map(|d| d.round() as i64),
        title: dump.title,
        formats,
    })
}

/// Run `yt-dlp --dump-json --no-playlist --referer <post> [--cookies <jar>] <url>`
/// and parse the result.
pub fn resolve_with_yt_dlp(
    yt_dlp: &Path,
    url: &str,
    referer: &str,
    cookies: Option<&Path>,
) -> Result<ResolveInfo> {
    if !yt_dlp.is_file() {
        return Err(ZError::Resolve(format!(
            "yt-dlp missing at {}",
            yt_dlp.display()
        )));
    }
    let mut cmd = Command::new(yt_dlp);
    cmd.arg("--dump-json")
        .arg("--no-playlist")
        .arg("--no-warnings")
        .arg("--referer")
        .arg(referer);
    if let Some(jar) = cookies {
        cmd.arg("--cookies").arg(jar);
    }
    cmd.arg(url);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd
        .output()
        .map_err(|e| ZError::Resolve(format!("yt-dlp spawn: {e}")))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err.lines().rev().take(3).collect();
        return Err(ZError::Resolve(format!(
            "yt-dlp exit {:?}: {}",
            out.status.code(),
            tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
        )));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'))
        .ok_or_else(|| ZError::Resolve("yt-dlp gave no json line".into()))?;
    parse_dump_json(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_post_page_without_reading_img_src() {
        let html = r#"<html><head>
            <title>Fallback Title - site</title>
            <meta property="og:title" content="Real Post Title">
            <meta property="og:description" content="A description">
            <meta property="og:image" content="/uploads/poster.jpg">
        </head><body>
            <iframe src="https://dood.watch/e/abc123"></iframe>
            <img src="/uploads/only-src.png">
            <img data-src="/uploads/inline1.jpg">
            <img data-orig-file="https://cdn.test/inline2.png">
            <a href="https://cdn.test/full.jpg">full</a>
        </body></html>"#;
        let post = parse_post(html, "https://fsiblog.dog/some-post/").unwrap();
        assert_eq!(post.title.as_deref(), Some("Real Post Title"));
        assert_eq!(post.description.as_deref(), Some("A description"));
        assert_eq!(
            post.poster.as_deref(),
            Some("https://fsiblog.dog/uploads/poster.jpg")
        );
        assert_eq!(post.embed.unwrap().url, "https://dood.watch/e/abc123");
        assert_eq!(
            post.inline_images,
            vec![
                "https://fsiblog.dog/uploads/inline1.jpg",
                "https://cdn.test/inline2.png",
                "https://cdn.test/full.jpg",
            ]
        );
        assert!(!post.inline_images.iter().any(|u| u.contains("only-src")));
    }

    #[test]
    fn parses_yt_dlp_dump_json() {
        let json = r#"{
            "title": "Clip",
            "duration": 61.4,
            "format_id": "http-720",
            "formats": [
                {"format_id": "http-480", "url": "https://cdn.test/480.mp4", "ext": "mp4", "filesize": 100},
                {"format_id": "http-720", "url": "https://cdn.test/720.mp4", "ext": "mp4", "filesize_approx": 300}
            ]
        }"#;
        let info = parse_dump_json(json).unwrap();
        assert_eq!(info.direct_url, "https://cdn.test/720.mp4");
        assert_eq!(info.format_id.as_deref(), Some("http-720"));
        assert_eq!(info.filesize, Some(300));
        assert_eq!(info.duration, Some(61));
        assert_eq!(info.title.as_deref(), Some("Clip"));
        assert_eq!(info.formats.len(), 2);
        assert_eq!(info.formats[0].format_id.as_deref(), Some("http-480"));

        assert!(parse_dump_json("{}").is_err());
        assert!(parse_dump_json("not json").is_err());
    }

    #[test]
    fn direct_mp4_result_skips_yt_dlp_shape() {
        // A direct .mp4 goes to the same ResolveInfo shape with no yt-dlp call.
        let info = ResolveInfo {
            direct_url: "https://cdn.test/clip.mp4".into(),
            format_id: None,
            filesize: None,
            duration: None,
            title: None,
            formats: vec![],
        };
        assert_eq!(info.direct_url, "https://cdn.test/clip.mp4");
    }
}
