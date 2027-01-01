use rusqlite::types::{FromSql, Value};
use rusqlite::{params, params_from_iter, Result};

use crate::domain::{
    DStarMetadata, DmrAccessType, DmrCallType, DmrMetadata, Ft8Metadata, ModeMetadata, Qso,
    YsfAccessType, YsfMetadata,
};

use super::{
    map_qso, DmrFilter, DstarFilter, Ft8Filter, QsoListItem, QsoPage, QsoRepository, QsoSelection,
    YsfFilter, SPECIALIZED_MODES,
};

pub(super) struct SelectionSql {
    pub(super) predicate: &'static str,
    pub(super) parameters: Vec<Value>,
}

impl QsoRepository {
    pub(super) fn selection_items(&self, selection: &QsoSelection) -> Result<Vec<QsoListItem>> {
        let selection = selection_sql(selection);
        let mut statement = self.connection.prepare(&format!(
            "{LIST_ITEM_SELECT}\n             WHERE {}\n             ORDER BY q.datetime_start_utc DESC, q.id DESC",
            selection.predicate
        ))?;
        let items = statement
            .query_map(
                params_from_iter(selection.parameters.iter()),
                map_qso_list_item,
            )?
            .collect();
        items
    }

    pub fn search_page(&self, query: &str, offset: usize, limit: usize) -> Result<QsoPage> {
        let pattern = trimmed_pattern(Some(query));
        let total: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM qsos q
             WHERE (?1 IS NULL OR q.callsign LIKE ?1 ESCAPE '!' COLLATE NOCASE
                    OR q.mode LIKE ?1 ESCAPE '!' COLLATE NOCASE)",
            params![pattern],
            |row| row.get(0),
        )?;
        let (offset, limit, sql_offset, sql_limit) = normalize_page(offset, limit);
        let mut statement = self.connection.prepare(&format!(
            "{LIST_ITEM_SELECT}
             WHERE (?1 IS NULL OR q.callsign LIKE ?1 ESCAPE '!' COLLATE NOCASE
                    OR q.mode LIKE ?1 ESCAPE '!' COLLATE NOCASE)
             ORDER BY q.datetime_start_utc DESC, q.id DESC
             LIMIT ?2 OFFSET ?3"
        ))?;
        let items = statement
            .query_map(params![pattern, sql_limit, sql_offset], map_qso_list_item)?
            .collect::<Result<Vec<_>>>()?;
        Ok(QsoPage {
            items,
            total: count_to_usize(total),
            offset,
            limit,
        })
    }

    pub fn search_dmr_page(
        &self,
        filter: &DmrFilter,
        offset: usize,
        limit: usize,
    ) -> Result<QsoPage> {
        let network = trimmed_value(filter.network.as_deref()).map(contains_pattern);
        let repeater = trimmed_value(filter.repeater.as_deref()).map(contains_pattern);
        let hotspot = trimmed_value(filter.hotspot.as_deref()).map(contains_pattern);
        let filter_params = params![
            filter.dmr_id.map(i64::from),
            filter.talkgroup.map(i64::from),
            network,
            repeater,
            hotspot,
            filter.timeslot.map(i64::from),
        ];
        let total: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM qsos q
             JOIN dmr_metadata d ON d.qso_id = q.id
             JOIN digital_routes r ON r.qso_id = q.id
             WHERE (?1 IS NULL OR d.remote_dmr_id = ?1 OR d.local_dmr_id = ?1)
               AND (?2 IS NULL OR d.talkgroup = ?2)
               AND (?3 IS NULL OR r.network LIKE ?3 ESCAPE '!' COLLATE NOCASE)
               AND (?4 IS NULL OR r.repeater_callsign LIKE ?4 ESCAPE '!' COLLATE NOCASE)
               AND (?5 IS NULL OR r.hotspot LIKE ?5 ESCAPE '!' COLLATE NOCASE)
               AND (?6 IS NULL OR d.timeslot = ?6)",
            filter_params,
            |row| row.get(0),
        )?;
        let (offset, limit, sql_offset, sql_limit) = normalize_page(offset, limit);
        let mut statement = self.connection.prepare(&format!(
            "{LIST_ITEM_SELECT}
             WHERE d.qso_id IS NOT NULL
               AND (?1 IS NULL OR d.remote_dmr_id = ?1 OR d.local_dmr_id = ?1)
               AND (?2 IS NULL OR d.talkgroup = ?2)
               AND (?3 IS NULL OR r.network LIKE ?3 ESCAPE '!' COLLATE NOCASE)
               AND (?4 IS NULL OR r.repeater_callsign LIKE ?4 ESCAPE '!' COLLATE NOCASE)
               AND (?5 IS NULL OR r.hotspot LIKE ?5 ESCAPE '!' COLLATE NOCASE)
               AND (?6 IS NULL OR d.timeslot = ?6)
             ORDER BY q.datetime_start_utc DESC, q.id DESC
             LIMIT ?7 OFFSET ?8"
        ))?;
        let items = statement
            .query_map(
                params![
                    filter.dmr_id.map(i64::from),
                    filter.talkgroup.map(i64::from),
                    network,
                    repeater,
                    hotspot,
                    filter.timeslot.map(i64::from),
                    sql_limit,
                    sql_offset,
                ],
                map_qso_list_item,
            )?
            .collect::<Result<Vec<_>>>()?;
        Ok(QsoPage {
            items,
            total: count_to_usize(total),
            offset,
            limit,
        })
    }

    pub fn search_ysf_page(
        &self,
        filter: &YsfFilter,
        offset: usize,
        limit: usize,
    ) -> Result<QsoPage> {
        let room = trimmed_pattern(filter.room.as_deref());
        let wires_x_node = trimmed_pattern(filter.wires_x_node.as_deref());
        let dg_id = filter.dg_id.map(i64::from);
        let total: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM qsos q
             JOIN ysf_metadata y ON y.qso_id = q.id
             WHERE (?1 IS NULL OR y.room LIKE ?1 ESCAPE '!' COLLATE NOCASE)
               AND (?2 IS NULL OR y.wires_x_node LIKE ?2 ESCAPE '!' COLLATE NOCASE)
               AND (?3 IS NULL OR y.tx_dg_id = ?3 OR y.rx_dg_id = ?3)",
            params![room, wires_x_node, dg_id],
            |row| row.get(0),
        )?;
        let (offset, limit, sql_offset, sql_limit) = normalize_page(offset, limit);
        let mut statement = self.connection.prepare(&format!(
            "{LIST_ITEM_SELECT}
             WHERE y.qso_id IS NOT NULL
               AND (?1 IS NULL OR y.room LIKE ?1 ESCAPE '!' COLLATE NOCASE)
               AND (?2 IS NULL OR y.wires_x_node LIKE ?2 ESCAPE '!' COLLATE NOCASE)
               AND (?3 IS NULL OR y.tx_dg_id = ?3 OR y.rx_dg_id = ?3)
             ORDER BY q.datetime_start_utc DESC, q.id DESC
             LIMIT ?4 OFFSET ?5"
        ))?;
        let items = statement
            .query_map(
                params![room, wires_x_node, dg_id, sql_limit, sql_offset],
                map_qso_list_item,
            )?
            .collect::<Result<Vec<_>>>()?;
        Ok(QsoPage {
            items,
            total: count_to_usize(total),
            offset,
            limit,
        })
    }

    pub fn search_dstar_page(
        &self,
        filter: &DstarFilter,
        offset: usize,
        limit: usize,
    ) -> Result<QsoPage> {
        let reflector = trimmed_pattern(filter.reflector.as_deref());
        let module = trimmed_pattern(filter.module.as_deref());
        let rpt1 = trimmed_pattern(filter.rpt1.as_deref());
        let total: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM qsos q
             JOIN dstar_metadata ds ON ds.qso_id = q.id
             WHERE (?1 IS NULL OR ds.reflector LIKE ?1 ESCAPE '!' COLLATE NOCASE)
               AND (?2 IS NULL OR ds.module LIKE ?2 ESCAPE '!' COLLATE NOCASE)
               AND (?3 IS NULL OR ds.rpt1 LIKE ?3 ESCAPE '!' COLLATE NOCASE)",
            params![reflector, module, rpt1],
            |row| row.get(0),
        )?;
        let (offset, limit, sql_offset, sql_limit) = normalize_page(offset, limit);
        let mut statement = self.connection.prepare(&format!(
            "{LIST_ITEM_SELECT}
             WHERE ds.qso_id IS NOT NULL
               AND (?1 IS NULL OR ds.reflector LIKE ?1 ESCAPE '!' COLLATE NOCASE)
               AND (?2 IS NULL OR ds.module LIKE ?2 ESCAPE '!' COLLATE NOCASE)
               AND (?3 IS NULL OR ds.rpt1 LIKE ?3 ESCAPE '!' COLLATE NOCASE)
             ORDER BY q.datetime_start_utc DESC, q.id DESC
             LIMIT ?4 OFFSET ?5"
        ))?;
        let items = statement
            .query_map(
                params![reflector, module, rpt1, sql_limit, sql_offset],
                map_qso_list_item,
            )?
            .collect::<Result<Vec<_>>>()?;
        Ok(QsoPage {
            items,
            total: count_to_usize(total),
            offset,
            limit,
        })
    }

    pub fn search_ft8_page(
        &self,
        filter: &Ft8Filter,
        offset: usize,
        limit: usize,
    ) -> Result<QsoPage> {
        let callsign = trimmed_pattern(filter.callsign.as_deref());
        let grid = trimmed_pattern(filter.grid.as_deref());
        let band = trimmed_pattern(filter.band.as_deref());
        let total: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM qsos q
             JOIN ft8_metadata f ON f.qso_id = q.id
             WHERE (?1 IS NULL OR q.callsign LIKE ?1 ESCAPE '!' COLLATE NOCASE)
               AND (?2 IS NULL OR q.grid_locator LIKE ?2 ESCAPE '!' COLLATE NOCASE)
               AND (?3 IS NULL OR q.band LIKE ?3 ESCAPE '!' COLLATE NOCASE)
               AND (?4 IS NULL OR f.snr_received_db >= ?4)
               AND (?5 IS NULL OR f.snr_received_db <= ?5)
               AND (?6 IS NULL OR q.datetime_start_utc >= ?6)
               AND (?7 IS NULL OR q.datetime_start_utc <= ?7)",
            params![
                callsign,
                grid,
                band,
                filter.minimum_snr_received_db,
                filter.maximum_snr_received_db,
                filter.start_utc,
                filter.end_utc,
            ],
            |row| row.get(0),
        )?;
        let (offset, limit, sql_offset, sql_limit) = normalize_page(offset, limit);
        let mut statement = self.connection.prepare(&format!(
            "{LIST_ITEM_SELECT}
             WHERE f.qso_id IS NOT NULL
               AND (?1 IS NULL OR q.callsign LIKE ?1 ESCAPE '!' COLLATE NOCASE)
               AND (?2 IS NULL OR q.grid_locator LIKE ?2 ESCAPE '!' COLLATE NOCASE)
               AND (?3 IS NULL OR q.band LIKE ?3 ESCAPE '!' COLLATE NOCASE)
               AND (?4 IS NULL OR f.snr_received_db >= ?4)
               AND (?5 IS NULL OR f.snr_received_db <= ?5)
               AND (?6 IS NULL OR q.datetime_start_utc >= ?6)
               AND (?7 IS NULL OR q.datetime_start_utc <= ?7)
             ORDER BY q.datetime_start_utc DESC, q.id DESC
             LIMIT ?8 OFFSET ?9"
        ))?;
        let items = statement
            .query_map(
                params![
                    callsign,
                    grid,
                    band,
                    filter.minimum_snr_received_db,
                    filter.maximum_snr_received_db,
                    filter.start_utc,
                    filter.end_utc,
                    sql_limit,
                    sql_offset,
                ],
                map_qso_list_item,
            )?
            .collect::<Result<Vec<_>>>()?;
        Ok(QsoPage {
            items,
            total: count_to_usize(total),
            offset,
            limit,
        })
    }

    pub fn search_ysf(&self, filter: &YsfFilter) -> Result<Vec<Qso>> {
        let room = trimmed_pattern(filter.room.as_deref());
        let wires_x_node = trimmed_pattern(filter.wires_x_node.as_deref());
        let mut statement = self.connection.prepare(
            "SELECT q.id, q.callsign, q.datetime_start_utc, q.datetime_end_utc,
                    q.frequency_hz, q.band, q.mode, q.submode, q.rst_sent,
                    q.rst_received, q.grid_locator, q.name, q.qth, q.notes,
                    q.created_at_utc, q.updated_at_utc
             FROM qsos q
             JOIN ysf_metadata y ON y.qso_id = q.id
             WHERE (?1 IS NULL OR y.room LIKE ?1 ESCAPE '!' COLLATE NOCASE)
               AND (?2 IS NULL OR y.wires_x_node LIKE ?2 ESCAPE '!' COLLATE NOCASE)
               AND (?3 IS NULL OR y.tx_dg_id = ?3 OR y.rx_dg_id = ?3)
             ORDER BY q.datetime_start_utc DESC, q.id DESC",
        )?;
        let rows = statement.query_map(
            params![room, wires_x_node, filter.dg_id.map(i64::from)],
            map_qso,
        )?;
        rows.collect()
    }

    pub fn search_dstar(&self, filter: &DstarFilter) -> Result<Vec<Qso>> {
        let reflector = trimmed_pattern(filter.reflector.as_deref());
        let module = trimmed_pattern(filter.module.as_deref());
        let rpt1 = trimmed_pattern(filter.rpt1.as_deref());
        let mut statement = self.connection.prepare(
            "SELECT q.id, q.callsign, q.datetime_start_utc, q.datetime_end_utc,
                    q.frequency_hz, q.band, q.mode, q.submode, q.rst_sent,
                    q.rst_received, q.grid_locator, q.name, q.qth, q.notes,
                    q.created_at_utc, q.updated_at_utc
             FROM qsos q
             JOIN dstar_metadata ds ON ds.qso_id = q.id
             WHERE (?1 IS NULL OR ds.reflector LIKE ?1 ESCAPE '!' COLLATE NOCASE)
               AND (?2 IS NULL OR ds.module LIKE ?2 ESCAPE '!' COLLATE NOCASE)
               AND (?3 IS NULL OR ds.rpt1 LIKE ?3 ESCAPE '!' COLLATE NOCASE)
             ORDER BY q.datetime_start_utc DESC, q.id DESC",
        )?;
        let rows = statement.query_map(params![reflector, module, rpt1], map_qso)?;
        rows.collect()
    }

    pub fn search_ft8(&self, filter: &Ft8Filter) -> Result<Vec<Qso>> {
        let callsign = trimmed_pattern(filter.callsign.as_deref());
        let grid = trimmed_pattern(filter.grid.as_deref());
        let band = trimmed_pattern(filter.band.as_deref());
        let mut statement = self.connection.prepare(
            "SELECT q.id, q.callsign, q.datetime_start_utc, q.datetime_end_utc,
                    q.frequency_hz, q.band, q.mode, q.submode, q.rst_sent,
                    q.rst_received, q.grid_locator, q.name, q.qth, q.notes,
                    q.created_at_utc, q.updated_at_utc
             FROM qsos q
             JOIN ft8_metadata f ON f.qso_id = q.id
             WHERE (?1 IS NULL OR q.callsign LIKE ?1 ESCAPE '!' COLLATE NOCASE)
               AND (?2 IS NULL OR q.grid_locator LIKE ?2 ESCAPE '!' COLLATE NOCASE)
               AND (?3 IS NULL OR q.band LIKE ?3 ESCAPE '!' COLLATE NOCASE)
               AND (?4 IS NULL OR f.snr_received_db >= ?4)
               AND (?5 IS NULL OR f.snr_received_db <= ?5)
               AND (?6 IS NULL OR q.datetime_start_utc >= ?6)
               AND (?7 IS NULL OR q.datetime_start_utc <= ?7)
             ORDER BY q.datetime_start_utc DESC, q.id DESC",
        )?;
        let rows = statement.query_map(
            params![
                callsign,
                grid,
                band,
                filter.minimum_snr_received_db,
                filter.maximum_snr_received_db,
                filter.start_utc,
                filter.end_utc,
            ],
            map_qso,
        )?;
        rows.collect()
    }

    pub fn search_dmr(&self, filter: &DmrFilter) -> Result<Vec<Qso>> {
        let network = filter
            .network
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let repeater = filter
            .repeater
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let hotspot = filter
            .hotspot
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());

        let mut statement = self.connection.prepare(
            "SELECT q.id, q.callsign, q.datetime_start_utc, q.datetime_end_utc,
                    q.frequency_hz, q.band, q.mode, q.submode, q.rst_sent,
                    q.rst_received, q.grid_locator, q.name, q.qth, q.notes,
                    q.created_at_utc, q.updated_at_utc
             FROM qsos q
             JOIN dmr_metadata d ON d.qso_id = q.id
             JOIN digital_routes r ON r.qso_id = q.id
             WHERE (?1 IS NULL OR d.remote_dmr_id = ?1 OR d.local_dmr_id = ?1)
               AND (?2 IS NULL OR d.talkgroup = ?2)
               AND (?3 IS NULL OR r.network LIKE ?3 ESCAPE '!' COLLATE NOCASE)
               AND (?4 IS NULL OR r.repeater_callsign LIKE ?4 ESCAPE '!' COLLATE NOCASE)
               AND (?5 IS NULL OR r.hotspot LIKE ?5 ESCAPE '!' COLLATE NOCASE)
               AND (?6 IS NULL OR d.timeslot = ?6)
             ORDER BY q.datetime_start_utc DESC, q.id DESC",
        )?;

        let rows = statement.query_map(
            params![
                filter.dmr_id.map(i64::from),
                filter.talkgroup.map(i64::from),
                network.map(contains_pattern),
                repeater.map(contains_pattern),
                hotspot.map(contains_pattern),
                filter.timeslot.map(i64::from),
            ],
            map_qso,
        )?;
        rows.collect()
    }

    pub fn search(&self, query: &str) -> Result<Vec<Qso>> {
        let query = query.trim();
        if query.is_empty() {
            return self.list();
        }

        let pattern = contains_pattern(query);
        let mut statement = self.connection.prepare(
            "SELECT id, callsign, datetime_start_utc, datetime_end_utc,
                    frequency_hz, band, mode, submode, rst_sent, rst_received,
                    grid_locator, name, qth, notes, created_at_utc, updated_at_utc
             FROM qsos
             WHERE callsign LIKE ?1 ESCAPE '!' COLLATE NOCASE OR mode LIKE ?1 ESCAPE '!' COLLATE NOCASE
             ORDER BY datetime_start_utc DESC, id DESC",
        )?;
        let rows = statement.query_map(params![pattern], map_qso)?;
        rows.collect()
    }

    pub fn list(&self) -> Result<Vec<Qso>> {
        let mut statement = self.connection.prepare(
            "SELECT id, callsign, datetime_start_utc, datetime_end_utc,
                    frequency_hz, band, mode, submode, rst_sent, rst_received,
                    grid_locator, name, qth, notes, created_at_utc, updated_at_utc
             FROM qsos
             ORDER BY datetime_start_utc DESC, id DESC",
        )?;

        let rows = statement.query_map([], map_qso)?;

        rows.collect()
    }
}

