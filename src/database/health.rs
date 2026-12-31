use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

use super::migrations::{schema_fingerprint_problems, CURRENT_SCHEMA_VERSION};

// Collection caps: a forged or corrupt database must not be able to make
// the health report (or the memory behind it) grow without bound.
const MAX_QUICK_CHECK_MESSAGES: usize = 100;
const MAX_MIGRATION_VERSIONS: usize = 64;
const MAX_COUNTS_BY_MODE: usize = 256;
const MAX_MODE_NAME_CHARS: usize = 64;
const MAX_SCHEMA_OBJECTS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthStatus {
    HealthyCurrent,
    HealthyMigratableOld,
    FutureIncompatible,
    InvalidOrCorrupt,
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthFinding {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthReport {
    pub path: Option<PathBuf>,
    pub status: HealthStatus,
    pub file_size: Option<u64>,
    pub schema_version: Option<i64>,
    pub migration_versions: Vec<i64>,
    pub quick_check_messages: Vec<String>,
    pub foreign_key_violations: Option<u64>,
    pub qso_count: Option<u64>,
    pub adif_extra_count: Option<u64>,
    pub counts_by_mode: BTreeMap<String, u64>,
    pub findings: Vec<HealthFinding>,
}

impl HealthReport {
    fn new(path: Option<PathBuf>, file_size: Option<u64>) -> Self {
        Self {
            path,
            status: HealthStatus::Unreadable,
            file_size,
            schema_version: None,
            migration_versions: Vec::new(),
            quick_check_messages: Vec::new(),
            foreign_key_violations: None,
            qso_count: None,
            adif_extra_count: None,
            counts_by_mode: BTreeMap::new(),
            findings: Vec::new(),
        }
    }

    pub fn diagnostic_text(&self) -> String {
        let database = self
            .path
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .unwrap_or("database");
        let mut lines = vec![format!("Database health: {:?} ({database})", self.status)];
        if let Some(size) = self.file_size {
            lines.push(format!("File size: {size} bytes"));
        }
        if let Some(version) = self.schema_version {
            lines.push(format!(
                "Schema version: {version} (supported: {CURRENT_SCHEMA_VERSION})"
            ));
        }
        if let Some(count) = self.qso_count {
            lines.push(format!("QSOs: {count}"));
        }
        if let Some(count) = self.adif_extra_count {
            lines.push(format!("ADIF extra fields: {count}"));
        }
        if !self.counts_by_mode.is_empty() {
            let counts = self
                .counts_by_mode
                .iter()
                .map(|(mode, count)| format!("{mode}={count}"))
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("Modes: {counts}"));
        }
        for finding in &self.findings {
            lines.push(format!("[{}] {}", finding.code, finding.message));
        }
        lines.join("\n")
    }

    fn finding(&mut self, code: &'static str, message: impl Into<String>) {
        self.findings.push(HealthFinding {
            code,
            message: message.into(),
        });
    }
}

impl fmt::Display for HealthReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.diagnostic_text())
    }
}

pub fn inspect_database(path: &Path) -> HealthReport {
    let size = fs::metadata(path).ok().map(|metadata| metadata.len());
    let mut report = HealthReport::new(Some(path.to_path_buf()), size);
    // No SQLITE_OPEN_URI: the path is a literal file name, so characters
    // like '?' or '#' in it are never interpreted as URI parameters.
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY;
    match Connection::open_with_flags(path, flags) {
        Ok(connection) => {
            // trusted_schema=OFF stops views/triggers/CHECKs/defaults in a
            // forged schema from invoking SQL functions while we inspect;
            // query_only guarantees the inspection cannot modify anything.
            // Both are set before any query touches the schema.
            if let Err(error) =
                connection.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA query_only = ON;")
            {
                report.finding(
                    "unreadable",
                    format!("Could not enable safe read-only mode: {error}"),
                );
                return report;
            }
            inspect_connection_into(&connection, &mut report);
        }
        Err(error) => report.finding("unreadable", format!("Could not open database: {error}")),
    }
    report
}

