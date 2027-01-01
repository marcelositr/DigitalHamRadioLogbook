use std::cell::RefCell;
use std::env;
use std::error::Error;
use std::process::ExitCode;

use std::rc::Rc;

use digital_ham_radio_logbook::config;
use digital_ham_radio_logbook::database::{AdifImportPlan, QsoRepository};
use digital_ham_radio_logbook::logging;
use slint::ComponentHandle;

// Slint-generated code contains unsafe; allow it only inside this module.
#[allow(unsafe_code)]
mod ui {
    slint::include_modules!();
}
use ui::*;

// Startup-error window (audit finding 17). It is embedded here instead of
// living in `ui/` so it needs no wiring in `ui/app.slint`/`build.rs`;
// moving it to `ui/startup-error.slint` later is a pure relocation.
#[allow(unsafe_code)]
mod startup_error_ui {
    slint::slint! {
        #[edition = "1.19"]
        import { Button, VerticalBox } from "std-widgets.slint";

        export component StartupErrorWindow inherits Window {
            in property <string> message;
            callback close-clicked();

            title: "Digital Ham Radio Logbook — could not start";
            preferred-width: 560px;
            preferred-height: 320px;

            VerticalBox {
                padding: 16px;
                spacing: 12px;

                Text {
                    text: "The application could not start";
                    font-size: 18px;
                    font-weight: 700;
                }
                Text {
                    text: root.message;
                    wrap: word-wrap;
                    vertical-alignment: top;
                    vertical-stretch: 1;
                }
                HorizontalLayout {
                    alignment: end;
                    Button {
                        text: "Close";
                        primary: true;
                        clicked => { root.close-clicked(); }
                    }
                }
            }
        }
    }
}
use startup_error_ui::StartupErrorWindow;

mod app;

use app::adif::connect_adif_handlers;
use app::backup::{connect_backup_handler, take_rotating_snapshot};
use app::datetime_frequency::{current_utc_timestamp, format_utc_datetime};
use app::editor_navigation::{connect_editor_navigation_handlers, editor_snapshot};
use app::file_dialogs::connect_file_dialog_handlers;
use app::filters::{
    connect_dmr_filter_handlers, connect_dstar_filter_handlers, connect_ft8_filter_handlers,
    connect_ysf_filter_handlers,
};
use app::instance::InstanceLock;
use app::paths::{config_path, database_path, mark_installation};
use app::qso_editor::{connect_mode_handler, connect_save_handler};
use app::qso_list::{
    connect_delete_handler, connect_pagination_handlers, connect_search_handler, refresh_qso_list,
    LogbookViewState,
};
use app::settings_close::{
    connect_appearance_handler, connect_close_handlers, connect_external_link_handlers,
    connect_station_config_handler,
};
use app::status::{set_status, STATUS_ERROR, STATUS_WARNING};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            // Launched from a desktop icon there is no terminal: the
            // failure must be visible in a window, not only on stderr
            // (audit finding 17).
            logging::error(&format!("startup failed: {message}"));
            eprintln!("Digital Ham Radio Logbook could not start:\n{message}");
            show_startup_error(&message);
            ExitCode::FAILURE
        }
    }
}

fn show_startup_error(message: &str) {
    let window = match StartupErrorWindow::new() {
        Ok(window) => window,
        Err(error) => {
            // No display at all: stderr above is the last resort.
            eprintln!("could not open the startup error window either: {error}");
            return;
        }
    };
    window.set_message(message.into());
    let weak = window.as_weak();
    window.on_close_clicked(move || {
        if let Some(window) = weak.upgrade() {
            let _ = window.window().hide();
        }
    });
    if let Err(error) = window.run() {
        eprintln!("startup error window failed: {error}");
    }
}

/// Build a user-facing startup failure: what happened, the path involved
/// (inside `error`), what to do about it, and where the log file is.
fn startup_failure(context: &str, error: &dyn Error, guidance: &str) -> String {
    let mut message = format!("{context}: {error}\n\n{guidance}");
    if let Some(log_path) = logging::log_file_path() {
        message.push_str(&format!(
            "\n\nDetails were logged to {}.",
            log_path.display()
        ));
    }
    message
}

