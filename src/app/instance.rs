use super::*;

/// Single-instance guard based on a lockfile created with `create_new`
/// (no new dependency; `flock` would need libc).
///
/// The file holds the owner's pid. A second instance that finds the file
/// checks whether that pid is still alive via `/proc/<pid>`: alive means
/// refuse to start (two instances lose each other's config saves and QSO
/// edits); dead or unparseable means the previous instance crashed without
/// cleanup, so the stale file is removed and creation retried — the
/// `create_new` retry arbitrates between two reclaimers.
///
/// Known limits, accepted for a local desktop app: pid reuse can make a
/// stale lock look alive (refusing to start until the file is removed by
/// hand), and the check-then-remove reclaim has a small race that the
/// `create_new` retry closes for the loser. The lock is removed on drop,
/// but only if it still contains our pid, so a lock reclaimed by a newer
/// instance is never deleted by the old one.
#[derive(Debug)]
pub(crate) struct InstanceLock {
    path: PathBuf,
    pid: u32,
}

pub(crate) const INSTANCE_LOCK_FILE: &str = "instance.lock";

impl InstanceLock {
    /// Acquire the lock in `directory` (the application data directory,
    /// next to the database). Keep the returned guard alive for the whole
    /// process lifetime.
    pub(crate) fn acquire(directory: &Path) -> Result<Self, Box<dyn Error>> {
        let path = directory.join(INSTANCE_LOCK_FILE);
        let pid = std::process::id();
        for _ in 0..10 {
            match create_lock_file(&path, pid) {
                Ok(()) => return Ok(Self { path, pid }),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    match lock_owner(&path) {
                        Some(owner) if process_is_alive(owner) => {
                            return Err(format!(
                                "Digital Ham Radio Logbook is already running \
                                 (pid {owner}, lock {}). Close the other instance \
                                 first; if it is not running, delete the lock file.",
                                path.display()
                            )
                            .into());
                        }
                        _ => {
                            // Stale lock from a crashed instance. Remove
                            // and retry; if another reclaimer wins the
                            // create_new race we loop and see its live pid.
                            match fs::remove_file(&path) {
                                Ok(()) => continue,
                                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                                Err(error) => return Err(Box::new(error)),
                            }
                        }
                    }
                }
                Err(error) => return Err(Box::new(error)),
            }
        }
        Err("could not acquire the single-instance lock".into())
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        if lock_owner(&self.path) == Some(self.pid) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn create_lock_file(path: &Path, pid: u32) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    writeln!(file, "{pid}")?;
    file.sync_all()
}

fn lock_owner(path: &Path) -> Option<u32> {
    let contents = fs::read_to_string(path).ok()?;
    contents.trim().parse().ok()
}

#[cfg(unix)]
fn process_is_alive(pid: u32) -> bool {
    // /proc is Linux-specific; the application targets Linux desktops.
    // A pid that exists but belongs to another user still counts as alive.
    Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(not(unix))]
fn process_is_alive(_pid: u32) -> bool {
    // Without a portable liveness check, never steal a lock.
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary_directory(label: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "dhrl-instance-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn second_acquire_is_refused_while_the_owner_is_alive() {
        let directory = temporary_directory("alive");
        let lock = InstanceLock::acquire(&directory).unwrap();
        let error = InstanceLock::acquire(&directory).unwrap_err().to_string();
        assert!(error.contains("already running"), "{error}");
        drop(lock);
        // After a clean drop the lock is gone and can be taken again.
        let lock = InstanceLock::acquire(&directory).unwrap();
        drop(lock);
        fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn stale_lock_from_a_dead_pid_is_reclaimed() {
        let directory = temporary_directory("stale");
        // Find a pid that is certainly dead: spawn, wait, reuse its pid
        // unless the kernel already recycled it.
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let dead_pid = child.id();
        child.wait().unwrap();
        if process_is_alive(dead_pid) {
            fs::remove_dir_all(directory).unwrap();
            return;
        }
        fs::write(directory.join(INSTANCE_LOCK_FILE), format!("{dead_pid}\n")).unwrap();

        let lock = InstanceLock::acquire(&directory).unwrap();
        assert_eq!(
            lock_owner(&directory.join(INSTANCE_LOCK_FILE)),
            Some(std::process::id())
        );
        drop(lock);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn unparseable_lock_is_reclaimed() {
        let directory = temporary_directory("garbage");
        fs::write(directory.join(INSTANCE_LOCK_FILE), b"not a pid").unwrap();
        let lock = InstanceLock::acquire(&directory).unwrap();
        drop(lock);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn drop_does_not_remove_a_successors_lock() {
        let directory = temporary_directory("successor");
        let lock = InstanceLock::acquire(&directory).unwrap();
        // Simulate a successor having reclaimed the lock.
        fs::write(
            directory.join(INSTANCE_LOCK_FILE),
            format!("{}\n", std::process::id() + 1),
        )
        .unwrap();
        drop(lock);
        assert!(directory.join(INSTANCE_LOCK_FILE).exists());
        fs::remove_dir_all(directory).unwrap();
    }
}
