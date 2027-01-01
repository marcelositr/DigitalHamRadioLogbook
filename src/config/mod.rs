use std::error::Error;
use std::fmt::{Display, Formatter};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub station: StationConfig,
    #[serde(default)]
    pub external_links: ExternalLinksConfig,
    #[serde(default)]
    pub operational: OperationalConfig,
    #[serde(default)]
    pub appearance: AppearanceConfig,
}

pub const COLOR_SCHEME_SYSTEM: &str = "system";
pub const COLOR_SCHEME_LIGHT: &str = "light";
pub const COLOR_SCHEME_DARK: &str = "dark";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppearanceConfig {
    #[serde(default = "default_color_scheme")]
    pub color_scheme: String,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            color_scheme: default_color_scheme(),
        }
    }
}

impl AppearanceConfig {
    pub fn color_scheme_index(&self) -> i32 {
        match self.color_scheme.as_str() {
            COLOR_SCHEME_LIGHT => 1,
            COLOR_SCHEME_DARK => 2,
            _ => 0,
        }
    }

    pub fn set_color_scheme_index(&mut self, index: i32) {
        self.color_scheme = match index {
            1 => COLOR_SCHEME_LIGHT,
            2 => COLOR_SCHEME_DARK,
            _ => COLOR_SCHEME_SYSTEM,
        }
        .into();
    }
}

