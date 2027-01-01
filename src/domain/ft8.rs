use std::error::Error;
use std::fmt::{Display, Formatter};

use super::validation::{
    normalize_mode_name, optional_bounded_u32, optional_free_text, MAX_METADATA_NAME_CHARS,
};

/// Plausible ceilings for FT8 metadata (audit finding 27). The power cap is
/// far above any legal amateur limit; it exists to reject garbage such as
/// `u32::MAX`, not to police stations.
pub const MAX_FT8_POWER_WATTS: u32 = 100_000;
/// Audio offset ceiling: far above the ~3 kHz FT8 passband.
pub const MAX_FT8_AUDIO_FREQUENCY_HZ: u32 = 100_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ft8Metadata {
    pub snr_sent_db: Option<i16>,
    pub snr_received_db: Option<i16>,
    pub power_watts: Option<u32>,
    pub audio_frequency_hz: Option<u32>,
    pub source_software: Option<String>,
    pub protocol: Option<String>,
    pub final_message: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ft8MetadataInput {
    pub snr_sent_db: String,
    pub snr_received_db: String,
    pub power_watts: String,
    pub audio_frequency_hz: String,
    pub source_software: String,
    pub protocol: String,
    pub final_message: String,
}

impl Ft8Metadata {
    pub fn from_input(input: Ft8MetadataInput) -> Result<Self, Ft8ValidationError> {
        Ok(Self {
            snr_sent_db: optional_snr(&input.snr_sent_db)?,
            snr_received_db: optional_snr(&input.snr_received_db)?,
            power_watts: optional_power_watts(&input.power_watts)?,
            audio_frequency_hz: optional_bounded_u32(
                &input.audio_frequency_hz,
                1,
                MAX_FT8_AUDIO_FREQUENCY_HZ,
            )
            .map_err(|()| Ft8ValidationError::InvalidAudioFrequency)?,
            source_software: optional_free_text(&input.source_software, MAX_METADATA_NAME_CHARS)
                .map_err(|()| Ft8ValidationError::InvalidSourceSoftware)?,
            protocol: optional_protocol(&input.protocol)?,
            final_message: optional_free_text(&input.final_message, MAX_METADATA_NAME_CHARS)
                .map_err(|()| Ft8ValidationError::InvalidFinalMessage)?,
        })
    }
}

fn optional_snr(value: &str) -> Result<Option<i16>, Ft8ValidationError> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    let snr = value
        .trim()
        .parse::<i16>()
        .map_err(|_| Ft8ValidationError::InvalidSnr)?;
    if !(-50..=50).contains(&snr) {
        return Err(Ft8ValidationError::InvalidSnr);
    }
    Ok(Some(snr))
}

/// Parses TX power in watts, accepting the decimal form other loggers
/// write in ADIF `TX_PWR` (`25.5`, audit finding 10). The stored column is
/// integer watts, so a fractional value is rounded to the nearest watt
/// (half up); a value that rounds to zero is rejected.
fn optional_power_watts(value: &str) -> Result<Option<u32>, Ft8ValidationError> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let (whole, fraction) = match value.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (value, ""),
    };
    let digits_only = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !digits_only(whole) || (!fraction.is_empty() && !digits_only(fraction)) {
        return Err(Ft8ValidationError::InvalidPower);
    }
    if value.contains('.') && fraction.is_empty() {
        return Err(Ft8ValidationError::InvalidPower);
    }
    let whole: u64 = whole
        .parse()
        .map_err(|_| Ft8ValidationError::InvalidPower)?;
    // First fractional digit decides rounding; later digits only matter
    // when the first is exactly 5 followed by more non-zero digits, which
    // still rounds up, so one digit is enough.
    let round_up = fraction.bytes().next().is_some_and(|digit| digit >= b'5');
    let watts = whole + u64::from(round_up);
    if watts == 0 || watts > u64::from(MAX_FT8_POWER_WATTS) {
        return Err(Ft8ValidationError::InvalidPower);
    }
    Ok(Some(watts as u32))
}

fn optional_protocol(value: &str) -> Result<Option<String>, Ft8ValidationError> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    normalize_mode_name(value)
        .map(Some)
        .ok_or(Ft8ValidationError::InvalidProtocol)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ft8ValidationError {
    InvalidSnr,
    InvalidPower,
    InvalidAudioFrequency,
    InvalidSourceSoftware,
    InvalidProtocol,
    InvalidFinalMessage,
}

