use super::worker::{already_running_status, is_cancellation, JobKind, Worker};
use super::*;

/// Rotating snapshots kept next to the database.
pub(crate) const SNAPSHOT_RETENTION: usize = 5;
/// A startup snapshot is skipped when the newest one is younger than this,
/// so frequent restarts do not flush older snapshots out of the rotation.
pub(crate) const SNAPSHOT_MIN_INTERVAL_SECONDS: u64 = 6 * 60 * 60;

/// Take the automatic rotating snapshot (startup). Failure is returned so
/// the caller can warn without blocking startup.
pub(crate) fn take_rotating_snapshot(
    repository: &QsoRepository,
    database_path: &Path,
) -> Result<Option<PathBuf>, Box<dyn Error>> {
    repository.snapshot_rotating(
        database_path,
        SNAPSHOT_RETENTION,
        SNAPSHOT_MIN_INTERVAL_SECONDS,
    )
}

/// Backup/health/verify/restore handlers. The heavy work runs on the
/// background worker (finding 16) with a repository connection opened
/// inside the worker from `database_path`; file dialogs and the restore
/// confirmation stay on the UI thread, between worker phases.
pub(crate) fn connect_backup_handler(ui: &MainWindow, database_path: PathBuf, worker: &Worker) {
    // --- Create backup -------------------------------------------------
    let weak_ui = ui.as_weak();
    let backup_worker = worker.clone();
    let backup_database_path = database_path.clone();
    ui.on_backup_database(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let destination = match required_backup_path(ui.get_backup_path_text().as_str()) {
            Ok(path) => path.to_path_buf(),
            Err(error) => {
                set_status(
                    &ui,
                    actionable_error("Could not create backup", error.as_ref()),
                    STATUS_ERROR,
                );
                return;
            }
        };
        let database_path = backup_database_path.clone();
        // `backup_to` (VACUUM INTO + verify + publish) is monolithic:
        // cancellation is honored before it starts, never mid-publish,
        // and a created backup always reports its real outcome.
        let started = backup_worker.spawn(
            &ui,
            JobKind::Backup,
            "Database backup",
            move |token| {
                let result = (|| -> Result<(), Box<dyn Error>> {
                    token.check()?;
                    let repository = QsoRepository::open(&database_path)?;
                    token.check()?;
                    repository.backup_to(&destination)?;
                    logging::info("database backup completed");
                    Ok(())
                })();
                result.map_err(|error| {
                    if is_cancellation(error.as_ref()) {
                        BackupFailure::Cancelled
                    } else {
                        logging::error(&format!("database backup failed: {error}"));
                        BackupFailure::Failed(actionable_error(
                            "Could not create backup",
                            error.as_ref(),
                        ))
                    }
                })
            },
            move |ui, result| match result {
                Ok(()) => set_status(ui, "Database backup created", STATUS_SUCCESS),
                Err(BackupFailure::Cancelled) => set_status(
                    ui,
                    "Database backup cancelled; no backup was created",
                    STATUS_INFO,
                ),
                Err(BackupFailure::Failed(message)) => set_status(ui, message, STATUS_ERROR),
            },
        );
        if started {
            set_status(&ui, "Creating database backup…", STATUS_INFO);
        } else {
            already_running_status(&ui, &backup_worker);
        }
    });

    // --- Data health ---------------------------------------------------
    let weak_ui = ui.as_weak();
    let health_worker = worker.clone();
    let health_database_path = database_path.clone();
    ui.on_check_data_health(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let database_path = health_database_path.clone();
        // `inspect_database` is a monolithic read-only check; cancelling
        // mid-check discards the completed report instead of showing it.
        let started = health_worker.spawn(
            &ui,
            JobKind::Health,
            "Data health check",
            move |_token| {
                let report = inspect_database(&database_path);
                logging::info(&format!("data health check completed: {:?}", report.status));
                report
            },
            move |ui, report| {
                present_health_report(ui, "Active logbook health", &report, "");
            },
        );
        if started {
            set_status(&ui, "Checking data health…", STATUS_INFO);
        } else {
            already_running_status(&ui, &health_worker);
        }
    });

    // --- Verify backup -------------------------------------------------
    let weak_ui = ui.as_weak();
    let verify_worker = worker.clone();
    ui.on_verify_backup(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        if verify_worker.is_busy() {
            already_running_status(&ui, &verify_worker);
            return;
        }
        let Some(path) = FileDialog::new()
            .set_title("Select a database backup to verify")
            .add_filter("SQLite database", &["sqlite3", "sqlite", "db"])
            .pick_file()
        else {
            return;
        };
        // Read-only preview: health inspection plus a QSO count taken
        // from a strictly read-only connection. The chosen file is not
        // modified.
        let started = verify_worker.spawn(
            &ui,
            JobKind::VerifyBackup,
            "Backup verification",
            move |_token| {
                let preview = preview_backup(&path);
                logging::info(&format!(
                    "backup verification completed: {:?}",
                    preview.report.status
                ));
                preview
            },
            move |ui, preview| {
                present_health_report(
                    ui,
                    "Backup verification",
                    &preview.report,
                    &preview.describe(),
                );
            },
        );
        if started {
            set_status(&ui, "Verifying backup…", STATUS_INFO);
        } else {
            already_running_status(&ui, &verify_worker);
        }
    });

    // --- Restore backup ------------------------------------------------
    let weak_ui = ui.as_weak();
    let restore_worker = worker.clone();
    ui.on_restore_backup(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        if restore_worker.is_busy() {
            already_running_status(&ui, &restore_worker);
            return;
        }
        let Some(path) = FileDialog::new()
            .set_title("Select a database backup to restore")
            .add_filter("SQLite database", &["sqlite3", "sqlite", "db"])
            .pick_file()
        else {
            return;
        };
        // Phase 1 (worker): read-only verification of the chosen file.
        // Phase 2 (worker, after the UI-thread confirmation below): the
        // restore itself. Cancellation is honored between phases and
        // before the restore starts; once `restore_backup` is swapping
        // files it runs to completion and reports its real outcome.
        let worker = restore_worker.clone();
        let database_path = database_path.clone();
        let chosen = path.clone();
        let started = restore_worker.spawn(
            &ui,
            JobKind::RestorePreview,
            "Backup verification",
            move |_token| preview_backup(&path),
            move |ui, preview| {
                if !matches!(
                    preview.report.status,
                    HealthStatus::HealthyCurrent | HealthStatus::HealthyMigratableOld
                ) {
                    present_health_report(
                        ui,
                        "Backup verification",
                        &preview.report,
                        &preview.describe(),
                    );
                    set_status(
                        ui,
                        "Restore refused: backup did not pass verification",
                        STATUS_ERROR,
                    );
                    return;
                }
                let confirmed = rfd::MessageDialog::new()
                    .set_title("Restore backup?")
                    .set_description(format!(
                        "Replace the active logbook with this backup ({} QSO(s))? \
                         A snapshot of the current database is kept, and the \
                         application will close so it can reopen on the restored file.",
                        preview.qso_count.unwrap_or(0)
                    ))
                    .set_buttons(rfd::MessageButtons::YesNo)
                    .show();
                if confirmed != rfd::MessageDialogResult::Yes {
                    set_status(ui, "Restore cancelled; no changes made", STATUS_INFO);
                    return;
                }
                let started = worker.spawn(
                    ui,
                    JobKind::Restore,
                    "Database restore",
                    move |token| {
                        let result = (|| -> Result<RestoreOutcome, Box<dyn Error>> {
                            token.check()?;
                            let repository = QsoRepository::open(&database_path)?;
                            token.check()?;
                            restore_backup(&repository, &database_path, &chosen)
                        })();
                        result.map_err(|error| {
                            if is_cancellation(error.as_ref()) {
                                BackupFailure::Cancelled
                            } else {
                                logging::error(&format!(
                                    "database restore failed: {error}"
                                ));
                                BackupFailure::Failed(actionable_error(
                                    "Could not restore backup",
                                    error.as_ref(),
                                ))
                            }
                        })
                    },
                    move |ui, result| match result {
                        Ok(outcome) => {
                            logging::info(
                                "database restore completed; restart required",
                            );
                            let _ = rfd::MessageDialog::new()
                                .set_title("Restore complete")
                                .set_description(format!(
                                    "Backup restored. Previous database snapshot kept at {}. \
                                     The application will now close; reopen it to use the restored logbook.",
                                    outcome.snapshot_path.display()
                                ))
                                .set_buttons(rfd::MessageButtons::Ok)
                                .show();
                            let _ = ui.window().hide();
                            slint::quit_event_loop().ok();
                        }
                        Err(BackupFailure::Cancelled) => set_status(
                            ui,
                            "Database restore cancelled before it started; \
                             no changes made",
                            STATUS_INFO,
                        ),
                        Err(BackupFailure::Failed(message)) => {
                            set_status(ui, message, STATUS_ERROR)
                        }
                    },
                );
                if started {
                    set_status(ui, "Restoring database backup…", STATUS_INFO);
                } else {
                    already_running_status(ui, &worker);
                }
            },
        );
        if started {
            set_status(&ui, "Verifying backup before restore…", STATUS_INFO);
        } else {
            already_running_status(&ui, &restore_worker);
        }
    });
}

