use crate::runtime::bounded_process::BoundedCommandExt as _;
use rand::distributions::{Alphanumeric, DistString};
use std::path::{Path, PathBuf};

use crate::agent::AgentInstance;
use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::mcp::CharioxMcpServerConfig;
use crate::provider::{
    normalize_provider_resume_model, LaunchProviderRequest, ProviderResumeState, RuntimeProviderRun,
};
use crate::session::RuntimeSession;

pub fn default_provider_env_remove(config: &DaemonConfig) -> Vec<String> {
    let credentials = crate::credential::load_user_credentials().unwrap_or_default();
    let _ = config;
    let mut names = crate::secret::RuntimeSecretService::credential_env_names_from(&credentials)
        .into_iter()
        .collect::<Vec<_>>();
    for name in crate::provider::managed_provider_control_env_remove() {
        if !names.iter().any(|existing| existing == &name) {
            names.push(name);
        }
    }
    names
}

pub fn resolve_mcp_credentials_for_launch(
    config: &DaemonConfig,
    servers: Vec<CharioxMcpServerConfig>,
) -> Result<Vec<CharioxMcpServerConfig>, DaemonError> {
    if servers.is_empty() {
        return Ok(servers);
    }
    let credentials = crate::credential::load_user_credentials()?;
    let service = crate::secret::RuntimeSecretService::with_vault_config(
        credentials,
        &config.user_config.credential_vault,
    )?;
    servers
        .into_iter()
        .map(|server| server.resolve_credential_bindings(&service))
        .collect()
}

pub fn sanitize_resume_state_for_launch(
    request: &LaunchProviderRequest,
    agent: &AgentInstance,
) -> ProviderResumeState {
    let resume_state = agent.provider_resume_state().for_launch();
    let requested_variant = request
        .variant
        .as_deref()
        .filter(|value| !value.trim().is_empty());
    let agent_variant = agent.effort().filter(|value| !value.trim().is_empty());
    let requested_model =
        normalize_provider_resume_model(&request.adapter_key, request.model.as_str());
    let agent_model = agent
        .model()
        .map(|model| normalize_provider_resume_model(&request.adapter_key, model));
    let model_changed = agent_model
        .as_deref()
        .is_some_and(|model| model != requested_model);
    let variant_changed = agent_variant != requested_variant;
    let model_or_variant_changed = model_changed || variant_changed;
    if !model_or_variant_changed {
        return resume_state;
    }

    if resume_state.required_native_session().is_some() {
        return resume_state;
    }
    resume_state.without_provider_session_id(&request.adapter_key)
}

pub fn granted_mcp_servers_for_agent_launch(
    operation: &'static str,
    session: &RuntimeSession,
    agent: &AgentInstance,
) -> Result<Vec<CharioxMcpServerConfig>, DaemonError> {
    let mcp_grants = agent.mcp_grants();
    if mcp_grants.is_empty() {
        return Ok(Vec::new());
    }
    let roots = crate::mcp::CharioxMcpRegistry::user_root()
        .map(|root| vec![root])
        .unwrap_or_default();
    let registry = crate::mcp::CharioxMcpRegistry::new(roots);
    let mut servers = Vec::new();
    for grant in mcp_grants {
        let Some(server) = registry.get(&grant)? else {
            crate::logging::warn_with_fields(
                "daemon.provider",
                "skipping missing MCP extension grant during provider launch",
                serde_json::json!({
                    "operation": operation,
                    "session_id": session.id(),
                    "agent_id": agent.id(),
                    "agent_ref": agent.agent_ref(),
                    "mcp": grant,
                }),
            );
            continue;
        };
        if server.enabled {
            servers.push(server);
        }
    }
    Ok(servers)
}

pub fn apply_metaagent_launch_policy(
    mut request: LaunchProviderRequest,
    agent: Option<&AgentInstance>,
) -> LaunchProviderRequest {
    if !agent.is_some_and(AgentInstance::is_metaagent) {
        return request;
    }
    request = request
        .with_provider_config_override("features.multi_agent", serde_json::json!(false))
        .with_provider_config_override("chariox.metaagent_tools_only", serde_json::json!(true))
        .with_mcp_servers(Vec::new())
        .with_remote_extension_manifest(crate::extension::RemoteExtensionManifest::default());
    request
}

