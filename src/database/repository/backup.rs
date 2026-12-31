use std::error::Error;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Result};

static NEXT_BACKUP_TEMP: AtomicU64 = AtomicU64::new(0);

use super::QsoRepository;
use crate::database::migrations;
use crate::logging;

/// Directory (next to the database file) holding rotating snapshots.
pub(super) const SNAPSHOT_DIRECTORY: &str = "snapshots";
const SNAPSHOT_PREFIX: &str = "snapshot-";
const SNAPSHOT_SUFFIX: &str = ".sqlite3";

impl QsoRepository {
    /// Create a verified backup at `destination`, never overwriting.
    ///
    /// Publication works on filesystems without hard links (FAT/exFAT
    /// pendrives are the classic backup target): `hard_link` is tried first
    /// because it publishes atomically without overwriting; if the
    /// filesystem rejects it, the fallback copies into a destination created
    /// with `create_new`, which still refuses to overwrite an existing file.
    /// The copy fallback is not atomic — a crash mid-copy can leave a
    /// partial file under the final name — but it never replaces a file
    /// that was already there.
    ///
    /// The temporary file lives in the destination directory under an
    /// unpredictable name reserved with `create_new`, so a pre-planted
    /// symlink cannot redirect the backup. `VACUUM INTO` refuses to write
    /// to an existing file, so the reservation is removed immediately
    /// before the vacuum and the result is checked to be a regular file
    /// (not a symlink) before it is verified and published.
    ///
    /// Paths are never lossy-converted: the temporary path handed to
    /// `VACUUM INTO` must be valid UTF-8 (SQLite takes it as text), and a
    /// non-UTF-8 destination directory is rejected with a clear error
    /// instead of silently writing to a mangled name.
    pub fn backup_to(&self, destination: &Path) -> std::result::Result<(), Box<dyn Error>> {
        match fs::symlink_metadata(destination) {
            Ok(_) => return Err("backup destination already exists".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Box::new(error)),
        }
        let parent = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .ok_or("backup destination has no parent directory")?;
        if !parent.is_dir() {
            return Err("backup destination directory does not exist".into());
        }
        if destination.file_name().is_none() {
            return Err("backup destination has no file name".into());
        }

        let temporary = reserve_temporary_path(parent)?;
        let cleanup = TemporaryBackup::new(temporary);
        let temporary_text = cleanup.path().to_str().ok_or(
            "backup destination directory is not valid UTF-8; \
             choose a destination in a UTF-8 path",
        )?;
        // VACUUM INTO will not overwrite the reserved placeholder.
        fs::remove_file(cleanup.path())?;
        self.connection
            .execute("VACUUM INTO ?1", params![temporary_text])?;

        let metadata = fs::symlink_metadata(cleanup.path())?;
        if !metadata.file_type().is_file() {
            return Err("backup temporary file is not a regular file".into());
        }

        // No SQLITE_OPEN_URI: a raw path containing '?' or '#' must be
        // opened literally, never parsed as a URI naming another file.
        let backup = Connection::open_with_flags(cleanup.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        backup.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")?;
        verify_connection_integrity(&backup)?;
        migrations::validate_current_schema(&backup)?;
        drop(backup);

        // Best effort: FAT/exFAT have no POSIX permissions and reject
        // chmod; that must not abort an otherwise valid backup. On a
        // filesystem that supports modes the file ends up 0600.
        if let Err(error) = set_private_file_permissions(cleanup.path()) {
            logging::error(&format!(
                "could not restrict backup file permissions (continuing): {error}"
            ));
        }
        fs::OpenOptions::new()
            .read(true)
            .open(cleanup.path())?
            .sync_all()?;

        publish_without_overwriting(cleanup.path(), destination)?;

        // The backup is published from here on. Cleanup and directory-sync
        // failures are warnings, not errors: reporting failure for a backup
        // that exists would invite a confusing retry.
        if let Err(error) = cleanup.remove() {
            logging::error(&format!(
                "backup published but temporary file could not be removed: {error}"
            ));
        }
        if let Err(error) = sync_directory(parent) {
            logging::error(&format!(
                "backup published but directory could not be synced: {error}"
            ));
        }
        Ok(())
    }

    /// Take a rotating snapshot of this database into a `snapshots/`
    /// directory next to `database_path`, pruning older snapshots beyond
    /// `retention`. Returns `Ok(None)` when the newest existing snapshot is
    /// younger than `min_interval_seconds`, so frequent restarts do not
    /// push useful older snapshots out of the rotation.
    ///
    /// Only files matching the snapshot naming scheme are pruned; anything
    /// else in the directory (including symlinks) is left untouched.
    pub fn snapshot_rotating(
        &self,
        database_path: &Path,
        retention: usize,
        min_interval_seconds: u64,
    ) -> std::result::Result<Option<PathBuf>, Box<dyn Error>> {
        let directory = snapshot_directory(database_path)?;
        ensure_private_directory(&directory)?;

        let now = unix_seconds();
        let existing = list_snapshots(&directory)?;
        if let Some(newest) = existing.last() {
            if let Some(created) = snapshot_timestamp(newest) {
                if now.saturating_sub(created) < min_interval_seconds {
                    return Ok(None);
                }
            }
        }

        let name = format!(
            "{SNAPSHOT_PREFIX}{now:010}-{}-{:016x}{SNAPSHOT_SUFFIX}",
            std::process::id(),
            random_nonce()
        );
        let destination = directory.join(name);
        self.backup_to(&destination)?;
        prune_snapshots(&directory, retention.max(1))?;
        Ok(Some(destination))
    }

    /// Snapshot the live connection before a schema migration, without
    /// requiring the current schema (the whole point is capturing the
    /// pre-migration state). Integrity is verified; schema fingerprint
    /// validation happens in the migration itself.
    pub(super) fn snapshot_before_migration(
        connection: &Connection,
        database_path: &Path,
    ) -> std::result::Result<PathBuf, Box<dyn Error>> {
        let directory = snapshot_directory(database_path)?;
        ensure_private_directory(&directory)?;
        let name = format!(
            "{SNAPSHOT_PREFIX}{:010}-{}-{:016x}{SNAPSHOT_SUFFIX}",
            unix_seconds(),
            std::process::id(),
            random_nonce()
        );
        let destination = directory.join(name);
        let text = destination
            .to_str()
            .ok_or("database directory is not valid UTF-8; cannot snapshot before migration")?;
        connection.execute("VACUUM INTO ?1", params![text])?;
        let check = Connection::open_with_flags(&destination, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        check.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")?;
        verify_connection_integrity(&check)?;
        drop(check);
        if let Err(error) = set_private_file_permissions(&destination) {
            logging::error(&format!(
                "could not restrict pre-migration snapshot permissions (continuing): {error}"
            ));
        }
        prune_snapshots(&directory, 5)?;
        Ok(destination)
    }

    /// Count QSOs in a database file opened strictly read-only, without
    /// modifying it (no URI interpretation, no schema trust, query-only).
    /// Used to show what a chosen backup contains before restoring it.
    pub fn count_qsos_readonly(path: &Path) -> std::result::Result<u64, Box<dyn Error>> {
        let metadata = fs::symlink_metadata(path)
            .map_err(|error| format!("backup file cannot be read: {error}"))?;
        if !metadata.file_type().is_file() {
            return Err("backup path is not a regular file".into());
        }
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        connection.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")?;
        let count: i64 = connection.query_row("SELECT COUNT(*) FROM qsos", [], |row| row.get(0))?;
        u64::try_from(count).map_err(|_| "backup QSO count is negative".into())
    }
}

/// Directory holding rotating snapshots for `database_path`.
pub(super) fn snapshot_directory(
    database_path: &Path,
) -> std::result::Result<PathBuf, Box<dyn Error>> {
    let parent = database_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or("database path has no parent directory")?;
    Ok(parent.join(SNAPSHOT_DIRECTORY))
}

/// Existing snapshot files in `directory`, oldest first (the embedded
/// zero-padded epoch timestamp makes name order chronological).
pub(super) fn list_snapshots(
    directory: &Path,
) -> std::result::Result<Vec<PathBuf>, Box<dyn Error>> {
    let mut snapshots = Vec::new();
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(snapshots),
        Err(error) => return Err(Box::new(error)),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if snapshot_timestamp(Path::new(name)).is_none() {
            continue;
        }
        // Never follow or prune a symlink planted in the snapshot directory.
        if entry.file_type().is_ok_and(|kind| kind.is_file()) {
            snapshots.push(entry.path());
        }
    }
    snapshots.sort();
    Ok(snapshots)
}

fn snapshot_timestamp(path: &Path) -> Option<u64> {
    let name = path.file_name()?.to_str()?;
    let rest = name
        .strip_prefix(SNAPSHOT_PREFIX)?
        .strip_suffix(SNAPSHOT_SUFFIX)?;
    let (timestamp, _) = rest.split_once('-')?;
    if timestamp.len() != 10 || !timestamp.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    timestamp.parse().ok()
}

fn prune_snapshots(directory: &Path, retention: usize) -> std::result::Result<(), Box<dyn Error>> {
    let snapshots = list_snapshots(directory)?;
    let excess = snapshots.len().saturating_sub(retention);
    for stale in &snapshots[..excess] {
        // A snapshot that cannot be removed is a warning: the new snapshot
        // already exists and is valid.
        if let Err(error) = fs::remove_file(stale) {
            logging::error(&format!(
                "could not prune old snapshot {}: {error}",
                stale.display()
            ));
        }
    }
    Ok(())
}

/// Create `directory` if needed and restrict it to the owner (0700) where
/// the filesystem supports modes. A symlink in place of the directory is
/// refused: snapshots must not be redirected elsewhere.
pub(super) fn ensure_private_directory(
    directory: &Path,
) -> std::result::Result<(), Box<dyn Error>> {
    match fs::symlink_metadata(directory) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(format!(
                    "refusing to use symlinked directory {}",
                    directory.display()
                )
                .into());
            }
            if !metadata.is_dir() {
                return Err(format!("{} is not a directory", directory.display()).into());
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(directory)?;
        }
        Err(error) => return Err(Box::new(error)),
    }
    restrict_directory_permissions(directory);
    Ok(())
}

