//! Conditions of the kernel's own machine that only the person can end (a battery that runs low,
//! a SIM that waits for its PIN, calls that stopped ringing, a web too old to connect it) are
//! Inbox notices for as long as they last: raised when the condition begins, removed when it
//! ends. Their words are the registered copy of the notice card, as for the machine events of
//! the connected service.
use super::*;
use crate::device::DeviceCondition;
use crate::durable_state::DEVICE_NOTICE_PREFIX;

/// The name a condition's card and its registered wording go by.
fn key(condition: DeviceCondition) -> &'static str {
    match condition {
        DeviceCondition::BatteryLow => "battery_low",
        DeviceCondition::SimPinRequired => "sim_pin_required",
        DeviceCondition::IncomingCallsFailed => "incoming_calls_failed",
        DeviceCondition::WebOlder => "web_older",
    }
}

/// One card per condition: a restart finds the card it raised before.
fn card_id(condition: DeviceCondition) -> String {
    format!("{DEVICE_NOTICE_PREFIX}{}", key(condition))
}

fn sentence(condition: DeviceCondition) -> Option<(String, String)> {
    let worded = |part: &str| {
        crate::session::runtime_card_copy(
            cloud_machine::CARD_TYPE,
            &format!("device_{}_{part}", key(condition)),
        )
        .map(str::to_owned)
    };
    let (Some(title), Some(body)) = (worded("title"), worded("body")) else {
        crate::logging::error_with_fields(
            "daemon.person_inbox",
            "card refused: unregistered wording",
            serde_json::json!({"card_type": cloud_machine::CARD_TYPE, "key": key(condition)}),
        );
        return None;
    };
    Some((title, body))
}

impl KernelRuntimeState {
    /// Brings the owner's Inbox to what the machine says of `condition`. A card that stays in
    /// the Inbox is never raised again, even if the person dismissed it.
    pub(crate) fn reconcile_device_notice(
        &self,
        condition: DeviceCondition,
        holds: bool,
    ) -> Result<(), DaemonError> {
        let owner = self.provider_account_authority_owner_user_id(&self.kernel_owner_user_id());
        let now = unix_epoch_ms();
        let store = self.durable_state_store();
        let card_id = card_id(condition);
        let raised = store
            .person_inbox_all_notices(&owner, now)?
            .iter()
            .any(|notice| notice.card_id == card_id);
        if raised == holds {
            return Ok(());
        }
        if holds {
            let Some((title, body)) = sentence(condition) else {
                return Ok(());
            };
            store.replace_person_notice(StoredNotice {
                agent_id: card_id.clone(),
                card_id,
                owner_user_id: owner,
                session_id: String::new(),
                title,
                body: Some(body),
                link: None,
                priority: PersonInboxPriority::High,
                created_at_ms: now,
                read: false,
                seen_at_ms: None,
                folded: 0,
            })?;
        } else {
            store.remove_person_notice(&owner, &card_id)?;
        }
        self.record_person_inbox_change();
        Ok(())
    }
}
