use std::collections::HashSet;
use std::error::Error;
use std::fmt::{Display, Formatter};

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

use crate::domain::{
    band_frequency_range_hz, CommonQsoFields, DStarMetadata, DStarMetadataInput, DmrMetadata,
    DmrMetadataInput, Ft8Metadata, Ft8MetadataInput, ModeMetadata, NewQso, YsfAccessType,
    YsfMetadata, YsfMetadataInput,
};

use super::{AdifField, AdifRecord};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedQso {
    pub qso: NewQso,
    pub mode_metadata: ModeMetadata,
    pub extra_fields: Vec<AdifField>,
}

impl ImportedQso {
    pub(crate) fn known_field_names(mode: &str) -> HashSet<&'static str> {
        known_fields(mode)
    }
}

pub use crate::domain::ModeMetadata as ImportedModeMetadata;

pub fn record_to_domain(record: &AdifRecord) -> Result<ImportedQso, AdifConversionError> {
    let callsign = required(record, "CALL")?;
    let adif_mode = required(record, "MODE")?;
    let (mode, submode) = canonical_domain_mode(record, adif_mode);
    let date = required(record, "QSO_DATE")?;
    let time = required(record, "TIME_ON")?;
    let band = value(record, "BAND");
    // Finding 10: a record with BAND but no FREQ is common from other
    // loggers. The band's lower edge stands in as the frequency; the
    // band itself is preserved and validated against it below.
    let frequency_hz = match (value(record, "FREQ"), band) {
        (Some(freq), _) => parse_frequency_hz(freq)?,
        (None, Some(band)) => band_frequency_range_hz(band)
            .map(|(lower_hz, _)| lower_hz)
            .ok_or_else(|| {
                AdifConversionError::new(format!("BAND {band} is not a valid ADIF band"))
            })?,
        (None, None) => {
            return Err(AdifConversionError::new(
                "missing ADIF field FREQ (or BAND)",
            ))
        }
    };
    let datetime_start_utc = parse_datetime(date, time, "QSO_DATE", "TIME_ON")?;
    let datetime_end_utc = parse_datetime_end(record, date, time, datetime_start_utc)?;
    let notes = aliased_value(record, "COMMENT", "NOTES")?
        .unwrap_or_default()
        .to_owned();

    let qso = NewQso::new(callsign, datetime_start_utc, frequency_hz, mode)
        .map_err(|error| AdifConversionError::new(error.to_string()))?
        .with_common_fields(CommonQsoFields {
            band_override: band.unwrap_or_default().to_owned(),
            rst_sent: value(record, "RST_SENT").unwrap_or_default().to_owned(),
            rst_received: value(record, "RST_RCVD").unwrap_or_default().to_owned(),
            grid_locator: value(record, "GRIDSQUARE").unwrap_or_default().to_owned(),
            name: value(record, "NAME").unwrap_or_default().to_owned(),
            qth: value(record, "QTH").unwrap_or_default().to_owned(),
            notes,
        })
        .map_err(|error| AdifConversionError::new(error.to_string()))?
        .with_submode(submode.as_deref().unwrap_or_default())
        .map_err(|error| AdifConversionError::new(error.to_string()))?
        .with_datetime_end(datetime_end_utc)
        .map_err(|error| AdifConversionError::new(error.to_string()))?;

    let mode_metadata = match qso.mode.as_str() {
        "DMR" => ModeMetadata::Dmr(convert_dmr(record)?),
        "DSTAR" => ModeMetadata::Dstar(convert_dstar(record)?),
        "C4FM" => ModeMetadata::Ysf(convert_ysf(record)?),
        "FT8" => ModeMetadata::Ft8(convert_ft8(record)?),
        _ => ModeMetadata::Generic,
    };
    let known = known_fields(&qso.mode);
    reject_duplicate_known_fields(record, &known)?;
    let extra_fields = record
        .fields
        .iter()
        .filter(|field| !known.contains(field.name.as_str()))
        .cloned()
        .collect();

    Ok(ImportedQso {
        qso,
        mode_metadata,
        extra_fields,
    })
}

pub fn domain_to_record(imported: &ImportedQso) -> Result<AdifRecord, AdifConversionError> {
    if !imported
        .mode_metadata
        .is_compatible_with(&imported.qso.mode)
    {
        return Err(AdifConversionError::new(format!(
            "mode {} is incompatible with {:?} metadata",
            imported.qso.mode, imported.mode_metadata
        )));
    }
    let datetime = chrono::DateTime::from_timestamp(imported.qso.datetime_start_utc, 0)
        .ok_or_else(|| AdifConversionError::new("QSO timestamp is out of range"))?;
    let mut fields = vec![
        field("CALL", &imported.qso.callsign),
        field("QSO_DATE", &datetime.format("%Y%m%d").to_string()),
        field("TIME_ON", &datetime.format("%H%M%S").to_string()),
    ];
    // Finding 10: the QSO end and a generic submode live in real columns
    // now, so they are exported instead of being dropped.
    if let Some(datetime_end_utc) = imported.qso.datetime_end_utc {
        let end = chrono::DateTime::from_timestamp(datetime_end_utc, 0)
            .ok_or_else(|| AdifConversionError::new("QSO end timestamp is out of range"))?;
        fields.push(field("QSO_DATE_OFF", &end.format("%Y%m%d").to_string()));
        fields.push(field("TIME_OFF", &end.format("%H%M%S").to_string()));
    }
    fields.push(field(
        "FREQ",
        &format_frequency_mhz(imported.qso.frequency_hz),
    ));
    fields.push(field(
        "MODE",
        if matches!(
            imported.mode_metadata,
            ImportedModeMetadata::Dstar(_) | ImportedModeMetadata::Ysf(_)
        ) {
            "DIGITALVOICE"
        } else {
            &imported.qso.mode
        },
    ));
    match &imported.mode_metadata {
        ImportedModeMetadata::Dstar(_) => fields.push(field("SUBMODE", "DSTAR")),
        ImportedModeMetadata::Ysf(_) => fields.push(field("SUBMODE", "C4FM")),
        // Generic/specialized modes export their stored submode as-is.
        _ => push_optional(&mut fields, "SUBMODE", imported.qso.submode.as_deref()),
    }
    push_optional(&mut fields, "BAND", imported.qso.band.as_deref());
    push_optional(&mut fields, "RST_SENT", imported.qso.rst_sent.as_deref());
    push_optional(
        &mut fields,
        "RST_RCVD",
        imported.qso.rst_received.as_deref(),
    );
    push_optional(
        &mut fields,
        "GRIDSQUARE",
        imported.qso.grid_locator.as_deref(),
    );
    push_optional(&mut fields, "NAME", imported.qso.name.as_deref());
    push_optional(&mut fields, "QTH", imported.qso.qth.as_deref());
    if !imported.qso.notes.is_empty() {
        fields.push(field("COMMENT", &imported.qso.notes));
    }

    match &imported.mode_metadata {
        ImportedModeMetadata::Dmr(metadata) => append_dmr(&mut fields, metadata),
        ImportedModeMetadata::Dstar(metadata) => append_dstar(&mut fields, metadata),
        ImportedModeMetadata::Ysf(metadata) => append_ysf(&mut fields, metadata),
        ImportedModeMetadata::Ft8(metadata) => append_ft8(&mut fields, metadata),
        ImportedModeMetadata::Generic => {}
    }
    fields.extend(imported.extra_fields.iter().cloned());
    Ok(AdifRecord { fields })
}

