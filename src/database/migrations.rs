use rusqlite::{Connection, Error, Result};

pub(crate) const CURRENT_SCHEMA_VERSION: i64 = 7;

const INITIAL_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at_utc INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS qsos (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    callsign TEXT NOT NULL,
    datetime_start_utc INTEGER NOT NULL,
    datetime_end_utc INTEGER,
    frequency_hz INTEGER NOT NULL CHECK (frequency_hz > 0),
    band TEXT,
    mode TEXT NOT NULL,
    submode TEXT,
    rst_sent TEXT,
    rst_received TEXT,
    grid_locator TEXT,
    name TEXT,
    qth TEXT,
    notes TEXT NOT NULL DEFAULT '',
    created_at_utc INTEGER NOT NULL,
    updated_at_utc INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_qsos_callsign ON qsos(callsign);
CREATE INDEX IF NOT EXISTS idx_qsos_datetime_start ON qsos(datetime_start_utc);
CREATE INDEX IF NOT EXISTS idx_qsos_mode ON qsos(mode);

INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc)
VALUES (1, CAST(strftime('%s', 'now') AS INTEGER));
"#;

// New databases get the access_type CHECK below. Databases created before it
// existed keep the historical table without the CHECK: the schema fingerprint
// accepts that exact legacy shape as a known variant instead of forcing a
// table rebuild (and a schema version bump) for a constraint the application
// layer already enforces when reading and writing routes. Removing the CHECK
// from a new database is therefore indistinguishable from a legacy database;
// that trade-off is accepted and documented in the fingerprint spec.
const DMR_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS digital_routes (
    qso_id INTEGER PRIMARY KEY,
    access_type TEXT NOT NULL CHECK (access_type IN ('simplex', 'repeater', 'hotspot')),
    network TEXT,
    repeater_callsign TEXT,
    hotspot TEXT,
    FOREIGN KEY (qso_id) REFERENCES qsos(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS dmr_metadata (
    qso_id INTEGER PRIMARY KEY,
    remote_dmr_id INTEGER CHECK (remote_dmr_id > 0),
    local_dmr_id INTEGER CHECK (local_dmr_id > 0),
    talkgroup INTEGER CHECK (talkgroup > 0),
    timeslot INTEGER CHECK (timeslot BETWEEN 1 AND 2),
    color_code INTEGER CHECK (color_code BETWEEN 0 AND 15),
    call_type TEXT NOT NULL CHECK (call_type IN ('group', 'private')),
    rx_frequency_hz INTEGER CHECK (rx_frequency_hz > 0),
    tx_frequency_hz INTEGER CHECK (tx_frequency_hz > 0),
    notes TEXT NOT NULL DEFAULT '',
    FOREIGN KEY (qso_id) REFERENCES qsos(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_dmr_metadata_remote_id ON dmr_metadata(remote_dmr_id);
CREATE INDEX IF NOT EXISTS idx_dmr_metadata_talkgroup ON dmr_metadata(talkgroup);

INSERT INTO schema_migrations(version, applied_at_utc)
VALUES (2, CAST(strftime('%s', 'now') AS INTEGER));
"#;

const ADIF_EXTRA_FIELDS_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS adif_extra_fields (
    qso_id INTEGER NOT NULL,
    field_order INTEGER NOT NULL,
    name TEXT NOT NULL,
    value TEXT NOT NULL,
    data_type TEXT,
    PRIMARY KEY (qso_id, field_order),
    FOREIGN KEY (qso_id) REFERENCES qsos(id) ON DELETE CASCADE
);

INSERT INTO schema_migrations(version, applied_at_utc)
VALUES (4, CAST(strftime('%s', 'now') AS INTEGER));
"#;

const QUERY_INDEXES_SCHEMA: &str = r#"
CREATE INDEX IF NOT EXISTS idx_qsos_datetime_start_id_desc
ON qsos(datetime_start_utc DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_qsos_mode_datetime_start_id_desc
ON qsos(mode, datetime_start_utc DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_qsos_callsign_nocase
ON qsos(callsign COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_qsos_grid_locator_nocase
ON qsos(grid_locator COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_qsos_band_nocase
ON qsos(band COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_dmr_metadata_local_id ON dmr_metadata(local_dmr_id);
CREATE INDEX IF NOT EXISTS idx_dmr_metadata_timeslot ON dmr_metadata(timeslot);
CREATE INDEX IF NOT EXISTS idx_digital_routes_network_nocase
ON digital_routes(network COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_digital_routes_repeater_nocase
ON digital_routes(repeater_callsign COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_digital_routes_hotspot_nocase
ON digital_routes(hotspot COLLATE NOCASE);

INSERT INTO schema_migrations(version, applied_at_utc)
VALUES (5, CAST(strftime('%s', 'now') AS INTEGER));
"#;

const DSTAR_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS dstar_metadata (
    qso_id INTEGER PRIMARY KEY,
    reflector TEXT,
    module TEXT,
    mycall TEXT,
    urcall TEXT,
    rpt1 TEXT,
    rpt2 TEXT,
    notes TEXT NOT NULL DEFAULT '',
    FOREIGN KEY (qso_id) REFERENCES qsos(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_dstar_metadata_reflector_nocase
ON dstar_metadata(reflector COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_dstar_metadata_module_nocase
ON dstar_metadata(module COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_dstar_metadata_rpt1_nocase
ON dstar_metadata(rpt1 COLLATE NOCASE);

INSERT INTO schema_migrations(version, applied_at_utc)
VALUES (6, CAST(strftime('%s', 'now') AS INTEGER));
"#;

const YSF_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS ysf_metadata (
    qso_id INTEGER PRIMARY KEY,
    room TEXT,
    wires_x_node TEXT,
    repeater TEXT,
    network TEXT,
    access_type TEXT NOT NULL CHECK (access_type IN ('simplex', 'repeater', 'hotspot')),
    tx_dg_id INTEGER CHECK (tx_dg_id BETWEEN 0 AND 99),
    rx_dg_id INTEGER CHECK (rx_dg_id BETWEEN 0 AND 99),
    notes TEXT NOT NULL DEFAULT '',
    FOREIGN KEY (qso_id) REFERENCES qsos(id) ON DELETE CASCADE
);


CREATE INDEX IF NOT EXISTS idx_ysf_metadata_tx_dg_id ON ysf_metadata(tx_dg_id);
CREATE INDEX IF NOT EXISTS idx_ysf_metadata_rx_dg_id ON ysf_metadata(rx_dg_id);

INSERT INTO schema_migrations(version, applied_at_utc)
VALUES (7, CAST(strftime('%s', 'now') AS INTEGER));
"#;

const FT8_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS ft8_metadata (
    qso_id INTEGER PRIMARY KEY,
    snr_sent_db INTEGER CHECK (snr_sent_db BETWEEN -50 AND 50),
    snr_received_db INTEGER CHECK (snr_received_db BETWEEN -50 AND 50),
    power_watts INTEGER CHECK (power_watts > 0),
    audio_frequency_hz INTEGER CHECK (audio_frequency_hz > 0),
    source_software TEXT,
    protocol TEXT,
    final_message TEXT,
    FOREIGN KEY (qso_id) REFERENCES qsos(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_ft8_metadata_snr_received ON ft8_metadata(snr_received_db);

INSERT INTO schema_migrations(version, applied_at_utc)
VALUES (3, CAST(strftime('%s', 'now') AS INTEGER));
"#;

pub fn run(connection: &mut Connection) -> Result<()> {
    reject_future_schema(connection)?;
    let transaction = connection.transaction()?;
    transaction.execute_batch(INITIAL_SCHEMA)?;

    let has_dmr_schema: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 2)",
        [],
        |row| row.get(0),
    )?;
    if !has_dmr_schema {
        transaction.execute_batch(DMR_SCHEMA)?;
    }

    let has_ft8_schema: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 3)",
        [],
        |row| row.get(0),
    )?;
    if !has_ft8_schema {
        transaction.execute_batch(FT8_SCHEMA)?;
    }

    let has_adif_extra_fields: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 4)",
        [],
        |row| row.get(0),
    )?;
    if !has_adif_extra_fields {
        transaction.execute_batch(ADIF_EXTRA_FIELDS_SCHEMA)?;
    }

    let has_query_indexes: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 5)",
        [],
        |row| row.get(0),
    )?;
    if !has_query_indexes {
        transaction.execute_batch(QUERY_INDEXES_SCHEMA)?;
    }

    let has_dstar_schema: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 6)",
        [],
        |row| row.get(0),
    )?;
    if !has_dstar_schema {
        transaction.execute_batch(DSTAR_SCHEMA)?;
    }

    let has_ysf_schema: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 7)",
        [],
        |row| row.get(0),
    )?;
    if !has_ysf_schema {
        transaction.execute_batch(YSF_SCHEMA)?;
    }

    validate_schema(&transaction)?;
    transaction.commit()
}

fn reject_future_schema(connection: &Connection) -> Result<()> {
    let has_migrations: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations')",
        [],
        |row| row.get(0),
    )?;
    if !has_migrations {
        return Ok(());
    }
    let version: Option<i64> =
        connection.query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })?;
    if version.is_some_and(|version| version > CURRENT_SCHEMA_VERSION) {
        return Err(Error::InvalidParameterName(format!(
            "database schema version is newer than supported version {CURRENT_SCHEMA_VERSION}"
        )));
    }
    Ok(())
}

pub(super) fn validate_current_schema(connection: &Connection) -> Result<()> {
    reject_future_schema(connection)?;
    validate_schema(connection)
}

// ---------------------------------------------------------------------------
// Schema fingerprint
//
// A database is only accepted when its schema is exactly the one the
// migrations of its version produce: no extra tables, views, triggers or
// indexes, and every expected table matches on columns (name, declared type,
// NOT NULL, primary-key position, default, generated/hidden flag via
// table_xinfo), foreign keys (via foreign_key_list), CHECK constraints (in
// the normalized CREATE TABLE SQL) and indexes (definition SQL plus
// uniqueness/origin/partial flags via index_list). Anything else is reported
// with a named reason instead of being silently trusted.
//
// The one historical exception is digital_routes.access_type: databases
// created before the CHECK was added to DMR_SCHEMA legitimately lack it.
// That exact legacy shape (zero CHECKs on the table) is accepted for every
// version that has the table; a new database always gets the CHECK. No
// migration 8 / table rebuild is created just for this constraint.
// ---------------------------------------------------------------------------

const MAX_SCHEMA_OBJECTS: usize = 512;
const MAX_FINGERPRINT_PROBLEMS: usize = 64;
const MAX_COLUMNS_PER_TABLE: usize = 64;
const MAX_FOREIGN_KEYS_PER_TABLE: usize = 16;
const MAX_INDEXES_PER_TABLE: usize = 64;

struct ColumnSpec {
    name: &'static str,
    declared_type: &'static str,
    not_null: bool,
    primary_key: i64,
    default: Option<&'static str>,
}

const fn column(
    name: &'static str,
    declared_type: &'static str,
    not_null: bool,
    primary_key: i64,
) -> ColumnSpec {
    ColumnSpec {
        name,
        declared_type,
        not_null,
        primary_key,
        default: None,
    }
}

const fn column_with_default(
    name: &'static str,
    declared_type: &'static str,
    not_null: bool,
    primary_key: i64,
    default: &'static str,
) -> ColumnSpec {
    ColumnSpec {
        name,
        declared_type,
        not_null,
        primary_key,
        default: Some(default),
    }
}

struct TableSpec {
    name: &'static str,
    since: i64,
    columns: &'static [ColumnSpec],
    /// Normalized CHECK fragments that must appear in the table SQL.
    checks: &'static [&'static str],
    /// Accept the historical shape with no CHECKs at all (digital_routes).
    legacy_without_checks: bool,
    /// The table has exactly one FK: qso_id -> qsos(id) ON DELETE CASCADE.
    qso_foreign_key: bool,
}

struct IndexSpec {
    name: &'static str,
    table: &'static str,
    since: i64,
    sql: &'static str,
}

const TABLE_SPECS: &[TableSpec] = &[
    TableSpec {
        name: "schema_migrations",
        since: 1,
        columns: &[
            column("version", "INTEGER", false, 1),
            column("applied_at_utc", "INTEGER", true, 0),
        ],
        checks: &[],
        legacy_without_checks: false,
        qso_foreign_key: false,
    },
    TableSpec {
        name: "qsos",
        since: 1,
        columns: &[
            column("id", "INTEGER", false, 1),
            column("callsign", "TEXT", true, 0),
            column("datetime_start_utc", "INTEGER", true, 0),
            column("datetime_end_utc", "INTEGER", false, 0),
            column("frequency_hz", "INTEGER", true, 0),
            column("band", "TEXT", false, 0),
            column("mode", "TEXT", true, 0),
            column("submode", "TEXT", false, 0),
            column("rst_sent", "TEXT", false, 0),
            column("rst_received", "TEXT", false, 0),
            column("grid_locator", "TEXT", false, 0),
            column("name", "TEXT", false, 0),
            column("qth", "TEXT", false, 0),
            column_with_default("notes", "TEXT", true, 0, "''"),
            column("created_at_utc", "INTEGER", true, 0),
            column("updated_at_utc", "INTEGER", true, 0),
        ],
        checks: &["check(frequency_hz>0)"],
        legacy_without_checks: false,
        qso_foreign_key: false,
    },
    TableSpec {
        name: "digital_routes",
        since: 2,
        columns: &[
            column("qso_id", "INTEGER", false, 1),
            column("access_type", "TEXT", true, 0),
            column("network", "TEXT", false, 0),
            column("repeater_callsign", "TEXT", false, 0),
            column("hotspot", "TEXT", false, 0),
        ],
        checks: &["check(access_typein('simplex','repeater','hotspot'))"],
        // Historical databases have no CHECK here; see the note above.
        legacy_without_checks: true,
        qso_foreign_key: true,
    },
    TableSpec {
        name: "dmr_metadata",
        since: 2,
        columns: &[
            column("qso_id", "INTEGER", false, 1),
            column("remote_dmr_id", "INTEGER", false, 0),
            column("local_dmr_id", "INTEGER", false, 0),
            column("talkgroup", "INTEGER", false, 0),
            column("timeslot", "INTEGER", false, 0),
            column("color_code", "INTEGER", false, 0),
            column("call_type", "TEXT", true, 0),
            column("rx_frequency_hz", "INTEGER", false, 0),
            column("tx_frequency_hz", "INTEGER", false, 0),
            column_with_default("notes", "TEXT", true, 0, "''"),
        ],
        checks: &[
            "check(remote_dmr_id>0)",
            "check(local_dmr_id>0)",
            "check(talkgroup>0)",
            "check(timeslotbetween1and2)",
            "check(color_codebetween0and15)",
            "check(call_typein('group','private'))",
            "check(rx_frequency_hz>0)",
            "check(tx_frequency_hz>0)",
        ],
        legacy_without_checks: false,
        qso_foreign_key: true,
    },
    TableSpec {
        name: "ft8_metadata",
        since: 3,
        columns: &[
            column("qso_id", "INTEGER", false, 1),
            column("snr_sent_db", "INTEGER", false, 0),
            column("snr_received_db", "INTEGER", false, 0),
            column("power_watts", "INTEGER", false, 0),
            column("audio_frequency_hz", "INTEGER", false, 0),
            column("source_software", "TEXT", false, 0),
            column("protocol", "TEXT", false, 0),
            column("final_message", "TEXT", false, 0),
        ],
        checks: &[
            "check(snr_sent_dbbetween-50and50)",
            "check(snr_received_dbbetween-50and50)",
            "check(power_watts>0)",
            "check(audio_frequency_hz>0)",
        ],
        legacy_without_checks: false,
        qso_foreign_key: true,
    },
    TableSpec {
        name: "adif_extra_fields",
        since: 4,
        columns: &[
            column("qso_id", "INTEGER", true, 1),
            column("field_order", "INTEGER", true, 2),
            column("name", "TEXT", true, 0),
            column("value", "TEXT", true, 0),
            column("data_type", "TEXT", false, 0),
        ],
        checks: &[],
        legacy_without_checks: false,
        qso_foreign_key: true,
    },
    TableSpec {
        name: "dstar_metadata",
        since: 6,
        columns: &[
            column("qso_id", "INTEGER", false, 1),
            column("reflector", "TEXT", false, 0),
            column("module", "TEXT", false, 0),
            column("mycall", "TEXT", false, 0),
            column("urcall", "TEXT", false, 0),
            column("rpt1", "TEXT", false, 0),
            column("rpt2", "TEXT", false, 0),
            column_with_default("notes", "TEXT", true, 0, "''"),
        ],
        checks: &[],
        legacy_without_checks: false,
        qso_foreign_key: true,
    },
    TableSpec {
        name: "ysf_metadata",
        since: 7,
        columns: &[
            column("qso_id", "INTEGER", false, 1),
            column("room", "TEXT", false, 0),
            column("wires_x_node", "TEXT", false, 0),
            column("repeater", "TEXT", false, 0),
            column("network", "TEXT", false, 0),
            column("access_type", "TEXT", true, 0),
            column("tx_dg_id", "INTEGER", false, 0),
            column("rx_dg_id", "INTEGER", false, 0),
            column_with_default("notes", "TEXT", true, 0, "''"),
        ],
        checks: &[
            "check(access_typein('simplex','repeater','hotspot'))",
            "check(tx_dg_idbetween0and99)",
            "check(rx_dg_idbetween0and99)",
        ],
        legacy_without_checks: false,
        qso_foreign_key: true,
    },
];

const INDEX_SPECS: &[IndexSpec] = &[
    IndexSpec { name: "idx_qsos_callsign", table: "qsos", since: 1, sql: "CREATE INDEX idx_qsos_callsign ON qsos(callsign)" },
    IndexSpec { name: "idx_qsos_datetime_start", table: "qsos", since: 1, sql: "CREATE INDEX idx_qsos_datetime_start ON qsos(datetime_start_utc)" },
    IndexSpec { name: "idx_qsos_mode", table: "qsos", since: 1, sql: "CREATE INDEX idx_qsos_mode ON qsos(mode)" },
    IndexSpec { name: "idx_dmr_metadata_remote_id", table: "dmr_metadata", since: 2, sql: "CREATE INDEX idx_dmr_metadata_remote_id ON dmr_metadata(remote_dmr_id)" },
    IndexSpec { name: "idx_dmr_metadata_talkgroup", table: "dmr_metadata", since: 2, sql: "CREATE INDEX idx_dmr_metadata_talkgroup ON dmr_metadata(talkgroup)" },
    IndexSpec { name: "idx_ft8_metadata_snr_received", table: "ft8_metadata", since: 3, sql: "CREATE INDEX idx_ft8_metadata_snr_received ON ft8_metadata(snr_received_db)" },
    IndexSpec { name: "idx_qsos_datetime_start_id_desc", table: "qsos", since: 5, sql: "CREATE INDEX idx_qsos_datetime_start_id_desc ON qsos(datetime_start_utc DESC, id DESC)" },
    IndexSpec { name: "idx_qsos_mode_datetime_start_id_desc", table: "qsos", since: 5, sql: "CREATE INDEX idx_qsos_mode_datetime_start_id_desc ON qsos(mode, datetime_start_utc DESC, id DESC)" },
    IndexSpec { name: "idx_qsos_callsign_nocase", table: "qsos", since: 5, sql: "CREATE INDEX idx_qsos_callsign_nocase ON qsos(callsign COLLATE NOCASE)" },
    IndexSpec { name: "idx_qsos_grid_locator_nocase", table: "qsos", since: 5, sql: "CREATE INDEX idx_qsos_grid_locator_nocase ON qsos(grid_locator COLLATE NOCASE)" },
    IndexSpec { name: "idx_qsos_band_nocase", table: "qsos", since: 5, sql: "CREATE INDEX idx_qsos_band_nocase ON qsos(band COLLATE NOCASE)" },
    IndexSpec { name: "idx_dmr_metadata_local_id", table: "dmr_metadata", since: 5, sql: "CREATE INDEX idx_dmr_metadata_local_id ON dmr_metadata(local_dmr_id)" },
    IndexSpec { name: "idx_dmr_metadata_timeslot", table: "dmr_metadata", since: 5, sql: "CREATE INDEX idx_dmr_metadata_timeslot ON dmr_metadata(timeslot)" },
    IndexSpec { name: "idx_digital_routes_network_nocase", table: "digital_routes", since: 5, sql: "CREATE INDEX idx_digital_routes_network_nocase ON digital_routes(network COLLATE NOCASE)" },
    IndexSpec { name: "idx_digital_routes_repeater_nocase", table: "digital_routes", since: 5, sql: "CREATE INDEX idx_digital_routes_repeater_nocase ON digital_routes(repeater_callsign COLLATE NOCASE)" },
    IndexSpec { name: "idx_digital_routes_hotspot_nocase", table: "digital_routes", since: 5, sql: "CREATE INDEX idx_digital_routes_hotspot_nocase ON digital_routes(hotspot COLLATE NOCASE)" },
    IndexSpec { name: "idx_dstar_metadata_reflector_nocase", table: "dstar_metadata", since: 6, sql: "CREATE INDEX idx_dstar_metadata_reflector_nocase ON dstar_metadata(reflector COLLATE NOCASE)" },
    IndexSpec { name: "idx_dstar_metadata_module_nocase", table: "dstar_metadata", since: 6, sql: "CREATE INDEX idx_dstar_metadata_module_nocase ON dstar_metadata(module COLLATE NOCASE)" },
    IndexSpec { name: "idx_dstar_metadata_rpt1_nocase", table: "dstar_metadata", since: 6, sql: "CREATE INDEX idx_dstar_metadata_rpt1_nocase ON dstar_metadata(rpt1 COLLATE NOCASE)" },
    IndexSpec { name: "idx_ysf_metadata_tx_dg_id", table: "ysf_metadata", since: 7, sql: "CREATE INDEX idx_ysf_metadata_tx_dg_id ON ysf_metadata(tx_dg_id)" },
    IndexSpec { name: "idx_ysf_metadata_rx_dg_id", table: "ysf_metadata", since: 7, sql: "CREATE INDEX idx_ysf_metadata_rx_dg_id ON ysf_metadata(rx_dg_id)" },
];

fn push_problem(problems: &mut Vec<String>, problem: String) {
    if problems.len() < MAX_FINGERPRINT_PROBLEMS {
        problems.push(problem);
    } else if problems.len() == MAX_FINGERPRINT_PROBLEMS {
        problems.push("additional schema problems omitted".to_string());
    }
}

/// Lowercase, drop whitespace and identifier quoting so DDL formatting
/// differences do not matter, while names, literals and operators do.
fn normalize_sql(sql: &str) -> String {
    sql.chars()
        .filter(|character| !character.is_whitespace())
        .filter(|character| !matches!(character, '"' | '`' | '[' | ']'))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Compare the live schema against the expected fingerprint for `version`
/// (0 = empty database, 1..=CURRENT_SCHEMA_VERSION). Returns named problems;
/// an empty vec means the schema is exactly the legitimate one.
pub(super) fn schema_fingerprint_problems(
    connection: &Connection,
    version: i64,
) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    if !(0..=CURRENT_SCHEMA_VERSION).contains(&version) {
        push_problem(
            &mut problems,
            format!("unsupported schema version {version} for fingerprint check"),
        );
        return Ok(problems);
    }

    // Collect every schema object, capped so a forged database with a huge
    // sqlite_master cannot exhaust memory.
    let mut statement = connection
        .prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name LIMIT ?1")?;
    let rows = statement.query_map([(MAX_SCHEMA_OBJECTS + 1) as i64], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    let mut actual: std::collections::BTreeMap<(String, String), Option<String>> =
        std::collections::BTreeMap::new();
    let mut object_count = 0usize;
    for row in rows {
        let (kind, name, sql) = row?;
        object_count += 1;
        if object_count > MAX_SCHEMA_OBJECTS {
            push_problem(
                &mut problems,
                format!("too many schema objects (more than {MAX_SCHEMA_OBJECTS})"),
            );
            break;
        }
        actual.insert((kind, name), sql);
    }

    let expected_tables: Vec<&TableSpec> = TABLE_SPECS
        .iter()
        .filter(|spec| spec.since <= version)
        .collect();
    let expected_indexes: Vec<&IndexSpec> = INDEX_SPECS
        .iter()
        .filter(|spec| spec.since <= version)
        .collect();

    // Missing expected objects.
    for spec in &expected_tables {
        if !actual.contains_key(&("table".to_string(), spec.name.to_string())) {
            push_problem(&mut problems, format!("missing table {}", spec.name));
        }
    }
    for spec in &expected_indexes {
        if !actual.contains_key(&("index".to_string(), spec.name.to_string())) {
            push_problem(&mut problems, format!("missing index {}", spec.name));
        }
    }
    // qsos uses AUTOINCREMENT, so its bookkeeping table must exist from v1.
    if version >= 1 && !actual.contains_key(&("table".to_string(), "sqlite_sequence".to_string())) {
        push_problem(
            &mut problems,
            "missing table sqlite_sequence (AUTOINCREMENT bookkeeping)".to_string(),
        );
    }

    // Unexpected objects: any extra table, view, trigger or index fails.
    for (kind, name) in actual.keys() {
        if name == "sqlite_sequence" && kind == "table" {
            if version == 0 {
                push_problem(
                    &mut problems,
                    "unexpected table sqlite_sequence".to_string(),
                );
            }
            continue;
        }
        if name.starts_with("sqlite_autoindex_") {
            // Judged per table through index_list (unique/PK constraints).
            continue;
        }
        if name.starts_with("sqlite_") {
            push_problem(&mut problems, format!("unexpected internal {kind} {name}"));
            continue;
        }
        let expected = match kind.as_str() {
            "table" => expected_tables.iter().any(|spec| spec.name == name),
            "index" => expected_indexes.iter().any(|spec| spec.name == name),
            _ => false,
        };
        if !expected {
            push_problem(&mut problems, format!("unexpected {kind} {name}"));
        }
    }

    // Per-table shape: columns, foreign keys, CHECKs, index flags.
    for spec in &expected_tables {
        let Some(sql) = actual.get(&("table".to_string(), spec.name.to_string())) else {
            continue;
        };
        check_table_sql(spec, sql.as_deref(), &mut problems);
        check_table_columns(connection, spec.name, spec.columns, &mut problems)?;
        check_table_foreign_keys(connection, spec, &mut problems)?;
        check_table_indexes(connection, spec, &expected_indexes, &mut problems)?;
    }
    if version >= 1 && actual.contains_key(&("table".to_string(), "sqlite_sequence".to_string())) {
        check_table_columns(
            connection,
            "sqlite_sequence",
            // sqlite_sequence columns carry no declared type.
            &[column("name", "", false, 0), column("seq", "", false, 0)],
            &mut problems,
        )?;
    }

    // Index definitions must match exactly (columns, order, collation).
    for spec in &expected_indexes {
        let Some(sql) = actual.get(&("index".to_string(), spec.name.to_string())) else {
            continue;
        };
        match sql {
            Some(sql) if normalize_sql(sql) == normalize_sql(spec.sql) => {}
            Some(sql) => push_problem(
                &mut problems,
                format!(
                    "index {} has unexpected definition: {}",
                    spec.name,
                    sql.chars().take(160).collect::<String>()
                ),
            ),
            None => push_problem(
                &mut problems,
                format!("index {} has no definition", spec.name),
            ),
        }
    }

    Ok(problems)
}

fn check_table_sql(spec: &TableSpec, sql: Option<&str>, problems: &mut Vec<String>) {
    let Some(sql) = sql else {
        push_problem(problems, format!("table {} has no definition", spec.name));
        return;
    };
    let normalized = normalize_sql(sql);
    if normalized.starts_with("createvirtualtable") {
        push_problem(problems, format!("table {} is a virtual table", spec.name));
        return;
    }
    if normalized.contains("withoutrowid") {
        push_problem(problems, format!("table {} is WITHOUT ROWID", spec.name));
    }
    if normalized.ends_with(")strict") {
        push_problem(problems, format!("table {} is STRICT", spec.name));
    }
    let check_count = normalized.matches("check(").count();
    if spec.legacy_without_checks && check_count == 0 {
        // Known historical shape; see the fingerprint note above.
        return;
    }
    for fragment in spec.checks {
        if !normalized.contains(fragment) {
            push_problem(
                problems,
                format!("table {} is missing CHECK {fragment}", spec.name),
            );
        }
    }
    if check_count != spec.checks.len() {
        push_problem(
            problems,
            format!(
                "table {} has {check_count} CHECK constraints, expected {}",
                spec.name,
                spec.checks.len()
            ),
        );
    }
}

fn check_table_columns(
    connection: &Connection,
    table: &str,
    expected: &[ColumnSpec],
    problems: &mut Vec<String>,
) -> Result<()> {
    let mut statement = connection.prepare(
        "SELECT name, type, \"notnull\", dflt_value, pk, hidden \
         FROM pragma_table_xinfo(?1) ORDER BY cid LIMIT ?2",
    )?;
    let rows = statement.query_map(
        rusqlite::params![table, (MAX_COLUMNS_PER_TABLE + 1) as i64],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
            ))
        },
    )?;
    let mut actual = Vec::new();
    for row in rows {
        actual.push(row?);
        if actual.len() > MAX_COLUMNS_PER_TABLE {
            push_problem(
                problems,
                format!("table {table} has too many columns (more than {MAX_COLUMNS_PER_TABLE})"),
            );
            return Ok(());
        }
    }

    let actual_names: Vec<&str> = actual.iter().map(|row| row.0.as_str()).collect();
    let expected_names: Vec<&str> = expected.iter().map(|spec| spec.name).collect();
    if actual_names != expected_names {
        for spec in expected {
            if !actual_names.contains(&spec.name) {
                push_problem(
                    problems,
                    format!("table {table} is missing column {}", spec.name),
                );
            }
        }
        for name in &actual_names {
            if !expected_names.contains(name) {
                push_problem(
                    problems,
                    format!("table {table} has unexpected column {name}"),
                );
            }
        }
        if actual_names.len() == expected_names.len()
            && expected_names
                .iter()
                .all(|name| actual_names.contains(name))
        {
            push_problem(problems, format!("table {table} columns are out of order"));
        }
    }

    for spec in expected {
        let Some(row) = actual.iter().find(|row| row.0 == spec.name) else {
            continue;
        };
        let declared = row.1.as_deref().unwrap_or("").trim().to_uppercase();
        if declared != spec.declared_type {
            push_problem(
                problems,
                format!(
                    "column {table}.{} has type {}, expected {}",
                    spec.name,
                    if declared.is_empty() {
                        "<none>"
                    } else {
                        &declared
                    },
                    spec.declared_type
                ),
            );
        }
        if (row.2 != 0) != spec.not_null {
            push_problem(
                problems,
                format!(
                    "column {table}.{} NOT NULL is {}, expected {}",
                    spec.name,
                    row.2 != 0,
                    spec.not_null
                ),
            );
        }
        if row.4 != spec.primary_key {
            push_problem(
                problems,
                format!(
                    "column {table}.{} primary-key position is {}, expected {}",
                    spec.name, row.4, spec.primary_key
                ),
            );
        }
        let default = row.3.as_deref().map(str::trim);
        if default != spec.default {
            push_problem(
                problems,
                format!(
                    "column {table}.{} default is {}, expected {}",
                    spec.name,
                    default.unwrap_or("<none>"),
                    spec.default.unwrap_or("<none>")
                ),
            );
        }
        if row.5 != 0 {
            push_problem(
                problems,
                format!("column {table}.{} is hidden or generated", spec.name),
            );
        }
    }
    Ok(())
}

