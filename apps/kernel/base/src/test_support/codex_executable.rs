//! MP-08 / MP-11: a deterministic Codex for isolated source tests. Tests that only need a live Codex
//! run never start the machine's Codex, whose start time (and presence) the host decides.
use std::{ffi::OsString, os::unix::fs::PermissionsExt};

/// The fake official app-server this executable runs: it answers `/readyz` at once and accepts
/// `initialize`, `thread/start` and `turn/start` without a model across every split test group.
const APP_SERVER_SCRIPT: &str = include_str!("codex_app_server.py");

pub struct TestCodexExecutable {
    _root: super::TestWorktree,
    previous: Option<OsString>,
}

impl Default for TestCodexExecutable {
    fn default() -> Self {
        Self::new()
    }
}

impl TestCodexExecutable {
    pub fn new() -> Self {
        assert!(super::environment_test_isolated());
        let root = super::TestWorktree::new("codex-executable");
        let quote = |path: &std::path::Path| {
            format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
        };
        let server_script = root.path().join("codex-app-server.py");
        std::fs::write(&server_script, APP_SERVER_SCRIPT).unwrap();
        let executable = root.path().join("codex");
        std::fs::write(
            &executable,
            format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo fixture; exit; fi\nwhile [ \"$#\" -gt 0 ]; do if [ \"$1\" = --listen ]; then shift; export UIQA_CODEX_LISTEN=\"$1\"; break; fi; shift; done\nexport UIQA_CODEX_CHECKS={}\nexport UIQA_CODEX_LAUNCHES={}\nexec python3 {}\n",
                quote(&root.path().join("checks")),
                quote(&root.path().join("launches")),
                quote(&server_script),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let previous = std::env::var_os("CHARIOX_CODEX_BIN");
        std::env::set_var("CHARIOX_CODEX_BIN", &executable);
        Self {
            _root: root,
            previous,
        }
    }
}

impl Drop for TestCodexExecutable {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(previous) => std::env::set_var("CHARIOX_CODEX_BIN", previous),
            None => std::env::remove_var("CHARIOX_CODEX_BIN"),
        }
    }
}
