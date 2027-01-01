//! Row 1064: multi-use binding helpers and the on-demand `vault uses` room
//! command (`chariox.room.run_command`, discoverable via `chariox.commands.docs`).
//! One ordinary Vault secret can declare multiple bound uses (browser fill,
//! command environment/stdin, HTTP header, workspace file), each bound to its
//! own destination, so a key is saved once and rotated in one place.
use super::*;
use crate::config::vault_kind::VaultKind;
use crate::config::{
    UserCredentialConfig, UserCredentialInjectionConfig, UserCredentialSourceConfig,
    UserCredentialUse, VaultUseBinding, VaultUseTarget, VaultValueKind,
};
use crate::transport::runtime_tools::RuntimeToolResult;

/// Internal wire name for forwarding `vault uses` to a leased run's home kernel.
pub const VAULT_USES: &str = "chariox.vault.uses";

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultUsesAction {
    Add,
    Remove,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaultUsesArgs {
    action: VaultUsesAction,
    credential_id: String,
    target: VaultUseTarget,
}

fn first_word(line: &str) -> (&str, &str) {
    let trimmed = line.trim_start();
    match trimmed.find(char::is_whitespace) {
        Some(end) => (&trimmed[..end], &trimmed[end..]),
        None => (trimmed, ""),
    }
}

/// Tokenizes `vault uses ...` from the raw line so apostrophes or spaces in JSON arguments
/// never trip shell-style tokenization before routing and admission checks.
pub fn vault_uses_command_tokens(command: &str) -> Option<Vec<String>> {
    let (first, rest) = first_word(command);
    if !first.eq_ignore_ascii_case("vault") {
        return None;
    }
    let (second, _) = first_word(rest);
    if !second.eq_ignore_ascii_case("uses") {
        return None;
    }
    Some(vec!["vault".to_owned(), "uses".to_owned()])
}

/// Parses `vault uses <add|remove> '<json>'` (or unquoted JSON rest-of-line) from
/// `chariox.room.run_command`.
pub fn vault_uses_command(command: &str) -> Option<Result<serde_json::Value, DaemonError>> {
    let (first, rest) = first_word(command);
    if !first.eq_ignore_ascii_case("vault") {
        return None;
    }
    let (second, rest) = first_word(rest);
    if !second.eq_ignore_ascii_case("uses") {
        return None;
    }
    Some((|| {
        let usage = || {
            error("usage: vault uses <add|remove> '{\"credential_id\":\"...\",\"target\":{...}}'")
        };
        let (action_word, raw_json) = first_word(rest);
        let action = match action_word.to_ascii_lowercase().as_str() {
            "add" => "add",
            "remove" => "remove",
            _ => return Err(usage()),
        };
        let raw_json = raw_json.trim();
        let raw_json = raw_json
            .strip_prefix('\'')
            .and_then(|inner| inner.strip_suffix('\''))
            .unwrap_or(raw_json);
        if raw_json.is_empty() {
            return Err(usage());
        }
        let mut object =
            serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(raw_json)
                .map_err(|e| error(format!("invalid JSON for vault uses: {e}")))?;
        if object.contains_key("action") {
            return Err(usage());
        }
        object.insert(
            "action".to_string(),
            serde_json::Value::String(action.to_string()),
        );
        let value = serde_json::Value::Object(object);
        let _ = parse_uses_args(value.clone())?;
        Ok(value)
    })())
}

pub fn validate_vault_uses_for_run(
    run: &crate::provider::RuntimeProviderRun,
    arguments: &serde_json::Value,
) -> Result<(), DaemonError> {
    let args = parse_uses_args(arguments.clone())?;
    if matches!(args.action, VaultUsesAction::Add) {
        validate_target_for_run(run, &args.target)
    } else {
        args.target.validate()
    }
}

pub fn parse_uses_args(arguments: serde_json::Value) -> Result<VaultUsesArgs, DaemonError> {
    serde_json::from_value(arguments)
        .map_err(|e| error(format!("invalid Vault uses arguments: {e}")))
}

fn origin_host(origin: &str) -> Result<String, DaemonError> {
    let url = url::Url::parse(origin).map_err(|_| error("the origin is not a URL"))?;
    service_host(&match (url.host_str(), url.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_owned(),
        _ => return Err(error("the origin has no host")),
    })
}

fn push_unique<T: PartialEq>(items: &mut Vec<T>, item: T) {
    if !items.contains(&item) {
        items.push(item);
    }
}

fn is_http_injection(injection: &UserCredentialInjectionConfig) -> bool {
    matches!(
        injection,
        UserCredentialInjectionConfig::Header { .. }
            | UserCredentialInjectionConfig::Query { .. }
            | UserCredentialInjectionConfig::Basic { .. }
            | UserCredentialInjectionConfig::Hmac { .. }
    )
}

/// Appends the `allowed_uses` and `allowed_hosts` required by `extra_targets` onto an entry.
pub fn append_extra_target_permissions(
    allowed_hosts: &mut Vec<String>,
    allowed_uses: &mut Vec<UserCredentialUse>,
    extra_targets: &[VaultUseTarget],
) -> Result<(), DaemonError> {
    for target in extra_targets {
        match target {
            VaultUseTarget::Site { origin } => {
                push_unique(allowed_uses, UserCredentialUse::Browser);
                push_unique(allowed_hosts, origin.clone());
            }
            VaultUseTarget::HttpHeader { origin, .. } => {
                push_unique(allowed_uses, UserCredentialUse::Http);
                push_unique(allowed_hosts, origin_host(origin)?);
            }
            VaultUseTarget::CommandEnvironment { origin, .. }
            | VaultUseTarget::CommandStdin { origin } => {
                push_unique(allowed_uses, UserCredentialUse::Env);
                push_unique(allowed_hosts, origin.clone());
            }
            VaultUseTarget::File { .. } => {
                push_unique(allowed_uses, UserCredentialUse::File);
            }
            VaultUseTarget::Totp { .. }
            | VaultUseTarget::WebAuthn { .. }
            | VaultUseTarget::Wifi { .. }
            | VaultUseTarget::MachineLogin { .. }
            | VaultUseTarget::AnySite => {
                return Err(error(
                    "2FA seeds, passkeys, Wi-Fi passwords, Machine logins and payment cards cannot be added as extra uses",
                ));
            }
        }
    }
    Ok(())
}

/// Recomputes `allowed_hosts` and `allowed_uses` from `binding` and `injection` so added uses
/// take effect and removed uses are revoked immediately.
pub fn sync_entry_permissions(
    entry: &mut UserCredentialConfig,
    binding: &VaultUseBinding,
    preserve_primary_hosts: Option<&[String]>,
) -> Result<(), DaemonError> {
    let mut allowed_hosts = Vec::new();
    let mut allowed_uses = Vec::new();
    match (&binding.target, &entry.injection) {
        (VaultUseTarget::AnySite, _) => {
            allowed_uses.push(UserCredentialUse::Browser);
        }
        (VaultUseTarget::Site { origin }, injection) if is_http_injection(injection) => {
            allowed_uses.push(UserCredentialUse::Http);
            allowed_hosts.push(origin_host(origin)?);
        }
        (VaultUseTarget::Site { origin }, _) => {
            allowed_uses.push(UserCredentialUse::Browser);
            allowed_hosts.push(origin.clone());
        }
        (VaultUseTarget::HttpHeader { origin, .. }, _) => {
            allowed_uses.push(UserCredentialUse::Http);
            allowed_hosts.push(origin_host(origin)?);
        }
        (VaultUseTarget::Wifi { .. }, _) => {
            allowed_uses.push(UserCredentialUse::Wifi);
        }
        (VaultUseTarget::MachineLogin { .. }, _) => {
            allowed_uses.push(UserCredentialUse::Env);
        }
        (VaultUseTarget::Totp { origin }, _) => {
            allowed_uses.push(UserCredentialUse::Browser);
            allowed_hosts.push(origin.clone());
        }
        (VaultUseTarget::WebAuthn { origin, .. }, _) => {
            allowed_uses.push(UserCredentialUse::Browser);
            allowed_hosts.push(origin.clone());
        }
        (
            VaultUseTarget::CommandEnvironment { origin, .. }
            | VaultUseTarget::CommandStdin { origin },
            _,
        ) => {
            allowed_uses.push(UserCredentialUse::Env);
            if let Some(hosts) = preserve_primary_hosts {
                for host in hosts {
                    if !host.is_empty() {
                        push_unique(&mut allowed_hosts, host.clone());
                    }
                }
            }
            if allowed_hosts.is_empty() {
                allowed_hosts.push(origin.clone());
            }
        }
        (VaultUseTarget::File { .. }, _) => {
            allowed_uses.push(UserCredentialUse::File);
            if let Some(hosts) = preserve_primary_hosts {
                for host in hosts {
                    if !host.is_empty() {
                        push_unique(&mut allowed_hosts, host.clone());
                    }
                }
            }
        }
    }
    append_extra_target_permissions(
        &mut allowed_hosts,
        &mut allowed_uses,
        &binding.extra_targets,
    )?;
    entry.allowed_hosts = allowed_hosts;
    entry.allowed_uses = allowed_uses;
    Ok(())
}

fn ensure_multi_use_eligible(
    previous: &UserCredentialConfig,
) -> Result<&VaultUseBinding, DaemonError> {
    if !matches!(previous.source, UserCredentialSourceConfig::Vault { .. }) {
        return Err(error("this entry does not store its value in the Vault"));
    }
    if previous
        .metadata
        .as_ref()
        .is_some_and(|metadata| metadata.payment_card.is_some())
        || matches!(
            previous.injection,
            UserCredentialInjectionConfig::Totp(_) | UserCredentialInjectionConfig::BackupCodes
        )
    {
        return Err(error(
            "payment cards, TOTP seeds and backup codes cannot have multiple uses",
        ));
    }
    let binding = previous
        .metadata
        .as_ref()
        .and_then(|m| m.use_binding.as_ref())
        .ok_or_else(|| {
            error("this Vault entry has no declared use; recreate it with a bound destination")
        })?;
    if binding.value_kind != VaultValueKind::Secret || binding.target.is_single_use_only() {
        return Err(error(
            "payment cards, TOTP seeds and passkeys cannot have multiple uses",
        ));
    }
    binding.validate()?;
    Ok(binding)
}

/// Returns `(updated_entry, added)` for adding `target` to `previous` in place.
pub fn entry_with_added_use(
    previous: &UserCredentialConfig,
    target: VaultUseTarget,
) -> Result<(UserCredentialConfig, bool), DaemonError> {
    let binding = ensure_multi_use_eligible(previous)?;
    if target.is_single_use_only() {
        return Err(error(
            "2FA seeds, passkeys and payment cards cannot be added as extra uses",
        ));
    }
    target.validate()?;

    let mut base_binding = binding.clone();
    // Primary HTTP `Site { origin }` entries (e.g. API key / copy_for_use) use `Site` for HTTP.
    // Handle adding either an `HttpHeader` or a browser `Site` on that same origin cleanly.
    if let VaultUseTarget::Site {
        origin: primary_origin,
    } = &base_binding.target
    {
        if is_http_injection(&previous.injection) {
            match &target {
                VaultUseTarget::HttpHeader {
                    origin,
                    name,
                    value,
                } if origin == primary_origin => {
                    if matches!(
                        &previous.injection,
                        UserCredentialInjectionConfig::Header { name: cur_name, value: cur_value }
                            if cur_name == name && cur_value == value
                    ) {
                        return Ok((previous.clone(), false));
                    }
                    return Err(error(format!(
                        "this Vault entry already has an HTTP header use for {origin}"
                    )));
                }
                VaultUseTarget::Site { origin } if origin == primary_origin => {
                    if let UserCredentialInjectionConfig::Header { name, value } =
                        &previous.injection
                    {
                        base_binding.target = VaultUseTarget::HttpHeader {
                            origin: primary_origin.clone(),
                            name: name.clone(),
                            value: value.clone(),
                        };
                    } else {
                        return Err(error(
                            "convert this HTTP entry to an HTTP header use before adding browser fill on the same origin",
                        ));
                    }
                }
                _ => {}
            }
        }
    }

    let (next_binding, added) = base_binding.with_added_target(target)?;
    if !added {
        return Ok((previous.clone(), false));
    }
    let mut entry = previous.clone();
    sync_entry_permissions(&mut entry, &next_binding, Some(&previous.allowed_hosts))?;
    let metadata = entry.metadata.get_or_insert_default();
    metadata.use_binding = Some(next_binding);
    metadata.updated_at_ms = Some(crate::session::unix_epoch_ms());
    Ok((entry, true))
}

/// Removes one declared use from a multi-use entry in place, recomputing permissions and
/// promoting `extra_targets[0]` cleanly if the primary use was removed.
pub fn entry_with_removed_use(
    previous: &UserCredentialConfig,
    target: &VaultUseTarget,
) -> Result<UserCredentialConfig, DaemonError> {
    let binding = ensure_multi_use_eligible(previous)?;
    target.validate()?;

    let effective_target = match (&binding.target, &previous.injection, target) {
        (
            VaultUseTarget::Site {
                origin: primary_origin,
            },
            UserCredentialInjectionConfig::Header {
                name: cur_name,
                value: cur_value,
            },
            VaultUseTarget::HttpHeader {
                origin,
                name,
                value,
            },
        ) if origin == primary_origin && name == cur_name && value == cur_value => {
            binding.target.clone()
        }
        _ => target.clone(),
    };
    let removed_primary = binding.target == effective_target;
    let next_binding = binding.with_removed_target(&effective_target)?;

    let mut entry = previous.clone();
    if removed_primary {
        let (new_injection, promoted_kind) = match &next_binding.target {
            VaultUseTarget::Site { .. } => {
                (UserCredentialInjectionConfig::Browser, VaultKind::Password)
            }
            VaultUseTarget::HttpHeader { name, value, .. } => (
                UserCredentialInjectionConfig::Header {
                    name: name.clone(),
                    value: value.clone(),
                },
                VaultKind::ApiKey,
            ),
            VaultUseTarget::CommandEnvironment { .. } | VaultUseTarget::CommandStdin { .. } => {
                (UserCredentialInjectionConfig::Env, VaultKind::CommandSecret)
            }
            VaultUseTarget::File { .. } => {
                (UserCredentialInjectionConfig::File, VaultKind::FileSecret)
            }
            _ => {
                return Err(error("cannot promote this use as primary"));
            }
        };
        entry.injection = new_injection;
        if VaultKind::made_by_owner(previous) {
            entry.metadata.get_or_insert_default().created_by_kind =
                Some(promoted_kind.created_by_kind().into());
        }
    }
    sync_entry_permissions(&mut entry, &next_binding, None)?;
    let metadata = entry.metadata.get_or_insert_default();
    metadata.use_binding = Some(next_binding);
    metadata.updated_at_ms = Some(crate::session::unix_epoch_ms());
    Ok(entry)
}

fn validate_target_for_run(
    run: &crate::provider::RuntimeProviderRun,
    target: &VaultUseTarget,
) -> Result<(), DaemonError> {
    target.validate()?;
    if let VaultUseTarget::File { path } = target {
        if files::new_workspace_file(run, path)?.to_str() != Some(path.as_str()) {
            return Err(error(
                "file target must be a canonical absolute path inside your workspace",
            ));
        }
    }
    Ok(())
}

type TargetCheck<'a> = &'a (dyn Fn(&VaultUseTarget) -> Result<(), DaemonError> + Sync);

impl KernelRuntimeState {
    pub async fn vault_uses_for_provider_run(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let context = self.vault_leased_context_for_run(run).await?;
        self.recheck_vault_command_context(&context)?;
        if context.home.is_none() {
            self.require_owners_consent_of_agent(&context.agent_id)
                .map_err(crate::runtime::state::vault_owner_gate::vault_change_refusal)?;
        }
        let args = parse_uses_args(arguments.clone())?;
        if matches!(args.action, VaultUsesAction::Add) {
            validate_target_for_run(&context.run, &args.target)?;
        } else {
            args.target.validate()?;
        }
        if let Some(home) = context.home.clone() {
            return self
                .forward_vault_tool_to_home(home, VAULT_USES, arguments)
                .await;
        }
        let state = self.clone();
        tokio::spawn(async move {
            state
                .update_uses_in_vault(
                    &context.actor(),
                    &|| state.recheck_vault_command_context(&context),
                    &|target| validate_target_for_run(&context.run, target),
                    args,
                )
                .await
        })
        .await
        .map_err(|_| error("the Vault uses runner stopped unexpectedly"))?
    }

    pub async fn update_uses_in_vault(
        &self,
        actor: &VaultActor,
        recheck: VaultRecheck<'_>,
        check_target: TargetCheck<'_>,
        args: VaultUsesArgs,
    ) -> Result<RuntimeToolResult, DaemonError> {
        if matches!(args.action, VaultUsesAction::Add) {
            check_target(&args.target)?;
        } else {
            args.target.validate()?;
        }
        let id = self
            .resolve_entry_refs(None, [args.credential_id.as_str()], None)
            .await?
            .pop()
            .unwrap_or_default();
        let _claim = self.owned.vault_capture_claims.claim(&id).await?;
        recheck()?;
        let registry = crate::credential::CharioxCredentialRegistry::user()?;
        let previous = registry
            .get(&id)?
            .ok_or_else(|| error("no Vault entry has this credential_id"))?;
        let summary = args.target.summary();
        let (updated, changed, action_word, event) = match args.action {
            VaultUsesAction::Add => {
                let (updated, added) = entry_with_added_use(&previous, args.target)?;
                (
                    updated,
                    added,
                    "add",
                    format!("Use added by {}: {summary}", actor.agent_id),
                )
            }
            VaultUsesAction::Remove => {
                let updated = entry_with_removed_use(&previous, &args.target)?;
                (
                    updated,
                    true,
                    "remove",
                    format!("Use removed by {}: {summary}", actor.agent_id),
                )
            }
        };
        if !changed {
            let binding = previous
                .metadata
                .as_ref()
                .and_then(|m| m.use_binding.as_ref());
            return Ok(RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({
                    "credential_id": id,
                    "action": action_word,
                    "changed": false,
                    "use_binding": binding,
                }),
            });
        }
        let _unlock = self
            .ensure_vault_unlocked_for_agent(&actor.session_id, &actor.agent_id, "vault_uses")
            .await?;
        recheck()?;
        let _mutation = self.vault_observation_mutation_guard().await;
        recheck()?;
        let service = self.home_runtime_secret_service()?;
        // Recheck latest registry entry under mutation guard so concurrent edits aren't lost.
        let latest = registry
            .get(&id)?
            .ok_or_else(|| error("no Vault entry has this credential_id"))?;
        if latest != previous {
            return Err(error(
                "this Vault entry changed while waiting; retry the use update",
            ));
        }
        let UserCredentialSourceConfig::Vault { key } = &latest.source else {
            return Err(error("this entry does not store its value in the Vault"));
        };
        let value = service
            .vault_secret_for_dictation(key)?
            .ok_or_else(|| error("this entry holds no value"))?;
        super::super::owner_vault::commit_entry(
            &service,
            &registry,
            Some(latest),
            updated.clone(),
            Some(value.as_str()),
            &event,
            super::super::owner_vault::BindingChange::Rebind,
        )?;
        self.record_vault_resource(&updated)?;
        let binding = updated
            .metadata
            .as_ref()
            .and_then(|m| m.use_binding.as_ref());
        Ok(RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({
                "credential_id": id,
                "action": action_word,
                "changed": true,
                "use_binding": binding,
            }),
        })
    }
}