fn check_table_foreign_keys(
    connection: &Connection,
    spec: &TableSpec,
    problems: &mut Vec<String>,
) -> Result<()> {
    let mut statement = connection.prepare(
        "SELECT \"table\", \"from\", \"to\", on_update, on_delete, \"match\" \
         FROM pragma_foreign_key_list(?1) ORDER BY id, seq LIMIT ?2",
    )?;
    let rows = statement.query_map(
        rusqlite::params![spec.name, (MAX_FOREIGN_KEYS_PER_TABLE + 1) as i64],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        },
    )?;
    let mut actual = Vec::new();
    for row in rows {
        actual.push(row?);
        if actual.len() > MAX_FOREIGN_KEYS_PER_TABLE {
            push_problem(
                problems,
                format!(
                    "table {} has too many foreign keys (more than {MAX_FOREIGN_KEYS_PER_TABLE})",
                    spec.name
                ),
            );
            return Ok(());
        }
    }
    let expected: Vec<(String, String, Option<String>, String, String, String)> =
        if spec.qso_foreign_key {
            vec![(
                "qsos".to_string(),
                "qso_id".to_string(),
                Some("id".to_string()),
                "NO ACTION".to_string(),
                "CASCADE".to_string(),
                "NONE".to_string(),
            )]
        } else {
            Vec::new()
        };
    if actual != expected {
        push_problem(
            problems,
            format!(
                "table {} has unexpected foreign keys: expected {expected:?}, found {actual:?}",
                spec.name
            ),
        );
    }
    Ok(())
}

