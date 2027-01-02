// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A personal request starts one editable SDK project. Starting it grants
//! neither a developer Room nor permission to install an arbitrary package.

use super::{
    app_error, unavailable, DaemonError, KernelRuntimeState, RuntimeToolResult, RuntimeToolSpec,
};
use crate::durable_state::app_installation_operations::UpdateTarget;
use crate::runtime::app_dev_push::{PendingUnlock, PrivateBuild, PRIVATE_APP_PREFIX};
use crate::session::{PromptOrigin, PromptStatus};
use chariox_app_package::{v2::ManifestV2, Limits};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

pub(super) const NAME: &str = "app_create";

pub(super) const BUILD: &str = "app_build";

pub(super) fn specs() -> [RuntimeToolSpec; 2] {
    [RuntimeToolSpec {
        name: NAME.into(),
        description: "When the person asks to build a Chariox App, start its private project here instead of serving a web page. Pass the original request verbatim and choose a short name. Say what you are making in plain words. Start with a usable screen in bundle/ui/view.js and view.css, then call app_build. The starter already saves entries. For a later edit pass the installed App’s app_id here and to app_build.".into(),
        input_schema: json!({
            "type":"object",
            "properties":{
                "name":{"type":"string","minLength":1,"maxLength":chariox_app_package::v2::MAX_DISPLAY_NAME_CHARS},
                "request":{"type":"string","minLength":1},"app_id":{"type":"string","minLength":1}
            },
            "required":["name","request"],
            "additionalProperties":false
        }),
    },
    RuntimeToolSpec {
        name: BUILD.into(),
        description: "Release the checked App on this computer. Pass the exact current request. For edits or a separate Release request, pass the app_id from app_create in this Room. Fix errors and retry.".into(),
        input_schema: json!({"type":"object","properties":{"request":{"type":"string","minLength":1},"app_id":{"type":"string","minLength":1}},"required":["request"],"additionalProperties":false}),
    }]
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BuildInput {
    request: String,
    app_id: Option<String>,
}

enum ProjectAction {
    Create,
    Build,
}

struct Project {
    id: String,
    directory: PathBuf,
    agent: crate::agent::AgentInstance,
    turn_id: String,
    update: Option<UpdateTarget>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    name: String,
    request: String,
    app_id: Option<String>,
}

impl KernelRuntimeState {
    pub(in crate::runtime::state::tool_dispatch) fn private_app_tool_specs(
        &self,
        runs: &[crate::provider::RuntimeProviderRun],
    ) -> Option<[RuntimeToolSpec; 2]> {
        let [run] = runs else {
            return None;
        };
        let agent = self.app_agent_for_provider_run(run).ok()?;
        let session = self
            .owned
            .session_store
            .get_session(agent.session_id())
            .ok()?;
        (!agent.answers_visitor() && self.acts_for_room_owner(&session, agent.owner_user_id()))
            .then(specs)
    }

    pub(super) async fn create_private_app(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        input: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let input: Input = serde_json::from_value(input)
            .map_err(|_| app_error("Provide a short App name and the person's exact request."))?;
        let state = self.clone();
        let run = run.clone();
        tokio::task::spawn_blocking(move || state.start_project(&run, input))
            .await
            .map_err(|_| unavailable())?
    }

    fn start_project(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        input: Input,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let project = self.private_project(
            run,
            &input.request,
            input.app_id.as_deref(),
            ProjectAction::Create,
        )?;
        let Project { id, directory, .. } = project;
        let starter: StarterTools = serde_json::from_str(STARTER_TOOLS).map_err(app_error)?;
        create_source(
            directory.parent().ok_or_else(unavailable)?,
            &directory,
            &id,
            input.name,
        )?;
        Ok(RuntimeToolResult {
            ok: true,
            payload: json!({
                "directory":directory, "app_id":id,
                "starter_tools": starter.tools,
                "screen": crate::runtime::metaagent_guides::APP_GUIDE,
            }),
        })
    }

    pub(super) async fn build_private_app(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        input: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let input: BuildInput = serde_json::from_value(input)
            .map_err(|_| app_error("Pass only the person's current App request."))?;
        let state = self.clone();
        let current = run.clone();
        let (agent, directory, id, consent, update) = tokio::task::spawn_blocking(move || {
            let Project {
                id,
                directory,
                agent,
                turn_id,
                update,
            } = state.private_project(
                &current,
                &input.request,
                input.app_id.as_deref(),
                ProjectAction::Build,
            )?;
            let consent = state
                .owner_agent_install_consent_for_run(agent.session_id(), agent.id())
                .filter(|consent| consent.turn_id == turn_id)
                .ok_or_else(unavailable)?;
            let root = directory.parent().ok_or_else(unavailable)?;
            if !root.symlink_metadata().is_ok_and(|m| m.is_dir())
                || !directory.symlink_metadata().is_ok_and(|m| m.is_dir())
            {
                return Err(app_error(
                    "Start the App with app_create before building it.",
                ));
            }
            let directory = directory
                .into_os_string()
                .into_string()
                .map_err(|_| unavailable())?;
            Ok((agent, directory, id, consent, update))
        })
        .await
        .map_err(|_| unavailable())??;
        let vault = self.wait_for_personal_release(&consent).await?;
        // The build can outlive the request. Recheck the same owner turn
        // before authorizing recovery, even when the Vault was already open.
        let state = self.clone();
        let asked = consent.clone();
        let private = PrivateBuild {
            owner_turn_active: Box::new(move || {
                state
                    .owner_agent_install_consent_for_run(&asked.session_id, &asked.agent_id)
                    .as_ref()
                    == Some(&asked)
            }),
            app_id: id,
            consent,
            update,
            unlock: PendingUnlock::new(vault),
        };
        self.push_app_source(run, &agent, directory, None, Some(private))
            .await
    }

    // A locked Vault pauses this turn before it occupies a compiler slot.
    // Re-check the turn on wake so an abandoned request never releases an App.
    async fn wait_for_personal_release(
        &self,
        consent: &crate::durable_state::app_installation_operations::OwnerTurnConsent,
    ) -> Result<crate::runtime::state::VaultUnlockGuard, DaemonError> {
        use crate::runtime::state::{
            runtime_vault_unlock_state::expand_vault_path,
            vault_unlock_requests::vault_unlock_notifications, VaultUnlockGuard,
        };
        let config = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;
        if config.backend != crate::config::CredentialVaultBackend::CharioxEncrypted {
            return Ok(VaultUnlockGuard::not_required());
        }
        let path = expand_vault_path(&config.path);
        let mut unlocks = vault_unlock_notifications(&path);
        let mut announced = false;
        loop {
            if self
                .owner_agent_install_consent_for_run(&consent.session_id, &consent.agent_id)
                .as_ref()
                != Some(consent)
            {
                return Err(unavailable());
            }
            if let Some(guard) =
                VaultUnlockGuard::for_existing_unlock(path.clone(), &consent.agent_id)?
            {
                return Ok(guard);
            }
            if !announced {
                self.record_owner_agent_install_notice(
                    consent,
                    "Release will continue when you open the Vault.".into(),
                );
                announced = true;
            }
            tokio::select! {
                result = unlocks.changed() => result.map_err(|_| unavailable())?,
                _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {},
            }
        }
    }

    fn private_project(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        request: &str,
        edit: Option<&str>,
        action: ProjectAction,
    ) -> Result<Project, DaemonError> {
        let agent = self.app_agent_for_provider_run(run)?;
        let session = self.owned.session_store.get_session(agent.session_id())?;
        let owner = agent.owner_user_id();
        if !self.acts_for_room_owner(&session, owner)
            || agent.answers_visitor()
            || !self.is_room_member(&session, owner)
        {
            return Err(unavailable());
        }
        let prompt = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent.id())
            .ok_or_else(unavailable)?;
        if !matches!(
            prompt.status(),
            PromptStatus::Running | PromptStatus::Dispatching
        ) || prompt.prompt_origin() != PromptOrigin::Chariox
            || !prompt
                .source_user_id()
                .is_some_and(|user| self.same_owner(owner, user))
            || prompt.a_guest_wrote()
            || self.owned.calls.is_call_turn(prompt.id())
        {
            return Err(unavailable());
        }
        if request.trim().is_empty() || prompt.prompt() != request {
            return Err(app_error(
                "Pass the owner's current App request exactly as written.",
            ));
        }

        // The title can change and two people can ask for identical Apps.
        // Neither the title nor the person's words belong in a file name.
        let project_id = |turn: &str| {
            let key = serde_json::to_vec(&(owner, session.id(), turn)).map_err(app_error)?;
            Ok::<_, DaemonError>(format!("{PRIVATE_APP_PREFIX}{:x}", Sha256::digest(key)))
        };
        let new_id = project_id(prompt.id())?;
        let id = edit.unwrap_or(&new_id);
        // Look up the generation once, before compiling, and fence the update on it.
        let update = crate::runtime::app_install_control::dev_push::build_target(
            self.durable_state_store(),
            owner,
            id,
            None,
        )
        .map_err(|_| app_error("Check the installed App and try again."))?;
        if id != new_id {
            let personal = id.strip_prefix(PRIVATE_APP_PREFIX).is_some_and(|suffix| {
                suffix.len() == 64 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
            });
            if !personal || (update.is_none() && matches!(action, ProjectAction::Create)) {
                return Err(app_error("Choose one of your own installed Apps to edit."));
            }
            if update.is_none() {
                // Release in the builder's pane starts a new owner turn. Only
                // the immediately preceding project may lack an installation.
                // Its identity comes from this agent's history, never a path
                // supplied by the caller. Consent stays with the current turn.
                let turns = self
                    .owned
                    .operational_history_store
                    .load_latest_chariox_owned_user_prompt_events(
                        session.id(),
                        agent.id(),
                        None,
                        2,
                    )?;
                let previous = turns
                    .iter()
                    .rev()
                    .find(|event| event.prompt_id.as_deref() != Some(prompt.id()))
                    .and_then(|event| event.prompt_id.as_deref());
                if previous.map(project_id).transpose()?.as_deref() != Some(id) {
                    return Err(app_error("Choose the App you just prepared in this Room."));
                }
            }
        }
        // A running provider already has its selected workspace. Its view of
        // the kernel database directory is intentionally empty and read-only.
        let workspace = run
            .working_directory()
            .filter(|path| path.is_absolute() && path.is_dir())
            .ok_or_else(|| app_error("Open a working folder for this App and retry."))?;
        let root = workspace.join(".chariox-apps");
        let directory = root.join(id);
        if (update.is_some() || id != new_id)
            && !directory
                .symlink_metadata()
                .is_ok_and(|entry| entry.is_dir())
        {
            return Err(app_error(
                "Open the folder where you built this App and retry.",
            ));
        }
        Ok(Project {
            id: id.into(),
            update,
            directory,
            agent,
            turn_id: prompt.id().to_owned(),
        })
    }
}

