//! The person's Notification Center for an agent acting for them (row 1247): every machine's
//! `ListInboxCards`, merged by the rank each kernel gives its cards, and one card shown or acted
//! on where it lives. Acting sends the request the card's kernel listed for that action, to that
//! kernel; this module decides nothing about sections, order or who may answer.
use super::*;
use crate::error::DaemonError;
use crate::local::{
    GatewayFanOutOutcome, InboxCardAction, InboxCardActionRun, InboxCardChange, InboxCardEntry,
    InboxCardFilter, KernelSet, ListInboxCardsRequest, LocalDaemonRequest, LocalDaemonResponse,
    PersonInboxCardBody, PersonInboxOrigin, SetInboxCardStateRequest, ALL_KERNELS,
};
use crate::runtime::kernel_gateway::GatewayError;
use crate::runtime::state::reach::ReachCaller;
use crate::runtime::state::service_parity_tools::NOTIFICATIONS;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// What a list row says of a card's text; `show` gives all of it.
const PREVIEW_CHARS: usize = 200;

/// One machine's listed cards.
struct MachineCards {
    /// What the gateway calls it (this kernel: its own name), which `machine` accepts back.
    machine: String,
    /// How to reach it: `None` for this kernel.
    route: Option<String>,
    entries: Vec<InboxCardEntry>,
    mutes: Vec<PersonInboxOrigin>,
}

/// Every machine that answered, and the ones that could not.
struct Listing {
    machines: Vec<MachineCards>,
    unavailable: Vec<Value>,
}

impl Listing {
    /// Every card in the center's order: by the rank its kernel gave it.
    fn rows(&self) -> Vec<(&MachineCards, &InboxCardEntry)> {
        let mut rows = self
            .machines
            .iter()
            .flat_map(|machine| machine.entries.iter().map(move |entry| (machine, entry)))
            .collect::<Vec<_>>();
        rows.sort_by_key(|(_, entry)| entry.rank);
        rows
    }

    /// The groups as the center names them, each once, in the center's order.
    fn groups(&self) -> Vec<String> {
        let mut groups = Vec::<String>::new();
        for (machine, entry) in self.rows() {
            let group = group_key(&machine.machine, entry);
            if !groups.contains(&group) {
                groups.push(group);
            }
        }
        groups
    }
}

/// A card found where it lives.
struct Located {
    machine: String,
    route: Option<String>,
    entry: InboxCardEntry,
}

/// Card ids to change, by the machine that holds them.
#[derive(Default)]
struct ByMachine(BTreeMap<Option<String>, (String, Vec<String>)>);

impl ByMachine {
    fn add(&mut self, machine: &MachineCards, card_ids: impl IntoIterator<Item = String>) {
        self.0
            .entry(machine.route.clone())
            .or_insert_with(|| (machine.machine.clone(), Vec::new()))
            .1
            .extend(card_ids);
    }
}

