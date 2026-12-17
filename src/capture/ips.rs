//! IPS capture helpers (Phase 6): Cloudflare wait/retry state, thumb rule,
//! HEAD verify with lightbox fallback, attribution fields, topic pagination.

use serde::{Deserialize, Serialize};

use crate::capture::filter;
use crate::crawl::http::Http;
use crate::error::Result;

// ---------- Cloudflare challenge wait (step 6.2) ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageStatus {
    Loading,
    Challenge,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CfAction {
    Wait,
    Reload,
    Ready,
    Blocked,
}

/// State machine for the CF wait: poll while loading or challenging; after
/// `max_polls` challenge polls reload once; if it is still a challenge after
/// the retry, report `blocked by Cloudflare`.
pub struct CfWait {
    challenge_polls: usize,
    max_polls: usize,
    retried: bool,
}

impl CfWait {
    pub fn new(max_polls: usize) -> Self {
        Self {
            challenge_polls: 0,
            max_polls: max_polls.max(1),
            retried: false,
        }
    }

    pub fn on_status(&mut self, status: PageStatus) -> CfAction {
        match status {
            PageStatus::Loading => CfAction::Wait,
            PageStatus::Ready => CfAction::Ready,
            PageStatus::Challenge => {
                self.challenge_polls += 1;
                if self.challenge_polls > self.max_polls {
                    if !self.retried {
                        self.retried = true;
                        self.challenge_polls = 0;
                        CfAction::Reload
                    } else {
                        CfAction::Blocked
                    }
                } else {
                    CfAction::Wait
                }
            }
        }
    }

    pub fn retried(&self) -> bool {
        self.retried
    }
}

// ---------- eval result decoding ----------

/// `eval_with_callback` gives the JS result serialized as JSON. When the JS
/// returns a string (like `JSON.stringify(obj)`), the callback value is a
/// quoted JSON string. Unwrap that one layer; pass other values through.
pub fn decode_eval_result(raw: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(serde_json::Value::String(s)) => s,
        _ => raw.to_string(),
    }
}

// ---------- capture payload ----------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawImage {
    pub url: String,
    #[serde(default)]
    pub lightbox: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawCapture {
    pub url: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub posted_at: Option<String>,
    #[serde(default)]
    pub embeds: Vec<String>,
    #[serde(default)]
    pub images: Vec<RawImage>,
    #[serde(default)]
    pub cf: bool,
}

/// Parse the JSON string that `capture.js` `Z.capture()` returns.
pub fn parse_capture(json: &str) -> Result<RawCapture> {
    let cap: RawCapture = serde_json::from_str(json)
        .map_err(|e| crate::error::ZError::Crawl(format!("capture json: {e}")))?;
    if cap.url.trim().is_empty() {
        return Err(crate::error::ZError::Crawl("capture has no url".into()));
    }
    Ok(cap)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageState {
    pub ready: String,
    pub cf: bool,
}

pub fn parse_page_state(json: &str) -> Option<PageState> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let ready = v.get("ready")?.as_str()?.to_string();
    let cf = v.get("cf").and_then(|c| c.as_bool()).unwrap_or(false);
    Some(PageState { ready, cf })
}

pub fn status_of(state: &PageState) -> PageStatus {
    if state.cf {
        PageStatus::Challenge
    } else if state.ready == "complete" {
        PageStatus::Ready
    } else {
        PageStatus::Loading
    }
}

// ---------- thumb rule (step 6.6) ----------

/// `name_thumb.jpg` -> `name.jpg` when the registry rule is `strip_suffix`.
/// Any other rule returns the URL unchanged.
pub fn apply_thumb_rule(url: &str, rule: &str) -> String {
    if rule != "strip_suffix" {
        return url.to_string();
    }
    let (base, tail) = match url.find(['?', '#']) {
        Some(i) => (&url[..i], &url[i..]),
        None => (url, ""),
    };
    let Some(dot) = base.rfind('.') else {
        return url.to_string();
    };
    let (stem, ext) = base.split_at(dot);
    if stem.len() > "_thumb".len() && stem.to_ascii_lowercase().ends_with("_thumb") {
        let cut = stem.len() - "_thumb".len();
        let new_stem = stem[..cut].trim_end_matches(['-', '_']);
        format!("{new_stem}{ext}{tail}")
    } else {
        url.to_string()
    }
}

