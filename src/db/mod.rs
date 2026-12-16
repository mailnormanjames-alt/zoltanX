use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::error::{Result, ZError};

pub mod downloads;
pub mod posts;

/// Migrations, applied in order. The index + 1 is stored in PRAGMA user_version.
const MIGRATIONS: &[&str] = &[include_str!("schema.sql")];

pub fn db_path(data_dir: &Path) -> PathBuf {
    data_dir.join("zoltan.db")
}

/// Open the database under `data_dir` and run pending migrations. Called on boot.
pub fn init(data_dir: &Path) -> Result<Connection> {
    std::fs::create_dir_all(data_dir)?;
    open(&db_path(data_dir))
}

pub fn open(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    let mut conn = Connection::open(path)?;
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
    migrate(&mut conn)?;
    Ok(conn)
}

/// Apply each migration that is newer than PRAGMA user_version. One transaction per step.
pub fn migrate(conn: &mut Connection) -> Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let current = current.max(0) as usize;
    if current > MIGRATIONS.len() {
        return Err(ZError::Migration(format!(
            "db version {current} is newer than this build supports ({})",
            MIGRATIONS.len()
        )));
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zoltan-db-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn tables(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master
                 WHERE type = 'table' AND name NOT LIKE 'sqlite_%'
                 ORDER BY name",
            )
            .unwrap();
        let mut names: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn boot_applies_schema_and_sets_version() {
        let dir = temp_db("boot");
        let mut conn = open(&dir.join("zoltan.db")).unwrap();

        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 1);
        assert_eq!(
            tables(&conn),
            ["assets", "downloads", "posts", "resolves", "settings", "sites"]
        );

        // A second boot does not re-run the migration and keeps the data.
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('k', 'v')",
            [],
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 1);
        let val: String = conn
            .query_row("SELECT value FROM settings WHERE key = 'k'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(val, "v");

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_constraints_and_cascade_hold() {
        let dir = temp_db("constraints");
        let conn = open(&dir.join("zoltan.db")).unwrap();

        // Bad platform is rejected.
        assert!(conn
            .execute(
                "INSERT INTO sites (name, family_json, platform, content_type)
                 VALUES ('bad', '[]', 'bogus', 'video')",
                [],
            )
            .is_err());

        // Bad download state is rejected.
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
            "INSERT INTO assets (post_id, kind, source_url) VALUES (1, 'poster', 'https://fsiblog.dog/p.jpg')",
            [],
        )
        .unwrap();
        assert!(conn
            .execute(
                "INSERT INTO downloads (asset_id, path, state) VALUES (1, 'x', 'running')",
                [],
            )
            .is_err());
        conn.execute(
            "INSERT INTO downloads (asset_id, path) VALUES (1, 'x.part')",
            [],
        )
        .unwrap();

        // Deleting a post removes its assets, which removes its downloads.
        conn.execute("DELETE FROM posts WHERE id = 1", []).unwrap();
        let assets: i64 = conn
            .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))
            .unwrap();
        let downloads: i64 = conn
            .query_row("SELECT COUNT(*) FROM downloads", [], |r| r.get(0))
            .unwrap();
        assert_eq!((assets, downloads), (0, 0));

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn newer_db_version_fails_loud() {
        let dir = temp_db("newer");
        let mut conn = open(&dir.join("zoltan.db")).unwrap();
        conn.execute_batch("PRAGMA user_version = 99").unwrap();
        let err = migrate(&mut conn).unwrap_err();
        assert!(matches!(err, ZError::Migration(_)));

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
