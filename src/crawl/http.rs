//! HTTP client: desktop UA, cookie jar, one request per host, 250 ms per-host
//! bucket, 2 hosts in parallel (PROJECT.md §6, build.md rule 5).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::cookie::Jar;
use reqwest::Url;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::constants::{CONCURRENCY_GLOBAL, CONCURRENCY_PER_HOST, PER_HOST_DELAY_MS};
use crate::error::{Result, ZError};

pub const DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Guard for one request on one host. Holds the host permit.
pub struct HostPermit {
    _host: OwnedSemaphorePermit,
}

struct HostSlot {
    gate: Arc<Semaphore>,
    last: Mutex<Option<Instant>>,
}

/// Per-host pacing: one request at a time per host, and at least `delay`
/// between the starts of two requests to the same host.
pub struct HostPacer {
    delay: Duration,
    hosts: Mutex<HashMap<String, Arc<HostSlot>>>,
}

impl HostPacer {
    pub fn new(delay: Duration) -> Self {
        Self {
            delay,
            hosts: Mutex::new(HashMap::new()),
        }
    }

    fn slot(&self, host: &str) -> Arc<HostSlot> {
        let mut map = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(host.to_string())
            .or_insert_with(|| Arc::new(HostSlot {
                gate: Arc::new(Semaphore::new(CONCURRENCY_PER_HOST)),
                last: Mutex::new(None),
            }))
            .clone()
    }

    /// Wait for the host turn, then wait out the remaining delay.
    pub async fn enter(&self, host: &str) -> HostPermit {
        let slot = self.slot(host);
        let permit = slot
            .gate
            .clone()
            .acquire_owned()
            .await
            .expect("host semaphore closed");
        let wait = {
            let last = slot.last.lock().unwrap_or_else(|e| e.into_inner());
            match *last {
                Some(t) => self.delay.saturating_sub(t.elapsed()),
                None => Duration::ZERO,
            }
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        {
            let mut last = slot.last.lock().unwrap_or_else(|e| e.into_inner());
            *last = Some(Instant::now());
        }
        HostPermit { _host: permit }
    }
}

/// One fetched page as text.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub url: String,
    pub body: String,
}

/// One fetched resource as bytes.
#[derive(Debug, Clone)]
pub struct BytesResponse {
    pub status: u16,
    pub url: String,
    pub bytes: Vec<u8>,
}

pub struct Http {
    client: reqwest::Client,
    jar: Arc<Jar>,
    pacer: HostPacer,
    global: Arc<Semaphore>,
}

