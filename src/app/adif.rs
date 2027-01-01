use std::io::Read;

use digital_ham_radio_logbook::adif::{
    export_with_report, parse_bytes, ParsedAdif, MAX_ADIF_INPUT_BYTES, MAX_ADIF_RECORDS,
};

use super::*;

pub(crate) fn connect_adif_handlers(
    ui: &MainWindow,
    repository: &Rc<QsoRepository>,
    pending_plan: &Rc<RefCell<Option<AdifImportPlan>>>,
    state: &SharedLogbookViewState,
) {
    let weak_ui = ui.as_weak();
    let preview_repository = Rc::clone(repository);
    let preview_plan = Rc::clone(pending_plan);
    ui.on_preview_adif(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let result = (|| -> Result<(AdifImportPlan, Vec<String>), Box<dyn Error>> {
            let path_text = ui.get_adif_path_text();
            let path = required_adif_path(path_text.as_str())?;
            let parsed = read_adif_file(path)?;
            if parsed.document.records.is_empty() {
                // An empty/header-only file is signaled, not previewed as
                // a successful "0 QSOs" import (finding 24).
                return Err(
                    "ADIF file contains no QSO records (empty or header-only file); \
                     nothing to import"
                        .into(),
                );
            }
            let plan = preview_repository.prepare_adif_import(&parsed.document)?;
            Ok((plan, parsed.warnings))
        })();
        match result {
            Ok((plan, warnings)) => {
                let preview = plan.preview();
                let modes = format_distribution(&preview.modes);
                let bands = format_distribution(&preview.bands);
                let date_range = match (preview.earliest_utc, preview.latest_utc) {
                    (Some(earliest), Some(latest)) => format!(
                        "{}  →  {}",
                        format_utc_datetime(earliest).unwrap_or_else(|_| earliest.to_string()),
                        format_utc_datetime(latest).unwrap_or_else(|_| latest.to_string())
                    ),
                    _ => "No valid dates".to_owned(),
                };
                let invalid_details = if preview.invalid_details.is_empty() {
                    "No invalid records".to_owned()
                } else {
                    preview.invalid_details.join("\n")
                };
                ui.set_adif_preview_total(saturating_i32(preview.total));
                ui.set_adif_preview_new(saturating_i32(preview.new_qsos));
                ui.set_adif_preview_duplicates(saturating_i32(preview.duplicates));
                ui.set_adif_preview_invalid(saturating_i32(preview.invalid));
                ui.set_adif_preview_modes(modes.into());
                ui.set_adif_preview_bands(bands.into());
                ui.set_adif_preview_date_range(date_range.into());
                ui.set_adif_preview_invalid_details(invalid_details.into());
                ui.set_adif_preview_visible(true);
                *preview_plan.borrow_mut() = Some(plan);
                if warnings.is_empty() {
                    set_status(
                        &ui,
                        "ADIF preview ready; review before importing",
                        STATUS_INFO,
                    );
                } else {
                    set_status(
                        &ui,
                        format!(
                            "ADIF preview ready; review before importing. Warning: {}",
                            warnings.join("; ")
                        ),
                        STATUS_WARNING,
                    );
                }
            }
            Err(error) => {
                *preview_plan.borrow_mut() = None;
                ui.set_adif_preview_visible(false);
                logging::error(&format!("ADIF preview failed: {error}"));
                set_status(
                    &ui,
                    actionable_error("Could not preview ADIF", error.as_ref()),
                    STATUS_ERROR,
                );
            }
        }
    });

    let weak_ui = ui.as_weak();
    let import_repository = Rc::clone(repository);
    let import_plan = Rc::clone(pending_plan);
    let import_state = Rc::clone(state);
    ui.on_confirm_adif_import(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let result = (|| -> Result<AdifImportReport, Box<dyn Error>> {
            let plan = import_plan
                .borrow_mut()
                .take()
                .ok_or("Preview the ADIF file before importing")?;
            let report = import_repository.import_adif_plan(plan, current_utc_timestamp()?)?;
            logging::info(&format!(
                "ADIF import completed: {} imported, {} duplicate(s) skipped",
                report.imported, report.duplicates_skipped
            ));
            refresh_qso_list(&ui, &import_repository, &import_state)?;
            Ok(report)
        })();
        ui.set_adif_preview_visible(false);
        match result {
            Ok(report) => set_status(
                &ui,
                format!(
                    "Imported {} ADIF QSO(s); skipped {} duplicate(s)",
                    report.imported, report.duplicates_skipped
                ),
                STATUS_SUCCESS,
            ),
            Err(error) => {
                logging::error(&format!("ADIF import failed: {error}"));
                set_status(
                    &ui,
                    actionable_error("Could not import ADIF", error.as_ref()),
                    STATUS_ERROR,
                );
            }
        }
    });

    let weak_ui = ui.as_weak();
    let cancel_plan = Rc::clone(pending_plan);
    ui.on_cancel_adif_import(move || {
        *cancel_plan.borrow_mut() = None;
        if let Some(ui) = weak_ui.upgrade() {
            ui.set_adif_preview_visible(false);
            set_status(&ui, "ADIF import canceled; no changes made", STATUS_INFO);
        }
    });

    let weak_ui = ui.as_weak();
    let invalidate_plan = Rc::clone(pending_plan);
    ui.on_invalidate_adif_preview(move || {
        *invalidate_plan.borrow_mut() = None;
        if let Some(ui) = weak_ui.upgrade() {
            ui.set_adif_preview_visible(false);
        }
    });

    let weak_ui = ui.as_weak();
    let export_repository = Rc::clone(repository);
    ui.on_export_adif(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let result = (|| -> Result<AdifExportReport, Box<dyn Error>> {
            let path_text = ui.get_adif_path_text();
            let path = required_adif_path(path_text.as_str())?;
            let document = export_repository.export_adif()?;
            write_adif_document(path, document)
        })();
        match result {
            Ok(report) => set_status(
                &ui,
                export_status_message(&report, false),
                export_status_kind(&report),
            ),
            Err(error) => {
                logging::error(&format!("ADIF export failed: {error}"));
                set_status(
                    &ui,
                    actionable_error("Could not export ADIF", error.as_ref()),
                    STATUS_ERROR,
                );
            }
        }
    });

    let weak_ui = ui.as_weak();
    let filtered_repository = Rc::clone(repository);
    let filtered_state = Rc::clone(state);
    ui.on_export_current_adif(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let result = (|| -> Result<AdifExportReport, Box<dyn Error>> {
            let path_text = ui.get_adif_path_text();
            let path = required_adif_path(path_text.as_str())?;
            let selection = filtered_state.borrow().query.selection();
            let document = filtered_repository.export_adif_selection(&selection)?;
            if document.records.is_empty() {
                return Err("The current search or filter has no QSOs to export".into());
            }
            write_adif_document(path, document)
        })();
        match result {
            Ok(report) => set_status(
                &ui,
                export_status_message(&report, true),
                export_status_kind(&report),
            ),
            Err(error) => {
                logging::error(&format!("filtered ADIF export failed: {error}"));
                set_status(
                    &ui,
                    actionable_error("Could not export current results", error.as_ref()),
                    STATUS_ERROR,
                );
            }
        }
    });
}