fn convert_dmr(record: &AdifRecord) -> Result<DmrMetadata, AdifConversionError> {
    DmrMetadata::from_input(DmrMetadataInput {
        remote_dmr_id: string_value(record, "APP_DHRL_REMOTE_DMR_ID"),
        local_dmr_id: string_value(record, "APP_DHRL_LOCAL_DMR_ID"),
        talkgroup: aliased_value(record, "APP_DHRL_TALKGROUP", "MY_SIG_INFO")?
            .unwrap_or_default()
            .to_owned(),
        timeslot: string_value(record, "APP_DHRL_TIMESLOT"),
        color_code: string_value(record, "APP_DHRL_COLOR_CODE"),
        network: aliased_value(record, "APP_DHRL_NETWORK", "SIG")?
            .unwrap_or_default()
            .to_owned(),
        call_type: value(record, "APP_DHRL_CALL_TYPE")
            .unwrap_or("group")
            .to_owned(),
        access_type: value(record, "APP_DHRL_ACCESS_TYPE")
            .unwrap_or("simplex")
            .to_owned(),
        repeater_callsign: string_value(record, "APP_DHRL_REPEATER"),
        hotspot: string_value(record, "APP_DHRL_HOTSPOT"),
        rx_frequency_hz: optional_decimal_hz(record, "APP_DHRL_RX_FREQUENCY_HZ")?,
        tx_frequency_hz: optional_decimal_hz(record, "APP_DHRL_TX_FREQUENCY_HZ")?,
        notes: string_value(record, "APP_DHRL_DMR_NOTES"),
    })
    .map_err(|error| AdifConversionError::new(error.to_string()))
}

fn convert_dstar(record: &AdifRecord) -> Result<DStarMetadata, AdifConversionError> {
    DStarMetadata::from_input(DStarMetadataInput {
        reflector: string_value(record, "APP_DHRL_DSTAR_REFLECTOR"),
        module: string_value(record, "APP_DHRL_DSTAR_MODULE"),
        mycall: aliased_value_if_equal(record, "APP_DHRL_DSTAR_MYCALL", "STATION_CALLSIGN")?
            .unwrap_or_default()
            .to_owned(),
        urcall: string_value(record, "APP_DHRL_DSTAR_URCALL"),
        rpt1: string_value(record, "APP_DHRL_DSTAR_RPT1"),
        rpt2: string_value(record, "APP_DHRL_DSTAR_RPT2"),
        notes: string_value(record, "APP_DHRL_DSTAR_NOTES"),
    })
    .map_err(|error| AdifConversionError::new(error.to_string()))
}

fn convert_ysf(record: &AdifRecord) -> Result<YsfMetadata, AdifConversionError> {
    YsfMetadata::from_input(YsfMetadataInput {
        room: string_value(record, "APP_DHRL_YSF_ROOM"),
        wires_x_node: string_value(record, "APP_DHRL_YSF_WIRES_X_NODE"),
        repeater: string_value(record, "APP_DHRL_YSF_REPEATER"),
        network: string_value(record, "APP_DHRL_YSF_NETWORK"),
        access_type: value(record, "APP_DHRL_YSF_ACCESS_TYPE")
            .unwrap_or("simplex")
            .to_owned(),
        tx_dg_id: string_value(record, "APP_DHRL_YSF_TX_DG_ID"),
        rx_dg_id: string_value(record, "APP_DHRL_YSF_RX_DG_ID"),
        notes: string_value(record, "APP_DHRL_YSF_NOTES"),
    })
    .map_err(|error| AdifConversionError::new(error.to_string()))
}

fn convert_ft8(record: &AdifRecord) -> Result<Ft8Metadata, AdifConversionError> {
    Ft8Metadata::from_input(Ft8MetadataInput {
        snr_sent_db: string_value(record, "APP_DHRL_SNR_SENT"),
        snr_received_db: aliased_value(record, "SNR", "APP_DHRL_SNR_RECEIVED")?
            .unwrap_or_default()
            .to_owned(),
        power_watts: string_value(record, "TX_PWR"),
        audio_frequency_hz: string_value(record, "APP_DHRL_AUDIO_FREQUENCY"),
        source_software: string_value(record, "APP_DHRL_SOURCE_SOFTWARE"),
        protocol: string_value(record, "APP_DHRL_PROTOCOL"),
        final_message: string_value(record, "APP_DHRL_FINAL_MESSAGE"),
    })
    .map_err(|error| AdifConversionError::new(error.to_string()))
}

