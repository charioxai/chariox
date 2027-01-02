// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Offline-converging cross-machine provider account renames ("Change it everywhere").
//!
//! Uses a Hybrid Logical Clock (HLC) total order so concurrent or causal renames
//! converge to the exact same winning name on every machine, even across clock skew,
//! out-of-order delivery, and kernel restarts.

use super::*;

/// Totally ordered Hybrid Logical Clock (HLC) stamp for cross-machine account renames.
///
/// Ordering rule (derived lexicographic `Ord`):
/// 1. `logical_ms`: HLC timestamp in milliseconds. On a local rename,
///    `logical_ms = max(wall_clock_ms, profile_last_stamp.logical_ms, registry_hlc_last_ms)`.
/// 2. `counter`: monotonic Lamport step whenever `logical_ms` did not strictly exceed the
///    previous known logical time (for example two renames within the same millisecond, a
///    backward NTP jump, or a local rename made on a machine whose wall clock lags behind
///    a peer whose rename it already received).
/// 3. `origin_kernel_id`: deterministic tie-breaker when two partitioned machines rename
///    the same account concurrently with identical `(logical_ms, counter)`.
/// 4. `op_id`: unique final tie-breaker for distinct operations from the same kernel.
///
/// Because every machine applies the same total order (`incoming.stamp > current.stamp`),
/// concurrent renames made while offline/apart converge to the exact same winner on all
/// machines regardless of arrival order (LWW-Element-Register CRDT), and any causal rename
/// made after observing a peer's rename always wins even if the renaming machine's wall
/// clock is behind.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AccountLabelStamp {
    pub logical_ms: u64,
    #[serde(default)]
    pub counter: u32,
    pub origin_kernel_id: String,
    pub op_id: String,
}

/// Strict same-account identity descriptor carried by cross-machine rename requests.
///
/// Never matches by display label or by email local-part alone: an account that only
/// shares a name or the part before `@` (`alice@one.example` vs `alice@two.example`)
/// is never touched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccountIdentityMatch {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antigravity_account_id: Option<String>,
    /// Full normalized email/identity (never local-part only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_identity: Option<String>,
    pub origin_kernel_id: String,
    pub origin_profile_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transferred_from_kernel_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transferred_from_profile_id: Option<String>,
}

/// Result returned by a receiving kernel for `RelayPeerRequest::RenameProviderAccount`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteAccountRenameOutcome {
    /// Matching local account was renamed to the newer stamp.
    Applied,
    /// Local account already held an equal or newer stamp; older rename ignored.
    Superseded,
    /// This kernel does not hold a matching account.
    NotPresent,
    /// Another distinct account on this kernel already owns that exact name.
    LabelConflict,
    /// Sender was not authorized for this owner's account registry.
    Unauthorized,
}

impl RemoteAccountRenameOutcome {
    /// Whether this outcome settles delivery for this peer (no further retry needed for this op).
    pub fn settles_peer_delivery(self) -> bool {
        !matches!(self, Self::Unauthorized)
    }
}

/// Persisted open cross-machine rename waiting until every enrolled machine of the same
/// owner has taken it (including machines that were offline or on an older peer version).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingAccountRename {
    pub owner_user_id: String,
    pub identity: ProviderAccountIdentityMatch,
    pub label: String,
    pub stamp: AccountLabelStamp,
    /// Peer kernel IDs that have already acknowledged this rename (or superseded it).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acked_kernel_ids: Vec<String>,
    /// Peer labels (machine names or kernel IDs) still waiting to receive this rename,
    /// including offline peers and peers running an older relay peer protocol (< 499).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unacked_peer_labels: Vec<String>,
}

pub(crate) fn generate_lineage_id() -> String {
    let suffix: String = rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(24)
        .map(char::from)
        .collect();
    format!("lin-{suffix}")
}

fn generate_rename_op_id() -> String {
    let suffix: String = rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(20)
        .map(char::from)
        .collect();
    format!("ren-{suffix}")
}

fn normalized_nonempty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_ascii_lowercase)
}