/// What an export actually did, for the status line: records written,
/// records/fields skipped by the exporter (finding 25), and any
/// post-publication warning (finding 29).
struct AdifExportReport {
    exported: usize,
    skipped_records: usize,
    skipped_fields: usize,
    first_skip_reason: Option<String>,
    warning: Option<String>,
}

fn write_adif_document(
    path: &Path,
    document: digital_ham_radio_logbook::adif::AdifDocument,
) -> Result<AdifExportReport, Box<dyn Error>> {
    let total = document.records.len();
    let outcome = export_with_report(&document);
    if outcome.exported_records == 0 && total > 0 {
        let reason = outcome
            .skipped_records
            .first()
            .map(|skipped| skipped.reason.as_str())
            .unwrap_or("no exportable records");
        return Err(format!(
            "none of the {total} QSO(s) could be exported as ADIF ({reason}); \
             no file was written"
        )
        .into());
    }
    let warning = write_new_file_atomically(path, outcome.text.as_bytes())?;
    logging::info(&format!(
        "ADIF export completed: {} record(s) exported, {} record(s) and {} field(s) skipped",
        outcome.exported_records,
        outcome.skipped_records.len(),
        outcome.skipped_fields.len()
    ));
    Ok(AdifExportReport {
        exported: outcome.exported_records,
        skipped_records: outcome.skipped_records.len(),
        skipped_fields: outcome.skipped_fields.len(),
        first_skip_reason: outcome
            .skipped_records
            .first()
            .map(|skipped| format!("record {}: {}", skipped.index, skipped.reason))
            .or_else(|| {
                outcome
                    .skipped_fields
                    .first()
                    .map(|skipped| format!("field {}: {}", skipped.field_name, skipped.reason))
            }),
        warning,
    })
}