fn append_dmr(fields: &mut Vec<AdifField>, metadata: &DmrMetadata) {
    push_number(fields, "APP_DHRL_REMOTE_DMR_ID", metadata.remote_dmr_id);
    push_number(fields, "APP_DHRL_LOCAL_DMR_ID", metadata.local_dmr_id);
    push_number(fields, "APP_DHRL_TALKGROUP", metadata.talkgroup);
    push_number(fields, "APP_DHRL_TIMESLOT", metadata.timeslot);
    push_number(fields, "APP_DHRL_COLOR_CODE", metadata.color_code);
    push_optional(fields, "APP_DHRL_NETWORK", metadata.network.as_deref());
    fields.push(field("APP_DHRL_CALL_TYPE", metadata.call_type.as_str()));
    fields.push(field("APP_DHRL_ACCESS_TYPE", metadata.access_type.as_str()));
    push_optional(
        fields,
        "APP_DHRL_REPEATER",
        metadata.repeater_callsign.as_deref(),
    );
    push_optional(fields, "APP_DHRL_HOTSPOT", metadata.hotspot.as_deref());
    push_number(fields, "APP_DHRL_RX_FREQUENCY_HZ", metadata.rx_frequency_hz);
    push_number(fields, "APP_DHRL_TX_FREQUENCY_HZ", metadata.tx_frequency_hz);
    if !metadata.notes.is_empty() {
        fields.push(field("APP_DHRL_DMR_NOTES", &metadata.notes));
    }
}

fn append_dstar(fields: &mut Vec<AdifField>, metadata: &DStarMetadata) {
    push_optional(
        fields,
        "APP_DHRL_DSTAR_REFLECTOR",
        metadata.reflector.as_deref(),
    );
    push_optional(fields, "APP_DHRL_DSTAR_MODULE", metadata.module.as_deref());
    push_optional(fields, "STATION_CALLSIGN", metadata.mycall.as_deref());
    push_optional(fields, "APP_DHRL_DSTAR_URCALL", metadata.urcall.as_deref());
    push_optional(fields, "APP_DHRL_DSTAR_RPT1", metadata.rpt1.as_deref());
    push_optional(fields, "APP_DHRL_DSTAR_RPT2", metadata.rpt2.as_deref());
    if metadata.reflector.is_some() || metadata.rpt1.is_some() || metadata.rpt2.is_some() {
        fields.push(field("PROP_MODE", "RPT"));
    }
    if !metadata.notes.is_empty() {
        fields.push(field("APP_DHRL_DSTAR_NOTES", &metadata.notes));
    }
}

fn append_ysf(fields: &mut Vec<AdifField>, metadata: &YsfMetadata) {
    push_optional(fields, "APP_DHRL_YSF_ROOM", metadata.room.as_deref());
    push_optional(
        fields,
        "APP_DHRL_YSF_WIRES_X_NODE",
        metadata.wires_x_node.as_deref(),
    );
    push_optional(
        fields,
        "APP_DHRL_YSF_REPEATER",
        metadata.repeater.as_deref(),
    );
    push_optional(fields, "APP_DHRL_YSF_NETWORK", metadata.network.as_deref());
    fields.push(field(
        "APP_DHRL_YSF_ACCESS_TYPE",
        metadata.access_type.as_str(),
    ));
    push_two_digit_number(fields, "APP_DHRL_YSF_TX_DG_ID", metadata.tx_dg_id);
    push_two_digit_number(fields, "APP_DHRL_YSF_RX_DG_ID", metadata.rx_dg_id);
    if metadata.repeater.is_some()
        || matches!(
            metadata.access_type,
            YsfAccessType::Repeater | YsfAccessType::Hotspot
        )
    {
        fields.push(field("PROP_MODE", "RPT"));
    }
    if !metadata.notes.is_empty() {
        fields.push(field("APP_DHRL_YSF_NOTES", &metadata.notes));
    }
}

fn append_ft8(fields: &mut Vec<AdifField>, metadata: &Ft8Metadata) {
    push_number(fields, "APP_DHRL_SNR_SENT", metadata.snr_sent_db);
    push_number(fields, "SNR", metadata.snr_received_db);
    push_number(fields, "TX_PWR", metadata.power_watts);
    push_number(
        fields,
        "APP_DHRL_AUDIO_FREQUENCY",
        metadata.audio_frequency_hz,
    );
    push_optional(
        fields,
        "APP_DHRL_SOURCE_SOFTWARE",
        metadata.source_software.as_deref(),
    );
    push_optional(fields, "APP_DHRL_PROTOCOL", metadata.protocol.as_deref());
    push_optional(
        fields,
        "APP_DHRL_FINAL_MESSAGE",
        metadata.final_message.as_deref(),
    );
}

fn reject_duplicate_known_fields(
    record: &AdifRecord,
    known: &HashSet<&str>,
) -> Result<(), AdifConversionError> {
    let mut seen = HashSet::new();
    for field in &record.fields {
        if known.contains(field.name.as_str()) && !seen.insert(field.name.as_str()) {
            return Err(AdifConversionError::new(format!(
                "duplicate ADIF field {}",
                field.name
            )));
        }
    }
    Ok(())
}

