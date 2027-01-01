//! Minimal operational logging: stderr plus an optional log file.
//!
//! The file matters when the application is launched from a desktop icon:
//! stderr goes nowhere there, so a startup failure used to leave no trace
//! at all (audit finding 38, aggravating finding 17). `init_file_log` is
//! called once the application data directory is known; before that (and
//! if it fails) logging is stderr-only, exactly as before.
//!
//! Verbosity is controlled by the `DHRL_LOG_LEVEL` environment variable
//! (`error`, `warn`, `info` or `debug`, case-insensitive; default `info`).
//! The file rotates by size: at [`MAX_LOG_BYTES`] it is renamed to
//! `<name>.1` (replacing the previous rotation) and a fresh file starts,
//! so at most about twice the cap is kept on disk.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Name of the log file inside the application data directory.
pub const LOG_FILE_NAME: &str = "application.log";
/// Size cap for the log file before it rotates to `application.log.1`.
pub const MAX_LOG_BYTES: u64 = 1024 * 1024;
/// Environment variable selecting the minimum level that is logged.
pub const LOG_LEVEL_ENV: &str = "DHRL_LOG_LEVEL";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
}

impl Level {
    fn label(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
            Level::Debug => "DEBUG",
        }
    }

    /// Parse a level name; `None` for anything unrecognized.
    pub fn parse(value: &str) -> Option<Level> {
        match value.trim().to_ascii_lowercase().as_str() {
            "error" => Some(Level::Error),
            "warn" | "warning" => Some(Level::Warn),
            "info" => Some(Level::Info),
            "debug" => Some(Level::Debug),
            _ => None,
        }
    }

    fn from_env() -> Level {
        match std::env::var(LOG_LEVEL_ENV) {
            Ok(value) => Level::parse(&value).unwrap_or(Level::Info),
            Err(_) => Level::Info,
        }
    }
}

struct FileLog {
    path: PathBuf,
    file: File,
    size: u64,
    max_bytes: u64,
}

impl FileLog {
    fn open(path: PathBuf, max_bytes: u64) -> std::io::Result<FileLog> {
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // The log can contain filesystem paths; keep it owner-only.
            // `mode` only applies on creation, so also fix up an existing
            // file below.
            options.mode(0o600);
        }
        let file = options.open(&path)?;
        restrict_permissions(&file);
        let size = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        let mut log = FileLog {
            path,
            file,
            size,
            max_bytes,
        };
        if log.size >= log.max_bytes {
            // Best effort: if rotation fails, keep appending rather than
            // losing file logging entirely.
            let _ = log.rotate();
        }
        Ok(log)
    }

    fn rotated_path(&self) -> PathBuf {
        let mut name = self.path.as_os_str().to_owned();
        name.push(".1");
        PathBuf::from(name)
    }

    /// Rename the current file to `<name>.1` (replacing any previous
    /// rotation) and start a fresh one. The old handle is dropped by
    /// reopening, so no writer keeps appending to the rotated file.
    fn rotate(&mut self) -> std::io::Result<()> {
        let rotated = self.rotated_path();
        // On Unix rename replaces the destination; remove first so the
        // same code also works where it does not.
        let _ = fs::remove_file(&rotated);
        fs::rename(&self.path, &rotated)?;
        let reopened = FileLog::open_fresh(self.path.clone(), self.max_bytes)?;
        *self = reopened;
        Ok(())
    }

    fn open_fresh(path: PathBuf, max_bytes: u64) -> std::io::Result<FileLog> {
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path)?;
        restrict_permissions(&file);
        let size = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        Ok(FileLog {
            path,
            file,
            size,
            max_bytes,
        })
    }

    fn write_line(&mut self, line: &str) {
        // Rotate before writing so a single line never has to be split;
        // a line larger than the cap is still written whole.
        if self.size >= self.max_bytes && self.rotate().is_err() {
            // Rotation failure must not lose the message or crash the
            // caller: keep appending to the current file.
        }
        if self.file.write_all(line.as_bytes()).is_ok() {
            self.size = self
                .size
                .saturating_add(u64::try_from(line.len()).unwrap_or(u64::MAX));
        }
    }
}

#[cfg(unix)]
fn restrict_permissions(file: &File) {
    use std::os::unix::fs::PermissionsExt;
    let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_file: &File) {}

struct Logger {
    minimum: Level,
    file: Option<FileLog>,
}

fn logger() -> &'static Mutex<Logger> {
    static LOGGER: OnceLock<Mutex<Logger>> = OnceLock::new();
    LOGGER.get_or_init(|| {
        Mutex::new(Logger {
            minimum: Level::from_env(),
            file: None,
        })
    })
}

