//! Native fetch download for the gallery path (step 7.2): shared cookie jar
//! and referer through `Http`, the same `PartFile` writer, Range resume, and
//! the full filter rules on bytes and dimensions (step 7.3).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::capture::filter;
use crate::crawl::http::Http;
use crate::download::writer::{self, PartFile};

/// Why one image download ended without a finished file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageFail {
    Cancelled,
    Paused,
    /// Disk space is below the 1.2x rule for the remaining bytes (step 9.3).
    PausedDisk,
    /// Bytes or dimensions failed a filter rule; no file is kept.
    Rejected(String),
    Failed(String),
}

/// Filesystem-safe folder name from a gallery title.
pub fn slugify(title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars() {
        let ch = if c.is_ascii_alphanumeric() {
            c.to_ascii_lowercase()
        } else {
            '-'
        };
        if ch == '-' && slug.ends_with('-') {
            continue;
        }
        slug.push(ch);
    }
    let slug = slug.trim_matches('-').to_string();
    let mut slug = if slug.len() > 60 {
        slug[..60].to_string()
    } else {
        slug
    };
    slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        "gallery".into()
    } else {
        slug
    }
}

/// File extension from the image URL, default `jpg`.
pub fn image_ext(url: &str) -> &'static str {
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    match path.rsplit('.').next() {
        Some("jpeg") | Some("jpg") => "jpg",
        Some("png") => "png",
        Some("webp") => "webp",
        Some("gif") => "gif",
        Some("bmp") => "bmp",
        Some("avif") => "avif",
        _ => "jpg",
    }
}

/// Plan the final path for one image: `<folder>/<NN>.<ext>`, avoiding
/// collisions with existing final files or `.part` files.
pub fn plan_item_path(folder: &Path, index: usize, url: &str) -> PathBuf {
    let ext = image_ext(url);
    let mut p = folder.join(format!("{:02}.{ext}", index + 1));
    let mut n = 1;
    while p.exists() || writer::part_path(&p).exists() {
        p = folder.join(format!("{:02}-{n}.{ext}", index + 1));
        n += 1;
    }
    p
}

/// Apply the byte and dimension filter rules. `Ok(dims)` with `None` when the
/// image format has no bundled dimension reader (WebP, BMP, AVIF).
pub fn check_image_bytes(bytes: &[u8]) -> Result<Option<(u32, u32)>, String> {
    if let Some(reason) = filter::check_bytes(bytes) {
        return Err(reason.to_string());
    }
    match filter::image_dims(bytes) {
        Some((w, h)) => {
            if let Some(reason) = filter::check_dims(w, h) {
                return Err(reason.to_string());
            }
            Ok(Some((w, h)))
        }
        None => Ok(None),
    }
}

/// Read a finished file back and verify its bytes and dimensions. Returns the
/// file length and dimensions, or the filter reason.
pub fn verify_image_file(path: &Path) -> Result<(u64, Option<(u32, u32)>), String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let dims = check_image_bytes(&bytes)?;
    Ok((bytes.len() as u64, dims))
}

fn is_set(flag: Option<&AtomicBool>) -> bool {
    flag.map(|f| f.load(Ordering::Relaxed)).unwrap_or(false)
}

