//! Canonical field validation shared by the editor, ADIF import and every
//! specialized mode metadata type (audit findings 9 and 27).
//!
//! Rules are deliberately boring: bounded length, no control characters
//! (except `\n` inside free-form notes) and a small ASCII charset for
//! identifiers such as callsigns and modes. Free text (name, QTH, notes,
//! network/room names) keeps Unicode so imported logbooks with accented
//! names keep working.

/// Maximum length, in characters, of a callsign (including `/P`-style
/// suffixes and repeater identifiers).
pub const MAX_CALLSIGN_CHARS: usize = 32;
/// Maximum length, in characters, of a mode or submode name.
pub const MAX_MODE_CHARS: usize = 32;
/// Maximum length, in characters, of an RST report.
pub const MAX_RST_CHARS: usize = 16;
/// Maximum length, in characters, of a person name or QTH.
pub const MAX_NAME_QTH_CHARS: usize = 128;
/// Maximum length, in characters, of an open metadata name
/// (network, room, hotspot, source software, ...).
pub const MAX_METADATA_NAME_CHARS: usize = 128;
/// Maximum length, in characters, of routing values (reflector, MYCALL, ...).
pub const MAX_ROUTING_CHARS: usize = 64;
/// Maximum length, in characters, of free-form notes.
pub const MAX_NOTES_CHARS: usize = 10_000;

/// Earliest accepted QSO instant: 1900-01-01T00:00:00Z. Amateur radio did
/// not exist before that; anything older is a typo or a forged record.
pub const MIN_QSO_DATETIME_UTC: i64 = -2_208_988_800;
/// Latest accepted QSO instant: 2100-01-01T00:00:00Z. Future QSOs inside
/// the range are accepted (see [`is_future_datetime`]); the UI/import
/// preview is expected to warn about them instead of rejecting the record.
pub const MAX_QSO_DATETIME_UTC: i64 = 4_102_444_800;
/// A start time this far ahead of `now` still counts as clock skew rather
/// than a future QSO worth warning about.
pub const FUTURE_TOLERANCE_SECONDS: i64 = 24 * 60 * 60;
/// Longest plausible single QSO: seven days.
pub const MAX_QSO_DURATION_SECONDS: i64 = 7 * 24 * 60 * 60;
/// Highest accepted frequency: the top of the ADIF `submm` band
/// (7_500_000 MHz) expressed in Hz.
pub const MAX_FREQUENCY_HZ: i64 = 7_500_000_000_000;

/// Returns `true` when `timestamp` is far enough ahead of `now_utc` that
/// the user should be warned (audit finding 9: warn, do not reject).
pub fn is_future_datetime(timestamp: i64, now_utc: i64) -> bool {
    timestamp > now_utc.saturating_add(FUTURE_TOLERANCE_SECONDS)
}

pub(crate) fn is_valid_qso_datetime(timestamp: i64) -> bool {
    (MIN_QSO_DATETIME_UTC..=MAX_QSO_DATETIME_UTC).contains(&timestamp)
}

pub(crate) fn is_valid_frequency_hz(frequency_hz: i64) -> bool {
    (1..=MAX_FREQUENCY_HZ).contains(&frequency_hz)
}

/// Trims and uppercases a callsign-like identifier, rejecting control
/// characters, ADIF metacharacters (`<`, `>`, ...) and overlong values.
/// Allowed charset: ASCII letters/digits plus `/` and `-` between them.
pub(crate) fn normalize_callsign(value: &str) -> Option<String> {
    normalize_identifier(value, MAX_CALLSIGN_CHARS, b"/-")
}

/// Same contract as [`normalize_callsign`] for mode/submode names, which
/// may also contain `+` (e.g. some digital mode spellings).
pub(crate) fn normalize_mode_name(value: &str) -> Option<String> {
    normalize_identifier(value, MAX_MODE_CHARS, b"/-+")
}

fn normalize_identifier(value: &str, max_chars: usize, separators: &[u8]) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > max_chars {
        return None;
    }
    let bytes = value.as_bytes();
    let valid = bytes
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || separators.contains(byte))
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && bytes.iter().any(u8::is_ascii_alphabetic);
    valid.then(|| value.to_ascii_uppercase())
}