fn default_color_scheme() -> String {
    COLOR_SCHEME_SYSTEM.into()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationalConfig {
    #[serde(default)]
    pub active_page: i32,
    #[serde(default)]
    pub active_filter: i32,
    #[serde(default)]
    pub filters_expanded: bool,
    #[serde(default)]
    pub adif_import_directory: String,
    #[serde(default)]
    pub adif_export_directory: String,
    #[serde(default)]
    pub backup_directory: String,
}

impl OperationalConfig {
    pub fn sanitized_active_page(&self) -> i32 {
        if (0..=3).contains(&self.active_page) {
            self.active_page
        } else {
            0
        }
    }

    pub fn sanitized_active_filter(&self) -> i32 {
        if (0..=4).contains(&self.active_filter) {
            self.active_filter
        } else {
            0
        }
    }

    pub fn existing_directory(value: &str) -> Option<PathBuf> {
        let path = PathBuf::from(value);
        path.is_dir().then_some(path)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StationConfig {
    #[serde(default)]
    pub callsign: String,
}

pub const DEFAULT_CALLSIGN_URL: &str = "https://www.qrz.com/db/{callsign}";
pub const DEFAULT_GRID_URL: &str = "https://www.levinecentral.com/ham/grid_square.php?Grid={grid}";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalLinksConfig {
    #[serde(default = "default_callsign_url")]
    pub callsign_url: String,
    #[serde(default = "default_grid_url")]
    pub grid_url: String,
}

impl Default for ExternalLinksConfig {
    fn default() -> Self {
        Self {
            callsign_url: DEFAULT_CALLSIGN_URL.into(),
            grid_url: DEFAULT_GRID_URL.into(),
        }
    }
}

fn default_callsign_url() -> String {
    DEFAULT_CALLSIGN_URL.into()
}

fn default_grid_url() -> String {
    DEFAULT_GRID_URL.into()
}

impl AppConfig {
    pub fn set_callsign(&mut self, callsign: impl Into<String>) -> Result<(), ConfigError> {
        let callsign = callsign.into().trim().to_uppercase();
        if callsign.is_empty() {
            return Err(ConfigError::EmptyCallsign);
        }
        self.station.callsign = callsign;
        Ok(())
    }

    pub fn set_external_links(
        &mut self,
        callsign_url: impl Into<String>,
        grid_url: impl Into<String>,
    ) -> Result<(), ConfigError> {
        let callsign_url = callsign_url.into().trim().to_owned();
        let grid_url = grid_url.into().trim().to_owned();
        validate_url_template(&callsign_url, "{callsign}")?;
        validate_url_template(&grid_url, "{grid}")?;
        self.external_links = ExternalLinksConfig {
            callsign_url,
            grid_url,
        };
        Ok(())
    }
}

pub fn expand_url_template(
    template: &str,
    placeholder: &'static str,
    value: &str,
) -> Result<String, ConfigError> {
    validate_url_template(template, placeholder)?;
    Ok(template.replace(placeholder, &urlencoding::encode(value)))
}

/// Host (with port, if present) of a lookup URL template, for showing the
/// user which site is about to open in the browser.
pub fn url_template_host(template: &str, placeholder: &'static str) -> Result<String, ConfigError> {
    Ok(parse_url_template(template, placeholder)?
        .authority
        .to_owned())
}

struct ParsedUrlTemplate<'a> {
    authority: &'a str,
}

/// Parse a lookup URL template for real instead of checking a prefix
/// (audit finding 36). Rules:
/// - scheme is `http` or `https` (case-insensitive);
/// - the authority is a plain host with an optional port: no userinfo
///   (`user@host` can disguise the real destination), no placeholder;
/// - the placeholder appears at least once, only in the path or query
///   (never in the authority or the fragment, where it would not reach
///   the server as intended);
/// - no spaces, controls, backslashes or other characters a browser
///   would silently reinterpret, and every `%` starts a valid escape.
fn parse_url_template<'a>(
    template: &'a str,
    placeholder: &'static str,
) -> Result<ParsedUrlTemplate<'a>, ConfigError> {
    let invalid = |reason: &'static str| ConfigError::InvalidUrlTemplate(reason);

    if template
        .chars()
        .any(|character| character.is_control() || character == ' ' || character == '\u{7f}')
    {
        return Err(invalid("URL must not contain spaces or control characters"));
    }
    if template.contains('\\') {
        return Err(invalid(
            "URL must not contain backslashes; use forward slashes",
        ));
    }

    let lower = template.to_ascii_lowercase();
    let rest = if let Some(rest) = lower.strip_prefix("https://") {
        &template[template.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("http://") {
        &template[template.len() - rest.len()..]
    } else {
        return Err(ConfigError::InvalidUrlScheme);
    };

    // Authority runs until the first path/query/fragment delimiter.
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path_and_query) = rest.split_at(authority_end);
    if authority.is_empty() {
        return Err(invalid("URL must contain a host name"));
    }
    if authority.contains('@') {
        return Err(invalid(
            "URL must not contain userinfo (user@host); put only the host name",
        ));
    }
    validate_authority(authority)?;

    if !template.contains(placeholder) {
        return Err(ConfigError::MissingPlaceholder(placeholder));
    }
    // The placeholder is only meaningful where the server receives it.
    let fragment_start = path_and_query.find('#').unwrap_or(path_and_query.len());
    let (path_query, fragment) = path_and_query.split_at(fragment_start);
    if !path_query.contains(placeholder) {
        return Err(invalid(
            "placeholder must be in the URL path or query, not in the host or fragment",
        ));
    }
    if fragment.contains(placeholder) {
        return Err(invalid(
            "placeholder must be in the URL path or query, not in the fragment",
        ));
    }
    // Any other brace is a typo (e.g. the wrong placeholder), not a URL.
    let without_placeholders = path_query.replace(placeholder, "");
    if without_placeholders.contains(['{', '}']) || fragment.contains(['{', '}']) {
        return Err(invalid("URL contains an unknown {placeholder}"));
    }
    if path_and_query.contains(['"', '<', '>', '^', '`', '|']) {
        return Err(invalid("URL contains characters that are not allowed"));
    }
    validate_percent_escapes(path_and_query)?;
    Ok(ParsedUrlTemplate { authority })
}

fn validate_authority(authority: &str) -> Result<(), ConfigError> {
    let invalid = |reason: &'static str| ConfigError::InvalidUrlTemplate(reason);
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        // Bracketed IPv6 literal, optionally followed by :port.
        let Some(close) = rest.find(']') else {
            return Err(invalid("IPv6 host in URL is missing its closing ]"));
        };
        let (host, after) = rest.split_at(close);
        if host.is_empty()
            || !host
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return Err(invalid("IPv6 host in URL is not valid"));
        }
        match after.strip_prefix("]:") {
            Some(port) => (host, Some(port)),
            None if after == "]" => (host, None),
            None => return Err(invalid("unexpected characters after IPv6 host in URL")),
        }
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    if let Some(port) = port {
        let valid_port = !port.is_empty()
            && port.chars().all(|c| c.is_ascii_digit())
            && port
                .parse::<u32>()
                .is_ok_and(|value| (1..=65535).contains(&value));
        if !valid_port {
            return Err(invalid("port in URL must be a number between 1 and 65535"));
        }
    }
    if authority.starts_with('[') {
        return Ok(());
    }
    // Registered name: dot-separated labels of letters, digits, hyphens
    // and underscores (the last for intranet names). No percent-encoding,
    // no placeholder, no empty or hyphen-edged label.
    if host.is_empty() || host.len() > 253 {
        return Err(invalid("host name in URL is not valid"));
    }
    for label in host.split('.') {
        let valid_label = !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid_label {
            return Err(invalid("host name in URL is not valid"));
        }
    }
    Ok(())
}

