use std::collections::HashSet;

pub mod http;
pub mod listing;
pub mod paginate;
pub mod parse;

/// Global URL dedup set (step 1.5). Checked before insert.
#[derive(Debug, Default)]
pub struct Dedup {
    seen: HashSet<String>,
}

impl Dedup {
    pub fn new() -> Self {
        Self::default()
    }

    /// True when `url` is new; records it either way.
    pub fn accept(&mut self, url: &str) -> bool {
        self.seen.insert(url.to_string())
    }

    #[allow(dead_code)] // shown on the crawl progress line (step 2.4)
    pub fn len(&self) -> usize {
        self.seen.len()
    }
}

#[cfg(test)]
mod tests {
    use super::Dedup;

    #[test]
    fn dedup_set_accepts_each_url_once() {
        let mut d = Dedup::new();
        assert!(d.accept("https://site/a/"));
        assert!(!d.accept("https://site/a/"));
        assert!(d.accept("https://site/b/"));
        assert_eq!(d.len(), 2);
    }
}
