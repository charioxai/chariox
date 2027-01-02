// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The Inbox as the Notification Center lists it (row 1247), so an agent or the CLI acting for the
//! person sees the same sections, groups and actions a person sees: snoozed cards hidden, a
//! kernel sign-in notice listed with what needs the person, App notifications apart.
use crate::error::DaemonError;
use crate::local::{
    AnswerUserDomainInteractionRequest, DeviceCommand, DeviceRequest, InboxCardAction,
    InboxCardActionRun, InboxCardChange, InboxCardEntry, InboxCardFilter, InboxSection,
    ListInboxCardsRequest, LocalDaemonRequest, LocalDaemonResponse, PersonInboxCard,
    PersonInboxCardBody, PersonInboxCardOriginKind, PersonInboxNotice, PersonInboxNoticeAction,
    PersonInboxNoticeOrigin, PersonInboxPriority, PowerCommand, RespondToInteractionRequest,
    SetInboxCardStateRequest,
};
use crate::runtime::command::KernelCaller;
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::runtime::state::KernelRuntimeState;
use crate::session::{unix_epoch_ms, RuntimeInteraction};

/// The shown cards of this kernel's Inbox, as `ListInboxCards` lists them.
pub fn execute_list_inbox_cards(
    runtime_state: &KernelRuntimeState,
    request: ListInboxCardsRequest,
    caller: &KernelCaller,
    kernel_id: String,
    machine: String,
) -> Result<LocalDaemonResponse, DaemonError> {
    let now = unix_epoch_ms();
    let (cards, mutes, _) = super::OwnedInbox::read(runtime_state, caller, now)?.into_parts();
    let person_only = |interaction: &RuntimeInteraction| {
        runtime_state
            .decision_person_only(interaction)
            .map(str::to_owned)
    };
    Ok(LocalDaemonResponse::InboxCards {
        entries: entries(cards, &request.filter, now, &person_only),
        kernel_id,
        machine,
        mutes,
    })
}

/// Why only the person may answer a decision, if so (the kernel's own answer rule).
pub type PersonOnly<'a> = dyn Fn(&RuntimeInteraction) -> Option<String> + 'a;

pub fn entries(
    cards: Vec<PersonInboxCard>,
    filter: &InboxCardFilter,
    now_ms: u64,
    person_only: &PersonOnly<'_>,
) -> Vec<InboxCardEntry> {
    cards
        .into_iter()
        .filter(|card| shown(card, filter, now_ms))
        .filter_map(|card| {
            let section = section(&card);
            matches(&card, section, filter).then(|| InboxCardEntry {
                group: group(&card),
                rank: rank(&card, section),
                actions: actions(&card, person_only),
                section,
                card,
            })
        })
        .collect()
}

/// A snoozed card is hidden until its time, unless it is asked for by id or snoozed cards are.
fn shown(card: &PersonInboxCard, filter: &InboxCardFilter, now_ms: u64) -> bool {
    let snoozed = card.snoozed_until_ms.is_some_and(|until| until > now_ms);
    if !filter.card_ids.is_empty() {
        filter.card_ids.contains(&card.card_id)
    } else {
        snoozed == filter.snoozed
    }
}