pub(crate) fn inspect_connection(connection: &Connection) -> HealthReport {
    // The caller's live connection is not mutated (query_only would break
    // later writes); the fingerprint and count queries below only read base
    // tables and schema metadata, never views or triggers.
    let mut report = HealthReport::new(None, None);
    inspect_connection_into(connection, &mut report);
    report
}

fn inspect_connection_into(connection: &Connection, report: &mut HealthReport) {
    // integrity_check with an error limit, and the collection itself capped,
    // so a corrupt file cannot produce an unbounded report.
    let (quick_check, quick_truncated) = match collect_strings_capped(
        connection,
        &format!("PRAGMA integrity_check({MAX_QUICK_CHECK_MESSAGES})"),
        MAX_QUICK_CHECK_MESSAGES,
    ) {
        Ok(collected) => collected,
        Err(error) => {
            report.status = HealthStatus::InvalidOrCorrupt;
            report.finding(
                "quick-check-failed",
                format!("Integrity check could not run: {error}"),
            );
            return;
        }
    };
    let quick_ok =
        !quick_truncated && quick_check.len() == 1 && quick_check[0].eq_ignore_ascii_case("ok");
    report.quick_check_messages = quick_check;
    if !quick_ok {
        report.finding("quick-check", "SQLite integrity check reported a problem");
    }
    if quick_truncated {
        report.finding(
            "quick-check",
            format!(
                "Integrity check reported more than {MAX_QUICK_CHECK_MESSAGES} problems; list truncated"
            ),
        );
    }

    let (objects, objects_truncated) = match schema_objects(connection) {
        Ok(collected) => collected,
        Err(error) => {
            report.status = HealthStatus::InvalidOrCorrupt;
            report.finding(
                "schema-unreadable",
                format!("Schema could not be read: {error}"),
            );
            return;
        }
    };
    if objects_truncated {
        report.finding(
            "schema-fingerprint",
            format!("Too many schema objects (more than {MAX_SCHEMA_OBJECTS})"),
        );
    }

    if !objects.contains("table:schema_migrations") {
        report.status = HealthStatus::InvalidOrCorrupt;
        report.finding("missing-migrations", "Migration metadata table is missing");
        return;
    }

    match collect_i64_capped(
        connection,
        "SELECT version FROM schema_migrations ORDER BY version",
        MAX_MIGRATION_VERSIONS,
    ) {
        Ok((versions, truncated)) => {
            report.migration_versions = versions;
            if truncated {
                report.finding(
                    "migration-sequence",
                    format!(
                        "Too many migration versions (more than {MAX_MIGRATION_VERSIONS}); list truncated"
                    ),
                );
            }
        }
        Err(error) => {
            report.finding(
                "migration-unreadable",
                format!("Migration metadata is invalid: {error}"),
            );
            report.status = HealthStatus::InvalidOrCorrupt;
            return;
        }
    }
    match connection.query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
        row.get::<_, Option<i64>>(0)
    }) {
        Ok(maximum) => report.schema_version = maximum,
        Err(error) => {
            report.finding(
                "migration-unreadable",
                format!("Migration metadata is invalid: {error}"),
            );
            report.status = HealthStatus::InvalidOrCorrupt;
            return;
        }
    }

    let versions_truncated = report
        .findings
        .iter()
        .any(|finding| finding.code == "migration-sequence");
    let sequence_ok = !versions_truncated
        && report.schema_version.is_some_and(|maximum| {
            maximum >= 1 && report.migration_versions == (1..=maximum).collect::<Vec<_>>()
        });
    if !sequence_ok && !versions_truncated {
        report.finding(
            "migration-sequence",
            "Migration versions are missing, duplicated, or out of sequence",
        );
    }

    let future = report
        .schema_version
        .is_some_and(|version| version > CURRENT_SCHEMA_VERSION);
    if future {
        // A newer schema is unknown territory: fingerprint, counts and
        // invariants written for versions 1..=CURRENT would misclassify a
        // legitimate future database as corrupt, so they are skipped and
        // the database is reported as future-incompatible (unless the
        // generic integrity/sequence checks above already failed).
        report.status = if report.findings.is_empty() {
            HealthStatus::FutureIncompatible
        } else {
            HealthStatus::InvalidOrCorrupt
        };
        return;
    }

    // Exact schema fingerprint for the claimed version: extra or forged
    // objects, columns, foreign keys, CHECKs and indexes all fail by name.
    if let Some(version) = report.schema_version.filter(|version| *version >= 1) {
        match schema_fingerprint_problems(connection, version) {
            Ok(problems) => {
                for problem in problems {
                    let code = if problem.starts_with("missing table")
                        || problem.starts_with("missing index")
                    {
                        "missing-object"
                    } else if problem.starts_with("unexpected") {
                        "unexpected-object"
                    } else {
                        "schema-fingerprint"
                    };
                    report.finding(code, problem);
                }
            }
            Err(error) => report.finding(
                "schema-fingerprint",
                format!("Schema fingerprint check could not run: {error}"),
            ),
        }
    }

    match scalar_u64(connection, "SELECT COUNT(*) FROM pragma_foreign_key_check") {
        Ok(count) => {
            report.foreign_key_violations = Some(count);
            if count > 0 {
                report.finding("foreign-key", "Foreign key violations were found");
            }
        }
        Err(error) => report.finding(
            "foreign-key-check-failed",
            format!("Foreign key check could not run: {error}"),
        ),
    }

    if objects.contains("table:qsos") {
        match scalar_u64(connection, "SELECT COUNT(*) FROM qsos") {
            Ok(count) => report.qso_count = Some(count),
            Err(error) => report.finding(
                "count-failed",
                format!("QSO count could not be read: {error}"),
            ),
        }
        collect_counts_by_mode(connection, report);
        check_metadata_invariants(connection, &objects, report);
    }
    if objects.contains("table:adif_extra_fields") {
        match scalar_u64(connection, "SELECT COUNT(*) FROM adif_extra_fields") {
            Ok(count) => report.adif_extra_count = Some(count),
            Err(error) => report.finding(
                "count-failed",
                format!("ADIF extra field count could not be read: {error}"),
            ),
        }
    }

    report.status = if !report.findings.is_empty() {
        HealthStatus::InvalidOrCorrupt
    } else if report
        .schema_version
        .is_some_and(|version| version < CURRENT_SCHEMA_VERSION)
    {
        HealthStatus::HealthyMigratableOld
    } else {
        HealthStatus::HealthyCurrent
    };
}