fn check_table_indexes(
    connection: &Connection,
    spec: &TableSpec,
    expected_indexes: &[&IndexSpec],
    problems: &mut Vec<String>,
) -> Result<()> {
    let mut statement = connection.prepare(
        "SELECT name, \"unique\", origin, partial \
         FROM pragma_index_list(?1) LIMIT ?2",
    )?;
    let rows = statement.query_map(
        rusqlite::params![spec.name, (MAX_INDEXES_PER_TABLE + 1) as i64],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        },
    )?;
    let mut actual = Vec::new();
    for row in rows {
        actual.push(row?);
        if actual.len() > MAX_INDEXES_PER_TABLE {
            push_problem(
                problems,
                format!(
                    "table {} has too many indexes (more than {MAX_INDEXES_PER_TABLE})",
                    spec.name
                ),
            );
            return Ok(());
        }
    }

    // Expected index_list entries for this table: the created indexes plus,
    // for the composite primary key, its autoindex.
    let mut expected: Vec<(String, i64, String, i64)> = expected_indexes
        .iter()
        .filter(|index| index.table == spec.name)
        .map(|index| (index.name.to_string(), 0, "c".to_string(), 0))
        .collect();
    if spec.name == "adif_extra_fields" {
        expected.push((
            "sqlite_autoindex_adif_extra_fields_1".to_string(),
            1,
            "pk".to_string(),
            0,
        ));
    }

    for entry in &actual {
        match expected.iter().find(|candidate| candidate.0 == entry.0) {
            Some(candidate) if candidate == entry => {}
            Some(candidate) => push_problem(
                problems,
                format!(
                    "index {} on table {} has unexpected flags: expected unique={} origin={} partial={}, found unique={} origin={} partial={}",
                    entry.0, spec.name, candidate.1, candidate.2, candidate.3,
                    entry.1, entry.2, entry.3
                ),
            ),
            None if entry.0.starts_with("sqlite_autoindex_") => push_problem(
                problems,
                format!(
                    "table {} has unexpected unique constraint index {}",
                    spec.name, entry.0
                ),
            ),
            None if expected_indexes.iter().any(|index| index.name == entry.0) => {
                push_problem(
                    problems,
                    format!("index {} is on table {} instead of its expected table", entry.0, spec.name),
                )
            }
            // A plain extra index is already named as an unexpected object.
            None => {}
        }
    }
    for entry in &expected {
        if entry.0.starts_with("sqlite_autoindex_")
            && !actual.iter().any(|candidate| candidate.0 == entry.0)
        {
            push_problem(
                problems,
                format!(
                    "table {} is missing primary-key index {}",
                    spec.name, entry.0
                ),
            );
        }
    }
    Ok(())
}

