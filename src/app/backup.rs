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

pub(crate) fn connect_backup_handler(
    ui: &MainWindow,
    repository: &Rc<QsoRepository>,
    database_path: PathBuf,
) {
    let weak_ui = ui.as_weak();
    let backup_repository = Rc::clone(repository);
    ui.on_backup_database(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let result = (|| -> Result<(), Box<dyn Error>> {
            let path_text = ui.get_backup_path_text();
            let path = required_backup_path(path_text.as_str())?;
            backup_repository.backup_to(path)?;
            logging::info("database backup completed");
            Ok(())
        })();
        match result {
            Ok(()) => set_status(&ui, "Database backup created", STATUS_SUCCESS),
            Err(error) => {
                logging::error(&format!("database backup failed: {error}"));
                set_status(
                    &ui,
                    actionable_error("Could not create backup", error.as_ref()),
                    STATUS_ERROR,
                );
            }
        }
    });

    let weak_ui = ui.as_weak();
    let health_database_path = database_path.clone();
    ui.on_check_data_health(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let report = inspect_database(&health_database_path);
        logging::info(&format!("data health check completed: {:?}", report.status));
        present_health_report(&ui, "Active logbook health", &report, "");
    });

    let weak_ui = ui.as_weak();
    ui.on_verify_backup(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let Some(path) = FileDialog::new()
            .set_title("Select a database backup to verify")
            .add_filter("SQLite database", &["sqlite3", "sqlite", "db"])
            .pick_file()
        else {
            return;
        };
        // Read-only preview: health inspection plus a QSO count taken from
        // a strictly read-only connection. The chosen file is not modified.
        let preview = preview_backup(&path);
        logging::info(&format!(
            "backup verification completed: {:?}",
            preview.report.status
        ));
        present_health_report(
            &ui,
            "Backup verification",
            &preview.report,
            &preview.describe(),
        );
    });

    let weak_ui = ui.as_weak();
    let repository = Rc::clone(repository);
    ui.on_restore_backup(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let Some(path) = FileDialog::new()
            .set_title("Select a database backup to restore")
            .add_filter("SQLite database", &["sqlite3", "sqlite", "db"])
            .pick_file()
        else {
            return;
        };
        let preview = preview_backup(&path);
        if !matches!(
            preview.report.status,
            HealthStatus::HealthyCurrent | HealthStatus::HealthyMigratableOld
        ) {
            present_health_report(
                &ui,
                "Backup verification",
                &preview.report,
                &preview.describe(),
            );
            set_status(
                &ui,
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
            return;
        }
        match restore_backup(&repository, &database_path, &path) {
            Ok(outcome) => {
                logging::info("database restore completed; restart required");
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
            Err(error) => {
                logging::error(&format!("database restore failed: {error}"));
                set_status(
                    &ui,
                    actionable_error("Could not restore backup", error.as_ref()),
                    STATUS_ERROR,
                );
            }
        }
    });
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

pub(crate) fn required_backup_path(input: &str) -> Result<&Path, Box<dyn Error>> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Enter a backup file path".into());
    }
    let path = Path::new(input);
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
