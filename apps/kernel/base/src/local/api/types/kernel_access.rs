// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

/// Protocol 402: how the kernel identified a connection, from the fixed
/// vocabulary of the kernel access plan (section 9.1). It is assigned when a
/// connection is admitted, recorded on its commands' caller and in traces, and
/// named by audit events such as `critical_approval.passkey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelConnectionClass {
    /// The kernel's local token on TCP loopback, or a relay client with a
    /// user id (web, remote TUI).
    Terminal,
    /// An OS-verified Unix socket peer holding a local-kernel access grant.
    ExternalAgent,
    /// An agent the kernel launched, by its per-run runtime MCP bearer.
    KernelAgent,
    /// The host controller of a managed or hosted worker, by
    /// `CHARIOX_KERNEL_LOCAL_AUTH_TOKEN(_FILE)`.
    Host,
    /// Another kernel or a hosted service, by its relay identity and keys.
    RelayPeer,
    /// Neither a token nor a grant.
    Unauthenticated,
}

impl KernelConnectionClass {
    /// An agent, inside or outside a Room, not a person's terminal.
    pub fn is_agent(self) -> bool {
        matches!(self, Self::KernelAgent | Self::ExternalAgent)
    }

    /// Whether a `passkey` from this class may reach verification. Only
    /// terminals may submit one.
    pub fn may_submit_passkey(self) -> bool {
        matches!(self, Self::Terminal)
    }
}

/// Protocol 403: what a passkey prompt asks the owner to authorize. Critical
/// approvals only, for now; `/sudo` and access grants add their kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PasskeyPromptKind {
    /// A kernel decision whose approve choice is marked `requires_passkey`.
    CriticalApproval,
    AccessGrant,
    AccessExtension,
    Sudo,
    /// Protocol 929: an outside agent asks for a Vault value; the approve choice is the secret.
    VaultSecret,
    /// An App install, update or reinstall waits for the owner's decision. It has no passkey and never
    /// expires: it stays until answered or cancelled, and `expires_at_ms` is `NEVER_EXPIRES_MS`.
    AppInstall,
}

/// The `expires_at_ms` of a prompt that waits until it is answered or withdrawn: the largest integer a
/// JavaScript client reads exactly.
pub const NEVER_EXPIRES_MS: u64 = 9_007_199_254_740_991;

/// The kernel's own account of the App an install prompt is about, derived from the verified package
/// and never from display text: `review` is the signed metadata (`appId`, `version`, `publisherId`,
/// `capabilities`, `authoritySet`, `actions`) the owner approves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInstallPresentation {
    /// The operation to read (`GetAppInstallOperation`) for the outcome after the owner approves.
    pub request_id: String,
    pub operation: AppInstallPromptOperation,
    pub review: serde_json::Value,
}

/// What a person-confirmed App action's card is about, written by the kernel from the
/// verified installed release. The preview beside it is the App's own: its component's pixels,
/// or, for an App whose backend serves its view, `preview` rows. The six words of the frame are
/// never App-supplied text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppConfirmationFrame {
    pub installation_id: String,
    pub app_id: String,
    pub app_name: String,
    pub publisher_id: String,
    pub publisher_name: String,
    pub action_name: String,
    /// What the App calls this kind of action; the switch in Settings has the same name.
    pub group_name: String,
    /// What the App says such an action does to the world. The card puts it into words.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub labels: std::collections::BTreeSet<chariox_app_package::v2::ActionLabel>,
    /// The exact input the kernel runs when the person confirms, formatted by the kernel:
    /// stable pretty JSON, as the agent supplied it, cut with a "N more bytes" note when large.
    /// Shown next to the App's preview; a client never rebuilds it.
    pub input: String,
    /// The App's own rows for this exact input, shown under the frame as the App's words.
    /// Present when no App Tab shows the preview; the kernel bounds them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Vec<AppConfirmationPreviewRow>>,
}

/// One time span on a backend-supplied preview row (`start_ms` < `end_ms`, epoch milliseconds;
/// `all_day` uses whole UTC days) so each screen renders the span in its own time zone and
/// language while `value` remains a readable fallback with explicit zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppConfirmationTimeRange {
    pub start_ms: i64,
    pub end_ms: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_day: bool,
}

