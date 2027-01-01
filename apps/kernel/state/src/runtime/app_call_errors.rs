// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The code and message an App tool call's caller sees when it fails, the same
//! for a view and for an agent: the App's own error passes through; a result
//! that breaks the tool's declared output, a missed call deadline, a worker
//! stopped at its memory limit and an App that is updating have their own
//! codes; other kernel-side failures stay a generic `APP_ERROR`.
use crate::durable_state::app_tools::AppToolsError;
use crate::runtime::app_worker::AppWorkerError;
use chariox_app_runtime::{app_catalog::CatalogError, worker_process::WORKER_MEMORY_LIMIT_BYTES};

const INVALID_OUTPUT: (&str, &str) = (
    "INVALID_OUTPUT",
    "The App's answer does not match the tool's declared output",
);
const DEADLINE: (&str, &str) = ("DEADLINE_EXCEEDED", "The App did not answer in time");
/// A call the update's drain refused: the App never saw it.
const UPDATING: (&str, &str) = (
    "APP_UPDATING",
    "The App is updating; try again when the update finishes",
);
/// A call in flight when the update stopped the old generation. The App may
/// have acted before it stopped.
const UPDATING_IN_FLIGHT: (&str, &str) = (
    "APP_UPDATING",
    "The App is updating and stopped before it answered; it may have acted, so check before trying again",
);
/// The App's installed release uses an older App contract than this kernel.
const NEEDS_UPDATE: (&str, &str) = (
    "APP_UPDATE_REQUIRED",
    "This App needs an update for this version of Chariox. Update it from the Store, then try again.",
);

/// The App's installed release is newer than this kernel.
const NEEDS_NEWER_CHARIOX: (&str, &str) = (
    "APP_START_UPDATE_MACHINE",
    "Chariox on this machine needs an update to run this App. Update Chariox on this machine, then try again.",
);

pub fn tool_call_error(error: &AppToolsError) -> (String, String) {
    match error {
        AppToolsError::Catalog(CatalogError::Worker(remote)) => {
            (remote.code.clone(), remote.message.clone())
        }
        AppToolsError::Catalog(CatalogError::Output) => owned(INVALID_OUTPUT),
        AppToolsError::Catalog(CatalogError::Deadline) => owned(DEADLINE),
        AppToolsError::Worker(error) => worker_call_error(error),
        error => ("APP_ERROR".into(), error.to_string()),
    }
}

/// Every live call slot is taken, unless an update is draining the worker.
pub fn busy_error(error: &AppWorkerError) -> (String, String) {
    match error {
        AppWorkerError::Updating => owned(UPDATING),
        error => ("APP_BUSY".into(), error.to_string()),
    }
}

/// The App has no running worker because an approved update is replacing it.
pub fn updating() -> (String, String) {
    owned(UPDATING)
}

/// The App's installed release uses an older App contract and must be updated.
pub fn needs_update() -> (String, String) {
    owned(NEEDS_UPDATE)
}

/// The App's installed release needs a newer Chariox on this machine.
pub fn needs_newer_chariox() -> (String, String) {
    owned(NEEDS_NEWER_CHARIOX)
}

/// What the caller of an App reads when the App and this Chariox do not fit together.
pub fn version_refusal(
    error: crate::durable_state::app_active_release::ActiveReleaseError,
) -> Option<(String, String)> {
    use crate::durable_state::app_active_release::ActiveReleaseError;
    match error {
        ActiveReleaseError::IncompatibleContract => Some(needs_update()),
        ActiveReleaseError::NeedsNewerChariox => Some(needs_newer_chariox()),
        _ => None,
    }
}

/// The input breaks the tool's declared input schema; the App never ran.
pub fn input_error(error: &impl std::fmt::Display) -> (String, String) {
    ("INVALID_INPUT".into(), error.to_string())
}

/// The call could not be sent to the App. No App answer exists yet, so even
/// a deadline here is the kernel's (an unusable deadline), not a slow App.
pub fn enqueue_error(error: &AppToolsError) -> (String, String) {
    match error {
        AppToolsError::Worker(AppWorkerError::Updating) => owned(UPDATING),
        error => ("APP_ERROR".into(), error.to_string()),
    }
}

