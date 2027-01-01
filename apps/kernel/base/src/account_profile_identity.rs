// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Claude account identity groups retain each profile's native execution scope.

use super::*;

const CLAUDE_STATE_FILE: &str = ".claude.json";
const ANTIGRAVITY_PROJECT_ID_RELATIVE_PATH: &str = "antigravity-acp/cache/default_project_id.txt";
const MAX_ANTIGRAVITY_ACCOUNT_ID_BYTES: usize = 256;

impl ProviderAccountLocator {
    /// Non-secret Google Cloud Code companion project ID written by official `agy usage --json`.
    /// Never reads credentials or OAuth tokens.
    pub fn antigravity_account_id(&self) -> Option<String> {
        let Self::Antigravity { gemini_dir } = self else {
            return None;
        };
        let contents = read_bounded_regular_file_no_follow(
            &gemini_dir.join(ANTIGRAVITY_PROJECT_ID_RELATIVE_PATH),
            MAX_ANTIGRAVITY_ACCOUNT_ID_BYTES,
            ANTIGRAVITY_PROJECT_ID_RELATIVE_PATH,
        )
        .ok()??;
        normalize_antigravity_account_id(std::str::from_utf8(&contents).ok()?)
    }

    pub fn claude_account_id(&self) -> Option<String> {
        let Self::Claude {
            claude_config_dir,
            ambient_default,
        } = self
        else {
            return None;
        };
        let state_dir = if *ambient_default == Some(true) {
            claude_config_dir.parent()?
        } else {
            claude_config_dir
        };
        let contents = read_bounded_regular_file_no_follow(
            &state_dir.join(CLAUDE_STATE_FILE),
            MAX_MATERIALIZATION_BYTES,
            CLAUDE_STATE_FILE,
        )
        .ok()??;
        crate::slice_provider_auth::claude_oauth_account_id(&contents)
    }

    pub fn claude_email_identity(&self) -> Option<String> {
        let Self::Claude {
            claude_config_dir,
            ambient_default,
        } = self
        else {
            return None;
        };
        let state_dir = if *ambient_default == Some(true) {
            claude_config_dir.parent()?
        } else {
            claude_config_dir
        };
        let contents = read_bounded_regular_file_no_follow(
            &state_dir.join(CLAUDE_STATE_FILE),
            MAX_MATERIALIZATION_BYTES,
            CLAUDE_STATE_FILE,
        )
        .ok()??;
        let text = std::str::from_utf8(&contents).ok()?;
        let value: serde_json::Value = serde_json::from_str(text).ok()?;
        value
            .pointer("/oauthAccount/emailAddress")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    /// Reads Codex `tokens.account_id` from `auth.json` without exposing any secret token.
    pub fn codex_account_id(&self) -> Option<String> {
        let Self::Codex { codex_home } = self else {
            return None;
        };
        let contents = read_bounded_regular_file_no_follow(
            &codex_home.join("auth.json"),
            MAX_MATERIALIZATION_BYTES,
            "auth.json",
        )
        .ok()??;
        let text = std::str::from_utf8(&contents).ok()?;
        crate::slice_provider_auth::parse_codex_auth_json(text)?.account_id
    }
}

impl StoredProviderAccountProfile {
    fn uses_chariox_login(&self) -> Result<bool, DaemonError> {
        crate::provider::provider_account_credential_registered(
            &self.public.owner_user_id,
            &self.public.provider,
            &self.public.profile_id,
        )
    }

    pub fn observe_antigravity_account_id(&mut self) {
        if let Some(observed) = self.locator.antigravity_account_id() {
            self.antigravity_account_id = Some(observed);
        }
    }

    pub fn resolved_antigravity_account_id(&self) -> Option<String> {
        self.locator.antigravity_account_id().or_else(|| {
            self.antigravity_account_id
                .as_deref()
                .and_then(normalize_antigravity_account_id)
        })
    }

    pub fn observe_claude_account_id(&mut self) -> Result<(), DaemonError> {
        let observed = self.locator.claude_account_id();
        if observed.is_none() && self.provider_account_id.is_none() {
            return Ok(());
        }
        // A Chariox setup-token login preserves any previously known or on-disk account identity;
        // never wipe `provider_account_id` when a setup token is registered.
        if self.uses_chariox_login()? {
            if self.provider_account_id.is_none() {
                if let Some(observed) = observed {
                    self.provider_account_id = Some(observed);
                }
            }
            return Ok(());
        }
        if observed.is_some() || !self.materialized_replica {
            self.provider_account_id = observed;
        }
        Ok(())
    }