/// How a backup/restore job failed, formatted for the status line.
enum BackupFailure {
    Cancelled,
    Failed(String),
}

fn present_health_report(ui: &MainWindow, title: &str, report: &HealthReport, extra: &str) {
    let (summary, kind) = match report.status {
        HealthStatus::HealthyCurrent => (
            "All checks passed. No data was modified.",
            STATUS_SUCCESS,
        ),
        HealthStatus::HealthyMigratableOld => (
            "This is a valid backup from an older supported schema. It will be migrated when restored. No data was modified.",
            STATUS_WARNING,
        ),
        HealthStatus::FutureIncompatible => (
            "This database uses a newer unsupported schema. No data was modified.",
            STATUS_ERROR,
        ),
        HealthStatus::InvalidOrCorrupt => (
            "A database consistency problem was found. No data was modified.",
            STATUS_ERROR,
        ),
        HealthStatus::Unreadable => (
            "The selected database could not be read. No data was modified.",
            STATUS_ERROR,
        ),
    };
    ui.set_database_report_title(title.into());
    let mut text = format!("{summary}\n\n{}", report.diagnostic_text());
    if !extra.is_empty() {
        text.push_str("\n\n");
        text.push_str(extra);
    }
    ui.set_database_report_text(text.into());
    ui.set_database_report_kind(kind);
    ui.set_database_report_visible(true);
    set_status(ui, summary, kind);
}

