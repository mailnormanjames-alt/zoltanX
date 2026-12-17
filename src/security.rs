//! App security helpers: startup password config (`security.json`), salted
//! iterated SHA-256 password hash, and secure file wipe (overwrite + delete,
//! never the OS Recycle Bin).

use std::fs::{self, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const SECURITY_FILE: &str = "security.json";
pub const HASH_ROUNDS: u32 = 100_000;

/// Password config stored in `<app data>/security.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SecurityConfig {
    pub salt: String,
    pub hash: String,
    pub iterations: u32,
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SECURITY_FILE)
}

pub fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
    0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
    0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
    0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
    0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
    0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
    0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
    0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];

/// SHA-256 of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut a = h[0];
        let mut b = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];
        let mut f = h[5];
        let mut g = h[6];
        let mut hh = h[7];
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for i in 0..8 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

/// Salted, iterated hash: `digest = sha256(salt || password)`, then
/// `digest = sha256(digest || password)` for the remaining rounds.
pub fn hash_password(password: &str, salt_hex: &str, iterations: u32) -> String {
    let salt = from_hex(salt_hex).unwrap_or_default();
    let mut buf = salt;
    buf.extend_from_slice(password.as_bytes());
    let mut digest = sha256(&buf);
    for _ in 1..iterations.max(1) {
        let mut next = Vec::with_capacity(32 + password.len());
        next.extend_from_slice(&digest);
        next.extend_from_slice(password.as_bytes());
        digest = sha256(&next);
    }
    to_hex(&digest)
}

pub fn new_salt_hex() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seed = format!("{nanos}:{}", std::process::id());
    to_hex(&sha256(seed.as_bytes())[..16])
}

pub fn create_config(password: &str) -> SecurityConfig {
    let salt = new_salt_hex();
    let hash = hash_password(password, &salt, HASH_ROUNDS);
    SecurityConfig {
        salt,
        hash,
        iterations: HASH_ROUNDS,
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

pub fn verify_password(cfg: &SecurityConfig, password: &str) -> bool {
    if cfg.salt.is_empty() || cfg.hash.is_empty() {
        return false;
    }
    let got = hash_password(password, &cfg.salt, cfg.iterations.max(1));
    constant_time_eq(got.as_bytes(), cfg.hash.as_bytes())
}

/// Load `security.json`. `Ok(None)` when the file does not exist; `Err` when
/// it exists but cannot be read or parsed (the UI fails closed).
pub fn load_config(path: &Path) -> Result<Option<SecurityConfig>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let cfg: SecurityConfig = serde_json::from_str(&raw)
        .map_err(|e| format!("invalid security.json: {e}"))?;
    if cfg.salt.is_empty() || cfg.hash.is_empty() {
        return Err("invalid security.json: empty salt or hash".into());
    }
    Ok(Some(cfg))
}

pub fn save_config(path: &Path, cfg: &SecurityConfig) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    let raw = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(path, raw).map_err(|e| format!("write {}: {e}", path.display()))
}

pub fn remove_config(path: &Path) -> Result<(), String> {
    if path.exists() {
        fs::remove_file(path).map_err(|e| format!("remove {}: {e}", path.display()))?;
    }
    Ok(())
}

/// Small deterministic PRNG for overwrite bytes (splitmix64).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// Overwrite a file with random bytes (3 passes), sync it, then unlink it.
/// `fs::remove_file` bypasses the OS Recycle Bin. Returns `Ok(true)` when a
/// file was wiped, `Ok(false)` when the path is not a file.
pub fn wipe_file(path: &Path) -> Result<bool, String> {
    if !path.is_file() {
        return Ok(false);
    }
    let len = fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > 0 {
        let mut f = OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        let mut rng = Rng::new(nanos ^ (len.rotate_left(17)) ^ std::process::id() as u64);
        let mut buf = vec![0u8; 64 * 1024];
        for _pass in 0..3 {
            f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
            let mut left = len;
            while left > 0 {
                let n = (left as usize).min(buf.len());
                for chunk in buf[..n].chunks_mut(8) {
                    let bytes = rng.next_u64().to_le_bytes();
                    let k = chunk.len();
                    chunk.copy_from_slice(&bytes[..k]);
                }
                f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                left -= n as u64;
            }
            f.sync_all().map_err(|e| e.to_string())?;
        }
    }
    fs::remove_file(path).map_err(|e| format!("remove {}: {e}", path.display()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            to_hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            to_hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn password_hash_round_trip_and_wrong_password() {
        let cfg = create_config("hunter2");
        assert_ne!(cfg.hash, "hunter2");
        assert_eq!(cfg.hash.len(), 64);
        assert!(verify_password(&cfg, "hunter2"));
        assert!(!verify_password(&cfg, "hunter3"));
        assert!(!verify_password(&cfg, ""));
        // A second config uses a new salt and hash.
        let cfg2 = create_config("hunter2");
        assert_ne!(cfg.salt, cfg2.salt);
        assert_ne!(cfg.hash, cfg2.hash);
    }

    #[test]
    fn config_saves_loads_and_fails_on_bad_json() {
        let dir = std::env::temp_dir().join(format!("zoltan-sec-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = config_path(&dir);
        assert_eq!(load_config(&path).unwrap(), None);

        let cfg = create_config("secret");
        save_config(&path, &cfg).unwrap();
        let loaded = load_config(&path).unwrap().unwrap();
        assert_eq!(loaded, cfg);
        assert!(verify_password(&loaded, "secret"));

        fs::write(&path, "not json").unwrap();
        assert!(load_config(&path).is_err());

        remove_config(&path).unwrap();
        assert_eq!(load_config(&path).unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wipe_file_overwrites_then_deletes_and_skips_missing() {
        let dir = std::env::temp_dir().join(format!("zoltan-sec-wipe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("clip.mp4");
        fs::write(&p, vec![0xAAu8; 200_000]).unwrap();
        assert!(wipe_file(&p).unwrap());
        assert!(!p.exists());
        assert!(!wipe_file(&p).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }
}
