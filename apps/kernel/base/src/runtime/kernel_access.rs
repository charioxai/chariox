//! Process-bound access policy. Grants contain no transferable credential.
pub mod process;
pub mod requester;
mod sudo_request;
pub use sudo_request::SudoRequestFailure;
/// Routing identity for kernel-wide access popups; never a session or grant scope.
pub const ACCESS_INTERACTION_SCOPE: &str = "kernel-access";
/// Ids of the grants the kernel itself gives the shell of an owner's own terminal; a request cannot name one.
pub const OWNER_SHELL_GRANT_PREFIX: &str = "shell-";
/// Ids of durable external-agent identities approved for re-attach across restarts and reboots.
pub const DURABLE_IDENTITY_PREFIX: &str = "durable-";
use crate::local::{
    CoveredJob, CoveredJobSummary, CoveredProcess, DurableKernelAccessIdentity, KernelAccessGrant,
};
use process::ProcessIdentity;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Constant-time comparison of two 32-byte digests.
pub fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn sha256_token(token: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hasher.finalize().into()
}

/// One scheduled job (launchd, cron, systemd timer) covered by a grant or reach identity.
/// The plaintext credential lives only in `file` (mode 0600); memory and audit hold only `sha256`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoveredJobRecord {
    pub job_id: String,
    pub name: String,
    pub sha256: [u8; 32],
    pub file: PathBuf,
}

impl CoveredJobRecord {
    pub fn matches_digest(&self, digest: &[u8; 32]) -> bool {
        ct_eq_32(&self.sha256, digest)
    }

    pub fn summary(&self) -> CoveredJobSummary {
        CoveredJobSummary {
            job_id: self.job_id.clone(),
            name: self.name.clone(),
        }
    }

    pub fn to_wire(&self) -> CoveredJob {
        CoveredJob {
            job_id: self.job_id.clone(),
            name: self.name.clone(),
            file: self.file.to_string_lossy().into_owned(),
        }
    }
}

/// The clock of a timed grant. A grant that lasts until its holder exits has none.
#[derive(Clone)]
pub struct GrantClock {
    pub deadline: Instant,
    pub notice: Instant,
    pub notice_sent: bool,
}

impl GrantClock {
    /// A clock for a grant of `minutes`, whose "extend?" notice comes
    /// `notice_minutes` before the deadline.
    pub fn new(minutes: u32, notice_minutes: u32) -> Self {
        let now = Instant::now();
        Self {
            deadline: now + Duration::from_secs(u64::from(minutes) * 60),
            notice: now
                + Duration::from_secs(u64::from(minutes.saturating_sub(notice_minutes)) * 60),
            notice_sent: false,
        }
    }
}

#[derive(Clone)]
pub struct Grant {
    pub summary: KernelAccessGrant,
    pub holder: ProcessIdentity,
    /// Background processes the grant covers by name once their parent is gone.
    pub covered: Vec<ProcessIdentity>,
    /// The processes of `covered` the grant took from the holder's tree when it landed. They
    /// do not count against the limit of processes named later, and their exits free nothing.
    pub adopted: Vec<ProcessIdentity>,
    /// Scheduled jobs (launchd, cron, systemd timer) covered by this grant.
    pub covered_jobs: Vec<CoveredJobRecord>,
    pub clock: Option<GrantClock>,
}

impl Grant {
    /// How far up `chain` (a process and its ancestors) the grant first reaches: the
    /// holder or a covered process.
    pub fn covering(&self, chain: &[ProcessIdentity]) -> Option<usize> {
        chain
            .iter()
            .position(|process| *process == self.holder || self.covered.contains(process))
    }

    /// The grant as clients list it: its summary with the covered processes that still run.
    pub fn listed(&self) -> KernelAccessGrant {
        KernelAccessGrant {
            covered: self
                .covered
                .iter()
                .filter(|process| !process.gone())
                .map(|process| CoveredProcess {
                    pid: process.pid,
                    start: process.start,
                    executable: process.executable.clone(),
                })
                .collect(),
            covered_jobs: self
                .covered_jobs
                .iter()
                .map(CoveredJobRecord::summary)
                .collect(),
            ..self.summary.clone()
        }
    }

