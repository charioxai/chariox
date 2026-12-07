//! MP-08 / MP-11, A01: one durable intent/receipt format at creation boundaries.
use crate::{agent::AgentInstance, durable_state::DurableKernelStateStore, error::DaemonError};

pub(crate) fn register(
    store: &DurableKernelStateStore,
    actor: &AgentInstance,
    run: Option<&str>,
    prompt: Option<&str>,
    kind: &str,
    resource: Option<&str>,
) -> Result<String, DaemonError> {
    let id = format!("obligation-{:032x}", rand::random::<u128>());
    let prompt = prompt.ok_or_else(no_kernel_turn)?;
    store.agent_lifecycle(
        crate::durable_state::agent_lifecycle::Operation::RegisterObligation {
            owner: actor.owner_user_id().into(),
            room: actor.session_id().into(),
            agent: actor.id().into(),
            prompt: prompt.into(),
            run: run.map(str::to_owned),
            id: id.clone(),
            kind: kind.into(),
            resource: resource.map(str::to_owned),
            now: crate::session::unix_epoch_ms(),
        },
    )?;
    Ok(id)
}

/// Work a command starts belongs to the kernel turn that ran it. A turn the provider started
/// itself has none, so the refusal names the turn that has one.
pub(crate) fn no_kernel_turn() -> DaemonError {
    crate::durable_state::agent_lifecycle::error(
        "No Chariox turn of this agent is running, so the kernel cannot follow what this command \
         starts. A turn the provider started itself (after a background command ended or a \
         context handoff) is not a Chariox turn. Run the command again in your next Chariox \
         turn: a message, a wake or an event starts one.",
    )
}

pub(crate) fn receipt(
    store: &DurableKernelStateStore,
    id: Option<&str>,
    accepted: bool,
    resource: Option<&str>,
) -> Result<(), DaemonError> {
    if let Some(id) = id {
        store
            .agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::DispatchReceipt {
                    id: id.into(),
                    accepted,
                    resource: resource.map(str::to_owned),
                },
            )
            .map_err(|error| dispatch_error(Some(id), Some(accepted), resource, error))?;
    }
    Ok(())
}

/// Records that `spawned` took up its parent's delegate obligation `id`. The owner may move the
/// published agent before this receipt names it; that move's release then found no claim to end,
/// and the receipt ends the claim itself, in its own transaction.
pub(crate) fn spawn_receipt(
    store: &DurableKernelStateStore,
    id: Option<&str>,
    spawned: &AgentInstance,
) -> Result<(), DaemonError> {
    let (Some(obligation), Some(parent)) = (id, spawned.parent_agent_id()) else {
        return receipt(store, id, true, Some(spawned.id()));
    };
    store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::SpawnReceipt {
                parent: parent.into(),
                delegate: spawned.id().into(),
                obligation: obligation.into(),
            },
        )
        .map_err(|error| dispatch_error(id, Some(true), Some(spawned.id()), error))?;
    Ok(())
}

/// After effects, preserve their identity even if persistence/projection fails.
/// Unknown acceptance must never be classified as a proven rejection.
pub(crate) fn dispatch_error(
    id: Option<&str>,
    accepted: Option<bool>,
    resource: Option<&str>,
    error: DaemonError,
) -> DaemonError {
    let Some(id) = id else {
        return error;
    }; // Legacy callers retain their error contract.
    DaemonError::LocalTransport {
        operation: "room_dispatch",
        message: format!("{} dispatch for obligation `{id}`, resource `{}`; persistence/dispatch failed: {error}; inspect the resource before retrying",
            match accepted {Some(true) => "accepted", Some(false) => "rejected", None => "uncertain"}, resource.unwrap_or("none")),
    }
}

pub(crate) fn reject_if_failed<T>(
    store: &DurableKernelStateStore,
    id: Option<&str>,
    result: Result<T, DaemonError>,
) -> Result<T, DaemonError> {
    match result {
        Ok(value) => Ok(value),
        Err(error) => {
            receipt(store, id, false, None)?;
            Err(error)
        }
    }
}