impl RegistryDocument {
    pub(crate) fn next_hlc_stamp(
        &mut self,
        wall_ms: u64,
        existing_profile_stamp: Option<&AccountLabelStamp>,
        origin_kernel_id: &str,
    ) -> AccountLabelStamp {
        let mut last_ms = self.hlc_last_ms;
        let mut last_counter = self.hlc_last_counter;
        if let Some(prev) = existing_profile_stamp {
            if (prev.logical_ms, prev.counter) > (last_ms, last_counter) {
                last_ms = prev.logical_ms;
                last_counter = prev.counter;
            }
        }
        let (logical_ms, counter) = if wall_ms > last_ms {
            (wall_ms, 0)
        } else {
            (last_ms, last_counter.saturating_add(1))
        };
        self.hlc_last_ms = logical_ms;
        self.hlc_last_counter = counter;
        AccountLabelStamp {
            logical_ms,
            counter,
            origin_kernel_id: origin_kernel_id.to_string(),
            op_id: generate_rename_op_id(),
        }
    }

    pub(crate) fn observe_hlc_stamp(&mut self, incoming: &AccountLabelStamp) -> bool {
        if (incoming.logical_ms, incoming.counter) > (self.hlc_last_ms, self.hlc_last_counter) {
            self.hlc_last_ms = incoming.logical_ms;
            self.hlc_last_counter = incoming.counter;
            true
        } else {
            false
        }
    }

    pub(crate) fn pending_rename_peers_for(
        &self,
        stored: &StoredProviderAccountProfile,
    ) -> Vec<String> {
        let mut peers = Vec::new();
        for pending in &self.pending_account_renames {
            if pending.owner_user_id != stored.public.owner_user_id {
                continue;
            }
            if stored.matches_pending_rename(&pending.identity) {
                for label in &pending.unacked_peer_labels {
                    if !peers.contains(label) {
                        peers.push(label.clone());
                    }
                }
            }
        }
        peers
    }
}

impl StoredProviderAccountProfile {
    pub fn identity_match(&self, origin_kernel_id: &str) -> ProviderAccountIdentityMatch {
        ProviderAccountIdentityMatch {
            provider: self.public.provider.clone(),
            lineage_id: self.lineage_id.clone(),
            provider_account_id: self.provider_account_id.clone(),
            antigravity_account_id: (self.public.provider == "antigravity")
                .then(|| self.resolved_antigravity_account_id())
                .flatten(),
            full_identity: normalized_account_identity(self.public.identity_summary.as_deref())
                .map(|value| value.to_ascii_lowercase()),
            origin_kernel_id: origin_kernel_id.to_string(),
            origin_profile_id: self.public.profile_id.clone(),
            transferred_from_kernel_id: self
                .transferred_from
                .as_ref()
                .map(|origin| origin.source_kernel_id.clone()),
            transferred_from_profile_id: self
                .transferred_from
                .as_ref()
                .map(|origin| origin.source_profile_id.clone()),
        }
    }

    /// Whether this stored profile corresponds to a pending rename authored locally.
    fn matches_pending_rename(&self, identity: &ProviderAccountIdentityMatch) -> bool {
        if self.public.provider != identity.provider {
            return false;
        }
        if self.public.profile_id == identity.origin_profile_id {
            return true;
        }
        if let (Some(a), Some(b)) = (
            normalized_nonempty(self.provider_account_id.as_deref()),
            normalized_nonempty(identity.provider_account_id.as_deref()),
        ) {
            if a != b {
                return false;
            }
        }
        if let (Some(a), Some(b)) = (
            normalized_account_identity(self.public.identity_summary.as_deref()),
            normalized_account_identity(identity.full_identity.as_deref()),
        ) {
            if !a.eq_ignore_ascii_case(b) {
                return false;
            }
        }
        if self.lineage_id.is_some() && self.lineage_id == identity.lineage_id {
            return true;
        }
        if identity::provider_account_id_uniquely_identifies_account(&self.public.provider) {
            if let (Some(a), Some(b)) = (
                normalized_nonempty(self.provider_account_id.as_deref()),
                normalized_nonempty(identity.provider_account_id.as_deref()),
            ) {
                if a == b {
                    return true;
                }
            }
        }
        if let (Some(a), Some(b)) = (
            normalized_account_identity(self.public.identity_summary.as_deref()),
            normalized_account_identity(identity.full_identity.as_deref()),
        ) {
            if a.eq_ignore_ascii_case(b) {
                return true;
            }
        }
        false
    }