    /// A grant that lasts until its holder exits has no deadline, so a kernel
    /// restart does not end it while the holder lives.
    pub fn survives_restart(&self) -> bool {
        self.clock.is_none()
    }

    /// What is left of a timed grant, if it is timed.
    pub fn time_left(&self, now: Instant) -> Option<Duration> {
        time_left(
            self.clock.as_ref().map(|clock| clock.deadline),
            self.summary.expires_at_ms,
            now,
        )
    }

    /// Why the grant has ended at `now`, if it has: its deadline passed or
    /// its holder (or a process reusing its identity) is confirmed gone. A holder
    /// the OS could not answer for keeps its grant until a later sweep can.
    pub fn ended_reason(&self, now: Instant) -> Option<&'static str> {
        if self.time_left(now) == Some(Duration::ZERO) {
            Some("expiry")
        } else if self.holder.gone() {
            Some("process_exit")
        } else {
            None
        }
    }
}

/// What is left until the earlier of a monotonic deadline and the expiry
/// clients display. The monotonic clock does not count host sleep; the
/// displayed expiry does, so only the earlier of the two tells the owner the truth.
pub fn time_left(
    deadline: Option<Instant>,
    expires_at_ms: Option<u64>,
    now: Instant,
) -> Option<Duration> {
    let monotonic = deadline.map(|deadline| deadline.saturating_duration_since(now));
    let displayed = expires_at_ms.map(|expires_at_ms| {
        Duration::from_millis(expires_at_ms.saturating_sub(crate::session::unix_epoch_ms()))
    });
    match (monotonic, displayed) {
        (Some(monotonic), Some(displayed)) => Some(monotonic.min(displayed)),
        (monotonic, displayed) => monotonic.or(displayed),
    }
}

/// An owner-approved external agent identity that persists across restarts and host reboots.
/// Strictly OS-verified (same user UID and executable or verified provider harness); never a token.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DurableIdentityRecord {
    pub identity_id: String,
    pub owner_user_id: String,
    pub uid: u32,
    pub executable: String,
    pub harness: Option<String>,
    pub approved_at_ms: u64,
}

impl DurableIdentityRecord {
    pub fn matches(&self, holder: &ProcessIdentity, harness: Option<&str>) -> bool {
        if self.uid != holder.uid {
            return false;
        }
        self.executable == holder.executable
            || (self.harness.is_some() && self.harness.as_deref() == harness)
    }

    pub fn summary(&self) -> DurableKernelAccessIdentity {
        DurableKernelAccessIdentity {
            identity_id: self.identity_id.clone(),
            owner_user_id: self.owner_user_id.clone(),
            holder_executable: self.executable.clone(),
            holder_harness: self.harness.clone(),
            approved_at_ms: self.approved_at_ms,
        }
    }
}

