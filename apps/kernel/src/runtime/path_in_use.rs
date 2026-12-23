//! Reports which host processes currently use a path on this machine, returning only process
//! names and PIDs so sandboxed agents can check whether a file or folder is in use (Row 242).

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::DaemonError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct PathProcess {
    pub(crate) pid: u32,
    pub(crate) name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct PathInUseReport {
    pub(crate) path: String,
    pub(crate) in_use: bool,
    pub(crate) status: &'static str,
    pub(crate) processes: Vec<PathProcess>,
}

pub(crate) fn check_path_in_use(raw_path: &str) -> Result<PathInUseReport, DaemonError> {
    let resolved = resolve_local_path(raw_path)?;
    let canonical =
        std::fs::canonicalize(&resolved).map_err(|error| DaemonError::LocalTransport {
            operation: "files",
            message: format!(
                "cannot inspect `{}` ({error}); pass an existing path on this machine",
                resolved.display()
            ),
        })?;
    check_canonical_path_in_use(&canonical)
}

fn resolve_local_path(raw: &str) -> Result<PathBuf, DaemonError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DaemonError::LocalTransport {
            operation: "files",
            message: "`path` is required".into(),
        });
    }
    if trimmed == "~" {
        return home_dir();
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return Ok(home_dir()?.join(rest));
    }
    if !trimmed.starts_with('/') {
        return Err(DaemonError::LocalTransport {
            operation: "files",
            message: "path must be absolute or start with ~/".into(),
        });
    }
    Ok(PathBuf::from(trimmed))
}

fn home_dir() -> Result<PathBuf, DaemonError> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "files",
            message: "HOME is not set; pass an absolute path".into(),
        })
}

#[cfg(target_os = "linux")]
fn check_canonical_path_in_use(canonical: &Path) -> Result<PathInUseReport, DaemonError> {
    let processes = find_processes_using_path_in_proc(Path::new("/proc"), canonical)?;
    Ok(build_report(canonical, processes))
}

#[cfg(not(target_os = "linux"))]
fn check_canonical_path_in_use(_canonical: &Path) -> Result<PathInUseReport, DaemonError> {
    Err(DaemonError::LocalTransport {
        operation: "files",
        message: "files path_in_use is currently supported on Linux machines only".into(),
    })
}

#[cfg(any(target_os = "linux", test))]
fn build_report(canonical: &Path, mut processes: Vec<PathProcess>) -> PathInUseReport {
    processes.sort_by_key(|process| process.pid);
    processes.dedup_by_key(|process| process.pid);
    let in_use = !processes.is_empty();
    PathInUseReport {
        path: canonical.to_string_lossy().into_owned(),
        in_use,
        status: if in_use { "in use" } else { "not in use" },
        processes,
    }
}

#[cfg(any(target_os = "linux", test))]
fn find_processes_using_path_in_proc(
    proc_root: &Path,
    target: &Path,
) -> Result<Vec<PathProcess>, DaemonError> {
    let entries = std::fs::read_dir(proc_root).map_err(|error| DaemonError::LocalTransport {
        operation: "files",
        message: format!(
            "cannot read process table at {}: {error}",
            proc_root.display()
        ),
    })?;
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
            .filter(|pid| *pid > 0)
        else {
            continue;
        };
        let proc_dir = entry.path();
        if process_uses_path(&proc_dir, target) {
            let name = read_process_name(&proc_dir);
            found.push(PathProcess { pid, name });
        }
    }
    Ok(found)
}

