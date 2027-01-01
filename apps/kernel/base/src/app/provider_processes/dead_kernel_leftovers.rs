//! End abandoned provider work only when its launching kernel instance is gone.

#[cfg(target_os = "linux")]
use crate::provider::process_owner::{boot_id, home_identity, OWNER_ENV};
#[cfg(target_os = "linux")]
use crate::runtime::owned_process_signals::{
    linux_ancestors, linux_parent_and_start, linux_start, FrozenLinuxProcess,
};

#[cfg(target_os = "linux")]
fn owner<'a>(environ: &'a [u8], boot: &str, namespace: &str, home: &str) -> Option<(u32, &'a str)> {
    let marker = environ.split(|byte| *byte == 0).find_map(|entry| {
        let (key, value) = std::str::from_utf8(entry).ok()?.split_once('=')?;
        (key == OWNER_ENV).then_some(value)
    })?;
    let (pid, identity) = marker.split_once(':')?;
    let (start, scope) = identity.split_once(':')?;
    let (owner_boot, scope) = scope.split_once(':')?;
    let (owner_namespace, owner_home) = scope.rsplit_once(':')?;
    let pid = pid.parse().ok()?;
    (pid > 1
        && start.parse::<u64>().ok()? > 0
        && owner_boot == boot
        && owner_namespace == namespace
        && owner_home == home)
        .then_some((pid, start))
}

#[cfg(target_os = "linux")]
struct Candidate {
    pid: u32,
    start: String,
    owner_pid: u32,
}

/// Returns the live `(pid, start)` set of every verified `preserved_roots` entry and its
/// own descendant subtree (never parents, siblings, or reused PIDs).
#[cfg(target_os = "linux")]
fn preserved_tree(
    preserved_roots: &[(u32, u64)],
    live: &std::collections::HashMap<u32, (u32, String, u64)>,
) -> std::collections::BTreeSet<(u32, String)> {
    let root_pids: std::collections::BTreeMap<u32, u64> = preserved_roots
        .iter()
        .copied()
        .filter(|(pid, start)| live.get(pid).is_some_and(|(_, _, s)| s == start))
        .collect();
    if root_pids.is_empty() {
        return std::collections::BTreeSet::new();
    }
    let mut protected = std::collections::BTreeSet::new();
    for &root_pid in root_pids.keys() {
        if let Some((_, start_str, _)) = live.get(&root_pid) {
            protected.insert((root_pid, start_str.clone()));
        }
    }
    for (&pid, (_, start_str, start_ticks)) in live {
        if root_pids.contains_key(&pid) {
            continue;
        }
        let mut cur_pid = pid;
        let mut cur_start = *start_ticks;
        for _ in 0..64 {
            let Some(&(parent, _, _)) = live.get(&cur_pid) else {
                break;
            };
            if parent <= 1 || parent == cur_pid {
                break;
            }
            let Some(&(_, _, parent_start)) = live.get(&parent) else {
                break;
            };
            // A genuine descendant cannot have started before its parent.
            if cur_start < parent_start {
                break;
            }
            if root_pids.get(&parent) == Some(&parent_start) {
                protected.insert((pid, start_str.clone()));
                break;
            }
            cur_pid = parent;
            cur_start = parent_start;
        }
    }
    protected
}

#[cfg(target_os = "linux")]
pub fn stop() -> usize {
    stop_preserving(&[])
}

