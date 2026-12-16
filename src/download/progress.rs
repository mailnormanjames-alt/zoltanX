//! Parse yt-dlp progress lines (step 4.3):
//! `[download]  NN.N% of ~X MiB at Y MiB/s ETA Z`.

/// One progress update.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub percent: f64,
    pub total_bytes: Option<u64>,
    pub speed: Option<String>,
    pub eta: Option<String>,
}

/// Parse a byte size token such as `45.67MiB`, `1.2GiB`, `512KiB`, `123B`.
pub fn parse_size(token: &str) -> Option<u64> {
    let t = token.trim().trim_start_matches('~');
    let num_end = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(t.len());
    let number: f64 = t[..num_end].parse().ok()?;
    let unit = &t[num_end..];
    let mult: f64 = match unit.to_ascii_lowercase().as_str() {
        "b" | "" => 1.0,
        "kib" | "kb" => 1024.0,
        "mib" | "mb" => 1024.0 * 1024.0,
        "gib" | "gb" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((number * mult).round() as u64)
}

/// Parse one yt-dlp stdout line. Returns `None` for non-progress lines.
pub fn parse_line(line: &str) -> Option<Progress> {
    let rest = line.trim().strip_prefix("[download]")?.trim();
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }

    // Percent token, e.g. `12.3%` or `100%`.
    let pct_tok = tokens.iter().find(|t| t.ends_with('%'))?;
    let percent: f64 = pct_tok.trim_end_matches('%').parse().ok()?;

    let mut total_bytes = None;
    let mut speed = None;
    let mut eta = None;
    let mut i = 0;
    while i < tokens.len() {
        match tokens[i] {
            "of" => {
                let mut j = i + 1;
                if tokens.get(j) == Some(&"~") {
                    j += 1;
                }
                if let Some(tok) = tokens.get(j) {
                    total_bytes = parse_size(tok);
                }
                i = j + 1;
            }
            "at" => {
                if let Some(tok) = tokens.get(i + 1) {
                    speed = Some(tok.to_string());
                }
                i += 2;
            }
            "ETA" => {
                if let Some(tok) = tokens.get(i + 1) {
                    eta = Some(tok.to_string());
                }
                i += 2;
            }
            _ => i += 1,
        }
    }

    Some(Progress {
        percent,
        total_bytes,
        speed,
        eta,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_percent_size_speed_eta() {
        let p = parse_line("[download]  12.3% of ~  45.67MiB at    1.23MiB/s ETA 00:30").unwrap();
        assert!((p.percent - 12.3).abs() < 1e-9);
        assert_eq!(p.total_bytes, Some((45.67f64 * 1024.0 * 1024.0).round() as u64));
        assert_eq!(p.speed.as_deref(), Some("1.23MiB/s"));
        assert_eq!(p.eta.as_deref(), Some("00:30"));

        let done = parse_line("[download] 100% of 10.00MiB in 00:05").unwrap();
        assert_eq!(done.percent, 100.0);
        assert_eq!(done.total_bytes, Some(10 * 1024 * 1024));
        assert_eq!(done.speed, None);
        assert_eq!(done.eta, None);
    }

    #[test]
    fn ignores_other_lines_and_parses_units() {
        assert!(parse_line("[youtube] extracting").is_none());
        assert!(parse_line("[download] Destination: clip.mp4.part").is_none());
        assert_eq!(parse_size("512KiB"), Some(512 * 1024));
        assert_eq!(parse_size("2.5GiB"), Some((2.5 * 1024.0 * 1024.0 * 1024.0) as u64));
        assert_eq!(parse_size("123B"), Some(123));
        assert_eq!(parse_size("nope"), None);
    }
}
