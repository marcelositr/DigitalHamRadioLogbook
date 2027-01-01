//! Background worker for heavy Tools operations (audit finding 16).
//!
//! ADIF preview/import/export, backup, health check, backup verification
//! and restore used to run synchronously inside Slint callbacks, freezing
//! the window for as long as the file or database took. They now run on a
//! spawned thread with their own `QsoRepository` connection (opened from
//! the database path inside the worker; the UI thread's `Rc` repository
//! never crosses threads) and deliver their result back through
//! `slint::invoke_from_event_loop` + `Weak` upgrade.
//!
//! Concurrency model, deliberately small:
//!
//! * **Single flight.** One job at a time across all Tools operations, so
//!   an import can never race a backup/restore on the same database. A
//!   repeated click while busy is refused (`spawn` returns `false`) and
//!   never executes twice; the UI also disables the buttons via the
//!   `tools-busy` property.
//! * **Generation token.** Every job carries a generation number.
//!   `invalidate` (e.g. the ADIF path was edited while a preview was
//!   running) bumps the generation and sets the cancellation flag, so the
//!   in-flight result is discarded as stale instead of being applied.
//! * **Cooperative cancellation.** `request_cancel` sets an atomic flag
//!   the job checks between stages via [`JobToken::check`]. Cancellation
//!   is only honored *before* the point of no return: an import already
//!   inside its transaction, a restore already swapping files, or an
//!   export/backup already publishing its file runs to completion and
//!   its real outcome is always delivered — discarding it would report
//!   "nothing happened" for a change that did happen (the same class of
//!   bug as finding 33). Pure read jobs (preview, health, verify) whose
//!   monolithic stage cannot be interrupted mid-way have their completed
//!   result discarded when cancellation was requested.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::*;

/// The Tools operations that run on the worker thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobKind {
    AdifPreview,
    AdifImport,
    AdifExport,
    Backup,
    Health,
    VerifyBackup,
    /// Read-only verification phase of a restore, before the user
    /// confirms. Discardable on cancel, unlike the restore itself.
    RestorePreview,
    Restore,
}

impl JobKind {
    /// Whether a *completed* result may be thrown away when the user
    /// asked to cancel while a non-interruptible stage was running.
    /// Only side-effect-free jobs qualify; anything that may have
    /// committed or published a file must report its real outcome.
    fn discard_completed_result_if_cancelled(self) -> bool {
        matches!(
            self,
            JobKind::AdifPreview
                | JobKind::Health
                | JobKind::VerifyBackup
                | JobKind::RestorePreview
        )
    }
}

/// Error returned by [`JobToken::check`] when cancellation (or
/// invalidation) was requested before the job's point of no return.
/// Deliveries distinguish it from real failures by downcasting.
#[derive(Debug)]
pub(crate) struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("operation cancelled")
    }
}

impl Error for Cancelled {}

