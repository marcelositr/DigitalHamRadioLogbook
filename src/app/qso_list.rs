use super::*;
use digital_ham_radio_logbook::database::{QsoListItem, QsoPage, DEFAULT_PAGE_SIZE};
use digital_ham_radio_logbook::domain::ModeMetadata;

#[derive(Debug, Clone)]
pub(crate) enum LogbookQuery {
    General(String),
    Dmr(DmrFilter),
    Ft8(Ft8Filter),
    Dstar(DstarFilter),
    Ysf(YsfFilter),
}

#[derive(Debug, Clone)]
pub(crate) struct LogbookViewState {
    pub(crate) query: LogbookQuery,
    pub(crate) offset: usize,
}

impl LogbookQuery {
    /// Index of the specialized filter kind (0 = general search), as
    /// used by the `active-filter` UI property. This is the *applied*
    /// filter, never the filter panel tab the user is browsing.
    pub(crate) fn filter_kind(&self) -> i32 {
        match self {
            Self::General(_) => 0,
            Self::Dmr(_) => 1,
            Self::Ft8(_) => 2,
            Self::Dstar(_) => 3,
            Self::Ysf(_) => 4,
        }
    }

    /// Human-readable label of the effective query (audit finding 32):
    /// exactly the set "Export current results" exports, as opposed to
    /// search text or a filter tab that was typed/selected but never
    /// applied. Shown in the status line after every successful
    /// search/filter/clear; the export handler in `app::adif` should
    /// include it in its own status message too.
    pub(crate) fn describe(&self) -> String {
        fn criteria(parts: Vec<String>) -> String {
            if parts.is_empty() {
                String::new()
            } else {
                format!(" ({})", parts.join(", "))
            }
        }
        match self {
            Self::General(query) if query.trim().is_empty() => "all QSOs".to_owned(),
            Self::General(query) => format!("search \"{}\"", query.trim()),
            Self::Dmr(filter) => {
                let mut parts = Vec::new();
                if let Some(id) = filter.dmr_id {
                    parts.push(format!("DMR ID {id}"));
                }
                if let Some(talkgroup) = filter.talkgroup {
                    parts.push(format!("talkgroup {talkgroup}"));
                }
                if let Some(network) = &filter.network {
                    parts.push(format!("network {network}"));
                }
                if let Some(repeater) = &filter.repeater {
                    parts.push(format!("repeater {repeater}"));
                }
                if let Some(hotspot) = &filter.hotspot {
                    parts.push(format!("hotspot {hotspot}"));
                }
                if let Some(timeslot) = filter.timeslot {
                    parts.push(format!("timeslot {timeslot}"));
                }
                if parts.is_empty() {
                    "all DMR QSOs".to_owned()
                } else {
                    format!("DMR filter{}", criteria(parts))
                }
            }
            Self::Ft8(filter) => {
                let mut parts = Vec::new();
                if let Some(callsign) = &filter.callsign {
                    parts.push(format!("callsign {callsign}"));
                }
                if let Some(grid) = &filter.grid {
                    parts.push(format!("grid {grid}"));
                }
                if let Some(band) = &filter.band {
                    parts.push(format!("band {band}"));
                }
                if let Some(minimum) = filter.minimum_snr_received_db {
                    parts.push(format!("SNR >= {minimum} dB"));
                }
                if let Some(maximum) = filter.maximum_snr_received_db {
                    parts.push(format!("SNR <= {maximum} dB"));
                }
                if filter.start_utc.is_some() || filter.end_utc.is_some() {
                    parts.push("date range".to_owned());
                }
                if parts.is_empty() {
                    "all FT8 QSOs".to_owned()
                } else {
                    format!("FT8 filter{}", criteria(parts))
                }
            }
            Self::Dstar(filter) => {
                let mut parts = Vec::new();
                if let Some(reflector) = &filter.reflector {
                    parts.push(format!("reflector {reflector}"));
                }
                if let Some(module) = &filter.module {
                    parts.push(format!("module {module}"));
                }
                if let Some(rpt1) = &filter.rpt1 {
                    parts.push(format!("RPT1 {rpt1}"));
                }
                if parts.is_empty() {
                    "all D-STAR QSOs".to_owned()
                } else {
                    format!("D-STAR filter{}", criteria(parts))
                }
            }
            Self::Ysf(filter) => {
                let mut parts = Vec::new();
                if let Some(room) = &filter.room {
                    parts.push(format!("room {room}"));
                }
                if let Some(node) = &filter.wires_x_node {
                    parts.push(format!("WIRES-X node {node}"));
                }
                if let Some(dg_id) = filter.dg_id {
                    parts.push(format!("DG-ID {dg_id}"));
                }
                if parts.is_empty() {
                    "all YSF/C4FM QSOs".to_owned()
                } else {
                    format!("YSF/C4FM filter{}", criteria(parts))
                }
            }
        }
    }

