//! Cookie jar export (step 6.4): webview cookies -> Netscape cookie file for
//! yt-dlp and `name=value` strings for the native HTTP jar.

/// Minimal cookie record taken from the webview cookie store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub expires_unix: Option<i64>,
    pub http_only: bool,
}

/// Netscape cookie file text. One tab-separated line per cookie:
/// `domain  include_subdomains  path  secure  expires  name  value`.
/// `expires` is 0 for session cookies.
pub fn netscape_jar(cookies: &[WebCookie]) -> String {
    let mut out = String::from("# Netscape HTTP Cookie File\n# Written by ZOLTAN. Do not edit.\n");
    for c in cookies {
        if c.name.trim().is_empty() || c.domain.trim().is_empty() {
            continue;
        }
        let domain = c.domain.trim();
        let include_sub = if domain.starts_with('.') { "TRUE" } else { "FALSE" };
        let path = if c.path.trim().is_empty() { "/" } else { c.path.trim() };
        let secure = if c.secure { "TRUE" } else { "FALSE" };
        let expires = c.expires_unix.unwrap_or(0).max(0);
        out.push_str(&format!(
            "{domain}\t{include_sub}\t{path}\t{secure}\t{expires}\t{}\t{}\n",
            c.name.trim(),
            c.value
        ));
    }
    out
}

/// `name=value; Path=<path>` cookie string for `reqwest::cookie::Jar`.
pub fn jar_cookie_str(c: &WebCookie) -> String {
    let path = if c.path.trim().is_empty() { "/" } else { c.path.trim() };
    if c.domain.trim().is_empty() {
        format!("{}={}; Path={}", c.name.trim(), c.value, path)
    } else {
        format!(
            "{}={}; Domain={}; Path={}",
            c.name.trim(),
            c.value,
            c.domain.trim(),
            path
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str, domain: &str) -> WebCookie {
        WebCookie {
            name: name.into(),
            value: "v".into(),
            domain: domain.into(),
            path: "/".into(),
            secure: true,
            expires_unix: Some(1_700_000_000),
            http_only: true,
        }
    }

    #[test]
    fn writes_netscape_lines_and_skips_bad_rows() {
        let cookies = vec![
            c("cf_clearance", ".dropmms.com"),
            c("sid", "dropmms.com"),
            WebCookie {
                name: String::new(),
                value: "x".into(),
                domain: "dropmms.com".into(),
                path: "/".into(),
                secure: false,
                expires_unix: None,
                http_only: false,
            },
            WebCookie {
                expires_unix: None,
                ..c("session", "dropmms.com")
            },
        ];
        let text = netscape_jar(&cookies);
        let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines[0],
            ".dropmms.com\tTRUE\t/\tTRUE\t1700000000\tcf_clearance\tv"
        );
        assert_eq!(lines[1], "dropmms.com\tFALSE\t/\tTRUE\t1700000000\tsid\tv");
        assert_eq!(lines[2], "dropmms.com\tFALSE\t/\tTRUE\t0\tsession\tv");
    }

    #[test]
    fn jar_cookie_strings() {
        let c1 = c("sid", "dropmms.com");
        assert_eq!(jar_cookie_str(&c1), "sid=v; Domain=dropmms.com; Path=/");
        let c2 = WebCookie {
            domain: String::new(),
            path: String::new(),
            ..c1
        };
        assert_eq!(jar_cookie_str(&c2), "sid=v; Path=/");
    }
}
