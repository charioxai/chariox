use super::{
    normalized_optional, validate_config_key_path, validate_non_empty, ArtifactOperationalBackend,
    CharioxUserConfig, HistoryArchiveMode, HistoryOperationalBackend, SliceImageBuildPolicy,
    StateBackend, WorkspaceLiveSyncConfig, WorkspaceLiveSyncMode,
};
use crate::error::DaemonError;

impl CharioxUserConfig {
    pub(crate) fn set_value(&mut self, key_path: &str, value: String) -> Result<(), DaemonError> {
        let normalized = key_path.trim();
        validate_config_key_path(normalized)?;
        if normalized.starts_with("web_bot_auth.") {
            let mut candidate = self.web_bot_auth.clone();
            match normalized {
                "web_bot_auth.projects" => {
                    candidate.projects =
                        serde_json::from_str::<Vec<String>>(&value).map_err(|_| {
                            DaemonError::InvalidConfig {
                                field: "web_bot_auth.projects",
                                message: "expected a JSON array of project ids",
                            }
                        })?
                }
                "web_bot_auth.signature_agent" => {
                    candidate.signature_agent = Some(crate::web_bot_auth::validate_origin(&value)?)
                }
                _ => {
                    return Err(DaemonError::InvalidConfig {
                        field: "web_bot_auth",
                        message: "unsupported Web Bot Auth config key",
                    })
                }
            }
            candidate.validate()?;
            self.web_bot_auth = candidate;
            return Ok(());
        }
        if normalized.starts_with("kernel_access.") {
            let mut candidate = self.kernel_access.clone();
            match normalized {
                "kernel_access.grant_default_minutes" => {
                    candidate.grant_default_minutes =
                        parse_config_u32("kernel_access.grant_default_minutes", &value, true)?
                }
                "kernel_access.grant_max_minutes" => {
                    candidate.grant_max_minutes =
                        parse_config_u32("kernel_access.grant_max_minutes", &value, true)?
                }
                "kernel_access.grant_extend_notice_minutes" => {
                    candidate.grant_extend_notice_minutes =
                        parse_config_u32("kernel_access.grant_extend_notice_minutes", &value, true)?
                }
                "kernel_access.request_timeout_minutes" => {
                    candidate.request_timeout_minutes =
                        parse_config_u32("kernel_access.request_timeout_minutes", &value, true)?
                }
                _ => {
                    return Err(DaemonError::InvalidConfig {
                        field: "user_config",
                        message: "unsupported user config key",
                    })
                }
            }
            candidate.validate()?;
            self.kernel_access = candidate;
            return Ok(());
        }

        match normalized {
            "skills.metadata_budget_percent" => {
                let percent = value
                    .parse::<f64>()
                    .map_err(|_| DaemonError::InvalidConfig {
                        field: "skills.metadata_budget_percent",
                        message: "must be a finite percentage greater than 0 and at most 100",
                    })?;
                self.skills.metadata_budget_percent =
                    super::SkillMetadataBudgetPercent::new(percent)?;
            }
            "version" => {
                self.version = value
                    .parse::<u32>()
                    .map_err(|_| DaemonError::InvalidConfig {
                        field: "version",
                        message: "value must be an unsigned integer",
                    })?;
            }
            "providers.default" => {
                self.providers.default = Some(non_empty_config_string("providers.default", value)?)
            }
            "providers.model" => {
                self.providers.model = Some(non_empty_config_string("providers.model", value)?)
            }
            "providers.effort" => {
                self.providers.effort = Some(non_empty_config_string("providers.effort", value)?)
            }
            "ui.multi_agent_response_layout" => {
                self.ui.multi_agent_response_layout = Some(non_empty_config_string(
                    "ui.multi_agent_response_layout",
                    value,
                )?)
            }
            "ui.max_agents_per_screen" => {
                self.ui.max_agents_per_screen =
                    Some(
                        value
                            .parse::<u32>()
                            .map_err(|_| DaemonError::InvalidConfig {
                                field: "ui.max_agents_per_screen",
                                message: "value must be an unsigned integer",
                            })?,
                    );
            }
            path if path.starts_with("ui.worktree_aliases.") => {
                let key = path.trim_start_matches("ui.worktree_aliases.").trim();
                validate_config_key_path(&format!("ui.worktree_aliases.{key}"))?;
                self.ui.worktree_aliases.insert(
                    key.to_string(),
                    non_empty_config_string("ui.worktree_aliases", value)?,
                );
            }
            "relay.url" => self.relay.url = normalized_optional(Some(value)),
            "secret_link.page_url" => {
                let mut candidate = self.secret_link.clone();
                candidate.page_url = Some(value.trim().trim_end_matches('/').to_owned());
                candidate.validate()?;
                self.secret_link = candidate;
            }
            "store.url" => {
                let mut candidate = self.store.clone();
                candidate.url = Some(value.trim().trim_end_matches('/').to_owned());
                candidate.validate()?;
                self.store = candidate;
            }
            "store.publisher_id" => {
                let mut candidate = self.store.clone();
                candidate.publisher_id = normalized_optional(Some(value));
                candidate.validate()?;
                self.store = candidate;
            }
            "store.key_id" => {
                let mut candidate = self.store.clone();
                candidate.key_id = normalized_optional(Some(value));
                candidate.validate()?;
                self.store = candidate;
            }
            "store.public_key_base64" => {
                let mut candidate = self.store.clone();
                candidate.public_key_base64 = normalized_optional(Some(value));
                candidate.validate()?;
                self.store = candidate;
            }
            "relay.accept_remote_leases" => {
                self.relay.accept_remote_leases =
                    Some(parse_config_bool("relay.accept_remote_leases", &value)?)
            }
            "agents.offload_default_policy" => {
                self.agents.offload_default_policy = Some(crate::local::OffloadPolicy::parse(
                    "agents.offload_default_policy",
                    &value,
                )?)
            }
            "agents.offload_without_asking" => {
                self.agents.offload_without_asking =
                    Some(parse_config_bool("agents.offload_without_asking", &value)?)
            }
            "agents.offload_daily_cap_micros" => {
                self.agents.offload_daily_cap_micros = Some(parse_config_u64(
                    "agents.offload_daily_cap_micros",
                    value.trim(),
                    false,
                )?)
            }
            "browser.h264" => self.browser.h264 = parse_config_bool("browser.h264", &value)?,
            "agents.usage_limit_resume" => {
                self.agents.usage_limit_resume = Some(super::UsageLimitResume::parse(
                    "agents.usage_limit_resume",
                    &value,
                )?)
            }
            "agents.assistant_tool_loading" => {
                self.agents.assistant_tool_loading = Some(super::ToolLoadingMode::parse(
                    "agents.assistant_tool_loading",
                    &value,
                )?)
            }
            "agents.room_agent_tool_loading" => {
                self.agents.room_agent_tool_loading = Some(super::ToolLoadingMode::parse(
                    "agents.room_agent_tool_loading",
                    &value,
                )?)
            }
            "history.operational.backend" => {
                self.history.operational.backend =
                    HistoryOperationalBackend::parse("history.operational.backend", &value)?
            }
            "history.operational.enabled" => {
                self.history.operational.enabled =
                    parse_config_bool("history.operational.enabled", &value)?
            }
            "history.operational.path" => {
                self.history.operational.path =
                    Some(non_empty_config_string("history.operational.path", value)?)
            }
            "history.operational.retention_days" => {
                self.history.operational.retention_days = Some(parse_config_u32(
                    "history.operational.retention_days",
                    &value,
                    true,
                )?)
            }
            "history.operational.max_size_mb" => {
                self.history.operational.max_size_mb = Some(
                    parse_config_u32("history.operational.max_size_mb", &value, true)?
                        .min(crate::history::OPERATIONAL_HISTORY_HARD_MAX_MB),
                )
            }
            "history.operational.keep_pinned_sessions" => {
                self.history.operational.keep_pinned_sessions = Some(parse_config_bool(
                    "history.operational.keep_pinned_sessions",
                    &value,
                )?)
            }
            "history.operational.archive_inactive_after_days" => {
                self.history.operational.archive_inactive_after_days = Some(parse_config_u32(
                    "history.operational.archive_inactive_after_days",
                    &value,
                    true,
                )?)
            }
            "history.operational.archive_deleted_agents" => {
                self.history.operational.archive_deleted_agents = Some(parse_config_bool(
                    "history.operational.archive_deleted_agents",
                    &value,
                )?)
            }
            "history.archive.mode" => {
                self.history.archive.mode = HistoryArchiveMode::parse(&value)?
            }
            "history.archive.url" => {
                self.history.archive.url =
                    Some(non_empty_config_string("history.archive.url", value)?)
            }
            "history.handoff.codex_brief_model" => {
                self.history.handoff.codex_brief_model = Some(non_empty_config_string(
                    "history.handoff.codex_brief_model",
                    value,
                )?)
            }
            "history.handoff.claude_brief_model" => {
                self.history.handoff.claude_brief_model = Some(non_empty_config_string(
                    "history.handoff.claude_brief_model",
                    value,
                )?)
            }
            "history.archive.token_env" => {
                self.history.archive.token_env =
                    Some(non_empty_config_string("history.archive.token_env", value)?)
            }
            "history.archive.archive_deleted_agents" => {
                self.history.archive.archive_deleted_agents = Some(parse_config_bool(
                    "history.archive.archive_deleted_agents",
                    &value,
                )?)
            }
            "history.archive.archive_before_delete" => {
                self.history.archive.archive_before_delete = Some(parse_config_bool(
                    "history.archive.archive_before_delete",
                    &value,
                )?)
            }
            "history.archive.delete_operational_after_verified_archive" => {
                self.history
                    .archive
                    .delete_operational_after_verified_archive = Some(parse_config_bool(
                    "history.archive.delete_operational_after_verified_archive",
                    &value,
                )?)
            }
            "history.archive.require_durable_acceptance" => {
                self.history.archive.require_durable_acceptance = Some(parse_config_bool(
                    "history.archive.require_durable_acceptance",
                    &value,
                )?)
            }
            "artifacts.operational.backend" => {
                self.artifacts.operational.backend =
                    ArtifactOperationalBackend::parse("artifacts.operational.backend", &value)?
            }
            "artifacts.operational.root" => {
                self.artifacts.operational.root = Some(non_empty_config_string(
                    "artifacts.operational.root",
                    value,
                )?)
            }
            "artifacts.operational.index_path" => {
                self.artifacts.operational.index_path = Some(non_empty_config_string(
                    "artifacts.operational.index_path",
                    value,
                )?)
            }
            "artifacts.operational.retention_days" => {
                self.artifacts.operational.retention_days = Some(parse_config_u32(
                    "artifacts.operational.retention_days",
                    &value,
                    true,
                )?)
            }
            "artifacts.archive.mode" => {
                self.artifacts.archive.mode = HistoryArchiveMode::parse(&value)?
            }
            "artifacts.archive.url" => {
                self.artifacts.archive.url =
                    Some(non_empty_config_string("artifacts.archive.url", value)?)
            }
            "artifacts.archive.token_env" => {
                self.artifacts.archive.token_env = Some(non_empty_config_string(
                    "artifacts.archive.token_env",
                    value,
                )?)
            }
            "artifacts.archive.require_durable_acceptance" => {
                self.artifacts.archive.require_durable_acceptance = Some(parse_config_bool(
                    "artifacts.archive.require_durable_acceptance",
                    &value,
                )?)
            }
            "state.backend" => self.state.backend = StateBackend::parse("state.backend", &value)?,
            "state.path" => self.state.path = Some(non_empty_config_string("state.path", value)?),
            "state.snapshot_interval_events" => {
                self.state.snapshot_interval_events = Some(parse_config_u32(
                    "state.snapshot_interval_events",
                    &value,
                    true,
                )?)
            }
            "state.snapshot_interval_bytes" => {
                self.state.snapshot_interval_bytes = Some(parse_config_u32(
                    "state.snapshot_interval_bytes",
                    &value,
                    true,
                )?)
            }
            "state.snapshot_interval_seconds" => {
                self.state.snapshot_interval_seconds = Some(parse_config_u32(
                    "state.snapshot_interval_seconds",
                    &value,
                    true,
                )?)
            }
            "state.snapshot_max_tail_bytes" => {
                self.state.snapshot_max_tail_bytes = Some(parse_config_u32(
                    "state.snapshot_max_tail_bytes",
                    &value,
                    true,
                )?)
            }
            "slices.root" => {
                self.slices.root = Some(non_empty_config_string("slices.root", value)?)
            }
            "slices.linux.docker_image" => {
                self.slices.linux.docker_image =
                    Some(non_empty_config_string("slices.linux.docker_image", value)?)
            }
            "slices.linux.build_image" => {
                self.slices.linux.build_image = Some(SliceImageBuildPolicy::parse(&value)?)
            }
            "slices.linux.extension_dockerfile" => {
                self.slices.linux.extension_dockerfile = Some(non_empty_config_string(
                    "slices.linux.extension_dockerfile",
                    value,
                )?)
            }
            "slices.linux.allow_unconfined_seccomp" => {
                self.slices.linux.allow_unconfined_seccomp = Some(parse_config_bool(
                    "slices.linux.allow_unconfined_seccomp",
                    &value,
                )?)
            }
            "slices.linux.allow_provider_sandbox_compatibility" => {
                self.slices.linux.allow_provider_sandbox_compatibility = Some(parse_config_bool(
                    "slices.linux.allow_provider_sandbox_compatibility",
                    &value,
                )?)
            }
            "slices.linux.memory_mb" => {
                self.slices.linux.memory_mb =
                    Some(parse_config_u32("slices.linux.memory_mb", &value, true)?)
            }
            "slices.linux.cpus" => {
                self.slices.linux.cpus = Some(non_empty_config_string("slices.linux.cpus", value)?)
            }
            "slices.linux.disk_layer_mb" => {
                self.slices.linux.disk_layer_mb = Some(parse_config_u32(
                    "slices.linux.disk_layer_mb",
                    &value,
                    true,
                )?)
            }
            "slices.linux.disk_home_mb" => {
                self.slices.linux.disk_home_mb =
                    Some(parse_config_u32("slices.linux.disk_home_mb", &value, true)?)
            }
            "slices.linux.idle_timeout_minutes" => {
                self.slices.linux.idle_timeout_minutes = Some(parse_config_u32(
                    "slices.linux.idle_timeout_minutes",
                    &value,
                    true,
                )?)
            }
            "slices.linux.screen_width" => {
                self.slices.linux.screen_width =
                    Some(parse_config_u32("slices.linux.screen_width", &value, true)?)
            }
            "slices.linux.screen_height" => {
                self.slices.linux.screen_height = Some(parse_config_u32(
                    "slices.linux.screen_height",
                    &value,
                    true,
                )?)
            }
            "kernel.resource_protection.memory" => {
                self.kernel.resource_protection.memory =
                    parse_config_bool("kernel.resource_protection.memory", &value)?;
            }
            "kernel.resource_protection.disk" => {
                self.kernel.resource_protection.disk =
                    parse_config_bool("kernel.resource_protection.disk", &value)?;
            }
            "kernel.resource_protection.cpu" => {
                self.kernel.resource_protection.cpu =
                    parse_config_bool("kernel.resource_protection.cpu", &value)?;
            }
            "kernel.websocket_host" => {
                self.kernel.websocket_host =
                    Some(non_empty_config_string("kernel.websocket_host", value)?)
            }
            "kernel.websocket_port" => {
                self.kernel.websocket_port =
                    Some(parse_config_port("kernel.websocket_port", &value)?)
            }
            "kernel.runtime_mcp_host" => {
                self.kernel.runtime_mcp_host =
                    Some(non_empty_config_string("kernel.runtime_mcp_host", value)?)
            }
            "kernel.runtime_mcp_port" => {
                self.kernel.runtime_mcp_port =
                    Some(parse_config_port("kernel.runtime_mcp_port", &value)?)
            }
            "workflow.max_queues_per_workflow" => {
                self.workflow.max_queues_per_workflow = Some(parse_config_u32(
                    "workflow.max_queues_per_workflow",
                    &value,
                    true,
                )?)
            }
            path if path.starts_with("workflow.code.") => {
                let code = self.workflow.code.get_or_insert_with(Default::default);
                match path {
                    "workflow.code.max_concurrent" => {
                        code.max_concurrent = Some(parse_config_u32(
                            "workflow.code.max_concurrent",
                            &value,
                            true,
                        )?)
                    }
                    "workflow.code.max_nodes" => {
                        code.max_nodes =
                            Some(parse_config_u32("workflow.code.max_nodes", &value, true)?)
                    }
                    "workflow.code.max_agents" => {
                        code.max_agents =
                            Some(parse_config_u32("workflow.code.max_agents", &value, true)?)
                    }
                    "workflow.code.max_edges" => {
                        code.max_edges =
                            Some(parse_config_u32("workflow.code.max_edges", &value, true)?)
                    }
                    "workflow.code.max_endpoints" => {
                        code.max_endpoints = Some(parse_config_u32(
                            "workflow.code.max_endpoints",
                            &value,
                            true,
                        )?)
                    }
                    "workflow.code.max_queues" => {
                        code.max_queues =
                            Some(parse_config_u32("workflow.code.max_queues", &value, true)?)
                    }
                    "workflow.code.max_watchdogs" => {
                        code.max_watchdogs = Some(parse_config_u32(
                            "workflow.code.max_watchdogs",
                            &value,
                            true,
                        )?)
                    }
                    "workflow.code.max_schema_bytes" => {
                        code.max_schema_bytes = Some(parse_config_u32(
                            "workflow.code.max_schema_bytes",
                            &value,
                            true,
                        )?)
                    }
                    "workflow.code.max_generated_prompt_bytes" => {
                        code.max_generated_prompt_bytes = Some(parse_config_u32(
                            "workflow.code.max_generated_prompt_bytes",
                            &value,
                            true,
                        )?)
                    }
                    "workflow.code.script_timeout_ms" => {
                        code.script_timeout_ms = Some(parse_config_u64(
                            "workflow.code.script_timeout_ms",
                            &value,
                            true,
                        )?)
                    }
                    "workflow.code.script_memory_bytes" => {
                        code.script_memory_bytes = Some(parse_config_u64(
                            "workflow.code.script_memory_bytes",
                            &value,
                            true,
                        )?)
                    }
                    _ => {
                        return Err(DaemonError::InvalidConfig {
                            field: "user_config",
                            message: "unsupported user config key",
                        });
                    }
                }
            }
            "credential_vault.service" => {
                self.credential_vault.service =
                    non_empty_config_string("credential_vault.service", value)?
            }
            "credential_vault.path" => {
                self.credential_vault.path =
                    non_empty_config_string("credential_vault.path", value)?
            }
            "credential_vault.backend" => {
                self.credential_vault.backend = crate::config::CredentialVaultBackend::parse(
                    "credential_vault.backend",
                    &value,
                )?
            }
            "credential_vault.unlock_policy" => {
                self.credential_vault.unlock_policy =
                    crate::config::CredentialVaultUnlockPolicy::parse(
                        "credential_vault.unlock_policy",
                        &value,
                    )?
            }
            "credential_vault.default_ttl_minutes" => {
                self.credential_vault.default_ttl_minutes =
                    parse_config_u64("credential_vault.default_ttl_minutes", &value, true)?
            }
            "credential_vault.max_ttl_minutes" => {
                self.credential_vault.max_ttl_minutes =
                    parse_config_u64("credential_vault.max_ttl_minutes", &value, true)?
            }
            "providers.workspace_live_sync" => {
                self.providers.workspace_live_sync = WorkspaceLiveSyncConfig::from_mode(
                    WorkspaceLiveSyncMode::parse_config_policy(&value)?,
                );
            }
            _ => {
                return Err(DaemonError::InvalidConfig {
                    field: "user_config",
                    message: "unsupported user config key",
                });
            }
        }
        self.validate()
    }