    /// Strict same-account matcher for incoming remote `"Change it everywhere"` renames.
    ///
    /// Matches ONLY when strong same-account identity evidence aligns (never by display label
    /// and never by email local-part alone), and refuses if conflicting provider IDs or
    /// full emails are present on both sides.
    pub fn matches_remote_identity(
        &self,
        owner_user_id: &str,
        local_kernel_id: &str,
        incoming: &ProviderAccountIdentityMatch,
    ) -> bool {
        if self.public.owner_user_id != owner_user_id || self.public.provider != incoming.provider {
            return false;
        }

        let local_provider_id = normalized_nonempty(self.provider_account_id.as_deref());
        let remote_provider_id = normalized_nonempty(incoming.provider_account_id.as_deref());
        if let (Some(a), Some(b)) = (&local_provider_id, &remote_provider_id) {
            if a != b {
                return false;
            }
        }

        let local_agy_id = (self.public.provider == "antigravity")
            .then(|| self.resolved_antigravity_account_id())
            .flatten()
            .map(|value| value.to_ascii_lowercase());
        let remote_agy_id = (incoming.provider == "antigravity")
            .then(|| {
                incoming
                    .antigravity_account_id
                    .as_deref()
                    .and_then(identity::normalize_antigravity_account_id)
            })
            .flatten();
        if let (Some(a), Some(b)) = (&local_agy_id, &remote_agy_id) {
            if a != b {
                return false;
            }
        }

        let local_full_identity =
            normalized_account_identity(self.public.identity_summary.as_deref())
                .map(|value| value.to_ascii_lowercase());
        let remote_full_identity = normalized_account_identity(incoming.full_identity.as_deref())
            .map(|value| value.to_ascii_lowercase());
        if let (Some(a), Some(b)) = (&local_full_identity, &remote_full_identity) {
            if a != b {
                return false;
            }
        }

        if identity::provider_account_id_uniquely_identifies_account(&self.public.provider) {
            if let (Some(a), Some(b)) = (&local_provider_id, &remote_provider_id) {
                if a == b {
                    return true;
                }
            }
        }
        if let (Some(a), Some(b)) = (&local_agy_id, &remote_agy_id) {
            if a == b {
                return true;
            }
        }
        if let (Some(a), Some(b)) = (&local_full_identity, &remote_full_identity) {
            if a == b {
                return true;
            }
        }
        if let (Some(a), Some(b)) = (
            normalized_nonempty(self.lineage_id.as_deref()),
            normalized_nonempty(incoming.lineage_id.as_deref()),
        ) {
            if a == b {
                return true;
            }
        }
        // Transferred-from provenance: copy made from the renamed profile, original of a renamed
        // copy, or sibling copies made from the exact same `(source_kernel_id, source_profile_id)`.
        if let Some(origin) = &self.transferred_from {
            if !incoming.origin_kernel_id.is_empty()
                && origin.source_kernel_id == incoming.origin_kernel_id
                && origin.source_profile_id == incoming.origin_profile_id
            {
                return true;
            }
            if let (Some(rk), Some(rp)) = (
                incoming.transferred_from_kernel_id.as_deref(),
                incoming.transferred_from_profile_id.as_deref(),
            ) {
                if origin.source_kernel_id == rk && origin.source_profile_id == rp {
                    return true;
                }
            }
        }
        if !local_kernel_id.is_empty() {
            if let (Some(rk), Some(rp)) = (
                incoming.transferred_from_kernel_id.as_deref(),
                incoming.transferred_from_profile_id.as_deref(),
            ) {
                if rk == local_kernel_id && rp == self.public.profile_id {
                    return true;
                }
            }
        }
        false
    }
}