#[cfg(target_os = "linux")]
pub fn stop_preserving(preserved_roots: &[(u32, u64)]) -> usize {
    use std::os::unix::fs::MetadataExt as _;
    let (Ok(namespace), Ok(me), Some(boot), Some(home), Ok(ancestors)) = (
        std::fs::read_link("/proc/self/ns/pid"),
        std::fs::metadata("/proc/self"),
        boot_id(),
        home_identity(),
        linux_ancestors(),
    ) else {
        return 0;
    };
    let Some(namespace_name) = namespace.to_str() else {
        return 0;
    };
    let result = reap(&namespace, || {
        let mut live = std::collections::HashMap::new();
        let mut scanned = Vec::new();
        for entry in std::fs::read_dir("/proc")?.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            if pid <= 1
                || ancestors.contains(&pid)
                || !entry.metadata().is_ok_and(|m| m.uid() == me.uid())
            {
                continue;
            }
            let path = entry.path();
            // The launch PID has meaning only in the owner's PID namespace.
            // A restarted systemd service may have a new mount namespace.
            if std::fs::read_link(path.join("ns/pid")).ok().as_deref() != Some(namespace.as_path())
            {
                continue;
            }
            let Ok(Some((parent, start))) = linux_parent_and_start(pid) else {
                continue;
            };
            if !preserved_roots.is_empty() {
                if let Ok(start_ticks) = start.parse::<u64>() {
                    live.insert(pid, (parent, start.clone(), start_ticks));
                }
            }
            scanned.push((pid, path, start));
        }
        let protected = if preserved_roots.is_empty() {
            std::collections::BTreeSet::new()
        } else {
            preserved_tree(preserved_roots, &live)
        };
        let candidates = scanned
            .into_iter()
            .filter_map(|(pid, path, start)| {
                if protected.contains(&(pid, start.clone())) {
                    return None;
                }
                let environ = std::fs::read(path.join("environ")).ok()?;
                let (owner_pid, owner_start) = owner(&environ, boot, namespace_name, &home)?;
                if linux_start(owner_pid).ok()?.as_deref() == Some(owner_start) {
                    return None;
                }
                Some(Candidate {
                    pid,
                    start,
                    owner_pid,
                })
            })
            .collect();
        Ok(candidates)
    });
    result.unwrap_or_else(|error| {
        crate::logging::warn_with_fields(
            "daemon.provider_process_gc",
            "could not finish reaping processes left by dead kernels",
            serde_json::json!({"error": error.to_string()}),
        );
        0
    })
}