pub(super) fn selection_sql(selection: &QsoSelection) -> SelectionSql {
    match selection {
        QsoSelection::All => SelectionSql {
            predicate: "1 = 1",
            parameters: Vec::new(),
        },
        QsoSelection::General(query) => SelectionSql {
            predicate:
                "(?1 IS NULL OR q.callsign LIKE ?1 ESCAPE '!' COLLATE NOCASE OR q.mode LIKE ?1 ESCAPE '!' COLLATE NOCASE)",
            parameters: vec![trimmed_pattern(Some(query)).map_or(Value::Null, Value::Text)],
        },
        QsoSelection::Dmr(filter) => SelectionSql {
            predicate: "d.qso_id IS NOT NULL
               AND (?1 IS NULL OR d.remote_dmr_id = ?1 OR d.local_dmr_id = ?1)
               AND (?2 IS NULL OR d.talkgroup = ?2)
               AND (?3 IS NULL OR r.network LIKE ?3 ESCAPE '!' COLLATE NOCASE)
               AND (?4 IS NULL OR r.repeater_callsign LIKE ?4 ESCAPE '!' COLLATE NOCASE)
               AND (?5 IS NULL OR r.hotspot LIKE ?5 ESCAPE '!' COLLATE NOCASE)
               AND (?6 IS NULL OR d.timeslot = ?6)",
            parameters: vec![
                filter
                    .dmr_id
                    .map_or(Value::Null, |value| Value::Integer(i64::from(value))),
                filter
                    .talkgroup
                    .map_or(Value::Null, |value| Value::Integer(i64::from(value))),
                trimmed_value(filter.network.as_deref())
                    .map(contains_pattern)
                    .map_or(Value::Null, Value::Text),
                trimmed_value(filter.repeater.as_deref())
                    .map(contains_pattern)
                    .map_or(Value::Null, Value::Text),
                trimmed_value(filter.hotspot.as_deref())
                    .map(contains_pattern)
                    .map_or(Value::Null, Value::Text),
                filter
                    .timeslot
                    .map_or(Value::Null, |value| Value::Integer(i64::from(value))),
            ],
        },
        QsoSelection::Ft8(filter) => SelectionSql {
            predicate: "f.qso_id IS NOT NULL
               AND (?1 IS NULL OR q.callsign LIKE ?1 ESCAPE '!' COLLATE NOCASE)
               AND (?2 IS NULL OR q.grid_locator LIKE ?2 ESCAPE '!' COLLATE NOCASE)
               AND (?3 IS NULL OR q.band LIKE ?3 ESCAPE '!' COLLATE NOCASE)
               AND (?4 IS NULL OR f.snr_received_db >= ?4)
               AND (?5 IS NULL OR f.snr_received_db <= ?5)
               AND (?6 IS NULL OR q.datetime_start_utc >= ?6)
               AND (?7 IS NULL OR q.datetime_start_utc <= ?7)",
            parameters: vec![
                trimmed_pattern(filter.callsign.as_deref()).map_or(Value::Null, Value::Text),
                trimmed_pattern(filter.grid.as_deref()).map_or(Value::Null, Value::Text),
                trimmed_pattern(filter.band.as_deref()).map_or(Value::Null, Value::Text),
                filter
                    .minimum_snr_received_db
                    .map_or(Value::Null, |value| Value::Integer(i64::from(value))),
                filter
                    .maximum_snr_received_db
                    .map_or(Value::Null, |value| Value::Integer(i64::from(value))),
                filter.start_utc.map_or(Value::Null, Value::Integer),
                filter.end_utc.map_or(Value::Null, Value::Integer),
            ],
        },
        QsoSelection::Dstar(filter) => SelectionSql {
            predicate: "ds.qso_id IS NOT NULL
               AND (?1 IS NULL OR ds.reflector LIKE ?1 ESCAPE '!' COLLATE NOCASE)
               AND (?2 IS NULL OR ds.module LIKE ?2 ESCAPE '!' COLLATE NOCASE)
               AND (?3 IS NULL OR ds.rpt1 LIKE ?3 ESCAPE '!' COLLATE NOCASE)",
            parameters: vec![
                trimmed_pattern(filter.reflector.as_deref()).map_or(Value::Null, Value::Text),
                trimmed_pattern(filter.module.as_deref()).map_or(Value::Null, Value::Text),
                trimmed_pattern(filter.rpt1.as_deref()).map_or(Value::Null, Value::Text),
            ],
        },
        QsoSelection::Ysf(filter) => SelectionSql {
            predicate: "y.qso_id IS NOT NULL
               AND (?1 IS NULL OR y.room LIKE ?1 ESCAPE '!' COLLATE NOCASE)
               AND (?2 IS NULL OR y.wires_x_node LIKE ?2 ESCAPE '!' COLLATE NOCASE)
               AND (?3 IS NULL OR y.tx_dg_id = ?3 OR y.rx_dg_id = ?3)",
            parameters: vec![
                trimmed_pattern(filter.room.as_deref()).map_or(Value::Null, Value::Text),
                trimmed_pattern(filter.wires_x_node.as_deref()).map_or(Value::Null, Value::Text),
                filter
                    .dg_id
                    .map_or(Value::Null, |value| Value::Integer(i64::from(value))),
            ],
        },
    }
}