    pub fn observe_codex_account_id(&mut self) {
        if let Some(observed) = self.locator.codex_account_id() {
            self.provider_account_id = Some(observed);
        }
    }

    /// Refreshes provider-issued account IDs directly from the typed locator without branching on provider strings.
    pub fn observe_locator_account_ids(&mut self) -> Result<(), DaemonError> {
        match &self.locator {
            ProviderAccountLocator::Claude { .. } => self.observe_claude_account_id()?,
            ProviderAccountLocator::Codex { .. } => self.observe_codex_account_id(),
            ProviderAccountLocator::Antigravity { .. } => self.observe_antigravity_account_id(),
            ProviderAccountLocator::Opencode { .. } => {}
        }
        Ok(())
    }

    fn group_rank(&self) -> (bool, u8) {
        (
            self.public.auth_state == ProviderAccountAuthState::Authenticated,
            self.name_priority(),
        )
    }

    fn name_priority(&self) -> u8 {
        if crate::account_profile::account_copy::is_generated_copy_label(
            &self.public.label,
            &self.public.profile_id,
        ) {
            return u8::from(self.public.is_default);
        }
        match (self.label_source, self.public.is_default) {
            (Some(ProviderAccountLabelSource::Explicit), true) => 4,
            (Some(ProviderAccountLabelSource::Explicit), false) => 3,
            (_, true) => 2,
            _ => 1,
        }
    }

    fn matches_account_identity(&self, other: &Self) -> bool {
        if self.public.owner_user_id != other.public.owner_user_id
            || self.public.provider != other.public.provider
        {
            return false;
        }
        // Conflicting full emails or conflicting provider account IDs are always distinct accounts.
        if let (Some(a), Some(b)) = (
            normalized_account_identity(self.public.identity_summary.as_deref()),
            normalized_account_identity(other.public.identity_summary.as_deref()),
        ) {
            if !a.eq_ignore_ascii_case(b) {
                return false;
            }
        }
        if let (Some(a), Some(b)) = (
            self.provider_account_id.as_deref(),
            other.provider_account_id.as_deref(),
        ) {
            if !a.eq_ignore_ascii_case(b) {
                return false;
            }
            if provider_account_id_uniquely_identifies_account(&self.public.provider) {
                return true;
            }
        }
        if self.public.provider == "claude" {
            if let (Some(a), Some(b)) = (
                normalized_account_identity(self.public.identity_summary.as_deref()),
                normalized_account_identity(other.public.identity_summary.as_deref()),
            ) {
                if a.eq_ignore_ascii_case(b) {
                    return true;
                }
            }
            return self.lineage_id.is_some() && self.lineage_id == other.lineage_id;
        }
        if self.public.provider == "antigravity" {
            if let (Some(a), Some(b)) = (
                self.resolved_antigravity_account_id(),
                other.resolved_antigravity_account_id(),
            ) {
                if a.eq_ignore_ascii_case(&b) {
                    return true;
                }
            }
        }
        if let (Some(a), Some(b)) = (
            normalized_account_identity(self.public.identity_summary.as_deref()),
            normalized_account_identity(other.public.identity_summary.as_deref()),
        ) {
            if a.eq_ignore_ascii_case(b) {
                return true;
            }
        }
        self.lineage_id.is_some() && self.lineage_id == other.lineage_id
    }
}

impl RegistryDocument {
    pub fn claude_account(
        &self,
        owner: &str,
        account_id: &str,
    ) -> Option<&StoredProviderAccountProfile> {
        self.claude_bindings(owner, account_id)
            .fold(None, |preferred, candidate| match preferred {
                Some(existing) if existing.name_priority() >= candidate.name_priority() => {
                    Some(existing)
                }
                _ => Some(candidate),
            })
    }

    pub fn antigravity_account(
        &self,
        owner: &str,
        account_id: &str,
    ) -> Option<&StoredProviderAccountProfile> {
        self.profiles
            .iter()
            .filter(|stored| {
                stored.public.owner_user_id == owner
                    && stored.public.provider == "antigravity"
                    && stored
                        .resolved_antigravity_account_id()
                        .is_some_and(|id| id.eq_ignore_ascii_case(account_id))
            })
            .fold(None, |preferred, candidate| match preferred {
                Some(existing) if existing.name_priority() >= candidate.name_priority() => {
                    Some(existing)
                }
                _ => Some(candidate),
            })
    }

