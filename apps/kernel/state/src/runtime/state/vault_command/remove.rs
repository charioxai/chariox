//! `chariox.vault.remove_capture` undoes a capture or copy the same agent made by mistake (a
//! label instead of the value, or the wrong source under a named entry). The last owner of its bytes releases observation protection.
//! No person approves it; the agent chose the capture itself.
use super::capture::CAPTURED_KIND;
use super::copy::COPIED_KIND;
use super::*;
use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};

pub const VAULT_REMOVE_CAPTURE: &str = "chariox.vault.remove_capture";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveArgs {
    credential_id: String,
}

pub fn remove_capture_spec() -> RuntimeToolSpec {
    RuntimeToolSpec {
        name: VAULT_REMOVE_CAPTURE.into(),
        description: "remove a Vault entry that this agent captured or copied in this session (capture_browser, capture_command, capture_file or copy_for_use), for example after capturing a label instead of the value, or to free a name for a new value. The entry's value stops being masked unless another Vault entry still owns the same value. The result names what was removed (credential_id, label, length); the value is never returned. Entries made by the owner, by another agent or by generate cannot be removed with this tool.".into(),
        input_schema: serde_json::json!({"type":"object","required":["credential_id"],"properties":{
            "credential_id":{"type":"string","minLength":1,"maxLength":128}},
            "additionalProperties":false}),
    }
}

impl KernelRuntimeState {
    pub async fn vault_remove_capture(
        &self,
        token: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let context = self.vault_leased_context(token).await?;
        if context.home.is_none() {
            self.require_owners_consent_of_agent(&context.agent_id)
                .map_err(crate::runtime::state::vault_owner_gate::vault_change_refusal)?;
        }
        if let Some(home) = context.home.clone() {
            return self
                .forward_vault_tool_to_home(home, VAULT_REMOVE_CAPTURE, arguments)
                .await;
        }
        self.remove_from_vault(
            &context.actor(),
            &|| self.recheck_vault_command_context(&context),
            arguments,
        )
        .await
    }

    /// Removes a capture or Vault copy `actor` made, from the Vault of this kernel: the owner's
    /// own, or the home's for an agent on a leased worker.
    pub async fn remove_from_vault(
        &self,
        actor: &VaultActor,
        recheck: VaultRecheck<'_>,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        recheck()?;
        let args: RemoveArgs = serde_json::from_value(arguments)
            .map_err(|e| error(format!("invalid Vault remove arguments: {e}")))?;
        let registry = crate::credential::CharioxCredentialRegistry::user()?;
        let entry = registry.get(&args.credential_id)?.ok_or_else(|| {
            error("no Vault entry has this credential_id; it may already be removed")
        })?;
        let created_by_kind = entry
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.created_by_kind.as_deref());
        let own = entry.metadata.as_ref().is_some_and(|metadata| {
            matches!(
                metadata.created_by_kind.as_deref(),
                Some(CAPTURED_KIND | COPIED_KIND)
            ) && metadata.created_by_id.as_deref() == Some(actor.agent_id.as_str())
                && metadata.session_id.as_deref() == Some(actor.session_id.as_str())
        });
        if !own {
            return Err(error(
                "only a capture or copy that this agent made in this session can be removed with this tool",
            ));
        }
        let crate::config::UserCredentialSourceConfig::Vault { key } = &entry.source else {
            return Err(error("this entry does not store its value in the Vault"));
        };
        let _unlock = self
            .ensure_vault_unlocked_for_agent(
                &actor.session_id,
                &actor.agent_id,
                "vault_remove_capture",
            )
            .await?;
        recheck()?;
        let _mutation = self.vault_observation_mutation_guard().await;
        if registry
            .other_handle_using_vault_key(key, &entry.id)?
            .is_some()
        {
            return Err(error(
                "Another entry uses this value. Remove that entry first.",
            ));
        }
        let service = self.home_runtime_secret_service()?;
        let value = service
            .vault_secret_for_dictation(key)?
            .ok_or_else(|| error("this entry holds no value"))?;
        // Different Vault keys may hold identical bytes. Check ownership while
        // the lifecycle guard excludes capture, fill and owner mutations.
        let mut retained = false;
        for other in registry.list()? {
            if other.id == entry.id {
                continue;
            }
            if let crate::config::UserCredentialSourceConfig::Vault { key: other_key } =
                &other.source
            {
                if service
                    .vault_secret_for_dictation(other_key)?
                    .is_some_and(|other_value| other_value.as_str() == value.as_str())
                {
                    retained = true;
                    break;
                }
            }
        }
        let length = value.chars().count();
        let activity = if created_by_kind == Some(COPIED_KIND) {
            "Removed by the agent that copied it"
        } else {
            "Removed by the agent that captured it"
        };
        super::super::owner_vault::commit_entry(
            &service,
            &registry,
            Some(entry.clone()),
            entry.clone(),
            None,
            activity,
            super::super::owner_vault::BindingChange::Keep,
        )?;
        let browser_user = self.provider_account_authority_owner_user_id(&actor.owner_user_id);
        self.drop_protected_value(&browser_user, key, &value, retained)
            .await?;
        Ok(RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({"removed": [{"credential_id": entry.id, "label": entry.description, "length": length}],
                "protection_dropped": !retained}),
        })
    }
}
