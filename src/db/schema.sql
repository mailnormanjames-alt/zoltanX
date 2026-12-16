-- ZOLTAN schema, migration 1. Tables from PROJECT.md §12.

CREATE TABLE sites (
    id            INTEGER PRIMARY KEY,
    name          TEXT NOT NULL UNIQUE,
    family_json   TEXT NOT NULL,
    platform      TEXT NOT NULL CHECK (platform IN ('wp_tube', 'ips', 'gallery')),
    content_type  TEXT NOT NULL CHECK (content_type IN ('video', 'image', 'mixed')),
    enabled       INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1))
);

CREATE TABLE posts (
    id          INTEGER PRIMARY KEY,
    site_id     INTEGER NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    url         TEXT NOT NULL UNIQUE,
    title       TEXT,
    duration    INTEGER,
    views       INTEGER,
    rating      REAL,
    fetched_at  TEXT NOT NULL DEFAULT (datetime('now')),
    posted_at   TEXT,
    author      TEXT
);

CREATE TABLE assets (
    id            INTEGER PRIMARY KEY,
    post_id       INTEGER NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    kind          TEXT NOT NULL CHECK (kind IN ('poster', 'inline', 'video')),
    source_url    TEXT NOT NULL,
    resolved_url  TEXT,
    thumb_url     TEXT,
    w             INTEGER,
    h             INTEGER,
    state         TEXT NOT NULL DEFAULT 'unknown'
                  CHECK (state IN ('unknown', 'eligible', 'rejected')),
    reason        TEXT
);

CREATE TABLE downloads (
    id           INTEGER PRIMARY KEY,
    asset_id     INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    path         TEXT NOT NULL,
    bytes_done   INTEGER NOT NULL DEFAULT 0,
    bytes_total  INTEGER,
    state        TEXT NOT NULL DEFAULT 'queued'
                 CHECK (state IN ('queued', 'active', 'paused', 'done', 'failed', 'rejected')),
    reason       TEXT,
    started_at   TEXT,
    ended_at     TEXT
);

CREATE TABLE resolves (
    post_id     INTEGER PRIMARY KEY REFERENCES posts(id) ON DELETE CASCADE,
    direct_url  TEXT NOT NULL,
    format_id   TEXT,
    filesize    INTEGER,
    duration    INTEGER,
    expires_at  TEXT NOT NULL
);

CREATE TABLE settings (
    key    TEXT PRIMARY KEY,
    value  TEXT NOT NULL
);

CREATE INDEX idx_posts_site ON posts(site_id);
CREATE INDEX idx_assets_post ON assets(post_id);
CREATE INDEX idx_downloads_state ON downloads(state);
