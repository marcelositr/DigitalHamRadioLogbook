use std::error::Error;
use std::fmt::{Display, Formatter};

/// Hard ceiling for one ADIF import, checked against file metadata before
/// the contents are read (finding 3). 64 MiB holds far more than the
/// 200k-record cap below for any realistic logger output.
pub const MAX_ADIF_INPUT_BYTES: usize = 64 * 1024 * 1024;
/// Maximum number of QSO records accepted in one document.
pub const MAX_ADIF_RECORDS: usize = 200_000;
/// Maximum number of fields in one record (or in the header).
pub const MAX_ADIF_FIELDS_PER_RECORD: usize = 512;
/// Maximum byte length of a single field value.
pub const MAX_ADIF_FIELD_VALUE_BYTES: usize = 1024 * 1024;
/// Maximum byte length of a field name.
pub const MAX_ADIF_FIELD_NAME_BYTES: usize = 128;
/// Maximum byte length of a data-type token.
pub const MAX_ADIF_DATA_TYPE_BYTES: usize = 16;
/// Maximum byte length of the free-text preamble before the first tag.
const MAX_ADIF_PREAMBLE_BYTES: usize = 64 * 1024;
/// Longest legal tag descriptor (`<NAME:length:type>` without the brackets).
const MAX_ADIF_TAG_BYTES: usize = MAX_ADIF_FIELD_NAME_BYTES + 32;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdifDocument {
    pub header: Option<AdifRecord>,
    pub records: Vec<AdifRecord>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdifRecord {
    pub fields: Vec<AdifField>,
}

impl AdifRecord {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|field| field.name.eq_ignore_ascii_case(name))
            .map(|field| field.value.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdifField {
    pub name: String,
    pub value: String,
    pub data_type: Option<String>,
}

/// Encoding a byte stream was detected as by [`parse_bytes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdifEncoding {
    Utf8,
    /// Not valid UTF-8: transcoded as Windows-1252 (a Latin-1 superset for
    /// printable characters), as written by older loggers.
    Latin1Windows1252,
    Utf16Le,
    Utf16Be,
}

impl AdifEncoding {
    pub fn label(self) -> &'static str {
        match self {
            AdifEncoding::Utf8 => "UTF-8",
            AdifEncoding::Latin1Windows1252 => "Latin-1/Windows-1252",
            AdifEncoding::Utf16Le => "UTF-16LE",
            AdifEncoding::Utf16Be => "UTF-16BE",
        }
    }
}

/// Result of [`parse_bytes`]: the document plus every non-fatal problem the
/// user should be told about (transcoding, recovered length semantics, an
/// empty/header-only file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAdif {
    pub document: AdifDocument,
    pub encoding: AdifEncoding,
    pub warnings: Vec<String>,
}

/// Whether a declared field length counts UTF-8 bytes or characters.
///
/// ADIF lengths are byte counts in a UTF-8 file, and that is the primary
/// interpretation. Files transcoded from Latin-1/UTF-16, and some loggers
/// that count characters for non-ASCII values, need the character
/// interpretation; [`parse_bytes`] recovers with it and reports a warning
/// instead of failing the whole import (finding 11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LengthMode {
    Bytes,
    Chars,
}

/// Parse an ADIF document already decoded as UTF-8 text.
///
/// Declared field lengths count UTF-8 bytes. Use [`parse_bytes`] for files:
/// it detects/transcodes Latin-1 and UTF-16, recovers character-counted
/// lengths, and surfaces warnings. Both entry points enforce the import
/// ceilings (input bytes, records, fields per record, value length) and
/// reject control characters and out-of-charset field names/types.
pub fn parse(input: &str) -> Result<AdifDocument, AdifError> {
    parse_with_length_mode(input, LengthMode::Bytes)
}