fn export_status_message(report: &AdifExportReport, matching_only: bool) -> String {
    let mut message = if matching_only {
        format!("Exported {} matching QSO(s) to ADIF", report.exported)
    } else {
        format!("Exported {} QSO(s) to ADIF", report.exported)
    };
    if report.skipped_records > 0 || report.skipped_fields > 0 {
        message.push_str(&format!(
            "; skipped {} invalid record(s) and {} invalid field(s)",
            report.skipped_records, report.skipped_fields
        ));
        if let Some(reason) = &report.first_skip_reason {
            message.push_str(&format!(" (first: {reason})"));
        }
    }
    if let Some(warning) = &report.warning {
        message.push_str(&format!("; warning: {warning}"));
    }
    message
}

fn export_status_kind(report: &AdifExportReport) -> i32 {
    if report.skipped_records > 0 || report.skipped_fields > 0 || report.warning.is_some() {
        STATUS_WARNING
    } else {
        STATUS_SUCCESS
    }
}

fn saturating_i32(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// Read and parse an ADIF import file under the import ceilings
/// (finding 3): metadata is checked before any content is read, symlinks
/// and non-regular files (FIFO, device, directory) are refused, and the
/// read itself is capped so a file that grows mid-read cannot exceed the
/// limit either.
fn read_adif_file(path: &Path) -> Result<ParsedAdif, Box<dyn Error>> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("could not inspect the ADIF file: {error}"))?;
    if metadata.file_type().is_symlink() {
        return Err("ADIF import path is a symbolic link; choose the regular file itself".into());
    }
    if !metadata.is_file() {
        return Err(
            "ADIF import path is not a regular file (directory, FIFO or device refused)".into(),
        );
    }
    check_adif_import_size(metadata.len())?;

    let mut options = OpenOptions::new();
    options.read(true);
    // Never block opening a FIFO swapped in after the metadata check.
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(0o4000); // O_NONBLOCK
    }
    let mut file = options
        .open(path)
        .map_err(|error| format!("could not open the ADIF file: {error}"))?;
    let opened = file
        .metadata()
        .map_err(|error| format!("could not inspect the opened ADIF file: {error}"))?;
    if !opened.is_file() {
        return Err(
            "ADIF import path is not a regular file (directory, FIFO or device refused)".into(),
        );
    }
    check_adif_import_size(opened.len())?;

    let mut bytes = Vec::with_capacity(opened.len().min(MAX_ADIF_INPUT_BYTES as u64) as usize);
    std::io::Read::by_ref(&mut file)
        .take(MAX_ADIF_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read the ADIF file: {error}"))?;
    check_adif_import_size(bytes.len() as u64)?;
    Ok(parse_bytes(&bytes)?)
}