/// One line of a backend-supplied preview: plain text, never markup, optionally backed by a
/// structured `time_range` for screen-local formatting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppConfirmationPreviewRow {
    pub label: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_range: Option<AppConfirmationTimeRange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppInstallPromptOperation {
    Install,
    Update,
    Reinstall,
}

/// Protocol 568: how long an access grant lasts. `UntilHolderExits` has no
/// deadline: the grant ends with the approved harness process, an explicit
/// revoke or a passkey rotation. It outlives a kernel restart while its
/// holder runs; a timed grant does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelAccessTerm {
    Minutes(u32),
    UntilHolderExits,
}

impl KernelAccessTerm {
    /// The approve answer's `custom_reply` that chooses `UntilHolderExits`.
    pub const UNTIL_EXIT_REPLY: &'static str = "until_exit";

    /// Reads the term an approve answer chose: minutes, or `until_exit`.
    pub fn from_reply(reply: &str) -> Option<Self> {
        if reply == Self::UNTIL_EXIT_REPLY {
            return Some(Self::UntilHolderExits);
        }
        reply.parse().ok().map(Self::Minutes)
    }
}

/// Protocol 403: a kernel-owned pending interaction that needs the Chariox
/// passkey, projected as a popup to every terminal connected as its owner,
/// attached to the session or not. Every field is what the kernel itself
/// established. It is answered with `RespondToInteraction` on `session_id`
/// and `interaction_id`: the approve choice with the passkey, or the refuse
/// choice without it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasskeyPrompt {
    /// MP-08 / MP-11 protocol 538: structured sudo decision presentation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sudo_request: Option<SudoRequestPresentation>,
    /// Protocol 470: present for access_grant/access_extension; absent on older kernels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester: Option<KernelAccessRequester>,
    pub kind: PasskeyPromptKind,
    /// Protocol 451: access decisions use `kernel-access`, a routing id without a session.
    pub session_id: String,
    /// The session's alias, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_alias: Option<String>,
    pub interaction_id: String,
    pub title: String,
    pub message: String,
    pub approve_choice_id: String,
    pub refuse_choice_id: String,
    pub requested_at_ms: u64,
    pub expires_at_ms: u64,
    /// Present for app_install prompts only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_install: Option<AppInstallPresentation>,
    /// Protocol 568: present for access_grant/access_extension, the term the popup
    /// starts on; the terminal may choose a different one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub term: Option<KernelAccessTerm>,
    /// Sudo windows only since protocol 568.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifetime_minutes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_lifetime_minutes: Option<u32>,
}

/// Protocol 470: OS-established identity of the grant holder, never display-text parsing.
/// Process start is an opaque decimal string to avoid JavaScript integer truncation
/// (Linux start ticks or macOS process unique ID); exec version is macOS's version,
/// zero on Linux. Harness identifies a configured executable, not vendor attestation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelAccessRequester {
    pub executable: String,
    pub pid: u32,
    pub process_start_id: String,
    pub process_exec_version: u32,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::provider::deserialize_optional_provider_harness"
    )]
    pub provider_harness: Option<String>,
}

/// Protocol 451: an OS-verified Unix peer asks for local-kernel access. No passkey or token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestKernelAccessRequest {
    /// Agent-supplied purpose, shown to the owner alongside the verified requester.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Protocol 938: None lets the kernel pick the holder from the peer's host ancestry. A pid
    /// is a host pid of the requester or one of its OS ancestors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_pid: Option<u32>,
    /// Protocol 568 replaces `lifetime_minutes`. None means the kernel's default.
    #[serde(default)]
    pub term: Option<KernelAccessTerm>,
    /// Protocol 938: answer `KernelAccessStatus` at once and let the kernel wait for the
    /// owner; the grant binds to the holder, so the requester may exit before the decision.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_wait: bool,
    /// Protocol 1040: request durable re-attach across restarts and reboots until revoked.
    /// Only valid for external agents (not Room agents) without a timed `--minutes` limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub durable: bool,
    /// Protocol 1040: re-attach only from an already-approved durable identity (or return the
    /// active grant if already covered); fail fast with `kernel_access_not_covered` instead of
    /// raising an owner approval card when not approved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reattach_only: bool,
}

