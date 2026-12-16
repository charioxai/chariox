//! The person's Notification Center for an agent acting for them (row 1247): every machine's
//! `ListInboxCards`, merged as the center shows them, and one card shown or acted on where it
//! lives. Acting sends the request the center's own button sends, to that card's kernel.
use super::*;
use crate::error::DaemonError;
use crate::local::{
    GatewayFanOutOutcome, InboxCardAction, InboxCardChange, InboxCardEntry, InboxCardFilter,
    InboxSection, KernelSet, ListInboxCardsRequest, LocalDaemonRequest, LocalDaemonResponse,
    PersonInboxCardBody, RespondToInteractionRequest, SetInboxCardStateRequest, ALL_KERNELS,
};
use crate::runtime::state::reach::ReachCaller;
use crate::runtime::state::service_parity_tools::NOTIFICATIONS;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// What a list row says of a card's text; `show` gives all of it.
const PREVIEW_CHARS: usize = 200;

/// One machine's listed cards.
struct MachineCards {
    machine: String,
    kernel_id: String,
    entries: Vec<InboxCardEntry>,
}

/// Every machine that answered, and the ones that could not.
struct Listing {
    machines: Vec<MachineCards>,
    unavailable: Vec<Value>,
}

impl Listing {
    /// Needs you, then Apps, then For your information; newest first in each, as the center lists them.
    fn rows(&self) -> Vec<(&MachineCards, &InboxCardEntry)> {
        let mut rows = self
            .machines
            .iter()
            .flat_map(|machine| machine.entries.iter().map(move |entry| (machine, entry)))
            .collect::<Vec<_>>();
        rows.sort_by_key(|(_, entry)| {
            (
                section_rank(entry.section),
                std::cmp::Reverse(created_at_ms(entry)),
            )
        });
        rows
    }
}

/// A card found where it lives.
struct Located {
    machine: String,
    /// `None` for this kernel.
    route: Option<String>,
    entry: InboxCardEntry,
}

impl CommandRouter {
    /// `list_inbox`: the center's cards over every machine, or one machine when named.
    pub(super) async fn inbox_list(
        &self,
        reach: &ReachCaller,
        machine: Option<&str>,
        filter: InboxCardFilter,
    ) -> Result<Value, DaemonError> {
        let listing = self.inbox_cards(reach, machine, filter).await?;
        let cards = listing
            .rows()
            .into_iter()
            .map(|(machine, entry)| row(&machine.machine, entry))
            .collect::<Vec<_>>();
        Ok(json!({ "cards": cards, "unavailable": listing.unavailable }))
    }

    /// `show`: one card in full, with the actions `act` takes.
    pub(super) async fn inbox_show(
        &self,
        reach: &ReachCaller,
        machine: Option<&str>,
        card_id: &str,
    ) -> Result<Value, DaemonError> {
        let found = self.locate_card(reach, machine, card_id).await?;
        Ok(json!({
            "machine": found.machine,
            "group": group_key(&found.machine, &found.entry),
            "section": found.entry.section,
            "card": found.entry.card,
            "actions": found.entry.actions,
        }))
    }

    /// `act`: one of the card's own actions, by choice id, choice label, `read`, `unread` or `dismiss`.
    pub(super) async fn inbox_act(
        &self,
        reach: &ReachCaller,
        machine: Option<&str>,
        card_id: &str,
        choice: &str,
        reply: Option<String>,
    ) -> Result<Value, DaemonError> {
        let found = self.locate_card(reach, machine, card_id).await?;
        let request = action_request(&found.entry, choice, reply)?;
        let answered = matches!(request, LocalDaemonRequest::RespondToInteraction(_));
        let response = self
            .dispatch_owner_parity_request(reach, NOTIFICATIONS, found.route.as_deref(), request)
            .await?;
        // A state change answers with the whole Inbox; the agent only needs to know it is done.
        Ok(json!({
            "machine": found.machine,
            "card_id": card_id,
            "done": choice,
            "answer": if answered { response } else { Value::Null },
        }))
    }

