use std::io::Read;

use digital_ham_radio_logbook::adif::{
    export_with_report, parse_bytes, record_to_domain, ParsedAdif, MAX_ADIF_INPUT_BYTES,
    MAX_ADIF_RECORDS,
};
use digital_ham_radio_logbook::domain::is_future_datetime;

use super::worker::{already_running_status, is_cancellation, JobKind, Mailbox, Worker};
use super::*;

/// ADIF handlers. Preview/import/export run on the background worker
/// (finding 16) with a repository connection opened inside the worker
/// from `database_path`; the UI thread's repository is only used for the
/// post-import list refresh. Results that must touch `Rc` UI state (the
/// pending plan, the logbook view state) arrive through a [`Mailbox`]
/// plus the `adif-*-finished` callbacks, because the delivery closure
/// crossing `invoke_from_event_loop` has to be `Send`.
pub(crate) fn connect_adif_handlers(
    ui: &MainWindow,
    repository: &Rc<QsoRepository>,
    pending_plan: &Rc<RefCell<Option<AdifImportPlan>>>,
    state: &SharedLogbookViewState,
    database_path: PathBuf,
    worker: &Worker,
) {
    // --- Preview -------------------------------------------------------
    let preview_mailbox = Mailbox::<Result<AdifPreviewOutcome, String>>::new();
    {
        let weak_ui = ui.as_weak();
        let preview_plan = Rc::clone(pending_plan);
        let mailbox = preview_mailbox.clone();
        ui.on_adif_preview_finished(move || {
            let Some(ui) = weak_ui.upgrade() else {
                return;
            };
            let Some(result) = mailbox.take() else {
                return;
            };
            match result {
                Ok(outcome) => {
                    ui.set_adif_preview_total(saturating_i32(outcome.total));
                    ui.set_adif_preview_new(saturating_i32(outcome.new_qsos));
                    ui.set_adif_preview_duplicates(saturating_i32(outcome.duplicates));
                    ui.set_adif_preview_invalid(saturating_i32(outcome.invalid));
                    ui.set_adif_preview_future(saturating_i32(outcome.future_qsos));
                    ui.set_adif_preview_modes(outcome.modes.into());
                    ui.set_adif_preview_bands(outcome.bands.into());
                    ui.set_adif_preview_date_range(outcome.date_range.into());
                    ui.set_adif_preview_invalid_details(outcome.invalid_details.into());
                    ui.set_adif_preview_visible(true);
                    *preview_plan.borrow_mut() = Some(outcome.plan);
                    set_status(&ui, outcome.status_message, outcome.status_kind);
                }
                Err(message) => {
                    *preview_plan.borrow_mut() = None;
                    ui.set_adif_preview_visible(false);
                    set_status(&ui, message, STATUS_ERROR);
                }
            }
        });
    }

    let weak_ui = ui.as_weak();
    let preview_plan = Rc::clone(pending_plan);
    let preview_worker = worker.clone();
    let preview_database_path = database_path.clone();
    ui.on_preview_adif(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let path = match required_adif_path(ui.get_adif_path_text().as_str()) {
            Ok(path) => path.to_path_buf(),
            Err(error) => {
                set_status(
                    &ui,
                    actionable_error("Could not preview ADIF", error.as_ref()),
                    STATUS_ERROR,
                );
                return;
            }
        };
        let mailbox = preview_mailbox.clone();
        let database_path = preview_database_path.clone();
        let started = preview_worker.spawn(
            &ui,
            JobKind::AdifPreview,
            "ADIF preview",
            move |token| {
                let result = (|| -> Result<AdifPreviewOutcome, Box<dyn Error>> {
                    token.check()?;
                    let parsed = read_adif_file(&path)?;
                    if parsed.document.records.is_empty() {
                        // An empty/header-only file is signaled, not
                        // previewed as a successful "0 QSOs" import
                        // (finding 24).
                        return Err(
                            "ADIF file contains no QSO records (empty or header-only file); \
                             nothing to import"
                                .into(),
                        );
                    }
                    token.check()?;
                    let repository = QsoRepository::open(&database_path)?;
                    let plan = repository.prepare_adif_import(&parsed.document)?;
                    token.check()?;
                    Ok(preview_outcome(plan, &parsed))
                })();
                result.map_err(|error| {
                    logging::error(&format!("ADIF preview failed: {error}"));
                    actionable_error("Could not preview ADIF", error.as_ref())
                })
            },
            move |ui, result| {
                mailbox.put(result);
                ui.invoke_adif_preview_finished();
            },
        );
        if started {
            // The old preview (if any) no longer matches what is being
            // previewed; it must not stay importable meanwhile.
            *preview_plan.borrow_mut() = None;
            ui.set_adif_preview_visible(false);
            set_status(&ui, "Previewing ADIF file…", STATUS_INFO);
        } else {
            already_running_status(&ui, &preview_worker);
        }
    });

    // --- Import --------------------------------------------------------
    let import_mailbox = Mailbox::<Result<AdifImportReport, ImportFailure>>::new();
    {
        let weak_ui = ui.as_weak();
        let import_repository = Rc::clone(repository);
        let import_state = Rc::clone(state);
        let mailbox = import_mailbox.clone();
        ui.on_adif_import_finished(move || {
            let Some(ui) = weak_ui.upgrade() else {
                return;
            };
            let Some(result) = mailbox.take() else {
                return;
            };
            ui.set_adif_preview_visible(false);
            match result {
                Ok(report) => {
                    // Finding 33: the import already committed on the
                    // worker. A failed list refresh is a presentation
                    // problem, not a failed import — report the success
                    // with a warning instead of "Could not import".
                    match refresh_qso_list(&ui, &import_repository, &import_state) {
                        Ok(()) => set_status(
                            &ui,
                            format!(
                                "Imported {} ADIF QSO(s); skipped {} duplicate(s)",
                                report.imported, report.duplicates_skipped
                            ),
                            STATUS_SUCCESS,
                        ),
                        Err(error) => {
                            logging::error(&format!(
                                "ADIF import committed but logbook refresh failed: {error}"
                            ));
                            set_status(
                                &ui,
                                format!(
                                    "Imported {} ADIF QSO(s); skipped {} duplicate(s), \
                                     but the logbook list could not be refreshed ({error}). \
                                     The imported QSOs are saved; search again or restart \
                                     to see them.",
                                    report.imported, report.duplicates_skipped
                                ),
                                STATUS_WARNING,
                            );
                        }
                    }
                }
                Err(ImportFailure::Cancelled) => set_status(
                    &ui,
                    "ADIF import cancelled before it started; no changes made",
                    STATUS_INFO,
                ),
                Err(ImportFailure::Failed(message)) => {
                    set_status(&ui, message, STATUS_ERROR);
                }
            }
        });
    }

    let weak_ui = ui.as_weak();
    let import_plan = Rc::clone(pending_plan);
    let import_worker = worker.clone();
    let import_database_path = database_path.clone();
    ui.on_confirm_adif_import(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        if import_worker.is_busy() {
            already_running_status(&ui, &import_worker);
            return;
        }
        let Some(plan) = import_plan.borrow_mut().take() else {
            set_status(
                &ui,
                "Preview the ADIF file before importing",
                STATUS_WARNING,
            );
            return;
        };
        let mailbox = import_mailbox.clone();
        let database_path = import_database_path.clone();
        // Cancellation is cooperative only up to the import call: once
        // `import_adif_plan` starts its transaction (snapshot +
        // BEGIN IMMEDIATE + inserts + commit) it is not interrupted in
        // the middle, and its outcome is always delivered.
        let started = import_worker.spawn(
            &ui,
            JobKind::AdifImport,
            "ADIF import",
            move |token| {
                let result = (|| -> Result<AdifImportReport, Box<dyn Error>> {
                    token.check()?;
                    let repository = QsoRepository::open(&database_path)?;
                    token.check()?;
                    let report = repository.import_adif_plan(plan, current_utc_timestamp()?)?;
                    logging::info(&format!(
                        "ADIF import completed: {} imported, {} duplicate(s) skipped",
                        report.imported, report.duplicates_skipped
                    ));
                    Ok(report)
                })();
                result.map_err(|error| {
                    if is_cancellation(error.as_ref()) {
                        ImportFailure::Cancelled
                    } else {
                        logging::error(&format!("ADIF import failed: {error}"));
                        ImportFailure::Failed(actionable_error(
                            "Could not import ADIF",
                            error.as_ref(),
                        ))
                    }
                })
            },
            move |ui, result| {
                mailbox.put(result);
                ui.invoke_adif_import_finished();
            },
        );
        if started {
            set_status(&ui, "Importing ADIF QSOs…", STATUS_INFO);
        } else {
            // Another job grabbed the slot between the busy check and
            // spawn; the plan was already taken, so say so plainly
            // instead of pretending the import is queued.
            already_running_status(&ui, &import_worker);
        }
    });

    // --- Cancel / invalidate preview -----------------------------------
    let weak_ui = ui.as_weak();
    let cancel_plan = Rc::clone(pending_plan);
    let cancel_worker = worker.clone();
    ui.on_cancel_adif_import(move || {
        // While the import itself is running there is nothing to cancel
        // here: the plan is already committed to the worker and its
        // outcome will be reported. (The generic Cancel button requests
        // cooperative cancellation; past the transaction start it has
        // no effect by design.)
        if cancel_worker.current_kind() == Some(JobKind::AdifImport) {
            if let Some(ui) = weak_ui.upgrade() {
                set_status(&ui, "ADIF import is already running", STATUS_INFO);
            }
            return;
        }
        cancel_worker.invalidate_if(JobKind::AdifPreview);
        *cancel_plan.borrow_mut() = None;
        if let Some(ui) = weak_ui.upgrade() {
            ui.set_adif_preview_visible(false);
            set_status(&ui, "ADIF import canceled; no changes made", STATUS_INFO);
        }
    });

    let weak_ui = ui.as_weak();
    let invalidate_plan = Rc::clone(pending_plan);
    let invalidate_worker = worker.clone();
    ui.on_invalidate_adif_preview(move || {
        // Path edited / another file chosen: a preview still computing
        // for the old path is stale and its result is discarded. An
        // import already running is untouched.
        invalidate_worker.invalidate_if(JobKind::AdifPreview);
        *invalidate_plan.borrow_mut() = None;
        if let Some(ui) = weak_ui.upgrade() {
            ui.set_adif_preview_visible(false);
        }
    });

    // --- Export --------------------------------------------------------
    let weak_ui = ui.as_weak();
    let export_worker = worker.clone();
    let export_database_path = database_path.clone();
    ui.on_export_adif(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let path = match required_adif_path(ui.get_adif_path_text().as_str()) {
            Ok(path) => path.to_path_buf(),
            Err(error) => {
                set_status(
                    &ui,
                    actionable_error("Could not export ADIF", error.as_ref()),
                    STATUS_ERROR,
                );
                return;
            }
        };
        let database_path = export_database_path.clone();
        let started = export_worker.spawn(
            &ui,
            JobKind::AdifExport,
            "ADIF export",
            move |token| {
                let result = (|| -> Result<AdifExportReport, Box<dyn Error>> {
                    token.check()?;
                    let repository = QsoRepository::open(&database_path)?;
                    let document = repository.export_adif()?;
                    // Last checkpoint before publishing the file.
                    token.check()?;
                    write_adif_document(&path, document)
                })();
                result.map_err(|error| export_failure(error, "Could not export ADIF"))
            },
            move |ui, result| deliver_export_result(ui, result, None),
        );
        if started {
            set_status(&ui, "Exporting ADIF…", STATUS_INFO);
        } else {
            already_running_status(&ui, &export_worker);
        }
    });

    let weak_ui = ui.as_weak();
    let filtered_worker = worker.clone();
    let filtered_state = Rc::clone(state);
    ui.on_export_current_adif(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let path = match required_adif_path(ui.get_adif_path_text().as_str()) {
            Ok(path) => path.to_path_buf(),
            Err(error) => {
                set_status(
                    &ui,
                    actionable_error("Could not export current results", error.as_ref()),
                    STATUS_ERROR,
                );
                return;
            }
        };
        // Capture the selection on the UI thread; the worker only reads
        // the database with it.
        let selection = filtered_state.borrow().query.selection();
        // Label the export with the effective query (finding 32), not
        // with search text/filter tab that was never applied.
        let query_label = filtered_state.borrow().query.describe();
        let database_path = database_path.clone();
        let started = filtered_worker.spawn(
            &ui,
            JobKind::AdifExport,
            "ADIF export",
            move |token| {
                let result = (|| -> Result<AdifExportReport, Box<dyn Error>> {
                    token.check()?;
                    let repository = QsoRepository::open(&database_path)?;
                    let document = repository.export_adif_selection(&selection)?;
                    if document.records.is_empty() {
                        return Err("The current search or filter has no QSOs to export".into());
                    }
                    token.check()?;
                    write_adif_document(&path, document)
                })();
                result.map_err(|error| export_failure(error, "Could not export current results"))
            },
            move |ui, result| deliver_export_result(ui, result, Some(&query_label)),
        );
        if started {
            set_status(&ui, "Exporting current results to ADIF…", STATUS_INFO);
        } else {
            already_running_status(&ui, &filtered_worker);
        }
    });
}

