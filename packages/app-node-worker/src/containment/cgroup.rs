//! Linux cgroup v2 memory cap for the contained Node.js child.
//! Uses a delegated cgroup v2 hierarchy when writable (`CHARIOX_NODE_CGROUP_ROOT`
//! or the supervisor's own `/sys/fs/cgroup/<path>`), bounding native `Buffer`
//! and V8 memory together via `memory.max` + `memory.swap.max=0`.
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_GROUP: AtomicU64 = AtomicU64::new(1);

pub struct CgroupGuard {
    path: PathBuf,
}

impl CgroupGuard {
    /// Best-effort attach `child_pid` to a dedicated cgroup v2 with `memory.max`.
    /// Returns `None` when the host has no delegated writable cgroup v2 subtree
    /// (the supervisor's RSS watchdog still enforces `memory_limit_bytes`).
    pub fn attach(child_pid: libc::pid_t, memory_limit_bytes: u64) -> Option<Self> {
        let parent = delegated_cgroup_root()?;
        let seq = NEXT_GROUP.fetch_add(1, Ordering::Relaxed);
        let group = parent.join(format!("chariox-node-{}-{seq}", std::process::id()));
        fs::create_dir(&group).ok()?;
        let setup = (|| -> std::io::Result<()> {
            fs::write(group.join("memory.max"), format!("{memory_limit_bytes}\n"))?;
            // Disable swap inside the worker cgroup when swap controller is enabled.
            let _ = fs::write(group.join("memory.swap.max"), "0\n");
            fs::write(group.join("cgroup.procs"), format!("{child_pid}\n"))?;
            Ok(())
        })();
        if setup.is_err() {
            let _ = fs::remove_dir(&group);
            return None;
        }
        Some(Self { path: group })
    }

    pub fn oom_killed(&self) -> bool {
        let Ok(events) = fs::read_to_string(self.path.join("memory.events")) else {
            return false;
        };
        events.lines().any(|line| {
            let mut parts = line.split_whitespace();
            matches!(parts.next(), Some("oom_kill" | "oom"))
                && parts
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0)
                    > 0
        })
    }
}

impl Drop for CgroupGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.path);
    }
}

fn delegated_cgroup_root() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("CHARIOX_NODE_CGROUP_ROOT") {
        let path = PathBuf::from(root);
        if is_usable_v2_parent(&path) {
            return Some(path);
        }
    }
    let self_cg = fs::read_to_string("/proc/self/cgroup").ok()?;
    let rel = self_cg
        .lines()
        .find_map(|line| line.strip_prefix("0::"))?
        .trim();
    let candidate = if rel == "/" || rel.is_empty() {
        PathBuf::from("/sys/fs/cgroup")
    } else {
        PathBuf::from("/sys/fs/cgroup").join(rel.trim_start_matches('/'))
    };
    is_usable_v2_parent(&candidate).then_some(candidate)
}

fn is_usable_v2_parent(path: &Path) -> bool {
    let Ok(controllers) = fs::read_to_string(path.join("cgroup.subtree_control")) else {
        return false;
    };
    controllers.split_whitespace().any(|c| c == "memory")
}
