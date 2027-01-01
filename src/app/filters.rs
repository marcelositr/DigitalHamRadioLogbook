use super::*;

// Audit finding 32: search/filter/clear must not mutate the UI before
// the refresh succeeds. The applied-filter banner (`active-filter` /
// `filters-applied`) is synced from the effective query inside
// `refresh_qso_list` after a successful refresh; these handlers only
// collapse the panel, clear fields and report status after success.
// On failure the previous query is restored and the fields/banner
// keep describing the view still on screen. Success statuses name
// the effective query (`LogbookQuery::describe`) because that is
// exactly what "Export current results" exports.

pub(crate) fn connect_dmr_filter_handlers(
    ui: &MainWindow,
    repository: &Rc<QsoRepository>,
    state: &SharedLogbookViewState,
) {
    let weak_ui = ui.as_weak();
    let filter_repository = Rc::clone(repository);
    let filter_state = Rc::clone(state);
    ui.on_filter_dmr(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let result = (|| -> Result<(), Box<dyn Error>> {
            let filter = DmrFilter {
                dmr_id: parse_optional_positive_u32(
                    ui.get_dmr_filter_id_text().as_str(),
                    "DMR ID",
                )?,
                talkgroup: parse_optional_positive_u32(
                    ui.get_dmr_filter_talkgroup_text().as_str(),
                    "Talkgroup",
                )?,
                network: optional_filter_text(ui.get_dmr_filter_network_text().as_str()),
                repeater: optional_filter_text(ui.get_dmr_filter_repeater_text().as_str()),
                hotspot: optional_filter_text(ui.get_dmr_filter_hotspot_text().as_str()),
                timeslot: parse_optional_timeslot(ui.get_dmr_filter_timeslot_text().as_str())?,
            };
            let previous_state = filter_state.borrow().clone();
            {
                let mut state = filter_state.borrow_mut();
                state.query = LogbookQuery::Dmr(filter);
                state.offset = 0;
            }
            if let Err(error) = refresh_qso_list(&ui, &filter_repository, &filter_state) {
                *filter_state.borrow_mut() = previous_state;
                return Err(error);
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                ui.set_filters_expanded(false);
                set_status(
                    &ui,
                    format!(
                        "DMR filters applied — current results: {}",
                        filter_state.borrow().query.describe()
                    ),
                    STATUS_SUCCESS,
                );
            }
            Err(error) => set_status(
                &ui,
                format!("Could not filter DMR QSOs: {error}"),
                STATUS_ERROR,
            ),
        }
    });

    let weak_ui = ui.as_weak();
    let clear_repository = Rc::clone(repository);
    let clear_state = Rc::clone(state);
    ui.on_clear_dmr_filter(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let previous_state = clear_state.borrow().clone();
        {
            let mut state = clear_state.borrow_mut();
            state.query = LogbookQuery::General(ui.get_search_text().to_string());
            state.offset = 0;
        }
        match refresh_qso_list(&ui, &clear_repository, &clear_state) {
            Ok(()) => {
                // Fields are cleared only after the unfiltered view
                // is actually on screen; on failure they keep the
                // values of the filter still in effect.
                clear_dmr_filter_fields(&ui);
                ui.set_filters_expanded(false);
                set_status(
                    &ui,
                    format!(
                        "DMR filters cleared — current results: {}",
                        clear_state.borrow().query.describe()
                    ),
                    STATUS_INFO,
                );
            }
            Err(error) => {
                *clear_state.borrow_mut() = previous_state;
                set_status(&ui, format!("Could not reload QSOs: {error}"), STATUS_ERROR);
            }
        }
    });
}

fn clear_dmr_filter_fields(ui: &MainWindow) {
    ui.set_dmr_filter_id_text("".into());
    ui.set_dmr_filter_talkgroup_text("".into());
    ui.set_dmr_filter_network_text("".into());
    ui.set_dmr_filter_repeater_text("".into());
    ui.set_dmr_filter_hotspot_text("".into());
    ui.set_dmr_filter_timeslot_text("".into());
}

fn parse_optional_positive_u32(
    input: &str,
    field_name: &str,
) -> Result<Option<u32>, Box<dyn Error>> {
    if input.trim().is_empty() {
        return Ok(None);
    }
    let value = input
        .trim()
        .parse::<u32>()
        .map_err(|_| format!("{field_name} must be a positive integer"))?;
    if value == 0 {
        return Err(format!("{field_name} must be a positive integer").into());
    }
    Ok(Some(value))
}