#[cfg(any(target_os = "linux", test))]
fn process_uses_path(proc_dir: &Path, target: &Path) -> bool {
    for link in ["cwd", "root", "exe"] {
        if let Ok(resolved) = std::fs::read_link(proc_dir.join(link)) {
            if candidate_matches_target(&resolved, target) {
                return true;
            }
        }
    }
    if let Ok(fds) = std::fs::read_dir(proc_dir.join("fd")) {
        for fd in fds.flatten() {
            if let Ok(resolved) = std::fs::read_link(fd.path()) {
                if candidate_matches_target(&resolved, target) {
                    return true;
                }
            }
        }
    }
    if let Ok(maps) = std::fs::read(proc_dir.join("maps")) {
        for line in maps.split(|byte| *byte == b'\n') {
            if let Some(mapped) = parse_maps_pathname(line) {
                if candidate_matches_target(&mapped, target) {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(any(target_os = "linux", test))]
fn candidate_matches_target(candidate: &Path, target: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        const DELETED_SUFFIX: &[u8] = b" (deleted)";
        let raw = candidate.as_os_str().as_bytes();
        let cleaned = raw.strip_suffix(DELETED_SUFFIX).unwrap_or(raw);
        Path::new(OsStr::from_bytes(cleaned)).starts_with(target)
    }
    #[cfg(not(unix))]
    {
        let raw = candidate.to_string_lossy();
        let cleaned = raw.strip_suffix(" (deleted)").unwrap_or(&raw);
        Path::new(cleaned).starts_with(target)
    }
}

/// Extracts the file pathname (field 6 onward, preserving spaces) from a `/proc/<pid>/maps` line.
#[cfg(any(target_os = "linux", test))]
fn parse_maps_pathname(line: &[u8]) -> Option<PathBuf> {
    let (_, path) = crate::runtime::proc_file::after_fields(line, 5)?;
    path.starts_with(b"/")
        .then(|| crate::runtime::proc_file::path(path))
}

#[cfg(any(target_os = "linux", test))]
fn read_process_name(proc_dir: &Path) -> String {
    if let Ok(comm) = crate::runtime::proc_file::text(proc_dir.join("comm")) {
        let trimmed = comm.trim_end_matches(['\r', '\n']);
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(exe) = std::fs::read_link(proc_dir.join("exe")) {
        let raw = exe.to_string_lossy();
        let cleaned = raw.strip_suffix(" (deleted)").unwrap_or(&raw);
        if let Some(name) = Path::new(cleaned).file_name().and_then(|n| n.to_str()) {
            if !name.is_empty() {
                return name.to_owned();
            }
        }
    }
    "unknown".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestTempDir;

    struct ChildGuard(std::process::Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn row242_maps_pathname_preserves_spaces_and_ignores_anonymous_regions() {
        assert_eq!(
            parse_maps_pathname(
                b"7f0000-7f1000 r-xp 00000000 08:01 1234   /tmp/my folder/lib test.so (deleted)"
            ),
            Some(PathBuf::from("/tmp/my folder/lib test.so (deleted)"))
        );
        assert_eq!(
            parse_maps_pathname(b"7f0000-7f1000 rw-p 00000000 00:00 0   [heap]"),
            None
        );
        assert_eq!(
            parse_maps_pathname(b"7f0000-7f1000 rw-p 00000000 00:00 0"),
            None
        );
    }

    #[test]
    fn row242_synthetic_proc_matches_deleted_fd_and_ignores_sibling_prefix() {
        let temp = TestTempDir::new("row242-proc");
        let target = temp.path().join("work");
        let sibling = temp.path().join("work-other");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();

        let proc_root = temp.path().join("proc");
        let p_holder = proc_root.join("2001");
        std::fs::create_dir_all(p_holder.join("fd")).unwrap();
        std::fs::write(p_holder.join("comm"), "worker-bin\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            format!("{}/data.log (deleted)", target.display()),
            p_holder.join("fd/3"),
        )
        .unwrap();

        let p_sibling = proc_root.join("2002");
        std::fs::create_dir_all(&p_sibling).unwrap();
        std::fs::write(p_sibling.join("comm"), "sibling-bin\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&sibling, p_sibling.join("cwd")).unwrap();

        let report = build_report(
            &target,
            find_processes_using_path_in_proc(&proc_root, &target).unwrap(),
        );
        assert!(report.in_use);
        assert_eq!(report.status, "in use");
        assert_eq!(
            report.processes,
            vec![PathProcess {
                pid: 2001,
                name: "worker-bin".into(),
            }]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn row1979_names_that_are_no_text_hide_neither_the_process_nor_the_file() {
        let temp = TestTempDir::new("row1979-proc");
        let target = temp.path().join("work");
        let process = temp.path().join("proc/2001");
        std::fs::create_dir_all(&process).unwrap();
        std::fs::write(process.join("comm"), b"w\xff\n").unwrap();
        let mut maps =
            b"7f00-7f10 r-xp 0 08:01 12   /other/\xff.so\n7f20-7f30 r-xp 0 08:01 13   ".to_vec();
        maps.extend_from_slice(target.join("lib.so\n").as_os_str().as_encoded_bytes());
        std::fs::write(process.join("maps"), maps).unwrap();
        assert_eq!(
            find_processes_using_path_in_proc(&temp.path().join("proc"), &target).unwrap(),
            vec![PathProcess {
                pid: 2001,
                name: "w\u{fffd}".into(),
            }]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn row242_real_proc_detects_cwd_and_open_fd_and_reports_not_in_use_when_idle() {
        let temp = TestTempDir::new("row242-real");
        let active_dir = temp.path().join("active");
        let idle_dir = temp.path().join("idle");
        std::fs::create_dir_all(&active_dir).unwrap();
        std::fs::create_dir_all(&idle_dir).unwrap();

        let idle_report = check_path_in_use(idle_dir.to_str().unwrap()).unwrap();
        assert!(!idle_report.in_use);
        assert_eq!(idle_report.status, "not in use");
        assert!(idle_report.processes.is_empty());

        let child = ChildGuard(
            std::process::Command::new("sleep")
                .arg("30")
                .current_dir(&active_dir)
                .spawn()
                .expect("spawn sleep holder"),
        );
        let child_pid = child.0.id();

        let active_report = check_path_in_use(active_dir.to_str().unwrap()).unwrap();
        assert!(active_report.in_use);
        assert_eq!(active_report.status, "in use");
        let matched = active_report
            .processes
            .iter()
            .find(|process| process.pid == child_pid)
            .expect("child process holding cwd must be listed");
        assert!(!matched.name.is_empty());

        drop(child);

        let after_report = check_path_in_use(active_dir.to_str().unwrap()).unwrap();
        assert!(!after_report.in_use);
        assert_eq!(after_report.status, "not in use");
        assert!(after_report.processes.is_empty());
    }

    #[test]
    fn row242_missing_path_returns_error_instead_of_not_in_use() {
        let temp = TestTempDir::new("row242-missing");
        let missing = temp.path().join("does-not-exist");
        let error = check_path_in_use(missing.to_str().unwrap()).unwrap_err();
        assert!(error.to_string().contains("cannot inspect"));
    }
}
