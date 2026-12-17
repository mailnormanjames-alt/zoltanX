//! Download manager helpers: semaphores (step 4.5) and free-space preflight
//! (step 4.4).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::constants::{CONCURRENCY_GLOBAL, CONCURRENCY_PER_HOST, FREE_SPACE_FACTOR};
use crate::error::{Result, ZError};

pub mod gallery;
pub mod progress;
pub mod runner;
pub mod verify;
pub mod writer;

/// 2 global downloads, 1 per host (PROJECT.md §9).
pub struct DownloadLimiter {
    global: Arc<Semaphore>,
    hosts: Mutex<HashMap<String, Arc<Semaphore>>>,
}

/// Permit pair held for the life of one download.
pub struct DownloadPermit {
    _global: OwnedSemaphorePermit,
    _host: OwnedSemaphorePermit,
}

impl Default for DownloadLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl DownloadLimiter {
    pub fn new() -> Self {
        Self {
            global: Arc::new(Semaphore::new(CONCURRENCY_GLOBAL)),
            hosts: Mutex::new(HashMap::new()),
        }
    }

    fn host_sem(&self, host: &str) -> Arc<Semaphore> {
        let mut map = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(host.to_string())
            .or_insert_with(|| Arc::new(Semaphore::new(CONCURRENCY_PER_HOST)))
            .clone()
    }

    /// Wait for a host slot and a global slot. Host is taken first so the
    /// global slots are never held by a waiting host.
    pub async fn acquire(&self, host: &str) -> Result<DownloadPermit> {
        let host_sem = self.host_sem(host);
        let host_permit = host_sem
            .acquire_owned()
            .await
            .map_err(|_| ZError::Download("host semaphore closed".into()))?;
        let global = self
            .global
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| ZError::Download("global semaphore closed".into()))?;
        Ok(DownloadPermit {
            _global: global,
            _host: host_permit,
        })
    }
}

/// Required free space: filesize × 1.2 (PROJECT.md §9).
pub fn required_space(filesize_bytes: u64) -> u64 {
    (filesize_bytes as f64 * FREE_SPACE_FACTOR).ceil() as u64
}

/// Free bytes on the volume that holds `dir` (creates the dir if needed).
pub fn free_space(dir: &Path) -> Result<u64> {
    std::fs::create_dir_all(dir)?;
    let free = fs2::available_space(dir)?;
    Ok(free)
}

/// Preflight result for a planned download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceVerdict {
    Enough,
    Insufficient { free: u64, needed: u64 },
}

/// Step 9.3: true when free space is below 1.2x the bytes still to write.
/// Using the remaining bytes (not the full size) avoids pausing near the end
/// of a healthy download.
pub fn should_pause_for_space(free: u64, remaining: u64) -> bool {
    remaining > 0 && free < required_space(remaining)
}

/// Read free space from `dir` and apply `should_pause_for_space`. An unknown
/// remaining size never pauses.
pub fn is_disk_low(dir: &Path, remaining: Option<u64>) -> bool {
    let Some(rem) = remaining else {
        return false;
    };
    match free_space(dir) {
        Ok(free) => should_pause_for_space(free, rem),
        Err(_) => false,
    }
}

/// Hard stop when free space is below filesize × 1.2.
pub fn check_space(dir: &Path, filesize_bytes: Option<u64>) -> Result<SpaceVerdict> {
    let Some(size) = filesize_bytes else {
        return Ok(SpaceVerdict::Enough);
    };
    let needed = required_space(size);
    let free = free_space(dir)?;
    if free < needed {
        Ok(SpaceVerdict::Insufficient { free, needed })
    } else {
        Ok(SpaceVerdict::Enough)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_space_is_filesize_times_1_2() {
        assert_eq!(required_space(1000), 1200);
        assert_eq!(required_space(0), 0);
    }

    #[test]
    fn disk_low_rule_uses_remaining_times_1_2() {
        assert!(should_pause_for_space(1000, 1000));
        assert!(should_pause_for_space(1199, 1000));
        assert!(!should_pause_for_space(1200, 1000));
        assert!(!should_pause_for_space(0, 0));
        let dir = std::env::temp_dir().join(format!("zoltan-low-{}", std::process::id()));
        assert!(!is_disk_low(&dir, None));
        assert!(is_disk_low(&dir, Some(u64::MAX / 4)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preflight_reports_insufficient_for_huge_file() {
        let dir = std::env::temp_dir().join(format!("zoltan-space-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let huge = u64::MAX / 4;
        let v = check_space(&dir, Some(huge)).unwrap();
        assert!(matches!(v, SpaceVerdict::Insufficient { .. }));
        assert_eq!(check_space(&dir, Some(1)).unwrap(), SpaceVerdict::Enough);
        assert_eq!(check_space(&dir, None).unwrap(), SpaceVerdict::Enough);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn limiter_allows_one_per_host() {
        let limiter = Arc::new(DownloadLimiter::new());
        let p1 = limiter.acquire("host-a").await.unwrap();
        let l2 = limiter.clone();
        let h2 = tokio::spawn(async move { l2.acquire("host-a").await });
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        assert!(!h2.is_finished(), "second host-a slot must wait");
        drop(p1);
        let p2 = tokio::time::timeout(std::time::Duration::from_secs(2), h2)
            .await
            .expect("host slot released")
            .unwrap()
            .unwrap();
        drop(p2);
    }

    #[tokio::test]
    async fn limiter_allows_two_global() {
        let limiter = Arc::new(DownloadLimiter::new());
        let p_a = limiter.acquire("host-a").await.unwrap();
        let p_b = limiter.acquire("host-b").await.unwrap();
        let l3 = limiter.clone();
        let h3 = tokio::spawn(async move { l3.acquire("host-c").await });
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        assert!(!h3.is_finished(), "third global slot must wait");
        drop(p_b);
        let p_c = tokio::time::timeout(std::time::Duration::from_secs(2), h3)
            .await
            .expect("global slot released")
            .unwrap()
            .unwrap();
        drop(p_a);
        drop(p_c);
    }
}