fn parse_optional_timeslot(input: &str) -> Result<Option<u8>, Box<dyn Error>> {
    if input.trim().is_empty() {
        return Ok(None);
    }
    match input.trim().parse::<u8>() {
        Ok(value @ 1..=2) => Ok(Some(value)),
        _ => Err("Timeslot filter must be 1 or 2".into()),
    }
}

fn optional_filter_text(input: &str) -> Option<String> {
    let input = input.trim();
    (!input.is_empty()).then(|| input.to_owned())
}

pub(crate) fn connect_ft8_filter_handlers(
    ui: &MainWindow,
    repository: &Rc<QsoRepository>,
    state: &SharedLogbookViewState,
) {
    let weak_ui = ui.as_weak();
    let filter_repository = Rc::clone(repository);
    let filter_state = Rc::clone(state);
    ui.on_filter_ft8(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let result = (|| -> Result<(), Box<dyn Error>> {
            let filter = Ft8Filter {
                callsign: optional_filter_text(ui.get_ft8_filter_callsign_text().as_str()),
                grid: optional_filter_text(ui.get_ft8_filter_grid_text().as_str()),
                band: optional_filter_text(ui.get_ft8_filter_band_text().as_str()),
                minimum_snr_received_db: parse_optional_snr(
                    ui.get_ft8_filter_min_snr_text().as_str(),
                )?,
                maximum_snr_received_db: parse_optional_snr(
                    ui.get_ft8_filter_max_snr_text().as_str(),
                )?,
                start_utc: parse_optional_utc_datetime(ui.get_ft8_filter_start_text().as_str())?,
                end_utc: parse_optional_utc_datetime(ui.get_ft8_filter_end_text().as_str())?,
            };
            validate_ft8_filter_ranges(&filter)?;
            let previous_state = filter_state.borrow().clone();
            {
                let mut state = filter_state.borrow_mut();
                state.query = LogbookQuery::Ft8(filter);
                state.offset = 0;
            }
            if let Err(error) = refresh_qso_list(&ui, &filter_repository, &filter_state) {
                *filter_state.borrow_mut() = previous_state;
                return Err(error);
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                ui.set_filters_expanded(false);
                set_status(
                    &ui,
                    format!(
                        "FT8 filters applied — current results: {}",
                        filter_state.borrow().query.describe()
                    ),
                    STATUS_SUCCESS,
                );
            }
            Err(error) => set_status(
                &ui,
                format!("Could not filter FT8 QSOs: {error}"),
                STATUS_ERROR,
            ),
        }
    });

    let weak_ui = ui.as_weak();
    let clear_repository = Rc::clone(repository);
    let clear_state = Rc::clone(state);
    ui.on_clear_ft8_filter(move || {
        let Some(ui) = weak_ui.upgrade() else {
            return;
        };
        let previous_state = clear_state.borrow().clone();
        {
            let mut state = clear_state.borrow_mut();
            state.query = LogbookQuery::General(ui.get_search_text().to_string());
            state.offset = 0;
        }
        match refresh_qso_list(&ui, &clear_repository, &clear_state) {
            Ok(()) => {
                // Fields are cleared only after the unfiltered view
                // is actually on screen; on failure they keep the
                // values of the filter still in effect.
                clear_ft8_filter_fields(&ui);
                ui.set_filters_expanded(false);
                set_status(
                    &ui,
                    format!(
                        "FT8 filters cleared — current results: {}",
                        clear_state.borrow().query.describe()
                    ),
                    STATUS_INFO,
                );
            }
            Err(error) => {
                *clear_state.borrow_mut() = previous_state;
                set_status(&ui, format!("Could not reload QSOs: {error}"), STATUS_ERROR);
            }
        }
    });
}