    pub(crate) fn selection(&self) -> QsoSelection {
        match self {
            Self::General(query) if query.trim().is_empty() => QsoSelection::All,
            Self::General(query) => QsoSelection::General(query.clone()),
            Self::Dmr(filter) => QsoSelection::Dmr(filter.clone()),
            Self::Ft8(filter) => QsoSelection::Ft8(filter.clone()),
            Self::Dstar(filter) => QsoSelection::Dstar(filter.clone()),
            Self::Ysf(filter) => QsoSelection::Ysf(filter.clone()),
        }
    }
}

impl Default for LogbookViewState {
    fn default() -> Self {
        Self {
            query: LogbookQuery::General(String::new()),
            offset: 0,
        }
    }
}

pub(crate) type SharedLogbookViewState = Rc<RefCell<LogbookViewState>>;

thread_local! {
    /// `updated_at_utc` of each QSO row as last displayed in the
    /// logbook list (audit finding 18). The editor opens a record from
    /// a displayed row, so this is the version the user actually saw;
    /// the save path passes it to the repository's optimistic update
    /// and a record changed since then conflicts instead of being
    /// overwritten.
    ///
    /// This registry is a bridge: `QsoRow` and the `MainWindow`
    /// properties carry no `updated_at`, and those files are outside
    /// this change. The clean wiring is an `updated-at` field on
    /// `QsoRow` plus an `editing-updated-at` property bound through
    /// `ui/main.slint` and set by the Edit button, after which this
    /// registry can be deleted. Single UI thread + single instance
    /// make the thread-local safe; it is replaced wholesale on every
    /// successful refresh, so it never outlives the displayed page.
    static DISPLAYED_UPDATED_AT: RefCell<std::collections::HashMap<i64, i64>> =
        RefCell::new(std::collections::HashMap::new());
}

/// Version (`updated_at_utc`) of `id` as last displayed, if the record
/// is on the currently displayed page.
pub(crate) fn displayed_updated_at(id: i64) -> Option<i64> {
    DISPLAYED_UPDATED_AT.with(|versions| versions.borrow().get(&id).copied())
}

pub(crate) fn connect_search_handler(
    ui: &MainWindow,
    repository: &Rc<QsoRepository>,
    state: &SharedLogbookViewState,
) {
    let weak_ui = ui.as_weak();
    let repository = Rc::clone(repository);
    let state = Rc::clone(state);
    ui.on_search_qso(move |query| {
        let Some(ui) = weak_ui.upgrade() else { return };
        // Finding 32: nothing in the UI (applied-filter banner, search
        // field) is mutated before the refresh succeeds. The Slint
        // side only forwards the query; on failure the previous query
        // is restored and the banner/fields keep describing the view
        // that is actually on screen.
        let previous_state = state.borrow().clone();
        {
            let mut state = state.borrow_mut();
            state.query = LogbookQuery::General(query.to_string());
            state.offset = 0;
        }
        match refresh_qso_list(&ui, &repository, &state) {
            Ok(()) => {
                // An empty query is the Clear button (or an empty
                // search): only now clear the field. A real query
                // stays as typed, and refresh_qso_list has already
                // synced the applied-filter banner to "no filter".
                if query.trim().is_empty() {
                    ui.set_search_text("".into());
                }
                set_status(
                    &ui,
                    format!(
                        "Current results: {} (what \"Export current results\" exports)",
                        state.borrow().query.describe()
                    ),
                    STATUS_INFO,
                );
            }
            Err(error) => {
                // Restore the field to the query still in effect when
                // there is one; with a specialized filter in effect
                // the typed text stays, the banner keeps naming the
                // filter, and the error explains the mismatch.
                if let LogbookQuery::General(previous_query) = &previous_state.query {
                    ui.set_search_text(previous_query.clone().into());
                }
                *state.borrow_mut() = previous_state;
                set_status(&ui, format!("Could not search QSOs: {error}"), STATUS_ERROR);
            }
        }
    });
}

