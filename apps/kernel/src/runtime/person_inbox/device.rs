//! Conditions of the kernel's own machine that only the person can end (a battery that runs low,
//! a SIM that waits for its PIN, calls that stopped ringing, a web too old to connect it) are
//! Inbox notices for as long as they last: raised when the condition begins, removed when it
//! ends. Their words are the registered copy of the notice card, as for the machine events of
//! the connected service.
use super::*;
use crate::device::DeviceCondition;
#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
use crate::device::{BatteryQuestion, RecoveredCallLoss};
use crate::durable_state::DEVICE_NOTICE_PREFIX;
#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
use crate::local::PersonInboxNoticeAction;
#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
use chrono::{Local, TimeZone as _};

/// The name a condition's card and its registered wording go by.
fn key(condition: DeviceCondition) -> &'static str {
    match condition {
        #[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
        DeviceCondition::BatteryLow => "battery_low",
        #[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
        DeviceCondition::SimPinRequired => "sim_pin_required",
        #[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
        DeviceCondition::IncomingCallsFailed => "incoming_calls_failed",
        DeviceCondition::WebOlder => "web_older",
    }
}

/// The question whether to turn battery saving on.
#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
const BATTERY_QUESTION: &str = "battery_saving_question";

/// One card per condition: a restart finds the card it raised before.
fn card_id(key: &str) -> String {
    format!("{DEVICE_NOTICE_PREFIX}{key}")
}

fn worded(key: &str, part: &str) -> Option<String> {
    let copy = crate::session::runtime_card_copy(
        cloud_machine::CARD_TYPE,
        &format!("device_{key}_{part}"),
    );
    if copy.is_none() {
        crate::logging::error_with_fields(
            "daemon.person_inbox",
            "card refused: unregistered wording",
            serde_json::json!({"card_type": cloud_machine::CARD_TYPE, "key": key}),
        );
    }
    copy.map(str::to_owned)
}

/// The title and the body of a card.
fn card(key: &str) -> Option<(String, String)> {
    Some((worded(key, "title")?, worded(key, "body")?))
}

/// What the question's card offers on the machine `kernel_id` itself.
#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
pub(super) fn action(notice: &StoredNotice, kernel_id: &str) -> Option<PersonInboxNoticeAction> {
    if !notice.is_device() || notice.card_id != card_id(BATTERY_QUESTION) {
        return None;
    }
    Some(PersonInboxNoticeAction::TurnOnBatterySaving {
        kernel_id: kernel_id.to_owned(),
        label: worded(BATTERY_QUESTION, "turn_on")?,
        dismiss_label: worded(BATTERY_QUESTION, "not_now")?,
    })
}

/// Plain sentence for a recovered lost-call episode using the registered copy templates.
#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
pub(crate) fn format_recovered_calls_sentence(
    count: u32,
    from_hm: &str,
    until_hm: &str,
) -> Option<String> {
    if count <= 1 {
        Some(worded("incoming_calls_recovered", "one")?.replace("{at}", from_hm))
    } else if from_hm == until_hm {
        Some(worded("incoming_calls_recovered", "many_same_minute")?.replace("{at}", from_hm))
    } else {
        Some(
            worded("incoming_calls_recovered", "many")?
                .replace("{from}", from_hm)
                .replace("{until}", until_hm),
        )
    }
}

#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
fn local_hh_mm(epoch_secs: u64) -> Option<String> {
    let secs = i64::try_from(epoch_secs).ok()?;
    let dt = Local.timestamp_opt(secs, 0).single()?;
    Some(dt.format("%H:%M").to_string())
}