fn known_fields(mode: &str) -> HashSet<&'static str> {
    let mut fields: HashSet<_> = [
        "CALL",
        "MODE",
        "SUBMODE",
        "QSO_DATE",
        "TIME_ON",
        "QSO_DATE_OFF",
        "TIME_OFF",
        "FREQ",
        "BAND",
        "RST_SENT",
        "RST_RCVD",
        "GRIDSQUARE",
        "NAME",
        "QTH",
        "COMMENT",
        "NOTES",
    ]
    .into_iter()
    .collect();
    if mode == "DSTAR" {
        fields.extend([
            "PROP_MODE",
            "STATION_CALLSIGN",
            "APP_DHRL_DSTAR_REFLECTOR",
            "APP_DHRL_DSTAR_MODULE",
            "APP_DHRL_DSTAR_MYCALL",
            "APP_DHRL_DSTAR_URCALL",
            "APP_DHRL_DSTAR_RPT1",
            "APP_DHRL_DSTAR_RPT2",
            "APP_DHRL_DSTAR_NOTES",
        ]);
    } else if mode == "C4FM" {
        fields.extend([
            "PROP_MODE",
            "APP_DHRL_YSF_ROOM",
            "APP_DHRL_YSF_WIRES_X_NODE",
            "APP_DHRL_YSF_REPEATER",
            "APP_DHRL_YSF_NETWORK",
            "APP_DHRL_YSF_ACCESS_TYPE",
            "APP_DHRL_YSF_TX_DG_ID",
            "APP_DHRL_YSF_RX_DG_ID",
            "APP_DHRL_YSF_NOTES",
        ]);
    } else if mode == "DMR" {
        fields.extend([
            "APP_DHRL_REMOTE_DMR_ID",
            "APP_DHRL_LOCAL_DMR_ID",
            "APP_DHRL_TALKGROUP",
            "MY_SIG_INFO",
            "APP_DHRL_TIMESLOT",
            "APP_DHRL_COLOR_CODE",
            "APP_DHRL_NETWORK",
            "SIG",
            "APP_DHRL_CALL_TYPE",
            "APP_DHRL_ACCESS_TYPE",
            "APP_DHRL_REPEATER",
            "APP_DHRL_HOTSPOT",
            "APP_DHRL_RX_FREQUENCY_HZ",
            "APP_DHRL_TX_FREQUENCY_HZ",
            "APP_DHRL_DMR_NOTES",
        ]);
    } else if mode == "FT8" {
        fields.extend([
            "APP_DHRL_SNR_SENT",
            "SNR",
            "APP_DHRL_SNR_RECEIVED",
            "TX_PWR",
            "APP_DHRL_AUDIO_FREQUENCY",
            "APP_DHRL_SOURCE_SOFTWARE",
            "APP_DHRL_PROTOCOL",
            "APP_DHRL_FINAL_MESSAGE",
        ]);
    }
    fields
}

/// Maps an ADIF `MODE`/`SUBMODE` pair to the domain mode plus the submode
/// worth storing. Aliases other loggers write (`MODE:YSF`, `MODE:D-STAR`,
/// finding 10) canonicalize to the same specialized modes the editor
/// produces, so their metadata lands in the real tables instead of
/// `APP_DHRL_*` extras. A submode that merely restates the canonical mode
/// is consumed; any other submode is preserved for storage/export.
fn canonical_domain_mode(record: &AdifRecord, mode: &str) -> (String, Option<String>) {
    let mode = mode.trim().to_ascii_uppercase();
    let submode = value(record, "SUBMODE").map(|value| value.trim().to_ascii_uppercase());
    let submode_ref = submode.as_deref();

    let canonical = match (mode.as_str(), submode_ref) {
        ("YSF" | "C4FM" | "SYSTEM FUSION", _) => Some("C4FM"),
        ("D-STAR" | "DSTAR", _) => Some("DSTAR"),
        ("DIGITALVOICE", Some("YSF" | "C4FM")) => Some("C4FM"),
        ("DIGITALVOICE", Some("D-STAR" | "DSTAR")) => Some("DSTAR"),
        _ => None,
    };
    match canonical {
        Some(canonical) => {
            let restates_mode = matches!(
                submode_ref,
                None | Some("YSF" | "C4FM" | "D-STAR" | "DSTAR")
            );
            (
                canonical.to_owned(),
                if restates_mode { None } else { submode },
            )
        }
        None => (mode, submode),
    }
}

fn required<'a>(record: &'a AdifRecord, name: &str) -> Result<&'a str, AdifConversionError> {
    value(record, name)
        .ok_or_else(|| AdifConversionError::new(format!("missing ADIF field {name}")))
}

fn value<'a>(record: &'a AdifRecord, name: &str) -> Option<&'a str> {
    record
        .get(name)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn string_value(record: &AdifRecord, name: &str) -> String {
    value(record, name).unwrap_or_default().to_owned()
}

fn aliased_value<'a>(
    record: &'a AdifRecord,
    primary: &str,
    alias: &str,
) -> Result<Option<&'a str>, AdifConversionError> {
    match (value(record, primary), value(record, alias)) {
        (Some(_), Some(_)) => Err(AdifConversionError::new(format!(
            "conflicting ADIF fields {primary} and {alias}"
        ))),
        (primary_value, alias_value) => Ok(primary_value.or(alias_value)),
    }
}

fn aliased_value_if_equal<'a>(
    record: &'a AdifRecord,
    primary: &str,
    alias: &str,
) -> Result<Option<&'a str>, AdifConversionError> {
    match (value(record, primary), value(record, alias)) {
        (Some(primary_value), Some(alias_value))
            if !primary_value.eq_ignore_ascii_case(alias_value) =>
        {
            Err(AdifConversionError::new(format!(
                "conflicting ADIF fields {primary} and {alias}"
            )))
        }
        (primary_value, alias_value) => Ok(primary_value.or(alias_value)),
    }
}

fn optional_decimal_hz(
    record: &AdifRecord,
    name: &str,
) -> Result<Option<i64>, AdifConversionError> {
    let Some(value) = value(record, name) else {
        return Ok(None);
    };
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(AdifConversionError::new(format!(
            "{name} must be a positive decimal integer in Hz"
        )));
    }
    let frequency = value.parse::<i64>().map_err(|_| {
        AdifConversionError::new(format!("{name} must be a positive decimal integer in Hz"))
    })?;
    if frequency <= 0 {
        return Err(AdifConversionError::new(format!(
            "{name} must be a positive decimal integer in Hz"
        )));
    }
    Ok(Some(frequency))
}