fn validate_schema(connection: &Connection) -> Result<()> {
    let problems =
        schema_fingerprint_problems(connection, CURRENT_SCHEMA_VERSION).map_err(|error| {
            Error::InvalidParameterName(format!(
                "database schema is inconsistent: fingerprint check failed: {error}"
            ))
        })?;
    if problems.is_empty() {
        Ok(())
    } else {
        Err(Error::InvalidParameterName(format!(
            "database schema is inconsistent: {}",
            problems.join("; ")
        )))
    }
}

/// Declared schema version, or `None` for a fresh/empty database.
pub(crate) fn schema_version(connection: &Connection) -> Result<Option<i64>> {
    let has_migrations: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations')",
        [],
        |row| row.get(0),
    )?;
    if !has_migrations {
        return Ok(None);
    }
    connection.query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
        row.get(0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_is_idempotent_and_enables_schema_version() {
        let mut connection = Connection::open_in_memory().unwrap();

        run(&mut connection).unwrap();
        run(&mut connection).unwrap();

        let version: i64 = connection
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);

        let dmr_table_exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'dmr_metadata')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(dmr_table_exists);

        let ft8_table_exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'ft8_metadata')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(ft8_table_exists);

        let dstar_table_exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'dstar_metadata')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(dstar_table_exists);

        let extra_fields_table_exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'adif_extra_fields')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(extra_fields_table_exists);

        let indexes: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN (
                    'idx_qsos_datetime_start_id_desc',
                    'idx_qsos_mode_datetime_start_id_desc',
                    'idx_dmr_metadata_local_id',
                    'idx_digital_routes_network_nocase',
                    'idx_dstar_metadata_reflector_nocase'
                )",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(indexes, 5);
    }

    #[test]
    fn migrates_every_supported_schema_version_without_losing_data() {
        let versions = std::env::var("MIGRATION_SOURCE_VERSION")
            .ok()
            .map(|value| {
                vec![value
                    .parse::<i64>()
                    .expect("schema version must be an integer")]
            })
            .unwrap_or_else(|| (0..=CURRENT_SCHEMA_VERSION).collect());

        for version in versions {
            assert!((0..=CURRENT_SCHEMA_VERSION).contains(&version));
            let mut connection = Connection::open_in_memory().unwrap();
            connection
                .execute_batch("PRAGMA foreign_keys = ON;")
                .unwrap();
            apply_schema_through(&mut connection, version);
            seed_version_data(&connection, version);

            run(&mut connection).unwrap();
            run(&mut connection).unwrap();

            let migrated_version: i64 = connection
                .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(migrated_version, CURRENT_SCHEMA_VERSION);
            assert_eq!(
                scalar(&connection, "SELECT COUNT(*) FROM qsos"),
                i64::from(version > 0)
            );
            if version >= 2 {
                assert_eq!(scalar(&connection, "SELECT COUNT(*) FROM dmr_metadata"), 1);
                assert_eq!(
                    scalar(&connection, "SELECT COUNT(*) FROM digital_routes"),
                    1
                );
            }
            if version >= 3 {
                assert_eq!(scalar(&connection, "SELECT COUNT(*) FROM ft8_metadata"), 1);
            }
            if version >= 4 {
                assert_eq!(
                    scalar(&connection, "SELECT COUNT(*) FROM adif_extra_fields"),
                    1
                );
            }
            if version >= 6 {
                assert_eq!(
                    scalar(&connection, "SELECT COUNT(*) FROM dstar_metadata"),
                    1
                );
            }
            if version >= 7 {
                assert_eq!(scalar(&connection, "SELECT COUNT(*) FROM ysf_metadata"), 1);
            }
            assert_eq!(
                connection
                    .query_row("PRAGMA quick_check", [], |row| row.get::<_, String>(0))
                    .unwrap(),
                "ok"
            );
            assert_eq!(
                scalar(&connection, "SELECT COUNT(*) FROM pragma_foreign_key_check"),
                0
            );
        }
    }

    fn apply_schema_through(connection: &mut Connection, version: i64) {
        if version == 0 {
            return;
        }
        connection.execute_batch(INITIAL_SCHEMA).unwrap();
        if version >= 2 {
            // Historical databases have digital_routes without the
            // access_type CHECK; pre-creating it makes DMR_SCHEMA keep the
            // legacy table, exactly like a real old database.
            connection
                .execute_batch(
                    "CREATE TABLE digital_routes (
                        qso_id INTEGER PRIMARY KEY,
                        access_type TEXT NOT NULL,
                        network TEXT,
                        repeater_callsign TEXT,
                        hotspot TEXT,
                        FOREIGN KEY (qso_id) REFERENCES qsos(id) ON DELETE CASCADE
                     );",
                )
                .unwrap();
            connection.execute_batch(DMR_SCHEMA).unwrap();
        }
        if version >= 3 {
            connection.execute_batch(FT8_SCHEMA).unwrap();
        }
        if version >= 4 {
            connection.execute_batch(ADIF_EXTRA_FIELDS_SCHEMA).unwrap();
        }
        if version >= 5 {
            connection.execute_batch(QUERY_INDEXES_SCHEMA).unwrap();
        }
        if version >= 6 {
            connection.execute_batch(DSTAR_SCHEMA).unwrap();
        }
        if version >= 7 {
            connection.execute_batch(YSF_SCHEMA).unwrap();
        }
    }

    fn seed_version_data(connection: &Connection, version: i64) {
        if version == 0 {
            return;
        }
        connection
            .execute(
                "INSERT INTO qsos (
                    callsign, datetime_start_utc, frequency_hz, band, mode,
                    created_at_utc, updated_at_utc
                 ) VALUES ('PU2MIG', 1700000000, 438500000, '70cm', 'DMR', 1700000000, 1700000000)",
                [],
            )
            .unwrap();
        let qso_id = connection.last_insert_rowid();
        if version >= 2 {
            connection
                .execute(
                    "INSERT INTO digital_routes(qso_id, access_type, network) VALUES (?1, 'simplex', 'Local')",
                    [qso_id],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO dmr_metadata(qso_id, talkgroup, call_type) VALUES (?1, 9, 'group')",
                    [qso_id],
                )
                .unwrap();
        }
        if version >= 3 {
            connection
                .execute(
                    "INSERT INTO ft8_metadata(qso_id, snr_received_db) VALUES (?1, -12)",
                    [qso_id],
                )
                .unwrap();
        }
        if version >= 4 {
            connection
                .execute(
                    "INSERT INTO adif_extra_fields(qso_id, field_order, name, value) VALUES (?1, 0, 'APP_TEST', 'preserved')",
                    [qso_id],
                )
                .unwrap();
        }
        if version >= 6 {
            connection
                .execute(
                    "INSERT INTO dstar_metadata(qso_id, reflector, module, rpt1) VALUES (?1, 'REF001', 'C', 'PY2MIG B')",
                    [qso_id],
                )
                .unwrap();
        }
        if version >= 7 {
            connection
                .execute(
                    "INSERT INTO ysf_metadata (
                        qso_id, room, wires_x_node, repeater, network,
                        access_type, tx_dg_id, rx_dg_id, notes
                     ) VALUES (
                        ?1, 'BRASIL-SP', 'PY2MIG-ND', 'PY2MIG-RPT', 'WIRES-X',
                        'repeater', 10, 20, 'preserved'
                     )",
                    [qso_id],
                )
                .unwrap();
        }
    }

    fn scalar(connection: &Connection, sql: &str) -> i64 {
        connection.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn rejects_a_database_from_a_future_schema_version() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE schema_migrations (
                    version INTEGER PRIMARY KEY,
                    applied_at_utc INTEGER NOT NULL
                 );
                 INSERT INTO schema_migrations(version, applied_at_utc) VALUES (999, 0);",
            )
            .unwrap();

        let error = run(&mut connection).unwrap_err().to_string();
        assert!(error.contains("newer than supported"));
    }

    #[test]
    fn rejects_a_current_schema_with_missing_published_indexes() {
        for index in [
            "idx_qsos_callsign",
            "idx_qsos_datetime_start",
            "idx_qsos_mode",
            "idx_dmr_metadata_remote_id",
            "idx_dmr_metadata_talkgroup",
            "idx_ft8_metadata_snr_received",
        ] {
            let mut connection = Connection::open_in_memory().unwrap();
            run(&mut connection).unwrap();
            connection
                .execute_batch(&format!("DROP INDEX {index}"))
                .unwrap();

            match run(&mut connection) {
                Ok(()) => {
                    let exists: bool = connection
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = ?1)",
                            [index],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert!(
                        exists,
                        "schema was accepted while index {index} remained missing"
                    );
                }
                Err(error) => assert!(error
                    .to_string()
                    .contains(&format!("missing index {index}"))),
            }
        }
    }

    #[test]
    fn rejects_a_version_marker_with_missing_schema_objects() {
        let mut connection = Connection::open_in_memory().unwrap();
        run(&mut connection).unwrap();
        connection
            .execute("DROP TABLE adif_extra_fields", [])
            .unwrap();

        let error = run(&mut connection).unwrap_err().to_string();
        assert!(error.contains("missing table adif_extra_fields"));
    }

    #[test]
    fn fingerprint_accepts_every_legitimate_schema_version() {
        for version in 0..=CURRENT_SCHEMA_VERSION {
            let mut connection = Connection::open_in_memory().unwrap();
            apply_schema_through(&mut connection, version);
            let problems = schema_fingerprint_problems(&connection, version).unwrap();
            assert!(problems.is_empty(), "version {version}: {problems:?}");
        }
        // A fresh database gets the access_type CHECK and also passes.
        let mut connection = Connection::open_in_memory().unwrap();
        run(&mut connection).unwrap();
        assert!(
            schema_fingerprint_problems(&connection, CURRENT_SCHEMA_VERSION)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn fresh_database_rejects_invalid_digital_route_access_type() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch("PRAGMA foreign_keys = ON;")
            .unwrap();
        run(&mut connection).unwrap();
        connection
            .execute(
                "INSERT INTO qsos (callsign, datetime_start_utc, frequency_hz, mode, created_at_utc, updated_at_utc)
                 VALUES ('PY2CHK', 1, 100, 'DMR', 1, 1)",
                [],
            )
            .unwrap();
        let qso_id = connection.last_insert_rowid();
        assert!(connection
            .execute(
                "INSERT INTO digital_routes(qso_id, access_type) VALUES (?1, 'bogus')",
                [qso_id],
            )
            .is_err());
    }

    #[test]
    fn fingerprint_rejects_forged_trigger_view_and_extra_table() {
        for (ddl, expected) in [
            (
                "CREATE TRIGGER forged_trigger AFTER INSERT ON qsos BEGIN SELECT 1; END",
                "unexpected trigger forged_trigger",
            ),
            (
                "CREATE VIEW forged_view AS SELECT id FROM qsos",
                "unexpected view forged_view",
            ),
            (
                "CREATE TABLE forged_table (id INTEGER)",
                "unexpected table forged_table",
            ),
            (
                "CREATE INDEX forged_index ON qsos(band)",
                "unexpected index forged_index",
            ),
        ] {
            let mut connection = Connection::open_in_memory().unwrap();
            run(&mut connection).unwrap();
            connection.execute_batch(ddl).unwrap();
            let problems =
                schema_fingerprint_problems(&connection, CURRENT_SCHEMA_VERSION).unwrap();
            assert!(
                problems.iter().any(|problem| problem.contains(expected)),
                "{ddl}: {problems:?}"
            );
            // And opening/migrating such a database is refused by name.
            let error = run(&mut connection).unwrap_err().to_string();
            assert!(error.contains(expected), "{ddl}: {error}");
        }
    }

    #[test]
    fn fingerprint_rejects_missing_column_and_divergent_type() {
        // Missing column: rebuild qsos without `band`.
        let mut connection = Connection::open_in_memory().unwrap();
        run(&mut connection).unwrap();
        connection
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 ALTER TABLE qsos RENAME TO qsos_old;
                 CREATE TABLE qsos (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    callsign TEXT NOT NULL,
                    datetime_start_utc INTEGER NOT NULL,
                    datetime_end_utc INTEGER,
                    frequency_hz INTEGER NOT NULL CHECK (frequency_hz > 0),
                    mode TEXT NOT NULL,
                    submode TEXT,
                    rst_sent TEXT,
                    rst_received TEXT,
                    grid_locator TEXT,
                    name TEXT,
                    qth TEXT,
                    notes TEXT NOT NULL DEFAULT '',
                    created_at_utc INTEGER NOT NULL,
                    updated_at_utc INTEGER NOT NULL
                 );
                 DROP TABLE qsos_old;",
            )
            .unwrap();
        let problems = schema_fingerprint_problems(&connection, CURRENT_SCHEMA_VERSION).unwrap();
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("missing column band")),
            "{problems:?}"
        );

        // Divergent declared type on an otherwise identical table.
        let mut connection = Connection::open_in_memory().unwrap();
        run(&mut connection).unwrap();
        connection
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 ALTER TABLE digital_routes RENAME TO digital_routes_old;
                 CREATE TABLE digital_routes (
                    qso_id INTEGER PRIMARY KEY,
                    access_type TEXT NOT NULL CHECK (access_type IN ('simplex', 'repeater', 'hotspot')),
                    network BLOB,
                    repeater_callsign TEXT,
                    hotspot TEXT,
                    FOREIGN KEY (qso_id) REFERENCES qsos(id) ON DELETE CASCADE
                 );
                 DROP TABLE digital_routes_old;",
            )
            .unwrap();
        let problems = schema_fingerprint_problems(&connection, CURRENT_SCHEMA_VERSION).unwrap();
        assert!(
            problems.iter().any(|problem| problem
                .contains("column digital_routes.network has type BLOB, expected TEXT")),
            "{problems:?}"
        );
    }

    #[test]
    fn fingerprint_rejects_removed_check_and_foreign_key() {
        let mut connection = Connection::open_in_memory().unwrap();
        run(&mut connection).unwrap();
        connection
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 ALTER TABLE dmr_metadata RENAME TO dmr_metadata_old;
                 CREATE TABLE dmr_metadata (
                    qso_id INTEGER PRIMARY KEY,
                    remote_dmr_id INTEGER,
                    local_dmr_id INTEGER CHECK (local_dmr_id > 0),
                    talkgroup INTEGER CHECK (talkgroup > 0),
                    timeslot INTEGER CHECK (timeslot BETWEEN 1 AND 2),
                    color_code INTEGER CHECK (color_code BETWEEN 0 AND 15),
                    call_type TEXT NOT NULL CHECK (call_type IN ('group', 'private')),
                    rx_frequency_hz INTEGER CHECK (rx_frequency_hz > 0),
                    tx_frequency_hz INTEGER CHECK (tx_frequency_hz > 0),
                    notes TEXT NOT NULL DEFAULT ''
                 );
                 DROP TABLE dmr_metadata_old;",
            )
            .unwrap();
        let problems = schema_fingerprint_problems(&connection, CURRENT_SCHEMA_VERSION).unwrap();
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("missing CHECK check(remote_dmr_id>0)")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("unexpected foreign keys")),
            "{problems:?}"
        );
    }

    #[test]
    fn ft8_metadata_is_deleted_with_its_qso() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch("PRAGMA foreign_keys = ON;")
            .unwrap();
        run(&mut connection).unwrap();
        connection
            .execute(
                "INSERT INTO qsos (
                    callsign, datetime_start_utc, frequency_hz, mode,
                    created_at_utc, updated_at_utc
                 ) VALUES ('PY2ABC', 1700000000, 14074000, 'FT8', 1700000000, 1700000000)",
                [],
            )
            .unwrap();
        let qso_id = connection.last_insert_rowid();
        connection
            .execute(
                "INSERT INTO ft8_metadata(qso_id, snr_received_db) VALUES (?1, -12)",
                [qso_id],
            )
            .unwrap();

        connection
            .execute("DELETE FROM qsos WHERE id = ?1", [qso_id])
            .unwrap();
        let count: i64 = connection
            .query_row("SELECT COUNT(*) FROM ft8_metadata", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn dstar_metadata_is_deleted_with_its_qso() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch("PRAGMA foreign_keys = ON;")
            .unwrap();
        run(&mut connection).unwrap();
        connection
            .execute(
                "INSERT INTO qsos (
                    callsign, datetime_start_utc, frequency_hz, mode,
                    created_at_utc, updated_at_utc
                 ) VALUES ('PY2DSTAR', 1700000000, 145500000, 'D-STAR', 1700000000, 1700000000)",
                [],
            )
            .unwrap();
        let qso_id = connection.last_insert_rowid();
        connection
            .execute(
                "INSERT INTO dstar_metadata(qso_id, reflector, module) VALUES (?1, 'REF001', 'C')",
                [qso_id],
            )
            .unwrap();

        connection
            .execute("DELETE FROM qsos WHERE id = ?1", [qso_id])
            .unwrap();
        let count: i64 = connection
            .query_row("SELECT COUNT(*) FROM dstar_metadata", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn ysf_metadata_is_deleted_with_its_qso() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch("PRAGMA foreign_keys = ON;")
            .unwrap();
        run(&mut connection).unwrap();
        connection
            .execute(
                "INSERT INTO qsos (
                    callsign, datetime_start_utc, frequency_hz, mode,
                    created_at_utc, updated_at_utc
                 ) VALUES ('PY2YSF', 1700000000, 145500000, 'YSF', 1700000000, 1700000000)",
                [],
            )
            .unwrap();
        let qso_id = connection.last_insert_rowid();
        connection
            .execute(
                "INSERT INTO ysf_metadata (
                    qso_id, room, wires_x_node, access_type, tx_dg_id, rx_dg_id
                 ) VALUES (?1, 'BRASIL-SP', 'PY2YSF-ND', 'hotspot', 10, 20)",
                [qso_id],
            )
            .unwrap();

        connection
            .execute("DELETE FROM qsos WHERE id = ?1", [qso_id])
            .unwrap();
        assert_eq!(scalar(&connection, "SELECT COUNT(*) FROM ysf_metadata"), 0);
    }

    #[test]
    fn dmr_metadata_is_deleted_with_its_qso() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch("PRAGMA foreign_keys = ON;")
            .unwrap();
        run(&mut connection).unwrap();
        connection
            .execute(
                "INSERT INTO qsos (
                    callsign, datetime_start_utc, frequency_hz, mode,
                    created_at_utc, updated_at_utc
                 ) VALUES ('PU2XYZ', 1700000000, 438500000, 'DMR', 1700000000, 1700000000)",
                [],
            )
            .unwrap();
        let qso_id = connection.last_insert_rowid();
        connection
            .execute(
                "INSERT INTO dmr_metadata(qso_id, call_type) VALUES (?1, 'group')",
                [qso_id],
            )
            .unwrap();

        connection
            .execute("DELETE FROM qsos WHERE id = ?1", [qso_id])
            .unwrap();
        let metadata_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM dmr_metadata", [], |row| row.get(0))
            .unwrap();
        assert_eq!(metadata_count, 0);
    }
}