/// How an import job failed: cancelled before its transaction started
/// (nothing was written), or a real error already formatted for the
/// status line.
enum ImportFailure {
    Cancelled,
    Failed(String),
}

/// How an export job failed, formatted for the status line.
enum ExportFailure {
    Cancelled,
    Failed(String),
}

fn export_failure(error: Box<dyn Error>, context: &str) -> ExportFailure {
    if is_cancellation(error.as_ref()) {
        ExportFailure::Cancelled
    } else {
        logging::error(&format!("ADIF export failed: {error}"));
        ExportFailure::Failed(actionable_error(context, error.as_ref()))
    }
}

fn deliver_export_result(
    ui: &MainWindow,
    result: Result<AdifExportReport, ExportFailure>,
    matching_label: Option<&str>,
) {
    match result {
        Ok(report) => set_status(
            ui,
            export_status_message(&report, matching_label),
            export_status_kind(&report),
        ),
        Err(ExportFailure::Cancelled) => set_status(
            ui,
            "ADIF export cancelled; no file was written",
            STATUS_INFO,
        ),
        Err(ExportFailure::Failed(message)) => set_status(ui, message, STATUS_ERROR),
    }
}

/// Everything the preview delivery needs, formatted on the worker so the
/// UI thread only copies values into properties.
struct AdifPreviewOutcome {
    plan: AdifImportPlan,
    total: usize,
    new_qsos: usize,
    duplicates: usize,
    invalid: usize,
    /// Valid records dated implausibly far in the future (finding 9):
    /// accepted, but the user is warned before importing them.
    future_qsos: usize,
    modes: String,
    bands: String,
    date_range: String,
    invalid_details: String,
    status_message: String,
    status_kind: i32,
}