pub(crate) fn connect_pagination_handlers(
    ui: &MainWindow,
    repository: &Rc<QsoRepository>,
    state: &SharedLogbookViewState,
) {
    let weak_ui = ui.as_weak();
    let repository_previous = Rc::clone(repository);
    let previous_state = Rc::clone(state);
    ui.on_previous_logbook_page(move || {
        let Some(ui) = weak_ui.upgrade() else { return };
        let previous_offset = {
            let mut state = previous_state.borrow_mut();
            let previous_offset = state.offset;
            state.offset = state.offset.saturating_sub(DEFAULT_PAGE_SIZE);
            previous_offset
        };
        if let Err(error) = refresh_qso_list(&ui, &repository_previous, &previous_state) {
            previous_state.borrow_mut().offset = previous_offset;
            set_status(
                &ui,
                format!("Could not load previous page: {error}"),
                STATUS_ERROR,
            );
        }
    });

    let weak_ui = ui.as_weak();
    let repository_next = Rc::clone(repository);
    let next_state = Rc::clone(state);
    ui.on_next_logbook_page(move || {
        let Some(ui) = weak_ui.upgrade() else { return };
        let previous_offset = {
            let mut state = next_state.borrow_mut();
            let previous_offset = state.offset;
            state.offset = state.offset.saturating_add(DEFAULT_PAGE_SIZE);
            previous_offset
        };
        if let Err(error) = refresh_qso_list(&ui, &repository_next, &next_state) {
            next_state.borrow_mut().offset = previous_offset;
            set_status(
                &ui,
                format!("Could not load next page: {error}"),
                STATUS_ERROR,
            );
        }
    });
}

pub(crate) fn connect_delete_handler(
    ui: &MainWindow,
    repository: &Rc<QsoRepository>,
    state: &SharedLogbookViewState,
) {
    let weak_ui = ui.as_weak();
    let repository = Rc::clone(repository);
    let state = Rc::clone(state);
    ui.on_delete_qso(move |id| {
        let Some(ui) = weak_ui.upgrade() else { return };
        let id = match id.parse::<i64>() {
            Ok(id) => id,
            Err(error) => {
                set_status(&ui, format!("Could not delete QSO: {error}"), STATUS_ERROR);
                return;
            }
        };
        match repository.delete(id) {
            Ok(true) => {
                let refresh_result = refresh_qso_list(&ui, &repository, &state);
                let clear_result = if ui.get_editing_id() == id.to_string() {
                    clear_editor(&ui)
                } else {
                    Ok(())
                };
                match (refresh_result, clear_result) {
                    (Ok(()), Ok(())) => set_status(&ui, "QSO deleted", STATUS_SUCCESS),
                    (refresh, clear) => {
                        let details = refresh
                            .err()
                            .map(|error| format!("Logbook refresh failed: {error}"))
                            .or_else(|| {
                                clear
                                    .err()
                                    .map(|error| format!("editor reset failed: {error}"))
                            })
                            .unwrap_or_else(|| "presentation update failed".to_owned());
                        logging::error(&format!(
                            "QSO deleted but presentation update failed: {details}"
                        ));
                        set_status(
                            &ui,
                            "QSO deleted, but the display could not be refreshed. The database remains consistent.",
                            STATUS_WARNING,
                        );
                    }
                }
            }
            Ok(false) => set_status(&ui, "Could not delete QSO: QSO no longer exists", STATUS_ERROR),
            Err(error) => set_status(&ui, format!("Could not delete QSO: {error}"), STATUS_ERROR),
        }
    });
}