pub(super) const SELECTION_METADATA_JOINS: &str = "
    LEFT JOIN dmr_metadata d ON d.qso_id = q.id
    LEFT JOIN digital_routes r ON r.qso_id = q.id
    LEFT JOIN ft8_metadata f ON f.qso_id = q.id
    LEFT JOIN dstar_metadata ds ON ds.qso_id = q.id
    LEFT JOIN ysf_metadata y ON y.qso_id = q.id";

fn trimmed_value(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn trimmed_pattern(value: Option<&str>) -> Option<String> {
    trimmed_value(value).map(contains_pattern)
}

fn normalize_page(offset: usize, limit: usize) -> (usize, usize, i64, i64) {
    let maximum = i64::MAX as usize;
    let offset = offset.min(maximum);
    let limit = limit.max(1).min(maximum);
    (offset, limit, offset as i64, limit as i64)
}

fn count_to_usize(count: i64) -> usize {
    usize::try_from(count).unwrap_or(usize::MAX)
}

fn contains_pattern(value: &str) -> String {
    let escaped = value
        .replace('!', "!!")
        .replace('%', "!%")
        .replace('_', "!_");
    format!("%{escaped}%")
}

const LIST_ITEM_SELECT: &str = "
    SELECT q.id, q.callsign, q.datetime_start_utc, q.datetime_end_utc,
           q.frequency_hz, q.band, q.mode, q.submode, q.rst_sent,
           q.rst_received, q.grid_locator, q.name, q.qth, q.notes,
           q.created_at_utc, q.updated_at_utc,
           d.qso_id, d.remote_dmr_id, d.local_dmr_id, d.talkgroup,
           d.timeslot, d.color_code, r.network, d.call_type, r.access_type,
           r.repeater_callsign, r.hotspot, d.rx_frequency_hz,
           d.tx_frequency_hz, d.notes,
           f.qso_id, f.snr_sent_db, f.snr_received_db, f.power_watts,
           f.audio_frequency_hz, f.source_software, f.protocol, f.final_message,
           ds.qso_id, ds.reflector, ds.module, ds.mycall, ds.urcall,
           ds.rpt1, ds.rpt2, ds.notes,
           y.qso_id, y.room, y.wires_x_node, y.repeater, y.network,
           y.access_type, y.tx_dg_id, y.rx_dg_id, y.notes,
           r.qso_id
    FROM qsos q
    LEFT JOIN dmr_metadata d ON d.qso_id = q.id
    LEFT JOIN digital_routes r ON r.qso_id = q.id
    LEFT JOIN ft8_metadata f ON f.qso_id = q.id
    LEFT JOIN dstar_metadata ds ON ds.qso_id = q.id
    LEFT JOIN ysf_metadata y ON y.qso_id = q.id";

const DMR_OFFSET: usize = 16;
const FT8_OFFSET: usize = 30;
const DSTAR_OFFSET: usize = 38;
const YSF_OFFSET: usize = 46;
/// `digital_routes.qso_id`, appended after the YSF columns so the offsets
/// above stay stable; used to detect a missing or extra DMR route.
const ROUTE_OFFSET: usize = 55;

/// Map one joined row to a list item, degrading an invalid stored record
/// to a quarantined item (see [`QsoListItem::quarantine`]) instead of
/// failing the whole page/selection/export because of a single bad row.
/// This mapper therefore only returns `Err` for failures that are not
/// attributable to the row itself; in practice every column read is
/// tolerant, so a bad record always yields an item.
fn map_qso_list_item(row: &rusqlite::Row<'_>) -> Result<QsoListItem> {
    let mut reasons: Vec<String> = Vec::new();
    let qso = map_qso_tolerant(row, &mut reasons);

    let has_dmr = column_present(row, DMR_OFFSET);
    let has_route = column_present(row, ROUTE_OFFSET);
    let has_ft8 = column_present(row, FT8_OFFSET);
    let has_dstar = column_present(row, DSTAR_OFFSET);
    let has_ysf = column_present(row, YSF_OFFSET);
    let metadata_count =
        usize::from(has_dmr) + usize::from(has_ft8) + usize::from(has_dstar) + usize::from(has_ysf);
    if metadata_count > 1 {
        reasons.push("multiple specialized metadata rows".to_owned());
    }
    if has_dmr && !has_route {
        reasons.push("DMR metadata without its digital route".to_owned());
    }
    if has_route && !has_dmr {
        reasons.push("digital route without DMR metadata".to_owned());
    }

    // Parse the single metadata row (if any) tolerantly: an unknown enum
    // value, a NULL in a NOT NULL column or a numeric value outside the
    // domain type's range quarantines the record instead of erroring.
    let mut metadata = ModeMetadata::Generic;
    if metadata_count == 1 {
        let parsed = if has_dmr {
            parse_dmr_metadata(row)
        } else if has_ft8 {
            parse_ft8_metadata(row)
        } else if has_dstar {
            parse_dstar_metadata(row)
        } else {
            parse_ysf_metadata(row)
        };
        match parsed {
            Ok(parsed) => metadata = parsed,
            Err(reason) => reasons.push(reason),
        }
    }

    if reasons.is_empty() && !metadata.is_compatible_with(&qso.mode) {
        reasons.push(
            if metadata == ModeMetadata::Generic
                && SPECIALIZED_MODES.contains(&qso.mode.trim().to_uppercase().as_str())
            {
                format!("mode {} is missing its specialized metadata", qso.mode)
            } else {
                format!(
                    "mode {} and its specialized metadata are incompatible",
                    qso.mode
                )
            },
        );
    }

    if reasons.is_empty() {
        Ok(QsoListItem {
            qso,
            metadata,
            quarantine: None,
        })
    } else {
        Ok(QsoListItem {
            quarantine: Some(format!(
                "QSO {} ({}) quarantined: {}",
                qso.id,
                qso.mode,
                reasons.join("; ")
            )),
            qso,
            metadata: ModeMetadata::Generic,
        })
    }
}

/// Presence test that cannot fail on a corrupt value: any non-NULL stored
/// value counts as present, whatever its type.
fn column_present(row: &rusqlite::Row<'_>, index: usize) -> bool {
    matches!(row.get::<_, Option<Value>>(index), Ok(Some(_)))
}

/// Read a required column, recording a quarantine reason and returning
/// `None` when the stored value is NULL or cannot be mapped to `T`
/// (wrong storage type or out of range for the domain type).
fn required<T: FromSql>(
    row: &rusqlite::Row<'_>,
    index: usize,
    column: &str,
    reasons: &mut Vec<String>,
) -> Option<T> {
    match row.get::<_, Option<T>>(index) {
        Ok(Some(value)) => Some(value),
        Ok(None) => {
            reasons.push(format!("column {column} is NULL"));
            None
        }
        Err(error) => {
            reasons.push(format!("column {column} cannot be read: {error}"));
            None
        }
    }
}

/// Read a nullable column; NULL is fine, an unmappable stored value
/// records a quarantine reason and degrades to `None`.
fn optional<T: FromSql>(
    row: &rusqlite::Row<'_>,
    index: usize,
    column: &str,
    reasons: &mut Vec<String>,
) -> Option<T> {
    match row.get::<_, Option<T>>(index) {
        Ok(value) => value,
        Err(error) => {
            reasons.push(format!("column {column} cannot be read: {error}"));
            None
        }
    }
}

/// Like [`map_qso`], but every field degrades to a default with a recorded
/// reason instead of failing, so one corrupt row cannot take down a page.
fn map_qso_tolerant(row: &rusqlite::Row<'_>, reasons: &mut Vec<String>) -> Qso {
    Qso {
        id: required(row, 0, "qsos.id", reasons).unwrap_or_default(),
        callsign: required(row, 1, "qsos.callsign", reasons).unwrap_or_default(),
        datetime_start_utc: required(row, 2, "qsos.datetime_start_utc", reasons)
            .unwrap_or_default(),
        datetime_end_utc: optional(row, 3, "qsos.datetime_end_utc", reasons),
        frequency_hz: required(row, 4, "qsos.frequency_hz", reasons).unwrap_or_default(),
        band: optional(row, 5, "qsos.band", reasons),
        mode: required(row, 6, "qsos.mode", reasons).unwrap_or_default(),
        submode: optional(row, 7, "qsos.submode", reasons),
        rst_sent: optional(row, 8, "qsos.rst_sent", reasons),
        rst_received: optional(row, 9, "qsos.rst_received", reasons),
        grid_locator: optional(row, 10, "qsos.grid_locator", reasons),
        name: optional(row, 11, "qsos.name", reasons),
        qth: optional(row, 12, "qsos.qth", reasons),
        notes: required(row, 13, "qsos.notes", reasons).unwrap_or_default(),
        created_at_utc: required(row, 14, "qsos.created_at_utc", reasons).unwrap_or_default(),
        updated_at_utc: required(row, 15, "qsos.updated_at_utc", reasons).unwrap_or_default(),
    }
}

/// Collect the reasons recorded while parsing one metadata row; any
/// reason turns the parse into a quarantine cause.
fn finish_metadata(
    metadata: ModeMetadata,
    reasons: Vec<String>,
) -> std::result::Result<ModeMetadata, String> {
    if reasons.is_empty() {
        Ok(metadata)
    } else {
        Err(reasons.join("; "))
    }
}

fn parse_dmr_metadata(row: &rusqlite::Row<'_>) -> std::result::Result<ModeMetadata, String> {
    let mut reasons = Vec::new();
    let call_type =
        required::<String>(row, 23, "dmr_metadata.call_type", &mut reasons).and_then(|value| {
            match value.parse::<DmrCallType>() {
                Ok(parsed) => Some(parsed),
                Err(error) => {
                    reasons.push(format!("invalid DMR call_type {value:?}: {error}"));
                    None
                }
            }
        });
    let access_type = required::<String>(row, 24, "digital_routes.access_type", &mut reasons)
        .and_then(|value| match value.parse::<DmrAccessType>() {
            Ok(parsed) => Some(parsed),
            Err(error) => {
                reasons.push(format!("invalid DMR access_type {value:?}: {error}"));
                None
            }
        });
    let metadata = DmrMetadata {
        remote_dmr_id: optional(row, 17, "dmr_metadata.remote_dmr_id", &mut reasons),
        local_dmr_id: optional(row, 18, "dmr_metadata.local_dmr_id", &mut reasons),
        talkgroup: optional(row, 19, "dmr_metadata.talkgroup", &mut reasons),
        timeslot: optional(row, 20, "dmr_metadata.timeslot", &mut reasons),
        color_code: optional(row, 21, "dmr_metadata.color_code", &mut reasons),
        network: optional(row, 22, "digital_routes.network", &mut reasons),
        // Placeholders, discarded with the metadata when a reason was
        // recorded above (the item degrades to Generic + quarantine).
        call_type: call_type.unwrap_or(DmrCallType::Group),
        access_type: access_type.unwrap_or(DmrAccessType::Simplex),
        repeater_callsign: optional(row, 25, "digital_routes.repeater_callsign", &mut reasons),
        hotspot: optional(row, 26, "digital_routes.hotspot", &mut reasons),
        rx_frequency_hz: optional(row, 27, "dmr_metadata.rx_frequency_hz", &mut reasons),
        tx_frequency_hz: optional(row, 28, "dmr_metadata.tx_frequency_hz", &mut reasons),
        notes: required(row, 29, "dmr_metadata.notes", &mut reasons).unwrap_or_default(),
    };
    finish_metadata(ModeMetadata::Dmr(metadata), reasons)
}

fn parse_ft8_metadata(row: &rusqlite::Row<'_>) -> std::result::Result<ModeMetadata, String> {
    let mut reasons = Vec::new();
    let metadata = Ft8Metadata {
        snr_sent_db: optional(row, 31, "ft8_metadata.snr_sent_db", &mut reasons),
        snr_received_db: optional(row, 32, "ft8_metadata.snr_received_db", &mut reasons),
        power_watts: optional(row, 33, "ft8_metadata.power_watts", &mut reasons),
        audio_frequency_hz: optional(row, 34, "ft8_metadata.audio_frequency_hz", &mut reasons),
        source_software: optional(row, 35, "ft8_metadata.source_software", &mut reasons),
        protocol: optional(row, 36, "ft8_metadata.protocol", &mut reasons),
        final_message: optional(row, 37, "ft8_metadata.final_message", &mut reasons),
    };
    finish_metadata(ModeMetadata::Ft8(metadata), reasons)
}

fn parse_dstar_metadata(row: &rusqlite::Row<'_>) -> std::result::Result<ModeMetadata, String> {
    let mut reasons = Vec::new();
    let metadata = DStarMetadata {
        reflector: optional(row, 39, "dstar_metadata.reflector", &mut reasons),
        module: optional(row, 40, "dstar_metadata.module", &mut reasons),
        mycall: optional(row, 41, "dstar_metadata.mycall", &mut reasons),
        urcall: optional(row, 42, "dstar_metadata.urcall", &mut reasons),
        rpt1: optional(row, 43, "dstar_metadata.rpt1", &mut reasons),
        rpt2: optional(row, 44, "dstar_metadata.rpt2", &mut reasons),
        notes: required(row, 45, "dstar_metadata.notes", &mut reasons).unwrap_or_default(),
    };
    finish_metadata(ModeMetadata::Dstar(metadata), reasons)
}

fn parse_ysf_metadata(row: &rusqlite::Row<'_>) -> std::result::Result<ModeMetadata, String> {
    let mut reasons = Vec::new();
    let access_type = required::<String>(
        row,
        YSF_OFFSET + 5,
        "ysf_metadata.access_type",
        &mut reasons,
    )
    .and_then(|value| match value.parse::<YsfAccessType>() {
        Ok(parsed) => Some(parsed),
        Err(error) => {
            reasons.push(format!("invalid YSF access_type {value:?}: {error}"));
            None
        }
    });
    let metadata = YsfMetadata {
        room: optional(row, YSF_OFFSET + 1, "ysf_metadata.room", &mut reasons),
        wires_x_node: optional(
            row,
            YSF_OFFSET + 2,
            "ysf_metadata.wires_x_node",
            &mut reasons,
        ),
        repeater: optional(row, YSF_OFFSET + 3, "ysf_metadata.repeater", &mut reasons),
        network: optional(row, YSF_OFFSET + 4, "ysf_metadata.network", &mut reasons),
        // Placeholder, discarded with the metadata when a reason was
        // recorded above (the item degrades to Generic + quarantine).
        access_type: access_type.unwrap_or(YsfAccessType::Simplex),
        tx_dg_id: optional(row, YSF_OFFSET + 6, "ysf_metadata.tx_dg_id", &mut reasons),
        rx_dg_id: optional(row, YSF_OFFSET + 7, "ysf_metadata.rx_dg_id", &mut reasons),
        notes: required(row, YSF_OFFSET + 8, "ysf_metadata.notes", &mut reasons)
            .unwrap_or_default(),
    };
    finish_metadata(ModeMetadata::Ysf(metadata), reasons)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::NewQso;

    fn metadata(reflector: &str, module: &str, rpt1: &str) -> DStarMetadata {
        DStarMetadata {
            reflector: Some(reflector.into()),
            module: Some(module.into()),
            mycall: Some("PY2LOCAL G".into()),
            urcall: Some("CQCQCQ".into()),
            rpt1: Some(rpt1.into()),
            rpt2: Some("PY2RPT G".into()),
            notes: "D-STAR test".into(),
        }
    }

    fn ysf_metadata(room: &str, node: &str, tx_dg_id: u8, rx_dg_id: u8) -> YsfMetadata {
        YsfMetadata {
            room: Some(room.into()),
            wires_x_node: Some(node.into()),
            repeater: Some("PY2RPT".into()),
            network: Some("YSF".into()),
            access_type: YsfAccessType::Repeater,
            tx_dg_id: Some(tx_dg_id),
            rx_dg_id: Some(rx_dg_id),
            notes: "YSF test".into(),
        }
    }

    #[test]
    fn list_items_hydrates_dstar_metadata_without_affecting_generic_qsos() {
        let repository = QsoRepository::in_memory().unwrap();
        let dstar_qso = NewQso::new("PY2DSTAR", 1_700_000_001, 145_670_000, "DSTAR").unwrap();
        let expected = metadata("REF001 C", "C", "PY2RPT B");
        repository
            .insert_dstar(&dstar_qso, &expected, 1_700_000_010)
            .unwrap();
        let generic = NewQso::new("PY2FM", 1_700_000_000, 145_500_000, "FM").unwrap();
        repository.insert(&generic, 1_700_000_010).unwrap();

        let items = repository.selection_items(&QsoSelection::All).unwrap();

        assert_eq!(items.len(), 2);
        assert_eq!(items[0].qso.callsign, "PY2DSTAR");
        assert_eq!(items[0].metadata, ModeMetadata::Dstar(expected));
        assert_eq!(items[1].qso.callsign, "PY2FM");
        assert_eq!(items[1].metadata, ModeMetadata::Generic);
    }

    #[test]
    fn mapper_quarantines_missing_mismatched_and_multiple_specialized_metadata() {
        let repository = QsoRepository::in_memory().unwrap();
        // Seed a legacy invalid row directly: the generic insert path now
        // rejects specialized modes, so this state can only come from an
        // old/corrupt database.
        let missing = NewQso::new("PY2MISS", 1_700_000_001, 14_074_000, "FT8").unwrap();
        super::super::insert_qso(&repository.connection, &missing, 1_700_000_010).unwrap();
        let items = repository.selection_items(&QsoSelection::All).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].metadata, ModeMetadata::Generic);
        assert!(items[0]
            .quarantine
            .as_deref()
            .is_some_and(|reason| reason.contains("missing its specialized metadata")));

        repository.delete(repository.list().unwrap()[0].id).unwrap();
        let generic = NewQso::new("PY2BAD", 1_700_000_002, 145_500_000, "FM").unwrap();
        let qso_id = repository.insert(&generic, 1_700_000_010).unwrap();
        repository
            .connection
            .execute("INSERT INTO ft8_metadata(qso_id) VALUES (?1)", [qso_id])
            .unwrap();
        let items = repository.selection_items(&QsoSelection::All).unwrap();
        assert_eq!(items[0].metadata, ModeMetadata::Generic);
        assert!(items[0]
            .quarantine
            .as_deref()
            .is_some_and(|reason| reason.contains("incompatible")));

        repository
            .connection
            .execute("UPDATE qsos SET mode = 'FT8' WHERE id = ?1", [qso_id])
            .unwrap();
        repository
            .connection
            .execute("INSERT INTO dstar_metadata(qso_id) VALUES (?1)", [qso_id])
            .unwrap();
        let items = repository.selection_items(&QsoSelection::All).unwrap();
        assert_eq!(items[0].metadata, ModeMetadata::Generic);
        assert!(items[0]
            .quarantine
            .as_deref()
            .is_some_and(|reason| reason.contains("multiple specialized metadata")));
    }

    #[test]
    fn invalid_records_list_in_quarantine_without_dropping_the_page() {
        let repository = QsoRepository::in_memory().unwrap();
        let good = NewQso::new("PY2GOOD", 1_700_000_100, 145_500_000, "FM").unwrap();
        repository.insert(&good, 1_700_000_200).unwrap();

        // DMR metadata whose digital route was deleted.
        let dmr_qso = NewQso::new("PY2NOROUTE", 1_700_000_101, 438_500_000, "DMR").unwrap();
        let dmr = DmrMetadata {
            remote_dmr_id: None,
            local_dmr_id: None,
            talkgroup: Some(724),
            timeslot: Some(1),
            color_code: Some(1),
            network: None,
            call_type: DmrCallType::Group,
            access_type: DmrAccessType::Simplex,
            repeater_callsign: None,
            hotspot: None,
            rx_frequency_hz: None,
            tx_frequency_hz: None,
            notes: String::new(),
        };
        let no_route_id = repository
            .insert_dmr(&dmr_qso, &dmr, 1_700_000_200)
            .unwrap();
        repository
            .connection
            .execute(
                "DELETE FROM digital_routes WHERE qso_id = ?1",
                [no_route_id],
            )
            .unwrap();

        // Extra digital route on a generic QSO.
        let extra = NewQso::new("PY2EXTRA", 1_700_000_102, 145_500_000, "FM").unwrap();
        let extra_id = repository.insert(&extra, 1_700_000_200).unwrap();
        repository
            .connection
            .execute(
                "INSERT INTO digital_routes(qso_id, access_type) VALUES (?1, 'simplex')",
                [extra_id],
            )
            .unwrap();

        // Unknown stored enum and out-of-range numerics, seeded past the
        // CHECK constraints the way a corrupt/legacy database could hold
        // them.
        repository
            .connection
            .execute_batch("PRAGMA ignore_check_constraints = ON;")
            .unwrap();
        let bad_enum = NewQso::new("PY2ENUM", 1_700_000_103, 145_562_500, "C4FM").unwrap();
        let bad_enum_id = super::super::insert_qso(&repository.connection, &bad_enum, 1).unwrap();
        repository
            .connection
            .execute(
                "INSERT INTO ysf_metadata(qso_id, access_type) VALUES (?1, 'carrier-pigeon')",
                [bad_enum_id],
            )
            .unwrap();
        let bad_range = NewQso::new("PY2RANGE", 1_700_000_104, 14_074_000, "FT8").unwrap();
        let bad_range_id = super::super::insert_qso(&repository.connection, &bad_range, 1).unwrap();
        repository
            .connection
            .execute(
                "INSERT INTO ft8_metadata(qso_id, snr_received_db, power_watts)
                 VALUES (?1, 40000, -5)",
                [bad_range_id],
            )
            .unwrap();
        repository
            .connection
            .execute_batch("PRAGMA ignore_check_constraints = OFF;")
            .unwrap();

        // Wrong storage type in a QSO column.
        let bad_type = NewQso::new("PY2TYPE", 1_700_000_105, 145_500_000, "FM").unwrap();
        let bad_type_id = repository.insert(&bad_type, 1_700_000_200).unwrap();
        repository
            .connection
            .execute(
                "UPDATE qsos SET frequency_hz = 'not-a-number' WHERE id = ?1",
                [bad_type_id],
            )
            .unwrap();

        let page = repository.search_page("", 0, 100).unwrap();
        assert_eq!(page.total, 6);
        assert_eq!(page.items.len(), 6);
        let by_callsign = |callsign: &str| {
            page.items
                .iter()
                .find(|item| item.qso.callsign == callsign)
                .unwrap_or_else(|| panic!("missing {callsign}"))
        };
        assert_eq!(by_callsign("PY2GOOD").quarantine, None);
        for (callsign, reason_part) in [
            ("PY2NOROUTE", "without its digital route"),
            ("PY2EXTRA", "digital route without DMR metadata"),
            ("PY2ENUM", "invalid YSF access_type"),
            ("PY2RANGE", "ft8_metadata.snr_received_db"),
            ("PY2TYPE", "qsos.frequency_hz"),
        ] {
            let item = by_callsign(callsign);
            assert_eq!(item.metadata, ModeMetadata::Generic, "{callsign}");
            let reason = item.quarantine.as_deref().unwrap_or_else(|| {
                panic!("{callsign} should be quarantined");
            });
            assert!(reason.contains(reason_part), "{callsign}: {reason}");
        }
    }

    #[test]
    fn list_items_hydrates_ysf_metadata_and_preserves_generic_qsos() {
        let repository = QsoRepository::in_memory().unwrap();
        let ysf = NewQso::new("PY2YSF", 1_700_000_001, 145_500_000, "C4FM").unwrap();
        let expected = ysf_metadata("Brazil", "PY2NODE", 10, 20);
        repository
            .insert_ysf(&ysf, &expected, 1_700_000_010)
            .unwrap();
        repository
            .insert(
                &NewQso::new("PY2FM", 1_700_000_000, 145_500_000, "FM").unwrap(),
                1_700_000_010,
            )
            .unwrap();

        let items = repository.selection_items(&QsoSelection::All).unwrap();

        assert_eq!(items.len(), 2);
        assert_eq!(items[0].metadata, ModeMetadata::Ysf(expected));
        assert_eq!(items[1].metadata, ModeMetadata::Generic);
    }

    #[test]
    fn searches_ysf_with_combined_case_insensitive_filters_and_either_dg_id() {
        let repository = QsoRepository::in_memory().unwrap();
        for (callsign, datetime, room, node, tx, rx) in [
            ("PY2TX", 1_700_000_001, "Brazil Room", "PY2NODE", 10, 20),
            ("PY2RX", 1_700_000_002, "Brazil Room", "PY2NODE", 30, 10),
            ("PY2OTHER", 1_700_000_003, "America", "OTHER", 10, 40),
        ] {
            let qso = NewQso::new(callsign, datetime, 145_500_000, "C4FM").unwrap();
            repository
                .insert_ysf(&qso, &ysf_metadata(room, node, tx, rx), datetime + 10)
                .unwrap();
        }

        let result = repository
            .search_ysf(&YsfFilter {
                room: Some(" brazil ".into()),
                wires_x_node: Some(" py2node ".into()),
                dg_id: Some(10),
            })
            .unwrap();

        assert_eq!(
            result
                .iter()
                .map(|qso| qso.callsign.as_str())
                .collect::<Vec<_>>(),
            ["PY2RX", "PY2TX"]
        );
        assert_eq!(
            repository.search_ysf(&YsfFilter::default()).unwrap().len(),
            3
        );
    }

    #[test]
    fn paginates_ysf_in_order_with_metadata_and_reports_absence() {
        let repository = QsoRepository::in_memory().unwrap();
        for (callsign, datetime) in [("PY2OLD", 1_700_000_001), ("PY2NEW", 1_700_000_002)] {
            let qso = NewQso::new(callsign, datetime, 145_500_000, "C4FM").unwrap();
            repository
                .insert_ysf(&qso, &ysf_metadata("Brazil", "NODE", 10, 20), datetime + 10)
                .unwrap();
        }

        let page = repository
            .search_ysf_page(&YsfFilter::default(), 1, 1)
            .unwrap();
        assert_eq!((page.total, page.offset, page.limit), (2, 1, 1));
        assert_eq!(page.items[0].qso.callsign, "PY2OLD");
        assert!(matches!(page.items[0].metadata, ModeMetadata::Ysf(_)));

        let absent = repository
            .search_ysf_page(
                &YsfFilter {
                    room: Some("missing".into()),
                    ..Default::default()
                },
                0,
                10,
            )
            .unwrap();
        assert_eq!(absent.total, 0);
        assert!(absent.items.is_empty());
    }

    #[test]
    fn searches_dstar_with_combined_filters_and_preserves_ordering() {
        let repository = QsoRepository::in_memory().unwrap();
        for (callsign, datetime, reflector, module, rpt1) in [
            ("PY2OLD", 1_700_000_000, "REF001 C", "C", "PY2RPT B"),
            ("PY2NEW", 1_700_000_002, "REF001 C", "C", "PY2RPT B"),
            ("PY2OTHER", 1_700_000_003, "REF002 A", "A", "PY2ALT C"),
        ] {
            let qso = NewQso::new(callsign, datetime, 145_670_000, "DSTAR").unwrap();
            repository
                .insert_dstar(&qso, &metadata(reflector, module, rpt1), datetime + 10)
                .unwrap();
        }
        let filter = DstarFilter {
            reflector: Some(" ref001 ".into()),
            module: Some(" c ".into()),
            rpt1: Some(" py2rpt ".into()),
        };

        let qsos = repository.search_dstar(&filter).unwrap();

        assert_eq!(
            qsos.iter()
                .map(|qso| qso.callsign.as_str())
                .collect::<Vec<_>>(),
            ["PY2NEW", "PY2OLD"]
        );
    }

    #[test]
    fn paginates_dstar_results_and_returns_joined_metadata() {
        let repository = QsoRepository::in_memory().unwrap();
        for (callsign, datetime) in [("PY2ONE", 1_700_000_001), ("PY2TWO", 1_700_000_002)] {
            let qso = NewQso::new(callsign, datetime, 145_670_000, "DSTAR").unwrap();
            repository
                .insert_dstar(&qso, &metadata("REF001 C", "C", "PY2RPT B"), datetime + 10)
                .unwrap();
        }

        let page = repository
            .search_dstar_page(&DstarFilter::default(), 1, 1)
            .unwrap();

        assert_eq!(page.total, 2);
        assert_eq!(page.offset, 1);
        assert_eq!(page.limit, 1);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].qso.callsign, "PY2ONE");
        let ModeMetadata::Dstar(metadata) = &page.items[0].metadata else {
            panic!("expected D-STAR metadata");
        };
        assert_eq!(metadata.reflector.as_deref(), Some("REF001 C"));
    }
}
