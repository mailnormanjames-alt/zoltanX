//! Fetch one listing page from a registry site (step 1.2). Phase 8.4: family
//! members are tried in order on DNS, HTTP or Cloudflare challenge failure,
//! and the host that served the page is returned and logged.

use reqwest::Url;

use crate::crawl::http::{Http, Response};
use crate::error::{Result, ZError};
use crate::registry::Site;

/// One fetched listing page.
#[derive(Debug, Clone)]
pub struct ListingPage {
    pub page_no: usize,
    pub url: String,
    pub html: String,
    /// Host that served the page (logged on every asset).
    pub served_host: String,
}

/// Build the URL for page `page_no` from the registry `listing` template,
/// e.g. `/page/{n}/` and host `fsiblog.dog`. A family member may also be a
/// full origin (`http://127.0.0.1:8080`) for local tests.
pub fn page_url(host: &str, listing: &str, page_no: usize) -> String {
    let base = if host.contains("://") {
        host.to_string()
    } else {
        format!("https://{host}")
    };
    format!(
        "{base}{}",
        listing.replace("{n}", &page_no.to_string())
    )
}

/// Cloudflare interstitial markers (same list as `capture.js`).
pub fn looks_like_challenge(html: &str) -> bool {
    let l = html.to_ascii_lowercase();
    l.contains("just a moment")
        || l.contains("attention required")
        || l.contains("checking your browser")
        || l.contains("id=\"challenge-form\"")
        || l.contains("id=\"cf-challenge-running\"")
        || l.contains("id=\"cf-please-wait\"")
        || l.contains("cf-browser-verification")
        || l.contains("challenges.cloudflare.com")
}

fn host_of(url: &str) -> Option<String> {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
}

/// Accept only 2xx pages that are not a Cloudflare challenge.
fn accept(resp: Result<Response>) -> std::result::Result<Response, String> {
    match resp {
        Ok(r) if (200..300).contains(&r.status) && looks_like_challenge(&r.body) => {
            Err(format!("Cloudflare challenge from {}", r.url))
        }
        Ok(r) if (200..300).contains(&r.status) => Ok(r),
        Ok(r) => Err(format!("HTTP {} from {}", r.status, r.url)),
        Err(e) => Err(e.to_string()),
    }
}

/// Fetch page `page_no` from the first family host that returns a clean 2xx.
/// DNS errors, bad HTTP status and Cloudflare challenges fall through to the
/// next family member, in order (step 8.4).
pub async fn fetch_page(http: &Http, site: &Site, page_no: usize) -> Result<ListingPage> {
    let mut last_err: Option<String> = None;
    for host in &site.family {
        let url = page_url(host, &site.listing, page_no);
        match accept(http.get(&url, None).await) {
            Ok(resp) => {
                let served_host = host_of(&resp.url).unwrap_or_else(|| host.clone());
                tracing::info!(
                    site = %site.name,
                    family_host = %host,
                    served_host = %served_host,
                    page = page_no,
                    bytes = resp.body.len(),
                    "listing fetched"
                );
                return Ok(ListingPage {
                    page_no,
                    url: resp.url,
                    html: resp.body,
                    served_host,
                });
            }
            Err(reason) => {
                if site.family.len() > 1 {
                    tracing::warn!(
                        site = %site.name,
                        failed_host = %host,
                        page = page_no,
                        reason = %reason,
                        "family member failed, trying next"
                    );
                }
                last_err = Some(reason);
            }
        }
    }
    Err(ZError::Http(last_err.unwrap_or_else(|| {
        format!("site {} has no family host", site.name)
    })))
}

/// Follow a pagination URL. When it fails (DNS, HTTP, Cloudflare challenge),
/// try the template URL on each family member in order (step 8.4).
pub async fn fetch_next_page(
    http: &Http,
    site: &Site,
    next_url: &str,
    referer: Option<&str>,
    page_no: usize,
) -> Result<ListingPage> {
    let first_reason = match accept(http.get(next_url, referer).await) {
        Ok(resp) => {
            let served_host = host_of(&resp.url).unwrap_or_else(|| "unknown".into());
            tracing::info!(
                site = %site.name,
                served_host = %served_host,
                page = page_no,
                bytes = resp.body.len(),
                "listing fetched"
            );
            return Ok(ListingPage {
                page_no,
                url: resp.url,
                html: resp.body,
                served_host,
            });
        }
        Err(reason) => {
            tracing::warn!(
                site = %site.name,
                url = %next_url,
                reason = %reason,
                "next page failed, trying family members"
            );
            reason
        }
    };
    if site.listing.contains("{n}") {
        for host in &site.family {
            let url = page_url(host, &site.listing, page_no);
            if url == next_url {
                continue;
            }
            match accept(http.get(&url, referer).await) {
                Ok(resp) => {
                    let served_host = host_of(&resp.url).unwrap_or_else(|| host.clone());
                    tracing::info!(
                        site = %site.name,
                        family_host = %host,
                        served_host = %served_host,
                        page = page_no,
                        bytes = resp.body.len(),
                        "listing fetched from family fallback"
                    );
                    return Ok(ListingPage {
                        page_no,
                        url: resp.url,
                        html: resp.body,
                        served_host,
                    });
                }
                Err(reason) => {
                    if site.family.len() > 1 {
                        tracing::warn!(
                            site = %site.name,
                            failed_host = %host,
                            page = page_no,
                            reason = %reason,
                            "family member failed, trying next"
                        );
                    }
                }
            }
        }
    }
    Err(ZError::Http(first_reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substitutes_page_number() {
        assert_eq!(
            page_url("fsiblog.dog", "/page/{n}/", 3),
            "https://fsiblog.dog/page/3/"
        );
    }

    #[test]
    fn detects_cloudflare_challenge_markers() {
        assert!(looks_like_challenge(
            "<html><head><title>Just a moment...</title></head><body><div id=\"challenge-form\"></div></body></html>"
        ));
        assert!(looks_like_challenge(
            "<iframe src=\"https://challenges.cloudflare.com/x\"></iframe>"
        ));
        assert!(!looks_like_challenge(
            "<html><head><title>Gallery</title></head><body><article class=\"card\">ok</article></body></html>"
        ));
    }
}