pub(crate) fn refresh_qso_list(
    ui: &MainWindow,
    repository: &QsoRepository,
    state: &SharedLogbookViewState,
) -> Result<(), Box<dyn Error>> {
    let (query, requested_offset) = {
        let state = state.borrow();
        (state.query.clone(), state.offset)
    };
    let mut page = search_page(repository, &query, requested_offset)?;
    let valid_offset = clamp_page_offset(page.offset, page.total, page.limit);
    if valid_offset != page.offset {
        page = search_page(repository, &query, valid_offset)?;
    }
    state.borrow_mut().offset = page.offset;
    refresh_page(ui, page)?;
    // Finding 32: the applied-filter banner is derived from the
    // effective query, and only after the refresh that proves it.
    // Callers must not pre-mutate `active-filter`/`filters-applied`
    // in Slint before the callback: on a failed refresh this sync
    // never runs and the banner keeps describing the previous view.
    ui.set_active_filter(query.filter_kind());
    ui.set_filters_applied(query.filter_kind() != 0);
    Ok(())
}

fn search_page(
    repository: &QsoRepository,
    query: &LogbookQuery,
    offset: usize,
) -> Result<QsoPage, Box<dyn Error>> {
    Ok(match query {
        LogbookQuery::General(query) => repository.search_page(query, offset, DEFAULT_PAGE_SIZE)?,
        LogbookQuery::Dmr(filter) => {
            repository.search_dmr_page(filter, offset, DEFAULT_PAGE_SIZE)?
        }
        LogbookQuery::Ft8(filter) => {
            repository.search_ft8_page(filter, offset, DEFAULT_PAGE_SIZE)?
        }
        LogbookQuery::Dstar(filter) => {
            repository.search_dstar_page(filter, offset, DEFAULT_PAGE_SIZE)?
        }
        LogbookQuery::Ysf(filter) => {
            repository.search_ysf_page(filter, offset, DEFAULT_PAGE_SIZE)?
        }
    })
}

fn refresh_page(ui: &MainWindow, page: QsoPage) -> Result<(), Box<dyn Error>> {
    let page_count = page_count(page.total, page.limit);
    let page_number = if page_count == 0 {
        0
    } else {
        page.offset / page.limit + 1
    };
    ui.set_logbook_page_offset(saturating_i32(page.offset));
    ui.set_logbook_page_limit(saturating_i32(page.limit));
    ui.set_logbook_page_total(saturating_i32(page.total));
    ui.set_logbook_page_number(saturating_i32(page_number));
    ui.set_logbook_page_count(saturating_i32(page_count));
    refresh_rows(ui, page.items)
}

