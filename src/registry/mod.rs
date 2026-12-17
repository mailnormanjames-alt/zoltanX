use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;

use crate::error::{Result, ZError};

/// Shipped registry. Copied to the app data folder on first boot.
const SHIPPED: &str = include_str!("../../registry/sites.toml");
const FILE_NAME: &str = "sites.toml";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Site {
    pub name: String,
    pub family: Vec<String>,
    pub platform: String,
    pub content_type: String,
    pub listing: String,
    pub card_sel: String,
    pub poster_attr: Vec<String>,
    pub post_sel: String,
    pub pagination: String,
    #[allow(dead_code)] // read by the capture and crawl steps
    pub spoiler_sel: String,
    pub thumb_rule: String,
    #[allow(dead_code)] // read by the webview steps
    pub requires_webview: bool,
    #[allow(dead_code)] // read by the site switcher (step 2.4)
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    site: Vec<Site>,
}

/// Put the shipped registry in `data_dir` if it is not there yet. Returns its path.
pub fn ensure_in(data_dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(data_dir)?;
    let path = data_dir.join(FILE_NAME);
    if !path.exists() {
        fs::write(&path, SHIPPED)?;
    }
    Ok(path)
}

/// Load and validate a registry file. Any bad row fails the whole load.
pub fn load(path: &Path) -> Result<HashMap<String, Site>> {
    let raw = fs::read_to_string(path)
        .map_err(|e| ZError::Registry(format!("read {}: {e}", path.display())))?;
    parse(&raw)
}

/// Parse and validate registry TOML text.
pub fn parse(raw: &str) -> Result<HashMap<String, Site>> {
    let file: File = toml::from_str(raw).map_err(|e| ZError::Registry(format!("toml: {e}")))?;

    if file.site.is_empty() {
        return Err(ZError::Registry("no [[site]] rows".into()));
    }

    let mut out = HashMap::new();
    for site in file.site {
        validate(&site)?;
        if out.insert(site.name.clone(), site).is_some() {
            return Err(ZError::Registry(format!("duplicate site name")));
        }
    }
    Ok(out)
}

/// Result of a hot-reload check on the registry file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReloadOutcome {
    Unchanged,
    Reloaded { sites: usize },
    Failed(String),
}

