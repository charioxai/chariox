use super::*;

pub const BUILTIN_PHONE_APP_ID: &str = "builtin:phone";
pub const BUILTIN_MESSAGES_APP_ID: &str = "builtin:messages";
pub const BUILTIN_MAIL_APP_ID: &str = "com.chariox.mail";

/// The owner's Inbox on this kernel (docs/NOTIFICATION_CENTER_PLAN.md sections 4 and 17). Read
/// through the `person_inbox` kernel resource, whose snapshots are its change events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetPersonInboxRequest;

/// What kind of entity raised an Inbox card (row 1225 / plan section 17.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonInboxCardOriginKind {
    RoomAgent,
    Assistant,
    App,
    #[default]
    Chariox,
}

/// Structured tap target so any client (Notification Center or Row 1226 banner) opens the exact
/// Room, assistant, or App item that raised the card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PersonInboxItemTarget {
    OpenRoom {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
    },
    OpenAssistant {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    OpenPhone {
        kernel_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
    },
    OpenMessages {
        kernel_id: String,
        thread_id: String,
    },
    OpenApp {
        kernel_id: String,
        app_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_data: Option<serde_json::Value>,
    },
    OpenAccounts {
        kernel_id: String,
        provider: String,
        account_profile: String,
    },
}

/// Kernel-projected origin metadata for an Inbox card: every client shows this icon + label and
/// filters by `kind` (and `app_id` for Apps) without inferring origins client-side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersonInboxCardOriginInfo {
    pub kind: PersonInboxCardOriginKind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_target: Option<PersonInboxItemTarget>,
}

/// Whether a card interrupts the person (banner/sound/locked phone) or stays in the Center only.
/// Computed once by the kernel from card kind, priority, per-App rule, and origin mute so Web
/// banners and OS shell / locked phone agree (rows 1225 & 1226 / plan sections 17.1, 17.5, 17.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonInboxDelivery {
    BannerAndSound,
    #[default]
    CenterOnly,
}

/// Per-App notification rule stored durably in the kernel (row 1225 / plan section 17.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppNotificationRule {
    BannerAndSound,
    CenterOnly,
    Off,
}

impl AppNotificationRule {
    pub fn default_for_app(_app_id: &str) -> Self {
        Self::BannerAndSound
    }
}

/// Effective per-App notification setting projected alongside `PersonInbox`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppNotificationRuleEntry {
    pub app_id: String,
    pub display_name: String,
    pub rule: AppNotificationRule,
}

/// Sets one App's notification delivery rule (`Banner and sound`, `Center only`, or `Off`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetAppNotificationRuleRequest {
    pub app_id: String,
    pub rule: AppNotificationRule,
}

/// One card for the person, from one Room or App of theirs on this kernel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersonInboxCard {
    /// The interaction id of a needs-you card, the notice id of a for-your-information one.
    pub card_id: String,
    pub session_id: String,
    /// Hidden from the Inbox until then; a snoozed needs-you card still waits in its Room.
    pub snoozed_until_ms: Option<u64>,
    pub origin: PersonInboxCardOriginInfo,
    #[serde(default)]
    pub delivery: PersonInboxDelivery,
    pub body: PersonInboxCardBody,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
