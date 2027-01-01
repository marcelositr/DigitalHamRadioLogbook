use super::*;

/// Marker written after the first successful database open. Its presence
/// distinguishes "first run" from "the database file disappeared": without
/// it, a moved/deleted database (or a changed `XDG_DATA_HOME`) would open
/// as a silently empty logbook.
pub(crate) const INSTALLATION_MARKER_FILE: &str = "installation.marker";
pub(crate) const DATABASE_FILE: &str = "logbook.sqlite3";
/// Must match `SNAPSHOT_DIRECTORY` in `database/repository/backup.rs`.
pub(crate) const SNAPSHOT_DIRECTORY: &str = "snapshots";

pub(crate) fn config_path() -> Result<PathBuf, Box<dyn Error>> {
    let config_home = xdg_home("XDG_CONFIG_HOME", ".config")?;
    Ok(config_home.join("digital-ham-log/config.toml"))
}

pub(crate) fn database_path() -> Result<PathBuf, Box<dyn Error>> {
    let data_home = xdg_home("XDG_DATA_HOME", ".local/share")?;
    let application_directory = data_home.join("digital-ham-log");
    ensure_private_application_directory(&application_directory)?;
    let database = application_directory.join(DATABASE_FILE);
    check_database_location(&database)?;
    Ok(database)
}

pub(crate) fn installation_marker_path(database_path: &Path) -> PathBuf {
    database_path.with_file_name(INSTALLATION_MARKER_FILE)
}

/// Record that this installation has a database, after a successful open.
/// Idempotent; a symlinked marker is refused rather than followed.
pub(crate) fn mark_installation(database_path: &Path) -> Result<(), Box<dyn Error>> {
    let marker = installation_marker_path(database_path);
    match fs::symlink_metadata(&marker) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(format!(
                    "refusing to use symlinked installation marker {}",
                    marker.display()
                )
                .into());
            }
            return Ok(());
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(Box::new(error)),
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(&marker) {
        Ok(mut file) => {
            let created = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0);
            writeln!(
                file,
                "digital-ham-radio-logbook {}\ninstalled_at_utc={created}",
                env!("CARGO_PKG_VERSION")
            )?;
            file.sync_all()?;
            Ok(())
        }
        // Another process marked it first; that is fine.
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(Box::new(error)),
    }
}

/// Validate the database location before opening:
/// - a symlink (or non-regular file) where the database should be is
///   refused, so the logbook is never silently redirected;
/// - an existing database (re)creates the installation marker, which also
///   covers installations from before the marker existed;
/// - a missing database with a marker (or leftover snapshots) means the
///   file disappeared and is reported, instead of opening an empty
///   logbook as if it were the first run.
fn check_database_location(database: &Path) -> Result<(), Box<dyn Error>> {
    let marker = installation_marker_path(database);
    if let Ok(metadata) = fs::symlink_metadata(&marker) {
        if metadata.file_type().is_symlink() {
            return Err(format!(
                "refusing to use symlinked installation marker {}",
                marker.display()
            )
            .into());
        }
    }

    match fs::symlink_metadata(database) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(format!(
                    "refusing to open symlinked database {}; \
                     move the real database file there or restore a backup",
                    database.display()
                )
                .into());
            }
            if !metadata.is_file() {
                return Err(format!("database path {} is not a file", database.display()).into());
            }
            mark_installation(database)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            if marker.exists() || has_snapshots(database) {
                return Err(format!(
                    "the logbook database {} is missing, but this installation \
                     already had one (marker {}). Restore a backup or a snapshot \
                     from the {} directory, or delete the marker to start with \
                     an empty logbook.",
                    database.display(),
                    marker.display(),
                    SNAPSHOT_DIRECTORY
                )
                .into());
            }
            // First run: the marker is written after the first successful
            // open (see mark_installation), so a failed first open does not
            // turn into a false "database disappeared" on the next start.
            Ok(())
        }
        Err(error) => Err(Box::new(error)),
    }
}

