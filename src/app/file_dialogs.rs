use super::*;

/// A path chosen in a file dialog, validated for the text fields and the
/// configuration file, which both hold UTF-8 strings.
struct SelectedPath {
    text: String,
    directory_text: Option<String>,
}

/// Validate a dialog-chosen path (audit finding 35). A non-UTF-8 path
/// used to be mangled by `to_string_lossy` into a *different* path that
/// then failed confusingly or, worse, pointed somewhere else; now it is
/// refused with a clear message and nothing is changed.
fn selected_path(ui: &MainWindow, path: &Path) -> Option<SelectedPath> {
    match validate_selected_path(path) {
        Some(selected) => Some(selected),
        None => {
            logging::error("file dialog returned a non-UTF-8 path; refusing it");
            set_status(
                ui,
                "The selected path is not valid UTF-8 and cannot be used. \
                 Rename the file or folder (or move it) so its path is valid \
                 UTF-8, then select it again.",
                STATUS_ERROR,
            );
            None
        }
    }
}

fn validate_selected_path(path: &Path) -> Option<SelectedPath> {
    let text = path.to_str()?;
    Some(SelectedPath {
        text: text.to_owned(),
        // The parent of a UTF-8 path is UTF-8 too.
        directory_text: path
            .parent()
            .and_then(|parent| parent.to_str())
            .map(str::to_owned),
    })
}

/// Remember the folder a file was chosen from, so the next dialog opens
/// there. Returns false when saving failed (status already reported).
fn remember_directory(
    ui: &MainWindow,
    app_config: &Rc<RefCell<AppConfig>>,
    config_path: &Path,
    directory_text: Option<String>,
    update: impl FnOnce(&mut AppConfig, String),
    selected_message: &str,
) -> bool {
    if let Some(directory) = directory_text {
        let mut updated = app_config.borrow().clone();
        update(&mut updated, directory);
        if let Err(error) = config::save(config_path, &updated) {
            set_status(
                ui,
                format!("{selected_message}, but could not remember folder: {error}"),
                STATUS_WARNING,
            );
            return false;
        }
        *app_config.borrow_mut() = updated;
    }
    true
}

pub(crate) fn connect_file_dialog_handlers(
    ui: &MainWindow,
    app_config: &Rc<RefCell<AppConfig>>,
    config_path: PathBuf,
) {
    let weak_ui = ui.as_weak();
    let import_config = Rc::clone(app_config);
    let import_config_path = config_path.clone();
    ui.on_choose_adif_import(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let mut dialog = FileDialog::new()
            .set_title("Select an ADIF file to import")
            .add_filter("ADIF logbook", &["adi", "adif"]);
        if let Some(directory) = config::OperationalConfig::existing_directory(
            &import_config.borrow().operational.adif_import_directory,
        ) {
            dialog = dialog.set_directory(directory);
        }
        if let Some(path) = dialog.pick_file() {
            let Some(selected) = selected_path(&ui, &path) else {
                return;
            };
            ui.set_adif_path_text(selected.text.into());
            if remember_directory(
                &ui,
                &import_config,
                &import_config_path,
                selected.directory_text,
                |config, directory| config.operational.adif_import_directory = directory,
                "ADIF selected",
            ) {
                set_status(&ui, "ADIF import file selected", STATUS_INFO);
            }
        }
    });

    let weak_ui = ui.as_weak();
    let export_config = Rc::clone(app_config);
    let export_config_path = config_path.clone();
    ui.on_choose_adif_export(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let mut dialog = FileDialog::new()
            .set_title("Choose the ADIF export destination")
            .set_file_name(suggested_filename("logbook", "adi"))
            .add_filter("ADIF logbook", &["adi", "adif"]);
        if let Some(directory) = config::OperationalConfig::existing_directory(
            &export_config.borrow().operational.adif_export_directory,
        ) {
            dialog = dialog.set_directory(directory);
        }
        if let Some(path) = dialog.save_file() {
            let Some(selected) = selected_path(&ui, &path) else {
                return;
            };
            ui.set_adif_path_text(selected.text.into());
            if remember_directory(
                &ui,
                &export_config,
                &export_config_path,
                selected.directory_text,
                |config, directory| config.operational.adif_export_directory = directory,
                "Destination selected",
            ) {
                set_status(&ui, "ADIF export destination selected", STATUS_INFO);
            }
        }
    });

    let weak_ui = ui.as_weak();
    let backup_config = Rc::clone(app_config);
    ui.on_choose_backup_destination(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let mut dialog = FileDialog::new()
            .set_title("Choose the database backup destination")
            .set_file_name(suggested_filename("logbook-backup", "sqlite3"))
            .add_filter("SQLite database", &["sqlite3"]);
        if let Some(directory) = config::OperationalConfig::existing_directory(
            &backup_config.borrow().operational.backup_directory,
        ) {
            dialog = dialog.set_directory(directory);
        }
        if let Some(path) = dialog.save_file() {
            let Some(selected) = selected_path(&ui, &path) else {
                return;
            };
            ui.set_backup_path_text(selected.text.into());
            if remember_directory(
                &ui,
                &backup_config,
                &config_path,
                selected.directory_text,
                |config, directory| config.operational.backup_directory = directory,
                "Destination selected",
            ) {
                set_status(&ui, "Backup destination selected", STATUS_INFO);
            }
        }
    });
}

pub(crate) fn suggested_filename(prefix: &str, extension: &str) -> String {
    let date = DateTime::<Utc>::from(SystemTime::now()).format("%Y-%m-%d");
    format!("{prefix}-{date}.{extension}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Finding 35: dialog paths that are not UTF-8 are refused, not
    /// lossy-mangled into a different path.
    #[cfg(unix)]
    #[test]
    fn non_utf8_dialog_path_is_refused_not_mangled() {
        use std::os::unix::ffi::OsStrExt;
        let path = PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/log-\xff.adi"));
        assert!(validate_selected_path(&path).is_none());

        let selected = validate_selected_path(Path::new("/tmp/configuração/log.adi")).unwrap();
        assert_eq!(selected.text, "/tmp/configuração/log.adi");
        assert_eq!(
            selected.directory_text.as_deref(),
            Some("/tmp/configuração")
        );
    }
}