pub(crate) fn required_backup_path(input: &str) -> Result<PathBuf, Box<dyn Error>> {
    if input.trim().is_empty() {
        return Err("Enter a backup file path".into());
    }
    // `~`/relative normalized like ADIF paths (finding 35).
    let path = super::paths::normalize_user_path(input)?;
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) if extension.eq_ignore_ascii_case("sqlite3") => Ok(path),
        _ => Err("Backup file path must end in .sqlite3".into()),
    }
}

/// Read-only view of a chosen backup: health report, QSO count and any
/// SQLite sidecar files sitting next to it. Nothing is modified.
pub(crate) struct BackupPreview {
    pub(crate) report: HealthReport,
    pub(crate) qso_count: Option<u64>,
    pub(crate) sidecars: Vec<(PathBuf, u64)>,
    pub(crate) warnings: Vec<String>,
}

impl BackupPreview {
    fn describe(&self) -> String {
        let mut lines = Vec::new();
        if let Some(count) = self.qso_count {
            lines.push(format!("QSOs in this backup (read-only): {count}"));
        }
        for (sidecar, size) in &self.sidecars {
            lines.push(format!(
                "Sidecar file present: {} ({size} bytes)",
                sidecar.display()
            ));
        }
        for warning in &self.warnings {
            lines.push(format!("Warning: {warning}"));
        }
        lines.join("\n")
    }
}