macro_rules! template {
    ($file:literal) => {
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../packages/app-sdk-js/template/",
            $file
        ))
    };
}

// Describe the shipped starter even on retry. The working copy may already
// contain edits that are incomplete or belong to a different tool set.
const STARTER_TOOLS: &str = template!("bundle/schemas/tools.json");

#[derive(serde::Deserialize)]
struct StarterTools {
    tools: Vec<serde_json::Value>,
}

fn create_source(root: &Path, directory: &Path, id: &str, name: String) -> Result<(), DaemonError> {
    let mut manifest: ManifestV2 =
        serde_json::from_str(template!("app.json")).map_err(app_error)?;
    manifest.display_name = Some(name);
    manifest.app_id = id.to_owned();
    manifest.validate(&Limits::default()).map_err(app_error)?;
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(root)
        .map_err(app_error)?;
    if !root.symlink_metadata().map_err(app_error)?.is_dir() {
        return Err(app_error(
            "Restore the private App projects directory and retry.",
        ));
    }
    if !directory.try_exists().map_err(app_error)? {
        // Publish the whole template in one rename. A concurrent retry may
        // finish first, in which case its project is already the working copy.
        let staging = tempfile::tempdir_in(root).map_err(app_error)?;
        let path = staging.path();
        fs::create_dir_all(path.join("bundle/ui")).map_err(app_error)?;
        fs::create_dir_all(path.join("bundle/schemas")).map_err(app_error)?;
        for (file, contents) in [
            ("LICENSE", template!("LICENSE")),
            ("AGENTS.md", crate::runtime::metaagent_guides::APP_GUIDE),
            ("app.ts", template!("app.ts")),
            ("bundle/schemas/tools.json", STARTER_TOOLS),
            ("bundle/ui/view.js", template!("view.js")),
            ("bundle/ui/view.css", template!("view.css")),
            ("bundle/ui/icon.svg", template!("bundle/ui/icon.svg")),
        ] {
            fs::write(path.join(file), contents).map_err(app_error)?;
        }
        let bytes = serde_json::to_vec_pretty(&manifest).map_err(app_error)?;
        fs::write(path.join("app.json"), bytes).map_err(app_error)?;
        if let Err(error) = fs::rename(path, directory) {
            if error.kind() != std::io::ErrorKind::DirectoryNotEmpty
                && error.kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(app_error(error));
            }
        }
    }
    if !directory.symlink_metadata().map_err(app_error)?.is_dir() {
        return Err(app_error(
            "Restore the private App project directory and retry.",
        ));
    }
    let file = directory.join("app.json");
    let metadata = file.symlink_metadata().map_err(app_error)?;
    if !metadata.is_file() || metadata.len() > Limits::default().max_metadata_bytes as u64 {
        return Err(app_error("Restore the project's app.json file and retry."));
    }
    let current: ManifestV2 =
        serde_json::from_slice(&fs::read(file).map_err(app_error)?).map_err(app_error)?;
    if current.app_id != id {
        return Err(app_error("Restore the project's original appId and retry."));
    }
    Ok(())
}