fn run() -> Result<(), String> {
    logging::info(concat!("starting version ", env!("CARGO_PKG_VERSION")));
    let database_path = database_path().map_err(|error| {
        startup_failure(
            "Could not prepare the logbook location",
            error.as_ref(),
            "Check that HOME is set to an absolute path and that \
             XDG_DATA_HOME (if set) is absolute and writable, then start \
             the application again. Your logbook file was not modified.",
        )
    })?;
    let config_path = config_path().map_err(|error| {
        startup_failure(
            "Could not determine the configuration location",
            error.as_ref(),
            "Check that HOME is set to an absolute path and that \
             XDG_CONFIG_HOME (if set) is absolute, then start the \
             application again.",
        )
    })?;
    // Single instance: a second copy would silently overwrite the first
    // one's config saves and QSO edits. The guard lives until run returns.
    let database_directory = database_path
        .parent()
        .ok_or_else(|| "database path has no parent directory".to_owned())?
        .to_path_buf();
    let _instance_lock = InstanceLock::acquire(&database_directory).map_err(|error| {
        startup_failure(
            "Could not start",
            error.as_ref(),
            "Close the other copy of the application first, then try again.",
        )
    })?;
    // From here on, mirror the log to a file next to the database so a
    // failure launched from an icon still leaves a trace (finding 38).
    let mut startup_warnings: Vec<String> = Vec::new();
    match logging::init_file_log(&database_directory) {
        Ok(log_path) => {
            logging::info(&format!("logging to {}", log_path.display()));
        }
        Err(error) => {
            logging::error(&format!("could not open the log file: {error}"));
            startup_warnings.push(format!(
                "Could not open the log file in {}: {error}",
                database_directory.display()
            ));
        }
    }
    let database_existed = database_path.exists();
    // A corrupt configuration is quarantined and replaced by defaults
    // with a visible warning instead of aborting startup (finding 17).
    let loaded_config = config::load(&config_path).map_err(|error| {
        startup_failure(
            &format!("Could not load the configuration {}", config_path.display()),
            error.as_ref(),
            "Check the file and its permissions, or rename it and start \
             again to begin with default settings. Your logbook was not \
             touched.",
        )
    })?;
    if let Some(warning) = loaded_config.warning {
        startup_warnings.push(warning);
    }
    let app_config = Rc::new(RefCell::new(loaded_config.config));
    let repository = Rc::new(QsoRepository::open(&database_path).map_err(|error| {
        startup_failure(
            &format!(
                "Could not open the logbook database {}",
                database_path.display()
            ),
            &error,
            "The database file was left as it is. Check that it is a \
             readable/writable SQLite database, restore a backup or a \
             snapshot from the snapshots folder next to it, or move the \
             file aside to start with an empty logbook.",
        )
    })?);
    logging::info("database opened and migrations completed");
    // From now on a missing database file means it disappeared, not a
    // first run (see app::paths).
    if let Err(error) = mark_installation(&database_path) {
        logging::error(&format!("could not write installation marker: {error}"));
        startup_warnings.push(format!("Could not write installation marker: {error}"));
    }
    // Automatic rotating snapshot next to the database (retention and
    // minimum interval in app::backup). Skipped on first run and never
    // fatal: a failed snapshot warns, it does not block the logbook.
    if database_existed {
        match take_rotating_snapshot(&repository, &database_path) {
            Ok(Some(snapshot)) => {
                logging::info(&format!(
                    "rotating snapshot created: {}",
                    snapshot.display()
                ));
            }
            Ok(None) => {}
            Err(error) => {
                logging::error(&format!("rotating snapshot failed: {error}"));
                startup_warnings.push(format!("Automatic snapshot failed: {error}"));
            }
        }
    }
    let ui = MainWindow::new().map_err(|error| {
        startup_failure(
            "Could not create the main window",
            &error,
            "Check that a graphical session is available, then start the \
             application again.",
        )
    })?;

    ui.global::<Appearance>()
        .set_color_scheme_index(app_config.borrow().appearance.color_scheme_index());
    ui.set_local_callsign_text(app_config.borrow().station.callsign.clone().into());
    ui.set_callsign_url_text(
        app_config
            .borrow()
            .external_links
            .callsign_url
            .clone()
            .into(),
    );
    ui.set_grid_url_text(app_config.borrow().external_links.grid_url.clone().into());
    ui.set_active_page(app_config.borrow().operational.sanitized_active_page());
    ui.set_active_filter(app_config.borrow().operational.sanitized_active_filter());
    ui.set_filters_expanded(app_config.borrow().operational.filters_expanded);
    if app_config.borrow().station.callsign.is_empty() {
        set_status(&ui, "Configure the local station callsign", STATUS_WARNING);
    }
    if !startup_warnings.is_empty() {
        set_status(&ui, startup_warnings.join(" "), STATUS_WARNING);
    }
    let datetime_text = current_utc_timestamp()
        .and_then(format_utc_datetime)
        .map_err(|error| {
            startup_failure(
                "Could not determine the current UTC time",
                error.as_ref(),
                "Check the system clock, then start the application again.",
            )
        })?;
    ui.set_datetime_text(datetime_text.into());
    let logbook_state = Rc::new(RefCell::new(LogbookViewState::default()));
    // A failed initial refresh (e.g. one inconsistent QSO) must not kill
    // the application before the window opens: the user needs the UI to
    // run the data health check and restore a backup.
    if let Err(error) = refresh_qso_list(&ui, &repository, &logbook_state) {
        logging::error(&format!("initial logbook refresh failed: {error}"));
        set_status(
            &ui,
            format!(
                "Could not load the logbook: {error}. Run the data health check or verify/restore a backup."
            ),
            STATUS_ERROR,
        );
    }
    let editor_baseline = Rc::new(RefCell::new(editor_snapshot(&ui)));
    let pending_adif_plan = Rc::new(RefCell::new(None::<AdifImportPlan>));
    connect_appearance_handler(&ui, &app_config, config_path.clone());
    connect_station_config_handler(&ui, &app_config, config_path.clone());
    connect_mode_handler(&ui);
    connect_external_link_handlers(&ui, &app_config, config_path.clone());
    connect_save_handler(&ui, &repository, &logbook_state, &editor_baseline);
    connect_search_handler(&ui, &repository, &logbook_state);
    connect_dmr_filter_handlers(&ui, &repository, &logbook_state);
    connect_ft8_filter_handlers(&ui, &repository, &logbook_state);
    connect_dstar_filter_handlers(&ui, &repository, &logbook_state);
    connect_ysf_filter_handlers(&ui, &repository, &logbook_state);
    connect_delete_handler(&ui, &repository, &logbook_state);
    connect_pagination_handlers(&ui, &repository, &logbook_state);
    connect_file_dialog_handlers(&ui, &app_config, config_path.clone());
    // Background worker for heavy jobs (finding 16, another slice); the
    // handlers that use it open their own repository connection inside
    // the worker thread.
    let worker = app::worker::Worker::new();
    app::worker::connect_cancel_handler(&ui, &worker);
    connect_adif_handlers(
        &ui,
        &repository,
        &pending_adif_plan,
        &logbook_state,
        database_path.clone(),
        &worker,
    );
    connect_backup_handler(&ui, database_path, &worker);
    connect_editor_navigation_handlers(&ui, &editor_baseline);
    connect_close_handlers(
        &ui,
        &app_config,
        config_path,
        &editor_baseline,
        &pending_adif_plan,
    );

    ui.run().map_err(|error| {
        startup_failure(
            "The main window closed with an error",
            &error,
            "Start the application again; if it keeps happening, check the \
             log file.",
        )
    })?;
    logging::info("application stopped");
    Ok(())
}
