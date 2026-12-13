mod dev_stub_adapter;

use super::{
    apply_managed_provider_isolation, apply_workspace_write_fence, plan_antigravity_launch,
    plan_claude_launch, plan_codex_launch, plan_opencode_launch, resolve_claude_executable,
    resolve_codex_executable, resolve_opencode_executable, workspace_write_fence_supported,
    LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
};
use crate::error::DaemonError;

use dev_stub_adapter::{DevStubAdapter, DEV_STUB_ADAPTER};
#[cfg(test)]
use dev_stub_adapter::{
    FailingPtyAdapter, ManagedDevStubAdapter, FAILING_PTY_ADAPTER, MANAGED_DEV_STUB_ADAPTER,
};

fn preflight_provider_working_directory(
    request: &LaunchProviderRequest,
) -> Result<(), DaemonError> {
    if !(crate::provider::managed_provider_isolation_required()
        && request.uses_workspace_live_sync())
    {
        if let Some(working_directory) = request.working_directory.as_deref() {
            crate::git_worktree_placement::preflight_working_directory(
                working_directory,
                "provider launch",
                false,
                &[],
            )?;
        }
    }
    Ok(())
}

pub trait AgentEndpointAdapter: Send + Sync {
    fn key(&self) -> &'static str;
    fn connect(&self, request: &LaunchProviderRequest)
        -> Result<ProviderLaunchResult, DaemonError>;
    fn requires_authoritative_turn_completion(&self) -> bool {
        false
    }
    fn supports_workspace_live_sync_write_enforcement(&self) -> bool {
        false
    }
    fn workspace_live_sync_write_enforcement_unavailable_reason(&self) -> &'static str {
        "this adapter cannot guarantee that provider-session writes are restricted to Chariox workspace live sync tools"
    }
    fn supports_turn_scoped_execution_config(&self) -> bool {
        false
    }
    /// Whether a turn can go on in a new provider process of this adapter: the harness resumes
    /// its native session, or the kernel carries the conversation, from a finished step.
    fn resumes_conversation_in_new_process(&self) -> bool {
        false
    }
    /// Resolves the official provider CLI executable for a brokered App harness.
    fn resolve_app_harness_executable(&self) -> Result<Option<std::path::PathBuf>, DaemonError> {
        Ok(None)
    }
    /// Builds the official non-interactive CLI arguments for a brokered App harness prompt.
    fn app_harness_invocation_args(
        &self,
        _prompt: &str,
        _requires_write: bool,
        _model: Option<&str>,
    ) -> Option<Vec<String>> {
        None
    }
    fn park(&self, run: &RuntimeProviderRun);
    fn resume(&self, run: &RuntimeProviderRun);
    fn terminate(&self, run: &RuntimeProviderRun);
}

#[derive(Debug, Clone, Copy)]
pub struct ProviderRegistry {
    pub(super) dev_stub_enabled: bool,
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self {
            dev_stub_enabled: cfg!(test) || super::dev_stub_enabled(),
        }
    }

    pub fn registered_adapter_count(&self) -> usize {
        #[cfg(test)]
        {
            7
        }

        #[cfg(not(test))]
        {
            5
        }
    }

    pub fn resolve(&self, key: &str) -> Option<&'static dyn AgentEndpointAdapter> {
        match key {
            DevStubAdapter::KEY => Some(&DEV_STUB_ADAPTER),
            ClaudeAdapter::KEY => Some(&CLAUDE_ADAPTER),
            CodexAdapter::KEY => Some(&CODEX_ADAPTER),
            OpenCodeAdapter::KEY => Some(&OPENCODE_ADAPTER),
            AntigravityAdapter::KEY => Some(&ANTIGRAVITY_ADAPTER),
            #[cfg(test)]
            ManagedDevStubAdapter::KEY => Some(&MANAGED_DEV_STUB_ADAPTER),
            #[cfg(test)]
            FailingPtyAdapter::KEY => Some(&FAILING_PTY_ADAPTER),
            _ => None,
        }
    }

    pub fn registered_adapter_keys(&self) -> Vec<String> {
        let keys = vec![
            DevStubAdapter::KEY.to_string(),
            ClaudeAdapter::KEY.to_string(),
            CodexAdapter::KEY.to_string(),
            OpenCodeAdapter::KEY.to_string(),
            AntigravityAdapter::KEY.to_string(),
        ];
        #[cfg(not(test))]
        return keys;
        #[cfg(test)]
        {
            let mut keys = keys;
            keys.push(ManagedDevStubAdapter::KEY.to_string());
            keys.push(FailingPtyAdapter::KEY.to_string());
            keys
        }
    }

    pub fn advertised_provider_ids(&self) -> Vec<String> {
        self.advertised_provider_ids_from(&super::PROVIDERS)
    }

    pub(crate) fn advertised_provider_ids_from(
        &self,
        providers: &[super::ProviderDescriptor],
    ) -> Vec<String> {
        let mut ids = vec![DevStubAdapter::KEY.to_string()];
        for descriptor in providers {
            ids.push(descriptor.id.to_string());
            ids.extend(
                descriptor
                    .backends
                    .iter()
                    .filter(|backend| backend.id != descriptor.id)
                    .map(|backend| backend.id.to_string()),
            );
        }
        #[cfg(not(test))]
        return ids;
        #[cfg(test)]
        {
            let mut ids = ids;
            ids.push(ManagedDevStubAdapter::KEY.to_string());
            ids.push(FailingPtyAdapter::KEY.to_string());
            ids
        }
    }
}