pub fn failed_provider_resume_state_replacement(
    run: &RuntimeProviderRun,
    error: &DaemonError,
) -> Option<ProviderResumeState> {
    let operation = match error {
        DaemonError::ProviderProtocol { operation, .. } => *operation,
        // Codex refuses the deferred resume at the first prompt; the refusal keeps only its
        // own words, so the thread it names is how the failed resume is known.
        DaemonError::ProviderRefusal { message } if codex_thread_gone(run, message) => {
            "thread/resume"
        }
        _ => return None,
    };
    run.resume_state()
        .replacement_after_provider_resume_failure(run.adapter_key(), operation)
}

/// OpenCode's error text when its internal compaction loop cannot produce a valid summary
/// (for example after an earlier turn poisoned the session history).
pub const OPENCODE_COMPACTION_TEMPLATE_FAILURE_PHRASE: &str =
    "compaction summary did not match the required template";

/// Recognises an OpenCode session poisoned by a failing compaction template.
/// Uses OpenCode's structured `compaction_failed` error kind when OpenCode supplies one,
/// falling back to the exact compaction template sentence when OpenCode emits `UnknownError`.
/// Healthy context overflows (`context_window_exceeded` / `ContextOverflowError`) are explicitly
/// excluded so they keep their existing behaviour.
pub fn is_opencode_compaction_poison_failure(run: &RuntimeProviderRun, message: &str) -> bool {
    if !run.adapter_key().eq_ignore_ascii_case("opencode")
        || run.resume_state().opencode_session_id().is_none()
    {
        return false;
    }
    let lower = message.to_ascii_lowercase();
    if lower.contains("context_window_exceeded") || lower.contains("contextoverflowerror") {
        return false;
    }
    lower.contains("opencode error [compaction_failed]:")
        || lower.contains(OPENCODE_COMPACTION_TEMPLATE_FAILURE_PHRASE)
}

pub fn failed_provider_resume_state_replacement_from_message(
    run: &RuntimeProviderRun,
    message: &str,
) -> Option<ProviderResumeState> {
    let provider_message = message
        .strip_prefix("Provider prompt dispatch failed: ")
        .unwrap_or(message)
        .trim();
    let operation = if provider_message.contains("thread/resume") {
        "thread/resume"
    } else if provider_message.contains("codex_thread_resume") {
        "codex_thread_resume"
    } else if codex_thread_gone(run, provider_message)
        || codex_thread_gone_while_polling(run, provider_message)
    {
        // Row 361: a resume deferred to the first prompt fails with Codex's own words. Kept,
        // the thread is resumed again on every turn and the agent never answers.
        "thread/resume"
    } else if run.adapter_key().eq_ignore_ascii_case("opencode")
        && (provider_message.starts_with("Provider finish_reason: network_error")
            || provider_message.contains("Upstream request failed: Endpoint is unavailable"))
    {
        "provider_stream/network_error"
    } else if run.adapter_key().eq_ignore_ascii_case("opencode")
        && provider_message.starts_with(crate::provider::OPENCODE_EMPTY_IDLE_ASSISTANT_FAILURE)
    {
        "provider_stream/empty_idle_assistant"
    } else if is_opencode_compaction_poison_failure(run, provider_message) {
        "provider_stream/compaction_failed"
    } else {
        return None;
    };
    run.resume_state()
        .replacement_after_provider_resume_failure(run.adapter_key(), operation)
}

/// Codex says the thread this run resumes is gone: its rollout is missing (in a fresh
/// app-server's words, or in those of one still running when the rollout went) or it is not
/// loaded.
fn codex_thread_gone(run: &RuntimeProviderRun, provider_message: &str) -> bool {
    let provider_message = provider_message.trim();
    run.adapter_key().eq_ignore_ascii_case("codex")
        && run.resume_state().codex_thread_id().is_some_and(|id| {
            provider_message == format!("no rollout found for thread id {id}")
                || provider_message
                    == format!("invalid paginated history lineage for {id}: missing source rollout")
                || provider_message == format!("thread not loaded: {id}")
        })
}

/// The same refusal as the turn's failure when its output polling keeps failing
/// (`settle_repeated_structured_poll_failure_if_matches`): an app-server still running when the
/// thread's rollout went away refuses listing the thread's turns, not a resume.
fn codex_thread_gone_while_polling(run: &RuntimeProviderRun, provider_message: &str) -> bool {
    let listing = DaemonError::ProviderProtocol {
        provider_run_id: run.id().to_string(),
        operation: "thread/turns/list",
        message: String::new(),
    }
    .to_string();
    provider_message
        .strip_prefix("Structured provider output polling failed after repeated failures: ")
        .and_then(|failure| failure.strip_prefix(listing.as_str()))
        .is_some_and(|refusal| codex_thread_gone(run, refusal))
}