/// Trims free text, rejecting control characters and overlong values.
/// Unicode content is preserved.
pub(crate) fn normalize_free_text(value: &str, max_chars: usize) -> Option<String> {
    if value.chars().any(char::is_control) {
        return None;
    }
    let value = value.trim();
    (value.chars().count() <= max_chars).then(|| value.to_owned())
}

/// Like [`normalize_free_text`], but for optional fields: empty input maps
/// to `Ok(None)`, invalid input to `Err(())`.
pub(crate) fn optional_free_text(value: &str, max_chars: usize) -> Result<Option<String>, ()> {
    let normalized = normalize_free_text(value, max_chars).ok_or(())?;
    Ok((!normalized.is_empty()).then_some(normalized))
}

/// Normalizes notes: CRLF/CR become `\n`, other control characters and
/// overlong values are rejected.
pub(crate) fn normalize_notes(value: &str) -> Option<String> {
    let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
    if normalized
        .chars()
        .any(|character| character.is_control() && character != '\n')
    {
        return None;
    }
    let normalized = normalized.trim();
    (normalized.chars().count() <= MAX_NOTES_CHARS).then(|| normalized.to_owned())
}

/// Validates an RST-style report: short, printable ASCII without spaces or
/// ADIF metacharacters (`599`, `-12`, `+10`, `5NN`).
pub(crate) fn normalize_rst(value: &str) -> Result<Option<String>, ()> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let valid = value.chars().count() <= MAX_RST_CHARS
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.' | b'/'));
    if valid {
        Ok(Some(value.to_ascii_uppercase()))
    } else {
        Err(())
    }
}

/// Parses a bounded unsigned decimal integer written with ASCII digits
/// only (no sign, no spaces inside). Returns `Ok(None)` for empty input.
pub(crate) fn optional_bounded_u32(
    value: &str,
    minimum: u32,
    maximum: u32,
) -> Result<Option<u32>, ()> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(());
    }
    let number: u32 = value.parse().map_err(|_| ())?;
    if !(minimum..=maximum).contains(&number) {
        return Err(());
    }
    Ok(Some(number))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callsign_charset_and_caps() {
        assert_eq!(normalize_callsign(" py2abc/p "), Some("PY2ABC/P".into()));
        assert_eq!(normalize_callsign("PY2ABC-MM"), Some("PY2ABC-MM".into()));
        for invalid in [
            "<EOR>", "PY2 ABC", "PY2\nABC", "/PY2ABC", "PY2ABC/", "12345", "",
        ] {
            assert_eq!(normalize_callsign(invalid), None, "{invalid:?}");
        }
        assert_eq!(normalize_callsign(&"A".repeat(33)), None);
    }

    #[test]
    fn free_text_keeps_unicode_but_rejects_control_and_overflow() {
        assert_eq!(
            normalize_free_text(" José Rádio ", MAX_NAME_QTH_CHARS),
            Some("José Rádio".into())
        );
        assert_eq!(
            normalize_free_text("bad\u{7}name", MAX_NAME_QTH_CHARS),
            None
        );
        assert_eq!(
            normalize_free_text(&"a".repeat(MAX_NAME_QTH_CHARS + 1), MAX_NAME_QTH_CHARS),
            None
        );
    }

    #[test]
    fn notes_normalize_newlines_and_reject_other_controls() {
        assert_eq!(normalize_notes("a\r\nb\rc"), Some("a\nb\nc".into()));
        assert_eq!(normalize_notes("a\0b"), None);
        assert_eq!(normalize_notes(&"a".repeat(MAX_NOTES_CHARS + 1)), None);
    }

    #[test]
    fn future_detection_uses_tolerance() {
        let now = 1_700_000_000;
        assert!(!is_future_datetime(now + FUTURE_TOLERANCE_SECONDS, now));
        assert!(is_future_datetime(now + FUTURE_TOLERANCE_SECONDS + 1, now));
        assert!(!is_future_datetime(now - 1, now));
    }
}