#[derive(Debug, Default)]
struct ClaudeAdapter;

impl ClaudeAdapter {
    const KEY: &'static str = "claude";
}

static CLAUDE_ADAPTER: ClaudeAdapter = ClaudeAdapter;

impl AgentEndpointAdapter for ClaudeAdapter {
    fn key(&self) -> &'static str {
        Self::KEY
    }

    fn resumes_conversation_in_new_process(&self) -> bool {
        true
    }

    fn supports_workspace_live_sync_write_enforcement(&self) -> bool {
        workspace_write_fence_supported()
    }

    fn workspace_live_sync_write_enforcement_unavailable_reason(&self) -> &'static str {
        "managed workspace live sync needs selective write fencing, which is only implemented on macOS for this adapter; use tracked mode on this worker or run the managed provider on a supported host"
    }

    fn connect(
        &self,
        request: &LaunchProviderRequest,
    ) -> Result<ProviderLaunchResult, DaemonError> {
        preflight_provider_working_directory(request)?;
        let mut launch = plan_claude_launch(Some(request))?;
        launch.process_label = format!("claude:{}:{}", request.provider, request.model);
        launch.working_directory = request.working_directory.clone();
        let launch = apply_workspace_write_fence(launch, request)?;
        apply_managed_provider_isolation(launch, request)
    }

    fn resolve_app_harness_executable(&self) -> Result<Option<std::path::PathBuf>, DaemonError> {
        resolve_claude_executable().map(Some)
    }

    fn app_harness_invocation_args(
        &self,
        prompt: &str,
        _requires_write: bool,
        model: Option<&str>,
    ) -> Option<Vec<String>> {
        let mut args = vec![
            "-p".to_string(),
            "--no-session-persistence".to_string(),
            "--output-format".to_string(),
            "text".to_string(),
        ];
        if let Some(m) = model {
            args.push("--model".to_string());
            args.push(m.to_string());
        }
        args.push("--".to_string());
        args.push(prompt.to_string());
        Some(args)
    }

    fn park(&self, _run: &RuntimeProviderRun) {}

    fn resume(&self, _run: &RuntimeProviderRun) {}

    fn terminate(&self, _run: &RuntimeProviderRun) {}
}

#[derive(Debug, Default)]
struct OpenCodeAdapter;

impl OpenCodeAdapter {
    const KEY: &'static str = "opencode";
}

static OPENCODE_ADAPTER: OpenCodeAdapter = OpenCodeAdapter;

