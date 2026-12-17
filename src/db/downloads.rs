use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::error::{Result, ZError};

/// Values allowed by the `downloads.state` CHECK constraint (PROJECT.md §12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadState {
    Queued,
    Active,
    Paused,
    Done,
    Failed,
    Rejected,
}

impl DownloadState {
    pub fn as_str(self) -> &'static str {
        match self {
            DownloadState::Queued => "queued",
            DownloadState::Active => "active",
            DownloadState::Paused => "paused",
            DownloadState::Done => "done",
            DownloadState::Failed => "failed",
            DownloadState::Rejected => "rejected",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "queued" => Ok(DownloadState::Queued),
            "active" => Ok(DownloadState::Active),
            "paused" => Ok(DownloadState::Paused),
            "done" => Ok(DownloadState::Done),
            "failed" => Ok(DownloadState::Failed),
            "rejected" => Ok(DownloadState::Rejected),
            other => Err(ZError::Download(format!("bad download state: {other}"))),
        }
    }
}

/// One row of the `downloads` table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Download {
    pub id: i64,
    pub asset_id: i64,
    pub path: String,
    pub bytes_done: i64,
    pub bytes_total: Option<i64>,
    pub state: DownloadState,
    pub reason: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
}

const COLUMNS: &str = "id, asset_id, path, bytes_done, bytes_total, state, reason, started_at, ended_at";

/// Raw row before the state text is checked.
struct Raw {
    id: i64,
    asset_id: i64,
    path: String,
    bytes_done: i64,
    bytes_total: Option<i64>,
    state: String,
    reason: Option<String>,
    started_at: Option<String>,
    ended_at: Option<String>,
}

impl Raw {
    fn read(row: &Row<'_>) -> rusqlite::Result<Raw> {
        Ok(Raw {
            id: row.get(0)?,
            asset_id: row.get(1)?,
            path: row.get(2)?,
            bytes_done: row.get(3)?,
            bytes_total: row.get(4)?,
            state: row.get(5)?,
            reason: row.get(6)?,
            started_at: row.get(7)?,
            ended_at: row.get(8)?,
        })
    }

    fn finish(self) -> Result<Download> {
        Ok(Download {
            id: self.id,
            asset_id: self.asset_id,
            path: self.path,
            bytes_done: self.bytes_done,
            bytes_total: self.bytes_total,
            state: DownloadState::parse(&self.state)?,
            reason: self.reason,
            started_at: self.started_at,
            ended_at: self.ended_at,
        })
    }
}

/// Insert a row in state `queued`. No transfer starts here.
pub fn create(conn: &Connection, asset_id: i64, path: &str) -> Result<Download> {
    conn.execute(
        "INSERT INTO downloads (asset_id, path) VALUES (?1, ?2)",
        params![asset_id, path],
    )?;
    let id = conn.last_insert_rowid();
    get(conn, id)?.ok_or_else(|| ZError::Download(format!("download {id} missing after insert")))
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<Download>> {
    let sql = format!("SELECT {COLUMNS} FROM downloads WHERE id = ?1");
    let raw = conn
        .query_row(&sql, params![id], Raw::read)
        .optional()?;
    raw.map(Raw::finish).transpose()
}

pub fn list(conn: &Connection) -> Result<Vec<Download>> {
    let sql = format!("SELECT {COLUMNS} FROM downloads ORDER BY id");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], Raw::read)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?.finish()?);
    }
    Ok(out)
}

/// Change state and reason. Sets `started_at` on the first `active`, clears it on
/// `queued`, and sets `ended_at` on `done`, `failed` and `rejected`.
pub fn set_state(
    conn: &Connection,
    id: i64,
    state: DownloadState,
    reason: Option<&str>,
) -> Result<bool> {
    let changed = conn.execute(
        "UPDATE downloads SET
             state = ?2,
             reason = ?3,
             started_at = CASE
                 WHEN ?2 = 'active' THEN COALESCE(started_at, datetime('now'))
                 WHEN ?2 = 'queued' THEN NULL
                 ELSE started_at END,
             ended_at = CASE
                 WHEN ?2 IN ('done', 'failed', 'rejected') THEN datetime('now')
                 ELSE NULL END
         WHERE id = ?1",
        params![id, state.as_str(), reason],
    )?;
    Ok(changed > 0)
}

/// Store the byte counters for the queue display.
pub fn update_progress(
    conn: &Connection,
    id: i64,
    bytes_done: i64,
    bytes_total: Option<i64>,
) -> Result<bool> {
    let changed = conn.execute(
        "UPDATE downloads SET bytes_done = ?2, bytes_total = ?3 WHERE id = ?1",
        params![id, bytes_done, bytes_total],
    )?;
    Ok(changed > 0)
}

pub fn delete(conn: &Connection, id: i64) -> Result<bool> {
    let changed = conn.execute("DELETE FROM downloads WHERE id = ?1", params![id])?;
    Ok(changed > 0)
}