/// ImageTwist: thumb `https://imgNNN.imagetwist.com/th/<dir>/<hash>.jpg` ->
/// original `https://imgNNN.imagetwist.com/i/<dir>/<hash>.jpg/<viewer file>`.
/// The viewer link is `https://imagetwist.com/<code>/<viewer file>`; the file
/// name after the last `/` is required by the image host. Without a viewer
/// link the `/th/` -> `/i/` swap still runs, but the host may serve its error
/// image.
pub fn imagetwist_original(thumb: &str, viewer: Option<&str>) -> Option<String> {
    let u = reqwest::Url::parse(thumb.trim()).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    if host != "imagetwist.com" && !host.ends_with(".imagetwist.com") {
        return None;
    }
    let path = u.path();
    let idx = path.find("/th/")?;
    let mut out = format!(
        "{}://{}{}/i/{}",
        u.scheme(),
        u.host_str()?,
        &path[..idx],
        &path[idx + "/th/".len()..]
    );
    if let Some(v) = viewer {
        if let Ok(vu) = reqwest::Url::parse(v.trim()) {
            let vhost = vu.host_str().unwrap_or("").to_ascii_lowercase();
            if vhost == "imagetwist.com" || vhost.ends_with(".imagetwist.com") {
                if let Some(name) = vu.path().rsplit('/').find(|s| !s.is_empty()) {
                    out.push('/');
                    out.push_str(name);
                }
            }
        }
    }
    Some(out)
}

/// One final image candidate for the Post pane and the DB.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImageCandidate {
    pub url: String,
    pub original: String,
    /// `original`, `stripped`, or `lightbox`.
    pub source: String,
    pub state: String,
    pub reason: Option<String>,
}

/// Apply the thumb rule, check the URL filter, HEAD-verify the result and
/// fall back to the lightbox URL on 404.
pub async fn finalize_images(
    http: &Http,
    referer: &str,
    thumb_rule: &str,
    images: &[RawImage],
) -> Vec<ImageCandidate> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for img in images {
        let original = img.url.trim().to_string();
        if original.is_empty() {
            continue;
        }
        let stripped = if thumb_rule == "imagetwist" {
            imagetwist_original(&original, img.lightbox.as_deref())
                .unwrap_or_else(|| original.clone())
        } else {
            apply_thumb_rule(&original, thumb_rule)
        };
        let source = if stripped != original { "stripped" } else { "original" };

        if let Some(reason) = filter::check_url(&original) {
            if seen.insert(original.clone()) {
                out.push(ImageCandidate {
                    url: stripped,
                    original,
                    source: source.into(),
                    state: "rejected".into(),
                    reason: Some(reason.to_string()),
                });
            }
            continue;
        }

        let mut chosen = stripped.clone();
        let mut chosen_source = source.to_string();
        let mut reason: Option<String> = None;

        match http.head(&stripped, Some(referer)).await {
            Ok(200) => {}
            Ok(404) => {
                let lightbox = img
                    .lightbox
                    .as_deref()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && *l != original && *l != stripped);
                match lightbox {
                    Some(lb) => {
                        match http.head(lb, Some(referer)).await {
                            Ok(200) => {
                                chosen = lb.to_string();
                                chosen_source = "lightbox".into();
                            }
                            Ok(code) => {
                                reason = Some(format!("http {code}"));
                            }
                            Err(e) => {
                                reason = Some(e.to_string());
                            }
                        }
                    }
                    None => {
                        reason = Some("http 404".into());
                    }
                }
            }
            Ok(code) => {
                reason = Some(format!("http {code}"));
            }
            Err(e) => {
                reason = Some(e.to_string());
            }
        }

        if !seen.insert(chosen.clone()) {
            continue;
        }
        out.push(ImageCandidate {
            url: chosen,
            original,
            source: chosen_source,
            state: if reason.is_some() { "rejected".into() } else { "eligible".into() },
            reason,
        });
    }
    out
}

// ---------- topic pagination (step 6.8) ----------

/// Topic page URL: `https://host/topic/12-slug/` + page 2 ->
/// `https://host/topic/12-slug/page/2/`. Page 1 is the topic URL itself.
/// An existing `/page/N/` suffix on the input is replaced.
pub fn topic_page_url(topic_url: &str, page: u32) -> String {
    let url = topic_url.trim();
    let trimmed = url.trim_end_matches('/');
    // Strip an existing /page/N suffix.
    let base = match trimmed.rfind("/page/") {
        Some(i) => {
            let rest = &trimmed[i + "/page/".len()..];
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                &trimmed[..i]
            } else {
                trimmed
            }
        }
        None => trimmed,
    };
    if page <= 1 {
        format!("{base}/")
    } else {
        format!("{base}/page/{page}/")
    }
}

