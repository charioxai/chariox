//! An update of Chariox keeps a virtual computer and exchanges only Chariox's own part in it. The person reads that in
//! their Inbox, in the registered words of the notice card.
use super::*;
use crate::durable_state::SLICE_UPDATED_NOTICE_PREFIX;

fn sentence(name: &str) -> Option<(String, String)> {
    let name = cloud_machine::one_line(name);
    let worded = |key: &str| {
        crate::session::runtime_card_copy(cloud_machine::CARD_TYPE, key)
            .map(|copy| copy.replace("{name}", &name))
    };
    Some((
        worded("slice_updated_title")?,
        worded("slice_updated_body")?,
    ))
}

impl KernelRuntimeState {
    /// One card per virtual computer: a further update takes the place of the one before.
    pub(crate) fn raise_slice_updated_notice(
        &self,
        slice_id: &str,
        name: &str,
    ) -> Result<(), DaemonError> {
        let Some((title, body)) = sentence(name) else {
            return Ok(());
        };
        let origin = format!("{SLICE_UPDATED_NOTICE_PREFIX}{slice_id}");
        self.durable_state_store()
            .replace_person_notice(StoredNotice {
                card_id: origin.clone(),
                agent_id: origin,
                owner_user_id: self
                    .provider_account_authority_owner_user_id(&self.kernel_owner_user_id()),
                session_id: String::new(),
                title,
                body: Some(body),
                link: None,
                priority: PersonInboxPriority::Normal,
                created_at_ms: unix_epoch_ms(),
                read: false,
                seen_at_ms: None,
                folded: 0,
            })?;
        self.record_person_inbox_change();
        Ok(())
    }
}