    /// `mark_read`, `mark_unread`, `dismiss`, `snooze` without a machine: each card on its own machine.
    pub(super) async fn inbox_change(
        &self,
        reach: &ReachCaller,
        card_ids: Vec<String>,
        change: InboxCardChange,
    ) -> Result<Value, DaemonError> {
        let mut by_route = BTreeMap::<Option<String>, (String, Vec<String>)>::new();
        for card_id in card_ids {
            let found = self.locate_card(reach, None, &card_id).await?;
            by_route
                .entry(found.route)
                .or_insert_with(|| (found.machine, Vec::new()))
                .1
                .push(card_id);
        }
        self.send_changes(reach, by_route, change).await
    }

    /// `clear_group`: dismiss every notice of one group, as the center's Clear does. Needs you
    /// has no Clear: those cards leave when answered.
    pub(super) async fn inbox_clear_group(
        &self,
        reach: &ReachCaller,
        machine: Option<&str>,
        group: &str,
    ) -> Result<Value, DaemonError> {
        let listing = self
            .inbox_cards(reach, machine, InboxCardFilter::default())
            .await?;
        let in_group = listing
            .rows()
            .into_iter()
            .filter(|(machine, entry)| group_key(&machine.machine, entry) == group)
            .collect::<Vec<_>>();
        if in_group.is_empty() {
            let mut groups = listing
                .rows()
                .into_iter()
                .map(|(machine, entry)| group_key(&machine.machine, entry))
                .collect::<Vec<_>>();
            groups.dedup();
            return Err(refused(format!(
                "No group {group:?} in the person's Inbox. Groups now: {}.",
                groups.join(", ")
            )));
        }
        let mut by_route = BTreeMap::<Option<String>, (String, Vec<String>)>::new();
        for (machine, entry) in in_group {
            if entry.section != InboxSection::NeedsYou
                && entry.actions.contains(&InboxCardAction::Dismiss)
            {
                by_route
                    .entry(self.route_of(machine))
                    .or_insert_with(|| (machine.machine.clone(), Vec::new()))
                    .1
                    .push(entry.card.card_id.clone());
            }
        }
        if by_route.is_empty() {
            return Err(refused(format!(
                "Group {group:?} holds only cards that wait for an answer; answer them with `act`."
            )));
        }
        self.send_changes(reach, by_route, InboxCardChange::Dismiss {})
            .await
    }