/// What a batch did on each machine.
#[derive(Default)]
struct Changes {
    changed: Vec<Value>,
    failed: Vec<Value>,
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
        let mutes = listing
            .machines
            .iter()
            .flat_map(|machine| {
                machine.mutes.iter().map(|mute| {
                    json!({ "machine": machine.machine, "session_id": mute.session_id, "agent_id": mute.agent_id })
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({ "cards": cards, "mutes": mutes, "unavailable": listing.unavailable }))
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
            "actions": found.entry.actions.iter().map(action_name).collect::<Vec<_>>(),
        }))
    }

    /// `act`: one of the card's listed actions, by its id or label.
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
        let answered = matches!(
            request,
            LocalDaemonRequest::RespondToInteraction(_)
                | LocalDaemonRequest::AnswerUserDomainInteraction(_)
        );
        let response = self
            .dispatch_owner_parity_request(reach, NOTIFICATIONS, found.route.as_deref(), request)
            .await?;
        // A state change answers with the whole Inbox; the agent only needs to know it is done.
        Ok(json!({
            "machine": found.machine,
            "card_id": found.entry.card.card_id,
            "done": choice.trim(),
            "answer": if answered { response } else { Value::Null },
        }))
    }

    /// `mark_read`, `mark_unread`, `dismiss`, `snooze` without a machine: one listing finds
    /// every card's machine, then each machine changes its own cards.
    pub(super) async fn inbox_change(
        &self,
        reach: &ReachCaller,
        card_ids: Vec<String>,
        change: InboxCardChange,
    ) -> Result<Value, DaemonError> {
        let filter = InboxCardFilter {
            card_ids: card_ids.clone(),
            ..InboxCardFilter::default()
        };
        let listing = self.inbox_cards(reach, None, filter).await?;
        let mut by_machine = ByMachine::default();
        for (machine, entry) in listing.rows() {
            by_machine.add(machine, [entry.card.card_id.clone()]);
        }
        let found = by_machine
            .0
            .values()
            .flat_map(|(_, ids)| ids.iter())
            .collect::<std::collections::BTreeSet<_>>();
        let not_found = card_ids
            .iter()
            .filter(|card_id| !found.contains(card_id))
            .cloned()
            .collect::<Vec<_>>();
        if by_machine.0.is_empty() {
            return Err(refused(format!(
                "No card {} in the person's Inbox: answered, dismissed or withdrawn. List the Inbox again.{}",
                not_found.join(", "),
                unreachable_note(&listing.unavailable)
            )));
        }
        let outcome = self.send_changes(reach, by_machine, &change).await;
        Ok(json!({
            "changed": outcome.changed,
            "failed": outcome.failed,
            "not_found": not_found,
            "unavailable": listing.unavailable,
        }))
    }

    /// `clear_group`: run the listed dismiss of every card of one group, as the center's Clear
    /// does. A card that waits for an answer lists no `dismiss`, so Clear leaves it.
    pub(super) async fn inbox_clear_group(
        &self,
        reach: &ReachCaller,
        machine: Option<&str>,
        group: &str,
    ) -> Result<Value, DaemonError> {
        let group = group.trim();
        let listing = self
            .inbox_cards(reach, machine, InboxCardFilter::default())
            .await?;
        let in_group = listing
            .rows()
            .into_iter()
            .filter(|(machine, entry)| group_key(&machine.machine, entry) == group)
            .collect::<Vec<_>>();
        if in_group.is_empty() {
            return Err(refused(format!(
                "No group {group:?} in the person's Inbox. Groups now: {}.",
                listing.groups().join(", ")
            )));
        }
        // Each card's listed `dismiss`, batched into one request per machine.
        let mut by_machine = ByMachine::default();
        for (machine, entry) in in_group {
            let listed = entry.actions.iter().find(|action| action.id == "dismiss");
            if let Some(InboxCardActionRun::Send { request, .. }) = listed.map(|action| &action.run)
            {
                if let LocalDaemonRequest::SetInboxCardState(dismiss) = &**request {
                    by_machine.add(machine, dismiss.card_ids.iter().cloned());
                }
            }
        }
        if by_machine.0.is_empty() {
            return Err(refused(format!(
                "Group {group:?} holds only cards that wait for an answer; answer them with `act`."
            )));
        }
        let outcome = self
            .send_changes(reach, by_machine, &InboxCardChange::Dismiss {})
            .await;
        Ok(json!({ "cleared": outcome.changed, "failed": outcome.failed }))
    }

    /// One `SetInboxCardState` per machine, all at once. A machine that fails is reported with
    /// its reason and the others still change, so the agent knows exactly what is left.
    async fn send_changes(
        &self,
        reach: &ReachCaller,
        by_machine: ByMachine,
        change: &InboxCardChange,
    ) -> Changes {
        let sent = futures_util::future::join_all(by_machine.0.into_iter().map(
            |(route, (machine, card_ids))| async move {
                let request = LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
                    card_ids: card_ids.clone(),
                    change: change.clone(),
                });
                let result = self
                    .dispatch_owner_parity_request(reach, NOTIFICATIONS, route.as_deref(), request)
                    .await;
                (machine, card_ids, result)
            },
        ))
        .await;
        let mut outcome = Changes::default();
        for (machine, card_ids, result) in sent {
            match result {
                Ok(_) => outcome
                    .changed
                    .push(json!({ "machine": machine, "card_ids": card_ids })),
                Err(error) => outcome.failed.push(
                    json!({ "machine": machine, "card_ids": card_ids, "reason": error.to_string() }),
                ),
            }
        }
        outcome
    }

    async fn locate_card(
        &self,
        reach: &ReachCaller,
        machine: Option<&str>,
        card_id: &str,
    ) -> Result<Located, DaemonError> {
        let card_id = card_id.trim();
        let filter = InboxCardFilter {
            card_ids: vec![card_id.to_owned()],
            ..InboxCardFilter::default()
        };
        let listing = self.inbox_cards(reach, machine, filter).await?;
        let mut found = listing
            .machines
            .into_iter()
            .flat_map(|machine| {
                let MachineCards {
                    machine,
                    route,
                    entries,
                    ..
                } = machine;
                entries.into_iter().map(move |entry| Located {
                    machine: machine.clone(),
                    route: route.clone(),
                    entry,
                })
            })
            .collect::<Vec<_>>();
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(refused(format!(
                "No card {card_id} in the person's Inbox: it was answered, dismissed or withdrawn. List the Inbox again.{}",
                unreachable_note(&listing.unavailable)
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

    /// Whether `name` means this kernel: the gateway's rules decide, as for `--kernel`; this
    /// kernel's own name means it only when the gateway knows no kernel by that name.
    async fn names_this_kernel(&self, name: &str) -> bool {
        let here = self.local_daemon_id();
        match self.kernel_gateway.resolve_kernel(name).await {
            Ok(kernel_id) => kernel_id == here,
            Err(GatewayError::Unknown { .. }) => {
                name == here || name == self.kernel_gateway.own_name()
            }
            Err(_) => name == here,
        }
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
            let machine = if self.names_this_kernel(name).await {
                let response = self.dispatch_as_owner_agent(reach, request).await?;
                cards_of(&self.kernel_gateway.own_name(), None, response)?
            } else {
                let response = self
                    .dispatch_owner_parity_request(reach, NOTIFICATIONS, Some(name), request)
                    .await?;
                cards_of(name, Some(name.to_owned()), response)?
            };
            return Ok(Listing {
                machines: vec![machine],
                unavailable: Vec::new(),
            });
        }
        self.runtime_state
            .authorize_gateway_request(&reach.id, &request)?;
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
                    .push(cards_of(&self.kernel_gateway.own_name(), None, response)?);
                listing
                    .unavailable
                    .push(json!({ "machine": "other machines", "reason": failure.message() }));
                return Ok(listing);
            }
        };
        let here = self.local_daemon_id();
        for result in results {
            // The gateway's own entry names the machine and says how to reach it, never the
            // answer it carries.
            let route = result
                .kernel_id
                .clone()
                .filter(|kernel_id| *kernel_id != here);
            match result.outcome {
                GatewayFanOutOutcome::Answered { response } => {
                    match cards_of(&result.kernel, route, response) {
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

/// A machine's answer under `label`, the name the gateway knows it by, reached by `route`.
fn cards_of(
    label: &str,
    route: Option<String>,
    response: Value,
) -> Result<MachineCards, DaemonError> {
    match serde_json::from_value::<LocalDaemonResponse>(response) {
        Ok(LocalDaemonResponse::InboxCards { entries, mutes, .. }) => Ok(MachineCards {
            machine: label.to_owned(),
            route,
            entries,
            mutes,
        }),
        _ => Err(refused(format!(
            "{label} did not list its Inbox cards; update its kernel."
        ))),
    }
}

fn unreachable_note(unavailable: &[Value]) -> String {
    if unavailable.is_empty() {
        String::new()
    } else {
        format!(
            " These machines could not be asked: {}.",
            Value::Array(unavailable.to_vec())
        )
    }
}

/// What the center calls a card's group when grouped by machine and Room.
fn group_key(machine: &str, entry: &InboxCardEntry) -> String {
    match &entry.group {
        Some(group) => format!("{machine} › {group}"),
        None => machine.to_owned(),
    }
}

fn row(machine: &str, entry: &InboxCardEntry) -> Value {
    let (title, text, read, created_at_ms) = match &entry.card.body {
        PersonInboxCardBody::NeedsYou { interaction } => (
            interaction
                .title()
                .filter(|title| !title.is_empty())
                .unwrap_or(interaction.message()),
            Some(interaction.message()),
            None,
            interaction.requested_at_ms(),
        ),
        PersonInboxCardBody::Notice(notice) => (
            notice.title.as_str(),
            notice.body.as_deref(),
            Some(notice.read),
            notice.created_at_ms,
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
        "created_at_ms": created_at_ms,
        "snoozed_until_ms": entry.card.snoozed_until_ms,
        "actions": entry.actions.iter().map(action_name).collect::<Vec<_>>(),
    })
}

fn action_name(action: &InboxCardAction) -> String {
    match &action.run {
        InboxCardActionRun::PersonOnly { reason } => {
            format!("{} (the person only: {reason})", action.label)
        }
        InboxCardActionRun::Send {
            takes_reply: true, ..
        } => format!("{} (id {}, with reply)", action.label, action.id),
        InboxCardActionRun::Send { .. } => format!("{} (id {})", action.label, action.id),
    }
}

/// The request the card's kernel listed for `choice` (an action id or label). One only the
/// person may take is refused with the kernel's reason, instead of asking for a secret.
fn action_request(
    entry: &InboxCardEntry,
    choice: &str,
    reply: Option<String>,
) -> Result<LocalDaemonRequest, DaemonError> {
    let choice = choice.trim();
    let action = entry
        .actions
        .iter()
        .find(|action| action.id == choice || action.label.eq_ignore_ascii_case(choice))
        .ok_or_else(|| {
            refused(format!(
                "Card {} has no action {choice:?}. Its actions: {}.",
                entry.card.card_id,
                entry
                    .actions
                    .iter()
                    .map(action_name)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })?;
    let (request, takes_reply) = match &action.run {
        InboxCardActionRun::PersonOnly { reason } => {
            return Err(refused(format!(
                "Only the person can answer this card ({reason}): ask them to answer it in Chariox."
            )))
        }
        InboxCardActionRun::Send {
            request,
            takes_reply,
        } => (request, *takes_reply),
    };
    let mut request = (**request).clone();
    match (
        takes_reply,
        reply.filter(|reply| !reply.trim().is_empty()),
        &mut request,
    ) {
        (true, Some(reply), LocalDaemonRequest::RespondToInteraction(respond)) => {
            respond.custom_reply = Some(reply);
        }
        (true, None, _) => {
            return Err(refused(format!(
                "\"{}\" takes a typed answer: pass it as `reply`.",
                action.label
            )))
        }
        (false, Some(_), _) => {
            return Err(refused(format!(
            "\"{}\" takes no typed answer: leave `reply` out, or choose the action that takes one.",
            action.label
        )))
        }
        _ => {}
    }
    Ok(request)
}