#[derive(Default)]
pub struct AccessState {
    pub grants: BTreeMap<String, Grant>,
    /// Owner-approved external agent identities that can re-attach after restarts and reboots.
    pub durable_identities: BTreeMap<String, DurableIdentityRecord>,
    /// Revoking access fences the current provider identities, even while their runs stay live.
    pub revoked_reach_runs: HashSet<String>,
    /// Scheduled jobs covered by an owner's agent's live provider run (`run_id` -> jobs).
    pub reach_covered_jobs: BTreeMap<String, Vec<CoveredJobRecord>>,
    /// Digests of covered scheduled jobs whose grant or run ended, so later runs see `kernel_access_ended`.
    /// Bounded, no plaintext secrets.
    pub ended_jobs: Vec<([u8; 32], Refusal)>,
    /// Admission wakes the idle pump so it can watch the new holder's exit.
    pub holder_changed: Arc<tokio::sync::Notify>,
    /// Revocation or expiry wakes in-flight gateway forwards so they fail fast instead of hanging.
    pub grant_ended: Arc<tokio::sync::Notify>,
    pub pending: BTreeMap<(u32, u64, String), PendingGrant>,
    pub generation: u64,
    /// The kernel has begun to stop: event waits end their poll.
    pub stopping: bool,
    pub last_denial: Option<Instant>,
    pub suppressed_denials: u64,
    /// Holders and covered processes whose grant lapsed or was revoked, with why, so a later
    /// request from them reads "access ended: <reason>" rather than "never covered".
    /// Bounded, no secrets.
    pub ended: Vec<(ProcessIdentity, Refusal)>,
    /// Holders whose `--no-wait` request the owner refused, let lapse or that was invalidated,
    /// so status says why instead of "not requested". Bounded, no secrets.
    pub request_outcomes: Vec<(ProcessIdentity, crate::local::KernelAccessStatusReason)>,
    /// Requesters on other kernels with queued exec or sudo work here, by the
    /// origin grant id their retained authority carries. They live while their origin kernel keeps renewing the
    /// lease and until it says its grant ended. Silence takes their authority without it; an outside
    /// agent that the owner accepted there stays known, so that the owner can take that back here.
    pub remote_requesters: BTreeMap<String, RemoteRequester>,
    /// Outside agents of other machines whose acceptance the owner took back here, by the same id.
    /// They stay refused, whatever the time says; the ids of grants are never used again.
    pub taken_back: BTreeMap<String, TakenBack>,
    /// One of them asked for something, so its machine can be told now.
    pub taken_back_spoke: Arc<tokio::sync::Notify>,
    /// Grants that ended in memory but whose durable end is not complete. They
    /// authorize nothing; a revoke or the next sweep finishes them.
    pub owed_ends: Vec<OwedEnd>,
    /// Grants already taken out of `grants` whose end, with the ending receipt a pending
    /// wait is answered with, is still being written. `ending_settled` wakes the socket
    /// writers that wait for it.
    pub ending: HashSet<String>,
    pub ending_settled: Arc<tokio::sync::Notify>,
    /// What outside agents have running for the owner, by the grant they came in with. It ends with
    /// the grant.
    pub running_for_outside: BTreeMap<String, Vec<RunningForOutside>>,
    /// Outside agents' Vault value requests by interaction id: who asked and how it ended.
    pub secret_requests: BTreeMap<String, crate::boundary_types::SecretRequest>,
}

/// Work an outside agent began that goes on after the kernel answered its request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunningForOutside {
    Conversation {
        owner: String,
        conversation_id: String,
    },
    CallAudio {
        call_id: String,
        stream_id: String,
    },
    /// A call it had the phone's call agent make or take.
    Call {
        call_id: String,
    },
    LocationTracking {
        began_ms: u64,
    },
}

/// A grant's end (`revoked` or `expired`) that still has to reach the store.
#[derive(Debug, Clone)]
pub struct OwedEnd {
    pub grant: KernelAccessGrant,
    /// Covered identities whose end has not yet reached the audit stream.
    pub covered: Vec<ProcessIdentity>,
    /// Covered scheduled jobs whose file removal / end audit has not yet finished.
    pub covered_jobs: Vec<CoveredJobRecord>,
    pub outcome: String,
    pub reason: String,
    /// The grant end is in the audit log; its inbox or process ends may remain.
    pub recorded: bool,
}

/// Who asked from another kernel: shown in the popup, and the liveness of its sudo entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRequester {
    pub origin_name: String,
    pub harness: String,
    /// The origin's last word that its grant lives, plus `REMOTE_REQUESTER_LEASE`.
    pub lease_until: Instant,
    /// An outside agent, and its machine says that the owner accepted it.
    pub accepted: bool,
    /// The lease lapsed and what cannot go on without the origin has ended.
    pub silent: bool,
}

