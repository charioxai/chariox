// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::error::DaemonError;
use crate::provider::{ProviderNativeInteractionBridge, RuntimeProviderRun};
use crate::session::RuntimeInteraction;

#[derive(Clone)]
pub struct StartupTrustBridge {
    interactions: std::sync::Arc<std::sync::Mutex<Vec<RuntimeInteraction>>>,
    resolution: std::sync::Arc<(
        std::sync::Mutex<Option<crate::provider::ProviderNativeInteractionResolution>>,
        std::sync::Condvar,
    )>,
}

impl Default for StartupTrustBridge {
    fn default() -> Self {
        Self {
            interactions: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            resolution: std::sync::Arc::new((
                std::sync::Mutex::new(None),
                std::sync::Condvar::new(),
            )),
        }
    }
}

impl StartupTrustBridge {
    pub fn wait_for_interaction(&self) -> RuntimeInteraction {
        self.wait_for_interaction_with_pump(|| {})
    }

    pub fn wait_for_interaction_with_pump(&self, mut pump: impl FnMut()) -> RuntimeInteraction {
        for _ in 0..500 {
            pump();
            if let Some(interaction) = self
                .interactions
                .lock()
                .expect("startup trust interactions should not be poisoned")
                .first()
                .cloned()
            {
                return interaction;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("workspace trust interaction was not projected");
    }

    pub fn resolve(&self, choice_id: &str, reply: &str) {
        let (lock, wake) = &*self.resolution;
        *lock
            .lock()
            .expect("startup trust resolution should not be poisoned") =
            Some(crate::provider::ProviderNativeInteractionResolution {
                status: "answered".to_string(),
                choice_id: Some(choice_id.to_string()),
                reply: Some(reply.to_string()),
                withdrawn: false,
                files: Vec::new(),
                site_login: false,
            });
        wake.notify_all();
    }

    pub fn resolve_default_no(&self) {
        let (lock, wake) = &*self.resolution;
        *lock
            .lock()
            .expect("startup trust resolution should not be poisoned") =
            Some(crate::provider::ProviderNativeInteractionResolution {
                status: "timed_out".to_string(),
                choice_id: Some("deny".to_string()),
                reply: Some("deny".to_string()),
                withdrawn: false,
                files: Vec::new(),
                site_login: false,
            });
        wake.notify_all();
    }

    pub fn resolve_withdrawn(&self) {
        let (lock, wake) = &*self.resolution;
        *lock
            .lock()
            .expect("startup trust resolution should not be poisoned") =
            Some(crate::provider::ProviderNativeInteractionResolution {
                status: "timed_out".to_string(),
                choice_id: None,
                reply: None,
                withdrawn: true,
                files: Vec::new(),
                site_login: false,
            });
        wake.notify_all();
    }
}

impl ProviderNativeInteractionBridge for StartupTrustBridge {
    fn request_blocking(
        &self,
        _session_id: &str,
        interaction: RuntimeInteraction,
    ) -> Result<crate::provider::ProviderNativeInteractionResolution, DaemonError> {
        self.interactions
            .lock()
            .expect("startup trust interactions should not be poisoned")
            .push(interaction);
        let (lock, wake) = &*self.resolution;
        let mut resolution = lock
            .lock()
            .expect("startup trust resolution should not be poisoned");
        while resolution.is_none() {
            resolution = wake
                .wait(resolution)
                .expect("startup trust resolution wait should not be poisoned");
        }
        Ok(resolution
            .take()
            .expect("startup trust resolution should be available"))
    }
}

pub fn startup_readiness_run(
    session_id: &str,
    agent_id: &str,
    provider_run_id: &str,
    context_file: &std::path::Path,
    events_file: &std::path::Path,
    pty_command: String,
) -> RuntimeProviderRun {
    let request = crate::provider::LaunchProviderRequest::new(
        session_id,
        "claude",
        "claude-headless",
        "default",
        "claude-opus",
    )
    .with_agent_id(agent_id)
    .with_client_interface(crate::provider::ProviderClientInterface::NativeTui);
    RuntimeProviderRun::new(
        provider_run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: format!("{provider_run_id}-process"),
            pty_target: Some(provider_run_id.to_string()),
            pty_program: Some("/bin/sh".to_string()),
            pty_args: vec!["-lc".to_string(), pty_command],
            pty_env: std::collections::BTreeMap::from([
                (
                    "CHARIOX_CLAUDE_NATIVE_CONTEXT".to_string(),
                    context_file.display().to_string(),
                ),
                (
                    "CHARIOX_CLAUDE_NATIVE_EVENTS".to_string(),
                    events_file.display().to_string(),
                ),
            ]),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    )
}