/// Start mirroring log lines to `application.log` inside `directory`
/// (the application data directory). Idempotent: a second call keeps the
/// first file. Returns the log file path so startup errors can point the
/// user at it. Failure is not fatal to the application; the caller logs
/// it and continues with stderr only.
pub fn init_file_log(directory: &Path) -> std::io::Result<PathBuf> {
    let path = directory.join(LOG_FILE_NAME);
    let mut guard = logger().lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(existing) = &guard.file {
        return Ok(existing.path.clone());
    }
    let file = FileLog::open(path.clone(), MAX_LOG_BYTES)?;
    guard.file = Some(file);
    Ok(path)
}

/// Path of the log file, if file logging was initialized.
pub fn log_file_path() -> Option<PathBuf> {
    let guard = logger().lock().unwrap_or_else(|poison| poison.into_inner());
    guard.file.as_ref().map(|file| file.path.clone())
}

pub fn error(message: &str) {
    write(Level::Error, message);
}

pub fn warn(message: &str) {
    write(Level::Warn, message);
}

pub fn info(message: &str) {
    write(Level::Info, message);
}

pub fn debug(message: &str) {
    write(Level::Debug, message);
}

fn write(level: Level, message: &str) {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    // One physical line per message: embedded newlines (e.g. from a
    // path or an OS error) would otherwise forge extra log entries.
    let sanitized: String = message
        .chars()
        .map(|character| {
            if character == '\n' || character == '\r' {
                ' '
            } else {
                character
            }
        })
        .collect();
    let line = format!("{timestamp} {} {sanitized}\n", level.label());

    let mut guard = logger().lock().unwrap_or_else(|poison| poison.into_inner());
    if level > guard.minimum {
        return;
    }
    eprint!("{line}");
    if let Some(file) = &mut guard.file {
        file.write_line(&line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary_directory(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "dhrl-logging-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn parses_levels_case_insensitively_and_rejects_unknown() {
        assert_eq!(Level::parse("error"), Some(Level::Error));
        assert_eq!(Level::parse(" WARN "), Some(Level::Warn));
        assert_eq!(Level::parse("warning"), Some(Level::Warn));
        assert_eq!(Level::parse("Info"), Some(Level::Info));
        assert_eq!(Level::parse("debug"), Some(Level::Debug));
        assert_eq!(Level::parse("trace"), None);
        assert_eq!(Level::parse(""), None);
        // Ordering is what the minimum-level filter relies on.
        assert!(Level::Error < Level::Warn);
        assert!(Level::Warn < Level::Info);
        assert!(Level::Info < Level::Debug);
    }

    #[test]
    fn logger_accepts_operational_messages() {
        info("test startup");
        warn("test warning");
        error("test error");
        debug("test debug");
    }

    #[test]
    fn file_log_appends_and_rotates_by_size_keeping_one_backup() {
        let directory = temporary_directory("rotate");
        let path = directory.join(LOG_FILE_NAME);
        // Small cap so the test does not write a megabyte.
        let mut log = FileLog::open(path.clone(), 64).unwrap();
        log.write_line("first line that is long enough to matter here\n");
        log.write_line("second line pushes the file over the cap now\n");
        // The second write happened before rotation (size checked first);
        // the next write must rotate the oversized file away.
        log.write_line("third line starts the fresh file\n");
        drop(log);

        let rotated = fs::read_to_string(directory.join("application.log.1")).unwrap();
        assert!(rotated.contains("first line"), "{rotated}");
        assert!(rotated.contains("second line"), "{rotated}");
        let current = fs::read_to_string(&path).unwrap();
        assert!(current.contains("third line"), "{current}");
        assert!(!current.contains("first line"), "{current}");

        // Rotating again replaces the previous backup instead of piling up.
        let mut log = FileLog::open(path.clone(), 8).unwrap();
        log.write_line("fourth\n");
        log.write_line("fifth\n");
        drop(log);
        let rotated = fs::read_to_string(directory.join("application.log.1")).unwrap();
        assert!(rotated.contains("third line"), "{rotated}");
        assert!(!rotated.contains("first line"), "{rotated}");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn oversized_existing_log_rotates_on_open() {
        let directory = temporary_directory("oversized");
        let path = directory.join(LOG_FILE_NAME);
        fs::write(&path, "x".repeat(128)).unwrap();
        let mut log = FileLog::open(path.clone(), 64).unwrap();
        log.write_line("fresh\n");
        drop(log);
        assert_eq!(
            fs::read_to_string(directory.join("application.log.1"))
                .unwrap()
                .len(),
            128
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "fresh\n");
        fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn log_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let directory = temporary_directory("mode");
        let path = directory.join(LOG_FILE_NAME);
        let log = FileLog::open(path.clone(), MAX_LOG_BYTES).unwrap();
        drop(log);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        fs::remove_dir_all(directory).unwrap();
    }
}