/// Attribution taken from the captured page. Empty values become `None`.
pub fn clean_attr(s: &Option<String>) -> Option<String> {
    s.as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cf_wait_retries_once_then_blocks() {
        let mut w = CfWait::new(2);
        assert_eq!(w.on_status(PageStatus::Loading), CfAction::Wait);
        assert_eq!(w.on_status(PageStatus::Challenge), CfAction::Wait);
        assert_eq!(w.on_status(PageStatus::Challenge), CfAction::Wait);
        assert_eq!(w.on_status(PageStatus::Challenge), CfAction::Reload);
        assert!(w.retried());
        // After the reload, the counter restarts.
        assert_eq!(w.on_status(PageStatus::Challenge), CfAction::Wait);
        assert_eq!(w.on_status(PageStatus::Challenge), CfAction::Wait);
        assert_eq!(w.on_status(PageStatus::Challenge), CfAction::Blocked);
        // A clear page is Ready even after a reload.
        let mut w2 = CfWait::new(1);
        assert_eq!(w2.on_status(PageStatus::Challenge), CfAction::Wait);
        assert_eq!(w2.on_status(PageStatus::Challenge), CfAction::Reload);
        assert_eq!(w2.on_status(PageStatus::Ready), CfAction::Ready);
    }

    #[test]
    fn decodes_quoted_and_plain_eval_results() {
        assert_eq!(decode_eval_result("\"{\\\"a\\\":1}\""), "{\"a\":1}");
        assert_eq!(decode_eval_result("{\"a\":1}"), "{\"a\":1}");
        assert_eq!(decode_eval_result("3"), "3");
    }

    #[test]
    fn parses_capture_and_page_state() {
        let json = r#"{
            "url":"https://forum.test/topic/1-x/",
            "title":"Topic",
            "author":"alice",
            "posted_at":"2026-01-02T03:04:05Z",
            "embeds":["https://dood.watch/e/a"],
            "images":[{"url":"https://cdn.test/a_thumb.jpg","lightbox":"https://cdn.test/a.jpg"}],
            "cf":false
        }"#;
        let cap = parse_capture(json).unwrap();
        assert_eq!(cap.title.as_deref(), Some("Topic"));
        assert_eq!(cap.author.as_deref(), Some("alice"));
        assert_eq!(cap.posted_at.as_deref(), Some("2026-01-02T03:04:05Z"));
        assert_eq!(cap.embeds, vec!["https://dood.watch/e/a"]);
        assert_eq!(cap.images.len(), 1);
        assert!(!cap.cf);
        assert!(parse_capture("{}").is_err());
        assert!(parse_capture(r#"{"url":""}"#).is_err());

        let st = parse_page_state(r#"{"ready":"complete","cf":true}"#).unwrap();
        assert_eq!(status_of(&st), PageStatus::Challenge);
        let ready = parse_page_state(r#"{"ready":"complete","cf":false}"#).unwrap();
        assert_eq!(status_of(&ready), PageStatus::Ready);
        let loading = parse_page_state(r#"{"ready":"loading","cf":false}"#).unwrap();
        assert_eq!(status_of(&loading), PageStatus::Loading);
        assert!(parse_page_state("not json").is_none());
    }

    #[test]
    fn strip_suffix_thumb_rule() {
        assert_eq!(
            apply_thumb_rule("https://cdn.test/u/a_thumb.jpg", "strip_suffix"),
            "https://cdn.test/u/a.jpg"
        );
        assert_eq!(
            apply_thumb_rule("https://cdn.test/u/a_thumb.jpg?x=1", "strip_suffix"),
            "https://cdn.test/u/a.jpg?x=1"
        );
        assert_eq!(
            apply_thumb_rule("https://cdn.test/u/a-thumb.jpg", "strip_suffix"),
            "https://cdn.test/u/a-thumb.jpg"
        );
        assert_eq!(
            apply_thumb_rule("https://cdn.test/u/a.jpg", "strip_suffix"),
            "https://cdn.test/u/a.jpg"
        );
        assert_eq!(
            apply_thumb_rule("https://cdn.test/u/a_thumb.jpg", "none"),
            "https://cdn.test/u/a_thumb.jpg"
        );
    }

    #[test]
    fn imagetwist_thumb_rule() {
        let thumb = "https://img252.imagetwist.com/th/80774/mr25jxhejzd1.jpg";
        let viewer = "https://imagetwist.com/mr25jxhejzd1/05de4fd1-1b01-422c-81e5-d8ee8c027ec8.jpg";
        assert_eq!(
            imagetwist_original(thumb, Some(viewer)).as_deref(),
            Some("https://img252.imagetwist.com/i/80774/mr25jxhejzd1.jpg/05de4fd1-1b01-422c-81e5-d8ee8c027ec8.jpg")
        );
        assert_eq!(
            imagetwist_original(thumb, None).as_deref(),
            Some("https://img252.imagetwist.com/i/80774/mr25jxhejzd1.jpg")
        );
        assert_eq!(
            imagetwist_original(thumb, Some("https://cdn.test/a.jpg")).as_deref(),
            Some("https://img252.imagetwist.com/i/80774/mr25jxhejzd1.jpg")
        );
        assert_eq!(
            imagetwist_original(
                "https://s10b.imagetwist.com/th/80774/szg45x95xj4l.jpg",
                Some("https://imagetwist.com/szg45x95xj4l/Screenshot-2026-05-30-at-11.19.14AMbced976c297892f5.png")
            )
            .as_deref(),
            Some("https://s10b.imagetwist.com/i/80774/szg45x95xj4l.jpg/Screenshot-2026-05-30-at-11.19.14AMbced976c297892f5.png")
        );
        assert_eq!(
            imagetwist_original("https://img252.imagetwist.com/x/80774/a.jpg", Some(viewer)),
            None
        );
        assert_eq!(imagetwist_original("https://cdn.test/th/a.jpg", None), None);
    }

    #[test]
    fn topic_page_url_forms() {
        assert_eq!(
            topic_page_url("https://dropmms.com/topic/12-slug/", 1),
            "https://dropmms.com/topic/12-slug/"
        );
        assert_eq!(
            topic_page_url("https://dropmms.com/topic/12-slug/", 3),
            "https://dropmms.com/topic/12-slug/page/3/"
        );
        assert_eq!(
            topic_page_url("https://dropmms.com/topic/12-slug/page/2/", 4),
            "https://dropmms.com/topic/12-slug/page/4/"
        );
        assert_eq!(
            topic_page_url("https://dropmms.com/topic/12-slug/page/2/", 1),
            "https://dropmms.com/topic/12-slug/"
        );
    }

    #[test]
    fn attribution_is_optional() {
        assert_eq!(clean_attr(&Some("  alice ".into())).as_deref(), Some("alice"));
        assert_eq!(clean_attr(&Some("   ".into())), None);
        assert_eq!(clean_attr(&None), None);
    }

    fn image(url: &str, lb: Option<&str>) -> RawImage {
        RawImage {
            url: url.to_string(),
            lightbox: lb.map(str::to_string),
        }
    }

    #[tokio::test]
    async fn head_verify_and_lightbox_fallback_on_404() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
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
                let method = req.lines().next().unwrap_or("").split_whitespace().next().unwrap_or("");
                let status = match path.as_str() {
                    "/a.jpg" | "/lightbox.jpg" | "/plain.jpg" => "200 OK",
                    "/b_thumb.jpg" => "200 OK",
                    _ => "404 Not Found",
                };
                let body_len = 5u32;
                let resp = if method == "HEAD" {
                    format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {body_len}\r\nConnection: close\r\n\r\n"
                    )
                } else {
                    format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {body_len}\r\nConnection: close\r\n\r\nhello"
                    )
                };
                let _ = s.write_all(resp.as_bytes());
            }
        });

        let http = Arc::new(Http::new().unwrap());
        let base = format!("http://127.0.0.1:{port}");
        let referer = "http://127.0.0.1/topic/1/";
        let cands = finalize_images(
            &http,
            referer,
            "strip_suffix",
            &[
                image(&format!("{base}/a_thumb.jpg"), None),          // -> /a.jpg 200
                image(&format!("{base}/missing_thumb.jpg"), Some(&format!("{base}/lightbox.jpg"))), // 404 -> lightbox 200
                image(&format!("{base}/gone.jpg"), None),              // 404, no lightbox -> rejected
                image("https://heavy.test/avatar_thumb.jpg", None),    // URL filter -> rejected
            ],
        )
        .await;

        assert_eq!(cands.len(), 4);
        assert_eq!(cands[0].url, format!("{base}/a.jpg"));
        assert_eq!(cands[0].source, "stripped");
        assert_eq!(cands[0].state, "eligible");

        assert_eq!(cands[1].url, format!("{base}/lightbox.jpg"));
        assert_eq!(cands[1].source, "lightbox");
        assert_eq!(cands[1].state, "eligible");

        assert_eq!(cands[2].state, "rejected");
        assert_eq!(cands[2].reason.as_deref(), Some("http 404"));

        assert_eq!(cands[3].state, "rejected");
        assert_eq!(cands[3].reason.as_deref(), Some("avatar"));
    }
}