/// Protocol 938: where a holder's access stands, by the identity the kernel resolves the same way
/// as `RequestKernelAccess`. Over the Unix socket only, and only for the caller's own chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetKernelAccessStatusRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_pid: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelAccessHolderState {
    Granted,
    Pending,
    /// The grant ended, or the owner refused or let the request time out: `reason` says which.
    Ended,
    NotRequested,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelAccessStatusReason {
    pub code: String,
    pub message: String,
}

/// Protocol 1040: one kernel an active access grant or owner-agent reach already covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelAccessCoveredKernel {
    pub kernel_id: String,
    pub name: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<GatewayKernelVia>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<GatewayKernelStatus>,
}

/// Protocol 938: one holder identity's access, never another process's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelAccessStatus {
    pub state: KernelAccessHolderState,
    pub holder_pid: u32,
    pub holder_executable: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::provider::deserialize_optional_provider_harness"
    )]
    pub holder_harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<KernelAccessGrant>,
    /// Protocol 1012: the targets and notification sources the granted holder's event
    /// subscription follows. Zero is a grant that follows nothing; absent without a grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<KernelAccessStatusReason>,
    /// Protocol 1040: the kernels this grant or owner-agent reach already covers
    /// (this kernel and every owner/paired/managed kernel reached through the gateway),
    /// with why each is covered. Absent when access is not granted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kernels: Vec<KernelAccessCoveredKernel>,
}

/// Protocol 641: a process the grant already covers asks the grant to go on covering a
/// background process it started, by identity, after that process's parent is gone. Over the
/// Unix socket only. A process that forks twice changes its pid and can't be named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoverKernelAccessProcessRequest {
    pub pid: u32,
    /// The process start time the caller saw; the request is refused if the pid now has another.
    #[serde(default)]
    pub start: Option<u64>,
}

/// Protocol 641: a process a grant covers by name: its pid, start time and executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoveredProcess {
    pub pid: u32,
    pub start: u64,
    pub executable: String,
}

/// Protocol 1040 (row 819): a covered agent covers a scheduled job it set up
/// (launchd, cron, systemd timer) under its grant or reach identity. Over the
/// Unix socket only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoverKernelAccessJobRequest {
    pub name: String,
}

/// Protocol 1040 (row 819): a scheduled job covered by a grant or reach identity.
/// `file` is the mode-0600 file the scheduled job passes via `CHARIOX_ACCESS_JOB_FILE`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoveredJob {
    pub job_id: String,
    pub name: String,
    pub file: String,
}

/// Protocol 1040 (row 819): public metadata of a covered scheduled job listed on a grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoveredJobSummary {
    pub job_id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListKernelAccessGrantsRequest {}

/// Row 551: no field; the kernel that receives it restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestartKernelRequest {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevokeKernelAccessGrantRequest {
    /// None revokes all grants owned by the caller's user.
    pub grant_id: Option<String>,
}

/// Public metadata only. This id is a revoke handle, never an access credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelAccessGrant {
    pub grant_id: String,
    pub owner_user_id: String,
    pub holder_pid: u32,
    pub holder_executable: String,
    /// Which provider's harness the holder is, when the kernel can tell by the
    /// exact executable it is configured to run (display only; clients show it
    /// instead of an install-path name such as a version number).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::provider::deserialize_optional_provider_harness"
    )]
    pub holder_harness: Option<String>,
    /// Protocol 568 replaces `lifetime_minutes`.
    pub term: KernelAccessTerm,
    /// Absent for `UntilHolderExits`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
    /// Protocol 641: the live background processes the grant covers by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covered: Vec<CoveredProcess>,
    /// Protocol 1041 (row 819): the scheduled jobs the grant covers by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covered_jobs: Vec<CoveredJobSummary>,
    /// Protocol 1040: the durable identity that backs this grant when durable re-attach is approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub durable_identity_id: Option<String>,
}