fn parse_datetime(
    date: &str,
    time: &str,
    date_field: &str,
    time_field: &str,
) -> Result<i64, AdifConversionError> {
    let digits_only = |value: &str| value.bytes().all(|byte| byte.is_ascii_digit());
    if date.len() != 8 || !digits_only(date) {
        return Err(AdifConversionError::new(format!(
            "{date_field} must use YYYYMMDD"
        )));
    }
    let date = NaiveDate::parse_from_str(date, "%Y%m%d")
        .map_err(|_| AdifConversionError::new(format!("{date_field} must use YYYYMMDD")))?;
    let format = match time.len() {
        4 => "%H%M",
        6 => "%H%M%S",
        _ => {
            return Err(AdifConversionError::new(format!(
                "{time_field} must use HHMM or HHMMSS"
            )))
        }
    };
    if !digits_only(time) {
        return Err(AdifConversionError::new(format!("{time_field} is invalid")));
    }
    let time = NaiveTime::parse_from_str(time, format)
        .map_err(|_| AdifConversionError::new(format!("{time_field} is invalid")))?;
    Ok(NaiveDateTime::new(date, time).and_utc().timestamp())
}

/// Resolves `QSO_DATE_OFF`/`TIME_OFF` (finding 10). With only `TIME_OFF`,
/// an end earlier than the start means the QSO crossed midnight; with
/// only `QSO_DATE_OFF`, the start clock time is reused.
fn parse_datetime_end(
    record: &AdifRecord,
    start_date: &str,
    start_time: &str,
    datetime_start_utc: i64,
) -> Result<Option<i64>, AdifConversionError> {
    match (value(record, "QSO_DATE_OFF"), value(record, "TIME_OFF")) {
        (None, None) => Ok(None),
        (Some(date_off), Some(time_off)) => Ok(Some(parse_datetime(
            date_off,
            time_off,
            "QSO_DATE_OFF",
            "TIME_OFF",
        )?)),
        (Some(date_off), None) => Ok(Some(parse_datetime(
            date_off,
            start_time,
            "QSO_DATE_OFF",
            "TIME_ON",
        )?)),
        (None, Some(time_off)) => {
            let mut end = parse_datetime(start_date, time_off, "QSO_DATE", "TIME_OFF")?;
            if end < datetime_start_utc {
                end += 24 * 60 * 60;
            }
            Ok(Some(end))
        }
    }
}

fn parse_frequency_hz(value: &str) -> Result<i64, AdifConversionError> {
    // Finding 23: ASCII digits on both sides of the decimal point.
    // `14.-1`, `+14` and `14.` used to parse as valid frequencies.
    let value = value.trim();
    let (whole, fraction) = match value.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (value, None),
    };
    let digits_only =
        |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if !digits_only(whole)
        || fraction.is_some_and(|fraction| !digits_only(fraction) || fraction.len() > 6)
    {
        return Err(AdifConversionError::new(
            "FREQ must be MHz with up to 6 decimals",
        ));
    }
    let whole_hz = whole
        .parse::<i64>()
        .map_err(|_| AdifConversionError::new("FREQ is too large"))?
        .checked_mul(1_000_000)
        .ok_or_else(|| AdifConversionError::new("FREQ is too large"))?;
    let fraction_hz = match fraction {
        None => 0,
        Some(fraction) => format!("{fraction:0<6}")
            .parse::<i64>()
            .map_err(|_| AdifConversionError::new("FREQ is invalid"))?,
    };
    whole_hz
        .checked_add(fraction_hz)
        .filter(|value| *value > 0)
        .ok_or_else(|| AdifConversionError::new("FREQ must be positive"))
}

fn format_frequency_mhz(frequency_hz: i64) -> String {
    format!(
        "{}.{:06}",
        frequency_hz / 1_000_000,
        frequency_hz.rem_euclid(1_000_000)
    )
}

fn field(name: &str, value: &str) -> AdifField {
    AdifField {
        name: name.to_owned(),
        value: value.to_owned(),
        data_type: None,
    }
}

fn push_optional(fields: &mut Vec<AdifField>, name: &str, value: Option<&str>) {
    if let Some(value) = value.filter(|value| !value.is_empty()) {
        fields.push(field(name, value));
    }
}

fn push_two_digit_number(fields: &mut Vec<AdifField>, name: &str, value: Option<u8>) {
    if let Some(value) = value {
        fields.push(field(name, &format!("{value:02}")));
    }
}