pub(crate) fn preview_backup(path: &Path) -> BackupPreview {
    let report = inspect_database(path);
    let mut warnings = Vec::new();
    let qso_count = match report.status {
        HealthStatus::HealthyCurrent | HealthStatus::HealthyMigratableOld => {
            match QsoRepository::count_qsos_readonly(path) {
                Ok(count) => Some(count),
                Err(error) => {
                    warnings.push(format!("could not count QSOs read-only: {error}"));
                    None
                }
            }
        }
        _ => None,
    };
    BackupPreview {
        report,
        qso_count,
        sidecars: sidecar_files(path),
        warnings,
    }
}

/// SQLite sidecars (`-wal`, `-shm`, `-journal`) next to `path`, with sizes.
fn sidecar_files(path: &Path) -> Vec<(PathBuf, u64)> {
    ["-wal", "-shm", "-journal"]
        .iter()
        .filter_map(|suffix| {
            let mut name = path.as_os_str().to_os_string();
            name.push(suffix);
            let sidecar = PathBuf::from(name);
            let size = fs::metadata(&sidecar).ok()?.len();
            Some((sidecar, size))
        })
        .collect()
}

/// Outcome of a successful assisted restore.
#[derive(Debug)]
#[allow(dead_code)] // consumed by the restore UI wiring (integration)
pub(crate) struct RestoreOutcome {
    /// Rotating snapshot of the database as it was before the restore.
    pub(crate) snapshot_path: PathBuf,
    pub(crate) warnings: Vec<String>,
    /// Always true: the live repository connection still points at the
    /// pre-restore file (old inode), so the application must restart
    /// before any further write. The caller is responsible for telling
    /// the user and exiting.
    pub(crate) restart_required: bool,
}

/// Assisted restore of `chosen` over the active database.
///
/// Safety order: the chosen file is validated first (regular file, not a
/// symlink, not the active database, health inspection must pass — an
/// invalid or forged backup is refused), then a rotating snapshot of the
/// current database is taken (no snapshot, no restore), the chosen file is
/// staged next to the database and re-inspected, and only then swapped in
/// with an atomic rename. If the swapped-in file fails inspection, the
/// snapshot is swapped back (rollback) and an error is returned.
///
/// Sidecar decision: a chosen backup with a non-empty `-wal` or `-journal`
/// is **refused** — committed data may live only in the sidecar, and
/// copying sidecars alongside is fragile (the `-shm` index must match the
/// `-wal`). The user should open the database in the application that
/// produced it so it checkpoints into a single file, then back up again.
/// An empty `-wal`/`-journal` or a lone `-shm` carries no data and only
/// produces a warning. Sidecars of the *current* database are removed
/// after the swap so a stale `-wal` is never applied to the restored file.
///
/// The live `repository` connection keeps pointing at the old file after
/// the swap; see `RestoreOutcome::restart_required`.
///
/// Wired to the Tools "Restore backup…" action, which confirms with the
/// user first and closes the application afterwards for the restart.
pub(crate) fn restore_backup(
    repository: &QsoRepository,
    database_path: &Path,
    chosen: &Path,
) -> Result<RestoreOutcome, Box<dyn Error>> {
    let mut warnings = Vec::new();

    let metadata = fs::symlink_metadata(chosen)
        .map_err(|error| format!("chosen backup cannot be read: {error}"))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("chosen backup is not a regular file".into());
    }
    if same_file(chosen, database_path) {
        return Err("chosen backup is the active database itself".into());
    }
    for (sidecar, size) in sidecar_files(chosen) {
        let name = sidecar.to_string_lossy();
        if size > 0 && (name.ends_with("-wal") || name.ends_with("-journal")) {
            return Err(format!(
                "chosen backup has a non-empty sidecar {} ({size} bytes): \
                 committed data may exist only there. Open the database in \
                 the application that produced it so it checkpoints into a \
                 single file, then create a fresh backup.",
                sidecar.display()
            )
            .into());
        }
        warnings.push(format!(
            "ignoring empty/lone sidecar {} ({size} bytes)",
            sidecar.display()
        ));
    }

    let report = inspect_database(chosen);
    match report.status {
        HealthStatus::HealthyCurrent | HealthStatus::HealthyMigratableOld => {}
        _ => {
            return Err(format!(
                "chosen backup did not pass verification and was not restored.\n{}",
                report.diagnostic_text()
            )
            .into());
        }
    }

    let directory = database_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or("database path has no parent directory")?;

    // Snapshot of the current database first; abort if it cannot be taken.
    let snapshot_path = repository
        .snapshot_rotating(database_path, SNAPSHOT_RETENTION, 0)?
        .ok_or("could not snapshot the current database before restore")?;

    let staged = stage_copy(chosen, directory)?;
    let staged_report = inspect_database(&staged);
    if !matches!(
        staged_report.status,
        HealthStatus::HealthyCurrent | HealthStatus::HealthyMigratableOld
    ) {
        let _ = fs::remove_file(&staged);
        return Err(format!(
            "staged copy of the chosen backup failed verification; \
             the active database was not changed.\n{}",
            staged_report.diagnostic_text()
        )
        .into());
    }

    swap_into_place(&staged, database_path, &mut warnings)?;

    let restored_report = inspect_database(database_path);
    if !matches!(
        restored_report.status,
        HealthStatus::HealthyCurrent | HealthStatus::HealthyMigratableOld
    ) {
        // Roll back to the pre-restore snapshot.
        let rollback = stage_copy(&snapshot_path, directory).and_then(|staged_snapshot| {
            swap_into_place(&staged_snapshot, database_path, &mut warnings)
        });
        return Err(match rollback {
            Ok(()) => format!(
                "restored database failed verification and was rolled back \
                 to the pre-restore snapshot {}.\n{}",
                snapshot_path.display(),
                restored_report.diagnostic_text()
            )
            .into(),
            Err(rollback_error) => format!(
                "restored database failed verification AND rollback failed \
                 ({rollback_error}). The pre-restore snapshot is at {}.\n{}",
                snapshot_path.display(),
                restored_report.diagnostic_text()
            )
            .into(),
        });
    }

    logging::info("database restore completed; restart required");
    Ok(RestoreOutcome {
        snapshot_path,
        warnings,
        restart_required: true,
    })
}

