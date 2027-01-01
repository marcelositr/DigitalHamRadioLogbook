use std::collections::HashSet;

use super::parser::{
    contains_forbidden_control, is_valid_data_type, is_valid_field_name, MAX_ADIF_FIELD_VALUE_BYTES,
};
use super::{AdifDocument, AdifField, AdifRecord};

/// Outcome of [`export_with_report`]: the ADIF text plus everything that
/// had to be skipped to produce a document that re-imports cleanly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportOutcome {
    pub text: String,
    pub exported_records: usize,
    pub skipped_records: Vec<SkippedExportRecord>,
    pub skipped_fields: Vec<SkippedExportField>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedExportRecord {
    /// 1-based position of the record in the source document.
    pub index: usize,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedExportField {
    /// 1-based record position, or `None` for a header field.
    pub record_index: Option<usize>,
    /// Sanitized field name (safe to show in a status line).
    pub field_name: String,
    pub reason: String,
}

/// Serialize a document as ADIF, skipping anything that would inject
/// fields/records or break re-import (finding 25).
///
/// Field names and data types must match the import charset, values must
/// not contain control characters, and a second occurrence of a known
/// field (e.g. an extra field literally named `CALL`) is dropped instead
/// of producing a duplicate the importer rejects. Unknown fields may
/// repeat, as on import. One bad record never aborts the rest; use
/// [`export_with_report`] to tell the user what was skipped.
pub fn export(document: &AdifDocument) -> String {
    export_with_report(document).text
}

pub fn export_with_report(document: &AdifDocument) -> ExportOutcome {
    let mut outcome = ExportOutcome::default();
    if let Some(header) = &document.header {
        let mut header_text = String::new();
        let written = write_record_fields(&mut header_text, header, None, &mut outcome);
        if written > 0 {
            outcome.text.push_str(&header_text);
            outcome.text.push_str("<EOH>\n");
        }
    }
    for (offset, record) in document.records.iter().enumerate() {
        let index = offset + 1;
        if record.fields.is_empty() {
            outcome.skipped_records.push(SkippedExportRecord {
                index,
                reason: "record has no fields".to_owned(),
            });
            continue;
        }
        let mut record_text = String::new();
        let written = write_record_fields(&mut record_text, record, Some(index), &mut outcome);
        if written == 0 {
            outcome.skipped_records.push(SkippedExportRecord {
                index,
                reason: "every field was invalid for ADIF export".to_owned(),
            });
            continue;
        }
        outcome.text.push_str(&record_text);
        outcome.text.push_str("<EOR>\n");
        outcome.exported_records += 1;
    }
    outcome
}

fn write_record_fields(
    output: &mut String,
    record: &AdifRecord,
    record_index: Option<usize>,
    outcome: &mut ExportOutcome,
) -> usize {
    let mut written = 0;
    let mut seen_known: HashSet<String> = HashSet::new();
    for field in &record.fields {
        if let Some(reason) = field_rejection_reason(field) {
            outcome.skipped_fields.push(SkippedExportField {
                record_index,
                field_name: sanitized_field_name(&field.name),
                reason,
            });
            continue;
        }
        let upper_name = field.name.to_ascii_uppercase();
        if is_known_field_name(&upper_name) && !seen_known.insert(upper_name) {
            outcome.skipped_fields.push(SkippedExportField {
                record_index,
                field_name: sanitized_field_name(&field.name),
                reason: "duplicate known field; the first occurrence was exported".to_owned(),
            });
            continue;
        }
        write_field(output, field);
        written += 1;
    }
    written
}

fn field_rejection_reason(field: &AdifField) -> Option<String> {
    if !is_valid_field_name(&field.name) {
        return Some("field name is empty, too long, or outside the ADIF name charset".to_owned());
    }
    if let Some(data_type) = &field.data_type {
        if !is_valid_data_type(data_type) {
            return Some("field data type is outside the ADIF type charset".to_owned());
        }
    }
    if field.value.len() > MAX_ADIF_FIELD_VALUE_BYTES {
        return Some(format!(
            "field value exceeds the {MAX_ADIF_FIELD_VALUE_BYTES}-byte ADIF limit"
        ));
    }
    if contains_forbidden_control(&field.value) {
        return Some("field value contains control characters".to_owned());
    }
    None
}

/// Names the converter treats as known (and rejects duplicated on import),
/// plus this program's own `APP_DHRL_*` metadata. Duplicates of anything
/// else are preserved, matching import behavior for unknown fields.
fn is_known_field_name(upper_name: &str) -> bool {
    upper_name.starts_with("APP_DHRL_")
        || matches!(
            upper_name,
            "ADIF_VER"
                | "PROGRAMID"
                | "PROGRAMVERSION"
                | "CALL"
                | "MODE"
                | "SUBMODE"
                | "QSO_DATE"
                | "QSO_DATE_OFF"
                | "TIME_ON"
                | "TIME_OFF"
                | "FREQ"
                | "FREQ_RX"
                | "BAND"
                | "BAND_RX"
                | "RST_SENT"
                | "RST_RCVD"
                | "GRIDSQUARE"
                | "NAME"
                | "QTH"
                | "COMMENT"
                | "NOTES"
                | "TX_PWR"
                | "SNR"
                | "PROP_MODE"
                | "STATION_CALLSIGN"
                | "SIG"
                | "MY_SIG_INFO"
        )
}

fn sanitized_field_name(name: &str) -> String {
    let sanitized: String = name
        .chars()
        .take(64)
        .map(|character| {
            if character.is_control() || matches!(character, '<' | '>') {
                '?'
            } else {
                character
            }
        })
        .collect();
    if sanitized.is_empty() {
        "(empty)".to_owned()
    } else {
        sanitized
    }
}

fn write_field(output: &mut String, field: &AdifField) {
    output.push('<');
    output.push_str(&field.name.to_ascii_uppercase());
    output.push(':');
    output.push_str(&field.value.len().to_string());
    if let Some(data_type) = &field.data_type {
        output.push(':');
        output.push_str(&data_type.to_ascii_uppercase());
    }
    output.push('>');
    output.push_str(&field.value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adif::parse;

    #[test]
    fn exports_deterministically_in_field_and_record_order() {
        let document = AdifDocument {
            header: Some(AdifRecord {
                fields: vec![field("ADIF_VER", "3.1.4", Some("S"))],
            }),
            records: vec![AdifRecord {
                fields: vec![field("CALL", "PU2XYZ", None), field("MODE", "DMR", None)],
            }],
        };

        assert_eq!(
            export(&document),
            "<ADIF_VER:5:S>3.1.4<EOH>\n<CALL:6>PU2XYZ<MODE:3>DMR<EOR>\n"
        );
    }

    #[test]
    fn round_trip_preserves_unknown_and_utf8_fields() {
        let original = AdifDocument {
            header: None,
            records: vec![AdifRecord {
                fields: vec![
                    field("CALL", "PU2XYZ", None),
                    field("NAME", "João", Some("S")),
                    field("APP_DIGITAL_ROUTE", "Hotspot → TG 724", Some("S")),
                ],
            }],
        };

        let encoded = export(&original);
        let decoded = parse(&encoded).unwrap();
        assert_eq!(decoded, original);
    }

    #[test]
    fn injection_via_field_name_or_type_is_skipped_and_reported() {
        let document = AdifDocument {
            header: None,
            records: vec![AdifRecord {
                fields: vec![
                    field("CALL", "PU2XYZ", None),
                    field("X:1><EOR><CALL:6>INJECT", "v", None),
                    field("BAD=NAME", "v", None),
                    field("APP_OK", "v", Some("S><EOR>")),
                    field("APP_CTRL", "a\u{0}b", None),
                ],
            }],
        };

        let outcome = export_with_report(&document);
        assert_eq!(outcome.exported_records, 1);
        assert_eq!(outcome.skipped_fields.len(), 4);
        assert!(outcome.skipped_records.is_empty());
        assert!(!outcome.text.contains("INJECT"));
        // The result re-imports as exactly the one honest record.
        let reparsed = parse(&outcome.text).unwrap();
        assert_eq!(reparsed.records.len(), 1);
        assert_eq!(reparsed.records[0].get("CALL"), Some("PU2XYZ"));
    }

    #[test]
    fn duplicate_known_field_is_skipped_but_unknown_duplicates_survive() {
        let document = AdifDocument {
            header: None,
            records: vec![AdifRecord {
                fields: vec![
                    field("CALL", "PU2XYZ", None),
                    field("call", "FORGED", None),
                    field("APP_VENDOR_FIELD", "one", None),
                    field("APP_VENDOR_FIELD", "two", None),
                    field("APP_DHRL_TALKGROUP", "724", None),
                    field("APP_DHRL_TALKGROUP", "999", None),
                ],
            }],
        };

        let outcome = export_with_report(&document);
        assert_eq!(outcome.skipped_fields.len(), 2);
        let reparsed = parse(&outcome.text).unwrap();
        let record = &reparsed.records[0];
        assert_eq!(record.get("CALL"), Some("PU2XYZ"));
        assert_eq!(
            record
                .fields
                .iter()
                .filter(|f| f.name == "APP_VENDOR_FIELD")
                .count(),
            2
        );
        assert_eq!(record.get("APP_DHRL_TALKGROUP"), Some("724"));
    }

    #[test]
    fn one_bad_record_does_not_abort_the_export() {
        let document = AdifDocument {
            header: Some(AdifRecord {
                fields: vec![field("BAD NAME", "x", None)],
            }),
            records: vec![
                AdifRecord {
                    fields: vec![field("CALL", "PU2XYZ", None)],
                },
                AdifRecord {
                    fields: vec![field("><EOR>", "x", None)],
                },
                AdifRecord { fields: vec![] },
                AdifRecord {
                    fields: vec![field("CALL", "PY2ABC", None)],
                },
            ],
        };

        let outcome = export_with_report(&document);
        assert_eq!(outcome.exported_records, 2);
        assert_eq!(outcome.skipped_records.len(), 2);
        assert_eq!(outcome.skipped_records[0].index, 2);
        assert_eq!(outcome.skipped_records[1].index, 3);
        // Header had no valid field, so no bare <EOH> is emitted.
        assert!(!outcome.text.contains("<EOH>"));
        let reparsed = parse(&outcome.text).unwrap();
        assert_eq!(reparsed.records.len(), 2);
    }

    fn field(name: &str, value: &str, data_type: Option<&str>) -> AdifField {
        AdifField {
            name: name.into(),
            value: value.into(),
            data_type: data_type.map(str::to_owned),
        }
    }
}