    fn claude_bindings<'a, 'query>(
        &'a self,
        owner: &'query str,
        account_id: &'query str,
    ) -> impl Iterator<Item = &'a StoredProviderAccountProfile> + use<'a, 'query> {
        self.profiles.iter().filter(move |stored| {
            stored.public.owner_user_id == owner
                && stored.public.provider == "claude"
                && stored.provider_account_id.as_deref() == Some(account_id)
        })
    }

    /// All stored profiles belonging to the same real account as `seed` (connected component over
    /// provider account IDs and normalized account identities, e.g. email or Antigravity project ID).
    pub(super) fn account_group<'a>(
        &'a self,
        seed: &'a StoredProviderAccountProfile,
    ) -> Vec<&'a StoredProviderAccountProfile> {
        let mut group = vec![seed];
        loop {
            let before = group.len();
            for candidate in &self.profiles {
                if group
                    .iter()
                    .any(|existing| std::ptr::eq(*existing, candidate))
                {
                    continue;
                }
                if group
                    .iter()
                    .any(|member| member.matches_account_identity(candidate))
                {
                    group.push(candidate);
                }
            }
            if group.len() == before {
                break;
            }
        }
        // Preserve registry order so tie-breaking is deterministic regardless of seed.
        self.profiles
            .iter()
            .filter(|stored| group.iter().any(|member| std::ptr::eq(*member, *stored)))
            .collect()
    }

    /// The binding a group presents: a usable sign-in beats an unusable one, then the
    /// better-named binding. The display name is chosen separately by `account_name_holder`.
    fn group_representative<'a>(
        group: &[&'a StoredProviderAccountProfile],
    ) -> Option<&'a StoredProviderAccountProfile> {
        group
            .iter()
            .copied()
            .fold(None, |preferred, candidate| match preferred {
                Some(existing) if existing.group_rank() >= candidate.group_rank() => Some(existing),
                _ => Some(candidate),
            })
    }

    fn group_name_holder<'a>(
        group: &[&'a StoredProviderAccountProfile],
    ) -> Option<&'a StoredProviderAccountProfile> {
        group
            .iter()
            .copied()
            .fold(None, |preferred, candidate| match preferred {
                Some(existing) if existing.name_priority() >= candidate.name_priority() => {
                    Some(existing)
                }
                _ => Some(candidate),
            })
    }

    /// The binding a group presents: a usable sign-in beats an unusable one, then the
    /// better-named binding. The display name is chosen separately by `claude_account`.
    fn claude_representative(
        &self,
        owner: &str,
        account_id: &str,
    ) -> Option<&StoredProviderAccountProfile> {
        self.claude_bindings(owner, account_id)
            .fold(None, |preferred, candidate| match preferred {
                Some(existing) if existing.group_rank() >= candidate.group_rank() => Some(existing),
                _ => Some(candidate),
            })
    }

    pub fn visible_profile(
        &self,
        stored: &StoredProviderAccountProfile,
    ) -> Option<ProviderAccountProfile> {
        let group = self.account_group(stored);
        if group.len() <= 1 {
            let mut public = stored.public.clone();
            public.pending_rename_peers = self.pending_rename_peers_for(stored);
            return Some(project_usage_freshness(public));
        }
        if !std::ptr::eq(stored, Self::group_representative(&group)?) {
            return None;
        }
        let mut public = stored.public.clone();
        public.label = Self::group_name_holder(&group)?.public.label.clone();
        public.is_default = group.iter().any(|binding| binding.public.is_default);
        if public.identity_summary.is_none() {
            public.identity_summary = group
                .iter()
                .find_map(|binding| binding.public.identity_summary.clone());
        }
        // Any binding may be the one agents resume on, so the row shows the newest reading.
        if let Some(newest) = group
            .iter()
            .map(|binding| &binding.public.usage)
            .filter(|usage| usage.observed_at_ms > public.usage.observed_at_ms)
            .max_by_key(|usage| usage.observed_at_ms)
        {
            public.usage = ProviderAccountUsageSnapshot {
                profile_id: public.profile_id.clone(),
                ..newest.clone()
            };
        }
        let mut pending = Vec::new();
        for member in &group {
            for peer in self.pending_rename_peers_for(member) {
                if !pending.contains(&peer) {
                    pending.push(peer);
                }
            }
        }
        public.pending_rename_peers = pending;
        Some(project_usage_freshness(public))
    }

    /// The binding that stands for `stored`'s account when it is chosen by name or as the default.
    /// Selection by profile ID stays exact so existing agents keep their own binding.
    pub fn named_binding<'a>(
        &'a self,
        stored: &'a StoredProviderAccountProfile,
    ) -> &'a StoredProviderAccountProfile {
        let group = self.account_group(stored);
        if group.len() <= 1 {
            return stored;
        }
        Self::group_representative(&group).unwrap_or(stored)
    }

    /// The binding whose label is the account's displayed name, so a rename lands where it shows.
    pub fn name_holder<'a>(
        &'a self,
        stored: &'a StoredProviderAccountProfile,
    ) -> &'a StoredProviderAccountProfile {
        let group = self.account_group(stored);
        if group.len() <= 1 {
            return stored;
        }
        Self::group_name_holder(&group).unwrap_or(stored)
    }

    /// The binding to show for a known account, for callers that return one profile.
    pub fn claude_visible_profile(
        &self,
        owner: &str,
        account_id: &str,
    ) -> Option<ProviderAccountProfile> {
        self.visible_profile(self.claude_representative(owner, account_id)?)
    }

    pub fn remember_claude_merges(&mut self) -> bool {
        let mut changed = false;
        for merge in self.claude_merge_records() {
            if !self.claude_account_merges.contains(&merge) {
                self.claude_account_merges.push(merge);
                changed = true;
            }
        }
        changed
    }

    pub fn backfill_claude_account_ids(&mut self) -> bool {
        let mut changed = false;
        for stored in &mut self.profiles {
            if stored.provider_account_id.is_none() {
                if let Some(id) = stored
                    .locator
                    .claude_account_id()
                    .or_else(|| stored.locator.codex_account_id())
                {
                    stored.provider_account_id = Some(id);
                    changed = true;
                }
            }
        }
        changed
    }

    fn claude_merge_records(&self) -> Vec<ClaudeAccountMerge> {
        self.profiles
            .iter()
            .filter_map(|stored| {
                let account_id = stored.provider_account_id.as_deref()?;
                let owner = &stored.public.owner_user_id;
                if !std::ptr::eq(stored, self.claude_account(owner, account_id)?) {
                    return None;
                }
                let former_names: Vec<_> = self
                    .claude_bindings(owner, account_id)
                    .filter(|binding| !std::ptr::eq(stored, *binding))
                    .map(|binding| binding.public.label.clone())
                    .collect();
                (!former_names.is_empty()).then(|| ClaudeAccountMerge {
                    owner_user_id: owner.clone(),
                    profile_id: stored.public.profile_id.clone(),
                    name: stored.public.label.clone(),
                    former_names,
                })
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaudeAccountMerge {
    owner_user_id: String,
    profile_id: String,
    name: String,
    former_names: Vec<String>,
}

/// Whether `provider_account_id` uniquely identifies one person's account for `provider`.
/// Codex's `auth.json` `tokens.account_id` is the ChatGPT workspace/team ID shared by all
/// members of one ChatGPT Team workspace, so it may tell different workspaces apart but must
/// never join two profiles without matching full email or lineage.
pub(super) fn provider_account_id_uniquely_identifies_account(provider: &str) -> bool {
    provider != "codex"
}

pub fn normalize_antigravity_account_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    // `agy` writes this shared placeholder for every personal account without its own Cloud project.
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("default-cli-project")
        || trimmed.len() > 128
        || !trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
    {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

pub fn imported_claude_account_id(
    provider: &str,
    profile: &ProviderAccountReplicaMetadata,
) -> Result<Option<String>, DaemonError> {
    profile.provider_account_id.as_deref().map(|id| {
        if provider == "claude" {
            if let Some(id) = crate::slice_provider_auth::normalize_claude_oauth_account_id(id) {
                return Ok(id);
            }
        }
        Err(registry_error("import account profile", "The source machine sent an invalid provider account ID. Refresh the account on the source machine and try again."))
    }).transpose()
}

#[cfg(test)]
mod placeholder_account_id_tests {
    use super::normalize_antigravity_account_id;

    #[test]
    fn row1150_shared_default_project_is_not_an_account_identity() {
        assert_eq!(
            normalize_antigravity_account_id("default-cli-project\n"),
            None
        );
        assert_eq!(
            normalize_antigravity_account_id("Default-CLI-Project"),
            None
        );
        assert_eq!(
            normalize_antigravity_account_id("My-Project-123"),
            Some("my-project-123".to_owned())
        );
    }
}