impl KernelRuntimeState {
    /// Posts one plain Notifications entry for a lost-call episode the pack has already repaired.
    /// Uses a non-condition `card_id` (`device-recovered:calls:<id>`) and `record_person_notice`
    /// so it appears once, is never re-raised or un-dismissed on restart, and closes itself under
    /// normal retention.
    #[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
    pub(crate) fn record_recovered_calls_notice(
        &self,
        recovered: &RecoveredCallLoss,
    ) -> Result<(), DaemonError> {
        let (Some(from_hm), Some(until_hm)) = (
            local_hh_mm(recovered.from_at),
            local_hh_mm(recovered.until_at),
        ) else {
            return Ok(());
        };
        let Some(title) = format_recovered_calls_sentence(recovered.count, &from_hm, &until_hm)
        else {
            return Ok(());
        };
        let owner = self.device_notice_owner();
        let now = unix_epoch_ms();
        let store = self.durable_state_store();
        let card_id = format!("device-recovered:calls:{}", recovered.id);
        let already = store
            .person_inbox_all_notices(&owner, now)?
            .iter()
            .any(|notice| notice.card_id == card_id);
        if already {
            return Ok(());
        }
        store.record_person_notice(StoredNotice {
            agent_id: format!("{DEVICE_NOTICE_PREFIX}incoming_calls_recovered"),
            card_id,
            owner_user_id: owner,
            session_id: String::new(),
            title,
            body: None,
            link: None,
            priority: PersonInboxPriority::Normal,
            created_at_ms: now,
            read: false,
            seen_at_ms: None,
            folded: 0,
        })?;
        self.record_person_inbox_change();
        Ok(())
    }

    /// Brings the owner's Inbox to what the machine says of `condition`. A card that stays in
    /// the Inbox is never raised again, even if the person dismissed it.
    pub(crate) fn reconcile_device_notice(
        &self,
        condition: DeviceCondition,
        holds: bool,
    ) -> Result<(), DaemonError> {
        // The question already says that the battery is low: one card at a time.
        #[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
        let asks = condition == DeviceCondition::BatteryLow
            && holds
            && self.reconcile_battery_question()?;
        #[cfg(not(any(all(target_os = "linux", not(chariox_device_unsupported)), test)))]
        let asks = false;
        let card = holds.then(|| card(key(condition))).flatten();
        if holds && card.is_none() {
            return Ok(());
        }
        if self.reconcile_device_card(key(condition), card, asks)? {
            self.record_person_inbox_change();
        }
        Ok(())
    }

    /// Brings the question about battery saving to what the machine says, and answers whether
    /// the person has it in front of them.
    #[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
    pub(crate) fn reconcile_battery_question(&self) -> Result<bool, DaemonError> {
        let question = match *self.device_services().battery_question().borrow() {
            None => return Ok(false),
            Some(BatteryQuestion::No) => None,
            Some(BatteryQuestion::At { percent }) => match card(BATTERY_QUESTION) {
                Some((title, body)) => {
                    Some((title, body.replace("{percent}", &percent.to_string())))
                }
                None => return Ok(false),
            },
        };
        let asks = question.is_some();
        if self.reconcile_device_card(BATTERY_QUESTION, question, false)? {
            if asks {
                self.dismiss_device_card(key(DeviceCondition::BatteryLow))?;
            }
            self.record_person_inbox_change();
        }
        if !asks {
            return Ok(false);
        }
        let owner = self.device_notice_owner();
        Ok(self
            .durable_state_store()
            .person_inbox_state(&owner, unix_epoch_ms())?
            .notices
            .iter()
            .any(|notice| notice.card_id == card_id(BATTERY_QUESTION)))
    }

    fn device_notice_owner(&self) -> String {
        self.provider_account_authority_owner_user_id(&self.kernel_owner_user_id())
    }

    /// Raises the card of `key` with its title and body or removes it, `dismissed` from the start when another card already
    /// says it. Answers whether the Inbox changed.
    fn reconcile_device_card(
        &self,
        key: &str,
        card: Option<(String, String)>,
        dismissed: bool,
    ) -> Result<bool, DaemonError> {
        let owner = self.device_notice_owner();
        let now = unix_epoch_ms();
        let store = self.durable_state_store();
        let card_id = card_id(key);
        let raised = store
            .person_inbox_all_notices(&owner, now)?
            .iter()
            .any(|notice| notice.card_id == card_id);
        if raised == card.is_some() {
            return Ok(false);
        }
        if let Some((title, body)) = card {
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
            if dismissed {
                self.dismiss_device_card(key)?;
            }
        } else {
            store.remove_person_notice(&owner, &card_id)?;
        }
        Ok(true)
    }

    fn dismiss_device_card(&self, key: &str) -> Result<(), DaemonError> {
        self.durable_state_store().set_person_inbox_card_state(
            &self.device_notice_owner(),
            vec![card_id(key)],
            InboxCardChange::Dismiss {},
            unix_epoch_ms(),
        )
    }
}