#[cfg(target_os = "linux")]
fn reap(
    namespace: &std::path::Path,
    mut discover: impl FnMut() -> std::io::Result<Vec<Candidate>>,
) -> std::io::Result<usize> {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut seen = std::collections::BTreeSet::new();
    let mut frozen = Vec::new();
    loop {
        if Instant::now() >= deadline {
            return Err(std::io::Error::other(
                "orphan provider processes did not settle",
            ));
        }
        let mut new = false;
        for Candidate {
            pid,
            start,
            owner_pid,
        } in discover()?
        {
            if !seen.insert((pid, start.clone())) {
                continue;
            }
            new = true;
            if let Some(process) = FrozenLinuxProcess::stop(pid, &start)? {
                frozen.push((pid, owner_pid, process));
            }
        }
        if !new {
            break;
        }
        // A waiting shell must stop before any owned child is killed. Once all
        // threads are stopped, rescan for work they forked during the sweep.
        loop {
            let mut quiescent = true;
            for (_, _, process) in &frozen {
                quiescent &= process.is_quiescent(namespace)?;
            }
            if quiescent {
                break;
            }
            if Instant::now() >= deadline {
                // Another sweep can finish these processes. Resuming a shell
                // here could race with another kernel reaping the same owner.
                return Err(std::io::Error::other(
                    "orphan provider processes did not freeze",
                ));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let mut killed = 0;
    for (pid, owner_pid, process) in frozen {
        match process.kill() {
            Ok(()) => {
                killed += 1;
                crate::logging::warn_with_fields(
                    "daemon.provider_process_gc",
                    "reaped provider process left by a dead kernel",
                    serde_json::json!({"pid": pid, "owner_pid": owner_pid}),
                );
            }
            Err(error) => crate::logging::warn_with_fields(
                "daemon.provider_process_gc",
                "could not reap provider process left by a dead kernel",
                serde_json::json!({"pid": pid, "owner_pid": owner_pid, "error": error.to_string()}),
            ),
        }
    }
    Ok(killed)
}

#[cfg(not(target_os = "linux"))]
pub fn stop() -> usize {
    0
}

#[cfg(not(target_os = "linux"))]
pub fn stop_preserving(_preserved_roots: &[(u32, u64)]) -> usize {
    0
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn provider_owner_must_include_start_time_and_current_boot() {
        assert_eq!(
            owner(
                b"CHARIOX_PROVIDER_OWNER_INSTANCE=42:123:boot:pid:[123]:home-a",
                "boot",
                "pid:[123]",
                "home-a"
            ),
            Some((42, "123"))
        );
        assert_eq!(
            owner(
                b"CHARIOX_PROVIDER_OWNER_PID=42",
                "boot",
                "pid:[123]",
                "home-a"
            ),
            None
        );
        assert_eq!(
            owner(
                b"CHARIOX_PROVIDER_OWNER_INSTANCE=42:123:old_boot:pid:[123]:home-a",
                "boot",
                "pid:[123]",
                "home-a"
            ),
            None
        );
        assert_eq!(
            owner(
                b"CHARIOX_PROVIDER_OWNER_INSTANCE=42:0:boot:pid:[123]:home-a",
                "boot",
                "pid:[123]",
                "home-a"
            ),
            None
        );
        assert_eq!(
            owner(
                b"CHARIOX_PROVIDER_OWNER_INSTANCE=42:123:boot:pid:[999]:home-a",
                "boot",
                "pid:[123]",
                "home-a"
            ),
            None
        );
        assert_eq!(
            owner(
                b"CHARIOX_PROVIDER_OWNER_INSTANCE=42:123:boot:pid:[123]:home-b",
                "boot",
                "pid:[123]",
                "home-a"
            ),
            None
        );
    }

    #[test]
    fn child_first_reap_never_releases_a_waiting_shell_to_fork_again() {
        use crate::runtime::bounded_process::BoundedChildExt as _;
        use std::io::{BufRead, BufReader};
        use std::process::{Child, Stdio};

        struct Fixture {
            child: Child,
            cleanup: crate::runtime::process_resources::Run,
        }
        impl Drop for Fixture {
            fn drop(&mut self) {
                self.cleanup.end();
                let _ = self.child.bounded_wait();
            }
        }

        let root = crate::test_support::TestTempDir::new("provider-cleanup-child-first");
        let cleanup = crate::runtime::process_resources::Run::new("child-first-test").unwrap();
        let mut command = crate::process_spawn::command("sh");
        command
            .args([
                "-c",
                r#"sleep 600 & child=$!; echo "$child"; wait "$child"; touch MARKER; sleep 600 & echo "$!" > FORK; wait"#,
            ])
            .current_dir(root.path())
            .stdout(Stdio::piped());
        let child = crate::process_spawn::spawn_command(command, &cleanup).unwrap();
        let mut fixture = Fixture { child, cleanup };
        let parent_pid = fixture.child.id();
        let mut line = String::new();
        BufReader::new(fixture.child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let child_pid: u32 = line.trim().parse().unwrap();
        let birth = |pid| linux_start(pid).unwrap().unwrap();
        let parent_start = birth(parent_pid);
        let child_start = birth(child_pid);
        let namespace = std::fs::read_link("/proc/self/ns/pid").unwrap();

        let mut scan = 0;
        let killed = reap(&namespace, || {
            scan += 1;
            Ok(match scan {
                1 => vec![Candidate {
                    pid: child_pid,
                    start: child_start.clone(),
                    owner_pid: 2,
                }],
                2 => {
                    // The parent is discovered on a subsequent scan. A child
                    // killed eagerly would release the shell during this gap.
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    vec![Candidate {
                        pid: parent_pid,
                        start: parent_start.clone(),
                        owner_pid: 2,
                    }]
                }
                _ => Vec::new(),
            })
        })
        .unwrap();

        assert_eq!(killed, 2);
        assert!(scan >= 3);
        assert!(!fixture.child.bounded_wait().unwrap().success());
        assert!(!root.path().join("MARKER").exists());
        assert!(!root.path().join("FORK").exists());
    }

    #[test]
    fn preserved_tree_spares_only_exact_root_and_its_descendants() {
        let mut live = std::collections::HashMap::new();
        // Parent of the root (must NOT be spared)
        live.insert(10, (1, "100".to_string(), 100));
        // Verified root (pid 20, start 200)
        live.insert(20, (10, "200".to_string(), 200));
        // Child and grandchild of verified root (MUST be spared)
        live.insert(21, (20, "210".to_string(), 210));
        live.insert(22, (21, "220".to_string(), 220));
        // Sibling of verified root under same parent 10 (must NOT be spared)
        live.insert(30, (10, "205".to_string(), 205));
        // Reused PID root whose start_ticks does NOT match saved 999 (must NOT be spared)
        live.insert(40, (1, "500".to_string(), 500));
        live.insert(41, (40, "510".to_string(), 510));
        // Process claiming parent 20 but older than root 20 (impossible / reused parent; must NOT be spared)
        live.insert(50, (20, "150".to_string(), 150));

        let spared = preserved_tree(&[(20, 200), (40, 999)], &live);
        assert!(spared.contains(&(20, "200".into())));
        assert!(spared.contains(&(21, "210".into())));
        assert!(spared.contains(&(22, "220".into())));
        assert!(!spared.contains(&(10, "100".into())));
        assert!(!spared.contains(&(30, "205".into())));
        assert!(!spared.contains(&(40, "500".into())));
        assert!(!spared.contains(&(41, "510".into())));
        assert!(!spared.contains(&(50, "150".into())));
    }
}
