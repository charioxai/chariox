//! Public process metadata for authenticated MP-10 product-route observation and self-reported
//! kernel identity (Row 609).

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::Path;
use std::sync::OnceLock;

use serde::Serialize;
use sha2::{Digest as _, Sha256};

static EXECUTABLE_SHA256: OnceLock<Option<String>> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RuntimeKernelIdentity {
    pub(crate) daemon_id: String,
    pub(crate) machine_id: String,
    pub(crate) machine_alias: Option<String>,
    pub(crate) pid: u32,
    pub(crate) linux_boot_id: Option<String>,
    pub(crate) start_time_ticks: Option<String>,
    pub(crate) started_at_ms: u64,
    pub(crate) local_daemon_protocol_version: u32,
    pub(crate) release_version: String,
    pub(crate) source_commit: Option<String>,
    pub(crate) executable_sha256: Option<String>,
}

pub(crate) fn current() -> Option<crate::local::KernelRuntimeProcessIdentity> {
    for_pid(std::process::id())
}

pub(crate) fn source_commit() -> Option<&'static str> {
    option_env!("CHARIOX_SOURCE_COMMIT")
        .or_else(|| option_env!("CHARIOX_BUILD_SOURCE_COMMIT").filter(|s| *s != "unknown"))
}

/// Warms the cached SHA-256 of the running executable in the background so startup is not delayed.
pub(crate) fn warm_executable_sha256_async() {
    let _ = std::thread::Builder::new()
        .name("chariox-exe-sha256".into())
        .spawn(|| {
            let _ = executable_sha256();
        });
}

pub(crate) fn executable_sha256() -> Option<&'static str> {
    EXECUTABLE_SHA256
        .get_or_init(compute_current_executable_sha256)
        .as_deref()
}

fn compute_current_executable_sha256() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        // `/proc/self/exe` resolves to the running binary's inode even if replaced on disk.
        if let Ok(digest) = hash_file_sha256(Path::new("/proc/self/exe")) {
            return Some(digest);
        }
    }
    let exe = std::env::current_exe().ok()?;
    hash_file_sha256(&exe).ok()
}

pub(crate) fn hash_file_sha256(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

pub(crate) fn collect_runtime_identity(
    daemon_id: String,
    machine_id: String,
    machine_alias: Option<String>,
    started_at_ms: u64,
) -> RuntimeKernelIdentity {
    let process = current();
    RuntimeKernelIdentity {
        daemon_id,
        machine_id,
        machine_alias,
        pid: process
            .as_ref()
            .map_or_else(std::process::id, |entry| entry.pid),
        linux_boot_id: process.as_ref().map(|entry| entry.linux_boot_id.clone()),
        start_time_ticks: process.map(|entry| entry.start_time_ticks),
        started_at_ms,
        local_daemon_protocol_version: crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
        release_version: crate::release_version().to_owned(),
        source_commit: source_commit().map(str::to_owned),
        executable_sha256: executable_sha256().map(str::to_owned),
    }
}

pub(crate) fn for_pid(pid: u32) -> Option<crate::local::KernelRuntimeProcessIdentity> {
    #[cfg(target_os = "linux")]
    {
        let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        let stat = crate::runtime::proc_file::text(format!("/proc/{pid}/stat")).ok()?;
        parse(pid, &boot_id, &stat)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse(
    pid: u32,
    boot_id: &str,
    stat: &str,
) -> Option<crate::local::KernelRuntimeProcessIdentity> {
    let boot_id = boot_id.trim().to_ascii_lowercase();
    if pid == 0
        || boot_id.len() != 36
        || !boot_id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        || !stat.starts_with(&format!("{pid} ("))
    {
        return None;
    }
    let close = stat.rfind(')')?;
    let fields = stat[close + 1..].split_whitespace().collect::<Vec<_>>();
    if matches!(*fields.first()?, "Z" | "X") {
        return None;
    }
    let ticks = *fields.get(19)?;
    if ticks.is_empty() || !ticks.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(crate::local::KernelRuntimeProcessIdentity {
        pid,
        linux_boot_id: boot_id,
        start_time_ticks: ticks.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestTempDir;

    #[cfg(target_os = "linux")]
    #[test]
    fn row1979_a_process_whose_name_is_no_text_has_an_identity() {
        let odd = crate::runtime::proc_file::OddlyNamed::start(|_| {});
        assert_eq!(for_pid(odd.pid()).unwrap().pid, odd.pid());
    }

    const BOOT: &str = "b4a8b0e7-0f5b-4fd8-bcd9-ccc1e8b3c5ac";
    fn stat(pid: u32, ticks: &str, state: &str) -> String {
        format!(
            "{pid} (kernel (named) process) {state} 1 {} {ticks}\n",
            vec!["0"; 17].join(" ")
        )
    }
    #[test]
    fn parses_native_process_metadata_with_spaces_and_parentheses() {
        let identity = parse(42, BOOT, &stat(42, "7712345", "S")).unwrap();
        assert_eq!(identity.pid, 42);
        assert_eq!(identity.linux_boot_id, BOOT);
        assert_eq!(identity.start_time_ticks, "7712345");
    }
    #[test]
    fn rejects_foreign_or_malformed_process_metadata() {
        assert!(parse(42, BOOT, &stat(43, "7712345", "S")).is_none());
        assert!(parse(42, "not-a-boot-id", &stat(42, "7712345", "S")).is_none());
        assert!(parse(42, BOOT, &stat(42, "invalid", "S")).is_none());
        assert!(parse(42, BOOT, &stat(42, "7712345", "Z")).is_none());
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn current_identity_is_this_native_linux_process() {
        let identity = current().expect("native Linux process metadata");
        assert_eq!(identity.pid, std::process::id());
        assert_eq!(identity, current().unwrap());
    }

    #[test]
    fn row609_hash_file_sha256_computes_exact_digest() {
        let temp = TestTempDir::new("row609-sha256");
        let file = temp.path().join("sample.bin");
        std::fs::write(&file, b"chariox-kernel-identity").unwrap();
        let digest = hash_file_sha256(&file).unwrap();
        assert_eq!(digest.len(), 64);
        assert!(digest
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        assert_eq!(
            digest,
            "dbaf90986826ef7785e7098595e9008405de2fae2d93816346aec3ca5b783299"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn row609_runtime_identity_reports_pid_stat_ticks_protocol_and_binary_sha() {
        let identity = collect_runtime_identity(
            "kernel-test".into(),
            "machine-test".into(),
            Some("test-box".into()),
            1_700_000_000_000,
        );
        assert_eq!(identity.daemon_id, "kernel-test");
        assert_eq!(identity.machine_id, "machine-test");
        assert_eq!(identity.machine_alias.as_deref(), Some("test-box"));
        assert_eq!(identity.pid, std::process::id());
        assert!(identity
            .linux_boot_id
            .as_deref()
            .is_some_and(|b| b.len() == 36));
        assert!(identity
            .start_time_ticks
            .as_deref()
            .is_some_and(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())));
        assert_eq!(identity.started_at_ms, 1_700_000_000_000);
        assert_eq!(
            identity.local_daemon_protocol_version,
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION
        );
        assert_eq!(identity.release_version, crate::release_version());
        let sha = identity
            .executable_sha256
            .as_deref()
            .expect("running Linux executable sha256 must be computed");
        assert_eq!(sha.len(), 64);
        assert!(sha
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    }
}