impl Display for Ft8ValidationError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSnr => formatter.write_str("FT8 SNR must be between -50 and 50 dB"),
            Self::InvalidPower => {
                formatter.write_str("FT8 power must be a positive number of watts up to 100000")
            }
            Self::InvalidAudioFrequency => {
                formatter.write_str("FT8 audio frequency must be between 1 and 100000 Hz")
            }
            Self::InvalidSourceSoftware => formatter
                .write_str("FT8 source software is too long or contains control characters"),
            Self::InvalidProtocol => {
                formatter.write_str("FT8 protocol must be a short mode-like name")
            }
            Self::InvalidFinalMessage => {
                formatter.write_str("FT8 final message is too long or contains control characters")
            }
        }
    }
}

impl Error for Ft8ValidationError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_normalizes_ft8_metadata() {
        let metadata = Ft8Metadata::from_input(Ft8MetadataInput {
            snr_sent_db: "-12".into(),
            snr_received_db: "-18".into(),
            power_watts: "25".into(),
            audio_frequency_hz: "1500".into(),
            source_software: " WSJT-X ".into(),
            protocol: " FT8 ".into(),
            final_message: " RR73 ".into(),
        })
        .unwrap();

        assert_eq!(metadata.snr_sent_db, Some(-12));
        assert_eq!(metadata.power_watts, Some(25));
        assert_eq!(metadata.source_software.as_deref(), Some("WSJT-X"));
        assert_eq!(metadata.final_message.as_deref(), Some("RR73"));
    }

    #[test]
    fn permits_empty_optional_fields() {
        let metadata = Ft8Metadata::from_input(Ft8MetadataInput::default()).unwrap();
        assert_eq!(metadata.snr_received_db, None);
        assert_eq!(metadata.power_watts, None);
        assert_eq!(metadata.protocol, None);
    }

    #[test]
    fn rejects_invalid_numeric_fields() {
        let invalid_snr = Ft8MetadataInput {
            snr_received_db: "-60".into(),
            ..Default::default()
        };
        assert_eq!(
            Ft8Metadata::from_input(invalid_snr),
            Err(Ft8ValidationError::InvalidSnr)
        );

        let invalid_power = Ft8MetadataInput {
            power_watts: "0".into(),
            ..Default::default()
        };
        assert_eq!(
            Ft8Metadata::from_input(invalid_power),
            Err(Ft8ValidationError::InvalidPower)
        );
    }

    #[test]
    fn accepts_decimal_tx_power_and_rounds_to_integer_watts() {
        for (value, expected) in [("25.5", 26), ("25.4", 25), ("0.5", 1), ("100", 100)] {
            let metadata = Ft8Metadata::from_input(Ft8MetadataInput {
                power_watts: value.into(),
                ..Default::default()
            })
            .unwrap();
            assert_eq!(metadata.power_watts, Some(expected), "{value}");
        }
        for value in [
            "0.4",
            "-5",
            "+5",
            "25.",
            ".5",
            "100001",
            "4294967295",
            "1e3",
        ] {
            let input = Ft8MetadataInput {
                power_watts: value.into(),
                ..Default::default()
            };
            assert_eq!(
                Ft8Metadata::from_input(input),
                Err(Ft8ValidationError::InvalidPower),
                "{value}"
            );
        }
    }

    #[test]
    fn caps_audio_frequency_and_validates_text_fields() {
        let audio = Ft8MetadataInput {
            audio_frequency_hz: "4294967295".into(),
            ..Default::default()
        };
        assert_eq!(
            Ft8Metadata::from_input(audio),
            Err(Ft8ValidationError::InvalidAudioFrequency)
        );

        let protocol = Ft8MetadataInput {
            protocol: "free text protocol!".into(),
            ..Default::default()
        };
        assert_eq!(
            Ft8Metadata::from_input(protocol),
            Err(Ft8ValidationError::InvalidProtocol)
        );

        let software = Ft8MetadataInput {
            source_software: "a".repeat(129),
            ..Default::default()
        };
        assert_eq!(
            Ft8Metadata::from_input(software),
            Err(Ft8ValidationError::InvalidSourceSoftware)
        );
    }
}
