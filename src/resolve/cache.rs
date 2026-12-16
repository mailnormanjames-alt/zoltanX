//! Resolve cache (step 3.5): 10 minute TTL, dropped on CDN 403, memory only.
//! Nothing is persisted, so a restart always resolves fresh.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::ResolveInfo;
use crate::constants::RESOLVE_TTL_S;

struct Entry {
    info: ResolveInfo,
    expires_at: Instant,
}

pub struct ResolveCache {
    ttl: Duration,
    entries: HashMap<i64, Entry>,
}

impl Default for ResolveCache {
    fn default() -> Self {
        Self::new(Duration::from_secs(RESOLVE_TTL_S))
    }
}

impl ResolveCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: HashMap::new(),
        }
    }

    /// Return a live entry. Expired entries are dropped.
    pub fn get(&mut self, post_id: i64) -> Option<ResolveInfo> {
        match self.entries.get(&post_id) {
            Some(e) if e.expires_at > Instant::now() => Some(e.info.clone()),
            Some(_) => {
                self.entries.remove(&post_id);
                None
            }
            None => None,
        }
    }

    pub fn put(&mut self, post_id: i64, info: ResolveInfo) {
        self.entries.insert(
            post_id,
            Entry {
                info,
                expires_at: Instant::now() + self.ttl,
            },
        );
    }

    /// Drop an entry (for example on a 403 from the CDN).
    pub fn invalidate(&mut self, post_id: i64) {
        self.entries.remove(&post_id);
    }

    /// A CDN 403 means the signed URL is dead: drop it so the next call
    /// resolves again.
    pub fn on_cdn_403(&mut self, post_id: i64) {
        self.invalidate(post_id);
    }

    #[allow(dead_code)] // shown in tests and later diagnostics
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(url: &str) -> ResolveInfo {
        ResolveInfo {
            direct_url: url.to_string(),
            format_id: Some("http-720".into()),
            filesize: Some(1234),
            duration: Some(60),
            title: None,
            formats: vec![],
        }
    }

    #[test]
    fn second_get_hits_cache_until_ttl() {
        let mut cache = ResolveCache::new(Duration::from_millis(80));
        assert!(cache.get(1).is_none());
        cache.put(1, info("https://cdn.test/a.mp4"));
        assert_eq!(
            cache.get(1).unwrap().direct_url,
            "https://cdn.test/a.mp4"
        );
        assert_eq!(cache.len(), 1);

        std::thread::sleep(Duration::from_millis(100));
        assert!(cache.get(1).is_none(), "expired entry must drop");
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn forced_403_drops_entry() {
        let mut cache = ResolveCache::new(Duration::from_secs(600));
        cache.put(7, info("https://cdn.test/signed.mp4"));
        assert!(cache.get(7).is_some());
        cache.on_cdn_403(7);
        assert!(cache.get(7).is_none(), "403 must force a re-resolve");
    }

    #[test]
    fn cache_is_not_shared_between_instances() {
        let mut a = ResolveCache::default();
        a.put(1, info("https://cdn.test/a.mp4"));
        let mut b = ResolveCache::default();
        assert!(b.get(1).is_none(), "no persistence across restart");
    }
}