/// Protocol 1040: an owner-approved external agent identity that may re-attach after restarts
/// and host reboots without a new owner popup, until revoked or the Vault passkey changes.
/// Public metadata only; never a bearer credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DurableKernelAccessIdentity {
    pub identity_id: String,
    pub owner_user_id: String,
    pub holder_executable: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::provider::deserialize_optional_provider_harness"
    )]
    pub holder_harness: Option<String>,
    pub approved_at_ms: u64,
}

/// Protocol 1012: the caller's owner's open cards, for a terminal or an external agent's grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListOwnerInteractionsRequest {}

/// One open card of the owner, as an external agent may act on it for them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerInteraction {
    /// The card's Room, answered with `RespondToInteraction`. Absent for a card outside any Room
    /// (an App's host offer while a user view is open), answered with `AnswerUserDomainInteraction`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub interaction_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub message: String,
    pub choices: Vec<OwnerInteractionChoice>,
    /// The choice that takes a text reply (`custom_reply`), when the card asks for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_choice_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_choice_description: Option<String>,
    /// Why only the person answers this card; absent when an external agent may answer it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person_only: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerInteractionChoice {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Protocol 415: a grant holder requests a human-authorized turn. Identity and
/// session are resolved by the kernel; credentials are never accepted here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestKernelSudoRequest {
    pub agent_id: String,
    pub prompt: String,
}

/// Protocol 569: an origin kernel tells a sudo target that the grant behind its forwarded
/// request is still live. Only a request that names its origin (`on_behalf_of`) is accepted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenewKernelSudoRequesterRequest {}

/// Protocol 413: public attribution for an ephemeral sudo authorization.
/// `entry_id` is a revoke handle, never a credential. Protocol 484 makes it a
/// finite window bound to one owner-authorized task (MP-08/MP-10/MP-11 A04).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelSudoTurn {
    pub entry_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub owner_user_id: String,
    pub terminal_id: String,
    /// Protocol 415: OS-established requester attribution for external entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester: Option<KernelAccessGrant>,
    /// The current (or last) elevated turn; `None` while authorization is pending.
    pub prompt_id: Option<String>,
    pub provider_run_id: Option<String>,
    /// Protocol 484: the owner-authorized work this window covers.
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub duration_minutes: u32,
    /// Wall-clock display only; authority uses the kernel's monotonic deadline.
    #[serde(default)]
    pub expires_at_ms: Option<u64>,
    /// Increments on each fresh-passkey extension; Extend must name it.
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub warning_sent: bool,
    /// Kernel memory only: a restored or deserialized entry is never live.
    #[serde(skip)]
    pub deadline: Option<std::time::Instant>,
    /// Kernel memory only (A10): the execution lease the window was granted
    /// on, `None` for a local agent. Any other placement ends the window.
    #[serde(skip)]
    pub placement: Option<String>,
    /// Kernel memory only (row 569): what the owner's own `/sudo` prompt named about the account's
    /// machine limits, parsed once when it was submitted. Never read from display text.
    #[serde(skip)]
    pub limit_grant: Option<crate::boundary_types::LimitGrant>,
}

/// Protocol 484: the host asks to extend a live sudo window. The kernel opens
/// one passkey interaction; the new expiry is verification time plus the
/// selected duration (at most 8 hours), never banked time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtendKernelSudoRequest {
    pub session_id: String,
    pub attachment_id: String,
    pub entry_id: String,
    pub revision: u64,
}

/// Protocol 538: presentation only; the pending interaction remains the authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SudoRequestPresentation {
    pub requester_name: String,
    pub agent_name: String,
    pub session_name: String,
    pub task_summary: String,
    pub task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_id: Option<String>,
    pub terminal_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PasskeyPromptClosureReason {
    Expired,
    Answered,
    Revoked,
}

/// Protocol 538: an authoritative delta for a prompt previously projected on this subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasskeyPromptClosure {
    pub session_id: String,
    pub interaction_id: String,
    pub kind: PasskeyPromptKind,
    pub expires_at_ms: u64,
    pub reason: PasskeyPromptClosureReason,
}