/// Parse raw ADIF file bytes, detecting the encoding.
///
/// UTF-16 (BOM, or a NUL pattern typical of ASCII tags) and
/// Latin-1/Windows-1252 input is transcoded to UTF-8 with a warning. If
/// the primary length interpretation fails, the other one is tried as a
/// per-document recovery and also reported as a warning.
pub fn parse_bytes(bytes: &[u8]) -> Result<ParsedAdif, AdifError> {
    if bytes.len() > MAX_ADIF_INPUT_BYTES {
        return Err(AdifError::new(
            0,
            format!(
                "ADIF input is {} bytes, over the {} MiB import limit",
                bytes.len(),
                MAX_ADIF_INPUT_BYTES / (1024 * 1024)
            ),
        ));
    }

    let (text, encoding) = decode_adif_bytes(bytes)?;
    let mut warnings = Vec::new();
    if encoding != AdifEncoding::Utf8 {
        warnings.push(format!(
            "file was {} and was transcoded to UTF-8",
            encoding.label()
        ));
    }

    // Transcoded text was counted in source characters; native UTF-8 is
    // counted in bytes. Try the expected interpretation first, then the
    // other one as recovery.
    let (primary, fallback) = match encoding {
        AdifEncoding::Utf8 => (LengthMode::Bytes, LengthMode::Chars),
        _ => (LengthMode::Chars, LengthMode::Bytes),
    };
    let document = match parse_with_length_mode(&text, primary) {
        Ok(document) => document,
        Err(primary_error) => match parse_with_length_mode(&text, fallback) {
            Ok(document) => {
                warnings.push(
                    "field lengths were interpreted as character counts instead of \
                     byte counts, as written by the exporting logger"
                        .to_owned(),
                );
                document
            }
            Err(_) => return Err(primary_error),
        },
    };

    if document.records.is_empty() {
        warnings
            .push("ADIF document contains no QSO records (empty or header-only file)".to_owned());
    }
    Ok(ParsedAdif {
        document,
        encoding,
        warnings,
    })
}

fn decode_adif_bytes(bytes: &[u8]) -> Result<(String, AdifEncoding), AdifError> {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return Ok((decode_utf16(rest, true)?, AdifEncoding::Utf16Le));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return Ok((decode_utf16(rest, false)?, AdifEncoding::Utf16Be));
    }
    if let Some(encoding) = detect_utf16_without_bom(bytes) {
        let little_endian = encoding == AdifEncoding::Utf16Le;
        return Ok((decode_utf16(bytes, little_endian)?, encoding));
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok((text.to_owned(), AdifEncoding::Utf8)),
        Err(_) => Ok((
            bytes.iter().map(|&byte| windows_1252_char(byte)).collect(),
            AdifEncoding::Latin1Windows1252,
        )),
    }
}