fn identity_matches_same_pending_account(
    a: &ProviderAccountIdentityMatch,
    b: &ProviderAccountIdentityMatch,
) -> bool {
    if a.provider != b.provider {
        return false;
    }
    if a.origin_kernel_id == b.origin_kernel_id && a.origin_profile_id == b.origin_profile_id {
        return true;
    }
    if let (Some(pa), Some(pb)) = (
        normalized_nonempty(a.provider_account_id.as_deref()),
        normalized_nonempty(b.provider_account_id.as_deref()),
    ) {
        if pa != pb {
            return false;
        }
    }
    if let (Some(fa), Some(fb)) = (
        normalized_account_identity(a.full_identity.as_deref()),
        normalized_account_identity(b.full_identity.as_deref()),
    ) {
        if !fa.eq_ignore_ascii_case(fb) {
            return false;
        }
    }
    if a.lineage_id.is_some() && a.lineage_id == b.lineage_id {
        return true;
    }
    if identity::provider_account_id_uniquely_identifies_account(&a.provider) {
        if let (Some(pa), Some(pb)) = (
            normalized_nonempty(a.provider_account_id.as_deref()),
            normalized_nonempty(b.provider_account_id.as_deref()),
        ) {
            if pa == pb {
                return true;
            }
        }
    }
    if let (Some(fa), Some(fb)) = (
        normalized_account_identity(a.full_identity.as_deref()),
        normalized_account_identity(b.full_identity.as_deref()),
    ) {
        if fa.eq_ignore_ascii_case(fb) {
            return true;
        }
    }
    false
}

impl ProviderAccountProfileRegistry {
    /// Renames a local account profile and, when `everywhere` is true, atomically persists
    /// an open cross-machine rename record (superseding any earlier pending rename for the
    /// same account) so offline and older-protocol peers converge when they come back.
    #[allow(clippy::too_many_arguments)]
    pub fn rename_with_everywhere(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        label: &str,
        everywhere: bool,
        origin_kernel_id: &str,
        now_ms: u64,
    ) -> Result<(ProviderAccountProfile, Option<PendingAccountRename>), DaemonError> {
        let provider = normalize_provider(provider)?;
        let label = validate_label(label)?;
        let mut document = self.write_document()?;
        let index = resolved_profile_index(&document, owner_user_id, provider, profile_id)?;
        let holder_id = document
            .name_holder(&document.profiles[index])
            .public
            .profile_id
            .clone();
        ensure_unique_label_except(&document, owner_user_id, provider, label, &holder_id)?;

        let holder_index = document
            .profiles
            .iter()
            .position(|stored| {
                stored.public.owner_user_id == owner_user_id
                    && stored.public.provider == provider
                    && stored.public.profile_id == holder_id
            })
            .ok_or_else(|| missing_account_profile(provider, &holder_id))?;

        let existing_stamp = document.profiles[holder_index].label_stamp.clone();
        let stamp = document.next_hlc_stamp(now_ms, existing_stamp.as_ref(), origin_kernel_id);

        if document.profiles[holder_index].lineage_id.is_none() {
            document.profiles[holder_index].lineage_id = Some(generate_lineage_id());
        }
        let lineage_id = document.profiles[holder_index].lineage_id.clone();

        // Keep every binding in the same account group aligned on the stamp and lineage.
        let group_ids: BTreeSet<String> = document
            .account_group(&document.profiles[holder_index])
            .into_iter()
            .map(|stored| stored.public.profile_id.clone())
            .collect();
        for stored in &mut document.profiles {
            if stored.public.owner_user_id == owner_user_id
                && stored.public.provider == provider
                && group_ids.contains(&stored.public.profile_id)
            {
                if stored.lineage_id.is_none() {
                    stored.lineage_id = lineage_id.clone();
                }
                stored.label_stamp = Some(stamp.clone());
            }
        }
        document.profiles[holder_index].public.label = label.to_string();
        document.profiles[holder_index].label_source = Some(ProviderAccountLabelSource::Explicit);

        let identity = document.profiles[holder_index].identity_match(origin_kernel_id);
        let pending = if everywhere {
            let entry = PendingAccountRename {
                owner_user_id: owner_user_id.to_string(),
                identity: identity.clone(),
                label: label.to_string(),
                stamp: stamp.clone(),
                acked_kernel_ids: Vec::new(),
                unacked_peer_labels: Vec::new(),
            };
            document.pending_account_renames.retain(|existing| {
                !(existing.owner_user_id == owner_user_id
                    && identity_matches_same_pending_account(&existing.identity, &identity))
            });
            document.pending_account_renames.push(entry.clone());
            Some(entry)
        } else {
            None
        };

        let mut result = document.profiles[holder_index].public.clone();
        result.pending_rename_peers =
            document.pending_rename_peers_for(&document.profiles[holder_index]);
        self.persist_locked(&document)?;
        Ok((project_usage_freshness(result), pending))
    }

