//! The Inbox as the Notification Center lists it (row 1247), so an agent or the CLI acting for the
//! person sees the same sections, groups and actions a person sees: snoozed cards hidden, a
//! kernel sign-in notice listed with what needs the person, App notifications apart.
use crate::local::{
    InboxCardAction, InboxCardEntry, InboxCardFilter, InboxSection, PersonInboxCard,
    PersonInboxCardBody, PersonInboxCardOriginKind, PersonInboxNoticeAction,
    PersonInboxNoticeOrigin,
};
use crate::error::DaemonError;
use crate::local::{ListInboxCardsRequest, LocalDaemonResponse};
use crate::runtime::command::KernelCaller;
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::runtime::state::KernelRuntimeState;
use crate::session::unix_epoch_ms;

/// The shown cards of this kernel's Inbox, as `ListInboxCards` lists them.
pub(crate) fn execute_list_inbox_cards(
    runtime_state: &KernelRuntimeState,
    request: ListInboxCardsRequest,
    caller: &KernelCaller,
    kernel_id: String,
    machine: String,
) -> Result<LocalDaemonResponse, DaemonError> {
    let now = unix_epoch_ms();
    let (cards, _, _) = super::OwnedInbox::read(runtime_state, caller, now)?.into_parts();
    Ok(LocalDaemonResponse::InboxCards {
        kernel_id,
        machine,
        entries: entries(cards, &request.filter, now),
    })
}

pub(super) fn entries(
    cards: Vec<PersonInboxCard>,
    filter: &InboxCardFilter,
    now_ms: u64,
) -> Vec<InboxCardEntry> {
    cards
        .into_iter()
        .filter(|card| shown(card, filter, now_ms))
        .map(|card| InboxCardEntry {
            section: section(&card),
            group: group(&card),
            actions: actions(&card),
            card,
        })
        .filter(|entry| matches(entry, filter))
        .collect()
}

/// A snoozed card is hidden until its time, unless it is the one card asked for.
fn shown(card: &PersonInboxCard, filter: &InboxCardFilter, now_ms: u64) -> bool {
    match &filter.card_id {
        Some(card_id) => &card.card_id == card_id,
        None => card.snoozed_until_ms.is_none_or(|until| until <= now_ms),
    }
}

fn matches(entry: &InboxCardEntry, filter: &InboxCardFilter) -> bool {
    let origin = &entry.card.origin;
    filter.origin.is_none_or(|kind| origin.kind == kind)
        && filter
            .app_id
            .as_ref()
            .is_none_or(|app_id| origin.app_id.as_ref() == Some(app_id))
        && filter
            .section
            .is_none_or(|section| entry.section == section)
        && (!filter.unread || waits_for_person(&entry.card))
}

fn waits_for_person(card: &PersonInboxCard) -> bool {
    match &card.body {
        PersonInboxCardBody::NeedsYou { .. } => true,
        PersonInboxCardBody::Notice(notice) => !notice.read,
    }
}

fn section(card: &PersonInboxCard) -> InboxSection {
    match &card.body {
        PersonInboxCardBody::NeedsYou { .. } => InboxSection::NeedsYou,
        PersonInboxCardBody::Notice(notice)
            if notice.origin == PersonInboxNoticeOrigin::Kernel
                && matches!(
                    notice.action,
                    Some(PersonInboxNoticeAction::ProviderSignIn { .. })
                )
                && !notice.read =>
        {
            InboxSection::NeedsYou
        }
        PersonInboxCardBody::Notice(_) if card.origin.kind == PersonInboxCardOriginKind::App => {
            InboxSection::Apps
        }
        PersonInboxCardBody::Notice(_) => InboxSection::Information,
    }
}

fn group(card: &PersonInboxCard) -> Option<String> {
    let origin = &card.origin;
    if origin.kind == PersonInboxCardOriginKind::App {
        return Some(
            origin
                .app_name
                .clone()
                .unwrap_or_else(|| origin.label.clone()),
        );
    }
    match card.session_id.as_str() {
        ACCESS_INTERACTION_SCOPE => Some("Machine access".into()),
        "" => None,
        _ => Some(origin.room_title.clone().unwrap_or_else(|| "Room".into())),
    }
}

/// A decision is answered by one of its choices, or dismissed when it has none; a notice is read,
/// unread or dismissed. Any card can be snoozed.
fn actions(card: &PersonInboxCard) -> Vec<InboxCardAction> {
    let mut actions = match &card.body {
        PersonInboxCardBody::NeedsYou { interaction } if interaction.choices().is_empty() => {
            vec![InboxCardAction::Dismiss]
        }
        PersonInboxCardBody::NeedsYou { interaction } => interaction
            .choices()
            .iter()
            .map(|choice| InboxCardAction::Answer {
                choice_id: choice.id().to_owned(),
                label: choice.label().to_owned(),
                needs_passkey: choice.requires_passkey(),
            })
            .collect(),
        PersonInboxCardBody::Notice(notice) if notice.read => {
            vec![InboxCardAction::Unread, InboxCardAction::Dismiss]
        }
        PersonInboxCardBody::Notice(_) => vec![InboxCardAction::Read, InboxCardAction::Dismiss],
    };
    actions.push(InboxCardAction::Snooze);
    actions
}

#[cfg(test)]
#[path = "listing_tests.rs"]
mod tests;
