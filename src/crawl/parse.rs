//! Listing card parser (step 1.3). Follows the registry selectors and never
//! reads `img.src` (build.md rule 3).

use reqwest::Url;
use rusqlite::Connection;
use scraper::{Html, Selector};

use crate::error::{Result, ZError};
use crate::registry::Site;

/// One parsed listing card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub post_url: String,
    pub poster_url: Option<String>,
    pub title: Option<String>,
    pub duration: Option<i64>,
    pub views: Option<i64>,
}

/// Parse `MM:SS` or `HH:MM:SS` into seconds.
pub fn parse_duration(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let nums: Vec<i64> = parts.iter().map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
    Some(match nums.as_slice() {
        [m, s] => m * 60 + s,
        [h, m, s] => h * 3600 + m * 60 + s,
        _ => return None,
    })
}

/// Parse a view count such as `0`, `1,234`, `1.2K`, `3M`.
pub fn parse_count(text: &str) -> Option<i64> {
    let t = text.trim().replace(',', "");
    let digits: String = t
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let n: f64 = digits.parse().ok()?;
    let mult = match t.chars().last() {
        Some('K') | Some('k') => 1_000.0,
        Some('M') | Some('m') => 1_000_000.0,
        _ => 1.0,
    };
    Some((n * mult).round() as i64)
}

/// Read duration and views from common card classes (no registry keys exist
/// for them in the registry schema).
fn card_meta(card: &scraper::ElementRef<'_>) -> (Option<i64>, Option<i64>) {
    let duration = [".duration", "[class*=duration]"]
        .iter()
        .find_map(|s| {
            let sel = Selector::parse(s).ok()?;
            card.select(&sel)
                .find_map(|el| parse_duration(&el.text().collect::<String>()))
        });
    let views = [".views", "[class*=views]"]
        .iter()
        .find_map(|s| {
            let sel = Selector::parse(s).ok()?;
            card.select(&sel)
                .find_map(|el| parse_count(&el.text().collect::<String>()))
        });
    (duration, views)
}

/// Compile a comma-separated selector list into separate selectors.
pub fn selectors(list: &str) -> Result<Vec<Selector>> {
    let mut out = Vec::new();
    for part in list.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let sel = Selector::parse(part)
            .map_err(|e| ZError::Crawl(format!("bad selector `{part}`: {e:?}")))?;
        out.push(sel);
    }
    Ok(out)
}

fn resolve(base: &str, href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty() || href.starts_with('#') || href.starts_with("javascript:") {
        return None;
    }
    let base = Url::parse(base).ok()?;
    base.join(href).ok().map(|u| u.to_string())
}