    pub(crate) fn unset_value(&mut self, key_path: &str) -> Result<(), DaemonError> {
        let normalized = key_path.trim();
        validate_config_key_path(normalized)?;
        if normalized.starts_with("kernel_access.") {
            let mut candidate = self.kernel_access.clone();
            let defaults = super::UserKernelAccessConfig::default();
            match normalized {
                "kernel_access.grant_default_minutes" => {
                    candidate.grant_default_minutes = defaults.grant_default_minutes
                }
                "kernel_access.grant_max_minutes" => {
                    candidate.grant_max_minutes = defaults.grant_max_minutes
                }
                "kernel_access.grant_extend_notice_minutes" => {
                    candidate.grant_extend_notice_minutes = defaults.grant_extend_notice_minutes
                }
                "kernel_access.request_timeout_minutes" => {
                    candidate.request_timeout_minutes = defaults.request_timeout_minutes
                }
                _ => {
                    return Err(DaemonError::InvalidConfig {
                        field: "user_config",
                        message: "unsupported user config key",
                    })
                }
            }
            candidate.validate()?;
            self.kernel_access = candidate;
            return Ok(());
        }

        match normalized {
            "skills.metadata_budget_percent" => self.skills = super::UserSkillsConfig::default(),
            "providers.default" => self.providers.default = None,
            "web_bot_auth.projects" => self.web_bot_auth.projects.clear(),
            "web_bot_auth.signature_agent" => self.web_bot_auth.signature_agent = None,
            "providers.model" => self.providers.model = None,
            "providers.effort" => self.providers.effort = None,
            "ui.multi_agent_response_layout" => self.ui.multi_agent_response_layout = None,
            "ui.max_agents_per_screen" => self.ui.max_agents_per_screen = None,
            path if path.starts_with("ui.worktree_aliases.") => {
                let key = path.trim_start_matches("ui.worktree_aliases.").trim();
                validate_config_key_path(&format!("ui.worktree_aliases.{key}"))?;
                self.ui.worktree_aliases.remove(key);
            }
            "relay.url" => self.relay.url = None,
            "secret_link.page_url" => self.secret_link.page_url = None,
            "store.url" => self.store.url = None,
            "store.publisher_id" => self.store.publisher_id = None,
            "store.key_id" => self.store.key_id = None,
            "store.public_key_base64" => self.store.public_key_base64 = None,
            "relay.accept_remote_leases" => self.relay.accept_remote_leases = None,
            "agents.offload_default_policy" => self.agents.offload_default_policy = None,
            "agents.offload_without_asking" => self.agents.offload_without_asking = None,
            "agents.offload_daily_cap_micros" => self.agents.offload_daily_cap_micros = None,
            "browser.h264" => self.browser = super::UserBrowserConfig::default(),
            "agents.usage_limit_resume" => self.agents.usage_limit_resume = None,
            "agents.assistant_tool_loading" => self.agents.assistant_tool_loading = None,
            "agents.room_agent_tool_loading" => self.agents.room_agent_tool_loading = None,
            "history.operational.backend" => {
                return Err(DaemonError::InvalidConfig {
                    field: "history.operational.backend",
                    message: "operational history backend cannot be unset",
                });
            }
            "history.operational.enabled" => self.history.operational.enabled = true,
            "history.operational.path" => self.history.operational.path = None,
            "history.operational.retention_days" => self.history.operational.retention_days = None,
            "history.operational.max_size_mb" => self.history.operational.max_size_mb = None,
            "history.operational.keep_pinned_sessions" => {
                self.history.operational.keep_pinned_sessions = None
            }
            "history.operational.archive_inactive_after_days" => {
                self.history.operational.archive_inactive_after_days = None
            }
            "history.operational.archive_deleted_agents" => {
                self.history.operational.archive_deleted_agents = None
            }
            "history.archive.mode" => self.history.archive.mode = HistoryArchiveMode::Disabled,
            "history.archive.url" => self.history.archive.url = None,
            "history.handoff.codex_brief_model" => self.history.handoff.codex_brief_model = None,
            "history.handoff.claude_brief_model" => self.history.handoff.claude_brief_model = None,
            "history.archive.token_env" => self.history.archive.token_env = None,
            "history.archive.archive_deleted_agents" => {
                self.history.archive.archive_deleted_agents = None
            }
            "history.archive.archive_before_delete" => {
                self.history.archive.archive_before_delete = None
            }
            "history.archive.delete_operational_after_verified_archive" => {
                self.history
                    .archive
                    .delete_operational_after_verified_archive = None
            }
            "history.archive.require_durable_acceptance" => {
                self.history.archive.require_durable_acceptance = None
            }
            "artifacts.operational.backend" => {
                return Err(DaemonError::InvalidConfig {
                    field: "artifacts.operational.backend",
                    message: "operational artifact backend cannot be unset",
                });
            }
            "artifacts.operational.root" => self.artifacts.operational.root = None,
            "artifacts.operational.index_path" => self.artifacts.operational.index_path = None,
            "artifacts.operational.retention_days" => {
                self.artifacts.operational.retention_days = None
            }
            "artifacts.archive.mode" => self.artifacts.archive.mode = HistoryArchiveMode::Disabled,
            "artifacts.archive.url" => self.artifacts.archive.url = None,
            "artifacts.archive.token_env" => self.artifacts.archive.token_env = None,
            "artifacts.archive.require_durable_acceptance" => {
                self.artifacts.archive.require_durable_acceptance = None
            }
            "state.backend" => {
                return Err(DaemonError::InvalidConfig {
                    field: "state.backend",
                    message: "state backend cannot be unset",
                });
            }
            "state.path" => self.state.path = None,
            "state.snapshot_interval_events" => self.state.snapshot_interval_events = None,
            "state.snapshot_interval_bytes" => self.state.snapshot_interval_bytes = None,
            "state.snapshot_interval_seconds" => self.state.snapshot_interval_seconds = None,
            "state.snapshot_max_tail_bytes" => self.state.snapshot_max_tail_bytes = None,
            "slices.root" => self.slices.root = None,
            "slices.linux.docker_image" => self.slices.linux.docker_image = None,
            "slices.linux.build_image" => self.slices.linux.build_image = None,
            "slices.linux.extension_dockerfile" => self.slices.linux.extension_dockerfile = None,
            "slices.linux.allow_unconfined_seccomp" => {
                self.slices.linux.allow_unconfined_seccomp = None
            }
            "slices.linux.allow_provider_sandbox_compatibility" => {
                self.slices.linux.allow_provider_sandbox_compatibility = None
            }
            "slices.linux.memory_mb" => self.slices.linux.memory_mb = None,
            "slices.linux.cpus" => self.slices.linux.cpus = None,
            "slices.linux.disk_layer_mb" => self.slices.linux.disk_layer_mb = None,
            "slices.linux.disk_home_mb" => self.slices.linux.disk_home_mb = None,
            "slices.linux.idle_timeout_minutes" => self.slices.linux.idle_timeout_minutes = None,
            "slices.linux.screen_width" => self.slices.linux.screen_width = None,
            "slices.linux.screen_height" => self.slices.linux.screen_height = None,
            "kernel.resource_protection.memory" => self.kernel.resource_protection.memory = true,
            "kernel.resource_protection.disk" => self.kernel.resource_protection.disk = true,
            "kernel.resource_protection.cpu" => self.kernel.resource_protection.cpu = true,
            "kernel.websocket_host" => self.kernel.websocket_host = None,
            "kernel.websocket_port" => self.kernel.websocket_port = None,
            "kernel.runtime_mcp_host" => self.kernel.runtime_mcp_host = None,
            "kernel.runtime_mcp_port" => self.kernel.runtime_mcp_port = None,
            "workflow.max_queues_per_workflow" => self.workflow.max_queues_per_workflow = None,
            path if path.starts_with("workflow.code.") => {
                if let Some(code) = self.workflow.code.as_mut() {
                    match path {
                        "workflow.code.max_concurrent" => code.max_concurrent = None,
                        "workflow.code.max_nodes" => code.max_nodes = None,
                        "workflow.code.max_agents" => code.max_agents = None,
                        "workflow.code.max_edges" => code.max_edges = None,
                        "workflow.code.max_endpoints" => code.max_endpoints = None,
                        "workflow.code.max_queues" => code.max_queues = None,
                        "workflow.code.max_watchdogs" => code.max_watchdogs = None,
                        "workflow.code.max_schema_bytes" => code.max_schema_bytes = None,
                        "workflow.code.max_generated_prompt_bytes" => {
                            code.max_generated_prompt_bytes = None
                        }
                        "workflow.code.script_timeout_ms" => code.script_timeout_ms = None,
                        "workflow.code.script_memory_bytes" => code.script_memory_bytes = None,
                        _ => {
                            return Err(DaemonError::InvalidConfig {
                                field: "user_config",
                                message: "unsupported user config key",
                            });
                        }
                    }
                }
                if self
                    .workflow
                    .code
                    .as_ref()
                    .is_some_and(crate::config::UserWorkflowCodeConfig::is_empty)
                {
                    self.workflow.code = None;
                }
            }
            "providers.workspace_live_sync" => {
                self.providers.workspace_live_sync = WorkspaceLiveSyncConfig::default()
            }
            "version" => {
                return Err(DaemonError::InvalidConfig {
                    field: "version",
                    message: "version cannot be unset",
                });
            }
            _ => {
                return Err(DaemonError::InvalidConfig {
                    field: "user_config",
                    message: "unsupported user config key",
                });
            }
        }
        self.validate()
    }
}