struct WorkerInner {
    generation: AtomicU64,
    busy: AtomicBool,
    cancelled: AtomicBool,
    current: Mutex<Option<(JobKind, &'static str)>>,
}

/// Shared handle to the single-flight background worker. Cheap to clone;
/// one instance is shared by the ADIF and backup handlers so operations
/// from both groups exclude each other.
#[derive(Clone)]
pub(crate) struct Worker {
    inner: Arc<WorkerInner>,
}

impl Worker {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(WorkerInner {
                generation: AtomicU64::new(0),
                busy: AtomicBool::new(false),
                cancelled: AtomicBool::new(false),
                current: Mutex::new(None),
            }),
        }
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.inner.busy.load(Ordering::SeqCst)
    }

    /// Kind of the running job, if any.
    pub(crate) fn current_kind(&self) -> Option<JobKind> {
        self.inner
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .map(|(kind, _)| kind)
    }

    /// Label of the running job, for "already running" status messages.
    pub(crate) fn current_label(&self) -> Option<&'static str> {
        self.inner
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .map(|(_, label)| label)
    }

    /// Ask the running job to stop at its next checkpoint. Jobs past
    /// their point of no return ignore this and report their outcome.
    pub(crate) fn request_cancel(&self) {
        self.inner.cancelled.store(true, Ordering::SeqCst);
    }

    /// Invalidate the running job if it is of `kind`: its result will be
    /// discarded as stale and it stops at its next checkpoint. Returns
    /// whether a job was invalidated. Used when the inputs a preview was
    /// computed from stop being the inputs on screen.
    pub(crate) fn invalidate_if(&self, kind: JobKind) -> bool {
        let current = self
            .inner
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if current.map(|(current_kind, _)| current_kind) != Some(kind) {
            return false;
        }
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        self.inner.cancelled.store(true, Ordering::SeqCst);
        true
    }

    /// Claim the single job slot. `None` when another job is running —
    /// the caller reports that instead of queueing a second execution.
    fn try_begin(&self, kind: JobKind, label: &'static str) -> Option<JobToken> {
        if self
            .inner
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return None;
        }
        let generation = self.inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.inner.cancelled.store(false, Ordering::SeqCst);
        *self
            .inner
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((kind, label));
        Some(JobToken {
            inner: Arc::clone(&self.inner),
            generation,
            kind,
            label,
        })
    }

    /// Run `work` on a worker thread and `deliver` back on the UI thread.
    ///
    /// Returns `false` without running anything when a job is already in
    /// flight. On success the `tools-busy` property is set (with `label`)
    /// until the result is delivered or discarded, so the UI can disable
    /// the Tools buttons and show what is running.
    ///
    /// `deliver` runs on the UI thread but must still be `Send` to cross
    /// through `invoke_from_event_loop`; state that only exists as `Rc`
    /// on the UI thread (pending ADIF plan, logbook view state) is handed
    /// over through a [`Mailbox`] plus a finish callback instead of being
    /// captured here.
    pub(crate) fn spawn<T, F, D>(
        &self,
        ui: &MainWindow,
        kind: JobKind,
        label: &'static str,
        work: F,
        deliver: D,
    ) -> bool
    where
        T: Send + 'static,
        F: FnOnce(&JobToken) -> T + Send + 'static,
        D: FnOnce(&MainWindow, T) + Send + 'static,
    {
        let Some(token) = self.try_begin(kind, label) else {
            return false;
        };
        ui.set_tools_busy(true);
        ui.set_tools_busy_label(label.into());
        let weak_ui = ui.as_weak();
        std::thread::spawn(move || {
            let result = work(&token);
            let delivered = slint::invoke_from_event_loop(move || {
                let Some(ui) = weak_ui.upgrade() else {
                    // Window already gone; just release the slot.
                    token.finish();
                    return;
                };
                // Decide before finishing: finishing clears the busy
                // state the discard decision reads. Both happen inside
                // this one UI-thread callback, so no click can slip in
                // between and steal the slot from a follow-up job the
                // delivery itself spawns (restore confirmation).
                let discard = token.discard_reason();
                token.finish();
                ui.set_tools_busy(false);
                ui.set_tools_busy_label("".into());
                match discard {
                    None => deliver(&ui, result),
                    Some(DiscardReason::Invalidated) => {
                        logging::info(&format!(
                            "discarded stale {} result (inputs changed)",
                            token.label
                        ));
                    }
                    Some(DiscardReason::Cancelled) => {
                        logging::info(&format!("{} cancelled by user", token.label));
                        set_status(
                            &ui,
                            format!("{} cancelled; no changes made", token.label),
                            STATUS_INFO,
                        );
                    }
                }
            });
            if delivered.is_err() {
                logging::error("could not deliver background job result to the UI thread");
            }
        });
        true
    }
}

