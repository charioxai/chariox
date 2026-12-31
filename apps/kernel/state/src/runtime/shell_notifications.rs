// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The machine's shell shows the owner's Inbox: on a machine whose session bus has a notification
//! service (a phone shell, a desktop), every card of the kernel owner's Inbox that waits for them
//! is also a notification there, with no Chariox client open. This is one more view of the Inbox,
//! fed by the changes a client's Inbox follows, so every producer of a card reaches the shell and
//! none knows about it. The card is stored before the shell is asked: a missing, slow or failing
//! shell changes nothing in the Inbox.
use std::collections::BTreeMap;
use std::time::Duration;

use crate::device::{Shell, ShellAlert};
use crate::local::{
    LocalDaemonResponse, LockScreenCard, LockScreenCardKind, LockState, PersonInboxCard,
    PersonInboxCardBody, PersonInboxNoticeAction,
};
use crate::runtime::command::{KernelCaller, KernelCommandSource};
use crate::runtime::state::KernelRuntimeState;
use crate::session::unix_epoch_ms;
use sha2::{Digest as _, Sha256};

/// The component of the shell's view of the Inbox in the kernel's log. A card's words are the
/// person's and are never written there: a record tells ids and the code of a failure.
const LOG_COMPONENT: &str = "daemon.shell_notifications";
/// A burst of changes (a card raised while its turn streams) is read once.
const SETTLE: Duration = Duration::from_millis(500);
const SUMMARY_MAX_CHARS: usize = 200;
const BODY_MAX_CHARS: usize = 1000;
const LOCK_ORIGIN_LABEL_MAX_CHARS: usize = 80;

/// What a card says on the shell: its own words as plain text, cut to size.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ShellText {
    summary: String,
    body: String,
}

/// What the shell shows of one card: its notification id there, when the shell took it, and
/// when the card last arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    id: Option<u32>,
    text: ShellText,
    arrived_ms: u64,
}

/// A banner-worthy card that waits now, in the words the shell may show.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Waiting {
    card_id: String,
    text: ShellText,
    alert: ShellAlert,
    /// When the card last arrived: a newer arrival of the same card (a second text in a thread)
    /// is a new message.
    arrived_ms: u64,
    /// The card folds repeats (a noisy agent's card, a repeated workflow refusal): its newer
    /// arrivals are repeats, which never wake or sound, or the rate limit would mean nothing.
    folds: bool,
}

/// One read of the Inbox: what waits, and what the shell has to know about it.
struct InboxRead<'a> {
    waiting: Vec<Waiting>,
    /// The cards that arrived during Do Not Disturb.
    quiet: std::collections::BTreeSet<&'a str>,
    /// The open questions the Inbox leaves to the agents holding them.
    held_by_agents: &'a std::collections::HashSet<String>,
}

/// What one read of the Inbox asks of the shell.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// A card the shell does not show yet, shows with other text, or that arrived again.
    /// `arrives` when it is new or arrived again: only then may it alert.
    Show {
        card_id: String,
        replaces: Option<u32>,
        text: ShellText,
        alert: ShellAlert,
        arrives: bool,
        arrived_ms: u64,
    },
    /// A card that left the Inbox, was read or was snoozed.
    Close { card_id: String, id: Option<u32> },
}

/// The steps from what the shell shows to `waiting`, the banner-worthy cards that wait now.
fn steps(shown: &BTreeMap<String, Shown>, waiting: &[Waiting]) -> Vec<Step> {
    let mut steps = Vec::new();
    for card in waiting {
        let step = match shown.get(&card.card_id) {
            None => Some((None, true)),
            Some(was) if card.arrived_ms > was.arrived_ms && !card.folds => Some((was.id, true)),
            // The shell has no notification of this card (it refused it, it waited quietly,
            // or it waited when the kernel started): new words do not make it a new arrival.
            Some(was) if was.text == card.text || was.id.is_none() => None,
            Some(was) => Some((was.id, false)),
        };
        if let Some((replaces, arrives)) = step {
            steps.push(Step::Show {
                card_id: card.card_id.clone(),
                replaces,
                text: card.text.clone(),
                alert: card.alert,
                arrives,
                arrived_ms: card.arrived_ms,
            });
        }
    }
    for (card_id, card) in shown {
        if !waiting.iter().any(|waiting| &waiting.card_id == card_id) {
            steps.push(Step::Close {
                card_id: card_id.clone(),
                id: card.id,
            });
        }
    }
    steps
}

/// One line of at most `max_chars`, secret-shaped text removed: a shell keeps and shows what it
/// is given outside the kernel, on a lock screen too.
fn bounded(text: &str, max_chars: usize) -> String {
    let clean = crate::secret_redaction::redact_secrets(text.trim());
    if clean.chars().count() <= max_chars {
        return clean.into_owned();
    }
    let mut cut: String = clean.chars().take(max_chars).collect();
    cut.push('\u{2026}');
    cut
}

/// The card's own words for the person: a notice's title and body, a decision's title and
/// message. A decision without a title is named by the first line of its message.
fn shell_text(card: &PersonInboxCard) -> ShellText {
    let (summary, body) = match &card.body {
        // SMS bodies and drafted replies never travel to the OS shell / lock screen.
        PersonInboxCardBody::Notice(notice)
            if notice.card_type == "incoming_sms_notice_origin_kernel" =>
        {
            ("New message", "Unlock to view")
        }
        PersonInboxCardBody::Notice(notice) => (
            notice.title.as_str(),
            notice.body.as_deref().unwrap_or_default(),
        ),
        PersonInboxCardBody::NeedsYou { interaction }
            if interaction.id().starts_with("sms-reply-") =>
        {
            ("Message reply approval", "Unlock to review")
        }
        PersonInboxCardBody::NeedsYou { interaction } => match interaction.title() {
            Some(title) => (title, interaction.message()),
            None => {
                let message = interaction.message().trim();
                message.split_once('\n').unwrap_or((message, ""))
            }
        },
    };
    ShellText {
        summary: bounded(&summary.replace('\n', " "), SUMMARY_MAX_CHARS),
        body: bounded(body, BODY_MAX_CHARS),
    }
}