impl AgentEndpointAdapter for OpenCodeAdapter {
    fn key(&self) -> &'static str {
        Self::KEY
    }

    fn supports_workspace_live_sync_write_enforcement(&self) -> bool {
        workspace_write_fence_supported()
    }

    fn workspace_live_sync_write_enforcement_unavailable_reason(&self) -> &'static str {
        "managed workspace live sync needs selective write fencing, which is only implemented on macOS for this adapter; use tracked mode on this worker or run the managed provider on a supported host"
    }

    fn connect(
        &self,
        request: &LaunchProviderRequest,
    ) -> Result<ProviderLaunchResult, DaemonError> {
        preflight_provider_working_directory(request)?;
        let mut launch = plan_opencode_launch(Some(request))?;
        launch.process_label = format!("opencode:{}:{}", request.provider, request.model);
        launch.pty_target = None;
        launch.working_directory = request.working_directory.clone();
        let launch = apply_workspace_write_fence(launch, request)?;
        apply_managed_provider_isolation(launch, request)
    }

    fn resolve_app_harness_executable(&self) -> Result<Option<std::path::PathBuf>, DaemonError> {
        resolve_opencode_executable().map(Some)
    }

    fn app_harness_invocation_args(
        &self,
        prompt: &str,
        _requires_write: bool,
        model: Option<&str>,
    ) -> Option<Vec<String>> {
        let mut args = vec!["run".to_string(), "--pure".to_string()];
        if let Some(m) = model {
            args.push("--model".to_string());
            args.push(m.to_string());
        }
        args.push("--".to_string());
        args.push(prompt.to_string());
        Some(args)
    }

    fn park(&self, _run: &RuntimeProviderRun) {}

    fn resume(&self, _run: &RuntimeProviderRun) {}

    fn terminate(&self, _run: &RuntimeProviderRun) {}
}

#[derive(Debug, Default)]
struct CodexAdapter;

impl CodexAdapter {
    const KEY: &'static str = "codex";
}

static CODEX_ADAPTER: CodexAdapter = CodexAdapter;

impl AgentEndpointAdapter for CodexAdapter {
    fn key(&self) -> &'static str {
        Self::KEY
    }

    fn requires_authoritative_turn_completion(&self) -> bool {
        true
    }

    fn supports_workspace_live_sync_write_enforcement(&self) -> bool {
        workspace_write_fence_supported()
    }

    fn workspace_live_sync_write_enforcement_unavailable_reason(&self) -> &'static str {
        "managed workspace live sync needs selective write fencing, which is only implemented on macOS for this adapter; use tracked mode on this worker or run the managed provider on a supported host"
    }

    fn supports_turn_scoped_execution_config(&self) -> bool {
        true
    }

    fn connect(
        &self,
        request: &LaunchProviderRequest,
    ) -> Result<ProviderLaunchResult, DaemonError> {
        preflight_provider_working_directory(request)?;
        let mut launch = plan_codex_launch(Some(request))?;
        launch.process_label = format!("codex:{}:{}", request.provider, request.model);
        launch.pty_target = None;
        launch.working_directory = request.working_directory.clone();
        let launch = apply_workspace_write_fence(launch, request)?;
        apply_managed_provider_isolation(launch, request)
    }

    fn resolve_app_harness_executable(&self) -> Result<Option<std::path::PathBuf>, DaemonError> {
        resolve_codex_executable().map(Some)
    }

    fn app_harness_invocation_args(
        &self,
        prompt: &str,
        requires_write: bool,
        model: Option<&str>,
    ) -> Option<Vec<String>> {
        let mut args = vec![
            "exec".to_string(),
            "--skip-git-repo-check".to_string(),
            "--ephemeral".to_string(),
            "--color".to_string(),
            "never".to_string(),
            "--sandbox".to_string(),
            if requires_write {
                "workspace-write"
            } else {
                "read-only"
            }
            .to_string(),
        ];
        if let Some(m) = model {
            args.push("--model".to_string());
            args.push(m.to_string());
        }
        args.push("--".to_string());
        args.push(prompt.to_string());
        Some(args)
    }

    fn park(&self, _run: &RuntimeProviderRun) {}

    fn resume(&self, _run: &RuntimeProviderRun) {}

    fn terminate(&self, _run: &RuntimeProviderRun) {}
}

#[derive(Debug, Default)]
struct AntigravityAdapter;

impl AntigravityAdapter {
    const KEY: &'static str = "antigravity";
}

static ANTIGRAVITY_ADAPTER: AntigravityAdapter = AntigravityAdapter;