/// Download one image into `<final>.part`, then verify and rename atomically.
/// Resumes from the `.part` length with a Range request when one exists.
pub async fn download_image(
    http: &Http,
    url: &str,
    referer: &str,
    final_path: &Path,
    cancel: Option<&AtomicBool>,
    pause: Option<&AtomicBool>,
) -> Result<u64, ImageFail> {
    if is_set(cancel) {
        return Err(ImageFail::Cancelled);
    }
    if is_set(pause) {
        return Err(ImageFail::Paused);
    }
    if let Some(dir) = final_path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|e| ImageFail::Failed(e.to_string()))?;
        }
    }

    let start = writer::part_len(final_path);
    let resp = if start > 0 {
        http.get_range_bytes(url, Some(referer), start).await
    } else {
        http.get_bytes(url, Some(referer)).await
    }
    .map_err(|e| ImageFail::Failed(e.to_string()))?;

    let base = if start > 0 && resp.status == 206 {
        start
    } else if resp.status == 200 {
        if start > 0 {
            // Server ignored Range: restart the part from zero.
            writer::delete_part(final_path);
        }
        0
    } else {
        return Err(ImageFail::Failed(format!("http {}", resp.status)));
    };
    let data = resp.bytes;

    // A fresh body is filtered before a single byte is written. A resumed
    // body is verified from the finished file below.
    if base == 0 {
        if let Err(reason) = check_image_bytes(&data) {
            return Err(ImageFail::Rejected(reason));
        }
    }

    // Step 9.3: do not write when free space is below the 1.2x rule for the
    // bytes still to write. The `.part` stays for resume when space returns.
    let dir_for_space = final_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    if crate::download::is_disk_low(&dir_for_space, Some(data.len() as u64)) {
        return Err(ImageFail::PausedDisk);
    }

    let mut w = PartFile::create(final_path).map_err(|e| ImageFail::Failed(e.to_string()))?;
    for chunk in data.chunks(64 * 1024) {
        if is_set(cancel) {
            w.abort();
            return Err(ImageFail::Cancelled);
        }
        if is_set(pause) {
            drop(w);
            return Err(ImageFail::Paused);
        }
        if let Err(e) = w.write_all(chunk) {
            w.abort();
            return Err(ImageFail::Failed(e.to_string()));
        }
    }
    if let Err(e) = w.sync() {
        w.abort();
        return Err(ImageFail::Failed(e.to_string()));
    }
    let written = w.bytes_written();
    if let Err(e) = w.finish() {
        return Err(ImageFail::Failed(e.to_string()));
    }

    let expected = base + data.len() as u64;
    match verify_image_file(final_path) {
        Ok((len, _dims)) if len == expected && len == written => Ok(len),
        Ok(_) => {
            let _ = std::fs::remove_file(final_path);
            Err(ImageFail::Failed("truncated".into()))
        }
        Err(reason) => {
            let _ = std::fs::remove_file(final_path);
            Err(ImageFail::Rejected(reason))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zoltan-gdl-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Fake JPEG with an SOF0 marker: 800x600.
    fn jpeg_800x600(len: usize) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x02, 0x58, 0x03, 0x20, 0x03];
        v.resize(len, 0xAB);
        v
    }

    fn jpeg_small() -> Vec<u8> {
        vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x64, 0x00, 0x64, 0x03]
    }

    struct Server {
        base: String,
        seen: mpsc::Receiver<String>,
    }

    /// One-shot server: answers one GET with `status`, optional extra headers,
    /// and `body`. Captures the request text.
    fn spawn_one(body: Vec<u8>, status: &'static str, extra: &'static str, wait_requests: usize) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(wait_requests) {
                let Ok(mut s) = stream else { continue };
                let mut buf = [0u8; 8192];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let _ = tx.send(req);
                let resp_head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(resp_head.as_bytes());
                let _ = s.write_all(&body);
            }
        });
        Server {
            base: format!("http://127.0.0.1:{port}"),
            seen: rx,
        }
    }

    #[tokio::test]
    async fn writes_part_then_finishes_with_jar_and_referer() {
        let dir = temp_dir("ok");
        let body = jpeg_800x600(4096);
        let server = spawn_one(body.clone(), "200 OK", "Set-Cookie: sid=abc; Path=/\r\n", 1);
        let http = Http::new().unwrap();
        let referer = "http://127.0.0.1/gallery/set/";
        http.store_cookie_str("sid=old; Path=/", &format!("{}/", server.base));
        let final_path = dir.join("set").join("01.jpg");

        let len = download_image(&http, &format!("{}/img/01.jpg", server.base), referer, &final_path, None, None)
            .await
            .unwrap();
        assert_eq!(len, body.len() as u64);
        assert!(final_path.is_file());
        assert!(!writer::part_path(&final_path).exists());
        assert_eq!(std::fs::read(&final_path).unwrap(), body);

        // The native request carried the referer and the shared cookie jar.
        let req = server.seen.recv().unwrap();
        let lower = req.to_lowercase();
        assert!(lower.contains(&format!("referer: {}", referer.to_lowercase())));
        assert!(lower.contains("cookie: sid=old") || lower.contains("cookie: sid=abc"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rejects_bad_bytes_and_small_images_without_keeping_files() {
        let dir = temp_dir("reject");
        // Non-image bytes.
        let s1 = spawn_one(b"<html>nope</html>".to_vec(), "200 OK", "", 1);
        let http = Http::new().unwrap();
        let p1 = dir.join("a.jpg");
        let r1 = download_image(&http, &format!("{}/a.jpg", s1.base), "https://g.test/g/1/", &p1, None, None).await;
        assert_eq!(r1, Err(ImageFail::Rejected("non-image bytes".into())));
        assert!(!p1.exists());
        assert!(!writer::part_path(&p1).exists());

        // Image dimension rule: 100x100 is under the 350 px short edge.
        let s2 = spawn_one(jpeg_small(), "200 OK", "", 1);
        let p2 = dir.join("b.jpg");
        let r2 = download_image(&http, &format!("{}/b.jpg", s2.base), "https://g.test/g/1/", &p2, None, None).await;
        assert_eq!(r2, Err(ImageFail::Rejected("too small".into())));
        assert!(!p2.exists());
        assert!(!writer::part_path(&p2).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plans_names_and_extensions() {
        let dir = temp_dir("plan");
        let folder = dir.join("set");
        std::fs::create_dir_all(&folder).unwrap();
        let p1 = plan_item_path(&folder, 0, "https://g.test/images/a.JPG");
        assert_eq!(p1.file_name().unwrap().to_string_lossy(), "01.jpg");
        let p2 = plan_item_path(&folder, 1, "https://g.test/images/b.webp?x=1");
        assert_eq!(p2.file_name().unwrap().to_string_lossy(), "02.webp");
        std::fs::write(&p1, b"x").unwrap();
        let p3 = plan_item_path(&folder, 0, "https://g.test/images/a.JPG");
        assert_eq!(p3.file_name().unwrap().to_string_lossy(), "01-1.jpg");
        assert_eq!(slugify("Lovely from Kolkata!"), "lovely-from-kolkata");
        assert_eq!(slugify("!!!"), "gallery");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 7 check on the live site. Run with:
    /// cargo test live_sexsagar -- --ignored --nocapture
    #[tokio::test]
    #[ignore = "live network: sexsagar.com"]
    async fn live_sexsagar_set_downloads_complete_and_verified() {
        use crate::crawl::listing::fetch_page;
        use crate::crawl::parse::parse_cards;

        let site = crate::registry::parse(include_str!("../../registry/sites.toml"))
            .unwrap()
            .remove("sexsagar")
            .unwrap();
        let http = Http::new().unwrap();
        let page = fetch_page(&http, &site, 1).await.unwrap();
        let cards = parse_cards(&page.html, &page.url, &site).unwrap();
        assert!(!cards.is_empty(), "sexsagar listing page 1 gave no cards");
        let post_url = &cards[0].post_url;
        println!("live set post: {post_url}");

        let set = crate::capture::gallery::fetch_gallery_set(&http, post_url)
            .await
            .unwrap();
        let eligible = set.images.iter().filter(|i| i.state == "eligible").count();
        assert!(eligible > 0, "gallery set has no eligible images");
        println!(
            "set: {:?} total={} eligible={}",
            set.title,
            set.images.len(),
            eligible
        );

        let dir = temp_dir("live");
        let folder = dir.join(slugify(set.title.as_deref().unwrap_or("gallery")));
        std::fs::create_dir_all(&folder).unwrap();
        let mut done = 0usize;
        for (idx, img) in set.images.iter().enumerate() {
            if img.state != "eligible" {
                continue;
            }
            let path = plan_item_path(&folder, idx, &img.url);
            let len = download_image(&http, &img.url, &set.url, &path, None, None)
                .await
                .unwrap_or_else(|e| panic!("download {} failed: {e:?}", img.url));
            assert!(path.is_file());
            assert!(!writer::part_path(&path).exists(), "part left behind");
            let (vlen, dims) = verify_image_file(&path).unwrap();
            assert_eq!(vlen, len);
            if let Some((w, h)) = dims {
                assert!(w.min(h) >= crate::constants::MIN_SHORT_EDGE, "{w}x{h}");
            }
            done += 1;
        }
        assert_eq!(done, eligible);
        let on_disk = std::fs::read_dir(&folder).unwrap().count();
        assert_eq!(on_disk, done, "unexpected files in set folder");
        println!("live sexsagar set: {done} images downloaded and verified in {}", folder.display());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