/// Whether an Inbox card is banner-worthy (Row 1226 / L21): needs-you cards and all unread,
/// unsnoozed notices whose kernel-computed delivery is `BannerAndSound` (respecting per-App
/// `CenterOnly`/`Off` rules, mutes, and read state). Read notices, `CenterOnly` cards, and
/// snoozed cards stay in the center without raising a banner or waking a locked phone.
pub fn is_banner_worthy(card: &PersonInboxCard) -> bool {
    if card.snoozed_until_ms.is_some()
        || card.delivery != crate::local::PersonInboxDelivery::BannerAndSound
    {
        return false;
    }
    match &card.body {
        PersonInboxCardBody::NeedsYou { .. } => true,
        PersonInboxCardBody::Notice(notice) => !notice.read,
    }
}

fn shell_alert(card: &PersonInboxCard) -> ShellAlert {
    match &card.body {
        PersonInboxCardBody::NeedsYou { interaction } => {
            if interaction.id().starts_with("call-ring-") {
                ShellAlert::incoming_call()
            } else {
                ShellAlert::needs_you()
            }
        }
        PersonInboxCardBody::Notice(notice)
            if notice.card_type == "incoming_sms_notice_origin_kernel"
                || matches!(
                    notice.action,
                    Some(PersonInboxNoticeAction::OpenMessages { .. })
                ) =>
        {
            ShellAlert::message()
        }
        PersonInboxCardBody::Notice(_) => ShellAlert::notice(),
    }
}

fn lock_screen_kind(card: &PersonInboxCard) -> LockScreenCardKind {
    match &card.body {
        PersonInboxCardBody::NeedsYou { interaction } => {
            if interaction.id().starts_with("call-ring-") {
                LockScreenCardKind::Call
            } else {
                LockScreenCardKind::NeedsYou
            }
        }
        PersonInboxCardBody::Notice(notice)
            if notice.card_type == "incoming_sms_notice_origin_kernel"
                || matches!(
                    notice.action,
                    Some(PersonInboxNoticeAction::OpenMessages { .. })
                ) =>
        {
            LockScreenCardKind::Message
        }
        PersonInboxCardBody::Notice(_) => LockScreenCardKind::Notice,
    }
}

/// The words a locked screen shows for a card: only its kind. Row 1156 keeps sender names,
/// bodies, room titles and card details off a locked device, and lock cards follow that rule.
fn lock_screen_text(kind: LockScreenCardKind) -> (&'static str, &'static str) {
    match kind {
        LockScreenCardKind::NeedsYou => ("Needs you", "Unlock to review"),
        LockScreenCardKind::Message => ("New message", "Unlock to view"),
        LockScreenCardKind::Call => ("Incoming call", ""),
        LockScreenCardKind::Notice => ("Notification", "Unlock to view"),
    }
}

/// Non-PII source label for a lock-screen card (row 1386), preserving row 1156 privacy:
/// - App cards (Phone, Messages, Mail, ToDo, ...) carry the App display name (`origin.app_name`),
///   stripped of control characters and capped to 80 chars.
/// - Assistant cards carry the fixed label `"Assistant"` (never a user-chosen assistant name).
/// - Cards from the owner's bound Call agent carry the fixed label `"Call agent"` (never the
///   Room title).
/// - All other RoomAgent and Chariox cards omit `origin_label` (`None`) so private Room titles,
///   agent aliases, and asker names never appear on a locked screen.
fn lock_screen_origin_label(
    card: &PersonInboxCard,
    call_agent: Option<&crate::calls::CallAgentRef>,
) -> Option<String> {
    match card.origin.kind {
        crate::local::PersonInboxCardOriginKind::App => {
            sanitize_lock_origin_label(card.origin.app_name.as_deref()?)
        }
        crate::local::PersonInboxCardOriginKind::Assistant => Some("Assistant".to_owned()),
        crate::local::PersonInboxCardOriginKind::RoomAgent => {
            let agent_id = card
                .origin
                .agent_id
                .as_deref()
                .or_else(|| match &card.body {
                    PersonInboxCardBody::Notice(notice) => Some(notice.agent_id.as_str()),
                    PersonInboxCardBody::NeedsYou { interaction } => interaction
                        .agent_id()
                        .or_else(|| interaction.related_agent_id()),
                });
            let is_call_agent = call_agent.is_some_and(|bound| {
                bound.session_id == card.session_id && agent_id == Some(bound.agent_id.as_str())
            });
            is_call_agent.then(|| "Call agent".to_owned())
        }
        crate::local::PersonInboxCardOriginKind::Chariox => None,
    }
}

fn sanitize_lock_origin_label(raw: &str) -> Option<String> {
    let redacted = crate::secret_redaction::redact_secrets(raw);
    let cleaned: String = redacted.chars().filter(|ch| !ch.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(LOCK_ORIGIN_LABEL_MAX_CHARS).collect())
}