/// Ids of rows in one state, oldest first (step 9.1 boot queue recovery).
pub fn ids_in_state(conn: &Connection, state: DownloadState) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare("SELECT id FROM downloads WHERE state = ?1 ORDER BY id")?;
    let rows = stmt.query_map(params![state.as_str()], |r| r.get::<_, i64>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Step 4.7: on restart, `active` rows return to `paused` so they can be
/// resumed from their existing `.part`. Returns the number of rows changed.
pub fn pause_active(conn: &Connection) -> Result<usize> {
    let changed = conn.execute(
        "UPDATE downloads SET state = 'paused' WHERE state = 'active'",
        [],
    )?;
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    /// Temp db with one site, one post and one asset, so asset_id 1 is valid.
    fn temp_db(tag: &str) -> (std::path::PathBuf, Connection) {
        let dir = std::env::temp_dir().join(format!("zoltan-dl-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let conn = db::open(&dir.join("zoltan.db")).unwrap();
        conn.execute(
            "INSERT INTO sites (name, family_json, platform, content_type)
             VALUES ('fsiblog', '[\"fsiblog.dog\"]', 'wp_tube', 'video')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO posts (site_id, url) VALUES (1, 'https://fsiblog.dog/a/')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO assets (post_id, kind, source_url)
             VALUES (1, 'video', 'https://fsiblog.dog/a.mp4')",
            [],
        )
        .unwrap();
        (dir, conn)
    }

    #[test]
    fn create_get_list_delete() {
        let (dir, conn) = temp_db("crud");
        let d = create(&conn, 1, "out/a.mp4").unwrap();
        assert_eq!(d.state, DownloadState::Queued);
        assert_eq!(d.asset_id, 1);
        assert_eq!(d.path, "out/a.mp4");
        assert_eq!(d.bytes_done, 0);
        assert_eq!(d.bytes_total, None);
        assert_eq!(d.reason, None);
        assert_eq!(d.started_at, None);
        assert_eq!(d.ended_at, None);

        assert_eq!(get(&conn, d.id).unwrap(), Some(d.clone()));
        let all = list(&conn).unwrap();
        assert_eq!(all, vec![d.clone()]);

        assert!(delete(&conn, d.id).unwrap());
        assert_eq!(get(&conn, d.id).unwrap(), None);
        assert!(list(&conn).unwrap().is_empty());
        assert!(!delete(&conn, d.id).unwrap());

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_changes_set_timestamps_and_reason() {
        let (dir, conn) = temp_db("state");
        let d = create(&conn, 1, "out/b.mp4").unwrap();

        assert!(set_state(&conn, d.id, DownloadState::Active, None).unwrap());
        let d = get(&conn, d.id).unwrap().unwrap();
        assert_eq!(d.state, DownloadState::Active);
        assert!(d.started_at.is_some());
        assert_eq!(d.ended_at, None);

        assert!(set_state(&conn, d.id, DownloadState::Paused, None).unwrap());
        let d = get(&conn, d.id).unwrap().unwrap();
        assert_eq!(d.state, DownloadState::Paused);
        assert!(d.started_at.is_some());
        assert_eq!(d.ended_at, None);

        assert!(set_state(&conn, d.id, DownloadState::Failed, Some("truncated")).unwrap());
        let d = get(&conn, d.id).unwrap().unwrap();
        assert_eq!(d.state, DownloadState::Failed);
        assert_eq!(d.reason.as_deref(), Some("truncated"));
        assert!(d.ended_at.is_some());

        // Back to queued clears both timestamps and keeps the new reason.
        assert!(set_state(&conn, d.id, DownloadState::Queued, None).unwrap());
        let d = get(&conn, d.id).unwrap().unwrap();
        assert_eq!(d.state, DownloadState::Queued);
        assert_eq!(d.started_at, None);
        assert_eq!(d.ended_at, None);
        assert_eq!(d.reason, None);

        assert!(!set_state(&conn, 999, DownloadState::Active, None).unwrap());

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_pauses_active_rows() {
        let (dir, conn) = temp_db("restart");
        let active = create(&conn, 1, "out/a.mp4").unwrap();
        let queued = create(&conn, 1, "out/b.mp4").unwrap();
        set_state(&conn, active.id, DownloadState::Active, None).unwrap();
        assert_eq!(pause_active(&conn).unwrap(), 1);
        assert_eq!(get(&conn, active.id).unwrap().unwrap().state, DownloadState::Paused);
        assert_eq!(get(&conn, queued.id).unwrap().unwrap().state, DownloadState::Queued);
        // A second boot changes nothing.
        assert_eq!(pause_active(&conn).unwrap(), 0);
        // Queue recovery finds the still-queued row only.
        assert_eq!(ids_in_state(&conn, DownloadState::Queued).unwrap(), vec![queued.id]);
        assert!(ids_in_state(&conn, DownloadState::Active).unwrap().is_empty());
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn progress_update_and_bad_values() {
        let (dir, conn) = temp_db("progress");
        let d = create(&conn, 1, "out/c.mp4").unwrap();
        assert!(update_progress(&conn, d.id, 1024, Some(4096)).unwrap());
        let d = get(&conn, d.id).unwrap().unwrap();
        assert_eq!(d.bytes_done, 1024);
        assert_eq!(d.bytes_total, Some(4096));
        assert!(!update_progress(&conn, 999, 1, None).unwrap());

        // Unknown state text is an error, not a silent state.
        assert!(DownloadState::parse("running").is_err());
        assert!(DownloadState::parse("done").is_ok());

        // An asset that does not exist fails the foreign key.
        assert!(create(&conn, 999, "out/d.mp4").is_err());
        assert!(list(&conn).unwrap().len() == 1);

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