fn has_snapshots(database: &Path) -> bool {
    let Some(directory) = database.parent() else {
        return false;
    };
    let snapshots = directory.join(SNAPSHOT_DIRECTORY);
    fs::read_dir(snapshots).is_ok_and(|mut entries| entries.next().is_some())
}

/// Create the application data directory if needed, refuse a symlink in
/// its place, and restrict it to the owner (0700) on Unix. Ancestors
/// (HOME, XDG base) may legitimately be symlinks and are not checked;
/// only the components this application owns are.
fn ensure_private_application_directory(directory: &Path) -> Result<(), Box<dyn Error>> {
    match fs::symlink_metadata(directory) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(format!(
                    "refusing to use symlinked application directory {}",
                    directory.display()
                )
                .into());
            }
            if !metadata.is_dir() {
                return Err(format!("{} is not a directory", directory.display()).into());
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(directory)?;
            // Re-check after creation: what was created must be a real
            // directory, not a symlink planted in between.
            let metadata = fs::symlink_metadata(directory)?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(format!(
                    "refusing to use application directory {}",
                    directory.display()
                )
                .into());
            }
        }
        Err(error) => return Err(Box::new(error)),
    }
    restrict_directory_permissions(directory)
}

#[cfg(unix)]
fn restrict_directory_permissions(directory: &Path) -> Result<(), Box<dyn Error>> {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).map_err(|error| {
        format!(
            "could not restrict application directory {} to 0700: {error}",
            directory.display()
        )
        .into()
    })
}

#[cfg(not(unix))]
fn restrict_directory_permissions(_directory: &Path) -> Result<(), Box<dyn Error>> {
    Ok(())
}

/// Normalize a path typed by the user (ADIF import/export, backup) the
/// same way everywhere (audit finding 35):
/// - surrounding whitespace is ignored;
/// - `~` and `~/...` expand to the home directory;
/// - `~user/...` is refused with its own message instead of being
///   treated as a literal relative directory named `~user`;
/// - a relative path is made absolute against the current directory, so
///   import, export and backup resolve it identically instead of export
///   and backup failing later with a misleading "destination directory
///   does not exist";
/// - `.` and `..` components are folded lexically (no filesystem access,
///   symlinks are not resolved).
///
/// The input is text from the UI, so it is UTF-8 by construction; paths
/// picked in a file dialog that are not UTF-8 are rejected in
/// `file_dialogs` before they can reach a text field.
pub(crate) fn normalize_user_path(input: &str) -> Result<PathBuf, Box<dyn Error>> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Enter a file path".into());
    }
    let expanded = if input == "~" || input.starts_with("~/") {
        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .ok_or("cannot expand ~ because HOME is not set to an absolute path")?;
        match input.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => home,
        }
    } else if input.starts_with('~') {
        return Err(
            "paths starting with ~user are not supported; use ~/ or an absolute path".into(),
        );
    } else {
        PathBuf::from(input)
    };
    let absolute = if expanded.is_absolute() {
        expanded
    } else {
        env::current_dir()
            .map_err(|error| -> Box<dyn Error> {
                format!("cannot resolve the relative path {input:?}: {error}").into()
            })?
            .join(expanded)
    };
    Ok(fold_dot_components(&absolute))
}

fn fold_dot_components(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut folded = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                // Lexical fold only: at the root there is nowhere to go.
                folded.pop();
            }
            other => folded.push(other.as_os_str()),
        }
    }
    folded
}