pub(crate) fn connect_dstar_filter_handlers(
    ui: &MainWindow,
    repository: &Rc<QsoRepository>,
    state: &SharedLogbookViewState,
) {
    let weak_ui = ui.as_weak();
    let filter_repository = Rc::clone(repository);
    let filter_state = Rc::clone(state);
    ui.on_filter_dstar(move || {
        let Some(ui) = weak_ui.upgrade() else { return };
        let filter = DstarFilter {
            reflector: optional_filter_text(ui.get_dstar_filter_reflector_text().as_str()),
            module: optional_filter_text(ui.get_dstar_filter_module_text().as_str()),
            rpt1: optional_filter_text(ui.get_dstar_filter_rpt1_text().as_str()),
        };
        let previous_state = filter_state.borrow().clone();
        {
            let mut state = filter_state.borrow_mut();
            state.query = LogbookQuery::Dstar(filter);
            state.offset = 0;
        }
        match refresh_qso_list(&ui, &filter_repository, &filter_state) {
            Ok(()) => {
                ui.set_filters_expanded(false);
                set_status(
                    &ui,
                    format!(
                        "D-STAR filters applied — current results: {}",
                        filter_state.borrow().query.describe()
                    ),
                    STATUS_SUCCESS,
                );
            }
            Err(error) => {
                *filter_state.borrow_mut() = previous_state;
                set_status(
                    &ui,
                    format!("Could not filter D-STAR QSOs: {error}"),
                    STATUS_ERROR,
                );
            }
        }
    });

    let weak_ui = ui.as_weak();
    let clear_repository = Rc::clone(repository);
    let clear_state = Rc::clone(state);
    ui.on_clear_dstar_filter(move || {
        let Some(ui) = weak_ui.upgrade() else { return };
        let previous_state = clear_state.borrow().clone();
        {
            let mut state = clear_state.borrow_mut();
            state.query = LogbookQuery::General(ui.get_search_text().to_string());
            state.offset = 0;
        }
        match refresh_qso_list(&ui, &clear_repository, &clear_state) {
            Ok(()) => {
                // Fields are cleared only after the unfiltered view
                // is actually on screen; on failure they keep the
                // values of the filter still in effect.
                clear_dstar_filter_fields(&ui);
                ui.set_filters_expanded(false);
                set_status(
                    &ui,
                    format!(
                        "D-STAR filters cleared — current results: {}",
                        clear_state.borrow().query.describe()
                    ),
                    STATUS_INFO,
                );
            }
            Err(error) => {
                *clear_state.borrow_mut() = previous_state;
                set_status(&ui, format!("Could not reload QSOs: {error}"), STATUS_ERROR);
            }
        }
    });
}

