//! Fetch one listing page from a registry site (step 1.2).

use crate::crawl::http::Http;
use crate::error::{Result, ZError};
use crate::registry::Site;

/// One fetched listing page.
#[derive(Debug, Clone)]
pub struct ListingPage {
    pub page_no: usize,
    pub url: String,
    pub html: String,
}

/// Build the URL for page `page_no` from the registry `listing` template,
/// e.g. `/page/{n}/` and host `fsiblog.dog`.
pub fn page_url(host: &str, listing: &str, page_no: usize) -> String {
    let base = if host.contains("://") {
        host.to_string()
    } else {
        format!("https://{host}")
    };
    format!("{base}{}", listing.replace("{n}", &page_no.to_string()))
}

/// Fetch page `page_no` from the first family host that returns 2xx.
pub async fn fetch_page(http: &Http, site: &Site, page_no: usize) -> Result<ListingPage> {
    let mut last_err: Option<ZError> = None;
    for host in &site.family {
        let url = page_url(host, &site.listing, page_no);
        match http.get(&url, None).await {
            Ok(resp) if (200..300).contains(&resp.status) => {
                tracing::info!(
                    site = %site.name,
                    host = %host,
                    page = page_no,
                    bytes = resp.body.len(),
                    "listing fetched"
                );
                return Ok(ListingPage {
                    page_no,
                    url: resp.url,
                    html: resp.body,
                });
            }
            Ok(resp) => {
                last_err = Some(ZError::Http(format!("HTTP {} from {url}", resp.status)));
            }
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| ZError::Http(format!("site {} has no family host", site.name))))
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
}
