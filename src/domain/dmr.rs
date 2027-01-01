use std::error::Error;
use std::fmt::{Display, Formatter};
use std::str::FromStr;

use super::validation::{
    is_valid_frequency_hz, normalize_callsign, normalize_notes, optional_bounded_u32,
    optional_free_text, MAX_METADATA_NAME_CHARS,
};

/// DMR radio IDs and talkgroups are 24-bit values (audit finding 27).
pub const MAX_DMR_ID: u32 = 16_777_215;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmrCallType {
    Group,
    Private,
}

impl DmrCallType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Group => "group",
            Self::Private => "private",
        }
    }
}

impl FromStr for DmrCallType {
    type Err = DmrValidationError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "group" => Ok(Self::Group),
            "private" => Ok(Self::Private),
            _ => Err(DmrValidationError::InvalidCallType),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmrAccessType {
    Repeater,
    Hotspot,
    Simplex,
}

impl DmrAccessType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Repeater => "repeater",
            Self::Hotspot => "hotspot",
            Self::Simplex => "simplex",
        }
    }
}

impl FromStr for DmrAccessType {
    type Err = DmrValidationError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "repeater" => Ok(Self::Repeater),
            "hotspot" => Ok(Self::Hotspot),
            "simplex" => Ok(Self::Simplex),
            _ => Err(DmrValidationError::InvalidAccessType),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmrMetadata {
    pub remote_dmr_id: Option<u32>,
    pub local_dmr_id: Option<u32>,
    pub talkgroup: Option<u32>,
    pub timeslot: Option<u8>,
    pub color_code: Option<u8>,
    pub network: Option<String>,
    pub call_type: DmrCallType,
    pub access_type: DmrAccessType,
    pub repeater_callsign: Option<String>,
    pub hotspot: Option<String>,
    pub rx_frequency_hz: Option<i64>,
    pub tx_frequency_hz: Option<i64>,
    pub notes: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DmrMetadataInput {
    pub remote_dmr_id: String,
    pub local_dmr_id: String,
    pub talkgroup: String,
    pub timeslot: String,
    pub color_code: String,
    pub network: String,
    pub call_type: String,
    pub access_type: String,
    pub repeater_callsign: String,
    pub hotspot: String,
    pub rx_frequency_hz: Option<i64>,
    pub tx_frequency_hz: Option<i64>,
    pub notes: String,
}

impl DmrMetadata {
    pub fn from_input(input: DmrMetadataInput) -> Result<Self, DmrValidationError> {
        let call_type = input.call_type.parse()?;
        let access_type = input.access_type.parse()?;
        let mut repeater_callsign = optional_callsign(&input.repeater_callsign)?;
        let mut hotspot = optional_free_text(&input.hotspot, MAX_METADATA_NAME_CHARS)
            .map_err(|()| DmrValidationError::InvalidHotspot)?;

        if access_type == DmrAccessType::Repeater && repeater_callsign.is_none() {
            return Err(DmrValidationError::RepeaterCallsignRequired);
        }
        if access_type == DmrAccessType::Hotspot && hotspot.is_none() {
            return Err(DmrValidationError::HotspotRequired);
        }
        // Finding 27: fields incompatible with the access type are cleared
        // instead of being retained and exported alongside the real one.
        match access_type {
            DmrAccessType::Repeater => hotspot = None,
            DmrAccessType::Hotspot => repeater_callsign = None,
            DmrAccessType::Simplex => {
                repeater_callsign = None;
                hotspot = None;
            }
        }

        Ok(Self {
            remote_dmr_id: optional_positive_u32(
                &input.remote_dmr_id,
                DmrValidationError::InvalidDmrId,
            )?,
            local_dmr_id: optional_positive_u32(
                &input.local_dmr_id,
                DmrValidationError::InvalidDmrId,
            )?,
            talkgroup: optional_positive_u32(
                &input.talkgroup,
                DmrValidationError::InvalidTalkgroup,
            )?,
            timeslot: optional_ranged_u8(
                &input.timeslot,
                1,
                2,
                DmrValidationError::InvalidTimeslot,
            )?,
            color_code: optional_ranged_u8(
                &input.color_code,
                0,
                15,
                DmrValidationError::InvalidColorCode,
            )?,
            network: optional_free_text(&input.network, MAX_METADATA_NAME_CHARS)
                .map_err(|()| DmrValidationError::InvalidNetwork)?,
            call_type,
            access_type,
            repeater_callsign,
            hotspot,
            rx_frequency_hz: validate_frequency(input.rx_frequency_hz)?,
            tx_frequency_hz: validate_frequency(input.tx_frequency_hz)?,
            notes: normalize_notes(&input.notes).ok_or(DmrValidationError::InvalidNotes)?,
        })
    }
}

fn optional_positive_u32(
    value: &str,
    error: DmrValidationError,
) -> Result<Option<u32>, DmrValidationError> {
    optional_bounded_u32(value, 1, MAX_DMR_ID).map_err(|()| error)
}

fn optional_callsign(value: &str) -> Result<Option<String>, DmrValidationError> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    normalize_callsign(value)
        .map(Some)
        .ok_or(DmrValidationError::InvalidRepeaterCallsign)
}

fn optional_ranged_u8(
    value: &str,
    minimum: u8,
    maximum: u8,
    error: DmrValidationError,
) -> Result<Option<u8>, DmrValidationError> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    if !value.trim().bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(error);
    }
    let number = value.trim().parse::<u8>().map_err(|_| error)?;
    if !(minimum..=maximum).contains(&number) {
        return Err(error);
    }
    Ok(Some(number))
}