pub(crate) fn connect_ysf_filter_handlers(
    ui: &MainWindow,
    repository: &Rc<QsoRepository>,
    state: &SharedLogbookViewState,
) {
    let weak_ui = ui.as_weak();
    let filter_repository = Rc::clone(repository);
    let filter_state = Rc::clone(state);
    ui.on_filter_ysf(move || {
        let Some(ui) = weak_ui.upgrade() else { return };
        let result = (|| -> Result<(), Box<dyn Error>> {
            let filter = YsfFilter {
                room: optional_filter_text(ui.get_ysf_filter_room_text().as_str()),
                wires_x_node: optional_filter_text(ui.get_ysf_filter_node_text().as_str()),
                dg_id: parse_optional_dg_id(ui.get_ysf_filter_dg_id_text().as_str())?,
            };
            let previous_state = filter_state.borrow().clone();
            {
                let mut state = filter_state.borrow_mut();
                state.query = LogbookQuery::Ysf(filter);
                state.offset = 0;
            }
            if let Err(error) = refresh_qso_list(&ui, &filter_repository, &filter_state) {
                *filter_state.borrow_mut() = previous_state;
                return Err(error);
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                ui.set_filters_expanded(false);
                set_status(
                    &ui,
                    format!(
                        "YSF/C4FM filters applied — current results: {}",
                        filter_state.borrow().query.describe()
                    ),
                    STATUS_SUCCESS,
                );
            }
            Err(error) => set_status(
                &ui,
                format!("Could not filter YSF/C4FM QSOs: {error}"),
                STATUS_ERROR,
            ),
        }
    });

    let weak_ui = ui.as_weak();
    let clear_repository = Rc::clone(repository);
    let clear_state = Rc::clone(state);
    ui.on_clear_ysf_filter(move || {
        let Some(ui) = weak_ui.upgrade() else { return };
        let previous_state = clear_state.borrow().clone();
        {
            let mut state = clear_state.borrow_mut();
            state.query = LogbookQuery::General(ui.get_search_text().to_string());
            state.offset = 0;
        }
        match refresh_qso_list(&ui, &clear_repository, &clear_state) {
            Ok(()) => {
                // Fields are cleared only after the unfiltered view
                // is actually on screen; on failure they keep the
                // values of the filter still in effect.
                clear_ysf_filter_fields(&ui);
                ui.set_filters_expanded(false);
                set_status(
                    &ui,
                    format!(
                        "YSF/C4FM filters cleared — current results: {}",
                        clear_state.borrow().query.describe()
                    ),
                    STATUS_INFO,
                );
            }
            Err(error) => {
                *clear_state.borrow_mut() = previous_state;
                set_status(&ui, format!("Could not reload QSOs: {error}"), STATUS_ERROR);
            }
        }
    });
}

fn parse_optional_dg_id(input: &str) -> Result<Option<u8>, Box<dyn Error>> {
    if input.trim().is_empty() {
        return Ok(None);
    }
    match input.trim().parse::<u8>() {
        Ok(value @ 0..=99) => Ok(Some(value)),
        _ => Err("DG-ID filter must be between 0 and 99".into()),
    }
}

fn clear_dstar_filter_fields(ui: &MainWindow) {
    ui.set_dstar_filter_reflector_text("".into());
    ui.set_dstar_filter_module_text("".into());
    ui.set_dstar_filter_rpt1_text("".into());
}

fn clear_ysf_filter_fields(ui: &MainWindow) {
    ui.set_ysf_filter_room_text("".into());
    ui.set_ysf_filter_node_text("".into());
    ui.set_ysf_filter_dg_id_text("".into());
}

fn clear_ft8_filter_fields(ui: &MainWindow) {
    ui.set_ft8_filter_callsign_text("".into());
    ui.set_ft8_filter_grid_text("".into());
    ui.set_ft8_filter_band_text("".into());
    ui.set_ft8_filter_min_snr_text("".into());
    ui.set_ft8_filter_max_snr_text("".into());
    ui.set_ft8_filter_start_text("".into());
    ui.set_ft8_filter_end_text("".into());
}

fn parse_optional_snr(input: &str) -> Result<Option<i16>, Box<dyn Error>> {
    if input.trim().is_empty() {
        return Ok(None);
    }
    let snr = input
        .trim()
        .parse::<i16>()
        .map_err(|_| "SNR filter must be an integer")?;
    if !(-50..=50).contains(&snr) {
        return Err("SNR filter must be between -50 and 50 dB".into());
    }
    Ok(Some(snr))
}

fn validate_ft8_filter_ranges(filter: &Ft8Filter) -> Result<(), Box<dyn Error>> {
    if matches!(
        (filter.minimum_snr_received_db, filter.maximum_snr_received_db),
        (Some(minimum), Some(maximum)) if minimum > maximum
    ) {
        return Err("Minimum SNR cannot exceed maximum SNR".into());
    }
    if matches!(
        (filter.start_utc, filter.end_utc),
        (Some(start), Some(end)) if start > end
    ) {
        return Err("Start UTC cannot be after end UTC".into());
    }
    Ok(())
}

fn parse_optional_utc_datetime(input: &str) -> Result<Option<i64>, Box<dyn Error>> {
    if input.trim().is_empty() {
        Ok(None)
    } else {
        parse_utc_datetime(input).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_optional_dmr_filters() {
        assert_eq!(parse_optional_positive_u32("724", "TG").unwrap(), Some(724));
        assert_eq!(parse_optional_positive_u32("", "TG").unwrap(), None);
        assert!(parse_optional_positive_u32("0", "TG").is_err());
        assert_eq!(parse_optional_timeslot("2").unwrap(), Some(2));
        assert!(parse_optional_timeslot("3").is_err());
        assert_eq!(
            optional_filter_text(" network ").as_deref(),
            Some("network")
        );
        assert_eq!(parse_optional_snr("-18").unwrap(), Some(-18));
        assert!(parse_optional_snr("-60").is_err());
        assert_eq!(parse_optional_utc_datetime("").unwrap(), None);
        assert_eq!(parse_optional_dg_id(" 0 ").unwrap(), Some(0));
        assert_eq!(parse_optional_dg_id("99").unwrap(), Some(99));
        assert!(parse_optional_dg_id("100").is_err());
        assert!(validate_ft8_filter_ranges(&Ft8Filter {
            start_utc: Some(2),
            end_utc: Some(1),
            ..Default::default()
        })
        .is_err());
    }
}