fn opaque_lock_card_id(raw_card_id: &str) -> String {
    let digest = Sha256::digest(format!("lock-card:{raw_card_id}").as_bytes());
    digest
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn card_created_at_ms(card: &PersonInboxCard) -> u64 {
    match &card.body {
        PersonInboxCardBody::Notice(notice) => notice.created_at_ms,
        PersonInboxCardBody::NeedsYou { interaction } => interaction.requested_at_ms(),
    }
}

/// The banner-worthy cards that wait for the person now: needs-you, call/SMS, and unread high
/// notices, none that is snoozed. While the device is `locked` the shell is given only each
/// card's kind, the words of its lock card (row 1303): a shell may show its notifications over
/// its own lock screen.
fn waiting(cards: &[PersonInboxCard], locked: bool) -> Vec<Waiting> {
    cards
        .iter()
        .filter(|card| is_banner_worthy(card))
        .map(|card| {
            let text = if locked {
                kind_text(card)
            } else {
                shell_text(card)
            };
            Waiting {
                card_id: card.card_id.clone(),
                text,
                alert: shell_alert(card),
                arrived_ms: card_created_at_ms(card),
                folds: matches!(&card.body, PersonInboxCardBody::Notice(notice) if notice.folded > 0),
            }
        })
        .collect()
}

fn kind_text(card: &PersonInboxCard) -> ShellText {
    let (summary, body) = lock_screen_text(lock_screen_kind(card));
    ShellText {
        summary: summary.to_owned(),
        body: body.to_owned(),
    }
}

/// What a kernel keeps for the next one: the shell id of each card the shell shows, and the
/// notification service that numbered them (another service numbers its own notifications, and
/// its ids may be another app's).
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KeptIds {
    service: String,
    ids: BTreeMap<String, u32>,
}

/// The shell id of each card the shell shows, as the next kernel needs them.
fn shell_ids(shown: &BTreeMap<String, Shown>) -> BTreeMap<String, u32> {
    shown
        .iter()
        .filter_map(|(card_id, card)| Some((card_id.clone(), card.id?)))
        .collect()
}

/// A shell and what it shows of the owner's Inbox.
pub struct InboxOnShell {
    shell: Shell,
    shown: BTreeMap<String, Shown>,
    /// The notification service the ids belong to; `None` when the bus does not say.
    service: Option<String>,
    kept: KeptIds,
}

impl KernelRuntimeState {
    /// Populates `do_not_disturb` and (when locked, not in DND, and requested by an owner
    /// terminal) generic summaries of banner-worthy Inbox cards onto `LockState.cards`: each card
    /// carries its kind and time, never its own words, and its id is hashed so raw user/thread
    /// ids never leak.
    pub async fn populate_lock_screen_cards(&self, lock: &mut LockState, include_cards: bool) {
        let do_not_disturb = self.device_services().do_not_disturb().await;
        lock.do_not_disturb = do_not_disturb;
        if !include_cards || !lock.locked || do_not_disturb {
            lock.cards.clear();
            return;
        }
        let Some((cards, _)) = self.owner_inbox_cards() else {
            lock.cards.clear();
            return;
        };
        let call_agent = self.owner_call_agent_ref();
        let mut projected: Vec<LockScreenCard> = cards
            .iter()
            .filter(|card| {
                is_banner_worthy(card)
                    && !matches!(
                        &card.body,
                        PersonInboxCardBody::NeedsYou { interaction }
                            if interaction.card_type()
                                == crate::runtime::state::call_tools::HAND_OVER_CARD_TYPE
                    )
            })
            .map(|card| {
                let kind = lock_screen_kind(card);
                let (title, body) = lock_screen_text(kind);
                LockScreenCard {
                    card_id: opaque_lock_card_id(&card.card_id),
                    kind,
                    origin_label: lock_screen_origin_label(card, call_agent.as_ref()),
                    title: title.to_owned(),
                    body: body.to_owned(),
                    created_at_ms: card_created_at_ms(card),
                }
            })
            .collect();
        projected.sort_by(|a, b| {
            b.created_at_ms
                .cmp(&a.created_at_ms)
                .then_with(|| a.card_id.cmp(&b.card_id))
        });
        lock.cards = projected;
    }

    /// Runs for as long as the kernel does on a machine with a session bus, and ends at once on
    /// a machine without one.
    pub async fn run_shell_notifications(&self) {
        match self.device_services().shell().await {
            Some(shell) => self.keep_showing(self.inbox_on_shell(shell).await).await,
            None => crate::logging::debug_with_fields(
                LOG_COMPONENT,
                "no session bus: the Inbox is not shown by a shell",
                serde_json::json!({}),
            ),
        }
    }

    /// A kernel that starts under a running shell shows what arrives from now on. The shell may
    /// still show what the kernel before it sent: when it is the same notification service, each
    /// card whose shell id that kernel kept is replaced in place with the words for now (its
    /// words then are not known) or closed when it no longer waits, and the other cards that wait
    /// count as shown. When the ids are not this service's (another boot or shell, a service the
    /// bus does not name, or a kept file that is not `{service, ids}`), they are dropped without
    /// a close or a replace, and that shell, which never showed the waiting cards, is shown each
    /// as a new arrival. A first start keeps nothing and counts the waiting cards as shown. A
    /// shell that starts later has nothing, and is shown everything that waits then.
    pub async fn inbox_on_shell(&self, shell: Shell) -> InboxOnShell {
        let mut shown = BTreeMap::new();
        let service = shell.service_instance().await;
        let loaded = self
            .device_services()
            .shell_notification_ids::<KeptIds>()
            .await;
        let kept = match &loaded {
            Some(Ok(kept)) => kept.clone(),
            _ => KeptIds::default(),
        };
        let reused = match loaded {
            None => Some(BTreeMap::new()),
            Some(Ok(kept)) if service.as_deref() == Some(kept.service.as_str()) => Some(kept.ids),
            Some(Ok(_)) => {
                crate::logging::info_with_fields(
                    LOG_COMPONENT,
                    "kept shell notification ids belong to another notification service: dropped",
                    serde_json::json!({}),
                );
                None
            }
            Some(Err(why)) => {
                crate::logging::warn_with_fields(
                    LOG_COMPONENT,
                    "kept shell notification ids are not {service, ids}: dropped",
                    serde_json::json!({"why": why}),
                );
                None
            }
        };
        if shell.present() {
            let (cards, _) = self.owner_inbox_cards().unwrap_or_default();
            if let Some(ids) = reused {
                for card in waiting(&cards, self.device_services().is_locked()) {
                    let shown_card = Shown {
                        id: None,
                        text: card.text,
                        arrived_ms: card.arrived_ms,
                    };
                    shown.insert(card.card_id, shown_card);
                }
                for (card_id, id) in ids {
                    // Its words then are not known, so the first pass replaces them silently.
                    // Its arrival is taken as the card's own now: only a later arrival alerts.
                    let unknown = ShellText {
                        summary: String::new(),
                        body: String::new(),
                    };
                    let arrived_ms = shown.get(&card_id).map_or(0, |card| card.arrived_ms);
                    shown.insert(
                        card_id,
                        Shown {
                            id: Some(id),
                            text: unknown,
                            arrived_ms,
                        },
                    );
                }
            }
        }
        InboxOnShell {
            shell,
            shown,
            service,
            kept,
        }
    }

    /// Keeps the shell showing the owner's waiting cards until the session bus is gone.
    pub async fn keep_showing(&self, view: InboxOnShell) {
        let InboxOnShell {
            mut shell,
            mut shown,
            mut service,
            mut kept,
        } = view;
        // Locking and unlocking change the words the shell may show, so they read again.
        let mut lock_changes = self.device_services().subscribe_lock_changes();
        loop {
            self.keep_shell_ids(&service, &shown, &mut kept).await;
            if !shell.present() {
                // Nothing is read for a shell that is not there.
                if shell.presence_changed().await.is_none() {
                    return;
                }
                shown.clear();
                service = shell.service_instance().await;
                continue;
            }
            let inbox_seen = self.person_inbox_change_sequence();
            let sessions_seen = self.session_projection_change_sequence();
            // A read that failed leaves the shell as it is; the next change reads again.
            let read_at_ms = unix_epoch_ms();
            let cards = self.owner_inbox_cards();
            if let Some((cards, held_by_agents)) = &cards {
                let arrival = |card: &PersonInboxCard| match &card.body {
                    PersonInboxCardBody::Notice(notice) => notice.created_at_ms,
                    PersonInboxCardBody::NeedsYou { interaction } => interaction.requested_at_ms(),
                };
                let oldest = cards.iter().map(arrival).fold(read_at_ms, u64::min);
                let periods = self.device_services().quiet_periods_ms(oldest).await;
                let quiet = cards
                    .iter()
                    .filter(|card| periods.iter().any(|period| period.contains(&arrival(card))))
                    .map(|card| card.card_id.as_str())
                    .collect();
                let locked = self.device_services().is_locked();
                self.show_waiting(
                    &mut shell,
                    &mut shown,
                    &service,
                    &mut kept,
                    InboxRead {
                        waiting: waiting(cards, locked),
                        quiet,
                        held_by_agents,
                    },
                )
                .await;
            }
            let snooze_ends = cards
                .iter()
                .flat_map(|(cards, _)| cards)
                .filter_map(|card| card.snoozed_until_ms)
                .min()
                .map(|until_ms| Duration::from_millis(until_ms.saturating_sub(unix_epoch_ms())));
            tokio::select! {
                () = self.wait_for_person_inbox_change_after(inbox_seen) => {}
                () = self.wait_for_session_projection_change_after(sessions_seen) => {}
                Ok(()) = lock_changes.changed() => {}
                () = async {
                    match snooze_ends {
                        Some(left) => tokio::time::sleep(left).await,
                        None => std::future::pending().await,
                    }
                } => {}
                presence = shell.presence_changed() => {
                    if presence.is_none() {
                        return;
                    }
                    shown.clear();
                    service = shell.service_instance().await;
                    continue;
                }
            }
            tokio::time::sleep(SETTLE).await;
        }
    }

    /// Brings what `shell` shows to what waits in `read`, persisting each shell notification id on disk
    /// right after `shell.show` and before `alert_locked_device` so a restart mid-alert cannot
    /// lose track of a shown notification.
    async fn show_waiting(
        &self,
        shell: &mut Shell,
        shown: &mut BTreeMap<String, Shown>,
        service: &Option<String>,
        kept: &mut KeptIds,
        read: InboxRead<'_>,
    ) {
        for step in steps(shown, &read.waiting) {
            match step {
                Step::Show {
                    card_id,
                    replaces,
                    text,
                    alert,
                    arrives,
                    arrived_ms,
                } => {
                    // A card the shell did not take is not offered again: the Inbox has it,
                    // and a shell that does not answer would be asked forever.
                    // Remember quiet cards too, so ending Do not disturb never replays them. A
                    // quiet card the shell already shows still gets its new words (locking must
                    // take a card's words off the lock screen): only an alert is held back, and a
                    // replacement never alerts.
                    // A card that arrived again (a second text in a thread) wakes and sounds like a
                    // new one, in place of its notification; Do Not Disturb holds that back too.
                    let quiet = read.quiet.contains(card_id.as_str());
                    let id = if quiet && replaces.is_none() {
                        None
                    } else {
                        shell.show(replaces, &text.summary, &text.body, alert).await
                    };
                    // A replacement the shell did not take leaves the card as it was shown, so the
                    // next change tries again (the old words may still be on a locked screen).
                    if id.is_some() || replaces.is_none() {
                        shown.insert(
                            card_id,
                            Shown {
                                id,
                                text,
                                arrived_ms,
                            },
                        );
                        self.keep_shell_ids(service, shown, kept).await;
                    }
                    if arrives && !quiet && id.is_some() {
                        shell.alert_locked_device(alert).await;
                    }
                }
                Step::Close { card_id, id } => {
                    if let Some(id) = id {
                        shell.close(id).await;
                    }
                    // A question that went back to the agent holding it may return: it has had
                    // its one notification.
                    match shown.get_mut(&card_id) {
                        Some(card) if read.held_by_agents.contains(&card_id) => card.id = None,
                        _ => {
                            shown.remove(&card_id);
                        }
                    }
                    self.keep_shell_ids(service, shown, kept).await;
                }
            }
        }
    }

    /// Saves the shell ids of `shown`, with the service they belong to, when they changed
    /// since `kept`.
    async fn keep_shell_ids(
        &self,
        service: &Option<String>,
        shown: &BTreeMap<String, Shown>,
        kept: &mut KeptIds,
    ) {
        let now = KeptIds {
            service: service.clone().unwrap_or_default(),
            ids: shell_ids(shown),
        };
        if now != *kept {
            self.device_services()
                .save_shell_notification_ids(&now)
                .await;
            *kept = now;
        }
    }

    /// The Inbox of the kernel's owner, as their own client reads it, and the open questions
    /// it leaves to the agents holding them; `None` when the read failed, which is logged.
    fn owner_inbox_cards(
        &self,
    ) -> Option<(Vec<PersonInboxCard>, std::collections::HashSet<String>)> {
        let caller = KernelCaller {
            user_id: Some(self.kernel_owner_user_id()),
            ..KernelCaller::for_source(&KernelCommandSource::DaemonBackground)
        };
        // Read before the Inbox: a decision only moves up, so a card missing below because an
        // agent holds it is among these.
        let mut held = self
            .owned
            .cards_agents_hold(&self.list_inbox_session_snapshots());
        match crate::runtime::person_inbox::execute_person_inbox_request(self, &caller) {
            Ok(LocalDaemonResponse::PersonInbox { cards, .. }) => {
                // One the Inbox lists is the person's to snooze, and notifies again after that.
                for card in &cards {
                    held.remove(&card.card_id);
                }
                Some((cards, held))
            }
            Ok(_) => None,
            Err(error) => {
                // The failure's code only: its text could quote a card.
                let code = crate::transport::kernel_protocol::map_kernel_error(&error).code;
                crate::logging::warn_with_fields(
                    LOG_COMPONENT,
                    "the owner's Inbox could not be read for the shell",
                    serde_json::json!({"error": code}),
                );
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::PersonInboxPriority;

    fn text(summary: &str) -> ShellText {
        ShellText {
            summary: summary.into(),
            body: String::new(),
        }
    }

    fn shown(cards: &[(&str, Option<u32>, &str)]) -> BTreeMap<String, Shown> {
        cards
            .iter()
            .map(|(card_id, id, summary)| {
                let text = text(summary);
                let card = Shown {
                    id: *id,
                    text,
                    arrived_ms: 1,
                };
                ((*card_id).to_owned(), card)
            })
            .collect()
    }

    fn waiting(cards: &[(&str, &str)]) -> Vec<Waiting> {
        cards
            .iter()
            .map(|(card_id, summary)| Waiting {
                card_id: (*card_id).to_owned(),
                text: text(summary),
                alert: ShellAlert::notice(),
                arrived_ms: 1,
                folds: false,
            })
            .collect()
    }

    #[test]
    fn a_card_that_arrives_again_replaces_its_notification_as_a_new_arrival() {
        let mut again = waiting(&[("sms-thread", "New message")]);
        again[0].arrived_ms = 2;
        assert_eq!(
            steps(&shown(&[("sms-thread", Some(7), "New message")]), &again),
            vec![Step::Show {
                card_id: "sms-thread".into(),
                replaces: Some(7),
                text: text("New message"),
                alert: ShellAlert::notice(),
                arrives: true,
                arrived_ms: 2,
            }]
        );
        assert!(
            steps(
                &shown(&[("sms-thread", Some(7), "New message")]),
                &waiting(&[("sms-thread", "New message")])
            )
            .is_empty(),
            "the same arrival in the same words asks nothing of the shell"
        );
    }

    #[test]
    fn a_folded_repeat_replaces_its_notification_silently() {
        let mut fold = waiting(&[("noisy", "Reviewer sent 3 more notifications")]);
        fold[0].arrived_ms = 2;
        fold[0].folds = true;
        assert_eq!(
            steps(
                &shown(&[("noisy", Some(9), "Reviewer sent 2 more notifications")]),
                &fold
            ),
            vec![Step::Show {
                card_id: "noisy".into(),
                replaces: Some(9),
                text: text("Reviewer sent 3 more notifications"),
                alert: ShellAlert::notice(),
                arrives: false,
                arrived_ms: 2,
            }]
        );
    }

    #[test]
    fn a_new_card_is_shown_and_an_unchanged_one_is_left_alone() {
        let steps = steps(
            &shown(&[("old", Some(4), "Old")]),
            &waiting(&[("old", "Old"), ("new", "New")]),
        );

        assert_eq!(
            steps,
            vec![Step::Show {
                card_id: "new".into(),
                replaces: None,
                text: text("New"),
                alert: ShellAlert::notice(),
                arrives: true,
                arrived_ms: 1,
            }]
        );
    }

    #[test]
    fn a_card_whose_text_changed_replaces_its_own_notification() {
        let steps = steps(
            &shown(&[("noisy", Some(9), "Build failed")]),
            &waiting(&[("noisy", "Reviewer sent 3 more notifications")]),
        );

        assert_eq!(
            steps,
            vec![Step::Show {
                card_id: "noisy".into(),
                replaces: Some(9),
                text: text("Reviewer sent 3 more notifications"),
                alert: ShellAlert::notice(),
                arrives: false,
                arrived_ms: 1,
            }]
        );
    }

    #[test]
    fn unread_normal_and_high_notices_and_needs_you_are_banner_worthy_while_read_and_snoozed_are_not(
    ) {
        let mk_notice = |origin: crate::local::PersonInboxNoticeOrigin,
                         agent_id: &str,
                         priority: PersonInboxPriority,
                         card_type: &str,
                         read: bool,
                         snoozed_until_ms: Option<u64>| PersonInboxCard {
            card_id: format!("n-{origin:?}-{card_type}-{priority:?}-{read}"),
            session_id: "sess-1".into(),
            snoozed_until_ms,
            origin: crate::local::PersonInboxCardOriginInfo {
                kind: crate::local::PersonInboxCardOriginKind::Chariox,
                label: "Chariox".into(),
                app_id: None,
                app_name: None,
                agent_id: None,
                agent_name: None,
                room_title: None,
                item_target: None,
            },
            delivery: crate::local::PersonInboxDelivery::BannerAndSound,
            body: PersonInboxCardBody::Notice(crate::local::PersonInboxNotice {
                card_type: card_type.into(),
                agent_id: agent_id.into(),
                agent_name: Some("Helper".into()),
                title: "Update".into(),
                body: Some("Details".into()),
                link: None,
                origin,
                action: None,
                priority,
                created_at_ms: 1,
                read,
                seen_at_ms: None,
                folded: 0,
            }),
        };
        assert!(is_banner_worthy(&mk_notice(
            crate::local::PersonInboxNoticeOrigin::Agent,
            "agent-1",
            PersonInboxPriority::Normal,
            "agent_notice",
            false,
            None,
        )));
        assert!(!is_banner_worthy(&mk_notice(
            crate::local::PersonInboxNoticeOrigin::Agent,
            "agent-1",
            PersonInboxPriority::Normal,
            "agent_notice",
            true,
            None,
        )));
        assert!(is_banner_worthy(&mk_notice(
            crate::local::PersonInboxNoticeOrigin::Kernel,
            "app-notify:inst-todo",
            PersonInboxPriority::Normal,
            "notify_person_notice_origin_agent",
            false,
            None,
        )));
        assert!(is_banner_worthy(&mk_notice(
            crate::local::PersonInboxNoticeOrigin::Kernel,
            "app:com.chariox.mail",
            PersonInboxPriority::Normal,
            "app_notification_notice_origin_app",
            false,
            None,
        )));
        assert!(!is_banner_worthy(&mk_notice(
            crate::local::PersonInboxNoticeOrigin::Kernel,
            "app-notify:inst-todo",
            PersonInboxPriority::Normal,
            "notify_person_notice_origin_agent",
            false,
            Some(99_999),
        )));
        assert!(is_banner_worthy(&mk_notice(
            crate::local::PersonInboxNoticeOrigin::Agent,
            "agent-1",
            PersonInboxPriority::High,
            "agent_notice",
            false,
            None,
        )));
        assert!(!is_banner_worthy(&mk_notice(
            crate::local::PersonInboxNoticeOrigin::Agent,
            "agent-1",
            PersonInboxPriority::High,
            "agent_notice",
            true,
            None,
        )));
        assert!(is_banner_worthy(&mk_notice(
            crate::local::PersonInboxNoticeOrigin::Kernel,
            "sms:thread-1",
            PersonInboxPriority::Normal,
            "incoming_sms_notice_origin_kernel",
            false,
            None,
        )));
        let needs_you = PersonInboxCard {
            card_id: "need-1".into(),
            session_id: "sess-1".into(),
            snoozed_until_ms: None,
            origin: crate::local::PersonInboxCardOriginInfo {
                kind: crate::local::PersonInboxCardOriginKind::Chariox,
                label: "Chariox".into(),
                app_id: None,
                app_name: None,
                agent_id: None,
                agent_name: None,
                room_title: None,
                item_target: None,
            },
            delivery: crate::local::PersonInboxDelivery::BannerAndSound,
            body: PersonInboxCardBody::NeedsYou {
                interaction: Box::new(crate::session::RuntimeInteraction::for_kernel_operation(
                    "need-1",
                    "op-1",
                    "Approve?",
                    "Confirm action",
                    Vec::new(),
                )),
            },
        };
        assert!(is_banner_worthy(&needs_you));
        assert_eq!(shell_alert(&needs_you), ShellAlert::needs_you());
    }

    #[test]
    fn a_card_that_no_longer_waits_is_closed_and_one_the_shell_never_took_is_only_forgotten() {
        let steps = steps(
            &shown(&[("answered", Some(2), "Allow?"), ("baseline", None, "Old")]),
            &[],
        );

        assert_eq!(
            steps,
            vec![
                Step::Close {
                    card_id: "answered".into(),
                    id: Some(2),
                },
                Step::Close {
                    card_id: "baseline".into(),
                    id: None,
                },
            ]
        );
    }

    #[test]
    fn text_for_the_shell_is_cut_and_carries_no_secret_shaped_text() {
        let long = "x".repeat(SUMMARY_MAX_CHARS + 50);
        let cut = bounded(&long, SUMMARY_MAX_CHARS);
        assert_eq!(cut.chars().count(), SUMMARY_MAX_CHARS + 1);
        assert!(cut.ends_with('\u{2026}'));

        let key = format!("sk-ant-api03-{}", "a".repeat(80));
        let told = bounded(&format!("Deploy failed with key {key}"), BODY_MAX_CHARS);
        assert!(!told.contains(&key), "{told}");
        assert!(told.starts_with("Deploy failed with key "));
    }

    #[test]
    fn sms_notice_and_reply_approval_do_not_leak_body_to_shell() {
        let sms_card = PersonInboxCard {
            card_id: "sms:owner:sms-thread-abc".into(),
            session_id: String::new(),
            snoozed_until_ms: None,
            origin: crate::local::PersonInboxCardOriginInfo {
                kind: crate::local::PersonInboxCardOriginKind::App,
                label: "Messages".into(),
                app_id: Some(crate::local::BUILTIN_MESSAGES_APP_ID.into()),
                app_name: Some("Messages".into()),
                agent_id: None,
                agent_name: None,
                room_title: None,
                item_target: None,
            },
            delivery: crate::local::PersonInboxDelivery::BannerAndSound,
            body: PersonInboxCardBody::Notice(crate::local::PersonInboxNotice {
                card_type: "incoming_sms_notice_origin_kernel".into(),
                agent_id: "sms:sms-thread-abc".into(),
                agent_name: None,
                title: "Message from Alice".into(),
                body: Some("Your bank code is 849201".into()),
                link: None,
                origin: crate::local::PersonInboxNoticeOrigin::Kernel,
                action: None,
                priority: crate::local::PersonInboxPriority::High,
                created_at_ms: 1,
                read: false,
                seen_at_ms: None,
                folded: 0,
            }),
        };
        let rendered = shell_text(&sms_card);
        assert_eq!(rendered.summary, "New message");
        assert_eq!(rendered.body, "Unlock to view");
        assert!(!rendered.summary.contains("Alice"));
        assert!(!rendered.body.contains("849201"));

        let approval_card = PersonInboxCard {
            card_id: "sms-reply-123".into(),
            session_id: "sess-1".into(),
            snoozed_until_ms: None,
            origin: crate::local::PersonInboxCardOriginInfo {
                kind: crate::local::PersonInboxCardOriginKind::Chariox,
                label: "Chariox".into(),
                app_id: None,
                app_name: None,
                agent_id: None,
                agent_name: None,
                room_title: None,
                item_target: None,
            },
            delivery: crate::local::PersonInboxDelivery::BannerAndSound,
            body: PersonInboxCardBody::NeedsYou {
                interaction: Box::new(crate::session::RuntimeInteraction::for_kernel_operation(
                    "sms-reply-123",
                    "sms-reply:sms-reply-123",
                    "Send reply to Alice?",
                    "Meet at 7pm behind the station",
                    Vec::new(),
                )),
            },
        };
        let approval_rendered = shell_text(&approval_card);
        assert_eq!(approval_rendered.summary, "Message reply approval");
        assert_eq!(approval_rendered.body, "Unlock to review");
        assert!(!approval_rendered.body.contains("Meet at 7pm"));
    }

    #[test]
    fn waiting_filters_center_only_delivery_and_closes_when_switched_from_banner_and_sound() {
        let mk_card = |card_id: &str, title: &str, delivery: crate::local::PersonInboxDelivery| {
            PersonInboxCard {
                card_id: card_id.into(),
                session_id: String::new(),
                snoozed_until_ms: None,
                origin: crate::local::PersonInboxCardOriginInfo {
                    kind: crate::local::PersonInboxCardOriginKind::App,
                    label: "ToDo".into(),
                    app_id: Some("com.chariox.todo".into()),
                    app_name: Some("ToDo".into()),
                    agent_id: Some("app-notify:inst-todo".into()),
                    agent_name: None,
                    room_title: None,
                    item_target: None,
                },
                delivery,
                body: PersonInboxCardBody::Notice(crate::local::PersonInboxNotice {
                    card_type: "notify_person_notice_origin_agent".into(),
                    agent_id: "app-notify:inst-todo".into(),
                    agent_name: None,
                    title: title.into(),
                    body: Some("Reminder due now".into()),
                    link: None,
                    origin: crate::local::PersonInboxNoticeOrigin::Kernel,
                    action: None,
                    priority: crate::local::PersonInboxPriority::Normal,
                    created_at_ms: 1,
                    read: false,
                    seen_at_ms: None,
                    folded: 0,
                }),
            }
        };

        let quiet_todo = mk_card(
            "todo-quiet",
            "ToDo: Quiet",
            crate::local::PersonInboxDelivery::CenterOnly,
        );
        let loud_todo = mk_card(
            "todo-loud",
            "ToDo: Buy milk",
            crate::local::PersonInboxDelivery::BannerAndSound,
        );

        let initial = super::waiting(&[quiet_todo.clone(), loud_todo.clone()], false);
        assert_eq!(initial.len(), 1, "CenterOnly notice must stay off OS shell");
        assert_eq!(initial[0].card_id, "todo-loud");

        // Once shown on the OS shell, switching the App to CenterOnly closes the shell notification.
        let mut currently_shown = BTreeMap::new();
        currently_shown.insert(
            "todo-loud".to_owned(),
            Shown {
                id: Some(42),
                text: initial[0].text.clone(),
                arrived_ms: initial[0].arrived_ms,
            },
        );
        let switched_to_center = mk_card(
            "todo-loud",
            "ToDo: Buy milk",
            crate::local::PersonInboxDelivery::CenterOnly,
        );
        let close_steps = steps(
            &currently_shown,
            &super::waiting(&[quiet_todo, switched_to_center], false),
        );
        assert_eq!(
            close_steps,
            vec![Step::Close {
                card_id: "todo-loud".to_owned(),
                id: Some(42),
            }]
        );
    }

    #[test]
    fn lock_screen_origin_label_exposes_non_pii_sources_and_omits_private_room_or_custom_names() {
        let mk_card = |session_id: &str,
                       origin: crate::local::PersonInboxCardOriginInfo|
         -> PersonInboxCard {
            PersonInboxCard {
                card_id: "card-1".into(),
                session_id: session_id.into(),
                snoozed_until_ms: None,
                origin,
                delivery: crate::local::PersonInboxDelivery::BannerAndSound,
                body: PersonInboxCardBody::Notice(crate::local::PersonInboxNotice {
                    card_type: "agent_notice".into(),
                    agent_id: "agent-1".into(),
                    agent_name: Some("Private Alias".into()),
                    title: "Secret title".into(),
                    body: Some("Secret body".into()),
                    link: None,
                    origin: crate::local::PersonInboxNoticeOrigin::Agent,
                    action: None,
                    priority: PersonInboxPriority::High,
                    created_at_ms: 1,
                    read: false,
                    seen_at_ms: None,
                    folded: 0,
                }),
            }
        };

        let call_agent = crate::calls::CallAgentRef {
            session_id: "sess-phone".into(),
            agent_id: "agent-call".into(),
        };

        // Installed App card carries sanitized App display name (control chars stripped, capped at 80 chars).
        let app_card = mk_card(
            "",
            crate::local::PersonInboxCardOriginInfo {
                kind: crate::local::PersonInboxCardOriginKind::App,
                label: "Mail".into(),
                app_id: Some(crate::local::BUILTIN_MAIL_APP_ID.into()),
                app_name: Some("  Mail\n\x07 ".into()),
                agent_id: None,
                agent_name: None,
                room_title: None,
                item_target: None,
            },
        );
        assert_eq!(
            lock_screen_origin_label(&app_card, Some(&call_agent)).as_deref(),
            Some("Mail")
        );

        let long_app_card = mk_card(
            "",
            crate::local::PersonInboxCardOriginInfo {
                kind: crate::local::PersonInboxCardOriginKind::App,
                label: "LongApp".into(),
                app_id: Some("com.example.long".into()),
                app_name: Some("A".repeat(120)),
                agent_id: None,
                agent_name: None,
                room_title: None,
                item_target: None,
            },
        );
        assert_eq!(
            lock_screen_origin_label(&long_app_card, Some(&call_agent))
                .as_deref()
                .map(|s| s.chars().count()),
            Some(80)
        );

        // Blank App display name omits origin_label.
        let blank_app_card = mk_card(
            "",
            crate::local::PersonInboxCardOriginInfo {
                kind: crate::local::PersonInboxCardOriginKind::App,
                label: "Blank".into(),
                app_id: Some("com.example.blank".into()),
                app_name: Some(" \t\n ".into()),
                agent_id: None,
                agent_name: None,
                room_title: None,
                item_target: None,
            },
        );
        assert_eq!(
            lock_screen_origin_label(&blank_app_card, Some(&call_agent)),
            None
        );

        // Custom-named Assistant always uses fixed non-PII "Assistant".
        let assistant_card = mk_card(
            "sess-assistant",
            crate::local::PersonInboxCardOriginInfo {
                kind: crate::local::PersonInboxCardOriginKind::Assistant,
                label: "Dr. Smith Divorce Counsel".into(),
                app_id: None,
                app_name: None,
                agent_id: Some("agent-asst".into()),
                agent_name: Some("Dr. Smith Divorce Counsel".into()),
                room_title: Some("Private Thread".into()),
                item_target: None,
            },
        );
        assert_eq!(
            lock_screen_origin_label(&assistant_card, Some(&call_agent)).as_deref(),
            Some("Assistant")
        );

        // Bound Call agent uses fixed non-PII "Call agent" (never its Room title).
        let bound_call_card = mk_card(
            "sess-phone",
            crate::local::PersonInboxCardOriginInfo {
                kind: crate::local::PersonInboxCardOriginKind::RoomAgent,
                label: "Call agent · phone-room-secret".into(),
                app_id: None,
                app_name: None,
                agent_id: Some("agent-call".into()),
                agent_name: Some("Call agent".into()),
                room_title: Some("phone-room-secret".into()),
                item_target: None,
            },
        );
        assert_eq!(
            lock_screen_origin_label(&bound_call_card, Some(&call_agent)).as_deref(),
            Some("Call agent")
        );

        // Unrelated RoomAgent (even if its alias is "Call agent") omits origin_label.
        let spoofed_room_card = mk_card(
            "sess-other",
            crate::local::PersonInboxCardOriginInfo {
                kind: crate::local::PersonInboxCardOriginKind::RoomAgent,
                label: "Call agent · Divorce Room".into(),
                app_id: None,
                app_name: None,
                agent_id: Some("agent-call".into()),
                agent_name: Some("Call agent".into()),
                room_title: Some("Divorce Room".into()),
                item_target: None,
            },
        );
        assert_eq!(
            lock_screen_origin_label(&spoofed_room_card, Some(&call_agent)),
            None
        );

        // Chariox cards omit origin_label even if origin.label has an asker name.
        let chariox_card = mk_card(
            "",
            crate::local::PersonInboxCardOriginInfo {
                kind: crate::local::PersonInboxCardOriginKind::Chariox,
                label: "Alice Private Asker".into(),
                app_id: None,
                app_name: None,
                agent_id: None,
                agent_name: Some("Alice Private Asker".into()),
                room_title: None,
                item_target: None,
            },
        );
        assert_eq!(
            lock_screen_origin_label(&chariox_card, Some(&call_agent)),
            None
        );
    }
}