fn validate_frequency(value: Option<i64>) -> Result<Option<i64>, DmrValidationError> {
    match value {
        Some(value) if !is_valid_frequency_hz(value) => Err(DmrValidationError::InvalidFrequency),
        _ => Ok(value),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmrValidationError {
    InvalidDmrId,
    InvalidTalkgroup,
    InvalidTimeslot,
    InvalidColorCode,
    InvalidCallType,
    InvalidAccessType,
    RepeaterCallsignRequired,
    HotspotRequired,
    InvalidFrequency,
    InvalidNetwork,
    InvalidHotspot,
    InvalidRepeaterCallsign,
    InvalidNotes,
}

impl Display for DmrValidationError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidDmrId => formatter.write_str("DMR ID must be between 1 and 16777215"),
            Self::InvalidTalkgroup => {
                formatter.write_str("Talkgroup must be between 1 and 16777215")
            }
            Self::InvalidTimeslot => formatter.write_str("Timeslot must be 1 or 2"),
            Self::InvalidColorCode => formatter.write_str("Color code must be between 0 and 15"),
            Self::InvalidCallType => formatter.write_str("Call type must be group or private"),
            Self::InvalidAccessType => {
                formatter.write_str("Access type must be repeater, hotspot or simplex")
            }
            Self::RepeaterCallsignRequired => {
                formatter.write_str("Repeater callsign is required for repeater access")
            }
            Self::HotspotRequired => formatter.write_str("Hotspot is required for hotspot access"),
            Self::InvalidFrequency => formatter.write_str(
                "DMR RX/TX frequency must be greater than zero and within the ADIF bands",
            ),
            Self::InvalidNetwork => {
                formatter.write_str("DMR network is too long or contains control characters")
            }
            Self::InvalidHotspot => {
                formatter.write_str("DMR hotspot is too long or contains control characters")
            }
            Self::InvalidRepeaterCallsign => {
                formatter.write_str("DMR repeater callsign is invalid")
            }
            Self::InvalidNotes => {
                formatter.write_str("DMR notes are too long or contain control characters")
            }
        }
    }
}

