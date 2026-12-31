//! Embed detection (step 3.2) and embed host matcher (step 3.3).

use reqwest::Url;
use scraper::{Html, Selector};

use crate::error::{Result, ZError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbedKind {
    Iframe,
    Video,
}

/// One embed found on a post page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Embed {
    pub url: String,
    pub kind: EmbedKind,
}

fn clean(base: &Url, raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty()
        || raw.starts_with("javascript:")
        || raw.starts_with("about:")
        || raw.starts_with("data:")
    {
        return None;
    }
    base.join(raw).ok().map(|u| u.to_string())
}

/// Find the first embed on a post page: `.ipsEmbed iframe`, `iframe[src]` or
/// `video[src]` (plus `video source[src]`).
pub fn find_embed(html: &str, page_url: &str) -> Result<Option<Embed>> {
    let base = Url::parse(page_url).map_err(|e| ZError::Resolve(format!("url {page_url}: {e}")))?;
    let doc = Html::parse_document(html);
    let checks: [(&str, EmbedKind); 4] = [
        (".ipsEmbed iframe", EmbedKind::Iframe),
        ("iframe[src]", EmbedKind::Iframe),
        ("video[src]", EmbedKind::Video),
        ("video source[src]", EmbedKind::Video),
    ];
    for (sel_str, kind) in checks {
        let Ok(sel) = Selector::parse(sel_str) else { continue };
        for el in doc.select(&sel) {
            if let Some(src) = el.value().attr("src") {
                if let Some(url) = clean(&base, src) {
                    return Ok(Some(Embed { url, kind }));
                }
            }
        }
    }
    Ok(None)
}

/// Known embed hosts from PROJECT.md §8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKind {
    Doodstream,
    Streamtape,
    Mixdrop,
    Filemoon,
    Voe,
    Generic,
}

const HOSTS: &[(HostKind, &[&str])] = &[
    (
        HostKind::Doodstream,
        &[
            "doodstream.com",
            "doodstream.co",
            "dood.watch",
            "dood.to",
            "dood.la",
            "dood.pm",
            "dood.wf",
            "doods.pro",
            "dooood.com",
            "d0o0d.com",
            "ds2play.com",
        ],
    ),
    (
        HostKind::Streamtape,
        &["streamtape.com", "streamtape.net", "streamtape.to", "streamtape.xyz", "streamtape.cc"],
    ),
    (
        HostKind::Mixdrop,
        &["mixdrop.co", "mixdrop.sx", "mixdrop.to", "mixdrop.vip", "mixdrop.ag", "mixdrop.ch", "mixdrop.bz"],
    ),
    (
        HostKind::Filemoon,
        &["filemoon.sx", "filemoon.in", "filemoon.to", "filemoon.wf", "filemoon.nl"],
    ),
    (
        HostKind::Voe,
        &[
            "voe.sx", "voe.to", "voe.eu", "voe.st", "voe-network.net",
            "streamwish.com", "streamwish.net", "streamwish.org",
            "vidhide.com", "vidhide.net",
            "filelions.com", "filelions.net",
            "streamvid.net", "streamvid.club",
            "embedv.net", "embedv.org",
            "uploadever.com", "uploadever.net"
        ],
    ),
];

fn host_matches(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// Host kind for an embed URL. Unknown hosts are `Generic`.
pub fn match_host(url: &str) -> HostKind {
    let Ok(parsed) = Url::parse(url) else {
        return HostKind::Generic;
    };
    let Some(host) = parsed.host_str() else {
        return HostKind::Generic;
    };
    let host = host.to_ascii_lowercase();
    for (kind, domains) in HOSTS {
        if domains.iter().any(|d| host_matches(&host, d)) {
            return *kind;
        }
    }
    HostKind::Generic
}

/// Direct `.mp4` file on the page skips yt-dlp entirely (PROJECT.md §8).
pub fn is_direct_mp4(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    parsed
        .path()
        .to_ascii_lowercase()
        .ends_with(".mp4")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_iframe_token_and_ips_embed() {
        let html = r#"<html><body>
            <div class="ipsEmbed"><iframe src="https://dood.watch/e/abc"></iframe></div>
            <video src="/media/clip.mp4"></video>
        </body></html>"#;
        let e = find_embed(html, "https://forum.test/topic/1/").unwrap().unwrap();
        assert_eq!(e.kind, EmbedKind::Iframe);
        assert_eq!(e.url, "https://dood.watch/e/abc");

        let html2 = r#"<html><body><video src="/media/clip.mp4"></video></body></html>"#;
        let e2 = find_embed(html2, "https://forum.test/topic/1/").unwrap().unwrap();
        assert_eq!(e2.kind, EmbedKind::Video);
        assert_eq!(e2.url, "https://forum.test/media/clip.mp4");

        assert!(find_embed("<html><body>no embed</body></html>", "https://forum.test/")
            .unwrap()
            .is_none());
    }

    #[test]
    fn matches_known_hosts_and_generic() {
        assert_eq!(match_host("https://dood.watch/e/abc"), HostKind::Doodstream);
        assert_eq!(match_host("https://doodstream.com/e/abc"), HostKind::Doodstream);
        assert_eq!(match_host("https://streamtape.com/e/abc"), HostKind::Streamtape);
        assert_eq!(match_host("https://mixdrop.co/e/abc"), HostKind::Mixdrop);
        assert_eq!(match_host("https://filemoon.sx/e/abc"), HostKind::Filemoon);
        assert_eq!(match_host("https://voe.sx/e/abc"), HostKind::Voe);
        assert_eq!(match_host("https://streamfile.net/e/abc.html"), HostKind::Generic);
        assert_eq!(match_host("https://unknown.example/e/abc"), HostKind::Generic);
        assert_eq!(match_host("not a url"), HostKind::Generic);
    }

    #[test]
    fn direct_mp4_short_circuits() {
        assert!(is_direct_mp4("https://cdn.example/v/Clip.MP4?token=1"));
        assert!(!is_direct_mp4("https://cdn.example/v/clip.m3u8"));
        assert!(!is_direct_mp4("https://dood.watch/e/abc"));
    }
}
