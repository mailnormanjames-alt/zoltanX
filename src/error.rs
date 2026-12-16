use thiserror::Error;

pub type Result<T> = std::result::Result<T, ZError>;

#[derive(Debug, Error)]
pub enum ZError {
    #[error("db: {0}")]
    Db(#[from] rusqlite::Error),

    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    #[error("migration: {0}")]
    Migration(String),

    #[error("registry: {0}")]
    Registry(String),

    #[error("download: {0}")]
    Download(String),

    #[allow(dead_code)] // used by crawl code
    #[error("http: {0}")]
    Http(String),

    #[error("crawl: {0}")]
    Crawl(String),

    #[error("resolve: {0}")]
    Resolve(String),
}
