//! Standalone structured tracing initialization writing buffered rotating logs to `logs/daemon.log`.
use std::{
    fs::{File, OpenOptions},
    io::{self, BufWriter, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
const FLUSH_INTERVAL: Duration = Duration::from_millis(800);

struct RotatingState {
    path: PathBuf,
    backup: PathBuf,
    writer: Option<BufWriter<File>>,
    written: u64,
    last_flush: Instant,
}

impl RotatingState {
    fn open(path: PathBuf, backup: PathBuf) -> io::Result<Self> {
        let written = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if written > MAX_LOG_BYTES {
            let _ = std::fs::remove_file(&backup);
            let _ = std::fs::rename(&path, &backup);
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let actual_len = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            path,
            backup,
            writer: Some(BufWriter::with_capacity(8 * 1024, file)),
            written: actual_len,
            last_flush: Instant::now()
                .checked_sub(FLUSH_INTERVAL)
                .unwrap_or_else(Instant::now),
        })
    }

    fn rotate_if_needed(&mut self) {
        if self.written <= MAX_LOG_BYTES {
            return;
        }
        // Flush and explicitly drop the open file handle before renaming (required on Windows!).
        if let Some(mut w) = self.writer.take() {
            let _ = w.flush();
        }
        let _ = std::fs::remove_file(&self.backup);
        let _ = std::fs::rename(&self.path, &self.backup);
        if let Ok(file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            self.writer = Some(BufWriter::with_capacity(8 * 1024, file));
            self.written = 0;
        }
    }
}

#[derive(Clone)]
struct FileMakeWriter(Arc<Mutex<RotatingState>>);

struct FileGuard<'a>(&'a Mutex<RotatingState>);

impl Write for FileGuard<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let should_flush = buf
            .windows(5)
            .any(|w| w == b"ERROR" || w == b"WARN " || w == b"INFO ");
        let buf_len = if let Some(w) = st.writer.as_mut() {
            let _ = w.write_all(buf);
            Some(w.buffer().len())
        } else {
            None
        };
        if let Some(bl) = buf_len {
            st.written = st.written.saturating_add(buf.len() as u64);
            if st.written > MAX_LOG_BYTES {
                st.rotate_if_needed();
                st.last_flush = Instant::now();
            } else if st.last_flush.elapsed() >= FLUSH_INTERVAL || bl >= 4096 || should_flush {
                if let Some(w) = st.writer.as_mut() {
                    let _ = w.flush();
                }
                st.last_flush = Instant::now();
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(w) = st.writer.as_mut() {
            let _ = w.flush();
        }
        st.last_flush = Instant::now();
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for FileMakeWriter {
    type Writer = FileGuard<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        FileGuard(&self.0)
    }
}

pub fn init_logging(level: &str) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(level));
    let log_dir = crate::paths::logs_dir();
    let _ = std::fs::create_dir_all(&log_dir);
    let log_path = log_dir.join("daemon.log");
    let backup_path = log_dir.join("daemon.log.1");

    if let Ok(state) = RotatingState::open(log_path, backup_path) {
        let writer = FileMakeWriter(Arc::new(Mutex::new(state)));
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(true)
            .with_ansi(false)
            .with_writer(writer)
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(true)
            .try_init();
    }
}