    /// Applies an incoming cross-machine rename from another kernel of the same owner.
    ///
    /// Strictly matches only the same account (never by label or email local-part alone),
    /// replaces even a locally chosen `Explicit` name when the incoming HLC stamp is newer,
    /// and ignores stale/out-of-order renames whose stamp is older than the local stamp.
    pub fn apply_remote_rename(
        &self,
        owner_user_id: &str,
        local_kernel_id: &str,
        identity: &ProviderAccountIdentityMatch,
        label: &str,
        stamp: AccountLabelStamp,
    ) -> Result<RemoteAccountRenameOutcome, DaemonError> {
        let provider = normalize_provider(&identity.provider)?;
        let label = validate_label(label)?;
        let mut document = self.write_document()?;
        let mut changed = document.observe_hlc_stamp(&stamp);

        let matched_indices: Vec<usize> = document
            .profiles
            .iter()
            .enumerate()
            .filter_map(|(idx, stored)| {
                stored
                    .matches_remote_identity(owner_user_id, local_kernel_id, identity)
                    .then_some(idx)
            })
            .collect();
        if matched_indices.is_empty() {
            if changed {
                self.persist_locked(&document)?;
            }
            return Ok(RemoteAccountRenameOutcome::NotPresent);
        }

        // Collect the full local account group around every matched profile.
        let mut group_ids: BTreeSet<String> = BTreeSet::new();
        for &idx in &matched_indices {
            for member in document.account_group(&document.profiles[idx]) {
                group_ids.insert(member.public.profile_id.clone());
            }
        }

        let holder_id = document
            .name_holder(&document.profiles[matched_indices[0]])
            .public
            .profile_id
            .clone();
        let holder_index = document
            .profiles
            .iter()
            .position(|stored| {
                stored.public.owner_user_id == owner_user_id
                    && stored.public.provider == provider
                    && stored.public.profile_id == holder_id
            })
            .unwrap_or(matched_indices[0]);

        let current_best_stamp = document
            .profiles
            .iter()
            .filter(|stored| {
                stored.public.owner_user_id == owner_user_id
                    && stored.public.provider == provider
                    && group_ids.contains(&stored.public.profile_id)
            })
            .filter_map(|stored| stored.label_stamp.as_ref())
            .max()
            .cloned();

        if current_best_stamp
            .as_ref()
            .is_some_and(|current| *current >= stamp)
        {
            if changed {
                self.persist_locked(&document)?;
            }
            return Ok(RemoteAccountRenameOutcome::Superseded);
        }

        // Never overwrite or collide with a *different* account on this machine.
        let conflicts_other_account = document.profiles.iter().any(|stored| {
            stored.public.owner_user_id == owner_user_id
                && stored.public.provider == provider
                && !group_ids.contains(&stored.public.profile_id)
                && stored.public.label.eq_ignore_ascii_case(label)
        });
        if conflicts_other_account {
            if changed {
                self.persist_locked(&document)?;
            }
            return Ok(RemoteAccountRenameOutcome::LabelConflict);
        }

        for stored in &mut document.profiles {
            if stored.public.owner_user_id == owner_user_id
                && stored.public.provider == provider
                && group_ids.contains(&stored.public.profile_id)
            {
                if stored.lineage_id.is_none() && identity.lineage_id.is_some() {
                    stored.lineage_id = identity.lineage_id.clone();
                }
                stored.label_stamp = Some(stamp.clone());
            }
        }
        document.profiles[holder_index].public.label = label.to_string();
        document.profiles[holder_index].label_source = Some(ProviderAccountLabelSource::Explicit);
        // Supersede any older local open rename for the same account so we don't push stale names.
        document.pending_account_renames.retain(|pending| {
            !(pending.owner_user_id == owner_user_id
                && identity_matches_same_pending_account(&pending.identity, identity)
                && pending.stamp < stamp)
        });
        changed = true;
        if changed {
            self.persist_locked(&document)?;
        }
        Ok(RemoteAccountRenameOutcome::Applied)
    }

    pub fn pending_account_renames(&self) -> Result<Vec<PendingAccountRename>, DaemonError> {
        let document = self.read_document()?;
        Ok(document.pending_account_renames.clone())
    }