fn push_number<T: ToString>(fields: &mut Vec<AdifField>, name: &str, value: Option<T>) {
    if let Some(value) = value {
        fields.push(field(name, &value.to_string()));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdifConversionError {
    pub message: String,
}

impl AdifConversionError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl Display for AdifConversionError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for AdifConversionError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adif::{export, parse, AdifDocument};

    #[test]
    fn converts_common_and_ft8_fields_and_preserves_unknowns() {
        let document = parse(
            "<CALL:6>PY2ABC<QSO_DATE:8>20231114<TIME_ON:6>221320<FREQ:6>14.074\
             <MODE:3>FT8<GRIDSQUARE:6>GG66AA<SNR:3>-18<TX_PWR:2>25\
             <APP_VENDOR_FIELD:5:S>value<EOR>",
        )
        .unwrap();
        let imported = record_to_domain(&document.records[0]).unwrap();

        assert_eq!(imported.qso.frequency_hz, 14_074_000);
        assert_eq!(imported.qso.datetime_start_utc, 1_700_000_000);
        assert_eq!(imported.extra_fields[0].name, "APP_VENDOR_FIELD");
        assert!(matches!(
            imported.mode_metadata,
            ImportedModeMetadata::Ft8(_)
        ));

        let record = domain_to_record(&imported).unwrap();
        let reparsed = parse(&export(&AdifDocument {
            header: None,
            records: vec![record],
        }))
        .unwrap();
        assert_eq!(reparsed.records[0].get("APP_VENDOR_FIELD"), Some("value"));
    }

    #[test]
    fn converts_dmr_private_fields() {
        let record = parse(
            "<CALL:6>PU2XYZ<QSO_DATE:8>20231114<TIME_ON:4>2213<FREQ:7>438.500\
             <MODE:3>DMR<APP_DHRL_TALKGROUP:3>724<APP_DHRL_TIMESLOT:1>1\
             <APP_DHRL_COLOR_CODE:1>1<APP_DHRL_CALL_TYPE:5>group\
             <APP_DHRL_ACCESS_TYPE:8>repeater<APP_DHRL_REPEATER:6>PY2XYZ<EOR>",
        )
        .unwrap()
        .records
        .remove(0);
        let imported = record_to_domain(&record).unwrap();

        let ImportedModeMetadata::Dmr(metadata) = imported.mode_metadata else {
            panic!("expected DMR metadata");
        };
        assert_eq!(metadata.talkgroup, Some(724));
        assert_eq!(metadata.repeater_callsign.as_deref(), Some("PY2XYZ"));
    }

    #[test]
    fn rejects_duplicate_known_fields_without_rejecting_repeated_unknown_fields() {
        let duplicate_call = parse(
            "<CALL:6>PY2ABC<CALL:6>PU2XYZ<QSO_DATE:8>20231114<TIME_ON:6>221320\
             <FREQ:6>14.074<MODE:3>FT8<EOR>",
        )
        .unwrap();
        let error = record_to_domain(&duplicate_call.records[0])
            .unwrap_err()
            .to_string();
        assert!(error.contains("duplicate ADIF field CALL"));

        let repeated_unknown = parse(
            "<CALL:6>PY2ABC<QSO_DATE:8>20231114<TIME_ON:6>221320<FREQ:6>14.074\
             <MODE:3>FT8<APP_VENDOR_FIELD:3>one<APP_VENDOR_FIELD:3>two<EOR>",
        )
        .unwrap();
        let imported = record_to_domain(&repeated_unknown.records[0]).unwrap();
        assert_eq!(imported.extra_fields.len(), 2);
    }

    #[test]
    fn rejects_simultaneous_alias_fields() {
        for fields in [
            "<COMMENT:3>one<NOTES:3>two",
            "<APP_DHRL_TALKGROUP:3>724<MY_SIG_INFO:3>725",
            "<APP_DHRL_NETWORK:12>BrandMeister<SIG:4>DMR+",
        ] {
            let input = format!(
                "<CALL:6>PU2XYZ<QSO_DATE:8>20231114<TIME_ON:4>2213<FREQ:7>438.500\
                 <MODE:3>DMR{fields}<EOR>"
            );
            let document = parse(&input).unwrap();

            assert!(record_to_domain(&document.records[0]).is_err());
        }

        let document = parse(
            "<CALL:6>PY2ABC<QSO_DATE:8>20231114<TIME_ON:6>221320<FREQ:6>14.074\
             <MODE:3>FT8<SNR:3>-18<APP_DHRL_SNR_RECEIVED:3>-17<EOR>",
        )
        .unwrap();
        assert!(record_to_domain(&document.records[0]).is_err());
    }

    #[test]
    fn round_trips_dmr_rx_and_tx_frequencies_with_stable_field_names() {
        let record = parse(
            "<CALL:6>PU2XYZ<QSO_DATE:8>20231114<TIME_ON:4>2213<FREQ:7>438.500\
             <MODE:3>DMR<APP_DHRL_RX_FREQUENCY_HZ:9>438500125\
             <APP_DHRL_TX_FREQUENCY_HZ:9>430900625<EOR>",
        )
        .unwrap()
        .records
        .remove(0);

        let imported = record_to_domain(&record).unwrap();
        let ImportedModeMetadata::Dmr(metadata) = &imported.mode_metadata else {
            panic!("expected DMR metadata");
        };
        assert_eq!(metadata.rx_frequency_hz, Some(438_500_125));
        assert_eq!(metadata.tx_frequency_hz, Some(430_900_625));

        let exported = domain_to_record(&imported).unwrap();
        assert_eq!(exported.get("APP_DHRL_RX_FREQUENCY_HZ"), Some("438500125"));
        assert_eq!(exported.get("APP_DHRL_TX_FREQUENCY_HZ"), Some("430900625"));
        let reimported = record_to_domain(&exported).unwrap();
        assert_eq!(reimported, imported);
    }

    #[test]
    fn rejects_invalid_dmr_frequency_hz_fields() {
        for value in ["0", "-1", "438500000.5", "not-a-number"] {
            let input = format!(
                "<CALL:6>PU2XYZ<QSO_DATE:8>20231114<TIME_ON:4>2213<FREQ:7>438.500\
                 <MODE:3>DMR<APP_DHRL_RX_FREQUENCY_HZ:{}>{value}<EOR>",
                value.len()
            );
            let document = parse(&input).unwrap();

            assert!(record_to_domain(&document.records[0]).is_err());
        }
    }

    #[test]
    fn imports_both_dstar_mode_forms_and_never_derives_call_from_urcall() {
        let historical = parse(include_str!(
            "../../tests/fixtures/adif/valid/dstar-minimal.adi"
        ))
        .unwrap();
        let canonical = parse(include_str!(
            "../../tests/fixtures/adif/valid/dstar-private.adi"
        ))
        .unwrap();

        let historical = record_to_domain(&historical.records[0]).unwrap();
        assert_eq!(historical.qso.mode, "DSTAR");
        assert!(matches!(
            historical.mode_metadata,
            ImportedModeMetadata::Dstar(_)
        ));

        let canonical = record_to_domain(&canonical.records[0]).unwrap();
        assert_eq!(canonical.qso.callsign, "PY2QSO");
        let ImportedModeMetadata::Dstar(metadata) = canonical.mode_metadata else {
            panic!("expected D-STAR metadata");
        };
        assert_eq!(metadata.mycall.as_deref(), Some("PY2OWN G"));
        assert_eq!(metadata.urcall.as_deref(), Some("NOTACALL"));
    }

    #[test]
    fn exports_canonical_dstar_and_round_trips_unknown_fields() {
        let document = parse(include_str!(
            "../../tests/fixtures/adif/valid/dstar-full.adi"
        ))
        .unwrap();
        let imported = record_to_domain(&document.records[0]).unwrap();
        assert_eq!(imported.extra_fields.len(), 1);

        let exported = domain_to_record(&imported).unwrap();
        assert_eq!(exported.get("MODE"), Some("DIGITALVOICE"));
        assert_eq!(exported.get("SUBMODE"), Some("DSTAR"));
        assert_eq!(exported.get("PROP_MODE"), Some("RPT"));
        assert_eq!(exported.get("STATION_CALLSIGN"), Some("PY2ABC G"));
        assert_eq!(exported.get("APP_DHRL_DSTAR_MYCALL"), None);
        assert_eq!(exported.get("APP_VENDOR_DSTAR"), Some("opaque"));
        assert_eq!(record_to_domain(&exported).unwrap(), imported);
    }

    #[test]
    fn handles_dstar_mycall_alias_and_known_field_duplicates_explicitly() {
        let equal_aliases = parse(
            "<CALL:6>PY2QSO<QSO_DATE:8>20260815<TIME_ON:6>120200<FREQ:7>145.670\
             <MODE:5>DSTAR<STATION_CALLSIGN:8>PY2OWN G\
             <APP_DHRL_DSTAR_MYCALL:8>py2own g<EOR>",
        )
        .unwrap();
        assert!(record_to_domain(&equal_aliases.records[0]).is_ok());

        let conflicting_aliases = parse(
            "<CALL:6>PY2QSO<QSO_DATE:8>20260815<TIME_ON:6>120200<FREQ:7>145.670\
             <MODE:5>DSTAR<STATION_CALLSIGN:8>PY2OWN G\
             <APP_DHRL_DSTAR_MYCALL:8>PY2ALT G<EOR>",
        )
        .unwrap();
        let error = record_to_domain(&conflicting_aliases.records[0])
            .unwrap_err()
            .to_string();
        assert!(error.contains("conflicting ADIF fields"));

        let duplicate = parse(
            "<CALL:6>PY2QSO<QSO_DATE:8>20260815<TIME_ON:6>120200<FREQ:7>145.670\
             <MODE:5>DSTAR<APP_DHRL_DSTAR_RPT1:8>PY2RPT B\
             <APP_DHRL_DSTAR_RPT1:8>PY2RPT G<EOR>",
        )
        .unwrap();
        assert!(record_to_domain(&duplicate.records[0])
            .unwrap_err()
            .to_string()
            .contains("duplicate ADIF field APP_DHRL_DSTAR_RPT1"));
    }

    #[test]
    fn imports_both_ysf_mode_forms_without_deriving_call_from_room_or_node() {
        let historical = parse(include_str!(
            "../../tests/fixtures/adif/valid/ysf-minimal.adi"
        ))
        .unwrap();
        let private = parse(include_str!(
            "../../tests/fixtures/adif/valid/ysf-private-or-unknown.adi"
        ))
        .unwrap();

        let historical = record_to_domain(&historical.records[0]).unwrap();
        assert_eq!(historical.qso.mode, "C4FM");
        assert!(matches!(
            historical.mode_metadata,
            ImportedModeMetadata::Ysf(_)
        ));

        let private = record_to_domain(&private.records[0]).unwrap();
        assert_eq!(private.qso.callsign, "PY2QSO");
        let ImportedModeMetadata::Ysf(metadata) = &private.mode_metadata else {
            panic!("expected YSF metadata");
        };
        assert_eq!(metadata.room.as_deref(), Some("NOTACALL"));
        assert_eq!(metadata.wires_x_node.as_deref(), Some("ALSO-NOT-A-CALL"));
        assert_eq!(private.extra_fields.len(), 2);

        let exported = domain_to_record(&private).unwrap();
        assert_eq!(exported.get("PROP_MODE"), None);
    }

    #[test]
    fn exports_canonical_ysf_with_stable_fields_and_two_digit_dg_ids() {
        let document = parse(include_str!("../../tests/fixtures/adif/valid/ysf-full.adi")).unwrap();
        let imported = record_to_domain(&document.records[0]).unwrap();
        let exported = domain_to_record(&imported).unwrap();

        assert_eq!(exported.get("MODE"), Some("DIGITALVOICE"));
        assert_eq!(exported.get("SUBMODE"), Some("C4FM"));
        assert_eq!(exported.get("APP_DHRL_YSF_TX_DG_ID"), Some("01"));
        assert_eq!(exported.get("APP_DHRL_YSF_RX_DG_ID"), Some("99"));
        assert_eq!(exported.get("PROP_MODE"), Some("RPT"));
        assert_eq!(exported.get("APP_VENDOR_YSF"), Some("opaque"));
        assert_eq!(record_to_domain(&exported).unwrap(), imported);
    }

    #[test]
    fn rejects_duplicate_known_ysf_fields_but_preserves_duplicate_unknowns() {
        let duplicate = parse(
            "<CALL:6>PY2YSF<QSO_DATE:8>20260815<TIME_ON:6>130000<FREQ:7>145.562\
             <MODE:4>C4FM<APP_DHRL_YSF_ROOM:3>one<APP_DHRL_YSF_ROOM:3>two<EOR>",
        )
        .unwrap();
        assert!(record_to_domain(&duplicate.records[0])
            .unwrap_err()
            .to_string()
            .contains("duplicate ADIF field APP_DHRL_YSF_ROOM"));

        let unknowns = parse(include_str!(
            "../../tests/fixtures/adif/valid/ysf-private-or-unknown.adi"
        ))
        .unwrap();
        assert_eq!(
            record_to_domain(&unknowns.records[0])
                .unwrap()
                .extra_fields
                .len(),
            2
        );
    }

    #[test]
    fn canonicalizes_ysf_and_dstar_mode_aliases_on_import() {
        // Finding 10: MODE:YSF / MODE:D-STAR from other loggers must land
        // in the specialized metadata, not generic + APP_DHRL_* extras.
        let ysf = parse(
            "<CALL:6>PY2YSF<QSO_DATE:8>20231114<TIME_ON:6>221320<FREQ:7>145.562             <MODE:3>YSF<APP_DHRL_YSF_ROOM:4>room<EOR>",
        )
        .unwrap();
        let imported = record_to_domain(&ysf.records[0]).unwrap();
        assert_eq!(imported.qso.mode, "C4FM");
        assert!(matches!(
            imported.mode_metadata,
            ImportedModeMetadata::Ysf(_)
        ));
        assert!(imported.extra_fields.is_empty());

        let dstar = parse(
            "<CALL:6>PY2DST<QSO_DATE:8>20231114<TIME_ON:6>221320<FREQ:7>145.670             <MODE:6>D-STAR<APP_DHRL_DSTAR_REFLECTOR:6>REF001<EOR>",
        )
        .unwrap();
        let imported = record_to_domain(&dstar.records[0]).unwrap();
        assert_eq!(imported.qso.mode, "DSTAR");
        assert!(matches!(
            imported.mode_metadata,
            ImportedModeMetadata::Dstar(_)
        ));
        assert!(imported.extra_fields.is_empty());
    }

    #[test]
    fn accepts_band_without_freq_and_validates_band_against_freq() {
        let band_only = parse(
            "<CALL:6>PY2ABC<QSO_DATE:8>20231114<TIME_ON:6>221320<BAND:3>20m             <MODE:3>SSB<EOR>",
        )
        .unwrap();
        let imported = record_to_domain(&band_only.records[0]).unwrap();
        assert_eq!(imported.qso.frequency_hz, 14_000_000);
        assert_eq!(imported.qso.band.as_deref(), Some("20m"));

        // Unknown band, and a band contradicting FREQ, both reject.
        for input in [
            "<CALL:6>PY2ABC<QSO_DATE:8>20231114<TIME_ON:6>221320<BAND:6>banana<MODE:3>SSB<EOR>",
            "<CALL:6>PY2ABC<QSO_DATE:8>20231114<TIME_ON:6>221320<FREQ:6>14.074<BAND:3>40m<MODE:3>FT8<EOR>",
            "<CALL:6>PY2ABC<QSO_DATE:8>20231114<TIME_ON:6>221320<MODE:3>SSB<EOR>",
        ] {
            let document = parse(input).unwrap();
            assert!(record_to_domain(&document.records[0]).is_err(), "{input}");
        }
    }

    #[test]
    fn accepts_decimal_tx_pwr() {
        let document = parse(
            "<CALL:6>PY2ABC<QSO_DATE:8>20231114<TIME_ON:6>221320<FREQ:6>14.074             <MODE:3>FT8<TX_PWR:4>25.5<EOR>",
        )
        .unwrap();
        let imported = record_to_domain(&document.records[0]).unwrap();
        let ImportedModeMetadata::Ft8(metadata) = imported.mode_metadata else {
            panic!("expected FT8 metadata");
        };
        assert_eq!(metadata.power_watts, Some(26));
    }

    #[test]
    fn round_trips_generic_submode_and_qso_end() {
        let document = parse(
            "<CALL:6>PY2ABC<QSO_DATE:8>20231114<TIME_ON:6>221320             <QSO_DATE_OFF:8>20231114<TIME_OFF:6>223000<FREQ:6>14.200             <MODE:3>SSB<SUBMODE:3>USB<EOR>",
        )
        .unwrap();
        let imported = record_to_domain(&document.records[0]).unwrap();
        assert_eq!(imported.qso.submode.as_deref(), Some("USB"));
        assert_eq!(
            imported.qso.datetime_end_utc,
            Some(imported.qso.datetime_start_utc + 1000)
        );
        assert!(imported.extra_fields.is_empty());

        let exported = domain_to_record(&imported).unwrap();
        assert_eq!(exported.get("SUBMODE"), Some("USB"));
        assert_eq!(exported.get("QSO_DATE_OFF"), Some("20231114"));
        assert_eq!(exported.get("TIME_OFF"), Some("223000"));
        assert_eq!(record_to_domain(&exported).unwrap(), imported);
    }

    #[test]
    fn time_off_without_date_crosses_midnight() {
        let document = parse(
            "<CALL:6>PY2ABC<QSO_DATE:8>20231114<TIME_ON:6>235500<FREQ:6>14.200             <MODE:3>SSB<TIME_OFF:6>000500<EOR>",
        )
        .unwrap();
        let imported = record_to_domain(&document.records[0]).unwrap();
        assert_eq!(
            imported.qso.datetime_end_utc,
            Some(imported.qso.datetime_start_utc + 600)
        );
    }

    #[test]
    fn rejects_signed_frequency_and_absurd_dates() {
        for freq in ["14.-1", "+14", "14.", ".074", "-14.074"] {
            let input = format!(
                "<CALL:6>PY2ABC<QSO_DATE:8>20231114<TIME_ON:6>221320                 <FREQ:{}>{freq}<MODE:3>FT8<EOR>",
                freq.len()
            );
            let document = parse(&input).unwrap();
            assert!(record_to_domain(&document.records[0]).is_err(), "{freq}");
        }
        for date in ["00010101", "18991231", "99991231"] {
            let input = format!(
                "<CALL:6>PY2ABC<QSO_DATE:8>{date}<TIME_ON:6>221320                 <FREQ:6>14.074<MODE:3>FT8<EOR>"
            );
            let document = parse(&input).unwrap();
            assert!(record_to_domain(&document.records[0]).is_err(), "{date}");
        }
    }

    #[test]
    fn rejects_missing_and_invalid_required_fields() {
        let missing = parse("<CALL:6>PU2XYZ<EOR>").unwrap();
        assert!(record_to_domain(&missing.records[0])
            .unwrap_err()
            .message
            .contains("MODE"));

        let invalid =
            parse("<CALL:6>PU2XYZ<MODE:3>FT8<QSO_DATE:8>20231340<TIME_ON:4>2500<FREQ:4>zero<EOR>")
                .unwrap();
        assert!(record_to_domain(&invalid.records[0]).is_err());
    }
}