fn preview_outcome(plan: AdifImportPlan, parsed: &ParsedAdif) -> AdifPreviewOutcome {
    let preview = plan.preview();
    let future_qsos = count_future_qsos(parsed, preview.latest_utc);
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

    let mut warnings = parsed.warnings.clone();
    if future_qsos > 0 {
        warnings.push(format!(
            "{future_qsos} QSO(s) are dated in the future; check the file's dates \
             and clock before importing"
        ));
    }
    let (status_message, status_kind) = if warnings.is_empty() {
        (
            "ADIF preview ready; review before importing".to_owned(),
            STATUS_INFO,
        )
    } else {
        (
            format!(
                "ADIF preview ready; review before importing. Warning: {}",
                warnings.join("; ")
            ),
            STATUS_WARNING,
        )
    };

    AdifPreviewOutcome {
        total: preview.total,
        new_qsos: preview.new_qsos,
        duplicates: preview.duplicates,
        invalid: preview.invalid,
        future_qsos,
        modes: format_distribution(&preview.modes),
        bands: format_distribution(&preview.bands),
        date_range,
        invalid_details,
        status_message,
        status_kind,
        plan,
    }
}

/// Count valid records starting implausibly far in the future. The plan
/// does not expose its QSOs, so the records are converted again — but
/// only when the preview's latest date is already in the future, which
/// keeps the common case free of the second conversion pass.
fn count_future_qsos(parsed: &ParsedAdif, latest_utc: Option<i64>) -> usize {
    let Ok(now_utc) = current_utc_timestamp() else {
        return 0;
    };
    match latest_utc {
        Some(latest) if is_future_datetime(latest, now_utc) => parsed
            .document
            .records
            .iter()
            .filter_map(|record| record_to_domain(record).ok())
            .filter(|imported| is_future_datetime(imported.qso.datetime_start_utc, now_utc))
            .count(),
        _ => 0,
    }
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

fn export_status_message(report: &AdifExportReport, matching_label: Option<&str>) -> String {
    let mut message = if let Some(label) = matching_label {
        format!(
            "Exported {} QSO(s) to ADIF (current results: {label})",
            report.exported
        )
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
pub(crate) fn required_adif_path(input: &str) -> Result<PathBuf, Box<dyn Error>> {
    if input.trim().is_empty() {
        return Err("Enter an ADIF file path".into());
    }
    // `~`/relative normalized the same for import and export (finding 35).
    let path = super::paths::normalize_user_path(input)?;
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
    fn preview_warns_about_future_qsos_without_rejecting_them() {
        let directory = temporary_directory("future");
        fs::create_dir_all(&directory).unwrap();
        let repository = QsoRepository::open(&directory.join("logbook.sqlite3")).unwrap();
        // One past QSO, two future ones (well past the 24h tolerance),
        // one invalid record that must not be counted as future.
        let parsed = parse_bytes(
            b"<CALL:6>PY2ABC<QSO_DATE:8>20231114<TIME_ON:6>221320<FREQ:6>14.074<MODE:3>FT8<EOR>\
              <CALL:6>PU2XYZ<QSO_DATE:8>20990101<TIME_ON:6>120000<FREQ:6>14.074<MODE:3>FT8<EOR>\
              <CALL:6>PU2ZZZ<QSO_DATE:8>20990102<TIME_ON:6>120000<FREQ:6>14.074<MODE:3>FT8<EOR>\
              <CALL:6>BROKEN<QSO_DATE:8>20990103<TIME_ON:6>120000<MODE:3>FT8<EOR>",
        )
        .unwrap();
        let plan = repository.prepare_adif_import(&parsed.document).unwrap();
        let outcome = preview_outcome(plan, &parsed);
        assert_eq!(outcome.future_qsos, 2);
        assert_eq!(outcome.new_qsos, 3);
        assert_eq!(outcome.status_kind, STATUS_WARNING);
        assert!(
            outcome
                .status_message
                .contains("2 QSO(s) are dated in the future"),
            "{}",
            outcome.status_message
        );
        drop(repository);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn validates_adif_file_paths() {
        assert!(required_adif_path("/tmp/log.adi").is_ok());
        assert!(required_adif_path("/tmp/log.ADIF").is_ok());
        assert!(required_adif_path("").is_err());
        assert!(required_adif_path("/tmp/log.txt").is_err());
        // Relative and ~/ paths normalize to absolute (finding 35).
        assert!(required_adif_path("log.adi").unwrap().is_absolute());
        assert!(required_adif_path("~/log.adi").unwrap().is_absolute());
        assert!(required_adif_path("~other/log.adi").is_err());
    }
}