fn matches(card: &PersonInboxCard, section: InboxSection, filter: &InboxCardFilter) -> bool {
    let origin = &card.origin;
    filter.origin.is_none_or(|kind| origin.kind == kind)
        && filter
            .app_id
            .as_ref()
            .is_none_or(|app_id| origin.app_id.as_ref() == Some(app_id))
        && filter.section.is_none_or(|wanted| wanted == section)
        && (!filter.unread || waits_for_person(card))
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
        // A machine that can no longer save needs the person before anything else.
        PersonInboxCardBody::Notice(_) if super::saving_stopped::is_card(&card.card_id) => {
            InboxSection::NeedsYou
        }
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

/// Section, then high priority, then newest: one ascending key that merges across machines.
fn rank(card: &PersonInboxCard, section: InboxSection) -> [i64; 3] {
    let section = match section {
        InboxSection::NeedsYou => 0,
        InboxSection::Apps => 1,
        InboxSection::Information => 2,
    };
    let (priority, created_at_ms) = match &card.body {
        PersonInboxCardBody::NeedsYou { interaction } => (0, interaction.requested_at_ms()),
        PersonInboxCardBody::Notice(notice) => (
            i64::from(notice.priority != PersonInboxPriority::High),
            notice.created_at_ms,
        ),
    };
    [
        section,
        priority,
        -i64::try_from(created_at_ms).unwrap_or(i64::MAX),
    ]
}

/// A decision is answered by one of its choices, or by a typed reply when it takes one, and one
/// without choices is dismissed (`dismiss_decision`, which Clear never runs); a notice is read or
/// unread, and dismissed. Each action is the request the center's own button sends.
fn actions(card: &PersonInboxCard, person_only: &PersonOnly<'_>) -> Vec<InboxCardAction> {
    let change = |id: &str, label: &str, change| InboxCardAction {
        id: id.into(),
        label: label.into(),
        run: InboxCardActionRun::Send {
            request: Box::new(LocalDaemonRequest::SetInboxCardState(
                SetInboxCardStateRequest {
                    card_ids: vec![card.card_id.clone()],
                    change,
                },
            )),
            takes_reply: false,
        },
    };
    match &card.body {
        PersonInboxCardBody::NeedsYou { interaction }
            if interaction.choices().is_empty() && interaction.custom_choice().is_none() =>
        {
            vec![change(
                "dismiss_decision",
                "Dismiss",
                InboxCardChange::Dismiss {},
            )]
        }
        PersonInboxCardBody::NeedsYou { interaction } => {
            let reason = person_only(interaction);
            let reply = interaction
                .custom_choice()
                .map(|custom| (custom.id(), reply_label(custom), true));
            interaction
                .choices()
                .iter()
                .map(|choice| (choice.id(), choice.label(), false))
                .chain(reply)
                .map(|(id, label, takes_reply)| InboxCardAction {
                    id: id.into(),
                    label: label.into(),
                    run: match &reason {
                        Some(reason) => InboxCardActionRun::PersonOnly {
                            reason: reason.clone(),
                        },
                        // A decision outside any Room has a request of its own, which names no Room.
                        None if card.session_id.is_empty() && !takes_reply => {
                            InboxCardActionRun::Send {
                                request: Box::new(LocalDaemonRequest::AnswerUserDomainInteraction(
                                    AnswerUserDomainInteractionRequest {
                                        interaction_id: card.card_id.clone(),
                                        choice_id: id.into(),
                                        passkey: None,
                                        passkey_remember_minutes: None,
                                    },
                                )),
                                takes_reply,
                            }
                        }
                        None => InboxCardActionRun::Send {
                            request: Box::new(LocalDaemonRequest::RespondToInteraction(
                                RespondToInteractionRequest {
                                    session_id: card.session_id.clone(),
                                    interaction_id: card.card_id.clone(),
                                    choice_id: id.into(),
                                    custom_reply: None,
                                    username: None,
                                    passkey: None,
                                    passkey_remember_minutes: None,
                                    files: None,
                                },
                            )),
                            takes_reply,
                        },
                    },
                })
                .collect()
        }
        PersonInboxCardBody::Notice(PersonInboxNotice {
            action:
                Some(PersonInboxNoticeAction::TurnOnBatterySaving {
                    label,
                    dismiss_label,
                    ..
                }),
            ..
        }) => vec![
            InboxCardAction {
                id: "turn_on".into(),
                label: label.clone(),
                run: InboxCardActionRun::Send {
                    request: Box::new(LocalDaemonRequest::Device(DeviceRequest {
                        command: DeviceCommand::Power(PowerCommand::SetBatterySaving {
                            enabled: true,
                        }),
                    })),
                    takes_reply: false,
                },
            },
            change("dismiss", dismiss_label, InboxCardChange::Dismiss {}),
        ],
        PersonInboxCardBody::Notice(notice) => {
            let sign_out = match &notice.action {
                Some(PersonInboxNoticeAction::SignOutDevice { label }) => {
                    Some(change("sign_out", label, InboxCardChange::SignOut {}))
                }
                _ => None,
            };
            let read = if notice.read {
                change(
                    "unread",
                    "Mark unread",
                    InboxCardChange::Read { read: false },
                )
            } else {
                change("read", "Mark read", InboxCardChange::Read { read: true })
            };
            let dismiss = change("dismiss", "Dismiss", InboxCardChange::Dismiss {});
            sign_out.into_iter().chain([read, dismiss]).collect()
        }
    }
}

/// What the center's free-reply field is called: its label, else its placeholder, else "Reply".
fn reply_label(custom: &crate::session::RuntimeInteractionCustomChoice) -> &str {
    [Some(custom.label()), custom.placeholder()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|label| !label.is_empty())
        .unwrap_or("Reply")
}

#[cfg(test)]
#[path = "listing_tests.rs"]
mod tests;