    /// Updates delivery progress for one persisted open rename.
    ///
    /// When `all_owner_peers_acked` is true (every currently enrolled peer of the same owner
    /// has acknowledged the rename), the open rename is removed from disk. Otherwise it stays
    /// persisted with the updated `acked_kernel_ids` and `unacked_peer_labels`.
    pub fn record_pending_rename_delivery(
        &self,
        op_id: &str,
        newly_acked_kernel_ids: &[String],
        unacked_peer_labels: Vec<String>,
        all_owner_peers_acked: bool,
    ) -> Result<bool, DaemonError> {
        let mut document = self.write_document()?;
        let Some(index) = document
            .pending_account_renames
            .iter()
            .position(|entry| entry.stamp.op_id == op_id)
        else {
            return Ok(false);
        };
        if all_owner_peers_acked {
            document.pending_account_renames.remove(index);
            self.persist_locked(&document)?;
            return Ok(true);
        }
        let entry = &mut document.pending_account_renames[index];
        let mut changed = false;
        for kernel_id in newly_acked_kernel_ids {
            if !entry.acked_kernel_ids.contains(kernel_id) {
                entry.acked_kernel_ids.push(kernel_id.clone());
                changed = true;
            }
        }
        if entry.unacked_peer_labels != unacked_peer_labels {
            entry.unacked_peer_labels = unacked_peer_labels;
            changed = true;
        }
        if changed {
            self.persist_locked(&document)?;
        }
        Ok(changed)
    }

    /// Returns the effective `ClaudeAccountMode` for an account (`Standard` when unset or missing).
    pub fn claude_mode_for_account(
        &self,
        owner_user_id: &str,
        account_profile: &str,
    ) -> ClaudeAccountMode {
        let Ok(profile) = self.get(owner_user_id, "claude", account_profile) else {
            return ClaudeAccountMode::Standard;
        };
        profile.claude_mode.unwrap_or_default()
    }

    /// Resolves the effective internal launch provider id for a turn: for any Claude agent
    /// (`claude`, `claude-p`, `claude-headless`), reads the account's `claude_mode` (`Standard`
    /// -> `claude-p`, `Interactive` -> `claude-headless`); non-Claude providers pass through.
    pub fn resolve_claude_launch_provider(
        &self,
        owner_user_id: &str,
        provider: &str,
        account_profile: &str,
    ) -> String {
        if crate::provider::canonical_provider_family(provider) != Some("claude") {
            return crate::provider::provider_id_for_launch(provider).to_string();
        }
        self.claude_mode_for_account(owner_user_id, account_profile)
            .provider_id()
            .to_string()
    }

