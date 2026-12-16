//! Constants from PROJECT.md §13. Some are read in later phases.
#![allow(dead_code)]

pub const MIN_SHORT_EDGE: u32 = 350;
pub const MAX_PAGES: usize = 50;
pub const MAX_ASSETS: usize = 1000;
pub const PER_HOST_DELAY_MS: u64 = 250;
pub const CONCURRENCY_GLOBAL: usize = 2;
pub const CONCURRENCY_PER_HOST: usize = 1;
pub const RESOLVE_TTL_S: u64 = 600;
pub const FREE_SPACE_FACTOR: f64 = 1.2;
pub const DURATION_TOLERANCE_S: i64 = 2;