pub enum PersonInboxCardBody {
    /// A pending interaction of the Room, as the Room shows it, so answering it here or in the
    /// Room is the same `RespondToInteraction`.
    NeedsYou {
        interaction: Box<crate::session::RuntimeInteraction>,
    },
    /// What an agent told the person with `chariox.notify_person`; nothing waits on it.
    Notice(PersonInboxNotice),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersonInboxNotice {
    pub card_type: String,
    pub agent_id: String,
    /// The agent's name when the Inbox is read; none once the agent is gone.
    pub agent_name: Option<String>,
    pub title: String,
    pub body: Option<String>,
    /// A URL or a Chariox target the person can open.
    pub link: Option<String>,
    /// Who raised it: an agent the person asked to tell them (`chariox.notify_person`), or the
    /// kernel itself (an account to sign in to). Only the
    /// first is a requested notification; the second is something the person must act on.
    #[serde(default)]
    pub origin: PersonInboxNoticeOrigin,
    /// A kernel-owned action; ordinary agent notices cannot create one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<PersonInboxNoticeAction>,
    pub priority: PersonInboxPriority,
    pub created_at_ms: u64,
    pub read: bool,
    /// When the person first opened the Notification Center while this notice was visible. Seen
    /// notices leave after 24 hours; unseen notices leave after 7 days (row 1225 / section 17.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_at_ms: Option<u64>,
    /// 0 for one notice. n when the agent sent more notices than the rate limit allows and this
    /// card stands for the n notices past it: Noisy. `title` then reads "<agent> sent n more
    /// notifications" and `body` names the latest one.
    pub folded: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonInboxNoticeOrigin {
    #[default]
    Agent,
    Kernel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PersonInboxNoticeAction {
    ProviderSignIn {
        kernel_id: String,
        provider: String,
        account_profile: String,
        label: String,
    },
    OpenMessages {
        kernel_id: String,
        thread_id: String,
        label: String,
    },
    OpenPhone {
        kernel_id: String,
        call_id: String,
        label: String,
    },
    OpenApp {
        kernel_id: String,
        app_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_data: Option<serde_json::Value>,
        label: String,
    },
    /// Turns battery saving on at the machine `kernel_id`, whose battery is short. Only the
    /// device that is this machine asks its person; `dismiss_label` is what the card's
    /// Dismiss is called there.
    TurnOnBatterySaving {
        kernel_id: String,
        label: String,
        dismiss_label: String,
    },
    /// Signs out the device this card tells of: `InboxCardChange::SignOut` on the card.
    SignOutDevice { label: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonInboxPriority {
    #[default]
    Normal,
    /// Sorts first.
    High,
}

/// Whose cards a mute silences: one agent of one Room.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersonInboxOrigin {
    pub session_id: String,
    pub agent_id: String,
}

/// Read and dismiss apply to notices only; snooze to any card. The new state comes back as `PersonInbox`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetInboxCardStateRequest {
    pub card_ids: Vec<String>,
    pub change: InboxCardChange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum InboxCardChange {
    Read {
        read: bool,
    },
    /// Records `seen_at_ms` once when the person opens the Notification Center (24-hour seen
    /// retention window) without dismissing or clearing the notice on the spot (row 1225).
    Seen {},
    /// `None` brings the cards back now.
    Snooze {
        until_ms: Option<u64>,
    },
    /// Closes the notice for every client (individual dismiss or group Clear); needs-you cards
    /// leave when answered or dismissed.
    Dismiss {},
    /// Signs out the device that the person signed in with their phone and that this card tells of,
    /// then closes the card. Any other card refuses.
    SignOut {},
}

/// A muted origin's notices arrive read. Needs-you cards cannot be muted: an agent waits on them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetInboxMuteRequest {
    pub origin: PersonInboxOrigin,
    pub muted: bool,
}

/// Local 1041 (row 1247): the cards of this kernel's Inbox as the Notification Center lists
/// them, for an agent or the CLI acting for the person: snoozed cards hidden, each card with its
/// section, its group, its rank and the actions it takes. Every owned machine answers it through
/// the gateway (`kernel: "all"`); the caller merges the answers by `rank` and sends an action's
/// request unchanged to the card's kernel, so every rule stays here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListInboxCardsRequest {
    #[serde(default)]
    pub filter: InboxCardFilter,
}

/// Every field that is set narrows the list; an empty filter lists every shown card.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboxCardFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<PersonInboxCardOriginKind>,
    /// One App's cards (`origin.app_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<InboxSection>,
    /// Only what waits for the person: needs-you cards and unread notices.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unread: bool,
    /// These cards only, snoozed or not.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub card_ids: Vec<String>,
    /// Only the cards snoozed now, which the center hides until their time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub snoozed: bool,
}

/// The Notification Center section a card is listed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxSection {
    /// A pending decision, or a kernel notice the person must act on (sign in to an account).
    NeedsYou,
    /// An App's notification (Phone, Messages, Mail, an installed App).
    Apps,
    Information,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboxCardEntry {
    pub card: PersonInboxCard,
    pub section: InboxSection,
    /// The group the center shows it in under its machine: its Room, its App or "Machine
    /// access"; none for the machine itself. The caller names the machine as its gateway does
    /// (`Studio › Repo`), since only the gateway's name tells two kernels of one computer apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// The center's order over every machine: cards list by ascending rank (Needs you, then
    /// Apps, then the rest; high priority first; newest first).
    pub rank: [i64; 3],
    /// What can be done with it here, each with the request to send to this kernel.
    pub actions: Vec<InboxCardAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboxCardAction {
    /// `read`, `unread`, `dismiss`, or the id of a choice.
    pub id: String,
    pub label: String,
    pub run: InboxCardActionRun,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum InboxCardActionRun {
    /// Send `request` to the card's kernel; with `takes_reply`, the typed answer goes in its
    /// `custom_reply`.
    Send {
        request: Box<LocalDaemonRequest>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        takes_reply: bool,
    },
    /// Only the person does it, in Chariox: why.
    PersonOnly { reason: String },
}