fn collect_counts_by_mode(connection: &Connection, report: &mut HealthReport) {
    let sql = format!(
        "SELECT mode, COUNT(*) FROM qsos GROUP BY mode ORDER BY mode LIMIT {}",
        MAX_COUNTS_BY_MODE + 1
    );
    let mut statement = match connection.prepare(&sql) {
        Ok(statement) => statement,
        Err(error) => {
            report.finding(
                "count-failed",
                format!("Counts by mode could not be read: {error}"),
            );
            return;
        }
    };
    let rows = match statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    }) {
        Ok(rows) => rows,
        Err(error) => {
            report.finding(
                "count-failed",
                format!("Counts by mode could not be read: {error}"),
            );
            return;
        }
    };
    for row in rows {
        match row {
            Ok((mode, count)) => {
                if report.counts_by_mode.len() >= MAX_COUNTS_BY_MODE {
                    report.finding(
                        "counts-truncated",
                        format!(
                            "More than {MAX_COUNTS_BY_MODE} distinct modes; counts by mode truncated"
                        ),
                    );
                    break;
                }
                // Cap the stored key length as well as the number of keys.
                let mode: String = mode.chars().take(MAX_MODE_NAME_CHARS).collect();
                report
                    .counts_by_mode
                    .insert(mode, u64::try_from(count).unwrap_or(0));
            }
            Err(error) => {
                report.finding(
                    "count-failed",
                    format!("Counts by mode could not be read: {error}"),
                );
                break;
            }
        }
    }
}

