use std::error::Error;
use std::fmt::{Display, Formatter};

use super::validation::{
    is_valid_frequency_hz, is_valid_qso_datetime, normalize_callsign, normalize_mode_name,
    normalize_notes, normalize_rst, optional_free_text, MAX_NAME_QTH_CHARS,
    MAX_QSO_DURATION_SECONDS,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Qso {
    pub id: i64,
    pub callsign: String,
    pub datetime_start_utc: i64,
    pub datetime_end_utc: Option<i64>,
    pub frequency_hz: i64,
    pub band: Option<String>,
    pub mode: String,
    pub submode: Option<String>,
    pub rst_sent: Option<String>,
    pub rst_received: Option<String>,
    pub grid_locator: Option<String>,
    pub name: Option<String>,
    pub qth: Option<String>,
    pub notes: String,
    pub created_at_utc: i64,
    pub updated_at_utc: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewQso {
    pub callsign: String,
    pub datetime_start_utc: i64,
    pub datetime_end_utc: Option<i64>,
    pub frequency_hz: i64,
    pub band: Option<String>,
    pub mode: String,
    pub submode: Option<String>,
    pub rst_sent: Option<String>,
    pub rst_received: Option<String>,
    pub grid_locator: Option<String>,
    pub name: Option<String>,
    pub qth: Option<String>,
    pub notes: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommonQsoFields {
    pub band_override: String,
    pub rst_sent: String,
    pub rst_received: String,
    pub grid_locator: String,
    pub name: String,
    pub qth: String,
    pub notes: String,
}

impl NewQso {
    /// Canonical QSO validation shared by the editor and ADIF import
    /// (audit finding 9): callsign/mode charset and length caps, a
    /// plausible frequency and a datetime inside the amateur-radio era.
    /// Future datetimes inside that range are accepted; callers warn via
    /// [`super::is_future_datetime`].
    pub fn new(
        callsign: impl Into<String>,
        datetime_start_utc: i64,
        frequency_hz: i64,
        mode: impl Into<String>,
    ) -> Result<Self, ValidationError> {
        let callsign = callsign.into();
        let mode = mode.into();

        if callsign.trim().is_empty() {
            return Err(ValidationError::EmptyCallsign);
        }
        let callsign = normalize_callsign(&callsign).ok_or(ValidationError::InvalidCallsign)?;
        if !is_valid_qso_datetime(datetime_start_utc) {
            return Err(ValidationError::InvalidDatetime);
        }
        if !is_valid_frequency_hz(frequency_hz) {
            return Err(ValidationError::InvalidFrequency);
        }
        if mode.trim().is_empty() {
            return Err(ValidationError::EmptyMode);
        }
        let mode = normalize_mode_name(&mode).ok_or(ValidationError::InvalidMode)?;

        Ok(Self {
            callsign,
            datetime_start_utc,
            datetime_end_utc: None,
            frequency_hz,
            band: derive_band(frequency_hz).map(str::to_owned),
            mode,
            submode: None,
            rst_sent: None,
            rst_received: None,
            grid_locator: None,
            name: None,
            qth: None,
            notes: String::new(),
        })
    }

    pub fn with_common_fields(mut self, fields: CommonQsoFields) -> Result<Self, ValidationError> {
        self.band = validate_band_override(&fields.band_override, self.frequency_hz)?.or(self.band);
        self.rst_sent =
            normalize_rst(&fields.rst_sent).map_err(|()| ValidationError::InvalidRstSent)?;
        self.rst_received = normalize_rst(&fields.rst_received)
            .map_err(|()| ValidationError::InvalidRstReceived)?;
        self.grid_locator = normalize_grid(fields.grid_locator)?;
        self.name = optional_free_text(&fields.name, MAX_NAME_QTH_CHARS)
            .map_err(|()| ValidationError::InvalidName)?;
        self.qth = optional_free_text(&fields.qth, MAX_NAME_QTH_CHARS)
            .map_err(|()| ValidationError::InvalidQth)?;
        self.notes = normalize_notes(&fields.notes).ok_or(ValidationError::InvalidNotes)?;
        Ok(self)
    }

    /// Attaches the ADIF `SUBMODE` (audit finding 10). Empty input clears
    /// it; anything else must pass the same charset/cap rules as `MODE`.
    pub fn with_submode(mut self, submode: &str) -> Result<Self, ValidationError> {
        self.submode = if submode.trim().is_empty() {
            None
        } else {
            Some(normalize_mode_name(submode).ok_or(ValidationError::InvalidSubmode)?)
        };
        Ok(self)
    }

    /// Attaches the QSO end instant (`QSO_DATE_OFF`/`TIME_OFF`). The end
    /// must not precede the start and a single QSO may last at most
    /// [`MAX_QSO_DURATION_SECONDS`].
    pub fn with_datetime_end(
        mut self,
        datetime_end_utc: Option<i64>,
    ) -> Result<Self, ValidationError> {
        if let Some(end) = datetime_end_utc {
            let duration = end
                .checked_sub(self.datetime_start_utc)
                .ok_or(ValidationError::InvalidDatetimeEnd)?;
            if !is_valid_qso_datetime(end) || !(0..=MAX_QSO_DURATION_SECONDS).contains(&duration) {
                return Err(ValidationError::InvalidDatetimeEnd);
            }
        }
        self.datetime_end_utc = datetime_end_utc;
        Ok(self)
    }
}

/// Complete ADIF band enumeration (ADIF 3.1.x) as
/// `(lower_hz, upper_hz, canonical_name)`, ordered by frequency.
/// Bounds are inclusive on both ends, matching the specification table.
const BANDS: &[(i64, i64, &str)] = &[
    (135_700, 137_800, "2190m"),
    (472_000, 479_000, "630m"),
    (501_000, 504_000, "560m"),
    (1_800_000, 2_000_000, "160m"),
    (3_500_000, 4_000_000, "80m"),
    (5_060_000, 5_450_000, "60m"),
    (7_000_000, 7_300_000, "40m"),
    (10_100_000, 10_150_000, "30m"),
    (14_000_000, 14_350_000, "20m"),
    (18_068_000, 18_168_000, "17m"),
    (21_000_000, 21_450_000, "15m"),
    (24_890_000, 24_990_000, "12m"),
    (28_000_000, 29_700_000, "10m"),
    (40_000_000, 45_000_000, "8m"),
    (50_000_000, 54_000_000, "6m"),
    // ADIF lists 5m as 54.000001-69.9 MHz so it cannot shadow 6m at 54 MHz.
    (54_000_001, 69_900_000, "5m"),
    (70_000_000, 71_000_000, "4m"),
    (144_000_000, 148_000_000, "2m"),
    (222_000_000, 225_000_000, "1.25m"),
    (420_000_000, 450_000_000, "70cm"),
    (902_000_000, 928_000_000, "33cm"),
    (1_240_000_000, 1_300_000_000, "23cm"),
    (2_300_000_000, 2_450_000_000, "13cm"),
    (3_300_000_000, 3_500_000_000, "9cm"),
    (5_650_000_000, 5_925_000_000, "6cm"),
    (10_000_000_000, 10_500_000_000, "3cm"),
    (24_000_000_000, 24_250_000_000, "1.25cm"),
    (47_000_000_000, 47_200_000_000, "6mm"),
    (75_500_000_000, 81_000_000_000, "4mm"),
    (119_980_000_000, 123_000_000_000, "2.5mm"),
    (134_000_000_000, 149_000_000_000, "2mm"),
    (241_000_000_000, 250_000_000_000, "1mm"),
    (300_000_000_000, 7_500_000_000_000, "submm"),
];

pub fn derive_band(frequency_hz: i64) -> Option<&'static str> {
    BANDS
        .iter()
        .find(|(start, end, _)| (*start..=*end).contains(&frequency_hz))
        .map(|(_, _, band)| *band)
}

/// Canonical ADIF spelling of a band name (`"20M"` -> `"20m"`), or `None`
/// when the name is not in the ADIF enumeration.
pub fn canonical_band_name(band: &str) -> Option<&'static str> {
    let band = band.trim();
    BANDS
        .iter()
        .find(|(_, _, name)| name.eq_ignore_ascii_case(band))
        .map(|(_, _, name)| *name)
}

/// Inclusive `(lower_hz, upper_hz)` range of an ADIF band name, used to
/// accept `BAND` without `FREQ` on import (audit finding 10).
pub fn band_frequency_range_hz(band: &str) -> Option<(i64, i64)> {
    let band = band.trim();
    BANDS
        .iter()
        .find(|(_, _, name)| name.eq_ignore_ascii_case(band))
        .map(|(start, end, _)| (*start, *end))
}

/// Validates a user/import supplied band override (audit finding 31):
/// empty means "derive from frequency"; anything else must be a real ADIF
/// band and must actually contain the QSO frequency.
fn validate_band_override(
    band_override: &str,
    frequency_hz: i64,
) -> Result<Option<String>, ValidationError> {
    if band_override.trim().is_empty() {
        return Ok(None);
    }
    let canonical = canonical_band_name(band_override).ok_or(ValidationError::InvalidBand)?;
    let (start, end) = band_frequency_range_hz(canonical).expect("canonical band exists");
    if !(start..=end).contains(&frequency_hz) {
        return Err(ValidationError::BandFrequencyMismatch);
    }
    Ok(Some(canonical.to_owned()))
}

fn normalize_grid(value: String) -> Result<Option<String>, ValidationError> {
    let value = value.trim().to_uppercase();
    if value.is_empty() {
        return Ok(None);
    }

    let bytes = value.as_bytes();
    let valid_length = matches!(bytes.len(), 2 | 4 | 6 | 8);
    let valid = valid_length
        && matches!(bytes[0], b'A'..=b'R')
        && matches!(bytes[1], b'A'..=b'R')
        && (bytes.len() < 4 || (bytes[2].is_ascii_digit() && bytes[3].is_ascii_digit()))
        && (bytes.len() < 6
            || (matches!(bytes[4], b'A'..=b'X') && matches!(bytes[5], b'A'..=b'X')))
        && (bytes.len() < 8 || (bytes[6].is_ascii_digit() && bytes[7].is_ascii_digit()));

    if !valid {
        return Err(ValidationError::InvalidGridLocator);
    }
    Ok(Some(value))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationError {
    EmptyCallsign,
    InvalidCallsign,
    InvalidDatetime,
    InvalidDatetimeEnd,
    InvalidFrequency,
    EmptyMode,
    InvalidMode,
    InvalidSubmode,
    InvalidBand,
    BandFrequencyMismatch,
    InvalidRstSent,
    InvalidRstReceived,
    InvalidGridLocator,
    InvalidName,
    InvalidQth,
    InvalidNotes,
}

impl Display for ValidationError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyCallsign => formatter.write_str("Callsign is required"),
            Self::InvalidCallsign => formatter
                .write_str("Callsign must use letters, digits, '/' or '-' (max 32 characters)"),
            Self::InvalidDatetime => {
                formatter.write_str("QSO date/time is outside the supported range (1900-2100)")
            }
            Self::InvalidDatetimeEnd => formatter
                .write_str("QSO end date/time must be after the start and within seven days"),
            Self::InvalidFrequency => {
                formatter.write_str("Frequency must be greater than zero and within the ADIF bands")
            }
            Self::EmptyMode => formatter.write_str("Mode is required"),
            Self::InvalidMode => formatter
                .write_str("Mode must use letters, digits, '/', '-' or '+' (max 32 characters)"),
            Self::InvalidSubmode => formatter
                .write_str("Submode must use letters, digits, '/', '-' or '+' (max 32 characters)"),
            Self::InvalidBand => formatter.write_str("Band is not a valid ADIF band"),
            Self::BandFrequencyMismatch => {
                formatter.write_str("Band does not contain the QSO frequency")
            }
            Self::InvalidRstSent => formatter.write_str("RST sent is invalid"),
            Self::InvalidRstReceived => formatter.write_str("RST received is invalid"),
            Self::InvalidGridLocator => formatter.write_str("Grid locator is invalid"),
            Self::InvalidName => {
                formatter.write_str("Name is too long or contains control characters")
            }
            Self::InvalidQth => {
                formatter.write_str("QTH is too long or contains control characters")
            }
            Self::InvalidNotes => {
                formatter.write_str("Notes are too long or contain control characters")
            }
        }
    }
}

