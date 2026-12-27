//! MP-08 / MP-09 / MP-10 / MP-11: observations and their cursor commit together.
use super::*;

pub fn record(
    tx: &Transaction<'_>,
    id: &str,
    kernel: &str,
    online: bool,
    reason: String,
) -> Result<(), DaemonError> {
    let Some(mut part) = read(tx, id)? else {
        return Ok(());
    };
    // An in-flight observation may finish after a target was removed or its
    // grant ended. Only its still-followed home inbox may receive it.
    if !part.home || part.ended.is_some() || !part.targets.iter().any(|t| t.kernel == kernel) {
        return Ok(());
    }
    let previous = part.kernel_health.insert(kernel.into(), online);
    if previous == Some(online) {
        return Ok(());
    }
    if previous.is_some() || !online {
        let event = OutsideEvent {
            cursor: 0,
            kernel: kernel.into(),
            machine: String::new(),
            session_id: String::new(),
            agent_id: None,
            value: OutsideEventValue::KernelHealth { online, reason },
            summary: if online {
                "kernel online"
            } else {
                "kernel offline"
            }
            .into(),
            at_ms: outside_now_ms()?,
            refs: Default::default(),
        };
        append(
            tx,
            &mut part,
            &format!("health-{:032x}", rand::random::<u128>()),
            &event,
        )?;
        bound(tx, &mut part, inbox_limit()?)?;
    }
    put(tx, &part)
}

/// Retire only this kernel's part. An ended grant has no reader left, but
/// the cleanup it owes must still stop keeping its inbox alive.
pub(super) fn gone(tx: &Transaction<'_>, id: &str, kernel: &str) -> Result<(), DaemonError> {
    let Some(mut part) = read(tx, id)? else {
        return Ok(());
    };
    if !part.home {
        return Ok(());
    }
    part.cleanup_targets.retain(|t| t.kernel != kernel);
    if part.targets.iter().any(|t| t.kernel == kernel) {
        let event = OutsideEvent {
            cursor: 0,
            kernel: kernel.into(),
            machine: String::new(),
            session_id: String::new(),
            agent_id: None,
            value: OutsideEventValue::KernelHealth {
                online: false,
                reason: "kernel_unpaired".into(),
            },
            summary: "This kernel is no longer linked to your account.".into(),
            at_ms: outside_now_ms()?,
            refs: Default::default(),
        };
        append(
            tx,
            &mut part,
            &format!("unlinked-{:032x}", rand::random::<u128>()),
            &event,
        )?;
        part.targets.retain(|t| t.kernel != kernel);
        prune_target_state(&mut part)?;
        bound(tx, &mut part, inbox_limit()?)?;
    }
    part.remote_cursors.remove(kernel);
    part.remote_acks.remove(kernel);
    put(tx, &part)
}