pub(crate) fn refresh_rows(ui: &MainWindow, items: Vec<QsoListItem>) -> Result<(), Box<dyn Error>> {
    DISPLAYED_UPDATED_AT.with(|versions| {
        *versions.borrow_mut() = items
            .iter()
            .map(|item| (item.qso.id, item.qso.updated_at_utc))
            .collect();
    });
    let rows = items
        .into_iter()
        .map(|item| {
            let qso = item.qso;
            let (dmr, ft8, dstar, ysf) = match item.metadata {
                ModeMetadata::Dmr(metadata) => (Some(metadata), None, None, None),
                ModeMetadata::Ft8(metadata) => (None, Some(metadata), None, None),
                ModeMetadata::Dstar(metadata) => (None, None, Some(metadata), None),
                ModeMetadata::Ysf(metadata) => (None, None, None, Some(metadata)),
                ModeMetadata::Generic => (None, None, None, None),
            };
            // A quarantined record (or an out-of-range stored timestamp)
            // must not take down the whole page: show what is readable
            // and put the quarantine reason where the route summary goes.
            let datetime = format_utc_datetime(qso.datetime_start_utc).unwrap_or_default();
            let route_summary = match &item.quarantine {
                Some(reason) => format!("⚠ Quarantined: {reason}"),
                None => dmr
                    .as_ref()
                    .map(format_dmr_route)
                    .or_else(|| ft8.as_ref().map(format_ft8_summary))
                    .or_else(|| dstar.as_ref().map(format_dstar_summary))
                    .or_else(|| ysf.as_ref().map(format_ysf_summary))
                    .unwrap_or_default(),
            };
            Ok(QsoRow {
                id: SharedString::from(qso.id.to_string()),
                callsign: qso.callsign.into(),
                timestamp: datetime.clone().into(),
                datetime_input: datetime.into(),
                frequency: format_frequency(qso.frequency_hz).into(),
                frequency_input: format_frequency_input(qso.frequency_hz).into(),
                band: qso.band.unwrap_or_default().into(),
                mode: qso.mode.into(),
                rst_sent: qso.rst_sent.unwrap_or_default().into(),
                rst_received: qso.rst_received.unwrap_or_default().into(),
                grid: qso.grid_locator.unwrap_or_default().into(),
                name: qso.name.unwrap_or_default().into(),
                qth: qso.qth.unwrap_or_default().into(),
                notes: qso.notes.into(),
                route_summary: route_summary.into(),
                dmr_remote_id: optional_number(dmr.as_ref().and_then(|v| v.remote_dmr_id)).into(),
                dmr_local_id: optional_number(dmr.as_ref().and_then(|v| v.local_dmr_id)).into(),
                dmr_talkgroup: optional_number(dmr.as_ref().and_then(|v| v.talkgroup)).into(),
                dmr_timeslot: optional_number(dmr.as_ref().and_then(|v| v.timeslot)).into(),
                dmr_color_code: optional_number(dmr.as_ref().and_then(|v| v.color_code)).into(),
                dmr_network: dmr
                    .as_ref()
                    .and_then(|v| v.network.clone())
                    .unwrap_or_default()
                    .into(),
                dmr_call_type: dmr
                    .as_ref()
                    .map(|v| v.call_type.as_str())
                    .unwrap_or("")
                    .into(),
                dmr_access_type: dmr
                    .as_ref()
                    .map(|v| v.access_type.as_str())
                    .unwrap_or("")
                    .into(),
                dmr_repeater: dmr
                    .as_ref()
                    .and_then(|v| v.repeater_callsign.clone())
                    .unwrap_or_default()
                    .into(),
                dmr_hotspot: dmr
                    .as_ref()
                    .and_then(|v| v.hotspot.clone())
                    .unwrap_or_default()
                    .into(),
                dmr_notes: dmr
                    .as_ref()
                    .map(|v| v.notes.clone())
                    .unwrap_or_default()
                    .into(),
                ft8_snr_sent: optional_number(ft8.as_ref().and_then(|v| v.snr_sent_db)).into(),
                ft8_snr_received: optional_number(ft8.as_ref().and_then(|v| v.snr_received_db))
                    .into(),
                ft8_power: optional_number(ft8.as_ref().and_then(|v| v.power_watts)).into(),
                ft8_audio_frequency: optional_number(
                    ft8.as_ref().and_then(|v| v.audio_frequency_hz),
                )
                .into(),
                ft8_source_software: ft8
                    .as_ref()
                    .and_then(|v| v.source_software.clone())
                    .unwrap_or_default()
                    .into(),
                ft8_protocol: ft8
                    .as_ref()
                    .and_then(|v| v.protocol.clone())
                    .unwrap_or_default()
                    .into(),
                ft8_final_message: ft8
                    .as_ref()
                    .and_then(|v| v.final_message.clone())
                    .unwrap_or_default()
                    .into(),
                dstar_reflector: dstar
                    .as_ref()
                    .and_then(|v| v.reflector.clone())
                    .unwrap_or_default()
                    .into(),
                dstar_module: dstar
                    .as_ref()
                    .and_then(|v| v.module.clone())
                    .unwrap_or_default()
                    .into(),
                dstar_mycall: dstar
                    .as_ref()
                    .and_then(|v| v.mycall.clone())
                    .unwrap_or_default()
                    .into(),
                dstar_urcall: dstar
                    .as_ref()
                    .and_then(|v| v.urcall.clone())
                    .unwrap_or_default()
                    .into(),
                dstar_rpt1: dstar
                    .as_ref()
                    .and_then(|v| v.rpt1.clone())
                    .unwrap_or_default()
                    .into(),
                dstar_rpt2: dstar
                    .as_ref()
                    .and_then(|v| v.rpt2.clone())
                    .unwrap_or_default()
                    .into(),
                dstar_notes: dstar
                    .as_ref()
                    .map(|v| v.notes.clone())
                    .unwrap_or_default()
                    .into(),
                ysf_room: ysf
                    .as_ref()
                    .and_then(|v| v.room.clone())
                    .unwrap_or_default()
                    .into(),
                ysf_wires_x_node: ysf
                    .as_ref()
                    .and_then(|v| v.wires_x_node.clone())
                    .unwrap_or_default()
                    .into(),
                ysf_repeater: ysf
                    .as_ref()
                    .and_then(|v| v.repeater.clone())
                    .unwrap_or_default()
                    .into(),
                ysf_network: ysf
                    .as_ref()
                    .and_then(|v| v.network.clone())
                    .unwrap_or_default()
                    .into(),
                ysf_access_type: ysf
                    .as_ref()
                    .map(|v| v.access_type.as_str())
                    .unwrap_or("")
                    .into(),
                ysf_tx_dg_id: optional_number(ysf.as_ref().and_then(|v| v.tx_dg_id)).into(),
                ysf_rx_dg_id: optional_number(ysf.as_ref().and_then(|v| v.rx_dg_id)).into(),
                ysf_notes: ysf
                    .as_ref()
                    .map(|v| v.notes.clone())
                    .unwrap_or_default()
                    .into(),
            })
        })
        .collect::<Result<Vec<_>, Box<dyn Error>>>()?;
    ui.set_qsos(ModelRc::new(VecModel::from(rows)));
    Ok(())
}