/// An outside agent of another machine of the owner, by its kernel and its grant there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentOfAnotherMachine {
    pub kernel_id: String,
    pub grant_id: String,
}

impl AgentOfAnotherMachine {
    /// `requester` as `remote_requesters` keeps it; None for an id of this kernel's own and for an
    /// agent inside Chariox, which no owner accepts.
    pub fn named(requester: &str) -> Option<Self> {
        let in_chariox = |id: &str| {
            ["reach", "sudo", "owner"].contains(&id.split_once(':').map_or("", |(kind, _)| kind))
        };
        let (kernel_id, grant_id) = requester.split_once(':')?;
        (!kernel_id.is_empty()
            && !grant_id.is_empty()
            && !in_chariox(requester)
            && !in_chariox(grant_id))
        .then(|| Self {
            kernel_id: kernel_id.into(),
            grant_id: grant_id.into(),
        })
    }

    pub fn requester(&self) -> String {
        format!("{}:{}", self.kernel_id, self.grant_id)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TakenBack {
    /// The machine that accepted the agent knows it, and it tells the others itself.
    pub passed_on: bool,
}

impl RemoteRequester {
    pub fn live(&self, now: Instant) -> bool {
        now < self.lease_until
    }

    /// Without any authority, only so that the owner finds an accepted agent in the list.
    pub fn known_in_silence(&self, now: Instant) -> bool {
        self.accepted && now < self.lease_until + KNOWN_IN_SILENCE
    }
}

const KNOWN_IN_SILENCE: Duration = Duration::from_secs(24 * 60 * 60);

/// How long this kernel trusts a requester's origin to still hold its grant without hearing
/// from it: the bound on how long A's crash, restart or a partition can leave B's popup or
/// window running. The origin renews every `REMOTE_REQUESTER_RENEW_EVERY`, so a lease only
/// lapses after several renewals were lost.
pub const REMOTE_REQUESTER_LEASE: std::time::Duration = std::time::Duration::from_secs(45);
pub const REMOTE_REQUESTER_RENEW_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

const ENDED_PROCESSES: usize = 256;

impl AccessState {
    /// Remembers the holder and the covered processes of a grant that ended for `reason`.
    pub fn remember_ended(&mut self, grant: &Grant, reason: &str) {
        let ended = std::iter::once(&grant.holder).chain(&grant.covered);
        self.ended.retain(|(known, _)| !known.gone());
        let refusal = Refusal::ended_by(reason);
        for process in ended {
            self.ended.retain(|(known, _)| known != process);
            self.ended.push((process.clone(), refusal));
        }
        let excess = self.ended.len().saturating_sub(ENDED_PROCESSES);
        self.ended.drain(..excess);
        self.remember_ended_jobs(&grant.covered_jobs, refusal);
    }

    pub fn remember_ended_jobs(&mut self, jobs: &[CoveredJobRecord], refusal: Refusal) {
        for job in jobs {
            self.ended_jobs
                .retain(|(digest, _)| !ct_eq_32(digest, &job.sha256));
            self.ended_jobs.push((job.sha256, refusal));
        }
        let excess = self.ended_jobs.len().saturating_sub(ENDED_PROCESSES);
        self.ended_jobs.drain(..excess);
    }

    pub fn ended_job_refusal(&self, digest: &[u8; 32]) -> Option<Refusal> {
        self.ended_jobs
            .iter()
            .find_map(|(known, refusal)| ct_eq_32(known, digest).then_some(*refusal))
    }

    pub fn remember_request_outcome(
        &mut self,
        holder: &ProcessIdentity,
        reason: crate::local::KernelAccessStatusReason,
    ) {
        self.request_outcomes
            .retain(|(known, _)| !known.gone() && known != holder);
        self.request_outcomes.push((holder.clone(), reason));
        let excess = self.request_outcomes.len().saturating_sub(ENDED_PROCESSES);
        self.request_outcomes.drain(..excess);
    }
}

pub type AccessStore = Arc<Mutex<AccessState>>;

pub fn error(message: impl Into<String>) -> crate::error::DaemonError {
    crate::error::DaemonError::LocalTransport {
        operation: "kernel access",
        message: message.into(),
    }
}

pub struct PendingGrant {
    pub summary: KernelAccessGrant,
    /// Who the owner's decision binds to: a revoked request records its end under this identity.
    pub holder: ProcessIdentity,
    pub deadline_ms: u64,
}

/// Why an external Unix peer's request was refused. Each reason has its own wire
/// code and one plain sentence for the person reading the agent's output; never
/// a PID, path or grant id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A critical approval, passkey, secret or authority change: owner-only.
    HumanOnly,
    /// The card is one the person keeps (its `person_only` reason in `ListOwnerInteractions`).
    PersonCard,
    /// An agent pairs a device or a kernel, and not only the person asked it in this turn.
    PairingNotAsked,
    /// An owner's agent texts through another kernel without /sudo.
    TextNeedsApproval,
    /// The peer is not the approved holder or one of its sub-processes.
    NotCovered,
    /// The grant ended for a reason the kernel no longer has.
    Ended,
    /// The grant's time ran out.
    EndedExpired,
    /// The process that held the grant exited.
    EndedHolderExited,
    /// The owner, or a policy, revoked the grant.
    EndedRevoked,
    /// Changing the passkey ended every grant.
    EndedPasskeyChanged,
    /// The kernel stopped, which ends a timed grant.
    EndedKernelStopped,
    /// The OS could not confirm who the caller is just now. Nothing ended; retry.
    Unconfirmed,
    /// The peer's tree already holds an access grant.
    AlreadyGranted,
    /// A cover request named a process that has exited, or isn't a process.
    CoverGone,
    /// A cover request named a pid whose process start time differs from the one given.
    CoverIdentityChanged,
    /// A cover request named the kernel or a process the kernel started.
    CoverKernelProcess,
    /// A cover request named a process the grant doesn't already reach.
    CoverOutside,
    /// The grant already covers as many processes by name as it may.
    CoverLimit,
    /// A scheduled job name was empty, too long, or contained control characters.
    CoverJobName,
    /// The grant or agent already covers as many scheduled jobs as it may.
    CoverJobLimit,
    /// A covered scheduled job tried to cover another process or scheduled job.
    CoverFromJob,
    /// A status request named a pid that is neither the caller nor one of its OS ancestors.
    HolderOutside,
    /// A kernel-launched process must belong to one dedicated, owner-owned agent.
    AgentUnavailable,
    /// The request only works on the kernel that holds its authority, so forwarding it to another kernel is refused.
    LocalOnly,
    /// The kernel cannot pick which program holds the grant: the caller has no running
    /// parent to hold it and no installed provider harness above it.
    HolderUnavailable,
    /// A guest's words asked for an owner-only action or one outside the Room.
    GuestAsked,
}

impl Refusal {
    pub const ALL: [Self; 26] = [
        Self::HumanOnly,
        Self::PersonCard,
        Self::PairingNotAsked,
        Self::TextNeedsApproval,
        Self::NotCovered,
        Self::Ended,
        Self::EndedExpired,
        Self::EndedHolderExited,
        Self::EndedRevoked,
        Self::EndedPasskeyChanged,
        Self::EndedKernelStopped,
        Self::Unconfirmed,
        Self::AlreadyGranted,
        Self::CoverGone,
        Self::CoverIdentityChanged,
        Self::CoverKernelProcess,
        Self::CoverOutside,
        Self::CoverLimit,
        Self::CoverJobName,
        Self::CoverJobLimit,
        Self::CoverFromJob,
        Self::HolderOutside,
        Self::HolderUnavailable,
        Self::AgentUnavailable,
        Self::LocalOnly,
        Self::GuestAsked,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::HumanOnly
            | Self::PersonCard
            | Self::PairingNotAsked
            | Self::TextNeedsApproval => "kernel_access_human_only",
            Self::NotCovered => "kernel_access_not_covered",
            Self::Ended
            | Self::EndedExpired
            | Self::EndedHolderExited
            | Self::EndedRevoked
            | Self::EndedPasskeyChanged
            | Self::EndedKernelStopped => "kernel_access_ended",
            Self::Unconfirmed => "kernel_access_unconfirmed",
            Self::AlreadyGranted => "kernel_access_already_granted",
            Self::CoverGone => "kernel_access_cover_gone",
            Self::CoverIdentityChanged => "kernel_access_cover_identity_changed",
            Self::CoverKernelProcess => "kernel_access_cover_kernel_process",
            Self::CoverOutside => "kernel_access_cover_outside",
            Self::CoverLimit | Self::CoverJobLimit => "kernel_access_cover_limit",
            Self::CoverJobName => "kernel_access_cover_invalid_job",
            Self::CoverFromJob => "kernel_access_cover_outside",
            // Same answer as for an uncovered caller: nothing about another process leaks.
            Self::HolderOutside => "kernel_access_not_covered",
            Self::HolderUnavailable => "kernel_access_holder_unavailable",
            Self::AgentUnavailable => "kernel_access_agent_unavailable",
            Self::LocalOnly => "kernel_access_local_only",
            Self::GuestAsked => "owners_consent_required",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::HumanOnly => "Only the person can do this, in a Chariox terminal; approved access and /sudo do not cover it. Ask them.",
            Self::PersonCard => "The person keeps this card: it asks for a secret, unlocks the Vault, approves a payment, needs the passkey, changes the agent’s time limit, or is a critical decision. `chariox interaction list` shows its person_only reason. Ask the person to answer it in a Chariox client.",
            Self::PairingNotAsked => "A new device or kernel is paired only when the person asks for it. Ask them to write to you directly, then do it in that turn, with no message from another agent in it; or they pair it in a Chariox client. From another kernel, that kernel must be up to date.",
            Self::TextNeedsApproval => "The person has not approved this text. Ask them to start your work with /sudo, then send it again. Or ask an agent on the kernel with the phone to send it: the person confirms that text on a card.",
            Self::NotCovered => "This process has no access. From this program, run `chariox access request --until-exit` to request its own access. Only the agent you approved and programs its grant reaches are covered. To preserve access for a background process, run `chariox access cover --pid <its pid>` from the approved agent's or the owner's agent's shell immediately after starting it, while that grant still reaches it; cover cannot recover access after ancestry is lost. For a scheduled job (launchd, cron, systemd timer), run `chariox access cover --job <name>` from the approved agent and set CHARIOX_ACCESS_JOB_FILE.",
            Self::Ended => "Access ended. Run `chariox access request --no-wait` if you still need access.",
            Self::EndedExpired => "Access expired. Run `chariox access request --no-wait` to continue.",
            Self::EndedHolderExited => "Access ended when its program exited. Run `chariox access request --no-wait` from the current program.",
            Self::EndedRevoked => "Access was revoked. Run `chariox access request --no-wait` if you still need access.",
            Self::EndedPasskeyChanged => "Access ended because the passkey changed. Run `chariox access request --no-wait` to continue.",
            Self::EndedKernelStopped => "Access ended when the kernel stopped. Run `chariox access request --no-wait` to continue.",
            Self::Unconfirmed => "The kernel could not confirm this process or its host ancestry (for example, an ancestor process could not be inspected due to sandbox confinement, non-dumpable or hidden process visibility, or kernel shutdown); access has not changed. Try again, or run this command from an ordinary host shell outside that confinement, pass --holder-pid with a visible host ancestor PID, or connect through an authenticated kernel endpoint.",
            Self::AlreadyGranted => "This process already has access covering this kernel and its reachable owner kernels; run `chariox access status` to see them.",
            Self::CoverGone => "That process is not running. Only a running process can be covered.",
            Self::CoverIdentityChanged => "That pid now belongs to a different process than the one you named.",
            Self::CoverKernelProcess => "The kernel and the programs it starts can't be covered.",
            Self::CoverOutside => "Only a process your access already reaches can be covered: the agent you approved, the programs it starts, and processes it covered before.",
            Self::CoverLimit => "Access already covers as many background processes as it may. Stop one first.",
            Self::CoverJobName => "A scheduled job name must be 1 to 128 visible characters.",
            Self::CoverJobLimit => "Access already covers as many scheduled jobs as it may.",
            Self::CoverFromJob => "A covered scheduled job cannot cover another process or job; run `chariox access cover` from the approved agent itself.",
            Self::HolderOutside => "That pid is not this process or one of its OS ancestors: `chariox access status` reports only your own access. Run it without --holder-pid.",
            Self::LocalOnly => "This only works on the kernel that holds its authority: run it on the owner's enrolled kernel directly, not through another kernel.",
            Self::AgentUnavailable => "This process is outside a dedicated agent run of the kernel owner. Run `chariox access request --no-wait` from that agent’s shell.",
            Self::HolderUnavailable => "The kernel cannot tell which program should hold access: this program has no long-lived parent to hold it (for example, only a short-lived wrapper like timeout), or it runs in a sandbox with no installed provider harness. Start it from a shell or agent that keeps running, or pass --holder-pid with the host pid of the program that should hold access.",
            Self::GuestAsked => "A guest asked for this. It is done as soon as the owner asks for it.",
        }
    }