fn validate_percent_escapes(value: &str) -> Result<(), ConfigError> {
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let escape = bytes.get(index + 1..index + 3);
            let valid =
                escape.is_some_and(|digits| digits.iter().all(|digit| digit.is_ascii_hexdigit()));
            if !valid {
                return Err(ConfigError::InvalidUrlTemplate(
                    "URL contains an invalid % escape",
                ));
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    Ok(())
}

fn validate_url_template(template: &str, placeholder: &'static str) -> Result<(), ConfigError> {
    parse_url_template(template, placeholder).map(|_| ())
}

/// Result of loading the configuration: the configuration itself plus a
/// user-visible warning when loading had to recover (see [`load`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConfig {
    pub config: AppConfig,
    pub warning: Option<String>,
}

/// Load the configuration, recovering from a corrupt file instead of
/// aborting startup (audit finding 17): a file that does not parse (bad
/// TOML, wrong types, invalid UTF-8) is renamed to
/// `<name>.corrupt-<epoch-seconds>` next to the original — following a
/// symlink to its target, so a dotfiles link survives — and the
/// application continues with defaults plus a warning naming the
/// quarantined file. A missing file is a first run and also yields
/// defaults. Other I/O errors (permissions, ...) are returned: silently
/// starting from defaults there would overwrite the real configuration
/// on the first save.
pub fn load(path: &Path) -> Result<LoadedConfig, Box<dyn Error>> {
    let contents = match fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LoadedConfig {
                config: AppConfig::default(),
                warning: None,
            });
        }
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            // Not valid UTF-8: same recovery as unparsable TOML.
            return quarantine_corrupt_config(
                path,
                &format!("it is not valid UTF-8 text ({error})"),
            );
        }
        Err(error) => return Err(error.into()),
    };
    match toml::from_str(&contents) {
        Ok(config) => Ok(LoadedConfig {
            config,
            warning: None,
        }),
        Err(error) => quarantine_corrupt_config(path, &error.to_string()),
    }
}

fn quarantine_corrupt_config(path: &Path, reason: &str) -> Result<LoadedConfig, Box<dyn Error>> {
    let target = resolve_symlink_target(path)?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    // Find a free quarantine name; never overwrite an earlier quarantine.
    let mut quarantine = quarantine_path(&target, timestamp, 0);
    let mut suffix = 0_u32;
    while quarantine.exists() {
        suffix = suffix.saturating_add(1);
        quarantine = quarantine_path(&target, timestamp, suffix);
    }
    fs::rename(&target, &quarantine).map_err(|error| -> Box<dyn Error> {
        format!(
            "configuration file {} is corrupt ({reason}) and could not be \
             moved aside to {}: {error}. Fix or remove the file and restart.",
            target.display(),
            quarantine.display()
        )
        .into()
    })?;
    crate::logging::error(&format!(
        "corrupt configuration quarantined: {} -> {} ({reason})",
        target.display(),
        quarantine.display()
    ));
    Ok(LoadedConfig {
        config: AppConfig::default(),
        warning: Some(format!(
            "The configuration file was corrupt and was moved to {}. \
             Started with default settings; your logbook was not touched.",
            quarantine.display()
        )),
    })
}

