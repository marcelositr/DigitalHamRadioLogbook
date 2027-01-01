use std::cell::RefCell;
use std::env;
use std::error::Error;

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

fn main() -> Result<(), Box<dyn Error>> {
    logging::info(concat!("starting version ", env!("CARGO_PKG_VERSION")));
    let database_path = database_path()?;
    let config_path = config_path()?;
    // Single instance: a second copy would silently overwrite the first
    // one's config saves and QSO edits. The guard lives until main returns.
    let database_directory = database_path
        .parent()
        .ok_or("database path has no parent directory")?
        .to_path_buf();
    let _instance_lock = InstanceLock::acquire(&database_directory).inspect_err(|error| {
        logging::error(&format!("refusing to start a second instance: {error}"));
    })?;
    let database_existed = database_path.exists();
    let app_config = Rc::new(RefCell::new(config::load(&config_path)?));
    let repository = Rc::new(QsoRepository::open(&database_path)?);
    logging::info("database opened and migrations completed");
    // From now on a missing database file means it disappeared, not a
    // first run (see app::paths).
    let mut startup_warning: Option<String> = None;
    if let Err(error) = mark_installation(&database_path) {
        logging::error(&format!("could not write installation marker: {error}"));
        startup_warning = Some(format!("Could not write installation marker: {error}"));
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
                startup_warning = Some(format!("Automatic snapshot failed: {error}"));
            }
        }
    }
    let ui = MainWindow::new()?;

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
    if let Some(warning) = startup_warning {
        set_status(&ui, warning, STATUS_WARNING);
    }
    ui.set_datetime_text(format_utc_datetime(current_utc_timestamp()?)?.into());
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
    connect_adif_handlers(&ui, &repository, &pending_adif_plan, &logbook_state);
    connect_backup_handler(&ui, &repository, database_path);
    connect_editor_navigation_handlers(&ui, &editor_baseline);
    connect_close_handlers(
        &ui,
        &app_config,
        config_path,
        &editor_baseline,
        &pending_adif_plan,
    );

    ui.run()?;
    logging::info("application stopped");
    Ok(())
}