    /// Why a grant ended, from the reason its end was recorded with.
    pub fn ended_by(reason: &str) -> Self {
        match reason {
            "expiry" => Self::EndedExpired,
            "process_exit" => Self::EndedHolderExited,
            "kernel_shutdown" => Self::EndedKernelStopped,
            reason if reason.starts_with("passkey_rotation") => Self::EndedPasskeyChanged,
            _ => Self::EndedRevoked,
        }
    }

    pub fn is_ended(self) -> bool {
        matches!(
            self,
            Self::Ended
                | Self::EndedExpired
                | Self::EndedHolderExited
                | Self::EndedRevoked
                | Self::EndedPasskeyChanged
                | Self::EndedKernelStopped
        )
    }

    /// Classifies a policy error. Only the lifecycle constants mean "ended";
    /// every other policy refusal is an owner-only action.
    pub fn of(error: &crate::error::DaemonError) -> Self {
        Self::exact(error).unwrap_or(
            if Self::grant_ended(error)
                || matches!(error, crate::error::DaemonError::LocalTransport { message, .. }
                    if message == "sudo turn ended or was revoked")
            {
                Self::Ended
            } else {
                Self::HumanOnly
            },
        )
    }

    /// The grant was gone when a request that had already been admitted looked it
    /// up: the person reading the error must see "ended", not a retryable failure.
    pub fn grant_ended(error: &crate::error::DaemonError) -> bool {
        Self::exact(error).is_some_and(Self::is_ended)
            || matches!(error, crate::error::DaemonError::LocalTransport { message, .. }
                if message == "grant revoked or expired")
    }