#[cfg(unix)]
fn restrict_directory_permissions(directory: &Path) {
    use std::os::unix::fs::PermissionsExt;

    if let Err(error) = fs::set_permissions(directory, fs::Permissions::from_mode(0o700)) {
        logging::error(&format!(
            "could not restrict directory {} to 0700 (continuing): {error}",
            directory.display()
        ));
    }
}

#[cfg(not(unix))]
fn restrict_directory_permissions(_directory: &Path) {}

/// Publish `temporary` as `destination` without overwriting anything.
/// Hard link first (atomic, no overwrite); copy with `create_new` as the
/// FAT/exFAT fallback (still no overwrite, not atomic).
fn publish_without_overwriting(
    temporary: &Path,
    destination: &Path,
) -> std::result::Result<(), Box<dyn Error>> {
    match fs::hard_link(temporary, destination) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err("backup destination already exists".into())
        }
        Err(link_error) => {
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut output = match options.open(destination) {
                Ok(output) => output,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    return Err("backup destination already exists".into());
                }
                Err(error) => {
                    return Err(format!(
                        "could not publish backup (hard link failed: {link_error}; \
                         copy failed: {error})"
                    )
                    .into());
                }
            };
            let copied = (|| -> std::io::Result<()> {
                let mut input = fs::File::open(temporary)?;
                std::io::copy(&mut input, &mut output)?;
                output.sync_all()
            })();
            if let Err(error) = copied {
                drop(output);
                let _ = fs::remove_file(destination);
                return Err(format!("could not copy backup to destination: {error}").into());
            }
            Ok(())
        }
    }
}