fn quarantine_path(target: &Path, timestamp: u64, suffix: u32) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    if suffix == 0 {
        name.push(format!(".corrupt-{timestamp}"));
    } else {
        name.push(format!(".corrupt-{timestamp}-{suffix}"));
    }
    PathBuf::from(name)
}

/// Follow a symlink chain to the file that should actually be read or
/// written, including a dangling final link (whose target does not exist
/// yet). Saving through the resolved target keeps a dotfiles symlink a
/// symlink instead of replacing it with a local file (audit finding 34).
fn resolve_symlink_target(path: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let mut current = path.to_path_buf();
    // Same order of magnitude as the kernel's ELOOP limit.
    for _ in 0..40 {
        match fs::read_link(&current) {
            Ok(target) => {
                current = if target.is_absolute() {
                    target
                } else {
                    match current.parent() {
                        Some(parent) => parent.join(target),
                        None => target,
                    }
                };
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // Either `current` does not exist (not a link, or the
                // dangling target we were looking for) — but a dangling
                // link itself is reported by read_link, not here, so a
                // NotFound means we have reached the real destination.
                // Distinguish "path is a dangling symlink" (read_link
                // would have succeeded) from a plain missing file: both
                // end the walk at `current`.
                return Ok(current);
            }
            Err(_) => {
                // Not a symlink (EINVAL on Unix): the walk is done.
                return Ok(current);
            }
        }
    }
    Err(format!("configuration path {} is a symlink loop", path.display()).into())
}

/// Save the configuration atomically (temporary file + rename, `0600`).
///
/// - If `path` is a symlink (e.g. managed by a dotfiles repository), the
///   resolved target is written and the link is preserved, even when the
///   target does not exist yet (audit finding 34).
/// - Keys present in the existing file but unknown to this version —
///   written by a newer version before a downgrade — are preserved
///   instead of being silently dropped (audit finding 38). Known keys
///   always take the new values. Comments are not preserved; the file
///   is regenerated, as before.
pub fn save(path: &Path, config: &AppConfig) -> Result<(), Box<dyn Error>> {
    let target = resolve_symlink_target(path)?;
    let parent = target
        .parent()
        .ok_or("configuration path has no parent directory")?
        .to_path_buf();
    fs::create_dir_all(&parent)?;
    let temporary_path = temporary_path(&target)?;
    let contents = render_config(&target, config)?;

    let result = (|| -> Result<(), Box<dyn Error>> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary_path)?;
        set_private_file_permissions(&file)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary_path, &target)?;
        sync_parent_directory(&parent)?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temporary_path);
    }
    result
}