    /// The reason an error already carries, when it came from `Refusal::error`.
    pub fn exact(error: &crate::error::DaemonError) -> Option<Self> {
        Self::ALL.into_iter().find(|reason| {
            matches!(error, crate::error::DaemonError::LocalTransport { message, .. } if message == reason.message())
        })
    }

    pub fn error(self) -> crate::error::DaemonError {
        error(self.message())
    }

    pub fn transport_error(self) -> crate::transport::kernel_protocol::KernelTransportError {
        crate::transport::kernel_protocol::KernelTransportError {
            code: self.code().into(),
            message: self.message().into(),
            retryable: self == Self::Unconfirmed,
        }
    }

    /// `transport_error` for the process `pid` the refusal is about: the step that works
    /// names that process, so the person or agent reading it can run it as written.
    pub fn transport_error_for(
        self,
        pid: u32,
    ) -> crate::transport::kernel_protocol::KernelTransportError {
        let mut error = self.transport_error();
        error.message = error.message.replace("<its pid>", &pid.to_string());
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::KernelAccessTerm;

    #[test]
    fn a_timed_grant_ends_at_its_displayed_expiry_after_host_sleep() {
        let holder = process::inspect(std::process::id()).unwrap().0;
        let grant = Grant {
            summary: KernelAccessGrant {
                grant_id: "slept".into(),
                owner_user_id: "local".into(),
                holder_pid: holder.pid,
                holder_executable: holder.executable.clone(),
                holder_harness: None,
                term: KernelAccessTerm::Minutes(30),
                // The deadline below is still ahead, as after a suspend.
                expires_at_ms: Some(crate::session::unix_epoch_ms() - 60_000),
                covered: Vec::new(),
                covered_jobs: Vec::new(),
                durable_identity_id: None,
            },
            holder,
            covered: Vec::new(),
            adopted: Vec::new(),
            covered_jobs: Vec::new(),
            clock: Some(GrantClock::new(30, 5)),
        };
        assert_eq!(grant.ended_reason(Instant::now()), Some("expiry"));
    }

    #[test]
    fn a_person_only_card_is_refused_as_human_only_and_says_which_card_rule_refused() {
        // Clients read the code, so it stays the one they already handle.
        assert_eq!(Refusal::PersonCard.code(), Refusal::HumanOnly.code());
        let error = Refusal::PersonCard.error();
        assert_eq!(Refusal::of(&error), Refusal::PersonCard);
        let message = Refusal::PersonCard.message();
        assert!(message.contains("person_only"), "{message}");
        assert!(message.contains("chariox interaction list"), "{message}");
        // Every reason `person_only` can give, so the list in the text is the kernel's own.
        for reason in [
            "secret",
            "Vault",
            "payment",
            "passkey",
            "time limit",
            "critical decision",
        ] {
            assert!(message.contains(reason), "{reason}: {message}");
        }
        assert!(!message.contains("App action"), "{message}");
        assert_ne!(message, Refusal::HumanOnly.message());
    }

    // The same text answers every request kept for the person, so it names no reason that is
    // wrong for some of them (tracker#393: a provider update is no payment and no secret).
    #[test]
    fn the_person_only_refusal_claims_no_payment_or_secret() {
        let message = Refusal::HumanOnly.message();
        assert!(message.contains("Only the person"), "{message}");
        for claim in ["payment", "secret"] {
            assert!(!message.contains(claim), "{claim}: {message}");
        }
    }

    #[test]
    fn a_refused_process_is_told_how_to_get_covered() {
        let message = Refusal::NotCovered.message();
        assert!(message.contains("chariox access cover --pid"), "{message}");
        assert!(message.contains("chariox access request"), "{message}");
    }

    #[test]
    fn the_refusal_names_the_pid_of_the_process_it_is_about() {
        let named = Refusal::NotCovered.transport_error_for(4242).message;
        assert!(named.contains("chariox access cover --pid 4242"), "{named}");
        assert!(!named.contains("<its pid>"), "{named}");
        // Refusals with no such step are unchanged.
        let ended = Refusal::EndedRevoked.transport_error_for(4242);
        assert_eq!(ended.message, Refusal::EndedRevoked.message());
    }

    #[test]
    fn unconfirmed_refusal_names_ancestry_cause_and_next_step_without_generic_retry() {
        let message = Refusal::Unconfirmed.message();
        assert!(message.contains("could not confirm"), "{message}");
        assert!(
            message.contains("host ancestry") && message.contains("ancestor"),
            "must name uninspectable ancestor cause: {message}"
        );
        assert!(
            message.contains("--holder-pid") && message.contains("host shell"),
            "must give actionable next steps: {message}"
        );
        assert!(
            !message.to_ascii_lowercase().contains("retry"),
            "must not loop callers on a generic retry message: {message}"
        );
    }
}