fn non_empty_config_string(field: &'static str, value: String) -> Result<String, DaemonError> {
    let value = value.trim().to_string();
    validate_non_empty(field, &value)?;
    Ok(value)
}

fn parse_config_bool(field: &'static str, value: &str) -> Result<bool, DaemonError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(DaemonError::InvalidConfig {
            field,
            message: "value must be a boolean",
        }),
    }
}

/// Comma-separated class ids, each listed once, at least one.
fn parse_config_port(field: &'static str, value: &str) -> Result<u16, DaemonError> {
    let port = value
        .parse::<u16>()
        .map_err(|_| DaemonError::InvalidConfig {
            field,
            message: "value must be a TCP port",
        })?;
    if port == 0 {
        return Err(DaemonError::InvalidConfig {
            field,
            message: "value must not be zero",
        });
    }
    Ok(port)
}

fn parse_config_u32(
    field: &'static str,
    value: &str,
    require_nonzero: bool,
) -> Result<u32, DaemonError> {
    let parsed = value
        .parse::<u32>()
        .map_err(|_| DaemonError::InvalidConfig {
            field,
            message: "value must be an unsigned integer",
        })?;
    if require_nonzero && parsed == 0 {
        return Err(DaemonError::InvalidConfig {
            field,
            message: "value must not be zero",
        });
    }
    Ok(parsed)
}

fn parse_config_u64(
    field: &'static str,
    value: &str,
    require_nonzero: bool,
) -> Result<u64, DaemonError> {
    let parsed = value
        .parse::<u64>()
        .map_err(|_| DaemonError::InvalidConfig {
            field,
            message: "value must be an unsigned integer",
        })?;
    if require_nonzero && parsed == 0 {
        return Err(DaemonError::InvalidConfig {
            field,
            message: "value must not be zero",
        });
    }
    Ok(parsed)
}