fn mtime_of(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

/// Registry file on disk plus hot-reload state (step 8.1). `refresh` re-reads
/// the file when its mtime changed. A bad edit keeps the previous valid sites
/// and records `last_error`.
#[derive(Debug)]
pub struct RegistryStore {
    path: PathBuf,
    mtime: Option<SystemTime>,
    sites: HashMap<String, Site>,
    last_error: Option<String>,
    reloads: usize,
}

impl RegistryStore {
    pub fn load(path: &Path) -> Result<Self> {
        let mtime = mtime_of(path);
        let sites = load(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            mtime,
            sites,
            last_error: None,
            reloads: 0,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn sites(&self) -> &HashMap<String, Site> {
        &self.sites
    }

    pub fn get(&self, name: &str) -> Option<&Site> {
        self.sites.get(name)
    }

    pub fn len(&self) -> usize {
        self.sites.len()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn reloads(&self) -> usize {
        self.reloads
    }

    fn read_text(&self) -> Result<String> {
        fs::read_to_string(&self.path)
            .map_err(|e| ZError::Registry(format!("read {}: {e}", self.path.display())))
    }

    /// Current file text (empty when the file cannot be read).
    pub fn read_raw(&self) -> String {
        self.read_text().unwrap_or_default()
    }

    /// Hot reload: reload only when the file mtime changed.
    pub fn refresh(&mut self) -> ReloadOutcome {
        let current = mtime_of(&self.path);
        if current == self.mtime {
            return ReloadOutcome::Unchanged;
        }
        self.mtime = current;
        let raw = match self.read_text() {
            Ok(r) => r,
            Err(e) => {
                let msg = e.to_string();
                self.last_error = Some(msg.clone());
                return ReloadOutcome::Failed(msg);
            }
        };
        match parse(&raw) {
            Ok(sites) => {
                self.sites = sites;
                self.last_error = None;
                self.reloads += 1;
                ReloadOutcome::Reloaded {
                    sites: self.sites.len(),
                }
            }
            Err(e) => {
                let msg = e.to_string();
                self.last_error = Some(msg.clone());
                ReloadOutcome::Failed(msg)
            }
        }
    }

    /// Force a re-read, even when the mtime matches.
    pub fn force_reload(&mut self) -> ReloadOutcome {
        self.mtime = None;
        self.refresh()
    }

    /// Validate and write new registry text, then switch to the new sites.
    pub fn save_text(&mut self, raw: &str) -> Result<()> {
        let sites = parse(raw)?; // validate before touching the file
        fs::write(&self.path, raw)
            .map_err(|e| ZError::Registry(format!("write {}: {e}", self.path.display())))?;
        self.sites = sites;
        self.mtime = mtime_of(&self.path);
        self.last_error = None;
        self.reloads += 1;
        Ok(())
    }
}

fn validate(s: &Site) -> Result<()> {
    let bad = |msg: &str| Err(ZError::Registry(format!("{}: {msg}", s.name)));

    if s.name.trim().is_empty() {
        return Err(ZError::Registry("row with empty name".into()));
    }
    if s.family.is_empty() || s.family.iter().any(|f| f.trim().is_empty()) {
        return bad("empty family");
    }
    if !matches!(s.platform.as_str(), "wp_tube" | "ips" | "gallery") {
        return bad("bad platform");
    }
    if !matches!(s.content_type.as_str(), "video" | "image" | "mixed") {
        return bad("bad content_type");
    }
    for (key, val) in [
        ("listing", &s.listing),
        ("card_sel", &s.card_sel),
        ("post_sel", &s.post_sel),
        ("pagination", &s.pagination),
    ] {
        if val.trim().is_empty() {
            return Err(ZError::Registry(format!("{}: missing {key}", s.name)));
        }
    }
    if s.poster_attr.is_empty() || s.poster_attr.iter().any(|p| p.trim().is_empty()) {
        return bad("missing poster_attr");
    }
    if !matches!(s.thumb_rule.as_str(), "none" | "strip_suffix" | "imagetwist") {
        return bad("bad thumb_rule");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(site: &str) -> String {
        format!(
            "[[site]]\n{site}\n"
        )
    }

    const GOOD: &str = r#"
name = "fsiblog"
family = ["fsiblog.dog", "fsiblog.com"]
platform = "wp_tube"
content_type = "video"
listing = "/page/{n}/"
card_sel = "article.loop-video, div.video-item"
poster_attr = ["img[data-src]", "img[src]"]
post_sel = "a[href]"
pagination = "a.next, a[rel=next]"
spoiler_sel = ""
thumb_rule = "none"
requires_webview = false
enabled = true
"#;

    #[test]
    fn shipped_registry_loads() {
        let sites = parse(SHIPPED).unwrap();
        assert_eq!(sites.len(), 4);
        let s = &sites["fsiblog"];
        assert_eq!(s.platform, "wp_tube");
        assert_eq!(s.family, ["fsiblog.dog", "fsiblog.com"]);
        assert_eq!(s.card_sel, "article.loop-video, div.video-item");
        assert_eq!(s.thumb_rule, "none");
        assert!(s.enabled && !s.requires_webview && s.spoiler_sel.is_empty());
        let d = &sites["dropmms"];
        assert_eq!(d.platform, "ips");
        assert_eq!(d.thumb_rule, "imagetwist");
        assert!(d.enabled && d.requires_webview);
        let v = &sites["videmms"];
        assert_eq!(v.platform, "ips");
        assert_eq!(v.family, ["videmms.com", "videmms24.com"]);
        assert_eq!(v.thumb_rule, "imagetwist");
        assert!(v.enabled && v.requires_webview);
        let g = &sites["sexsagar"];
        assert_eq!(g.platform, "gallery");
        assert_eq!(g.content_type, "image");
        assert_eq!(g.family, ["sexsagar.com"]);
        assert_eq!(g.thumb_rule, "none");
        assert!(g.enabled && !g.requires_webview);
    }

    #[test]
    fn good_row_with_spoiler_parses() {
        let raw = one(&GOOD.replace(
            "spoiler_sel = \"\"",
            "spoiler_sel = \"[data-role=\\\"spoilerToggle\\\"], .ipsSpoiler\"",
        ));
        let sites = parse(&raw).unwrap();
        assert!(sites["fsiblog"].spoiler_sel.contains("spoilerToggle"));
    }

    #[test]
    fn missing_required_key_fails() {
        for key in ["name", "family", "platform", "content_type", "listing", "card_sel", "poster_attr", "post_sel", "pagination", "spoiler_sel", "thumb_rule", "requires_webview", "enabled"] {
            let raw: String = one(&GOOD
                .lines()
                .filter(|l| !l.starts_with(&format!("{key} ")) && !l.starts_with(&format!("{key}=")))
                .collect::<Vec<_>>()
                .join("\n"));
            let err = parse(&raw).unwrap_err().to_string();
            assert!(err.contains("registry"), "missing {key} should fail: {err}");
        }
    }

    #[test]
    fn bad_values_fail_with_site_name() {
        let cases = [
            ("platform = \"wp_tube\"", "platform = \"vbulletin\""),
            ("content_type = \"video\"", "content_type = \"audio\""),
            ("thumb_rule = \"none\"", "thumb_rule = \"strip\""),
            ("family = [\"fsiblog.dog\", \"fsiblog.com\"]", "family = []"),
            ("card_sel = \"article.loop-video, div.video-item\"", "card_sel = \"\""),
            ("poster_attr = [\"img[data-src]\", \"img[src]\"]", "poster_attr = []"),
            ("listing = \"/page/{n}/\"", "listing = \"\""),
        ];
        for (from, to) in cases {
            let err = parse(&one(&GOOD.replace(from, to))).unwrap_err().to_string();
            assert!(err.contains("fsiblog"), "{from} -> {to}: {err}");
        }
    }

    #[test]
    fn unknown_key_fails() {
        let raw = one(&format!("{GOOD}\nextra_key = 1"));
        assert!(parse(&raw).unwrap_err().to_string().contains("extra_key"));
    }

    #[test]
    fn duplicate_name_and_empty_file_fail() {
        let raw = format!("{}{}", one(GOOD), one(GOOD));
        assert!(parse(&raw).unwrap_err().to_string().contains("duplicate"));
        assert!(parse("# empty\n").is_err());
    }

    #[test]
    fn hot_reload_picks_up_edits_and_keeps_old_sites_on_bad_edit() {
        let dir = std::env::temp_dir().join(format!("zoltan-reg-hot-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = ensure_in(&dir).unwrap();
        let mut store = RegistryStore::load(&path).unwrap();
        assert_eq!(store.len(), 4);
        assert_eq!(store.refresh(), ReloadOutcome::Unchanged);

        // Edit the file on disk: a new site appears after refresh.
        let raw = fs::read_to_string(&path).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let edited = format!("{raw}\n{}", one(&GOOD.replace("fsiblog", "fsitest")));
        fs::write(&path, &edited).unwrap();
        assert_eq!(store.refresh(), ReloadOutcome::Reloaded { sites: 5 });
        assert!(store.get("fsitest").is_some());

        // A broken edit keeps the previous valid sites and records the error.
        std::thread::sleep(std::time::Duration::from_millis(30));
        fs::write(&path, "[[site]]\nname = \"broken\"\n").unwrap();
        let out = store.refresh();
        assert!(matches!(out, ReloadOutcome::Failed(_)));
        assert_eq!(store.len(), 5);
        assert!(store.get("fsiblog").is_some());
        assert!(store.last_error().is_some());

        // Fixing the file recovers.
        std::thread::sleep(std::time::Duration::from_millis(30));
        fs::write(&path, &edited).unwrap();
        assert_eq!(store.refresh(), ReloadOutcome::Reloaded { sites: 5 });
        assert_eq!(store.last_error(), None);

        // Save validates first and never writes bad text.
        assert!(store.save_text("not toml").is_err());
        assert_eq!(store.len(), 5);
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_in_copies_once_and_keeps_edits() {
        let dir = std::env::temp_dir().join(format!("zoltan-reg-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let path = ensure_in(&dir).unwrap();
        assert_eq!(parse(&fs::read_to_string(&path).unwrap()).unwrap().len(), 4);

        fs::write(&path, "# edited\n").unwrap();
        let again = ensure_in(&dir).unwrap();
        assert_eq!(again, path);
        assert_eq!(fs::read_to_string(&again).unwrap(), "# edited\n");

        let _ = fs::remove_dir_all(&dir);
    }
}