/// ASCII ADIF tags in UTF-16 leave a NUL in every second byte; that pattern
/// is unambiguous enough to detect BOM-less UTF-16 from older loggers.
fn detect_utf16_without_bom(bytes: &[u8]) -> Option<AdifEncoding> {
    let sample = &bytes[..bytes.len().min(4096)];
    if sample.len() < 4 {
        return None;
    }
    let pairs = sample.len() / 2;
    let zero_even = sample.iter().step_by(2).filter(|&&b| b == 0).count();
    let zero_odd = sample
        .iter()
        .skip(1)
        .step_by(2)
        .filter(|&&b| b == 0)
        .count();
    if zero_odd > pairs / 4 && zero_even < pairs / 16 {
        Some(AdifEncoding::Utf16Le)
    } else if zero_even > pairs / 4 && zero_odd < pairs / 16 {
        Some(AdifEncoding::Utf16Be)
    } else {
        None
    }
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> Result<String, AdifError> {
    if !bytes.len().is_multiple_of(2) {
        return Err(AdifError::new(
            bytes.len() - 1,
            "UTF-16 ADIF input has an odd byte count",
        ));
    }
    let units = bytes.as_chunks::<2>().0.iter().map(|pair| {
        if little_endian {
            u16::from_le_bytes([pair[0], pair[1]])
        } else {
            u16::from_be_bytes([pair[0], pair[1]])
        }
    });
    char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .map_err(|_| AdifError::new(0, "UTF-16 ADIF input contains an unpaired surrogate"))
}

/// Windows-1252 mapping: identity outside 0x80..=0x9F, printable punctuation
/// inside it (Latin-1 would give C1 controls, which the parser rejects).
/// The five undefined bytes become U+FFFD.
fn windows_1252_char(byte: u8) -> char {
    match byte {
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        0x81 | 0x8D | 0x8F | 0x90 | 0x9D => '\u{FFFD}',
        _ => byte as char,
    }
}

/// Field names are an ASCII token: alphanumerics plus `_`, `.` and `-`
/// (the latter two for vendor extensions such as `APP.Custom-Field`).
/// Anything else — controls, `=`, whitespace, structural `<`/`>`/`:` — is
/// rejected on import and skipped on export (findings 24/25).
pub(crate) fn is_valid_field_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_ADIF_FIELD_NAME_BYTES
        && name
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

/// Data types are a short ASCII alphanumeric token (`S`, `N`, `X9`, ...).
pub(crate) fn is_valid_data_type(data_type: &str) -> bool {
    !data_type.is_empty()
        && data_type.len() <= MAX_ADIF_DATA_TYPE_BYTES
        && data_type.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// Control characters other than tab/CR/LF (which legitimately occur in
/// notes) never belong in a field value, preamble or exported document.
pub(crate) fn contains_forbidden_control(text: &str) -> bool {
    text.chars()
        .any(|character| character.is_control() && !matches!(character, '\t' | '\r' | '\n'))
}

fn parse_with_length_mode(input: &str, length_mode: LengthMode) -> Result<AdifDocument, AdifError> {
    if input.len() > MAX_ADIF_INPUT_BYTES {
        return Err(AdifError::new(
            0,
            format!(
                "ADIF input is {} bytes, over the {} MiB import limit",
                input.len(),
                MAX_ADIF_INPUT_BYTES / (1024 * 1024)
            ),
        ));
    }
    let content = input.strip_prefix('\u{feff}').unwrap_or(input);
    if !content.trim().is_empty() && !content.contains('<') {
        return Err(AdifError::new(
            input.len() - content.len(),
            "non-empty ADIF input contains no field tags",
        ));
    }

    let mut parser = Parser::new(input, length_mode)?;
    let mut document = AdifDocument::default();
    let mut current = AdifRecord::default();
    let mut saw_end_of_header = false;
    let mut saw_record = false;

    while let Some(token) = parser.next_token()? {
        match token {
            Token::Field(field) => {
                if current.fields.len() >= MAX_ADIF_FIELDS_PER_RECORD {
                    return Err(parser.error(format!(
                        "ADIF record exceeds the limit of {MAX_ADIF_FIELDS_PER_RECORD} fields"
                    )));
                }
                current.fields.push(field);
            }
            Token::EndOfHeader => {
                if saw_record {
                    return Err(parser.error("<EOH> marker cannot appear after ADIF records"));
                }
                if saw_end_of_header {
                    return Err(parser.error("duplicate <EOH> marker"));
                }
                validate_header(&current, parser.position)?;
                document.header = Some(std::mem::take(&mut current));
                saw_end_of_header = true;
            }
            Token::EndOfRecord => {
                if current.fields.is_empty() {
                    return Err(parser.error("empty ADIF record"));
                }
                if document.records.len() >= MAX_ADIF_RECORDS {
                    return Err(parser.error(format!(
                        "ADIF document exceeds the limit of {MAX_ADIF_RECORDS} QSO records \
                         per import; split the file and import it in parts"
                    )));
                }
                document.records.push(std::mem::take(&mut current));
                saw_record = true;
            }
        }
    }

    if !current.fields.is_empty() {
        return Err(parser.error("ADIF record is missing <EOR>"));
    }
    Ok(document)
}

/// `ADIF_VER`, when present, must be a well-formed version this build
/// understands (ADIF 1.x–3.x); a future major version is refused loudly
/// instead of being silently misread (finding 24).
fn validate_header(header: &AdifRecord, position: usize) -> Result<(), AdifError> {
    let mut versions = header
        .fields
        .iter()
        .filter(|field| field.name.eq_ignore_ascii_case("ADIF_VER"));
    let Some(version) = versions.next() else {
        return Ok(());
    };
    if versions.next().is_some() {
        return Err(AdifError::new(
            position,
            "ADIF header contains duplicate ADIF_VER fields",
        ));
    }
    let value = version.value.trim();
    let mut parts = value.split('.');
    let major = parts.next().and_then(parse_version_part);
    let minor = parts.next().and_then(parse_version_part);
    let patch_ok = match parts.next() {
        Some(part) => parse_version_part(part).is_some(),
        None => true,
    };
    if parts.next().is_some() || !patch_ok {
        return Err(AdifError::new(
            position,
            format!("malformed ADIF_VER {value:?} in header"),
        ));
    }
    match (major, minor) {
        (Some(major), Some(_)) if (1..=3).contains(&major) => Ok(()),
        (Some(_), Some(_)) => Err(AdifError::new(
            position,
            format!(
                "unsupported ADIF_VER {value}: this version reads ADIF up to 3.x; \
                 export as ADIF 3.x from the other logger"
            ),
        )),
        _ => Err(AdifError::new(
            position,
            format!("malformed ADIF_VER {value:?} in header"),
        )),
    }
}

fn parse_version_part(part: &str) -> Option<u32> {
    if part.is_empty() || part.len() > 4 || !part.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

struct Parser<'a> {
    input: &'a str,
    position: usize,
    length_mode: LengthMode,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str, length_mode: LengthMode) -> Result<Self, AdifError> {
        let start = if input.starts_with('\u{feff}') {
            '\u{feff}'.len_utf8()
        } else {
            0
        };
        let first_tag = input[start..]
            .find('<')
            .map_or(input.len(), |position| start + position);
        // The preamble is free text ("Generated by ..."), not a place to
        // smuggle binary junk past the parser (finding 24).
        let preamble = &input[start..first_tag];
        if preamble.len() > MAX_ADIF_PREAMBLE_BYTES {
            return Err(AdifError::new(
                start,
                format!("ADIF preamble exceeds the limit of {MAX_ADIF_PREAMBLE_BYTES} bytes"),
            ));
        }
        if contains_forbidden_control(preamble) {
            return Err(AdifError::new(
                start,
                "ADIF preamble contains control characters; the file does not look like ADIF text",
            ));
        }
        Ok(Self {
            input,
            position: first_tag,
            length_mode,
        })
    }

    fn next_token(&mut self) -> Result<Option<Token>, AdifError> {
        self.skip_whitespace();
        if self.position == self.input.len() {
            return Ok(None);
        }
        if self.current_byte() != Some(b'<') {
            return Err(self.error("expected an ADIF field tag"));
        }

        let tag_start = self.position;
        let scan_end = (self.position + MAX_ADIF_TAG_BYTES).min(self.input.len());
        // Byte search: scan_end may fall inside a multibyte character of a
        // following value, where a &str slice would panic.
        let relative_end = self.input.as_bytes()[self.position..scan_end]
            .iter()
            .position(|&byte| byte == b'>')
            .ok_or_else(|| self.error("unterminated or oversized ADIF field tag"))?;
        let tag_end = self.position + relative_end;
        let descriptor = &self.input[self.position + 1..tag_end];
        self.position = tag_end + 1;

        if descriptor.eq_ignore_ascii_case("EOH") {
            return Ok(Some(Token::EndOfHeader));
        }
        if descriptor.eq_ignore_ascii_case("EOR") {
            return Ok(Some(Token::EndOfRecord));
        }

        let mut parts = descriptor.splitn(3, ':');
        let name = parts.next().unwrap_or_default();
        let length_text = parts
            .next()
            .ok_or_else(|| AdifError::new(tag_start, "field tag must contain a value length"))?;
        let data_type = parts.next();
        if !is_valid_field_name(name) {
            return Err(AdifError::new(
                tag_start,
                "field name is empty, too long, or contains characters outside \
                 ASCII letters, digits, '_', '.' and '-'",
            ));
        }
        if let Some(data_type) = data_type {
            if !is_valid_data_type(data_type) {
                return Err(AdifError::new(tag_start, "invalid field data type"));
            }
        }
        if length_text.is_empty() || !length_text.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(AdifError::new(
                tag_start,
                "field length must be a non-negative integer",
            ));
        }
        let length = length_text
            .parse::<usize>()
            .map_err(|_| AdifError::new(tag_start, "field length is too large"))?;
        if length > MAX_ADIF_FIELD_VALUE_BYTES {
            return Err(AdifError::new(
                tag_start,
                format!(
                    "field value length {length} exceeds the limit of \
                     {MAX_ADIF_FIELD_VALUE_BYTES} bytes"
                ),
            ));
        }
        let value_end = match self.length_mode {
            LengthMode::Bytes => {
                let end = self
                    .position
                    .checked_add(length)
                    .ok_or_else(|| AdifError::new(tag_start, "field length is too large"))?;
                if end > self.input.len() || !self.input.is_char_boundary(end) {
                    return Err(AdifError::new(
                        tag_start,
                        "field value is shorter than its declared length",
                    ));
                }
                end
            }
            LengthMode::Chars => {
                let mut end = self.position;
                let mut chars = self.input[self.position..].char_indices();
                for _ in 0..length {
                    match chars.next() {
                        Some((offset, character)) => {
                            end = self.position + offset + character.len_utf8();
                        }
                        None => {
                            return Err(AdifError::new(
                                tag_start,
                                "field value is shorter than its declared length",
                            ));
                        }
                    }
                }
                if end - self.position > MAX_ADIF_FIELD_VALUE_BYTES {
                    return Err(AdifError::new(
                        tag_start,
                        format!(
                            "field value exceeds the limit of \
                             {MAX_ADIF_FIELD_VALUE_BYTES} bytes"
                        ),
                    ));
                }
                end
            }
        };
        let value = &self.input[self.position..value_end];
        if contains_forbidden_control(value) {
            return Err(AdifError::new(
                tag_start,
                "field value contains control characters",
            ));
        }
        let value = value.to_owned();
        self.position = value_end;

        Ok(Some(Token::Field(AdifField {
            name: name.to_ascii_uppercase(),
            value,
            data_type: data_type.map(|value| value.to_ascii_uppercase()),
        })))
    }

    fn skip_whitespace(&mut self) {
        while let Some(character) = self.input[self.position..].chars().next() {
            if !character.is_whitespace() {
                break;
            }
            self.position += character.len_utf8();
        }
    }

    fn current_byte(&self) -> Option<u8> {
        self.input.as_bytes().get(self.position).copied()
    }

    fn error(&self, message: impl Into<String>) -> AdifError {
        AdifError::new(self.position, message)
    }
}