fn check_adif_import_size(size: u64) -> Result<(), Box<dyn Error>> {
    if size > MAX_ADIF_INPUT_BYTES as u64 {
        return Err(format!(
            "ADIF file is {:.1} MiB, over the {} MiB / {MAX_ADIF_RECORDS} QSO import \
             limit; split it and import it in parts",
            size as f64 / (1024.0 * 1024.0),
            MAX_ADIF_INPUT_BYTES / (1024 * 1024)
        )
        .into());
    }
    Ok(())
}

fn format_distribution(distribution: &std::collections::BTreeMap<String, usize>) -> String {
    if distribution.is_empty() {
        return "None".to_owned();
    }
    distribution
        .iter()
        .map(|(label, count)| format!("{label}: {count}"))
        .collect::<Vec<_>>()
        .join("  •  ")
}

/// Write `contents` to a brand-new file, never overwriting (finding 29).
///
/// The content lands in a `create_new` temporary (0600 from creation) and
/// is published with `hard_link`, which fails atomically if the
/// destination appeared in the meantime — no check-then-rename TOCTOU
/// window. Filesystems without hard links (FAT/exFAT) fall back to a
/// `create_new` copy, which also cannot overwrite. Failures after
/// publication (temporary cleanup, directory sync) are returned as a
/// warning, not an error: the file is already there.
pub(super) fn write_new_file_atomically(
    path: &Path,
    contents: &[u8],
) -> Result<Option<String>, Box<dyn Error>> {
    // Friendly pre-check (also catches a dangling symlink, which
    // `Path::exists` misses); publication below is the authoritative one.
    if fs::symlink_metadata(path).is_ok() {
        return Err("destination already exists".into());
    }
    let parent = path.parent().ok_or("destination has no parent directory")?;
    if !parent.is_dir() {
        return Err("destination directory does not exist".into());
    }
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("destination filename is invalid")?;

    let (temporary, mut file) = create_temporary_file(path, filename)?;
    let staged = (|| -> Result<(), Box<dyn Error>> {
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        publish_without_overwriting(&temporary, path)
    })();
    if let Err(error) = staged {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }

    // Published. Anything failing from here is a warning, not a failure.
    let mut warnings = Vec::new();
    if let Err(error) = fs::remove_file(&temporary) {
        warnings.push(format!(
            "export published but the temporary file could not be removed: {error}"
        ));
    }
    #[cfg(unix)]
    if let Err(error) = fs::File::open(parent).and_then(|directory| directory.sync_all()) {
        warnings.push(format!(
            "export published but the directory could not be synced: {error}"
        ));
    }
    Ok(if warnings.is_empty() {
        None
    } else {
        Some(warnings.join("; "))
    })
}