/// Run a COUNT(*) invariant: a positive count is a finding, and a failed
/// query is a finding too instead of being silently treated as "no problem".
fn check_count(
    connection: &Connection,
    sql: &str,
    code: &'static str,
    failed_code: &'static str,
    message: impl Into<String>,
    report: &mut HealthReport,
) {
    match scalar_u64(connection, sql) {
        Ok(count) if count > 0 => report.finding(code, message),
        Ok(_) => {}
        Err(error) => report.finding(
            failed_code,
            format!("{} (check could not run: {error})", message.into()),
        ),
    }
}

fn check_metadata_invariants(
    connection: &Connection,
    objects: &BTreeSet<String>,
    report: &mut HealthReport,
) {
    let tables = [
        ("dmr_metadata", "DMR"),
        ("ft8_metadata", "FT8"),
        ("dstar_metadata", "DSTAR"),
        ("ysf_metadata", "C4FM"),
    ];
    let available = tables
        .iter()
        .filter(|(table, _)| objects.contains(&format!("table:{table}")))
        .copied()
        .collect::<Vec<_>>();

    for (table, mode) in &available {
        let others = available
            .iter()
            .filter(|(other, _)| other != table)
            .map(|(other, _)| format!("(SELECT COUNT(*) FROM {other} m WHERE m.qso_id = q.id)"))
            .collect::<Vec<_>>();
        let own = format!("(SELECT COUNT(*) FROM {table} m WHERE m.qso_id = q.id)");
        let no_others = if others.is_empty() {
            String::new()
        } else {
            format!(" AND ({}) = 0", others.join(" + "))
        };
        let route = if *mode == "DMR" && objects.contains("table:digital_routes") {
            " AND (SELECT COUNT(*) FROM digital_routes r WHERE r.qso_id = q.id) = 1"
        } else {
            ""
        };
        let sql = format!(
            "SELECT COUNT(*) FROM qsos q WHERE UPPER(q.mode) = '{mode}' AND NOT ({own} = 1{no_others}{route})"
        );
        check_count(
            connection,
            &sql,
            "metadata",
            "metadata-check-failed",
            format!("{mode} metadata is missing, wrong, or multiple"),
            report,
        );
    }

    let sums = available
        .iter()
        .map(|(table, _)| format!("(SELECT COUNT(*) FROM {table} m WHERE m.qso_id = q.id)"))
        .collect::<Vec<_>>()
        .join(" + ");
    if !sums.is_empty() {
        let generic = format!(
            "SELECT COUNT(*) FROM qsos q WHERE UPPER(q.mode) NOT IN ('DMR','FT8','DSTAR','C4FM') AND ({sums}) <> 0"
        );
        check_count(
            connection,
            &generic,
            "metadata",
            "metadata-check-failed",
            "Generic-mode QSOs have specialized metadata",
            report,
        );
    }
    if objects.contains("table:digital_routes") {
        check_count(
            connection,
            "SELECT COUNT(*) FROM qsos q WHERE UPPER(q.mode) <> 'DMR' AND EXISTS (SELECT 1 FROM digital_routes r WHERE r.qso_id = q.id)",
            "dmr-route",
            "dmr-route-check-failed",
            "A non-DMR QSO has a DMR route",
            report,
        );
        if objects.contains("table:dmr_metadata") {
            check_count(
                connection,
                "SELECT COUNT(*) FROM qsos q WHERE UPPER(q.mode) = 'DMR' AND ((SELECT COUNT(*) FROM dmr_metadata m WHERE m.qso_id = q.id) <> (SELECT COUNT(*) FROM digital_routes r WHERE r.qso_id = q.id))",
                "dmr-route",
                "dmr-route-check-failed",
                "DMR metadata and route counts do not match",
                report,
            );
        }
    }
}

fn schema_objects(connection: &Connection) -> rusqlite::Result<(BTreeSet<String>, bool)> {
    let mut statement = connection.prepare(
        "SELECT type, name FROM sqlite_master WHERE type IN ('table', 'index') AND name NOT LIKE 'sqlite_%' LIMIT ?1",
    )?;
    let rows = statement.query_map([(MAX_SCHEMA_OBJECTS + 1) as i64], |row| {
        Ok(format!(
            "{}:{}",
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?
        ))
    })?;
    let mut objects = BTreeSet::new();
    let mut truncated = false;
    for row in rows {
        if objects.len() >= MAX_SCHEMA_OBJECTS {
            truncated = true;
            break;
        }
        objects.insert(row?);
    }
    Ok((objects, truncated))
}

