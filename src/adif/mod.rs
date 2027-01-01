mod converter;
mod exporter;
mod parser;

pub use converter::{
    domain_to_record, record_to_domain, AdifConversionError, ImportedModeMetadata, ImportedQso,
};
pub use exporter::{
    export, export_with_report, ExportOutcome, SkippedExportField, SkippedExportRecord,
};
pub use parser::{
    parse, parse_bytes, AdifDocument, AdifEncoding, AdifError, AdifField, AdifRecord, ParsedAdif,
    MAX_ADIF_FIELDS_PER_RECORD, MAX_ADIF_FIELD_VALUE_BYTES, MAX_ADIF_INPUT_BYTES, MAX_ADIF_RECORDS,
};