    /// Row 3419: silently preserves `Interactive` mode on upgrade for existing Claude accounts
    /// that do not yet have an explicit `claude_mode` (`claude_mode.is_none()` and no HLC stamp)
    /// when any active agent on that account runs `claude-headless`. Accounts with only
    /// `claude-p` agents, accounts with no agents, and accounts with an explicit `claude_mode`
    /// choice are left untouched.
    pub fn seed_interactive_claude_modes_for_existing_agents<I>(
        &self,
        interactive_accounts: I,
    ) -> Result<usize, DaemonError>
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let targets: Vec<(String, String)> = interactive_accounts.into_iter().collect();
        if targets.is_empty() {
            return Ok(0);
        }
        let mut document = self.write_document()?;
        let mut next = document.clone();
        let mut changed = 0usize;
        for (owner_user_id, account_profile) in targets {
            let Ok(index) =
                resolved_profile_index(&next, &owner_user_id, "claude", &account_profile)
            else {
                continue;
            };
            let holder_id = next
                .name_holder(&next.profiles[index])
                .public
                .profile_id
                .clone();
            let Some(holder_index) = next.profiles.iter().position(|stored| {
                stored.public.owner_user_id == owner_user_id
                    && stored.public.provider == "claude"
                    && stored.public.profile_id == holder_id
            }) else {
                continue;
            };
            let group_ids: BTreeSet<String> = next
                .account_group(&next.profiles[holder_index])
                .into_iter()
                .map(|stored| stored.public.profile_id.clone())
                .collect();
            let already_decided = next.profiles.iter().any(|stored| {
                stored.public.owner_user_id == owner_user_id
                    && stored.public.provider == "claude"
                    && group_ids.contains(&stored.public.profile_id)
                    && (stored.public.claude_mode.is_some() || stored.claude_mode_stamp.is_some())
            });
            if already_decided {
                continue;
            }
            for stored in &mut next.profiles {
                if stored.public.owner_user_id == owner_user_id
                    && stored.public.provider == "claude"
                    && group_ids.contains(&stored.public.profile_id)
                {
                    stored.public.claude_mode = Some(ClaudeAccountMode::Interactive);
                }
            }
            changed += 1;
        }
        if changed > 0 {
            self.persist_locked(&next)?;
            *document = next;
        }
        Ok(changed)
    }

    /// Sets `claude_mode` (`Standard` or `Interactive`) on a Claude account profile, stamps it
    /// with an HLC timestamp, and optionally queues offline-converging cross-machine propagation
    /// (`everywhere == true`).
    #[allow(clippy::too_many_arguments)]
    pub fn set_claude_mode_with_propagation(
        &self,
        owner_user_id: &str,
        provider: &str,
        account_profile: &str,
        mode: ClaudeAccountMode,
        everywhere: bool,
        origin_kernel_id: &str,
        now_ms: u64,
    ) -> Result<(ProviderAccountProfile, Option<PendingAccountClaudeMode>), DaemonError> {
        let provider = normalize_provider(provider)?;
        if provider != "claude" {
            return Err(DaemonError::LocalTransport {
                operation: "set claude account mode",
                message: "Claude mode can only be set on a Claude account.".to_string(),
            });
        }
        let mut document = self.write_document()?;
        let mut next = document.clone();
        let index = resolved_profile_index(&next, owner_user_id, provider, account_profile)?;
        let holder_id = next
            .name_holder(&next.profiles[index])
            .public
            .profile_id
            .clone();
        let holder_index = next
            .profiles
            .iter()
            .position(|stored| {
                stored.public.owner_user_id == owner_user_id
                    && stored.public.provider == provider
                    && stored.public.profile_id == holder_id
            })
            .ok_or_else(|| missing_account_profile(provider, &holder_id))?;

        let existing_stamp = next.profiles[holder_index].claude_mode_stamp.clone();
        let stamp = next.next_hlc_stamp(now_ms, existing_stamp.as_ref(), origin_kernel_id);
        if next.profiles[holder_index].lineage_id.is_none() {
            next.profiles[holder_index].lineage_id = Some(generate_lineage_id());
        }
        let lineage_id = next.profiles[holder_index].lineage_id.clone();

        let group_ids: BTreeSet<String> = next
            .account_group(&next.profiles[holder_index])
            .into_iter()
            .map(|stored| stored.public.profile_id.clone())
            .collect();
        for stored in &mut next.profiles {
            if stored.public.owner_user_id == owner_user_id
                && stored.public.provider == provider
                && group_ids.contains(&stored.public.profile_id)
            {
                if stored.lineage_id.is_none() {
                    stored.lineage_id = lineage_id.clone();
                }
                stored.public.claude_mode = Some(mode);
                stored.claude_mode_stamp = Some(stamp.clone());
            }
        }

        let identity = next.profiles[holder_index].identity_match(origin_kernel_id);
        let pending = if everywhere {
            let entry = PendingAccountClaudeMode {
                owner_user_id: owner_user_id.to_string(),
                identity: identity.clone(),
                claude_mode: mode,
                stamp: stamp.clone(),
                acked_kernel_ids: Vec::new(),
            };
            next.pending_claude_mode_updates.retain(|existing| {
                !(existing.owner_user_id == owner_user_id
                    && identity_matches_same_pending_account(&existing.identity, &identity))
            });
            next.pending_claude_mode_updates.push(entry.clone());
            Some(entry)
        } else {
            None
        };

        let mut result = next.profiles[holder_index].public.clone();
        result.pending_rename_peers = next.pending_rename_peers_for(&next.profiles[holder_index]);
        self.persist_locked(&next)?;
        *document = next;
        Ok((project_usage_freshness(result), pending))
    }

    /// Applies an incoming cross-machine Claude mode update from another kernel of the same owner.
    pub fn apply_remote_claude_mode(
        &self,
        owner_user_id: &str,
        local_kernel_id: &str,
        identity: &ProviderAccountIdentityMatch,
        mode: ClaudeAccountMode,
        stamp: AccountLabelStamp,
    ) -> Result<RemoteAccountRenameOutcome, DaemonError> {
        let provider = normalize_provider(&identity.provider)?;
        if provider != "claude" {
            return Ok(RemoteAccountRenameOutcome::NotPresent);
        }
        let mut document = self.write_document()?;
        let mut next = document.clone();
        let mut changed = next.observe_hlc_stamp(&stamp);

        let matched_indices: Vec<usize> = next
            .profiles
            .iter()
            .enumerate()
            .filter_map(|(index, stored)| {
                stored
                    .matches_remote_identity(owner_user_id, local_kernel_id, identity)
                    .then_some(index)
            })
            .collect();
        if matched_indices.is_empty() {
            if changed {
                self.persist_locked(&next)?;
                *document = next;
            }
            return Ok(RemoteAccountRenameOutcome::NotPresent);
        }

        let mut group_ids = BTreeSet::new();
        for &index in &matched_indices {
            for member in next.account_group(&next.profiles[index]) {
                group_ids.insert(member.public.profile_id.clone());
            }
        }
        let max_existing_stamp = next
            .profiles
            .iter()
            .filter(|stored| {
                stored.public.owner_user_id == owner_user_id
                    && stored.public.provider == provider
                    && group_ids.contains(&stored.public.profile_id)
            })
            .filter_map(|stored| stored.claude_mode_stamp.as_ref())
            .max()
            .cloned();
        if max_existing_stamp
            .as_ref()
            .is_some_and(|existing| existing >= &stamp)
        {
            if changed {
                self.persist_locked(&next)?;
                *document = next;
            }
            return Ok(RemoteAccountRenameOutcome::Superseded);
        }

        let lineage_id = identity.lineage_id.clone().or_else(|| {
            matched_indices
                .iter()
                .find_map(|&index| next.profiles[index].lineage_id.clone())
        });
        for stored in &mut next.profiles {
            if stored.public.owner_user_id == owner_user_id
                && stored.public.provider == provider
                && group_ids.contains(&stored.public.profile_id)
            {
                if stored.lineage_id.is_none() && lineage_id.is_some() {
                    stored.lineage_id = lineage_id.clone();
                }
                stored.public.claude_mode = Some(mode);
                stored.claude_mode_stamp = Some(stamp.clone());
                changed = true;
            }
        }
        next.pending_claude_mode_updates.retain(|pending| {
            !(pending.owner_user_id == owner_user_id
                && identity_matches_same_pending_account(&pending.identity, identity)
                && pending.stamp < stamp)
        });
        if changed {
            self.persist_locked(&next)?;
            *document = next;
        }
        Ok(RemoteAccountRenameOutcome::Applied)
    }

    pub fn pending_claude_mode_updates(
        &self,
    ) -> Result<Vec<PendingAccountClaudeMode>, DaemonError> {
        let document = self.read_document()?;
        Ok(document.pending_claude_mode_updates.clone())
    }

    pub fn record_pending_claude_mode_delivery(
        &self,
        op_id: &str,
        newly_acked_kernel_ids: &[String],
        all_owner_peers_acked: bool,
    ) -> Result<bool, DaemonError> {
        let mut document = self.write_document()?;
        let Some(index) = document
            .pending_claude_mode_updates
            .iter()
            .position(|entry| entry.stamp.op_id == op_id)
        else {
            return Ok(false);
        };
        let mut next = document.clone();
        if all_owner_peers_acked {
            next.pending_claude_mode_updates.remove(index);
            self.persist_locked(&next)?;
            *document = next;
            return Ok(true);
        }
        let entry = &mut next.pending_claude_mode_updates[index];
        let mut changed = false;
        for kernel_id in newly_acked_kernel_ids {
            if !entry.acked_kernel_ids.contains(kernel_id) {
                entry.acked_kernel_ids.push(kernel_id.clone());
                changed = true;
            }
        }
        if changed {
            self.persist_locked(&next)?;
            *document = next;
        }
        Ok(changed)
    }
}

/// Persisted cross-machine Claude mode update waiting for offline peers to reconnect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingAccountClaudeMode {
    pub owner_user_id: String,
    pub identity: ProviderAccountIdentityMatch,
    pub claude_mode: ClaudeAccountMode,
    pub stamp: AccountLabelStamp,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acked_kernel_ids: Vec<String>,
}