fn clamp_page_offset(offset: usize, total: usize, limit: usize) -> usize {
    if total == 0 || limit == 0 {
        0
    } else {
        offset.min((total - 1) / limit * limit)
    }
}

fn page_count(total: usize, limit: usize) -> usize {
    if total == 0 || limit == 0 {
        0
    } else {
        1 + (total - 1) / limit
    }
}

fn saturating_i32(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}
fn optional_number<T: ToString>(value: Option<T>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

fn format_dmr_route(metadata: &DmrMetadata) -> String {
    let access = metadata
        .repeater_callsign
        .as_deref()
        .or(metadata.hotspot.as_deref())
        .unwrap_or(metadata.access_type.as_str());
    let mut parts = vec![access.to_owned()];
    if let Some(network) = &metadata.network {
        parts.push(network.clone());
    }
    if let Some(talkgroup) = metadata.talkgroup {
        parts.push(format!("TG {talkgroup}"));
    }
    parts.join(" → ")
}

fn format_dstar_summary(metadata: &DStarMetadata) -> String {
    let mut parts = Vec::new();
    if let Some(reflector) = &metadata.reflector {
        parts.push(reflector.clone());
    }
    if let Some(module) = &metadata.module {
        parts.push(format!("Module {module}"));
    }
    if let Some(rpt1) = &metadata.rpt1 {
        parts.push(format!("RPT1 {rpt1}"));
    }
    parts.join(" · ")
}

fn format_ysf_summary(metadata: &YsfMetadata) -> String {
    let mut parts = Vec::new();
    if let Some(room) = &metadata.room {
        parts.push(room.clone());
    }
    if let Some(node) = &metadata.wires_x_node {
        parts.push(format!("Node {node}"));
    }
    if let Some(tx) = metadata.tx_dg_id {
        parts.push(format!("DG-ID TX {tx}"));
    }
    if let Some(rx) = metadata.rx_dg_id {
        parts.push(format!("RX {rx}"));
    }
    if parts.is_empty() {
        parts.push(metadata.access_type.as_str().to_owned());
    }
    parts.join(" · ")
}

fn format_ft8_summary(metadata: &Ft8Metadata) -> String {
    let mut parts = Vec::new();
    if let Some(snr) = metadata.snr_received_db {
        parts.push(format!("SNR {snr} dB"));
    }
    if let Some(power) = metadata.power_watts {
        parts.push(format!("{power} W"));
    }
    if let Some(message) = &metadata.final_message {
        parts.push(message.clone());
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculates_page_count_without_overflow() {
        assert_eq!(page_count(0, 100), 0);
        assert_eq!(page_count(1, 100), 1);
        assert_eq!(page_count(100, 100), 1);
        assert_eq!(page_count(101, 100), 2);
        assert_eq!(page_count(usize::MAX, 100), 1 + (usize::MAX - 1) / 100);
    }

    #[test]
    fn clamps_offset_to_a_valid_page() {
        assert_eq!(clamp_page_offset(200, 250, 100), 200);
        assert_eq!(clamp_page_offset(300, 250, 100), 200);
        assert_eq!(clamp_page_offset(100, 100, 100), 0);
        assert_eq!(clamp_page_offset(usize::MAX, 0, 100), 0);
        assert_eq!(clamp_page_offset(42, 10, 0), 0);
    }

    #[test]
    fn saturates_values_for_slint_ints() {
        assert_eq!(saturating_i32(42), 42);
        assert_eq!(saturating_i32(usize::MAX), i32::MAX);
    }

    #[test]
    fn describes_the_effective_query_for_export_labelling() {
        // Finding 32: the label names the applied query, including the
        // criteria, never unapplied search text or panel tabs.
        assert_eq!(LogbookQuery::General(String::new()).describe(), "all QSOs");
        assert_eq!(
            LogbookQuery::General(" py2 ".into()).describe(),
            "search \"py2\""
        );
        assert_eq!(
            LogbookQuery::Dmr(DmrFilter::default()).describe(),
            "all DMR QSOs"
        );
        assert_eq!(
            LogbookQuery::Dmr(DmrFilter {
                talkgroup: Some(724),
                timeslot: Some(2),
                ..Default::default()
            })
            .describe(),
            "DMR filter (talkgroup 724, timeslot 2)"
        );
        assert_eq!(
            LogbookQuery::Ft8(Ft8Filter {
                band: Some("20m".into()),
                minimum_snr_received_db: Some(-18),
                ..Default::default()
            })
            .describe(),
            "FT8 filter (band 20m, SNR >= -18 dB)"
        );
        assert_eq!(LogbookQuery::General(String::new()).filter_kind(), 0);
        assert_eq!(LogbookQuery::Dmr(DmrFilter::default()).filter_kind(), 1);
        assert_eq!(LogbookQuery::Ft8(Ft8Filter::default()).filter_kind(), 2);
        assert_eq!(LogbookQuery::Dstar(DstarFilter::default()).filter_kind(), 3);
        assert_eq!(LogbookQuery::Ysf(YsfFilter::default()).filter_kind(), 4);
    }

    #[test]
    fn formats_compact_ysf_route_summary() {
        let metadata = YsfMetadata::from_input(YsfMetadataInput {
            room: "Brazil Room".into(),
            wires_x_node: "PY2YSF".into(),
            tx_dg_id: "10".into(),
            rx_dg_id: "20".into(),
            access_type: "hotspot".into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            format_ysf_summary(&metadata),
            "Brazil Room · Node PY2YSF · DG-ID TX 10 · RX 20"
        );
    }

    #[test]
    fn formats_compact_dstar_route_summary() {
        let metadata = DStarMetadata::from_input(DStarMetadataInput {
            reflector: "REF001 C".into(),
            module: "C".into(),
            rpt1: "PY2XYZ B".into(),
            ..Default::default()
        })
        .unwrap();

        assert_eq!(
            format_dstar_summary(&metadata),
            "REF001 C · Module C · RPT1 PY2XYZ B"
        );
    }
}
