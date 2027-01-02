//! A job reaches its kernel with the same identity as whoever started it.
use std::collections::BTreeMap;

use hmac::{Hmac, Mac};
use sha2::Sha256;
use zeroize::Zeroizing;

use super::*;
use crate::room_exec::LaunchIntent;

pub const JOB_PREFIX: &str = "chx_job_";
const JOB_LABEL: &[u8] = b"chariox-job-cli-v1\0";

pub fn job_authenticator(key: &[u8], job: &LaunchIntent) -> Option<Hmac<Sha256>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).ok()?;
    for component in [
        JOB_LABEL,
        job.exec_id.as_bytes(),
        b"\0",
        job.session_id.as_bytes(),
    ] {
        mac.update(component);
    }
    Some(mac)
}

/// The credential of a job no agent run of this kernel stands behind: a job another
/// kernel placed here. It is signed with this kernel's own key, so nothing about it
/// crosses kernels, and names the exec, which this kernel checks is still running.
pub fn token_for_job(key: &[u8], job: &LaunchIntent) -> Option<String> {
    let signature = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(job_authenticator(key, job)?.finalize().into_bytes());
    Some(format!("{JOB_PREFIX}{}.{signature}", job.exec_id))
}

/// This kernel's own key for job credentials, in its private state. It outlives a
/// hot reload, so a job that keeps running across one keeps its credential.
const JOB_CLI_KEY_FILE: &str = "job-cli-key";

const JOB_MARKER_ENV: &str = "CHARIOX_KERNEL_JOB";

impl KernelRuntimeState {
    /// The kernel endpoint and credential a job's process gets. A job an agent
    /// started uses a credential of the run that started it, which names the job too. It stops
    /// working when that run ends, exactly like the agent's shell; a job that starts after
    /// that run ended gets none, even while the agent has a newer run. A job no agent
    /// of this kernel started (another kernel placed it here) gets a credential of its
    /// own exec, valid while the exec runs and only in its Room.
    pub fn job_kernel_access(
        &self,
        intent: &crate::room_exec::LaunchIntent,
    ) -> BTreeMap<String, String> {
        // Marks the job, so its CLI says it has no credential instead of "start the kernel".
        let mut environment = BTreeMap::from([(JOB_MARKER_ENV.to_string(), "1".to_string())]);
        match intent.acting_agent.as_deref() {
            Some(agent) => {
                let started_by = intent
                    .agent_run_id
                    .as_deref()
                    .and_then(|run_id| self.owned.provider_store.get_run(run_id).ok())
                    .filter(|run| {
                        run.state() != crate::provider::ProviderRunState::Ended
                            && run.session_id() == intent.session_id
                            && run.agent_instance_id() == Some(agent)
                    });
                if let Some(run) = started_by {
                    // A job that does not say whose words started it acts as the run itself does.
                    let work = intent.for_a_guest.map(|_| intent.exec_id.as_str());
                    run.add_agent_cli_credential(&mut environment, work);
                    if work.is_none() {
                        self.count_work_of_unknown_start();
                    }
                    // Like the agent's shell, the job also reaches the local access socket,
                    // which `chariox access` uses.
                    if environment.contains_key("CHARIOX_AGENT_CLI_TOKEN") {
                        let socket = self.owned.config_projection.snapshot().local_socket_path;
                        environment.insert(
                            crate::room_exec::LOCAL_ACCESS_SOCKET_ENV.into(),
                            socket.display().to_string(),
                        );
                    }
                }
            }
            None => {
                if let Some(token) = self
                    .job_cli_key()
                    .and_then(|key| token_for_job(&key, intent))
                {
                    let endpoint = self.owned.config_projection.snapshot().agent_cli_endpoint();
                    environment.insert("CHARIOX_KERNEL_URL".into(), endpoint);
                    environment.insert("CHARIOX_AGENT_CLI_TOKEN".into(), token);
                    crate::provider::put_chariox_command_on_path(&mut environment);
                }
            }
        }
        environment
    }

    /// Jobs and watched processes from before the kernel recorded whose words start them, or from
    /// an older home kernel, act on the words the agent has now. The line stops when none of them
    /// runs any more.
    pub fn count_work_of_unknown_start(&self) {
        let jobs = self.owned.room_execs.running_jobs_of_unknown_start();
        let processes = self.watched_processes_of_unknown_start();
        if jobs + processes > 0 {
            crate::logging::info_with_fields(
                "jobs.start_unknown",
                "Running jobs or watched processes do not say whose words started them",
                serde_json::json!({ "jobs": jobs, "processes": processes }),
            );
        }
    }

    pub fn watched_processes_of_unknown_start(&self) -> usize {
        let running = self.owned.agent_wakes.processes.ids();
        running
            .iter()
            .filter_map(|id| self.wake_of_work_here(id).ok().flatten())
            .filter(|wake| !wake.detail["for_a_guest"].is_boolean())
            .count()
    }

    /// A job whose process this kernel started and has not seen end.
    pub fn running_job(&self, exec_id: &str) -> Option<crate::room_exec::LaunchIntent> {
        self.owned.room_execs.running_job(exec_id)
    }

    /// The agent the CLI of a job no agent started speaks as: the first agent of the
    /// job's Room, the one a placed job's Room is made with. The Room fences that keep
    /// an agent's CLI in its Room then keep the job's there too.
    pub fn job_room_agent(&self, session_id: &str) -> Option<String> {
        self.owned
            .agent_store
            .get_session_agents(session_id)
            .into_iter()
            .filter(|agent| agent.parent_agent_id().is_none())
            .min_by_key(|agent| (agent.created_at_ms(), agent.id().to_string()))
            .map(|agent| agent.id().to_string())
    }

    /// The key, created at first use. Creation is serialized so two jobs starting at
    /// once never sign with keys of which only one is kept.
    pub fn job_cli_key(&self) -> Option<Zeroizing<Vec<u8>>> {
        static CREATING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let path = self
            .owned
            .config_projection
            .snapshot()
            .private_runtime_state_root()
            .join(JOB_CLI_KEY_FILE);
        let _creating = CREATING.lock().ok()?;
        match std::fs::read(&path) {
            Ok(key) if !key.is_empty() => Some(Zeroizing::new(key)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut key = Zeroizing::new(vec![0_u8; 32]);
                rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut key);
                crate::config::write_private_file(&path, &key).ok()?;
                Some(key)
            }
            _ => None,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl KernelRuntimeState {
    pub fn room_execs(&self) -> &crate::room_exec::RoomExecService {
        &self.owned.room_execs
    }
}
