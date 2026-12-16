use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::EnvFilter;

use crate::error::Result;

const FILE_NAME: &str = "zoltan.log";

pub fn log_path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE_NAME)
}

/// Start logging to `<data_dir>/zoltan.log` and install the panic hook.
pub fn init(data_dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(data_dir)?;
    let path = log_path(data_dir);
    let file = OpenOptions::new().create(true).append(true).open(&path)?;

    let writer = FileWriter(Arc::new(Mutex::new(file)));
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("zoltan_lib=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(writer)
        .init();

    install_panic_hook(path.clone());
    Ok(path)
}

#[derive(Clone)]
struct FileWriter(Arc<Mutex<File>>);

impl Write for FileWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut file = self
            .0
            .lock()
            .map_err(|_| io::Error::new(io::ErrorKind::Other, "log lock poisoned"))?;
        file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut file = self
            .0
            .lock()
            .map_err(|_| io::Error::new(io::ErrorKind::Other, "log lock poisoned"))?;
        file.flush()
    }
}

impl<'a> MakeWriter<'a> for FileWriter {
    type Writer = FileWriter;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Format a panic as one log line.
fn panic_line(info: &PanicHookInfo<'_>) -> String {
    let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    };
    match info.location() {
        Some(loc) => format!(
            "panic at {}:{}:{}: {msg}",
            loc.file(),
            loc.line(),
            loc.column()
        ),
        None => format!("panic: {msg}"),
    }
}

/// Write panics to the log file and print the log path to stderr.
pub fn install_panic_hook(path: PathBuf) {
    std::panic::set_hook(Box::new(move |info| {
        let line = panic_line(info);
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        }
        eprintln!("{line}");
        eprintln!("ZOLTAN crashed. Log file: {}", path.display());
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_writes_log_file_and_panic_hook_appends_path_line() {
        let dir = std::env::temp_dir().join(format!("zoltan-log-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let path = init(&dir).unwrap();
        assert_eq!(path, dir.join(FILE_NAME));
        tracing::info!(answer = 42, "hello log");
        // A panic in a caught closure goes through the hook.
        let caught = std::panic::catch_unwind(|| panic!("boom for the test"));
        assert!(caught.is_err());

        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("hello log"), "log text: {text}");
        assert!(text.contains("answer=42"), "log text: {text}");
        assert!(text.contains("panic at"), "log text: {text}");
        assert!(text.contains("boom for the test"), "log text: {text}");

        let _ = fs::remove_dir_all(&dir);
    }
}
