//! Site, post and asset row helpers for the crawl path.

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{Result, ZError};
use crate::registry::Site;

/// Insert or refresh the `sites` row for a registry site. Returns its id.
pub fn ensure_site(conn: &Connection, site: &Site) -> Result<i64> {
    let family_json = serde_json::to_string(&site.family)
        .map_err(|e| ZError::Registry(format!("family json: {e}")))?;
    conn.execute(
        "INSERT INTO sites (name, family_json, platform, content_type, enabled)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(name) DO UPDATE SET
             family_json = excluded.family_json,
             platform = excluded.platform,
             content_type = excluded.content_type,
             enabled = excluded.enabled",
        params![
            site.name,
            family_json,
            site.platform,
            site.content_type,
            site.enabled as i64
        ],
    )?;
    let id: Option<i64> = conn
        .query_row(
            "SELECT id FROM sites WHERE name = ?1",
            params![site.name],
            |r| r.get(0),
        )
        .optional()?;
    id.ok_or_else(|| ZError::Db(rusqlite::Error::QueryReturnedNoRows))
}

/// Insert a post if its URL is not stored yet. Returns the new row id, or
/// `None` when the URL already exists.
pub fn insert_post(
    conn: &Connection,
    site_id: i64,
    url: &str,
    title: Option<&str>,
    duration: Option<i64>,
    views: Option<i64>,
) -> Result<Option<i64>> {
    let changed = conn.execute(
        "INSERT OR IGNORE INTO posts (site_id, url, title, duration, views)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![site_id, url, title, duration, views],
    )?;
    if changed == 0 {
        return Ok(None);
    }
    Ok(Some(conn.last_insert_rowid()))
}

pub fn insert_asset(
    conn: &Connection,
    post_id: i64,
    kind: &str,
    source_url: &str,
    state: &str,
    reason: Option<&str>,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO assets (post_id, kind, source_url, state, reason)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![post_id, kind, source_url, state, reason],
    )?;
    Ok(conn.last_insert_rowid())
}

#[allow(dead_code)] // used by checks and the UI
pub fn count_posts(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM posts", [], |r| r.get(0))?)
}

/// Number of posts already stored for one site. Used by the drift warning to
/// tell a known-good site from a new one (step 8.2).
pub fn count_posts_for_site(conn: &Connection, site_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM posts WHERE site_id = ?1",
        params![site_id],
        |r| r.get(0),
    )?)
}

/// Number of poster/inline/video assets stored for one site.
pub fn count_assets_for_site(conn: &Connection, site_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM assets a
         JOIN posts p ON p.id = a.post_id
         WHERE p.site_id = ?1",
        params![site_id],
        |r| r.get(0),
    )?)
}