fn create_temporary_file(
    destination: &Path,
    filename: &str,
) -> Result<(PathBuf, fs::File), Box<dyn Error>> {
    for attempt in 0..16_u32 {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let temporary = destination.with_file_name(format!(
            ".{filename}.{}.{nonce}.{attempt}.tmp",
            std::process::id()
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&temporary) {
            Ok(file) => return Ok((temporary, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err("could not create a temporary file next to the destination".into())
}

/// Publish `temporary` as `destination` without overwriting anything:
/// hard link first (atomic), `create_new` copy as the FAT/exFAT fallback.
fn publish_without_overwriting(temporary: &Path, destination: &Path) -> Result<(), Box<dyn Error>> {
    match fs::hard_link(temporary, destination) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            Err("destination already exists".into())
        }
        Err(link_error) => {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut output = match options.open(destination) {
                Ok(output) => output,
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    return Err("destination already exists".into());
                }
                Err(error) => {
                    return Err(format!(
                        "could not publish the export (hard link failed: {link_error}; \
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
                // We created this destination with create_new; removing
                // the partial copy cannot delete anyone else's file.
                let _ = fs::remove_file(destination);
                return Err(
                    format!("could not copy the export to the destination: {error}").into(),
                );
            }
            Ok(())
        }
    }
}
pub(crate) fn required_adif_path(input: &str) -> Result<&Path, Box<dyn Error>> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Enter an ADIF file path".into());
    }
    let path = Path::new(input);
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension)
            if extension.eq_ignore_ascii_case("adi") || extension.eq_ignore_ascii_case("adif") =>
        {
            Ok(path)
        }
        _ => Err("ADIF file path must end in .adi or .adif".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary_directory(label: &str) -> std::path::PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("dhrl-adif-{label}-{}-{nonce}", std::process::id()))
    }

    #[test]
    fn atomic_adif_write_preserves_existing_destination_and_cleans_failures() {
        let directory = temporary_directory("filesystem");
        fs::create_dir_all(&directory).unwrap();
        let destination = directory.join("log.adi");
        fs::write(&destination, b"existing").unwrap();

        assert!(write_new_file_atomically(&destination, b"replacement").is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"existing");
        let missing_parent = directory.join("missing").join("log.adi");
        assert!(write_new_file_atomically(&missing_parent, b"data").is_err());
        assert!(!missing_parent.exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn atomic_adif_write_uses_private_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let directory = temporary_directory("permissions");
        fs::create_dir_all(&directory).unwrap();
        let destination = directory.join("log.adi");
        write_new_file_atomically(&destination, b"<EOH>").unwrap();

        let mode = fs::metadata(&destination).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn read_adif_file_enforces_size_and_regular_file_rules() {
        let directory = temporary_directory("import-rules");
        fs::create_dir_all(&directory).unwrap();

        let good = directory.join("good.adi");
        fs::write(&good, b"<CALL:6>PY2ABC<NAME:4>Jo\xe3o<EOR>").unwrap();
        let parsed = read_adif_file(&good).unwrap();
        assert_eq!(parsed.document.records[0].get("NAME"), Some("João"));
        assert!(parsed.warnings.iter().any(|w| w.contains("transcoded")));

        // Oversized sparse file: refused from metadata, before reading.
        let oversized = directory.join("oversized.adi");
        let file = fs::File::create(&oversized).unwrap();
        file.set_len(MAX_ADIF_INPUT_BYTES as u64 + 1).unwrap();
        drop(file);
        let error = read_adif_file(&oversized).unwrap_err();
        assert!(error.to_string().contains("import"), "{error}");

        // A directory is not a regular file.
        assert!(read_adif_file(&directory).is_err());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn read_adif_file_refuses_symlink_and_fifo() {
        let directory = temporary_directory("import-nonregular");
        fs::create_dir_all(&directory).unwrap();
        let target = directory.join("target.adi");
        fs::write(&target, b"<CALL:6>PY2ABC<EOR>").unwrap();
        let link = directory.join("link.adi");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let error = read_adif_file(&link).unwrap_err();
        assert!(error.to_string().contains("symbolic link"), "{error}");

        let fifo = directory.join("fifo.adi");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        // Must return promptly, not block opening the FIFO.
        let error = read_adif_file(&fifo).unwrap_err();
        assert!(error.to_string().contains("regular file"), "{error}");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn atomic_adif_write_never_follows_or_replaces_a_dangling_symlink() {
        let directory = temporary_directory("dangling");
        fs::create_dir_all(&directory).unwrap();
        let destination = directory.join("log.adi");
        let elsewhere = directory.join("elsewhere.adi");
        std::os::unix::fs::symlink(&elsewhere, &destination).unwrap();

        assert!(write_new_file_atomically(&destination, b"data").is_err());
        assert!(!elsewhere.exists());
        assert!(fs::symlink_metadata(&destination)
            .unwrap()
            .file_type()
            .is_symlink());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn validates_adif_file_paths() {
        assert!(required_adif_path("/tmp/log.adi").is_ok());
        assert!(required_adif_path("/tmp/log.ADIF").is_ok());
        assert!(required_adif_path("").is_err());
        assert!(required_adif_path("/tmp/log.txt").is_err());
    }
}