impl Error for DmrValidationError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_input() -> DmrMetadataInput {
        DmrMetadataInput {
            remote_dmr_id: "7241234".into(),
            local_dmr_id: "7240001".into(),
            talkgroup: "724".into(),
            timeslot: "1".into(),
            color_code: "1".into(),
            network: "BrandMeister".into(),
            call_type: "group".into(),
            access_type: "repeater".into(),
            repeater_callsign: " py2xyz ".into(),
            ..Default::default()
        }
    }

    #[test]
    fn validates_and_normalizes_dmr_metadata() {
        let metadata = DmrMetadata::from_input(valid_input()).unwrap();

        assert_eq!(metadata.remote_dmr_id, Some(7_241_234));
        assert_eq!(metadata.talkgroup, Some(724));
        assert_eq!(metadata.timeslot, Some(1));
        assert_eq!(metadata.repeater_callsign.as_deref(), Some("PY2XYZ"));
        assert_eq!(metadata.network.as_deref(), Some("BrandMeister"));
    }

    #[test]
    fn rejects_invalid_dmr_ranges() {
        let mut timeslot = valid_input();
        timeslot.timeslot = "3".into();
        assert_eq!(
            DmrMetadata::from_input(timeslot),
            Err(DmrValidationError::InvalidTimeslot)
        );

        let mut color_code = valid_input();
        color_code.color_code = "16".into();
        assert_eq!(
            DmrMetadata::from_input(color_code),
            Err(DmrValidationError::InvalidColorCode)
        );
    }

    #[test]
    fn requires_access_specific_identification() {
        let mut repeater = valid_input();
        repeater.repeater_callsign.clear();
        assert_eq!(
            DmrMetadata::from_input(repeater),
            Err(DmrValidationError::RepeaterCallsignRequired)
        );

        let mut hotspot = valid_input();
        hotspot.access_type = "hotspot".into();
        hotspot.repeater_callsign.clear();
        assert_eq!(
            DmrMetadata::from_input(hotspot),
            Err(DmrValidationError::HotspotRequired)
        );
    }

    #[test]
    fn allows_open_network_names_and_simplex() {
        let mut input = valid_input();
        input.network = "Local experimental network".into();
        input.access_type = "simplex".into();
        input.repeater_callsign.clear();

        let metadata = DmrMetadata::from_input(input).unwrap();
        assert_eq!(metadata.access_type, DmrAccessType::Simplex);
        assert_eq!(
            metadata.network.as_deref(),
            Some("Local experimental network")
        );
    }

    #[test]
    fn rejects_ids_above_the_24_bit_ceiling_and_signed_numbers() {
        for (field, value, expected) in [
            ("remote", "16777216", DmrValidationError::InvalidDmrId),
            ("remote", "+7241234", DmrValidationError::InvalidDmrId),
            (
                "talkgroup",
                "4294967295",
                DmrValidationError::InvalidTalkgroup,
            ),
        ] {
            let mut input = valid_input();
            match field {
                "remote" => input.remote_dmr_id = value.into(),
                _ => input.talkgroup = value.into(),
            }
            assert_eq!(DmrMetadata::from_input(input), Err(expected));
        }

        let mut input = valid_input();
        input.remote_dmr_id = MAX_DMR_ID.to_string();
        assert!(DmrMetadata::from_input(input).is_ok());
    }

    #[test]
    fn clears_fields_incompatible_with_access_type() {
        // Simplex retains neither repeater nor hotspot (finding 27).
        let mut simplex = valid_input();
        simplex.access_type = "simplex".into();
        simplex.hotspot = "home hotspot".into();
        let metadata = DmrMetadata::from_input(simplex).unwrap();
        assert_eq!(metadata.repeater_callsign, None);
        assert_eq!(metadata.hotspot, None);

        // Repeater drops a stale hotspot; hotspot drops a stale repeater.
        let mut repeater = valid_input();
        repeater.hotspot = "stale".into();
        assert_eq!(DmrMetadata::from_input(repeater).unwrap().hotspot, None);

        let mut hotspot = valid_input();
        hotspot.access_type = "hotspot".into();
        hotspot.hotspot = "home".into();
        let metadata = DmrMetadata::from_input(hotspot).unwrap();
        assert_eq!(metadata.repeater_callsign, None);
        assert_eq!(metadata.hotspot.as_deref(), Some("home"));
    }

    #[test]
    fn rejects_control_and_overlong_text() {
        let mut network = valid_input();
        network.network = "Brand\u{7}Meister".into();
        assert_eq!(
            DmrMetadata::from_input(network),
            Err(DmrValidationError::InvalidNetwork)
        );

        let mut repeater = valid_input();
        repeater.repeater_callsign = "<EOR>".into();
        assert_eq!(
            DmrMetadata::from_input(repeater),
            Err(DmrValidationError::InvalidRepeaterCallsign)
        );

        let mut notes = valid_input();
        notes.notes = "a".repeat(10_001);
        assert_eq!(
            DmrMetadata::from_input(notes),
            Err(DmrValidationError::InvalidNotes)
        );
    }
}