/// The kernel's shared App admission is momentarily full. The App never saw
/// the call, so trying again is safe; this is not a stopped App.
pub fn admission_busy() -> (String, String) {
    owned((
        "APP_BUSY",
        "Chariox is busy with other App requests; try again",
    ))
}

/// The App answered, but its answer could not be recorded in time. It may
/// have acted, so the caller checks before trying again.
pub fn reply_unrecorded() -> (String, String) {
    owned((
        "APP_OUTCOME_UNCERTAIN",
        "The App ran the call but its answer could not be recorded; check before trying again",
    ))
}

pub fn worker_call_error(error: &AppWorkerError) -> (String, String) {
    match error {
        AppWorkerError::Deadline => owned(DEADLINE),
        AppWorkerError::MemoryLimit => memory_limit(),
        AppWorkerError::Updating => owned(UPDATING_IN_FLIGHT),
        error => ("APP_ERROR".into(), error.to_string()),
    }
}

/// The worker was stopped at its memory limit while the call ran. The App may
/// have acted before it was stopped.
fn memory_limit() -> (String, String) {
    (
        "APP_MEMORY_LIMIT".into(),
        format!(
            "The App used more than its {} MiB memory limit and was stopped",
            WORKER_MEMORY_LIMIT_BYTES / (1024 * 1024)
        ),
    )
}

fn owned((code, message): (&str, &str)) -> (String, String) {
    (code.into(), message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caller_sees_typed_codes_for_bad_output_and_a_missed_deadline() {
        let code = |error: AppToolsError| tool_call_error(&error).0;
        assert_eq!(
            code(AppToolsError::Catalog(CatalogError::Output)),
            "INVALID_OUTPUT"
        );
        assert_eq!(
            code(AppToolsError::Catalog(CatalogError::Deadline)),
            "DEADLINE_EXCEEDED"
        );
        assert_eq!(
            code(AppToolsError::Worker(AppWorkerError::Deadline)),
            "DEADLINE_EXCEEDED"
        );
        assert_eq!(
            worker_call_error(&AppWorkerError::Deadline).0,
            "DEADLINE_EXCEEDED"
        );
        assert_eq!(
            code(AppToolsError::Catalog(CatalogError::Schema)),
            "APP_ERROR"
        );
        assert_eq!(worker_call_error(&AppWorkerError::Busy).0, "APP_ERROR");
    }

    #[test]
    fn a_call_an_update_refuses_or_stops_says_the_app_is_updating() {
        let updating = AppWorkerError::Updating;
        assert_eq!(super::updating().0, "APP_UPDATING");
        assert_eq!(busy_error(&updating), super::updating());
        assert_eq!(
            enqueue_error(&AppToolsError::Worker(updating)),
            super::updating()
        );
        let (code, message) = worker_call_error(&updating);
        assert_eq!(code, "APP_UPDATING");
        assert!(message.contains("may have acted"));
        // Other worker losses keep their codes.
        assert_eq!(busy_error(&AppWorkerError::Busy).0, "APP_BUSY");
        assert_eq!(
            enqueue_error(&AppToolsError::Worker(AppWorkerError::Unavailable)).0,
            "APP_ERROR"
        );
    }

    #[test]
    fn a_call_whose_worker_hit_its_memory_limit_names_the_limit() {
        let (code, message) = worker_call_error(&AppWorkerError::MemoryLimit);
        assert_eq!(code, "APP_MEMORY_LIMIT");
        assert_eq!(
            message,
            "The App used more than its 512 MiB memory limit and was stopped"
        );
        assert_eq!(
            tool_call_error(&AppToolsError::Worker(AppWorkerError::MemoryLimit)).0,
            "APP_MEMORY_LIMIT"
        );
    }

    #[test]
    fn full_admission_is_busy_before_a_call_and_uncertain_after_its_answer() {
        assert_eq!(admission_busy().0, "APP_BUSY");
        assert_eq!(reply_unrecorded().0, "APP_OUTCOME_UNCERTAIN");
        assert!(!admission_busy().1.contains("not running"));
    }
}