impl AgentEndpointAdapter for AntigravityAdapter {
    fn key(&self) -> &'static str {
        Self::KEY
    }

    fn requires_authoritative_turn_completion(&self) -> bool {
        true
    }

    fn resumes_conversation_in_new_process(&self) -> bool {
        true
    }

    fn supports_workspace_live_sync_write_enforcement(&self) -> bool {
        workspace_write_fence_supported()
    }

    fn workspace_live_sync_write_enforcement_unavailable_reason(&self) -> &'static str {
        "managed workspace live sync needs selective write fencing, which is only implemented on macOS for this adapter; use tracked mode on this worker or run the managed provider on a supported host"
    }

    fn supports_turn_scoped_execution_config(&self) -> bool {
        true
    }

    fn connect(
        &self,
        request: &LaunchProviderRequest,
    ) -> Result<ProviderLaunchResult, DaemonError> {
        preflight_provider_working_directory(request)?;
        let mut launch = plan_antigravity_launch(Some(request))?;
        let mut steer_hooks =
            crate::provider::antigravity_runtime::attach_antigravity_steer_hooks(&mut launch)?;
        launch.process_label = format!("antigravity:{}:{}", request.provider, request.model);
        launch.pty_target = None;
        launch.working_directory = request.working_directory.clone();
        let launch = apply_workspace_write_fence(launch, request)?;
        let launch = apply_managed_provider_isolation(launch, request)?;
        if let Some(hooks) = steer_hooks.as_mut() {
            hooks.persist_for_launch();
        }
        Ok(launch)
    }

    fn park(&self, _run: &RuntimeProviderRun) {}

    fn resume(&self, _run: &RuntimeProviderRun) {}

    fn terminate(&self, run: &RuntimeProviderRun) {
        if let Some(dir) = run
            .pty_env()
            .get(crate::provider::antigravity_runtime::ANTIGRAVITY_STEER_HOOK_DIR_ENV)
        {
            crate::provider::antigravity_runtime::cleanup_antigravity_steer_hook_dir(
                std::path::Path::new(dir),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::{LaunchProviderRequest, ProviderRegistry};

    const PATH1_ADAPTER_FIXTURE_PROVIDER_ENV: &str =
        "CHARIOX_REGISTRY_PATH1_ADAPTER_FIXTURE_PROVIDER";
    const PATH1_ADAPTER_FIXTURE_ROOT_ENV: &str = "CHARIOX_REGISTRY_PATH1_ADAPTER_FIXTURE_ROOT";
    const PATH1_SUPERVISOR_CONTROL_ENV_NAMES: &[&str] = &[
        "CHARIOX_MANAGED_REPOSITORY_ROOT",
        "CHARIOX_KERNEL_HOST",
        "CHARIOX_KERNEL_PORT",
        "CHARIOX_ACCEPT_REMOTE_LEASES",
        "CHARIOX_KERNEL_RUNTIME_ROLE",
        "CHARIOX_REMOTE_LEASE_CAPACITY",
        "CHARIOX_LEASE_WORKER_HOME_CALLER",
        "CHARIOX_MANAGED_PROVIDER_TOPOLOGY",
        "CHARIOX_MANAGED_RELEASE_MANIFEST",
        "CHARIOX_MANAGED_KERNEL_BINARY",
    ];

    struct Path1AdapterFixtureRoot(PathBuf);

    impl Drop for Path1AdapterFixtureRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_fake_adapter_executable(path: &std::path::Path) {
        fs::write(path, "#!/bin/sh\nexit 0\n").expect("fixture executable should be written");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))
                .expect("fixture executable should be executable");
        }
    }

    fn assert_path1_adapter_scrubs_supervisor_controls(provider: &str, root: &std::path::Path) {
        assert!(matches!(provider, "codex" | "claude"));
        let executable = root.join("bin").join(provider);
        let working_directory = root.join("workspace");
        let provider_environment = std::collections::BTreeMap::from([(
            "CHARIOX_PROVIDER_ENV_TEST".to_string(),
            "preserved-provider-value".to_string(),
        )])
        .into_iter()
        .chain(
            PATH1_SUPERVISOR_CONTROL_ENV_NAMES
                .iter()
                .map(|name| ((*name).to_string(), "provider-supplied-control".to_string())),
        )
        .collect();
        let request = LaunchProviderRequest::new(
            format!("session-path1-{provider}-environment"),
            provider,
            provider,
            "fixture-account",
            "fixture-model",
        )
        .with_working_directory(working_directory.clone())
        .with_provider_account_env(provider_environment);
        let launch = ProviderRegistry::new()
            .resolve(provider)
            .expect("provider adapter should be registered")
            .connect(&request)
            .expect("ordinary Path-1 adapter launch should resolve");
        let expected_program = executable.to_string_lossy().into_owned();

        assert_eq!(
            confined(&launch).0,
            expected_program,
            "ordinary Path-1 must keep the selected provider executable as the confined program"
        );
        assert_eq!(launch.working_directory.as_ref(), Some(&working_directory));
        assert_eq!(
            launch
                .pty_env
                .get("CHARIOX_PROVIDER_ENV_TEST")
                .map(String::as_str),
            Some("preserved-provider-value"),
            "ordinary Path-1 must preserve explicit provider account environment"
        );
        for &name in PATH1_SUPERVISOR_CONTROL_ENV_NAMES {
            assert!(
                launch.pty_env_remove.iter().any(|removed| removed == name),
                "ordinary {provider} adapter must remove inherited control {name}"
            );
            assert!(
                !launch.pty_env.contains_key(name),
                "ordinary {provider} adapter must discard explicit control {name}"
            );
        }
        for name in ["HOME", "PATH", "CHARIOX_PROVIDER_ENV_TEST"] {
            assert!(
                !launch.pty_env_remove.iter().any(|removed| removed == name),
                "ordinary {provider} adapter must preserve environment {name}"
            );
        }
        if let Some(dir) = launch
            .pty_env
            .get(crate::provider::antigravity_runtime::ANTIGRAVITY_STEER_HOOK_DIR_ENV)
        {
            crate::provider::antigravity_runtime::cleanup_antigravity_steer_hook_dir(
                std::path::Path::new(dir),
            );
        }
    }

    #[test]
    fn authoritative_completion_is_an_adapter_capability() {
        let registry = ProviderRegistry::new();
        for (key, required) in [
            ("codex", true),
            ("claude", false),
            ("opencode", false),
            ("dev-stub", false),
        ] {
            assert_eq!(
                registry
                    .resolve(key)
                    .expect("provider adapter should be registered")
                    .requires_authoritative_turn_completion(),
                required,
                "unexpected authoritative-completion policy for {key}",
            );
        }
    }

    #[test]
    fn advertised_provider_ids_include_native_and_backend_provider_modes() {
        let ids = ProviderRegistry::new().advertised_provider_ids();

        for provider in [
            "dev-stub",
            "claude",
            "claude-headless",
            "claude-p",
            "codex",
            "opencode",
        ] {
            assert!(
                ids.iter().any(|candidate| candidate == provider),
                "advertised provider ids should include {provider}; got {ids:?}",
            );
        }
    }

    #[test]
    fn managed_workspace_live_sync_support_matches_selective_write_fence_support() {
        let registry = ProviderRegistry::new();
        assert_eq!(
            registry
                .resolve("opencode")
                .expect("opencode adapter should exist")
                .supports_workspace_live_sync_write_enforcement(),
            cfg!(target_os = "macos"),
        );
        assert_eq!(
            registry
                .resolve("codex")
                .expect("codex adapter should exist")
                .supports_workspace_live_sync_write_enforcement(),
            cfg!(target_os = "macos"),
        );
        assert_eq!(
            registry
                .resolve("claude")
                .expect("claude adapter should exist")
                .supports_workspace_live_sync_write_enforcement(),
            cfg!(target_os = "macos"),
        );
        assert!(registry
            .resolve("opencode")
            .expect("opencode adapter should exist")
            .workspace_live_sync_write_enforcement_unavailable_reason()
            .contains("use tracked mode"));
        assert!(registry
            .resolve("claude")
            .expect("claude adapter should exist")
            .workspace_live_sync_write_enforcement_unavailable_reason()
            .contains("use tracked mode"));
    }

    #[test]
    fn opencode_adapter_resolves_override_and_uses_working_directory() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let executable = std::env::temp_dir().join(format!(
            "chariox-opencode-adapter-test-{}",
            std::process::id()
        ));
        fs::write(&executable, "#!/bin/sh\nsleep 60\n").expect("fixture executable should exist");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &executable);
        std::env::set_var("CHARIOX_OPENCODE_PORT", "43112");

        let request = LaunchProviderRequest::new(
            "session-1",
            "opencode",
            "opencode",
            "default",
            "anthropic/claude-sonnet-4",
        )
        .with_working_directory(PathBuf::from("/tmp"));
        let launch_result = ProviderRegistry::new()
            .resolve("opencode")
            .expect("opencode adapter should exist")
            .connect(&request)
            .expect("opencode launch should resolve");

        std::env::remove_var("CHARIOX_OPENCODE_BIN");
        std::env::remove_var("CHARIOX_OPENCODE_PORT");
        let _ = fs::remove_file(&executable);

        let expected_program = executable.to_string_lossy().to_string();
        let (program, args) = confined(&launch_result);
        assert_eq!(program, expected_program);
        assert_eq!(launch_result.working_directory, Some(PathBuf::from("/tmp")));
        assert_eq!(args[0], "serve");
        assert_eq!(args[1], "--hostname");
        assert_eq!(args[2], "127.0.0.1");
        assert_eq!(args[3], "--port");
        let port = args[4]
            .parse::<u16>()
            .expect("port argument should be numeric");
        let endpoint = format!("http://127.0.0.1:{port}");
        assert_eq!(
            launch_result.structured_endpoint.as_deref(),
            Some(endpoint.as_str())
        );
    }

    #[test]
    fn ordinary_opencode_adapter_scrubs_path1_supervisor_controls_only() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root =
            std::env::temp_dir().join(format!("chariox-registry-path1-env-{}", std::process::id()));
        fs::create_dir_all(&root).expect("adapter fixture root should exist");
        let executable = root.join("opencode");
        fs::write(&executable, "#!/bin/sh\n").expect("fixture executable should exist");

        let controls = [
            "CHARIOX_MANAGED_REPOSITORY_ROOT",
            "CHARIOX_KERNEL_HOST",
            "CHARIOX_KERNEL_PORT",
            "CHARIOX_ACCEPT_REMOTE_LEASES",
            "CHARIOX_KERNEL_RUNTIME_ROLE",
            "CHARIOX_REMOTE_LEASE_CAPACITY",
            "CHARIOX_LEASE_WORKER_HOME_CALLER",
            "CHARIOX_MANAGED_PROVIDER_TOPOLOGY",
            "CHARIOX_MANAGED_RELEASE_MANIFEST",
            "CHARIOX_MANAGED_KERNEL_BINARY",
        ];
        let mut names = controls.to_vec();
        names.extend([
            "CHARIOX_MANAGED_PROVIDER_ISOLATION",
            "CHARIOX_OPENCODE_BIN",
            "CHARIOX_OPENCODE_PORT",
        ]);
        let previous = names
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect::<Vec<_>>();
        for name in controls {
            std::env::set_var(name, "supervisor-only-value");
        }
        std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &executable);
        std::env::set_var("CHARIOX_OPENCODE_PORT", "43112");
        let expected_program = executable.display().to_string();

        let mut provider_environment = std::collections::BTreeMap::from([(
            "CHARIOX_PROVIDER_ENV_TEST".to_string(),
            "preserved-provider-value".to_string(),
        )]);
        for name in controls {
            provider_environment.insert(name.to_string(), "provider-supplied-control".into());
        }
        let request = LaunchProviderRequest::new(
            "session-path1-environment",
            "opencode",
            "opencode",
            "default",
            "anthropic/claude-sonnet-4",
        )
        .with_provider_account_env(provider_environment);
        let result = ProviderRegistry::new()
            .resolve("opencode")
            .expect("opencode adapter should exist")
            .connect(&request);

        for (name, value) in previous {
            restore_env(name, value);
        }
        let _ = fs::remove_dir_all(root);
        let launch = result.expect("ordinary Path-1 adapter launch should resolve");
        assert_eq!(
            confined(&launch).0,
            expected_program,
            "ordinary Path-1 must keep the provider executable as the confined program"
        );

        for name in controls {
            assert!(
                launch.pty_env_remove.iter().any(|removed| removed == name),
                "ordinary provider adapter must remove inherited control {name}"
            );
            assert!(
                !launch.pty_env.contains_key(name),
                "ordinary provider adapter must discard explicit control {name}"
            );
        }
        for name in ["HOME", "PATH", "CHARIOX_PROVIDER_ENV_TEST"] {
            assert!(
                !launch.pty_env_remove.iter().any(|removed| removed == name),
                "ordinary provider adapter must preserve environment {name}"
            );
        }
        assert_eq!(
            launch
                .pty_env
                .get("CHARIOX_PROVIDER_ENV_TEST")
                .map(String::as_str),
            Some("preserved-provider-value")
        );
    }

    #[test]
    fn ordinary_codex_and_claude_adapters_scrub_path1_supervisor_controls_only() {
        if let Some(provider) = std::env::var_os(PATH1_ADAPTER_FIXTURE_PROVIDER_ENV) {
            let provider = provider
                .into_string()
                .expect("fixture provider name should be valid UTF-8");
            let root = PathBuf::from(
                std::env::var_os(PATH1_ADAPTER_FIXTURE_ROOT_ENV)
                    .expect("fixture root should be configured"),
            );
            assert_path1_adapter_scrubs_supervisor_controls(&provider, &root);
            return;
        }

        let fixture_name = format!(
            "chariox-registry-path1-adapters-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time should be after the Unix epoch")
                .as_nanos()
        );
        let root = Path1AdapterFixtureRoot(std::env::temp_dir().join(fixture_name));
        let bin = root.0.join("bin");
        let path = root.0.join("path");
        let workspace = root.0.join("workspace");
        let home = root.0.join("home");
        let temp = root.0.join("tmp");
        fs::create_dir_all(&bin).expect("fixture bin directory should exist");
        fs::create_dir_all(&path).expect("fixture PATH directory should exist");
        fs::create_dir_all(&workspace).expect("fixture workspace should exist");
        fs::create_dir_all(&home).expect("fixture home should exist");
        fs::create_dir_all(&temp).expect("fixture temp directory should exist");
        for provider in ["codex", "claude"] {
            write_fake_adapter_executable(&bin.join(provider));
        }
        // The launch confines the provider with the machine's Bubblewrap, setpriv and env.
        #[cfg(target_os = "linux")]
        for tool in ["bwrap", "setpriv", "env"] {
            let installed = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .map(|directory| directory.join(tool))
                .find(|candidate| candidate.is_file())
                .unwrap_or_else(|| panic!("this test needs {tool} installed"));
            std::os::unix::fs::symlink(installed, path.join(tool))
                .unwrap_or_else(|error| panic!("fixture PATH should reach {tool}: {error}"));
        }

        let test_binary = std::env::current_exe().expect("test binary path should resolve");
        let outputs = ["codex", "claude"].map(|provider| {
            let mut command = crate::process_spawn::command(&test_binary);
            command
                .arg("ordinary_codex_and_claude_adapters_scrub_path1_supervisor_controls_only")
                .arg("--nocapture")
                .arg("--test-threads=1")
                .env_clear()
                .env(PATH1_ADAPTER_FIXTURE_PROVIDER_ENV, provider)
                .env(PATH1_ADAPTER_FIXTURE_ROOT_ENV, &root.0)
                .env("HOME", &home)
                .env("TMPDIR", &temp)
                .env("PATH", &path);
            if provider == "codex" {
                command.env("CHARIOX_CODEX_BIN", bin.join("codex"));
            } else {
                command.env("CHARIOX_CLAUDE_BIN", bin.join("claude"));
            }
            for &name in PATH1_SUPERVISOR_CONTROL_ENV_NAMES {
                command.env(name, "supervisor-only-value");
            }
            (provider, command.output())
        });

        for (provider, output) in outputs {
            let output = output.expect("isolated provider adapter test should start");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                stdout.contains("running 1 test"),
                "ordinary {provider} adapter fixture should run its isolated test; stdout:\n{stdout}"
            );
            assert!(
                output.status.success(),
                "ordinary {provider} adapter regression failed\nstdout:\n{}\nstderr:\n{}",
                stdout,
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn ordinary_provider_adapter_does_not_reexpose_live_sync_roots() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-registry-ordinary-preflight-{}",
            std::process::id()
        ));
        let service_root = root.join("service-state");
        let working_directory = service_root.join("workspace");
        let executable = root.join("opencode");
        fs::create_dir_all(&working_directory).expect("working directory should exist");
        fs::write(&executable, "#!/bin/sh\n").expect("fixture executable should exist");

        let previous_service_root = std::env::var_os("CHARIOX_MANAGED_SLICE_SERVICE_ROOT");
        let previous_isolation = std::env::var_os("CHARIOX_MANAGED_PROVIDER_ISOLATION");
        let previous_binary = std::env::var_os("CHARIOX_OPENCODE_BIN");
        let previous_port = std::env::var_os("CHARIOX_OPENCODE_PORT");
        std::env::set_var("CHARIOX_MANAGED_SLICE_SERVICE_ROOT", &service_root);
        std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &executable);
        std::env::set_var("CHARIOX_OPENCODE_PORT", "43112");

        let request = LaunchProviderRequest::new(
            "session-ordinary-preflight",
            "opencode",
            "opencode",
            "default",
            "anthropic/claude-sonnet-4",
        )
        .with_working_directory(working_directory.clone())
        .with_workspace_live_sync_roots(vec![working_directory]);
        let error = ProviderRegistry::new()
            .resolve("opencode")
            .expect("opencode adapter should exist")
            .connect(&request)
            .expect_err("ordinary live-sync roots must not exempt protected state");

        restore_env("CHARIOX_MANAGED_SLICE_SERVICE_ROOT", previous_service_root);
        restore_env("CHARIOX_MANAGED_PROVIDER_ISOLATION", previous_isolation);
        restore_env("CHARIOX_OPENCODE_BIN", previous_binary);
        restore_env("CHARIOX_OPENCODE_PORT", previous_port);
        let _ = fs::remove_dir_all(root);

        assert!(error
            .to_string()
            .contains("protected Chariox service state"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn official_opencode_adapter_reaches_filtered_managed_child_reexposure() {
        crate::test_support::isolated_env_test!();
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-registry-managed-child-{}",
            std::process::id()
        ));
        let service_root = root.join("service-state");
        let publication_root = service_root.join("publication");
        let selected = publication_root.join("selected-repository");
        let working_directory = selected.join("nested");
        let provider_home = root.join("provider-home");
        let executable = root.join("opencode");
        let bubblewrap = root.join("bwrap");
        fs::create_dir_all(&working_directory).expect("selected child should exist");
        fs::create_dir_all(&provider_home).expect("provider home should exist");
        fs::write(&executable, "#!/bin/sh\n").expect("fixture executable should exist");
        fs::write(&bubblewrap, "managed bubblewrap fixture\n")
            .expect("bubblewrap fixture should exist");
        fs::set_permissions(&bubblewrap, fs::Permissions::from_mode(0o755))
            .expect("bubblewrap fixture should be executable");
        if fs::metadata(&bubblewrap)
            .expect("bubblewrap fixture metadata should exist")
            .uid()
            != 0
        {
            let _ = fs::remove_dir_all(root);
            eprintln!("skipped managed child adapter test: fixture bubblewrap is not root-owned");
            return;
        }

        let names = [
            "CHARIOX_MANAGED_PROVIDER_ISOLATION",
            "CHARIOX_MANAGED_PROVIDER_BWRAP",
            "CHARIOX_MANAGED_PROVIDER_HOME",
            "CHARIOX_MANAGED_SLICE_SERVICE_ROOT",
            "CHARIOX_MANAGED_SLICE_PUBLICATION_ROOT",
            "CHARIOX_OPENCODE_BIN",
            "CHARIOX_OPENCODE_PORT",
        ];
        let previous = names
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect::<Vec<_>>();
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", "1");
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_BWRAP", &bubblewrap);
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_HOME", &provider_home);
        std::env::set_var("CHARIOX_MANAGED_SLICE_SERVICE_ROOT", &service_root);
        std::env::set_var("CHARIOX_MANAGED_SLICE_PUBLICATION_ROOT", &publication_root);
        std::env::set_var("CHARIOX_OPENCODE_BIN", &executable);
        std::env::set_var("CHARIOX_OPENCODE_PORT", "43112");

        let request = LaunchProviderRequest::new(
            "session-managed-child",
            "opencode",
            "opencode",
            "default",
            "anthropic/claude-sonnet-4",
        )
        .with_working_directory(working_directory.clone())
        .with_workspace_live_sync_mode(crate::config::WorkspaceLiveSyncMode::Tracked)
        .with_workspace_live_sync_roots(vec![selected.clone()]);
        let launch = ProviderRegistry::new()
            .resolve("opencode")
            .expect("opencode adapter should exist")
            .connect(&request)
            .expect("managed child should reach the filtered re-exposure check");

        for (name, value) in previous {
            restore_env(name, value);
        }
        let _ = fs::remove_dir_all(root);

        let bubblewrap_text = bubblewrap.display().to_string();
        assert_eq!(
            launch.pty_program.as_deref(),
            Some(bubblewrap_text.as_str())
        );
        assert_eq!(launch.working_directory, Some(working_directory));
        let selected_text = selected.display().to_string();
        assert!(launch.pty_args.windows(3).any(|window| {
            window == ["--bind", selected_text.as_str(), selected_text.as_str()]
        }));
    }

    /// The provider program and its arguments inside the kernel state confinement.
    fn confined(launch: &crate::provider::ProviderLaunchResult) -> (&str, &[String]) {
        let program = crate::provider::state_confinement::confinement_prefix_len(&launch.pty_args)
            .expect("an ordinary launch keeps the kernel's state out of reach");
        (
            launch.pty_args[program - 1].as_str(),
            &launch.pty_args[program..],
        )
    }

    fn restore_env(name: &str, value: Option<std::ffi::OsString>) {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }
}