/// Read a poster URL from allowed attributes only: `data-src`, `data-orig-file`
/// or `href`. `src` is never read.
fn poster_attr(el: &scraper::ElementRef<'_>) -> Option<String> {
    for attr in ["data-src", "data-orig-file", "href"] {
        if let Some(v) = el.value().attr(attr) {
            let v = v.trim();
            if !v.is_empty() && !v.starts_with("data:") {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// Parse the cards of one listing page with the site's `card_sel`,
/// `poster_attr` and `post_sel`.
pub fn parse_cards(html: &str, base_url: &str, site: &Site) -> Result<Vec<Card>> {
    let doc = Html::parse_document(html);
    let card_sels = selectors(&site.card_sel)?;
    let poster_sels = selectors(&site.poster_attr.join(","))?;
    let post_sels = selectors(&site.post_sel)?;

    let mut cards = Vec::new();
    let mut seen_cards = std::collections::HashSet::new();
    for card_sel in &card_sels {
        for card in doc.select(card_sel) {
            // Post URL from post_sel.
            let mut post_url = None;
            let mut title = None;
            for sel in &post_sels {
                if let Some(a) = card.select(sel).next() {
                    if let Some(href) = a.value().attr("href") {
                        if let Some(u) = resolve(base_url, href) {
                            post_url = Some(u);
                            let t = a
                                .value()
                                .attr("title")
                                .map(str::trim)
                                .filter(|t| !t.is_empty())
                                .map(str::to_string)
                                .or_else(|| {
                                    let text: String = a.text().collect();
                                    let text = text.trim().to_string();
                                    (!text.is_empty()).then_some(text)
                                });
                            title = t;
                            break;
                        }
                    }
                }
            }
            let Some(post_url) = post_url else { continue };
            if !seen_cards.insert(post_url.clone()) {
                continue;
            }

            // Poster from poster_attr selectors, allowed attributes only.
            let mut poster_url = None;
            'poster: for sel in &poster_sels {
                for el in card.select(sel) {
                    if let Some(p) = poster_attr(&el) {
                        if let Some(u) = resolve(base_url, &p) {
                            poster_url = Some(u);
                            break 'poster;
                        }
                    }
                }
            }
            // Data attribute on the card itself (theme main thumb). Still a
            // data attribute, never img.src.
            if poster_url.is_none() {
                if let Some(p) = card.value().attr("data-main-thumb") {
                    if let Some(u) = resolve(base_url, p) {
                        poster_url = Some(u);
                    }
                }
            }

            let (duration, views) = card_meta(&card);
            cards.push(Card {
                post_url,
                poster_url,
                title,
                duration,
                views,
            });
        }
    }
    Ok(cards)
}

/// Store parsed cards as `posts` rows plus one `poster` asset per new post.
/// Returns the number of new posts.
pub fn store_cards(conn: &Connection, site_id: i64, cards: &[Card]) -> Result<usize> {
    let mut inserted = 0;
    for card in cards {
        let Some(post_id) = crate::db::posts::insert_post(
            conn,
            site_id,
            &card.post_url,
            card.title.as_deref(),
            card.duration,
            card.views,
        )?
        else {
            continue;
        };
        inserted += 1;
        if let Some(poster) = &card.poster_url {
            let (state, reason) = match crate::capture::filter::check_url(poster) {
                None => ("eligible", None),
                Some(r) => ("rejected", Some(r)),
            };
            crate::db::posts::insert_asset(conn, post_id, "poster", poster, state, reason)?;
        }
    }
    Ok(inserted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::parse as parse_registry;

    const REG: &str = include_str!("../../registry/sites.toml");

    fn site() -> Site {
        parse_registry(REG).unwrap().remove("fsiblog").unwrap()
    }

    const HTML: &str = r#"
    <html><body>
      <article class="loop-video" data-main-thumb="/uploads/one.jpg">
        <a href="/one-post/" title="One Post"><img src="/uploads/thumb1.jpg" alt="x"></a>
        <span class="duration">05:07</span>
      </article>
      <div class="video-item">
        <a href="https://fsiblog.dog/two-post/">Two Post Text</a>
        <img data-src="https://cdn.example/two.jpg" src="/uploads/thumb2.jpg">
      </div>
      <article class="loop-video">
        <a href="javascript:void(0)">bad</a>
      </article>
    </body></html>
    "#;

    #[test]
    fn parses_cards_without_reading_img_src() {
        let cards = parse_cards(HTML, "https://fsiblog.dog/page/2/", &site()).unwrap();
        assert_eq!(cards.len(), 2);

        assert_eq!(cards[0].post_url, "https://fsiblog.dog/one-post/");
        assert_eq!(cards[0].title.as_deref(), Some("One Post"));
        assert_eq!(cards[0].duration, Some(307));
        assert_eq!(cards[0].views, None);
        // No data-src on this card, so the poster comes from data-main-thumb,
        // never from img src.
        assert_eq!(
            cards[0].poster_url.as_deref(),
            Some("https://fsiblog.dog/uploads/one.jpg")
        );
        assert_ne!(
            cards[0].poster_url.as_deref(),
            Some("https://fsiblog.dog/uploads/thumb1.jpg")
        );

        assert_eq!(cards[1].post_url, "https://fsiblog.dog/two-post/");
        assert_eq!(cards[1].title.as_deref(), Some("Two Post Text"));
        assert_eq!(
            cards[1].poster_url.as_deref(),
            Some("https://cdn.example/two.jpg")
        );
    }

    #[test]
    fn image_with_only_src_gets_no_poster() {
        let html = r#"<article class="loop-video">
            <a href="/p/">No Poster</a>
            <img src="/uploads/only-src.jpg">
        </article>"#;
        let cards = parse_cards(html, "https://fsiblog.dog/", &site()).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].poster_url, None);
    }

    #[test]
    fn store_cards_inserts_once_and_keeps_one_poster() {
        let dir = std::env::temp_dir().join(format!("zoltan-parse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let conn = crate::db::open(&dir.join("zoltan.db")).unwrap();
        let s = site();
        let site_id = crate::db::posts::ensure_site(&conn, &s).unwrap();
        let cards = parse_cards(HTML, "https://fsiblog.dog/", &s).unwrap();

        assert_eq!(store_cards(&conn, site_id, &cards).unwrap(), 2);
        assert_eq!(store_cards(&conn, site_id, &cards).unwrap(), 0);

        let posts: i64 = conn
            .query_row("SELECT COUNT(*) FROM posts", [], |r| r.get(0))
            .unwrap();
        let assets: i64 = conn
            .query_row("SELECT COUNT(*) FROM assets WHERE kind = 'poster'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!((posts, assets), (2, 2));

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