impl Error for ValidationError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_callsign_and_mode() {
        let qso = NewQso::new(" pu2xyz ", 1_700_000_000, 438_500_000, " dmr ").unwrap();

        assert_eq!(qso.callsign, "PU2XYZ");
        assert_eq!(qso.mode, "DMR");
        assert_eq!(qso.band.as_deref(), Some("70cm"));
    }

    #[test]
    fn derives_common_amateur_bands() {
        assert_eq!(derive_band(14_074_000), Some("20m"));
        assert_eq!(derive_band(145_500_000), Some("2m"));
        assert_eq!(derive_band(438_500_000), Some("70cm"));
        assert_eq!(derive_band(100_000_000), None);
    }

    #[test]
    fn derives_the_complete_adif_band_table() {
        // One probe per ADIF band, including the ones finding 31 named
        // (1.25m, 33cm, 13cm, 4m) and the microwave/millimetre tail.
        let probes: &[(i64, &str)] = &[
            (136_000, "2190m"),
            (475_000, "630m"),
            (502_000, "560m"),
            (1_840_000, "160m"),
            (3_600_000, "80m"),
            (5_357_000, "60m"),
            (7_100_000, "40m"),
            (10_120_000, "30m"),
            (14_200_000, "20m"),
            (18_100_000, "17m"),
            (21_200_000, "15m"),
            (24_940_000, "12m"),
            (28_500_000, "10m"),
            (40_680_000, "8m"),
            (50_100_000, "6m"),
            (60_000_000, "5m"),
            (70_200_000, "4m"),
            (145_500_000, "2m"),
            (223_500_000, "1.25m"),
            (438_500_000, "70cm"),
            (915_000_000, "33cm"),
            (1_296_000_000, "23cm"),
            (2_320_000_000, "13cm"),
            (3_400_000_000, "9cm"),
            (5_760_000_000, "6cm"),
            (10_368_000_000, "3cm"),
            (24_192_000_000, "1.25cm"),
            (47_100_000_000, "6mm"),
            (76_000_000_000, "4mm"),
            (122_000_000_000, "2.5mm"),
            (144_000_000_000, "2mm"),
            (248_000_000_000, "1mm"),
            (1_000_000_000_000, "submm"),
        ];
        assert_eq!(probes.len(), BANDS.len());
        for (frequency_hz, band) in probes {
            assert_eq!(derive_band(*frequency_hz), Some(*band), "{frequency_hz}");
            assert_eq!(canonical_band_name(&band.to_uppercase()), Some(*band));
            let (start, end) = band_frequency_range_hz(band).unwrap();
            assert!((start..=end).contains(frequency_hz));
        }
        // 54 MHz exactly is 6m, not 5m (ADIF starts 5m at 54.000001 MHz).
        assert_eq!(derive_band(54_000_000), Some("6m"));
        assert_eq!(derive_band(54_000_001), Some("5m"));
        assert_eq!(canonical_band_name("banana"), None);
    }

    #[test]
    fn normalizes_and_validates_optional_grid() {
        let qso = NewQso::new("PU2XYZ", 1_700_000_000, 438_500_000, "DMR")
            .unwrap()
            .with_common_fields(CommonQsoFields {
                rst_sent: "59".into(),
                rst_received: "59".into(),
                grid_locator: " gg66aa ".into(),
                name: "Marcelo".into(),
                qth: "SP".into(),
                notes: "Test".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(qso.grid_locator.as_deref(), Some("GG66AA"));
        assert_eq!(qso.notes, "Test");

        let invalid = NewQso::new("PU2XYZ", 1_700_000_000, 438_500_000, "DMR")
            .unwrap()
            .with_common_fields(CommonQsoFields {
                grid_locator: "ZZ99".into(),
                ..Default::default()
            });
        assert_eq!(invalid, Err(ValidationError::InvalidGridLocator));
    }

    #[test]
    fn rejects_invalid_required_fields() {
        assert_eq!(
            NewQso::new("", 1_700_000_000, 438_500_000, "DMR"),
            Err(ValidationError::EmptyCallsign)
        );
        assert_eq!(
            NewQso::new("PU2XYZ", 1_700_000_000, 0, "DMR"),
            Err(ValidationError::InvalidFrequency)
        );
        assert_eq!(
            NewQso::new("PU2XYZ", 1_700_000_000, 438_500_000, ""),
            Err(ValidationError::EmptyMode)
        );
    }

    #[test]
    fn rejects_adif_injection_control_and_overlong_identity_fields() {
        for callsign in ["<EOR>", "PU2XYZ\n<CALL:6>HACKED", "PU2 XYZ", "PU2XYZ\u{7}"] {
            assert_eq!(
                NewQso::new(callsign, 1_700_000_000, 438_500_000, "DMR"),
                Err(ValidationError::InvalidCallsign),
                "{callsign:?}"
            );
        }
        assert_eq!(
            NewQso::new("A".repeat(33), 1_700_000_000, 438_500_000, "DMR"),
            Err(ValidationError::InvalidCallsign)
        );
        for mode in ["DMR<EOR>", "DM R"] {
            assert_eq!(
                NewQso::new("PU2XYZ", 1_700_000_000, 438_500_000, mode),
                Err(ValidationError::InvalidMode),
                "{mode:?}"
            );
        }
        assert_eq!(
            NewQso::new("PU2XYZ", 1_700_000_000, i64::MAX, "DMR"),
            Err(ValidationError::InvalidFrequency)
        );
    }

    #[test]
    fn rejects_absurd_datetimes_but_accepts_future_inside_range() {
        // 0001-01-01 and 9999-12-31 style imports (finding 9).
        assert_eq!(
            NewQso::new("PU2XYZ", -62_167_219_200, 438_500_000, "DMR"),
            Err(ValidationError::InvalidDatetime)
        );
        assert_eq!(
            NewQso::new("PU2XYZ", 253_402_300_799, 438_500_000, "DMR"),
            Err(ValidationError::InvalidDatetime)
        );
        // A future QSO inside the supported range is accepted; warning is
        // the caller's job via is_future_datetime.
        assert!(NewQso::new("PU2XYZ", 1_900_000_000, 438_500_000, "DMR").is_ok());
    }

    #[test]
    fn validates_common_fields_with_caps_and_no_control() {
        let base = || NewQso::new("PU2XYZ", 1_700_000_000, 14_074_000, "FT8").unwrap();

        let ok = base()
            .with_common_fields(CommonQsoFields {
                rst_sent: "-12".into(),
                rst_received: "+05".into(),
                name: "José Rádio".into(),
                qth: "São Paulo".into(),
                notes: "line one\r\nline two".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(ok.rst_sent.as_deref(), Some("-12"));
        assert_eq!(ok.name.as_deref(), Some("José Rádio"));
        assert_eq!(ok.notes, "line one\nline two");

        for (fields, expected) in [
            (
                CommonQsoFields {
                    rst_sent: "59<EOR>".into(),
                    ..Default::default()
                },
                ValidationError::InvalidRstSent,
            ),
            (
                CommonQsoFields {
                    rst_received: "5 9".into(),
                    ..Default::default()
                },
                ValidationError::InvalidRstReceived,
            ),
            (
                CommonQsoFields {
                    name: "a".repeat(129),
                    ..Default::default()
                },
                ValidationError::InvalidName,
            ),
            (
                CommonQsoFields {
                    qth: "SP\0".into(),
                    ..Default::default()
                },
                ValidationError::InvalidQth,
            ),
            (
                CommonQsoFields {
                    notes: "a".repeat(10_001),
                    ..Default::default()
                },
                ValidationError::InvalidNotes,
            ),
        ] {
            assert_eq!(base().with_common_fields(fields), Err(expected));
        }
    }

    #[test]
    fn band_override_must_be_real_and_match_frequency() {
        let base = || NewQso::new("PU2XYZ", 1_700_000_000, 14_074_000, "FT8").unwrap();

        let ok = base()
            .with_common_fields(CommonQsoFields {
                band_override: " 20M ".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(ok.band.as_deref(), Some("20m"));

        assert_eq!(
            base().with_common_fields(CommonQsoFields {
                band_override: "banana".into(),
                ..Default::default()
            }),
            Err(ValidationError::InvalidBand)
        );
        assert_eq!(
            base().with_common_fields(CommonQsoFields {
                band_override: "40m".into(),
                ..Default::default()
            }),
            Err(ValidationError::BandFrequencyMismatch)
        );
    }

    #[test]
    fn submode_and_datetime_end_are_validated() {
        let base = || NewQso::new("PU2XYZ", 1_700_000_000, 14_200_000, "SSB").unwrap();

        let ok = base()
            .with_submode(" usb ")
            .unwrap()
            .with_datetime_end(Some(1_700_003_600))
            .unwrap();
        assert_eq!(ok.submode.as_deref(), Some("USB"));
        assert_eq!(ok.datetime_end_utc, Some(1_700_003_600));

        assert_eq!(
            base().with_submode("<EOR>"),
            Err(ValidationError::InvalidSubmode)
        );
        assert_eq!(
            base().with_datetime_end(Some(1_699_999_999)),
            Err(ValidationError::InvalidDatetimeEnd)
        );
        assert_eq!(
            base().with_datetime_end(Some(1_700_000_000 + MAX_QSO_DURATION_SECONDS + 1)),
            Err(ValidationError::InvalidDatetimeEnd)
        );
    }
}