pub fn generate_runtime_mcp_auth_token() -> String {
    Alphanumeric.sample_string(&mut rand::thread_rng(), 32)
}

pub fn workspace_live_sync_protected_roots(
    session: &RuntimeSession,
    working_directory: Option<&Path>,
    host_machine_id: &str,
    host_daemon_id: &str,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(root) = working_directory
        .and_then(resolve_git_root)
        .or_else(|| working_directory.map(PathBuf::from))
    {
        push_unique_root(&mut roots, root);
    }
    for link in session.workspace_links() {
        for attachment in link.attachments() {
            if attachment.machine_id() == host_machine_id
                && attachment.kernel_id() == host_daemon_id
            {
                push_unique_root(&mut roots, PathBuf::from(attachment.repo_root()));
            }
        }
    }
    roots
}

fn resolve_git_root(path: &Path) -> Option<PathBuf> {
    let output = crate::process_spawn::command("git")
        .arg("-C")
        .arg(path)
        .arg("rev-parse")
        .arg("--show-toplevel")
        .bounded_output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let root = String::from_utf8(output.stdout).ok()?;
    let root = root.trim();
    (!root.is_empty()).then(|| PathBuf::from(root))
}

fn push_unique_root(roots: &mut Vec<PathBuf>, root: PathBuf) {
    if !roots.iter().any(|existing| existing == &root) {
        roots.push(root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn provider_child_does_not_inherit_kernel_bootstrap_receipts() {
        let mut child = crate::process_spawn::command("/bin/sh");
        child
            .env_clear()
            .env(
                "CHARIOX_DISPOSABLE_WORKER_RECEIPT",
                "/kernel-only/worker-receipt",
            )
            .env(
                "CHARIOX_MANAGED_BOOTSTRAP_RECEIPT",
                "/kernel-only/managed-receipt",
            )
            .env("CHARIOX_FIXTURE_PUBLIC", "visible");
        for name in default_provider_env_remove(&DaemonConfig::for_tests()) {
            child.env_remove(name);
        }
        let status = child.args(["-c", "test -z \"${CHARIOX_DISPOSABLE_WORKER_RECEIPT+x}\" && test -z \"${CHARIOX_MANAGED_BOOTSTRAP_RECEIPT+x}\" && test \"$CHARIOX_FIXTURE_PUBLIC\" = visible"])
            .status().unwrap();
        assert!(
            status.success(),
            "provider child inherited a kernel bootstrap receipt binding"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ordinary_provider_child_retains_xdg_runtime_directory() {
        let mut child = crate::process_spawn::command("/bin/sh");
        child
            .env_clear()
            .env("XDG_RUNTIME_DIR", "/ordinary-provider-runtime");
        for name in default_provider_env_remove(&DaemonConfig::for_tests()) {
            child.env_remove(name);
        }
        let status = child
            .args([
                "-c",
                "test \"$XDG_RUNTIME_DIR\" = /ordinary-provider-runtime",
            ])
            .status()
            .unwrap();
        assert!(
            status.success(),
            "ordinary provider launches must retain their XDG runtime directory"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn review_native_checkpoint_launch_preparation_retains_integrity_binding() {
        use crate::agent::GridPosition;
        let binding = serde_json::json!({
            "provider": "codex", "session_id": "native-thread",
            "account_sha256": "a".repeat(64), "artifact_sha256": "b".repeat(64),
            "model": "gpt-6-luna", "variant": "low",
            "cli_version": "codex-cli 0.159.3", "source_os": "linux"
        });
        let state: ProviderResumeState = serde_json::from_value(serde_json::json!({
            "codex_thread_id": "native-thread",
            "required_native_session": {"provider": "codex", "session_id": "native-thread", "checkpoint": binding}
        })).unwrap();
        let mut agent = AgentInstance::new(
            "a",
            "ref",
            "s",
            None,
            "codex",
            Some("gpt-6-luna".into()),
            Some("low".into()),
            None,
            GridPosition::new(0, 0, 1, 1),
        );
        agent.set_provider_resume_state(state.clone());
        for (model, effort) in [("gpt-6.1-sol", "low"), ("gpt-6-luna", "high")] {
            let request = LaunchProviderRequest::new("s", "codex", "codex", "profile", model)
                .with_variant(Some(effort.into()));
            let prepared = sanitize_resume_state_for_launch(&request, &agent);
            assert_eq!(
                prepared, state,
                "launch preparation must retain the account/artifact/version binding"
            );
            let request = request.with_resume_state(prepared.clone());
            assert_eq!(
                prepared
                    .required_native_session()
                    .unwrap()
                    .validate_request(&request),
                Err(crate::provider::NativeCheckpointFailure::ConfigurationMismatch)
            );
            let mut service = crate::provider::ProviderProcessService::new();
            assert!(matches!(
                service.start_run_provider_only(request),
                Err(DaemonError::NativeProviderCheckpoint {
                    reason: crate::provider::NativeCheckpointFailure::ConfigurationMismatch
                })
            ));
            assert!(
                service.list_runs().is_empty(),
                "changed configuration cannot plan a provider run"
            );
        }
    }

    #[test]
    fn mp08_mp10_required_codex_resume_never_recovers_with_a_fresh_session() {
        let mut run = RuntimeProviderRun::from_control_capability_inference(
            "provider-run-required",
            "session-required".to_string(),
            Some("agent-required".to_string()),
            "codex".to_string(),
        );
        let state = serde_json::from_value(serde_json::json!({
            "codex_thread_id": "native-thread",
            "required_native_session": {"provider": "codex", "session_id": "native-thread"}
        }))
        .expect("decode durable required-resume state");
        run.set_resume_state(state);
        let error = DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "thread/resume",
            message: "no rollout found for thread".to_string(),
        };
        assert!(
            failed_provider_resume_state_replacement(&run, &error).is_none(),
            "a required native resume must preserve the checkpoint instead of clearing it"
        );
        assert!(
            failed_provider_resume_state_replacement_from_message(
                &run,
                &format!("Provider prompt dispatch failed: {error}"),
            )
            .is_none(),
            "asynchronous provider errors must retain the same requirement"
        );
        let refusal = DaemonError::ProviderRefusal {
            message: "no rollout found for thread id native-thread".to_string(),
        };
        assert!(
            failed_provider_resume_state_replacement(&run, &refusal).is_none(),
            "Codex's refusal of a required native resume keeps the checkpoint too"
        );
    }

    /// Row 361: the deferred resume of a Codex thread whose rollout is gone fails at the first
    /// prompt in Codex's own words; the thread is retired so the next turn starts a new one.
    #[test]
    fn a_codex_thread_without_its_rollout_is_retired_at_the_first_prompt() {
        let mut run = RuntimeProviderRun::from_control_capability_inference(
            "provider-run-1",
            "session-1".to_string(),
            Some("agent-1".to_string()),
            "codex".to_string(),
        );
        run.set_resume_state(
            serde_json::from_value(serde_json::json!({"codex_thread_id": "gone-thread"}))
                .expect("decode resume state"),
        );
        let replacement = failed_provider_resume_state_replacement_from_message(
            &run,
            "Provider prompt dispatch failed: no rollout found for thread id gone-thread",
        )
        .expect("a missing rollout retires the thread");
        assert_eq!(replacement.codex_thread_id(), None);
        assert!(
            failed_provider_resume_state_replacement_from_message(
                &run,
                "Provider prompt dispatch failed: no rollout found for thread id another-thread",
            )
            .is_none(),
            "another thread's missing rollout says nothing about this one"
        );
    }

    /// Row 361: a Codex app-server that is still running when the thread's rollout disappears
    /// refuses its resume in other words than a fresh one; the thread is retired all the same.
    #[test]
    fn a_running_codex_server_refusing_a_thread_without_its_rollout_retires_it() {
        let thread = "01a23a9c-51bc-7922-9ba0-b75a58a747fd";
        let mut run = RuntimeProviderRun::from_control_capability_inference(
            "provider-run-1",
            "session-1".to_string(),
            Some("agent-1".to_string()),
            "codex".to_string(),
        );
        run.set_resume_state(
            serde_json::from_value(serde_json::json!({"codex_thread_id": thread}))
                .expect("decode resume state"),
        );
        let refusal = DaemonError::ProviderRefusal {
            message: format!(
                "invalid paginated history lineage for {thread}: missing source rollout"
            ),
        };
        assert_eq!(
            failed_provider_resume_state_replacement(&run, &refusal)
                .expect("a missing source rollout retires the thread")
                .codex_thread_id(),
            None
        );
        assert!(
            failed_provider_resume_state_replacement_from_message(
                &run,
                "Provider prompt dispatch failed: invalid paginated history lineage for \
                 another-thread: missing source rollout",
            )
            .is_none(),
            "another thread's missing rollout says nothing about this one"
        );
    }

    fn opencode_run_with_resume_state() -> RuntimeProviderRun {
        let mut run = RuntimeProviderRun::from_control_capability_inference(
            "provider-run-1",
            "session-1".to_string(),
            Some("agent-1".to_string()),
            "opencode".to_string(),
        );
        run.set_resume_state(ProviderResumeState::from_opencode_session_id(
            "open-session-1",
        ));
        run
    }

    #[test]
    fn opencode_poisoning_failures_retire_only_the_failed_resume_session() {
        eprintln!("case opencode_network_error_retires_only_the_failed_resume_session");
        {
            let run = opencode_run_with_resume_state();

            let replacement = failed_provider_resume_state_replacement_from_message(
                &run,
                "Provider prompt dispatch failed: Provider finish_reason: network_error (retries exhausted)",
            )
            .expect("retry-exhausted OpenCode stream failures should retire the session");

            assert_eq!(replacement.opencode_session_id(), None);
        }
        eprintln!("case opencode_empty_idle_assistant_retires_only_the_failed_resume_session");
        {
            let run = opencode_run_with_resume_state();

            let replacement = failed_provider_resume_state_replacement_from_message(
                &run,
                crate::provider::OPENCODE_EMPTY_IDLE_ASSISTANT_FAILURE,
            )
            .expect("an empty idle assistant poisons the resumed OpenCode session");

            assert_eq!(replacement.opencode_session_id(), None);
        }
        eprintln!("case opencode_unavailable_upstream_retires_only_the_failed_resume_session");
        {
            let run = opencode_run_with_resume_state();

            let replacement = failed_provider_resume_state_replacement_from_message(
                &run,
                "Provider prompt dispatch failed: Error from provider (Console): Upstream request failed: Endpoint is unavailable.",
            )
            .expect("an unavailable OpenCode upstream poisons the resumed provider session");

            assert_eq!(replacement.opencode_session_id(), None);
        }
    }

    #[test]
    fn opencode_resume_recovery_ignores_unrelated_terminal_failures() {
        let run = opencode_run_with_resume_state();

        assert!(failed_provider_resume_state_replacement_from_message(
            &run,
            "provider request failed: network_error",
        )
        .is_none());
    }

    #[test]
    fn workspace_live_sync_protected_roots_include_working_directory_and_local_links() {
        let mut session = crate::session::RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            "/repo/main",
            "machine-1",
            "daemon-1",
        );
        session.create_workspace_link(crate::session::WorkspaceLinkDefinition::new(
            "link-1",
            "session-1",
            "shared",
            "local",
        ));
        session
            .workspace_link_mut("link-1")
            .expect("link should exist")
            .attach(crate::session::WorkspaceLinkAttachment::new(
                "link-1",
                "local",
                "machine-1",
                "daemon-1",
                "/repo/attached",
                None,
                None,
            ));
        session
            .workspace_link_mut("link-1")
            .expect("link should exist")
            .attach(crate::session::WorkspaceLinkAttachment::new(
                "link-1",
                "peer",
                "remote-machine",
                "remote-daemon",
                "/remote/repo",
                None,
                None,
            ));

        let roots = workspace_live_sync_protected_roots(
            &session,
            Some(Path::new("/repo/main")),
            "machine-1",
            "daemon-1",
        );

        assert_eq!(
            roots,
            vec![PathBuf::from("/repo/main"), PathBuf::from("/repo/attached"),]
        );
    }

    #[test]
    fn workspace_live_sync_protected_roots_do_not_include_sibling_repos() {
        let base = std::env::temp_dir().join(format!(
            "chariox-live-sync-root-scope-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let selected = base.join("selected");
        let selected_child = selected.join("src");
        let sibling = base.join("sibling");
        std::fs::create_dir_all(&selected_child).expect("selected repo fixture should exist");
        std::fs::create_dir_all(&sibling).expect("sibling repo fixture should exist");
        run_git_init(&selected);
        run_git_init(&sibling);
        let session = crate::session::RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace-1",
            selected_child.to_string_lossy().to_string(),
            "machine-1",
            "daemon-1",
        );

        let roots = workspace_live_sync_protected_roots(
            &session,
            Some(selected_child.as_path()),
            "machine-1",
            "daemon-1",
        );

        let canonical_selected = selected
            .canonicalize()
            .expect("selected repo should canonicalize");
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(roots, vec![canonical_selected]);
    }

    fn run_git_init(path: &Path) {
        let status = crate::process_spawn::command("git")
            .arg("-C")
            .arg(path)
            .arg("init")
            .arg("-b")
            .arg("main")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("git init should run");
        assert!(
            status.success(),
            "git init should succeed in {}",
            path.display()
        );
    }
}