struct TemporaryBackup {
    path: PathBuf,
}

impl TemporaryBackup {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn remove(mut self) -> std::io::Result<()> {
        fs::remove_file(&self.path)?;
        self.path.clear();
        Ok(())
    }
}

impl Drop for TemporaryBackup {
    fn drop(&mut self) {
        if !self.path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Reserve an unpredictable temporary name in `parent` with `create_new`
/// (0600 on Unix), so no pre-planted file or symlink can claim it first.
fn reserve_temporary_path(parent: &Path) -> std::result::Result<PathBuf, Box<dyn Error>> {
    for _ in 0..100 {
        let nonce = NEXT_BACKUP_TEMP.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            ".dhrl-backup-{}-{}-{}-{:016x}.tmp",
            std::process::id(),
            unix_nanos(),
            nonce,
            random_nonce()
        ));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&candidate) {
            Ok(file) => {
                drop(file);
                return Ok(candidate);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(Box::new(error)),
        }
    }
    Err("could not allocate a temporary backup path".into())
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

/// Best-effort unpredictable nonce without a new dependency: kernel
/// randomness where available, time/pid/counter mixing otherwise.
fn random_nonce() -> u64 {
    let mut bytes = [0u8; 8];
    if let Ok(mut urandom) = fs::File::open("/dev/urandom") {
        if urandom.read_exact(&mut bytes).is_ok() {
            return u64::from_le_bytes(bytes);
        }
    }
    let counter = NEXT_BACKUP_TEMP.fetch_add(1, Ordering::Relaxed);
    let mut value = (unix_nanos() as u64)
        ^ (u64::from(std::process::id()) << 32)
        ^ counter.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    // splitmix64 finalizer
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> std::io::Result<()> {
    fs::File::open(path)?.sync_all()
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(unix)]
pub(super) fn set_private_file_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let mut permissions = std::fs::metadata(path)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?
        .permissions();
    permissions.set_mode(0o600);
    std::fs::set_permissions(path, permissions)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

#[cfg(not(unix))]
pub(super) fn set_private_file_permissions(_path: &Path) -> Result<()> {
    Ok(())
}

pub(super) fn verify_connection_integrity(connection: &Connection) -> Result<()> {
    let quick_check: String = connection.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if quick_check != "ok" {
        return Err(rusqlite::Error::InvalidParameterName(format!(
            "database integrity check failed: {quick_check}"
        )));
    }

    let foreign_key_violation: Option<String> = connection
        .query_row(
            "SELECT printf('%s row %s references %s', \"table\", rowid, parent) FROM pragma_foreign_key_check LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(violation) = foreign_key_violation {
        return Err(rusqlite::Error::InvalidParameterName(format!(
            "database foreign key check failed: {violation}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary_directory(label: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "dhrl-backup-{label}-{}-{:016x}",
            std::process::id(),
            random_nonce()
        ));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn publish_fallback_copy_never_overwrites() {
        // Simulate the FAT path by exercising the copy branch directly:
        // destination already exists, so create_new must refuse.
        let directory = temporary_directory("publish");
        let temporary = directory.join("temp.sqlite3");
        let destination = directory.join("backup.sqlite3");
        fs::write(&temporary, b"new").unwrap();
        fs::write(&destination, b"original").unwrap();

        let error = publish_without_overwriting(&temporary, &destination).unwrap_err();
        assert!(error.to_string().contains("already exists"));
        assert_eq!(fs::read(&destination).unwrap(), b"original");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn snapshot_names_round_trip_and_foreign_files_are_ignored() {
        let directory = temporary_directory("snapshots");
        for name in [
            "snapshot-1700000000-1-0000000000000001.sqlite3",
            "snapshot-1700000100-1-0000000000000002.sqlite3",
            "notes.txt",
            "snapshot-not-a-date.sqlite3",
        ] {
            fs::write(directory.join(name), b"x").unwrap();
        }
        let snapshots = list_snapshots(&directory).unwrap();
        assert_eq!(snapshots.len(), 2);
        assert_eq!(snapshot_timestamp(&snapshots[0]), Some(1_700_000_000));

        prune_snapshots(&directory, 1).unwrap();
        let remaining = list_snapshots(&directory).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(snapshot_timestamp(&remaining[0]), Some(1_700_000_100));
        assert!(directory.join("notes.txt").exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn private_directory_refuses_symlink_and_restricts_mode() {
        use std::os::unix::fs::PermissionsExt;

        let directory = temporary_directory("private-dir");
        let real = directory.join("real");
        let link = directory.join("link");
        fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        assert!(ensure_private_directory(&link).is_err());
        let fresh = directory.join("fresh");
        ensure_private_directory(&fresh).unwrap();
        assert_eq!(
            fs::metadata(&fresh).unwrap().permissions().mode() & 0o777,
            0o700
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn readonly_count_rejects_missing_and_non_regular_files() {
        let directory = temporary_directory("readonly");
        assert!(QsoRepository::count_qsos_readonly(&directory.join("missing.sqlite3")).is_err());
        assert!(QsoRepository::count_qsos_readonly(&directory).is_err());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn backup_destination_with_uri_characters_is_a_literal_path() {
        // Regression: verification used SQLITE_OPEN_URI, so '?'/'#' in the
        // destination were parsed as URI syntax naming another file.
        let directory = temporary_directory("uri-chars");
        let repository = QsoRepository::in_memory().unwrap();
        let destination = directory.join("backup?mode=ro#fragment.sqlite3");
        repository.backup_to(&destination).unwrap();
        assert!(destination.is_file());
        assert_eq!(QsoRepository::count_qsos_readonly(&destination).unwrap(), 0);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn rotating_snapshot_prunes_to_retention_and_respects_min_interval() {
        let directory = temporary_directory("rotation");
        let database = directory.join("logbook.sqlite3");
        let repository = QsoRepository::open(&database).unwrap();

        let first = repository.snapshot_rotating(&database, 2, 0).unwrap();
        assert!(first.is_some());
        // A fresh snapshot inside the minimum interval is skipped.
        assert!(repository
            .snapshot_rotating(&database, 2, 3600)
            .unwrap()
            .is_none());
        repository.snapshot_rotating(&database, 2, 0).unwrap();
        repository.snapshot_rotating(&database, 2, 0).unwrap();

        let snapshots = list_snapshots(&directory.join(SNAPSHOT_DIRECTORY)).unwrap();
        assert_eq!(snapshots.len(), 2);
        drop(repository);
        fs::remove_dir_all(directory).unwrap();
    }
}