enum Token {
    Field(AdifField),
    EndOfHeader,
    EndOfRecord,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdifError {
    pub position: usize,
    pub message: String,
}

impl AdifError {
    fn new(position: usize, message: impl Into<String>) -> Self {
        Self {
            position,
            message: message.into(),
        }
    }
}

impl Display for AdifError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "ADIF error at byte {}: {}",
            self.position, self.message
        )
    }
}

impl Error for AdifError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_empty_whitespace_and_header_only_documents_without_records() {
        for input in [
            "",
            "  \n\t",
            "\u{feff}",
            "\u{feff} \r\n",
            "<ADIF_VER:5>3.1.4<EOH>",
        ] {
            let document = parse(input).unwrap();
            assert!(document.records.is_empty());
        }
    }

    #[test]
    fn rejects_truncated_tags_values_and_utf8_byte_boundaries() {
        for input in [
            "<CALL:6",
            "<CALL:6>PU2",
            "<NAME:3>João<EOR>",
            "<CALL:999999999999999999999999>PU2XYZ<EOR>",
        ] {
            assert!(parse(input).is_err(), "input should be rejected: {input}");
        }
    }

    #[test]
    fn parses_header_and_multiple_records_case_insensitively() {
        let document = parse(
            "Generated by test\n<ADIF_VER:5>3.1.4<EOH>\n\
             <CALL:6>PU2XYZ<MODE:3>DMR<EOR>\n\
             <call:6>PY2ABC<mode:3>FT8<eor>",
        )
        .unwrap();

        assert_eq!(document.header.unwrap().get("adif_ver"), Some("3.1.4"));
        assert_eq!(document.records.len(), 2);
        assert_eq!(document.records[0].get("CALL"), Some("PU2XYZ"));
        assert_eq!(document.records[1].get("MODE"), Some("FT8"));
    }

    #[test]
    fn preserves_unknown_fields_and_data_types() {
        let document = parse("<CALL:6:S>PU2XYZ<APP_DIGITAL_ROUTE:8:S>TG 724 X<EOR>").unwrap();
        let record = &document.records[0];

        assert_eq!(record.fields[0].data_type.as_deref(), Some("S"));
        assert_eq!(record.get("APP_DIGITAL_ROUTE"), Some("TG 724 X"));
    }

    #[test]
    fn accepts_utf8_values_using_adif_byte_lengths() {
        let document = parse("<NAME:5>João<EOR>").unwrap();
        assert_eq!(document.records[0].get("NAME"), Some("João"));
    }

    #[test]
    fn accepts_bom_preamble_and_crlf_without_changing_byte_lengths() {
        let document = parse("\u{feff}Generated by test\r\n<NAME:5>João<EOR>\r\n").unwrap();
        assert_eq!(document.records[0].get("NAME"), Some("João"));
    }

    #[test]
    fn rejects_non_empty_input_without_any_tag() {
        let error = parse("Generated by test\r\n").unwrap_err();
        assert!(error.message.contains("no field tags"));
    }

    #[test]
    fn distinguishes_duplicate_eoh_from_eoh_after_records() {
        let duplicate = parse("<EOH><EOH>").unwrap_err();
        assert!(duplicate.message.contains("duplicate"));

        let after_record = parse("<CALL:6>PU2XYZ<EOR><EOH>").unwrap_err();
        assert!(after_record.message.contains("after ADIF records"));
        assert!(!after_record.message.contains("duplicate"));
    }

    #[test]
    fn validates_names_and_data_types_without_rejecting_extensions() {
        let document = parse("<APP.Custom-Field_2:1:X9>v<EOR>").unwrap();
        assert_eq!(document.records[0].get("APP.Custom-Field_2"), Some("v"));
        assert_eq!(
            document.records[0].fields[0].data_type.as_deref(),
            Some("X9")
        );

        for input in [
            "<BAD NAME:1>S>x<EOR>",
            "< BAD:1>S>x<EOR>",
            "<NAME:1:>x<EOR>",
            "<NAME:1:X Y>x<EOR>",
            "<NAME:1:X:Y>x<EOR>",
            "<NAME:1:X<Y>x<EOR>",
        ] {
            assert!(parse(input).is_err(), "input should be rejected: {input}");
        }
    }

    #[test]
    fn reports_malformed_tags_and_missing_record_end() {
        let malformed = parse("<CALL:X>PU2XYZ<EOR>").unwrap_err();
        assert!(malformed.message.contains("length"));

        let short = parse("<CALL:30>PU2XYZ<EOR>").unwrap_err();
        assert!(short.message.contains("shorter"));

        let missing_eor = parse("<CALL:6>PU2XYZ").unwrap_err();
        assert!(missing_eor.message.contains("<EOR>"));
    }

    #[test]
    fn tag_scan_never_splits_a_multibyte_character() {
        // The bounded tag scan ends inside the value's multibyte run; it
        // must search bytes, not slice the &str at that offset.
        let value = "ã".repeat(100);
        let input = format!("<NAME:{}>{value}<EOR>", value.len());
        let document = parse(&input).unwrap();
        assert_eq!(document.records[0].get("NAME"), Some(value.as_str()));
    }

    #[test]
    fn rejects_control_and_equals_in_names_types_values_and_preamble() {
        for input in [
            "<BAD=NAME:1>x<EOR>",
            "<NA\u{0}ME:1>x<EOR>",
            "<NAME:1:S\u{7}>x<EOR>",
            "<NAME:3>a\u{0}b<EOR>",
            "<NAME:2>a\u{1b}<EOR>",
            "\u{0}\u{1}binary junk<CALL:6>PU2XYZ<EOR>",
        ] {
            assert!(parse(input).is_err(), "input should be rejected: {input:?}");
        }
        // Tab/newline inside a value (notes) stay legal.
        let document = parse("<NOTES:5>a\tb\nc<EOR>").unwrap();
        assert_eq!(document.records[0].get("NOTES"), Some("a\tb\nc"));
    }

    #[test]
    fn rejects_signed_or_spaced_lengths() {
        for input in [
            "<CALL:+6>PU2XYZ<EOR>",
            "<CALL: 6>PU2XYZ<EOR>",
            "<CALL:-1>x<EOR>",
        ] {
            assert!(parse(input).is_err(), "input should be rejected: {input}");
        }
    }

    #[test]
    fn checks_adif_version_in_header() {
        for ok in [
            "<ADIF_VER:5>3.1.4<EOH>",
            "<ADIF_VER:3>3.1<EOH>",
            "<ADIF_VER:5>2.2.7<EOH>",
        ] {
            assert!(parse(ok).is_ok(), "input should be accepted: {ok}");
        }
        let future = parse("<ADIF_VER:5>4.0.0<EOH><CALL:6>PU2XYZ<EOR>").unwrap_err();
        assert!(future.message.contains("unsupported ADIF_VER"), "{future}");
        for bad in [
            "<ADIF_VER:4>junk<EOH>",
            "<ADIF_VER:1>3<EOH>",
            "<ADIF_VER:7>3.1.4.5<EOH>",
            "<ADIF_VER:5>3.1.4<ADIF_VER:5>3.1.4<EOH>",
        ] {
            assert!(parse(bad).is_err(), "input should be rejected: {bad}");
        }
    }

    #[test]
    fn enforces_record_field_and_value_caps() {
        let too_many_records = "<ID:1>1<EOR>".repeat(MAX_ADIF_RECORDS + 1);
        let error = parse(&too_many_records).unwrap_err();
        assert!(error.message.contains("records"), "{error}");

        let mut too_many_fields = String::new();
        for index in 0..=MAX_ADIF_FIELDS_PER_RECORD {
            too_many_fields.push_str(&format!("<F{index}:1>x"));
        }
        too_many_fields.push_str("<EOR>");
        let error = parse(&too_many_fields).unwrap_err();
        assert!(error.message.contains("fields"), "{error}");

        let oversized_value = format!("<NOTES:{}>{}<EOR>", MAX_ADIF_FIELD_VALUE_BYTES + 1, "x");
        let error = parse(&oversized_value).unwrap_err();
        assert!(error.message.contains("limit"), "{error}");
    }

    #[test]
    fn parse_bytes_transcodes_latin1_with_warning() {
        // "João" in Latin-1: 4 source bytes, declared length 4.
        let bytes = b"<CALL:6>PY2ABC<NAME:4>Jo\xe3o<COMMENT:5>\x93Ol\xe1\x94<EOR>";
        let parsed = parse_bytes(bytes).unwrap();
        assert_eq!(parsed.encoding, AdifEncoding::Latin1Windows1252);
        assert_eq!(parsed.document.records[0].get("NAME"), Some("João"));
        // Windows-1252 smart quotes, not C1 controls.
        assert_eq!(
            parsed.document.records[0].get("COMMENT"),
            Some("\u{201C}Olá\u{201D}")
        );
        assert!(parsed.warnings.iter().any(|w| w.contains("transcoded")));
    }

    #[test]
    fn parse_bytes_transcodes_utf16_with_and_without_bom() {
        let text = "<CALL:6>PY2ABC<NAME:4>João<EOR>";
        for (bom, little_endian, encoding) in [
            (vec![0xFF, 0xFE], true, AdifEncoding::Utf16Le),
            (vec![0xFE, 0xFF], false, AdifEncoding::Utf16Be),
            (Vec::new(), true, AdifEncoding::Utf16Le),
            (Vec::new(), false, AdifEncoding::Utf16Be),
        ] {
            let mut bytes = bom;
            for unit in text.encode_utf16() {
                bytes.extend_from_slice(&if little_endian {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                });
            }
            let parsed = parse_bytes(&bytes).unwrap();
            assert_eq!(parsed.encoding, encoding);
            assert_eq!(parsed.document.records[0].get("NAME"), Some("João"));
            assert!(parsed.warnings.iter().any(|w| w.contains("transcoded")));
        }
    }

    #[test]
    fn parse_bytes_recovers_character_counted_utf8_lengths() {
        // Logger counted characters: "João" declared as 4, not 5 bytes.
        let parsed = parse_bytes("<NAME:4>João<EOR>".as_bytes()).unwrap();
        assert_eq!(parsed.document.records[0].get("NAME"), Some("João"));
        assert!(
            parsed
                .warnings
                .iter()
                .any(|w| w.contains("character counts")),
            "{:?}",
            parsed.warnings
        );
        // The strict text entry point keeps byte semantics.
        assert!(parse("<NAME:4>João<EOR>").is_err());
    }

    #[test]
    fn parse_bytes_signals_empty_and_rejects_oversized_input() {
        for bytes in [&b""[..], b"  \n", b"<ADIF_VER:5>3.1.4<EOH>"] {
            let parsed = parse_bytes(bytes).unwrap();
            assert!(parsed.document.records.is_empty());
            assert!(
                parsed.warnings.iter().any(|w| w.contains("no QSO records")),
                "{:?}",
                parsed.warnings
            );
        }
        let oversized = vec![b' '; MAX_ADIF_INPUT_BYTES + 1];
        let error = parse_bytes(&oversized).unwrap_err();
        assert!(error.message.contains("import limit"), "{error}");
    }
}