    async fn send_changes(
        &self,
        reach: &ReachCaller,
        by_route: BTreeMap<Option<String>, (String, Vec<String>)>,
        change: InboxCardChange,
    ) -> Result<Value, DaemonError> {
        let mut changed = Vec::new();
        for (route, (machine, card_ids)) in by_route {
            let request = LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
                card_ids: card_ids.clone(),
                change: change.clone(),
            });
            self.dispatch_owner_parity_request(reach, NOTIFICATIONS, route.as_deref(), request)
                .await?;
            changed.push(json!({ "machine": machine, "card_ids": card_ids }));
        }
        Ok(json!({ "changed": changed }))
    }

    async fn locate_card(
        &self,
        reach: &ReachCaller,
        machine: Option<&str>,
        card_id: &str,
    ) -> Result<Located, DaemonError> {
        let card_id = card_id.trim();
        let filter = InboxCardFilter {
            card_id: Some(card_id.to_owned()),
            ..InboxCardFilter::default()
        };
        let listing = self.inbox_cards(reach, machine, filter).await?;
        let mut found = listing
            .machines
            .iter()
            .flat_map(|machine| machine.entries.iter().map(move |entry| (machine, entry)))
            .map(|(machine, entry)| Located {
                machine: machine.machine.clone(),
                route: self.route_of(machine),
                entry: entry.clone(),
            })
            .collect::<Vec<_>>();
        match found.len() {
            1 => Ok(found.remove(0)),
            0 if listing.unavailable.is_empty() => Err(refused(format!(
                "No card {card_id} in the person's Inbox: it was answered, dismissed or withdrawn. List the Inbox again."
            ))),
            0 => Err(refused(format!(
                "No card {card_id} on the machines that answered; these could not be asked: {}. Try again when they are back.",
                Value::Array(listing.unavailable)
            ))),
            _ => Err(refused(format!(
                "Card {card_id} is on several machines ({}); name the one you mean with `machine`.",
                found
                    .iter()
                    .map(|found| found.machine.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    fn route_of(&self, machine: &MachineCards) -> Option<String> {
        (machine.kernel_id != self.local_daemon_id()).then(|| machine.kernel_id.clone())
    }

    async fn inbox_cards(
        &self,
        reach: &ReachCaller,
        machine: Option<&str>,
        filter: InboxCardFilter,
    ) -> Result<Listing, DaemonError> {
        let request = LocalDaemonRequest::ListInboxCards(ListInboxCardsRequest { filter });
        let named = machine
            .map(str::trim)
            .filter(|name| !name.is_empty() && *name != ALL_KERNELS);
        if let Some(name) = named {
            let response = self
                .dispatch_owner_parity_request(reach, NOTIFICATIONS, Some(name), request)
                .await?;
            return Ok(Listing {
                machines: vec![cards_of(name, response)?],
                unavailable: Vec::new(),
            });
        }
        let origin = reach.origin();
        let command_id = format!("{}:{}", reach.id, rand::random::<u64>());
        let mut listing = Listing {
            machines: Vec::new(),
            unavailable: Vec::new(),
        };
        let results = match self
            .fan_out_entries_as_owner_agent(reach, &origin, &command_id, &KernelSet::All, &request)
            .await
        {
            Ok(results) => results,
            // The other machines cannot be listed (no relay link): this one still answers, and
            // the answer says what is missing.
            Err(failure) => {
                let response = self.dispatch_as_owner_agent(reach, request).await?;
                listing
                    .machines
                    .push(cards_of(&self.kernel_gateway.own_name(), response)?);
                listing
                    .unavailable
                    .push(json!({ "machine": "other machines", "reason": failure.message() }));
                return Ok(listing);
            }
        };
        for result in results {
            match result.outcome {
                GatewayFanOutOutcome::Answered { response } => {
                    match cards_of(&result.kernel, response) {
                        Ok(cards) => listing.machines.push(cards),
                        Err(error) => listing
                            .unavailable
                            .push(json!({ "machine": result.kernel, "reason": error.to_string() })),
                    }
                }
                GatewayFanOutOutcome::NotApplicable { reason } => listing
                    .unavailable
                    .push(json!({ "machine": result.kernel, "reason": reason })),
                GatewayFanOutOutcome::Failed { error } => listing
                    .unavailable
                    .push(json!({ "machine": result.kernel, "reason": error.message })),
            }
        }
        Ok(listing)
    }
}

fn refused(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: NOTIFICATIONS,
        message: message.into(),
    }
}

fn cards_of(machine: &str, response: Value) -> Result<MachineCards, DaemonError> {
    match serde_json::from_value::<LocalDaemonResponse>(response) {
        Ok(LocalDaemonResponse::InboxCards {
            kernel_id, entries, ..
        }) => Ok(MachineCards {
            machine: machine.to_owned(),
            kernel_id,
            entries,
        }),
        _ => Err(refused(format!(
            "{machine} did not list its Inbox cards; update its kernel."
        ))),
    }
}

/// What the center calls the group when grouped by machine and Room.
fn group_key(machine: &str, entry: &InboxCardEntry) -> String {
    match &entry.group {
        Some(group) => format!("{machine} › {group}"),
        None => machine.to_owned(),
    }
}

fn section_rank(section: InboxSection) -> u8 {
    match section {
        InboxSection::NeedsYou => 0,
        InboxSection::Apps => 1,
        InboxSection::Information => 2,
    }
}

fn created_at_ms(entry: &InboxCardEntry) -> u64 {
    match &entry.card.body {
        PersonInboxCardBody::NeedsYou { interaction } => interaction.requested_at_ms(),
        PersonInboxCardBody::Notice(notice) => notice.created_at_ms,
    }
}

fn row(machine: &str, entry: &InboxCardEntry) -> Value {
    let (title, text, read) = match &entry.card.body {
        PersonInboxCardBody::NeedsYou { interaction } => (
            interaction.title().unwrap_or(interaction.message()),
            Some(interaction.message()),
            None,
        ),
        PersonInboxCardBody::Notice(notice) => (
            notice.title.as_str(),
            notice.body.as_deref(),
            Some(notice.read),
        ),
    };
    let preview = text
        .filter(|text| *text != title)
        .map(|text| text.chars().take(PREVIEW_CHARS).collect::<String>());
    json!({
        "machine": machine,
        "card_id": entry.card.card_id,
        "section": entry.section,
        "group": group_key(machine, entry),
        "from": entry.card.origin.label,
        "title": title,
        "preview": preview,
        "read": read,
        "created_at_ms": created_at_ms(entry),
        "actions": entry.actions.iter().map(action_name).collect::<Vec<_>>(),
    })
}

fn action_name(action: &InboxCardAction) -> String {
    match action {
        InboxCardAction::Answer {
            label,
            needs_passkey: true,
            ..
        } => format!("{label} (the person only)"),
        InboxCardAction::Answer { label, .. } => label.clone(),
        InboxCardAction::Read => "read".into(),
        InboxCardAction::Unread => "unread".into(),
        InboxCardAction::Dismiss => "dismiss".into(),
        InboxCardAction::Snooze => "snooze".into(),
    }
}

/// The request the center's button for `choice` sends. A choice that needs the passkey is the
/// person's: the agent is told so instead of being asked for a secret.
fn action_request(
    entry: &InboxCardEntry,
    choice: &str,
    reply: Option<String>,
) -> Result<LocalDaemonRequest, DaemonError> {
    let choice = choice.trim();
    let change = |change| {
        Ok(LocalDaemonRequest::SetInboxCardState(
            SetInboxCardStateRequest {
                card_ids: vec![entry.card.card_id.clone()],
                change,
            },
        ))
    };
    for action in &entry.actions {
        match action {
            InboxCardAction::Answer {
                choice_id,
                label,
                needs_passkey,
            } if choice_id == choice || label.eq_ignore_ascii_case(choice) => {
                if *needs_passkey {
                    return Err(refused(format!(
                        "\"{label}\" needs the person's Chariox passkey: ask them to answer this card in Chariox."
                    )));
                }
                return Ok(LocalDaemonRequest::RespondToInteraction(
                    RespondToInteractionRequest {
                        session_id: entry.card.session_id.clone(),
                        interaction_id: entry.card.card_id.clone(),
                        choice_id: choice_id.clone(),
                        custom_reply: reply.filter(|reply| !reply.trim().is_empty()),
                        passkey: None,
                        passkey_remember_minutes: None,
                    },
                ));
            }
            InboxCardAction::Read if choice == "read" => {
                return change(InboxCardChange::Read { read: true })
            }
            InboxCardAction::Unread if choice == "unread" => {
                return change(InboxCardChange::Read { read: false })
            }
            InboxCardAction::Dismiss if choice == "dismiss" => {
                return change(InboxCardChange::Dismiss {})
            }
            _ => {}
        }
    }
    Err(refused(format!(
        "Card {} has no action {choice:?}. Its actions: {}.",
        entry.card.card_id,
        entry
            .actions
            .iter()
            .filter(|action| !matches!(action, InboxCardAction::Snooze))
            .map(action_name)
            .collect::<Vec<_>>()
            .join(", ")
    )))
}