fn same_file(left: &Path, right: &Path) -> bool {
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

/// Copy `source` to a fresh unpredictable file in `directory` (0600),
/// synced before returning. The caller renames it into place.
fn stage_copy(source: &Path, directory: &Path) -> Result<PathBuf, Box<dyn Error>> {
    for attempt in 0..100u32 {
        let staged = directory.join(format!(
            ".dhrl-restore-{}-{}-{attempt}.tmp",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = match options.open(&staged) {
            Ok(output) => output,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(Box::new(error)),
        };
        let copied = (|| -> std::io::Result<()> {
            let mut input = fs::File::open(source)?;
            std::io::copy(&mut input, &mut output)?;
            output.sync_all()
        })();
        if let Err(error) = copied {
            drop(output);
            let _ = fs::remove_file(&staged);
            return Err(Box::new(error));
        }
        return Ok(staged);
    }
    Err("could not allocate a staging file for restore".into())
}

/// Atomically rename `staged` over `database_path`, then remove sidecars
/// that belonged to the previous database file so they are never applied
/// to the restored one. Sidecar removal failures become warnings (the
/// restart that follows must not write until they are gone).
fn swap_into_place(
    staged: &Path,
    database_path: &Path,
    warnings: &mut Vec<String>,
) -> Result<(), Box<dyn Error>> {
    fs::rename(staged, database_path)?;
    for (sidecar, _) in sidecar_files(database_path) {
        if let Err(error) = fs::remove_file(&sidecar) {
            warnings.push(format!(
                "could not remove stale sidecar {} ({error}); delete it \
                 before writing to the restored database",
                sidecar.display()
            ));
        }
    }
    if let Some(directory) = database_path.parent() {
        if let Ok(directory_file) = fs::File::open(directory) {
            let _ = directory_file.sync_all();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary_directory(label: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "dhrl-app-backup-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn insert_qso(repository: &QsoRepository, callsign: &str, timestamp: i64) {
        let qso = NewQso::new(callsign, timestamp, 438_500_000, "M17").unwrap();
        repository.insert(&qso, timestamp + 1).unwrap();
    }

    #[test]
    fn validates_backup_file_paths() {
        assert!(required_backup_path("/tmp/logbook-backup.sqlite3").is_ok());
        assert!(required_backup_path("").is_err());
        assert!(required_backup_path("/tmp/logbook.db").is_err());
        assert!(required_backup_path("backup.sqlite3")
            .unwrap()
            .is_absolute());
        assert!(required_backup_path("~/backup.sqlite3")
            .unwrap()
            .is_absolute());
    }

    #[test]
    fn preview_counts_qsos_without_modifying_the_backup() {
        let directory = temporary_directory("preview");
        let database = directory.join("logbook.sqlite3");
        let repository = QsoRepository::open(&database).unwrap();
        insert_qso(&repository, "PU2XYZ", 1_700_000_000);
        let backup = directory.join("backup.sqlite3");
        repository.backup_to(&backup).unwrap();
        let before = fs::read(&backup).unwrap();

        let preview = preview_backup(&backup);
        assert_eq!(preview.report.status, HealthStatus::HealthyCurrent);
        assert_eq!(preview.qso_count, Some(1));
        assert_eq!(fs::read(&backup).unwrap(), before);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn restore_swaps_in_the_backup_and_snapshots_the_current_database() {
        let directory = temporary_directory("restore");
        let database = directory.join("logbook.sqlite3");
        let repository = QsoRepository::open(&database).unwrap();
        insert_qso(&repository, "PU2ONE", 1_700_000_000);
        let backup = directory.join("backup.sqlite3");
        repository.backup_to(&backup).unwrap();
        insert_qso(&repository, "PU2TWO", 1_700_000_100);
        assert_eq!(QsoRepository::count_qsos_readonly(&database).unwrap(), 2);

        let outcome = restore_backup(&repository, &database, &backup).unwrap();

        assert!(outcome.restart_required);
        assert!(outcome.snapshot_path.exists());
        // Restored file has the single QSO from backup time; the snapshot
        // kept both QSOs from just before the restore.
        assert_eq!(QsoRepository::count_qsos_readonly(&database).unwrap(), 1);
        assert_eq!(
            QsoRepository::count_qsos_readonly(&outcome.snapshot_path).unwrap(),
            2
        );
        drop(repository);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn restore_refuses_an_invalid_backup_and_leaves_the_database_alone() {
        let directory = temporary_directory("restore-invalid");
        let database = directory.join("logbook.sqlite3");
        let repository = QsoRepository::open(&database).unwrap();
        insert_qso(&repository, "PU2ONE", 1_700_000_000);
        let forged = directory.join("forged.sqlite3");
        fs::write(&forged, b"not a database at all").unwrap();

        assert!(restore_backup(&repository, &database, &forged).is_err());
        assert_eq!(QsoRepository::count_qsos_readonly(&database).unwrap(), 1);
        drop(repository);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn restore_refuses_a_backup_with_a_nonempty_wal_sidecar() {
        let directory = temporary_directory("restore-wal");
        let database = directory.join("logbook.sqlite3");
        let repository = QsoRepository::open(&database).unwrap();
        insert_qso(&repository, "PU2ONE", 1_700_000_000);
        let backup = directory.join("backup.sqlite3");
        repository.backup_to(&backup).unwrap();
        fs::write(directory.join("backup.sqlite3-wal"), b"committed elsewhere").unwrap();

        let error = restore_backup(&repository, &database, &backup)
            .unwrap_err()
            .to_string();
        assert!(error.contains("sidecar"), "{error}");
        drop(repository);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn restore_refuses_the_active_database_itself() {
        let directory = temporary_directory("restore-self");
        let database = directory.join("logbook.sqlite3");
        let repository = QsoRepository::open(&database).unwrap();
        assert!(restore_backup(&repository, &database, &database).is_err());
        drop(repository);
        fs::remove_dir_all(directory).unwrap();
    }
}