impl Http {
    pub fn new() -> Result<Self> {
        let jar = Arc::new(Jar::default());
        let client = reqwest::Client::builder()
            .user_agent(DESKTOP_UA)
            .cookie_provider(jar.clone())
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| ZError::Http(format!("client: {e}")))?;
        Ok(Self {
            client,
            jar,
            pacer: HostPacer::new(Duration::from_millis(PER_HOST_DELAY_MS)),
            global: Arc::new(Semaphore::new(CONCURRENCY_GLOBAL)),
        })
    }

    /// The shared cookie jar. Later steps export it for yt-dlp.
    #[allow(dead_code)]
    pub fn jar(&self) -> Arc<Jar> {
        self.jar.clone()
    }

    /// GET any URL. Holds the host permit and a global permit until the body
    /// is read, so one host never has two requests in flight.
    async fn fetch_raw(&self, url: &str, referer: Option<&str>) -> Result<(u16, String, Vec<u8>)> {
        self.fetch_raw_range(url, referer, None).await
    }

    /// GET with an optional `Range: bytes=<start>-` header for native resume.
    async fn fetch_raw_range(
        &self,
        url: &str,
        referer: Option<&str>,
        range_start: Option<u64>,
    ) -> Result<(u16, String, Vec<u8>)> {
        let parsed = Url::parse(url).map_err(|e| ZError::Http(format!("url {url}: {e}")))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| ZError::Http(format!("url {url} has no host")))?
            .to_string();

        let _host_permit = self.pacer.enter(&host).await;
        let _global_permit = self
            .global
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| ZError::Http("global semaphore closed".into()))?;

        let mut req = self.client.get(parsed);
        if let Some(r) = referer {
            req = req.header(reqwest::header::REFERER, r);
        }
        if let Some(start) = range_start {
            req = req.header(reqwest::header::RANGE, format!("bytes={start}-"));
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ZError::Http(format!("get {url}: {e}")))?;
        let status = resp.status().as_u16();
        let final_url = resp.url().to_string();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| ZError::Http(format!("body {url}: {e}")))?
            .to_vec();
        Ok((status, final_url, bytes))
    }

    /// GET a URL as text.
    pub async fn get(&self, url: &str, referer: Option<&str>) -> Result<Response> {
        let (status, url, bytes) = self.fetch_raw(url, referer).await?;
        Ok(Response {
            status,
            url,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        })
    }

    /// GET a URL as bytes (posters and later media).
    pub async fn get_bytes(&self, url: &str, referer: Option<&str>) -> Result<BytesResponse> {
        let (status, url, bytes) = self.fetch_raw(url, referer).await?;
        Ok(BytesResponse { status, url, bytes })
    }

    /// GET a URL from byte offset `start` with the same host pacing (step 7.2
    /// native resume). Status 206 carries the rest of the file; 200 means the
    /// server ignored the range and sent the whole body.
    pub async fn get_range_bytes(
        &self,
        url: &str,
        referer: Option<&str>,
        start: u64,
    ) -> Result<BytesResponse> {
        let (status, url, bytes) = self.fetch_raw_range(url, referer, Some(start)).await?;
        Ok(BytesResponse { status, url, bytes })
    }

    /// HEAD a URL with the same per-host pacing. Used by the IPS capture to
    /// verify a stripped thumb URL; the body is not read.
    pub async fn head(&self, url: &str, referer: Option<&str>) -> Result<u16> {
        let parsed = Url::parse(url).map_err(|e| ZError::Http(format!("url {url}: {e}")))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| ZError::Http(format!("url {url} has no host")))?
            .to_string();
        let _host_permit = self.pacer.enter(&host).await;
        let _global_permit = self
            .global
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| ZError::Http("global semaphore closed".into()))?;
        let mut req = self.client.head(parsed);
        if let Some(r) = referer {
            req = req.header(reqwest::header::REFERER, r);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ZError::Http(format!("head {url}: {e}")))?;
        Ok(resp.status().as_u16())
    }

    /// Put one `name=value; Path=...` cookie into the shared jar for `url`.
    /// Used after the webview passes Cloudflare (step 6.4).
    pub fn store_cookie_str(&self, cookie: &str, url: &str) {
        if let Ok(parsed) = Url::parse(url) {
            self.jar.add_cookie_str(cookie, &parsed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::cookie::CookieStore;
    use std::sync::Arc;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    #[tokio::test]
    async fn same_host_is_one_at_a_time_and_250ms_apart() {
        let pacer = Arc::new(HostPacer::new(Duration::from_millis(PER_HOST_DELAY_MS)));
        let t0 = Instant::now();
        let g1 = pacer.enter("a.test").await;
        assert!(t0.elapsed() < Duration::from_millis(100));

        // Second enter on the same host must wait for the first guard.
        let p2 = {
            let pacer = pacer.clone();
            tokio::spawn(async move {
                let g = pacer.enter("a.test").await;
                (Instant::now(), g)
            })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(g1);
        let (t2, _g2) = p2.await.unwrap();
        let gap = t2.duration_since(t0);
        assert!(
            gap >= Duration::from_millis(PER_HOST_DELAY_MS - 10),
            "gap was {gap:?}"
        );
    }

    #[tokio::test]
    async fn different_hosts_run_in_parallel() {
        let pacer = Arc::new(HostPacer::new(Duration::from_millis(PER_HOST_DELAY_MS)));
        let t0 = Instant::now();
        let a = pacer.enter("a.test");
        let b = pacer.enter("b.test");
        let (_ga, _gb) = tokio::join!(a, b);
        assert!(t0.elapsed() < Duration::from_millis(PER_HOST_DELAY_MS));
    }

    /// Tiny one-shot HTTP server for the fetch test.
    fn spawn_server() -> (u16, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(1) {
                let mut s = stream.unwrap();
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let _ = tx.send(req);
                let body = "hello";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nSet-Cookie: sid=abc; Path=/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });
        (port, rx)
    }

    #[tokio::test]
    async fn get_sends_desktop_ua_and_stores_cookie() {
        let (port, rx) = spawn_server();
        let http = Http::new().unwrap();
        let url = format!("http://127.0.0.1:{port}/page/1/");
        let resp = http.get(&url, Some("https://fsiblog.dog/")).await.unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, "hello");

        let req = rx.recv().unwrap();
        let lower = req.to_lowercase();
        assert!(lower.starts_with("get /page/1/ http/1.1"));
        assert!(req.contains("Mozilla/5.0 (Windows NT 10.0; Win64; x64)"));
        assert!(lower.contains("referer: https://fsiblog.dog/"));

        // The cookie from Set-Cookie is in the shared jar for the next request.
        let parsed = Url::parse(&url).unwrap();
        let cookies = http.jar().cookies(&parsed).expect("cookie in jar");
        assert!(cookies.to_str().unwrap().contains("sid=abc"));
    }
}