/// Collect at most `cap` strings; the boolean reports whether more existed.
fn collect_strings_capped(
    connection: &Connection,
    sql: &str,
    cap: usize,
) -> rusqlite::Result<(Vec<String>, bool)> {
    let mut statement = connection.prepare(sql)?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    let mut values = Vec::new();
    let mut truncated = false;
    for row in rows {
        if values.len() >= cap {
            truncated = true;
            break;
        }
        values.push(row?);
    }
    Ok((values, truncated))
}

/// Collect at most `cap` integers; the boolean reports whether more existed.
fn collect_i64_capped(
    connection: &Connection,
    sql: &str,
    cap: usize,
) -> rusqlite::Result<(Vec<i64>, bool)> {
    let sql = format!("{sql} LIMIT {}", cap + 1);
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map([], |row| row.get::<_, i64>(0))?;
    let mut values = Vec::new();
    let mut truncated = false;
    for row in rows {
        if values.len() >= cap {
            truncated = true;
            break;
        }
        values.push(row?);
    }
    Ok((values, truncated))
}

fn scalar_u64(connection: &Connection, sql: &str) -> rusqlite::Result<u64> {
    // rusqlite 0.44 removed u64/usize FromSql; COUNT(*) is never negative.
    let value: i64 = connection.query_row(sql, [], |row| row.get(0))?;
    Ok(u64::try_from(value).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::migrations;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

    struct TestDb(PathBuf);

    impl TestDb {
        fn new() -> Self {
            let nonce = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            Self(std::env::temp_dir().join(format!(
                "digital-ham-radio-health-{}-{nanos}-{nonce}.sqlite",
                std::process::id()
            )))
        }

        fn current() -> Self {
            let database = Self::new();
            let mut connection = Connection::open(&database.0).unwrap();
            migrations::run(&mut connection).unwrap();
            drop(connection);
            database
        }

        fn connect(&self) -> Connection {
            Connection::open(&self.0).unwrap()
        }
    }

    impl Drop for TestDb {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
            let _ = fs::remove_file(self.0.with_extension("sqlite-wal"));
            let _ = fs::remove_file(self.0.with_extension("sqlite-shm"));
        }
    }

    #[test]
    fn reports_healthy_current_counts_and_preserves_file() {
        let database = TestDb::current();
        let connection = database.connect();
        connection
            .execute(
                "INSERT INTO qsos (callsign, datetime_start_utc, frequency_hz, mode, notes, created_at_utc, updated_at_utc)
                 VALUES ('PRIVATE1', 1, 100, 'OTHER', 'private note', 1, 1)",
                [],
            )
            .unwrap();
        drop(connection);
        let bytes_before = fs::read(&database.0).unwrap();
        let modified_before = fs::metadata(&database.0).unwrap().modified().unwrap();

        let report = inspect_database(&database.0);

        assert_eq!(report.status, HealthStatus::HealthyCurrent);
        assert_eq!(report.qso_count, Some(1));
        assert_eq!(report.counts_by_mode.get("OTHER"), Some(&1));
        assert_eq!(fs::read(&database.0).unwrap(), bytes_before);
        assert_eq!(
            fs::metadata(&database.0).unwrap().modified().unwrap(),
            modified_before
        );
        let text = report.diagnostic_text();
        assert!(!text.contains("PRIVATE1"));
        assert!(!text.contains("private note"));
        assert!(!text.contains(database.0.parent().unwrap().to_str().unwrap()));
    }

    #[test]
    fn classifies_supported_old_schemas_five_and_six() {
        for version in [5, 6] {
            let database = TestDb::current();
            let connection = database.connect();
            if version == 5 {
                connection
                    .execute_batch("DROP TABLE dstar_metadata;")
                    .unwrap();
            }
            connection
                .execute_batch("DROP TABLE ysf_metadata;")
                .unwrap();
            connection
                .execute(
                    "DELETE FROM schema_migrations WHERE version > ?1",
                    [version],
                )
                .unwrap();
            drop(connection);

            let report = inspect_database(&database.0);
            assert_eq!(report.status, HealthStatus::HealthyMigratableOld);
            assert_eq!(report.schema_version, Some(version));
        }
    }

    #[test]
    fn classifies_future_schema_without_running_migrations() {
        let database = TestDb::current();
        database
            .connect()
            .execute("INSERT INTO schema_migrations VALUES (8, 1)", [])
            .unwrap();
        let report = inspect_database(&database.0);
        assert_eq!(report.status, HealthStatus::FutureIncompatible);
        assert_eq!(report.schema_version, Some(8));
    }

    #[test]
    fn detects_missing_object_and_migration_inconsistency() {
        let database = TestDb::current();
        let connection = database.connect();
        connection
            .execute_batch("DROP TABLE ft8_metadata;")
            .unwrap();
        connection
            .execute("DELETE FROM schema_migrations WHERE version = 4", [])
            .unwrap();
        drop(connection);
        let report = inspect_database(&database.0);
        assert_eq!(report.status, HealthStatus::InvalidOrCorrupt);
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.code == "missing-object"));
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.code == "migration-sequence"));
    }

    #[test]
    fn handles_non_sqlite_and_truncated_files() {
        for contents in [
            b"not sqlite".as_slice(),
            b"SQLite format 3\0short".as_slice(),
        ] {
            let database = TestDb::new();
            fs::write(&database.0, contents).unwrap();
            let report = inspect_database(&database.0);
            assert!(matches!(
                report.status,
                HealthStatus::InvalidOrCorrupt | HealthStatus::Unreadable
            ));
            assert!(!report.findings.is_empty());
        }
    }

    #[test]
    fn detects_controlled_foreign_key_violation() {
        let database = TestDb::current();
        let connection = database.connect();
        connection
            .execute_batch("PRAGMA foreign_keys = OFF;")
            .unwrap();
        connection
            .execute(
                "INSERT INTO dmr_metadata(qso_id, call_type) VALUES (999, 'group')",
                [],
            )
            .unwrap();
        drop(connection);
        let report = inspect_database(&database.0);
        assert_eq!(report.foreign_key_violations, Some(1));
        assert_eq!(report.status, HealthStatus::InvalidOrCorrupt);
    }

    #[test]
    fn detects_missing_wrong_multiple_metadata_and_dmr_route_mismatch() {
        let cases = [
            ("DMR", ""),
            ("FT8", "INSERT INTO dstar_metadata(qso_id) VALUES (1);"),
            ("DSTAR", "INSERT INTO dstar_metadata(qso_id) VALUES (1); INSERT INTO ft8_metadata(qso_id) VALUES (1);"),
            ("DMR", "INSERT INTO dmr_metadata(qso_id, call_type) VALUES (1, 'group');"),
        ];
        for (mode, metadata) in cases {
            let database = TestDb::current();
            let connection = database.connect();
            connection
                .execute_batch(&format!(
                    "INSERT INTO qsos (id, callsign, datetime_start_utc, frequency_hz, mode, created_at_utc, updated_at_utc)
                     VALUES (1, 'SECRET', 1, 100, '{mode}', 1, 1); {metadata}"
                ))
                .unwrap();
            drop(connection);
            let report = inspect_database(&database.0);
            assert_eq!(
                report.status,
                HealthStatus::InvalidOrCorrupt,
                "{mode}: {report:?}"
            );
            assert!(report
                .findings
                .iter()
                .any(|finding| matches!(finding.code, "metadata" | "dmr-route")));
        }
    }

    #[test]
    fn detects_metadata_and_routes_on_generic_modes() {
        let database = TestDb::current();
        database
            .connect()
            .execute_batch(
                "INSERT INTO qsos (id, callsign, datetime_start_utc, frequency_hz, mode, created_at_utc, updated_at_utc)
                 VALUES (1, 'SECRET', 1, 100, 'OTHER', 1, 1);
                 INSERT INTO digital_routes(qso_id, access_type) VALUES (1, 'simplex');
                 INSERT INTO ft8_metadata(qso_id) VALUES (1);",
            )
            .unwrap();
        let report = inspect_database(&database.0);
        assert_eq!(report.status, HealthStatus::InvalidOrCorrupt);
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.code == "metadata"));
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.code == "dmr-route"));
    }
    #[test]
    fn detects_forged_trigger_and_extra_table_by_name() {
        for (ddl, expected) in [
            (
                "CREATE TRIGGER forged_trigger AFTER INSERT ON qsos BEGIN SELECT 1; END",
                "unexpected trigger forged_trigger",
            ),
            (
                "CREATE TABLE forged_table (id INTEGER)",
                "unexpected table forged_table",
            ),
            (
                "CREATE VIEW forged_view AS SELECT id FROM qsos",
                "unexpected view forged_view",
            ),
        ] {
            let database = TestDb::current();
            database.connect().execute_batch(ddl).unwrap();
            let report = inspect_database(&database.0);
            assert_eq!(report.status, HealthStatus::InvalidOrCorrupt, "{ddl}");
            assert!(
                report
                    .findings
                    .iter()
                    .any(|finding| finding.code == "unexpected-object"
                        && finding.message.contains(expected)),
                "{ddl}: {:?}",
                report.findings
            );
        }
    }

    #[test]
    fn future_schema_with_new_objects_is_not_called_corrupt() {
        let database = TestDb::current();
        database
            .connect()
            .execute_batch(
                "INSERT INTO schema_migrations VALUES (8, 1);
                 CREATE TABLE future_table (id INTEGER);",
            )
            .unwrap();
        let report = inspect_database(&database.0);
        assert_eq!(report.status, HealthStatus::FutureIncompatible);
    }

    #[test]
    fn path_with_uri_characters_is_a_literal_file_name() {
        let database = TestDb::new();
        let literal = database.0.with_file_name(format!(
            "{}?mode=rw#fragment.sqlite",
            database.0.file_stem().unwrap().to_str().unwrap()
        ));
        let database = TestDb(literal);
        let mut connection = Connection::open(&database.0).unwrap();
        migrations::run(&mut connection).unwrap();
        drop(connection);

        let report = inspect_database(&database.0);
        assert_eq!(report.status, HealthStatus::HealthyCurrent);
        assert_eq!(report.schema_version, Some(CURRENT_SCHEMA_VERSION));
    }

    #[test]
    fn check_errors_become_findings_instead_of_silence() {
        let database = TestDb::current();
        database
            .connect()
            .execute_batch("ALTER TABLE qsos RENAME COLUMN mode TO mode_old;")
            .unwrap();
        let report = inspect_database(&database.0);
        assert_eq!(report.status, HealthStatus::InvalidOrCorrupt);
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.code == "count-failed"),
            "{:?}",
            report.findings
        );
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.code == "metadata-check-failed"),
            "{:?}",
            report.findings
        );
    }

    #[test]
    fn collections_are_capped() {
        // Migration versions.
        let database = TestDb::current();
        let connection = database.connect();
        for version in 100..220 {
            connection
                .execute("INSERT INTO schema_migrations VALUES (?1, 1)", [version])
                .unwrap();
        }
        drop(connection);
        let report = inspect_database(&database.0);
        assert_eq!(report.migration_versions.len(), MAX_MIGRATION_VERSIONS);
        assert_eq!(report.status, HealthStatus::InvalidOrCorrupt);
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.code == "migration-sequence"));

        // Counts by mode.
        let database = TestDb::current();
        let connection = database.connect();
        for index in 0..(MAX_COUNTS_BY_MODE + 50) {
            connection
                .execute(
                    "INSERT INTO qsos (callsign, datetime_start_utc, frequency_hz, mode, created_at_utc, updated_at_utc)
                     VALUES ('PY2CAP', 1, 100, ?1, 1, 1)",
                    [format!("MODE{index:04}")],
                )
                .unwrap();
        }
        drop(connection);
        let report = inspect_database(&database.0);
        assert_eq!(report.counts_by_mode.len(), MAX_COUNTS_BY_MODE);
        assert_eq!(report.status, HealthStatus::InvalidOrCorrupt);
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.code == "counts-truncated"));
    }
}