/// Why a finished job's result must not be applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiscardReason {
    /// Generation moved on (inputs invalidated while running).
    Invalidated,
    /// User cancelled and the job is side-effect-free, so its completed
    /// result is dropped instead of presented.
    Cancelled,
}

/// Token handed to the running job: cancellation checkpoints and the
/// generation it must still match for its result to be applied.
pub(crate) struct JobToken {
    inner: Arc<WorkerInner>,
    generation: u64,
    kind: JobKind,
    label: &'static str,
}

impl JobToken {
    /// Cooperative cancellation checkpoint between stages. Call it
    /// before every stage that has side effects; once a stage that
    /// commits or publishes has started, do not check again — finish
    /// and report the real outcome.
    pub(crate) fn check(&self) -> Result<(), Box<dyn Error>> {
        if self.inner.cancelled.load(Ordering::SeqCst)
            || self.inner.generation.load(Ordering::SeqCst) != self.generation
        {
            return Err(Box::new(Cancelled));
        }
        Ok(())
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    fn discard_reason(&self) -> Option<DiscardReason> {
        if self.inner.generation.load(Ordering::SeqCst) != self.generation {
            return Some(DiscardReason::Invalidated);
        }
        if self.is_cancelled() && self.kind.discard_completed_result_if_cancelled() {
            return Some(DiscardReason::Cancelled);
        }
        None
    }

    /// Release the single-flight slot. Called exactly once per job, on
    /// the UI thread, before the result is delivered or discarded.
    fn finish(&self) {
        *self
            .inner
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        self.inner.busy.store(false, Ordering::SeqCst);
    }
}

/// One-slot handover for a job result that must be applied by a UI-thread
/// callback holding `Rc` state. The worker delivery (`Send`) puts the
/// payload here and invokes the finish callback on the window; the
/// callback handler (registered with the `Rc` captures) takes it out.
/// Both steps happen inside the same UI-thread delivery, so the payload
/// can never be observed half-applied or by a user click in between.
pub(crate) struct Mailbox<T> {
    slot: Arc<Mutex<Option<T>>>,
}

impl<T> Clone for Mailbox<T> {
    fn clone(&self) -> Self {
        Self {
            slot: Arc::clone(&self.slot),
        }
    }
}

impl<T> Mailbox<T> {
    pub(crate) fn new() -> Self {
        Self {
            slot: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn put(&self, payload: T) {
        *self
            .slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(payload);
    }

    pub(crate) fn take(&self) -> Option<T> {
        self.slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }
}

/// Wire the Tools "Cancel" button shown while a job is running.
pub(crate) fn connect_cancel_handler(ui: &MainWindow, worker: &Worker) {
    let weak_ui = ui.as_weak();
    let worker = worker.clone();
    ui.on_cancel_background_job(move || {
        if !worker.is_busy() {
            return;
        }
        worker.request_cancel();
        if let Some(ui) = weak_ui.upgrade() {
            let label = worker.current_label().unwrap_or("Operation");
            set_status(
                &ui,
                format!(
                    "Cancelling {label}… (an operation already committing will finish and report its result)"
                ),
                STATUS_INFO,
            );
        }
    });
}

/// Status for a click refused because another job holds the slot.
pub(crate) fn already_running_status(ui: &MainWindow, worker: &Worker) {
    let label = worker.current_label().unwrap_or("Another operation");
    set_status(
        ui,
        format!("{label} is already running; wait for it to finish or cancel it"),
        STATUS_WARNING,
    );
}

/// Whether a job failure is a cooperative cancellation rather than a
/// real error, for deliveries that format their own status.
pub(crate) fn is_cancellation(error: &(dyn Error + 'static)) -> bool {
    error.downcast_ref::<Cancelled>().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_flight_refuses_a_second_job_until_finish() {
        let worker = Worker::new();
        let token = worker
            .try_begin(JobKind::AdifPreview, "ADIF preview")
            .unwrap();
        assert!(worker.is_busy());
        // Repeated click / another Tools operation: refused, not queued.
        assert!(worker
            .try_begin(JobKind::AdifPreview, "ADIF preview")
            .is_none());
        assert!(worker
            .try_begin(JobKind::Backup, "Database backup")
            .is_none());
        assert_eq!(worker.current_label(), Some("ADIF preview"));

        token.finish();
        assert!(!worker.is_busy());
        assert_eq!(worker.current_label(), None);
        let next = worker
            .try_begin(JobKind::Backup, "Database backup")
            .unwrap();
        next.finish();
    }

    #[test]
    fn cancellation_is_seen_at_checkpoints_and_discards_read_only_results() {
        let worker = Worker::new();
        let token = worker
            .try_begin(JobKind::Health, "Data health check")
            .unwrap();
        assert!(token.check().is_ok());
        worker.request_cancel();
        assert!(token.is_cancelled());
        let error = token.check().unwrap_err();
        assert!(is_cancellation(error.as_ref()));
        // Health is side-effect-free: even a completed result is dropped.
        assert_eq!(token.discard_reason(), Some(DiscardReason::Cancelled));
        token.finish();

        // A fresh job starts with the cancellation flag cleared.
        let token = worker
            .try_begin(JobKind::Health, "Data health check")
            .unwrap();
        assert!(!token.is_cancelled());
        assert!(token.check().is_ok());
        assert_eq!(token.discard_reason(), None);
        token.finish();
    }

    #[test]
    fn committed_side_effect_jobs_deliver_their_result_despite_cancel() {
        // Import/backup/export/restore may already have committed or
        // published when cancel is clicked; discarding their outcome
        // would lie about what happened (finding 33 class).
        for kind in [
            JobKind::AdifImport,
            JobKind::AdifExport,
            JobKind::Backup,
            JobKind::Restore,
        ] {
            let worker = Worker::new();
            let token = worker.try_begin(kind, "job").unwrap();
            worker.request_cancel();
            // Checkpoints before the point of no return still stop it…
            assert!(token.check().is_err());
            // …but a completed result is delivered, not discarded.
            assert_eq!(token.discard_reason(), None, "{kind:?}");
            token.finish();
        }
    }

    #[test]
    fn invalidation_discards_the_result_and_stops_the_job() {
        let worker = Worker::new();
        let token = worker
            .try_begin(JobKind::AdifPreview, "ADIF preview")
            .unwrap();
        // Invalidating a different kind leaves the running job alone
        // (editing the ADIF path must not kill an import in flight).
        assert!(!worker.invalidate_if(JobKind::AdifImport));
        assert!(token.check().is_ok());
        assert_eq!(token.discard_reason(), None);

        assert!(worker.invalidate_if(JobKind::AdifPreview));
        assert!(token.check().is_err());
        assert_eq!(token.discard_reason(), Some(DiscardReason::Invalidated));
        token.finish();

        // The next job gets a fresh generation and is not stale.
        let token = worker
            .try_begin(JobKind::AdifPreview, "ADIF preview")
            .unwrap();
        assert!(token.check().is_ok());
        assert_eq!(token.discard_reason(), None);
        token.finish();
    }

    #[test]
    fn cancellation_flag_is_visible_across_threads() {
        let worker = Worker::new();
        let token = worker
            .try_begin(JobKind::AdifExport, "ADIF export")
            .unwrap();
        let canceller = worker.clone();
        let handle = std::thread::spawn(move || {
            canceller.request_cancel();
        });
        handle.join().unwrap();
        assert!(token.check().is_err());
        token.finish();
    }

    #[test]
    fn mailbox_hands_over_exactly_one_payload() {
        let mailbox = Mailbox::new();
        assert_eq!(mailbox.take(), None::<i32>);
        mailbox.put(42);
        let clone = mailbox.clone();
        assert_eq!(clone.take(), Some(42));
        assert_eq!(mailbox.take(), None);
    }
}
