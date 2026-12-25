//! Internal authority retained from the encrypted, verified peer transport.
//! Never serialize this alongside caller-supplied invocation contexts.
use crate::error::DaemonError;

#[derive(Clone, Debug)]
pub struct RelayPeerAuthority {
    pub kernel_id: String,
    pub public_key: String,
    pub sender_bound: bool,
    /// The peer kernel's relay identity is this kernel's own Cloud owner, in the same realm
    /// (row 405: only such a worker forwards with the owner's authority).
    pub owners_kernel: bool,
}

impl RelayPeerAuthority {
    pub fn authorize_worker(&self, worker_id: &str) -> Result<(), DaemonError> {
        let pins = crate::config::DaemonConfig::relay_peer_public_key_entries();
        let key_matches = match pins.get(worker_id) {
            Some(expected) => expected == &self.public_key,
            None => self.sender_bound,
        };
        if self.kernel_id != worker_id || !key_matches {
            return Err(DaemonError::RelayTransport {
                operation: "authorize forwarded peer",
                code: "unauthorized".into(),
                message: "authenticated peer does not match the current remote worker".into(),
                retryable: false,
            });
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct RemoteProjectionAuthority {
    pub peer: RelayPeerAuthority,
    pub expected_binding: Option<crate::agent::RemoteAgentBinding>,
    pub expected_prompt_id: Option<String>,
    /// The worker run of a held background task: its projection is admitted with no active prompt.
    pub held_provider_run_id: Option<String>,
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_peer_authority(worker_id: &str) -> RelayPeerAuthority {
    let public_key = crate::config::DaemonConfig::relay_peer_public_key_entries()
        .remove(worker_id)
        .unwrap_or_else(|| crate::config::DaemonConfig::for_tests().relay_public_key);
    RelayPeerAuthority {
        kernel_id: worker_id.into(),
        public_key,
        sender_bound: true,
        owners_kernel: true,
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_projection_authority(worker_id: &str) -> RemoteProjectionAuthority {
    RemoteProjectionAuthority {
        peer: test_peer_authority(worker_id),
        expected_binding: None,
        expected_prompt_id: None,
        held_provider_run_id: None,
    }
}
