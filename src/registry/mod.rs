use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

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