/// Serialize `config`, merging in unknown keys from the file currently
/// at `target` (see [`save`]).
fn render_config(target: &Path, config: &AppConfig) -> Result<String, Box<dyn Error>> {
    let mut document = match toml::Value::try_from(config) {
        Ok(toml::Value::Table(table)) => table,
        Ok(_) => return Err("configuration did not serialize to a TOML table".into()),
        Err(error) => return Err(error.into()),
    };
    match fs::read_to_string(target) {
        Ok(existing) => match existing.parse::<toml::Table>() {
            Ok(existing) => merge_unknown_keys(existing, &mut document),
            Err(error) => {
                // The file on disk no longer parses (edited mid-run?).
                // Saving the known configuration still beats refusing to
                // save at all, but say so in the log.
                crate::logging::error(&format!(
                    "existing configuration {} does not parse ({error}); \
                     saving without preserving unknown keys",
                    target.display()
                ));
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            crate::logging::error(&format!(
                "could not read existing configuration {} ({error}); \
                 saving without preserving unknown keys",
                target.display()
            ));
        }
    }
    Ok(toml::to_string_pretty(&toml::Value::Table(document))?)
}

/// Copy every key of `existing` that `document` does not know into
/// `document`, recursing into tables both sides have. A key known to
/// this version always keeps the new value, even if the old one had a
/// different shape.
fn merge_unknown_keys(existing: toml::Table, document: &mut toml::Table) {
    for (key, existing_value) in existing {
        match document.get_mut(&key) {
            None => {
                document.insert(key, existing_value);
            }
            Some(toml::Value::Table(document_table)) => {
                if let toml::Value::Table(existing_table) = existing_value {
                    merge_unknown_keys(existing_table, document_table);
                }
            }
            Some(_) => {}
        }
    }
}

fn temporary_path(path: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("configuration filename is invalid")?;
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    Ok(path.with_file_name(format!(".{file_name}.{}.{}.tmp", std::process::id(), nonce)))
}

#[cfg(unix)]
fn set_private_file_permissions(file: &std::fs::File) -> Result<(), Box<dyn Error>> {
    use std::os::unix::fs::PermissionsExt;

    let mut permissions = file.metadata()?.permissions();
    permissions.set_mode(0o600);
    file.set_permissions(permissions)?;
    Ok(())
}

#[cfg(not(unix))]
fn set_private_file_permissions(_file: &std::fs::File) -> Result<(), Box<dyn Error>> {
    Ok(())
}

#[cfg(unix)]
fn sync_parent_directory(parent: &Path) -> Result<(), Box<dyn Error>> {
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn sync_parent_directory(_parent: &Path) -> Result<(), Box<dyn Error>> {
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    EmptyCallsign,
    InvalidUrlScheme,
    MissingPlaceholder(&'static str),
    InvalidUrlTemplate(&'static str),
}

impl Display for ConfigError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyCallsign => formatter.write_str("Local station callsign is required"),
            Self::InvalidUrlScheme => {
                formatter.write_str("Lookup URL must start with http:// or https://")
            }
            Self::MissingPlaceholder(placeholder) => {
                write!(formatter, "Lookup URL must contain {placeholder}")
            }
            Self::InvalidUrlTemplate(reason) => formatter.write_str(reason),
        }
    }
}

impl Error for ConfigError {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn normalizes_and_validates_callsign() {
        let mut config = AppConfig::default();
        config.set_callsign(" pu2xyz ").unwrap();
        assert_eq!(config.station.callsign, "PU2XYZ");
        assert_eq!(config.set_callsign(""), Err(ConfigError::EmptyCallsign));
    }

    #[test]
    fn validates_and_expands_external_link_templates() {
        let mut config = AppConfig::default();
        config
            .set_external_links(
                "https://example.com/call/{callsign}",
                "https://example.com/grid?q={grid}",
            )
            .unwrap();
        assert_eq!(
            expand_url_template(&config.external_links.callsign_url, "{callsign}", "PU2/ABC")
                .unwrap(),
            "https://example.com/call/PU2%2FABC"
        );
        assert_eq!(
            config.set_external_links("file:///{callsign}", DEFAULT_GRID_URL),
            Err(ConfigError::InvalidUrlScheme)
        );
        assert_eq!(
            config.set_external_links("https://example.com/call", DEFAULT_GRID_URL),
            Err(ConfigError::MissingPlaceholder("{callsign}"))
        );
    }

    #[test]
    fn old_configuration_uses_new_section_defaults() {
        let config: AppConfig = toml::from_str("[station]\ncallsign = 'PY2ABC'\n").unwrap();
        assert_eq!(config.external_links, ExternalLinksConfig::default());
        assert_eq!(config.operational, OperationalConfig::default());
        assert_eq!(config.appearance, AppearanceConfig::default());
    }

    #[test]
    fn appearance_defaults_to_system_and_sanitizes_unknown_values() {
        let mut appearance = AppearanceConfig::default();
        assert_eq!(appearance.color_scheme, COLOR_SCHEME_SYSTEM);
        assert_eq!(appearance.color_scheme_index(), 0);

        appearance.set_color_scheme_index(1);
        assert_eq!(appearance.color_scheme, COLOR_SCHEME_LIGHT);
        assert_eq!(appearance.color_scheme_index(), 1);

        appearance.set_color_scheme_index(2);
        assert_eq!(appearance.color_scheme, COLOR_SCHEME_DARK);
        assert_eq!(appearance.color_scheme_index(), 2);

        appearance.color_scheme = "unexpected".into();
        assert_eq!(appearance.color_scheme_index(), 0);

        appearance.set_color_scheme_index(99);
        assert_eq!(appearance.color_scheme, COLOR_SCHEME_SYSTEM);
    }

    #[test]
    fn sanitizes_operational_navigation_values_and_directories() {
        let mut operational = OperationalConfig {
            active_page: 99,
            active_filter: -1,
            ..Default::default()
        };
        assert_eq!(operational.sanitized_active_page(), 0);
        assert_eq!(operational.sanitized_active_filter(), 0);
        assert!(OperationalConfig::existing_directory("/path/that/does/not/exist").is_none());

        operational.active_page = 3;
        operational.active_filter = 4;
        assert_eq!(operational.sanitized_active_page(), 3);
        assert_eq!(operational.sanitized_active_filter(), 4);
    }

    #[test]
    fn saves_and_loads_configuration_atomically() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!("dhrl-config-test-{suffix}"));
        let path = directory.join("config.toml");
        let mut config = AppConfig::default();
        config.set_callsign("PY2ABC").unwrap();
        config.appearance.set_color_scheme_index(2);
        config.operational = OperationalConfig {
            active_page: 2,
            active_filter: 1,
            filters_expanded: true,
            adif_import_directory: "/tmp/import".into(),
            adif_export_directory: "/tmp/export".into(),
            backup_directory: "/tmp/backup".into(),
        };

        save(&path, &config).unwrap();
        assert_eq!(load(&path).unwrap().config, config);
        fs::remove_dir_all(directory).unwrap();
    }

    fn unique_directory(label: &str) -> PathBuf {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("dhrl-{label}-{}-{suffix}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    /// Finding 17: a corrupt config must not abort startup. It is moved
    /// aside untouched, defaults are used and the warning names the
    /// quarantined file.
    #[test]
    fn corrupt_configuration_is_quarantined_and_defaults_are_used() {
        let directory = unique_directory("invalid-config");
        let path = directory.join("config.toml");

        for contents in ["[station", "[station]\ncallsign = 42"] {
            fs::write(&path, contents).unwrap();
            let loaded = load(&path).unwrap();
            assert_eq!(loaded.config, AppConfig::default());
            let warning = loaded.warning.expect("quarantine must warn");
            assert!(warning.contains(".corrupt-"), "{warning}");
            assert!(!path.exists(), "corrupt file must be moved aside");
            // The original bytes survive in exactly one quarantine file.
            let quarantined: Vec<_> = fs::read_dir(&directory)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|entry| {
                    entry
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().contains(".corrupt-"))
                })
                .collect();
            assert_eq!(quarantined.len(), 1);
            assert_eq!(fs::read_to_string(&quarantined[0]).unwrap(), contents);
            fs::remove_file(&quarantined[0]).unwrap();
        }

        // Invalid UTF-8 gets the same recovery, not a startup abort.
        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.config, AppConfig::default());
        assert!(loaded.warning.is_some());
        assert!(!path.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    /// Finding 34: saving through a symlink writes the target and keeps
    /// the link, including a relative link and a dangling one (the state
    /// left behind after a corrupt target was quarantined).
    #[cfg(unix)]
    #[test]
    fn save_resolves_symlink_and_writes_the_target() {
        let directory = unique_directory("config-symlink");
        let dotfiles = directory.join("dotfiles");
        fs::create_dir_all(&dotfiles).unwrap();
        let target = dotfiles.join("config.toml");
        fs::write(&target, "[station]\ncallsign = 'PY2ABC'\n").unwrap();
        let link = directory.join("config.toml");
        std::os::unix::fs::symlink("dotfiles/config.toml", &link).unwrap();

        let mut config = load(&link).unwrap().config;
        config.set_callsign("PU2XYZ").unwrap();
        save(&link, &config).unwrap();

        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the symlink itself must survive the save"
        );
        assert_eq!(load(&target).unwrap().config.station.callsign, "PU2XYZ");

        // Dangling link: the target is recreated, the link kept.
        fs::remove_file(&target).unwrap();
        save(&link, &config).unwrap();
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(load(&target).unwrap().config.station.callsign, "PU2XYZ");
        fs::remove_dir_all(directory).unwrap();
    }

    /// Finding 38: keys written by a newer version survive a save by
    /// this version (downgrade), at the top level, inside known sections
    /// and in unknown sections; known keys still take the new values.
    #[test]
    fn save_preserves_unknown_keys_from_a_newer_version() {
        let directory = unique_directory("config-unknown");
        let path = directory.join("config.toml");
        fs::write(
            &path,
            "future_flag = true\n\
             future_number = 7\n\
             [station]\n\
             callsign = 'PY2ABC'\n\
             future_station_key = 'keep me'\n\
             [future_section]\n\
             nested = [1, 2, 3]\n",
        )
        .unwrap();

        let mut config = load(&path).unwrap().config;
        assert_eq!(config.station.callsign, "PY2ABC");
        config.set_callsign("PU2XYZ").unwrap();
        save(&path, &config).unwrap();

        let saved: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
        assert_eq!(saved["future_flag"].as_bool(), Some(true));
        assert_eq!(saved["future_number"].as_integer(), Some(7));
        assert_eq!(
            saved["station"]["future_station_key"].as_str(),
            Some("keep me")
        );
        assert_eq!(saved["station"]["callsign"].as_str(), Some("PU2XYZ"));
        assert_eq!(
            saved["future_section"]["nested"].as_array().map(Vec::len),
            Some(3)
        );
        // And the preserved file still loads as the same known config.
        assert_eq!(load(&path).unwrap().config, config);
        fs::remove_dir_all(directory).unwrap();
    }

    /// Finding 36: the template is parsed, not prefix-checked.
    #[test]
    fn url_template_parsing_rejects_disguised_or_broken_urls() {
        let mut config = AppConfig::default();
        let rejected = [
            // No host at all.
            "http://",
            "https:///db/{callsign}",
            // Placeholder in the host or fragment.
            "https://{callsign}.example.com/",
            "https://example.com/db#{callsign}",
            // Userinfo disguising the real host.
            "https://www.qrz.com@evil.example/db/{callsign}",
            // Spaces, controls, backslashes.
            "https://example.com/db/ {callsign}",
            "https://example.com/db/\t{callsign}",
            "https://example.com\\db\\{callsign}",
            // Wrong/unknown placeholder and bad escapes.
            "https://example.com/db/{grid}",
            "https://example.com/db/{callsign}?x={other}",
            "https://example.com/db/{callsign}%zz",
            // Broken authority.
            "https://example.com:99999/db/{callsign}",
            "https://example.com:abc/db/{callsign}",
            "https://-bad-.example.com/db/{callsign}",
            "https://exa mple.com/db/{callsign}",
        ];
        for template in rejected {
            assert!(
                config
                    .set_external_links(template, DEFAULT_GRID_URL)
                    .is_err(),
                "must reject {template:?}"
            );
        }
        // The defaults and reasonable variants still pass, and the host
        // is available for the status line.
        assert_eq!(
            url_template_host(DEFAULT_CALLSIGN_URL, "{callsign}").unwrap(),
            "www.qrz.com"
        );
        assert_eq!(
            url_template_host("https://example.com:8443/db/{callsign}", "{callsign}").unwrap(),
            "example.com:8443"
        );
        config
            .set_external_links(
                "HTTPS://example.com/db/{callsign}?src=app",
                "http://localhost:8080/grid/{grid}",
            )
            .unwrap();
        assert_eq!(
            expand_url_template(&config.external_links.callsign_url, "{callsign}", "PY2ABC")
                .unwrap(),
            "HTTPS://example.com/db/PY2ABC?src=app"
        );
    }

    #[cfg(unix)]
    #[test]
    fn saved_configuration_uses_private_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!("dhrl-config-mode-{suffix}"));
        let path = directory.join("config.toml");
        save(&path, &AppConfig::default()).unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn saves_configuration_in_a_unicode_path_with_spaces() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!("Configuração Rádio 日本 {suffix}"));
        let path = directory.join("config.toml");
        let mut config = AppConfig::default();
        config.set_callsign("PY2ABC").unwrap();

        save(&path, &config).unwrap();
        assert_eq!(load(&path).unwrap().config, config);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn missing_configuration_uses_defaults() {
        let path = std::env::temp_dir().join("dhrl-nonexistent-config-test.toml");
        let _ = fs::remove_file(&path);
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.config, AppConfig::default());
        assert!(loaded.warning.is_none());
    }
}
