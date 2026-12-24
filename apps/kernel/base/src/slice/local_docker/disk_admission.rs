use std::fmt;
#[cfg(unix)]
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use fs2::FileExt;

use crate::error::DaemonError;
use crate::slice::SliceRecord;

use super::{broker::docker_command, local_docker_container_name, LocalDockerSliceOptions};

// Same active-work budget as bulk capture in capture_depth.rs.
const TREE_WALK_DEADLINE: std::time::Duration = std::time::Duration::from_secs(600);
const ARCHIVE_OVERHEAD_BYTES: u64 = 16 * 1024 * 1024;
const ARCHIVE_OVERHEAD_PERCENT: u64 = 5;
const ARCHIVE_ENTRY_OVERHEAD_BYTES: u64 = 8 * 1024;
#[cfg(any(any(test, feature = "test-support"), windows))]
const WINDOWS_DISK_ADMISSION_LOCK_NAME: &str = r"Global\CharioxDockerDiskAdmission";
static PROCESS_DISK_ADMISSION_LOCK: Mutex<()> = Mutex::new(());

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static TEST_DISK_ADMISSION_PATH: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(any(test, feature = "test-support"))]
pub fn with_test_disk_admission_lock_path<T>(
    path: &Path,
    operation: impl FnOnce() -> T,
) -> T {
    struct Restore(Option<PathBuf>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_DISK_ADMISSION_PATH.with(|value| *value.borrow_mut() = self.0.take());
        }
    }
    let previous = TEST_DISK_ADMISSION_PATH.with(|value| value.replace(Some(path.to_owned())));
    let _restore = Restore(previous);
    operation()
}

pub struct SliceDiskAdmissionGuard {
    _process: MutexGuard<'static, ()>,
    _engine: DiskAdmissionLock,
}

#[cfg(unix)]
type DiskAdmissionLock = File;

