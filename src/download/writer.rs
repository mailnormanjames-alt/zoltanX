//! `.part` writer (step 4.1): create, append, atomic rename, delete on
//! cancel/fail. No download code runs before this writer exists.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::error::Result;

/// Final path with `.part` appended: `clip.mp4` -> `clip.mp4.part`.
pub fn part_path(final_path: &Path) -> PathBuf {
    let mut s = final_path.as_os_str().to_os_string();
    s.push(".part");
    PathBuf::from(s)
}

/// Create the parent folder and touch the `.part` file. Returns its path.
pub fn create_part(final_path: &Path) -> Result<PathBuf> {
    if let Some(dir) = final_path.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir)?;
        }
    }
    let part = part_path(final_path);
    OpenOptions::new().create(true).append(true).open(&part)?;
    Ok(part)
}

/// Length of an existing `.part`, or 0 when there is none.
pub fn part_len(final_path: &Path) -> u64 {
    fs::metadata(part_path(final_path))
        .map(|m| m.len())
        .unwrap_or(0)
}

/// Atomic rename of `.part` to the final name. Fails when there is no part.
pub fn finish_part(final_path: &Path) -> Result<PathBuf> {
    let part = part_path(final_path);
    if !part.is_file() {
        return Err(crate::error::ZError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no part file at {}", part.display()),
        )));
    }
    if let Some(dir) = final_path.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir)?;
        }
    }
    fs::rename(&part, final_path)?;
    Ok(final_path.to_path_buf())
}

/// Delete the `.part` file when present. Missing file is fine.
pub fn delete_part(final_path: &Path) {
    let _ = fs::remove_file(part_path(final_path));
}

/// Append handle for the `.part` file (used by native fetch downloads).
#[allow(dead_code)] // used by the native fetch download path (Phase 7)
pub struct PartFile {
    final_path: PathBuf,
    part_path: PathBuf,
    file: File,
    bytes_written: u64,
}

#[allow(dead_code)] // used by the native fetch download path (Phase 7)
impl PartFile {
    /// Open (or create) the `.part` in append mode. An existing part resumes
    /// from its current length.
    pub fn create(final_path: &Path) -> Result<Self> {
        let part_path = create_part(final_path)?;
        let file = OpenOptions::new().create(true).append(true).open(&part_path)?;
        let bytes_written = file.metadata()?.len();
        Ok(Self {
            final_path: final_path.to_path_buf(),
            part_path,
            file,
            bytes_written,
        })
    }

    pub fn part_path(&self) -> &Path {
        &self.part_path
    }

    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    pub fn write_all(&mut self, buf: &[u8]) -> Result<()> {
        self.file.write_all(buf)?;
        self.bytes_written += buf.len() as u64;
        Ok(())
    }

    pub fn sync(&mut self) -> Result<()> {
        self.file.flush()?;
        self.file.sync_data()?;
        Ok(())
    }

    /// Sync and rename the part to the final path.
    pub fn finish(mut self) -> Result<PathBuf> {
        self.sync()?;
        drop(self.file);
        finish_part(&self.final_path)
    }

    /// Delete the part and drop the handle.
    pub fn abort(self) {
        drop(self.file);
        delete_part(&self.final_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zoltan-writer-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn writes_appends_and_renames() {
        let dir = temp_dir("rename");
        let final_path = dir.join("sub").join("clip.mp4");
        assert_eq!(part_path(&final_path), dir.join("sub").join("clip.mp4.part"));

        let mut w = PartFile::create(&final_path).unwrap();
        w.write_all(b"hello ").unwrap();
        w.sync().unwrap();
        assert!(part_path(&final_path).is_file());
        assert!(!final_path.exists());
        drop(w);

        // Resume: a second writer appends after the existing bytes.
        let mut w = PartFile::create(&final_path).unwrap();
        assert_eq!(w.bytes_written(), 6);
        w.write_all(b"world").unwrap();
        let out = w.finish().unwrap();
        assert_eq!(out, final_path);
        assert!(!part_path(&final_path).exists());
        assert_eq!(fs::read(&final_path).unwrap(), b"hello world");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn abort_deletes_part() {
        let dir = temp_dir("abort");
        let final_path = dir.join("clip.mp4");
        let mut w = PartFile::create(&final_path).unwrap();
        w.write_all(b"partial").unwrap();
        w.abort();
        assert!(!part_path(&final_path).exists());
        assert!(!final_path.exists());
        assert_eq!(part_len(&final_path), 0);
        delete_part(&final_path); // missing is fine
        assert!(finish_part(&final_path).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