fn xdg_home(variable: &str, fallback: &str) -> Result<PathBuf, Box<dyn Error>> {
    if let Some(path) = env::var_os(variable).filter(|path| !path.is_empty()) {
        let path = PathBuf::from(path);
        if path.is_absolute() {
            return Ok(path);
        }
    }

    let home = env::var_os("HOME").ok_or("HOME is not defined")?;
    let home = PathBuf::from(home);
    if !home.is_absolute() {
        return Err("HOME must be an absolute path".into());
    }
    Ok(home.join(fallback))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::sync::{Mutex, OnceLock};

    static ENVIRONMENT_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

    struct EnvironmentGuard {
        values: Vec<(&'static str, Option<OsString>)>,
    }

    impl EnvironmentGuard {
        fn set(values: &[(&'static str, Option<&std::ffi::OsStr>)]) -> Self {
            let previous = values
                .iter()
                .map(|(name, _)| (*name, env::var_os(name)))
                .collect();
            for (name, value) in values {
                match value {
                    Some(value) => env::set_var(name, value),
                    None => env::remove_var(name),
                }
            }
            Self { values: previous }
        }
    }

    impl Drop for EnvironmentGuard {
        fn drop(&mut self) {
            for (name, value) in &self.values {
                match value {
                    Some(value) => env::set_var(name, value),
                    None => env::remove_var(name),
                }
            }
        }
    }

    #[test]
    fn uses_absolute_xdg_paths_with_spaces_and_unicode() {
        let _lock = ENVIRONMENT_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap();
        let root = std::env::temp_dir().join("DHRL Configuração Rádio 日本");
        let config = root.join("config home");
        let data = root.join("data home");
        let _guard = EnvironmentGuard::set(&[
            ("XDG_CONFIG_HOME", Some(config.as_os_str())),
            ("XDG_DATA_HOME", Some(data.as_os_str())),
            ("HOME", None),
        ]);

        assert_eq!(
            config_path().unwrap(),
            config.join("digital-ham-log/config.toml")
        );
        assert_eq!(
            database_path().unwrap(),
            data.join("digital-ham-log/logbook.sqlite3")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ignores_relative_xdg_paths_and_uses_absolute_home_fallbacks() {
        let _lock = ENVIRONMENT_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap();
        let home = std::env::temp_dir().join("dhrl-xdg-fallback");
        let _guard = EnvironmentGuard::set(&[
            (
                "XDG_CONFIG_HOME",
                Some(std::ffi::OsStr::new("relative-config")),
            ),
            ("XDG_DATA_HOME", Some(std::ffi::OsStr::new("relative-data"))),
            ("HOME", Some(home.as_os_str())),
        ]);

        assert_eq!(
            config_path().unwrap(),
            home.join(".config/digital-ham-log/config.toml")
        );
        assert_eq!(
            database_path().unwrap(),
            home.join(".local/share/digital-ham-log/logbook.sqlite3")
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn rejects_missing_empty_or_relative_home_without_absolute_xdg_paths() {
        let _lock = ENVIRONMENT_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap();
        for home in [
            None,
            Some(std::ffi::OsStr::new("")),
            Some(std::ffi::OsStr::new("relative")),
        ] {
            let _guard = EnvironmentGuard::set(&[
                ("XDG_CONFIG_HOME", None),
                ("XDG_DATA_HOME", None),
                ("HOME", home),
            ]);
            assert!(config_path().is_err());
            assert!(database_path().is_err());
        }
    }

    #[test]
    fn database_path_rejects_a_file_where_the_application_directory_should_be() {
        let _lock = ENVIRONMENT_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap();
        let root = std::env::temp_dir().join(format!("dhrl-xdg-file-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("digital-ham-log"), b"not a directory").unwrap();
        let _guard =
            EnvironmentGuard::set(&[("XDG_DATA_HOME", Some(root.as_os_str())), ("HOME", None)]);

        assert!(database_path().is_err());
        fs::remove_dir_all(root).unwrap();
    }

    fn unique_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "dhrl-paths-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn missing_database_with_marker_is_an_error_not_an_empty_logbook() {
        let _lock = ENVIRONMENT_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap();
        let root = unique_root("disappeared");
        let application = root.join("digital-ham-log");
        fs::create_dir_all(&application).unwrap();
        fs::write(application.join(INSTALLATION_MARKER_FILE), b"marker").unwrap();
        let _guard =
            EnvironmentGuard::set(&[("XDG_DATA_HOME", Some(root.as_os_str())), ("HOME", None)]);

        let error = database_path().unwrap_err().to_string();
        assert!(error.contains("is missing"), "{error}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn existing_database_creates_the_marker_for_older_installations() {
        let _lock = ENVIRONMENT_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap();
        let root = unique_root("existing");
        let application = root.join("digital-ham-log");
        fs::create_dir_all(&application).unwrap();
        fs::write(application.join(DATABASE_FILE), b"db").unwrap();
        let _guard =
            EnvironmentGuard::set(&[("XDG_DATA_HOME", Some(root.as_os_str())), ("HOME", None)]);

        let database = database_path().unwrap();
        assert!(installation_marker_path(&database).exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_database_or_application_directory_is_refused() {
        let _lock = ENVIRONMENT_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap();

        let root = unique_root("symlink-db");
        let application = root.join("digital-ham-log");
        fs::create_dir_all(&application).unwrap();
        let elsewhere = root.join("elsewhere.sqlite3");
        fs::write(&elsewhere, b"db").unwrap();
        std::os::unix::fs::symlink(&elsewhere, application.join(DATABASE_FILE)).unwrap();
        {
            let _guard =
                EnvironmentGuard::set(&[("XDG_DATA_HOME", Some(root.as_os_str())), ("HOME", None)]);
            let error = database_path().unwrap_err().to_string();
            assert!(error.contains("symlinked database"), "{error}");
        }
        fs::remove_dir_all(&root).unwrap();

        let root = unique_root("symlink-dir");
        let real = root.join("real");
        fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, root.join("digital-ham-log")).unwrap();
        {
            let _guard =
                EnvironmentGuard::set(&[("XDG_DATA_HOME", Some(root.as_os_str())), ("HOME", None)]);
            let error = database_path().unwrap_err().to_string();
            assert!(error.contains("symlinked application directory"), "{error}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn application_directory_is_restricted_to_the_owner() {
        use std::os::unix::fs::PermissionsExt;

        let _lock = ENVIRONMENT_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap();
        let root = unique_root("mode");
        let _guard =
            EnvironmentGuard::set(&[("XDG_DATA_HOME", Some(root.as_os_str())), ("HOME", None)]);

        let database = database_path().unwrap();
        let mode = fs::metadata(database.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
        fs::remove_dir_all(root).unwrap();
    }

    /// Finding 35: typed paths normalize the same way for import,
    /// export and backup.
    #[test]
    fn normalize_user_path_expands_tilde_and_absolutizes_relative() {
        let _lock = ENVIRONMENT_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap();
        let home = std::env::temp_dir().join("dhrl-normalize-home");
        let _guard = EnvironmentGuard::set(&[("HOME", Some(home.as_os_str()))]);

        assert_eq!(
            normalize_user_path("~/logs/../log.adi").unwrap(),
            home.join("log.adi")
        );
        assert_eq!(normalize_user_path("~").unwrap(), home);
        assert_eq!(
            normalize_user_path("  /tmp/./a/../log.adi  ").unwrap(),
            PathBuf::from("/tmp/log.adi")
        );
        let relative = normalize_user_path("log.adi").unwrap();
        assert!(relative.is_absolute(), "{relative:?}");
        assert_eq!(
            relative,
            env::current_dir().unwrap().join("log.adi"),
            "relative resolves against the current directory, identically for every operation"
        );
        assert_eq!(
            normalize_user_path("../log.adi").unwrap(),
            env::current_dir()
                .unwrap()
                .parent()
                .unwrap()
                .join("log.adi")
        );

        let error = normalize_user_path("~other/log.adi")
            .unwrap_err()
            .to_string();
        assert!(error.contains("~user"), "{error}");
        assert!(normalize_user_path("   ").is_err());
    }

    #[test]
    fn normalize_user_path_refuses_tilde_without_absolute_home() {
        let _lock = ENVIRONMENT_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap();
        let _guard = EnvironmentGuard::set(&[("HOME", None)]);
        let error = normalize_user_path("~/log.adi").unwrap_err().to_string();
        assert!(error.contains("HOME"), "{error}");
        // Absolute paths do not need HOME.
        assert_eq!(
            normalize_user_path("/tmp/log.adi").unwrap(),
            PathBuf::from("/tmp/log.adi")
        );
    }
}