#[cfg(windows)]
struct DiskAdmissionLock(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for DiskAdmissionLock {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::ReleaseMutex;

        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SliceSnapshotDiskCapacity {
    host_available_bytes: u64,
    docker_available_bytes: u64,
    reserve_bytes: u64,
    shared_storage_pool: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SliceSnapshotDiskDemand {
    home_bytes: u64,
    entry_count: u64,
    writable_layer_bytes: u64,
}

impl SliceSnapshotDiskDemand {
    fn archive_budget_bytes(self) -> u64 {
        self.home_bytes
            .saturating_add(self.home_bytes.saturating_mul(ARCHIVE_OVERHEAD_PERCENT) / 100)
            .saturating_add(
                self.entry_count
                    .saturating_mul(ARCHIVE_ENTRY_OVERHEAD_BYTES),
            )
            .saturating_add(ARCHIVE_OVERHEAD_BYTES)
    }

    fn host_required_bytes(self) -> u64 {
        self.archive_budget_bytes()
    }

    fn docker_required_bytes(self) -> u64 {
        self.archive_budget_bytes()
            .saturating_add(self.writable_layer_bytes)
    }

    fn shared_pool_required_bytes(self) -> u64 {
        self.archive_budget_bytes()
            .saturating_mul(2)
            .saturating_add(self.writable_layer_bytes)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SliceSnapshotDiskRejection {
    capacity: SliceSnapshotDiskCapacity,
    demand: SliceSnapshotDiskDemand,
}

impl SliceSnapshotDiskRejection {
    fn host_shortfall_bytes(self) -> u64 {
        self.host_required_bytes()
            .saturating_add(self.capacity.reserve_bytes)
            .saturating_sub(self.capacity.host_available_bytes)
    }

    fn docker_shortfall_bytes(self) -> u64 {
        self.docker_required_bytes()
            .saturating_add(self.capacity.reserve_bytes)
            .saturating_sub(self.capacity.docker_available_bytes)
    }

    fn host_required_bytes(self) -> u64 {
        if self.capacity.shared_storage_pool {
            self.demand.shared_pool_required_bytes()
        } else {
            self.demand.host_required_bytes()
        }
    }

    fn docker_required_bytes(self) -> u64 {
        if self.capacity.shared_storage_pool {
            self.demand.shared_pool_required_bytes()
        } else {
            self.demand.docker_required_bytes()
        }
    }
}

impl fmt::Display for SliceSnapshotDiskRejection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "slice snapshot needs more disk headroom (host shortfall {} MiB, Docker shortfall {} MiB, {} MiB reserved, shared storage pool: {}); free Docker and Chariox state storage, then retry",
            self.host_shortfall_bytes() / (1024 * 1024),
            self.docker_shortfall_bytes() / (1024 * 1024),
            self.capacity.reserve_bytes / (1024 * 1024),
            self.capacity.shared_storage_pool,
        )
    }
}

fn evaluate_slice_snapshot_disk_admission(
    capacity: SliceSnapshotDiskCapacity,
    demand: SliceSnapshotDiskDemand,
) -> Result<(), SliceSnapshotDiskRejection> {
    let rejection = SliceSnapshotDiskRejection { capacity, demand };
    let admitted = capacity.host_available_bytes
        >= rejection
            .host_required_bytes()
            .saturating_add(capacity.reserve_bytes)
        && capacity.docker_available_bytes
            >= rejection
                .docker_required_bytes()
                .saturating_add(capacity.reserve_bytes);
    if admitted {
        Ok(())
    } else {
        Err(rejection)
    }
}

pub fn with_slice_snapshot_disk_admission<T>(
    operation: impl FnOnce(&SliceDiskAdmissionGuard) -> Result<T, DaemonError>,
) -> Result<T, DaemonError> {
    let process = PROCESS_DISK_ADMISSION_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let engine = acquire_disk_admission_lock()?;
    let guard = SliceDiskAdmissionGuard {
        _process: process,
        _engine: engine,
    };
    operation(&guard)
}

pub fn validate_slice_snapshot_disk_admission(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
    _guard: &SliceDiskAdmissionGuard,
) -> Result<(), DaemonError> {
    let container = local_docker_container_name(record);
    let measurement = measure_slice_storage_with_helper(record, options)?;
    let demand = SliceSnapshotDiskDemand {
        home_bytes: measurement.home_bytes,
        entry_count: measurement.entry_count,
        // A flattening capture writes the container's whole root filesystem.
        writable_layer_bytes: docker_numeric_output(
            &[
                "inspect",
                "--size",
                "--format",
                if super::capture_depth::capture_will_flatten(&container) {
                    "{{.SizeRootFs}}"
                } else {
                    "{{.SizeRw}}"
                },
                &container,
            ],
            "measure slice writable layer",
        )?,
    };
    let capacity = SliceSnapshotDiskCapacity {
        host_available_bytes: host_available_space(&options.root)?,
        docker_available_bytes: measurement.docker_available_bytes,
        reserve_bytes: super::home_archive_capture::minimum_free_bytes(),
        shared_storage_pool: docker_and_state_share_filesystem(&options.root),
    };
    evaluate_slice_snapshot_disk_admission(capacity, demand).map_err(|error| {
        DaemonError::LocalTransport {
            operation: "slice.disk.admission",
            message: error.to_string(),
        }
    })?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SliceStorageMeasurement {
    home_bytes: u64,
    entry_count: u64,
    docker_available_bytes: u64,
}

fn measure_slice_storage_with_helper(
    record: &SliceRecord,
    options: &LocalDockerSliceOptions,
) -> Result<SliceStorageMeasurement, DaemonError> {
    let container = local_docker_container_name(record);
    let helper = format!("{container}-disk-admission-{:016x}", rand::random::<u64>());
    let mut created = false;
    let result = (|| {
        super::snapshot_pause::create_helper(record, options, &helper)?;
        created = true;
        docker_success(&["start", &helper], "start slice disk measurement helper")?;
        let home_bytes = docker_tree_walk_field(
            &["exec", "-u", "root", &helper, "du", "-sb", "/home-src"],
            "measure slice home storage",
        )?;
        let entry_count = docker_tree_walk_field(
            &[
                "exec",
                "-u",
                "root",
                &helper,
                "bash",
                "-lc",
                "set -euo pipefail; find /home-src -printf . | wc -c",
            ],
            "count slice home entries",
        )?;
        let docker_available_bytes = docker_numeric_field(
            &[
                "exec",
                "-u",
                "root",
                &helper,
                "df",
                "-B1",
                "--output=avail",
                "/tmp",
            ],
            "measure Docker snapshot storage",
        )?;
        Ok(SliceStorageMeasurement {
            home_bytes,
            entry_count,
            docker_available_bytes,
        })
    })();
    let cleanup = if created {
        docker_success(
            &["rm", "-f", &helper],
            "remove slice disk measurement helper",
        )
    } else {
        Ok(())
    };
    match (result, cleanup) {
        (Ok(measurement), Ok(())) => Ok(measurement),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(cleanup_error)) => Err(cleanup_error),
        (Err(error), Err(cleanup_error)) => Err(DaemonError::LocalTransport {
            operation: "slice.disk.admission",
            message: format!(
                "{error}; disk measurement helper cleanup also failed: {cleanup_error}"
            ),
        }),
    }
}

fn docker_success(args: &[&str], operation: &'static str) -> Result<(), DaemonError> {
    let output = docker_command()
        .args(args)
        .bounded_output()
        .map_err(|error| disk_measurement_error(&format!("failed to {operation}: {error}")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(disk_measurement_error(&format!(
            "failed to {operation}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

fn host_available_space(path: &Path) -> Result<u64, DaemonError> {
    let existing = nearest_existing_ancestor(path).ok_or_else(|| {
        disk_measurement_error("Chariox state storage has no existing filesystem ancestor")
    })?;
    fs2::available_space(existing).map_err(|error| {
        disk_measurement_error(&format!(
            "failed to measure Chariox state storage at {}: {error}",
            existing.display()
        ))
    })
}

fn docker_and_state_share_filesystem(state_root: &Path) -> bool {
    let docker_root = match docker_output(
        &["info", "--format", "{{.DockerRootDir}}"],
        "locate Docker storage",
    ) {
        Ok(value) if !value.trim().is_empty() => PathBuf::from(value.trim()),
        _ => return true,
    };
    paths_share_filesystem(state_root, &docker_root).unwrap_or(true)
}

#[cfg(unix)]
fn paths_share_filesystem(left: &Path, right: &Path) -> Option<bool> {
    use std::os::unix::fs::MetadataExt;

    let left = nearest_existing_ancestor(left)?;
    let right = nearest_existing_ancestor(right)?;
    let left_device = left.metadata().ok()?.dev();
    let right_device = right.metadata().ok()?.dev();
    Some(left_device == right_device)
}

#[cfg(not(unix))]
fn paths_share_filesystem(_left: &Path, _right: &Path) -> Option<bool> {
    None
}

fn nearest_existing_ancestor(path: &Path) -> Option<&Path> {
    path.ancestors().find(|candidate| candidate.exists())
}

#[cfg(unix)]
fn acquire_disk_admission_lock() -> Result<DiskAdmissionLock, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(path) = TEST_DISK_ADMISSION_PATH.with(|value| value.borrow().clone()) {
        // A test may give its synthetic Docker engine a private lock file
        // instead of the process-owned fixture lock.
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path);
        return lock_disk_admission_file(&path, file);
    }
    let path = disk_admission_lock_path();
    let file = super::admission_lock::open(&path);
    lock_disk_admission_file(&path, file)
}

#[cfg(unix)]
fn lock_disk_admission_file(
    path: &Path,
    file: std::io::Result<File>,
) -> Result<DiskAdmissionLock, DaemonError> {
    let file = file.map_err(|error| {
        disk_measurement_error(&format!(
            "failed to open Docker disk admission lock {}: {error}",
            path.display()
        ))
    })?;
    FileExt::lock_exclusive(&file).map_err(|error| {
        disk_measurement_error(&format!(
            "failed to lock Docker disk admission at {}: {error}",
            path.display()
        ))
    })?;
    Ok(file)
}

#[cfg(unix)]
fn disk_admission_lock_path() -> PathBuf {
    super::admission_lock::path("disk")
}

#[cfg(windows)]
fn acquire_disk_admission_lock() -> Result<DiskAdmissionLock, DaemonError> {
    use std::ptr;
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject, INFINITE};

    #[cfg(not(any(test, feature = "test-support")))]
    let name = windows_disk_admission_lock_name_wide();
    #[cfg(any(test, feature = "test-support"))]
    let name: Vec<u16> = format!(
        "Local\\CharioxDockerDiskAdmissionTest-{}",
        std::process::id()
    )
    .encode_utf16()
    .chain(std::iter::once(0))
    .collect();
    let handle = unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return Err(disk_measurement_error(&format!(
            "failed to create the global Docker disk admission mutex: {}",
            std::io::Error::last_os_error()
        )));
    }
    let wait = unsafe { WaitForSingleObject(handle, INFINITE) };
    if matches!(wait, WAIT_OBJECT_0 | WAIT_ABANDONED) {
        Ok(DiskAdmissionLock(handle))
    } else {
        unsafe {
            CloseHandle(handle);
        }
        Err(disk_measurement_error(&format!(
            "failed to acquire the global Docker disk admission mutex: {} (wait status {wait:#x})",
            std::io::Error::last_os_error()
        )))
    }
}

#[cfg(any(any(test, feature = "test-support"), windows))]
fn windows_disk_admission_lock_name() -> &'static str {
    WINDOWS_DISK_ADMISSION_LOCK_NAME
}

#[cfg(any(any(test, feature = "test-support"), windows))]
fn windows_disk_admission_lock_name_wide() -> Vec<u16> {
    windows_disk_admission_lock_name()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect()
}

fn docker_numeric_output(args: &[&str], operation: &'static str) -> Result<u64, DaemonError> {
    let output = docker_output(args, operation)?;
    output
        .trim()
        .parse::<u64>()
        .map_err(|_| disk_measurement_error(&format!("{operation} returned a non-numeric value")))
}

fn docker_numeric_field(args: &[&str], operation: &'static str) -> Result<u64, DaemonError> {
    numeric_field(docker_output(args, operation)?, operation)
}

// `du` and `find` walk the whole home tree, which takes minutes on a large home
// or a slow disk. This is active work with no progress channel, not a probe.
fn docker_tree_walk_field(args: &[&str], operation: &'static str) -> Result<u64, DaemonError> {
    let output = docker_command()
        .args(args)
        .output_with_deadline(TREE_WALK_DEADLINE)
        .map_err(|error| disk_measurement_error(&format!("failed to {operation}: {error}")))?;
    numeric_field(checked_stdout(output, operation)?, operation)
}

fn numeric_field(output: String, operation: &'static str) -> Result<u64, DaemonError> {
    output
        .split_whitespace()
        .find_map(|value| value.parse::<u64>().ok())
        .ok_or_else(|| disk_measurement_error(&format!("{operation} returned no numeric value")))
}

fn docker_output(args: &[&str], operation: &'static str) -> Result<String, DaemonError> {
    let output = docker_command()
        .args(args)
        .bounded_output()
        .map_err(|error| disk_measurement_error(&format!("failed to {operation}: {error}")))?;
    checked_stdout(output, operation)
}

fn checked_stdout(
    output: std::process::Output,
    operation: &'static str,
) -> Result<String, DaemonError> {
    if !output.status.success() {
        return Err(disk_measurement_error(&format!(
            "failed to {operation}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    String::from_utf8(output.stdout)
        .map_err(|_| disk_measurement_error(&format!("{operation} returned non-UTF-8 output")))
}

fn disk_measurement_error(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "slice.disk.admission",
        message: format!("cannot safely save slice state because {message}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn snapshot_budget_accounts_for_archive_overhead_and_writable_layer() {
        let demand = SliceSnapshotDiskDemand {
            home_bytes: GIB,
            entry_count: 1,
            writable_layer_bytes: 512 * 1024 * 1024,
        };
        assert!(demand.host_required_bytes() > GIB);
        assert!(demand.docker_required_bytes() > demand.host_required_bytes());
    }

    #[test]
    fn shared_pool_reserves_both_archive_copies_and_the_committed_layer() {
        let demand = SliceSnapshotDiskDemand {
            home_bytes: GIB,
            entry_count: 1,
            writable_layer_bytes: 512 * 1024 * 1024,
        };
        let separate = SliceSnapshotDiskCapacity {
            host_available_bytes: 3 * GIB,
            docker_available_bytes: 3 * GIB,
            reserve_bytes: GIB,
            shared_storage_pool: false,
        };
        evaluate_slice_snapshot_disk_admission(separate, demand)
            .expect("independent storage pools have enough capacity");
        assert!(evaluate_slice_snapshot_disk_admission(
            SliceSnapshotDiskCapacity {
                shared_storage_pool: true,
                ..separate
            },
            demand,
        )
        .is_err());
        assert_eq!(
            demand.shared_pool_required_bytes(),
            demand
                .archive_budget_bytes()
                .saturating_mul(2)
                .saturating_add(demand.writable_layer_bytes)
        );
    }

    #[test]
    fn archive_budget_scales_with_many_small_files() {
        let demand = SliceSnapshotDiskDemand {
            home_bytes: 0,
            entry_count: 1_000_000,
            writable_layer_bytes: 0,
        };
        assert!(demand.archive_budget_bytes() >= 8_000_000_000);
    }

    #[test]
    fn windows_disk_lock_name_is_machine_wide() {
        assert_eq!(
            windows_disk_admission_lock_name(),
            r"Global\CharioxDockerDiskAdmission"
        );
        assert!(!windows_disk_admission_lock_name().contains(':'));
        assert!(!windows_disk_admission_lock_name().contains('%'));
        let wide = windows_disk_admission_lock_name_wide();
        assert_eq!(wide.last(), Some(&0));
        assert!(!wide[..wide.len() - 1].contains(&0));
    }

    #[test]
    fn concurrent_slice_waiter_does_not_enter_quiescence_before_admission() {
        crate::test_support::isolated_env_test!();
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{mpsc, Arc};
        use std::time::Duration;

        let (first_entered_tx, first_entered_rx) = mpsc::channel();
        let (release_first_tx, release_first_rx) = mpsc::channel();
        let first = std::thread::spawn(move || {
            with_slice_snapshot_disk_admission(|_| {
                first_entered_tx
                    .send(())
                    .expect("first slice should report admission");
                release_first_rx
                    .recv()
                    .expect("first slice should be released");
                Ok(())
            })
            .expect("first slice should complete");
        });
        first_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("first slice should hold admission");

        let second_entered = Arc::new(AtomicBool::new(false));
        let second_entered_in_thread = Arc::clone(&second_entered);
        let (second_started_tx, second_started_rx) = mpsc::channel();
        let second = std::thread::spawn(move || {
            second_started_tx
                .send(())
                .expect("second slice should start waiting");
            with_slice_snapshot_disk_admission(|_| {
                // Production starts source quiescence only after this closure is entered.
                second_entered_in_thread.store(true, Ordering::SeqCst);
                Ok(())
            })
            .expect("second slice should complete");
        });
        second_started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("second slice should attempt admission");
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            !second_entered.load(Ordering::SeqCst),
            "a waiting slice must remain live until global admission is available"
        );

        release_first_tx
            .send(())
            .expect("first slice should release admission");
        first.join().expect("first slice thread should join");
        second.join().expect("second slice thread should join");
        assert!(second_entered.load(Ordering::SeqCst));
    }
}
