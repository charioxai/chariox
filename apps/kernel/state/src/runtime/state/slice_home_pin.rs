//! The home a slice is provisioned to. A slice has no Cloud profile, so the same-owner channel
//! stays closed to it; the provisioner-owned home pin (kernel id and key) and the home's own slice
//! records stand in for the owner check on the machine files between the two.
use super::*;
use chariox_relay::protocol::RelayCallerIdentity;

pub struct ManagedSliceRelayIdentity {
    pub slice_id: String,
    pub relay_subject: String,
    pub owner_kernel_id: String,
    pub owner_machine_id: String,
}

pub fn managed_slice_relay_identity_from_environment(
    config: &crate::config::DaemonConfig,
) -> Option<ManagedSliceRelayIdentity> {
    managed_slice_relay_identity_for_config(
        config,
        std::env::var("CHARIOX_SLICE_ID").ok()?,
        std::env::var("CHARIOX_SLICE_OWNER_KERNEL_ID").ok()?,
        std::env::var("CHARIOX_SLICE_OWNER_MACHINE_ID").ok()?,
    )
}

pub fn managed_slice_relay_identity_for_config(
    config: &crate::config::DaemonConfig,
    slice_id: String,
    owner_kernel_id: String,
    owner_machine_id: String,
) -> Option<ManagedSliceRelayIdentity> {
    if slice_id.trim().is_empty()
        || owner_kernel_id.trim().is_empty()
        || owner_machine_id.trim().is_empty()
        || config.host_machine_id != owner_machine_id
        || !crate::slice::machine_scoped_slice_worker_ref(&config.daemon_id, &owner_machine_id)
    {
        return None;
    }
    Some(ManagedSliceRelayIdentity {
        slice_id,
        relay_subject: config.daemon_id.clone(),
        owner_kernel_id,
        owner_machine_id,
    })
}

pub struct ProvisionedHome {
    pub kernel_id: String,
    pub public_key: String,
}

/// The pinned home of a managed slice, from its provisioned owner key and the owner identity it
/// was started with or its Room binding. When both exist they must agree.
pub fn provisioned_slice_home(
    config: &crate::config::DaemonConfig,
    identity: Option<&ManagedSliceRelayIdentity>,
) -> Option<ProvisionedHome> {
    let public_key = config.managed_slice_relay_owner_public_key.as_ref()?;
    let binding = config.room_environment_worker_binding.as_ref();
    let kernel_id = match (identity, binding) {
        (Some(identity), Some(binding))
            if identity.owner_kernel_id == binding.home_kernel_id
                && binding.home_public_key == *public_key =>
        {
            &identity.owner_kernel_id
        }
        (Some(identity), None) => &identity.owner_kernel_id,
        (None, Some(binding)) if binding.home_public_key == *public_key => &binding.home_kernel_id,
        _ => return None,
    };
    Some(ProvisionedHome {
        kernel_id: kernel_id.clone(),
        public_key: public_key.clone(),
    })
}

impl KernelRuntimeState {
    /// The home this kernel is provisioned to, when it is a managed slice.
    pub fn slice_home(&self) -> Option<ProvisionedHome> {
        let config = self.owned.config_projection.snapshot();
        let identity = managed_slice_relay_identity_from_environment(&config);
        provisioned_slice_home(&config, identity.as_ref())
    }

    /// The owner of a request for the files of this machine. A slice serves only its pinned home.
    /// A home serves a kernel of its own Cloud owner and the slices it provisioned.
    pub fn machine_file_peer_user_id(
        &self,
        identity: &RelayCallerIdentity,
        sender: &str,
        requester_public_key: &str,
    ) -> Option<String> {
        if let Some(home) = self.slice_home() {
            return (home.kernel_id == sender && home.public_key == requester_public_key)
                .then(|| identity.user_id.clone())
                .flatten();
        }
        if self.is_own_startup_file_probe(sender, requester_public_key) {
            return self.authenticated_owner_of(identity);
        }
        self.same_owner_peer_user_id(identity)
            .or_else(|| self.provisioned_slice_user_id(identity, sender))
    }

    /// A leased worker is no home kernel, so no kernel of the same owner reads its files. The
    /// worker's own managed startup check does: it reads a probe file of this machine through
    /// the relay, from this kernel's own id and key.
    pub fn is_own_startup_file_probe(&self, sender: &str, requester_public_key: &str) -> bool {
        let config = self.owned.config_projection.snapshot();
        config.kernel_runtime_role == crate::config::KernelRuntimeRole::RemoteLeaseWorker
            && sender == config.daemon_id
            && requester_public_key == config.relay_public_key
    }

    pub fn provisioned_slice_user_id(
        &self,
        identity: &RelayCallerIdentity,
        sender: &str,
    ) -> Option<String> {
        self.ensure_notification_home_role().ok()?;
        let config = self.owned.config_projection.snapshot();
        let profile = crate::runtime::cloud_relay_control::active_cloud_profile(&config)?;
        if identity.realm_id != profile.realm_id {
            return None;
        }
        let slice = self
            .owned
            .slice_store
            .resolve_by_worker_kernel_ref(sender)?;
        (slice.owner_kernel_id == config.daemon_id).then(|| profile.user_id.clone())
    }
}
