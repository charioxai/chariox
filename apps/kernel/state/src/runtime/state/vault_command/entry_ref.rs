//! One name-to-id step for every Vault tool that takes an entry
//! (`use_env`, `write_file`, `copy_for_use`): the exact credential_id wins;
//! otherwise a description that names exactly one entry; an ambiguous name is
//! refused and lists the candidate ids. A name that matches nothing passes
//! through unchanged, so each tool keeps its own "no entry" refusal. A leased
//! worker reads the entry names from its home kernel, which owns the Vault.
use super::*;

pub struct EntryName {
    pub id: String,
    pub description: Option<String>,
    /// This entry exists and its kernel cannot read it.
    pub unreadable: bool,
}

pub fn resolve_entry_ref(entries: &[EntryName], reference: &str) -> Result<String, DaemonError> {
    if let Some(entry) = entries.iter().find(|entry| entry.id == reference) {
        return if entry.unreadable {
            Err(unreadable(reference))
        } else {
            Ok(reference.to_string())
        };
    }
    let needle = reference.trim().to_lowercase();
    if needle.is_empty() {
        return Ok(reference.to_string());
    }
    let named: Vec<&EntryName> = entries
        .iter()
        .filter(|entry| {
            entry
                .description
                .as_deref()
                .is_some_and(|d| d.trim().to_lowercase() == needle)
        })
        .collect();
    match named.as_slice() {
        [] => Ok(reference.to_string()),
        [entry] if entry.unreadable => Err(unreadable(&entry.id)),
        [entry] => Ok(entry.id.clone()),
        entries => Err(error(format!(
            "more than one Vault entry is described as `{}`: {}; name one by credential_id",
            reference.trim(),
            entries
                .iter()
                .map(|entry| if entry.unreadable {
                    format!("{} (cannot be read)", entry.id)
                } else {
                    entry.id.clone()
                })
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

fn unreadable(id: &str) -> DaemonError {
    error(format!(
        "Chariox cannot read the Vault entry `{id}`. It was left as it is. On the owner's word it can be removed or replaced."
    ))
}

/// The `chariox.list_credential_handles` answer of this kernel; `unreadable` is there only when an
/// entry cannot be read.
pub fn listing(
    service: &crate::secret::RuntimeSecretService,
) -> Result<serde_json::Value, DaemonError> {
    let unreadable = crate::credential::CharioxCredentialRegistry::user()?
        .inventory()?
        .unreadable;
    let mut payload = serde_json::json!({ "credentials": service.list_handles() });
    if !unreadable.is_empty() {
        payload["unreadable"] = serde_json::json!(unreadable);
    }
    Ok(payload)
}

/// The names in a `chariox.list_credential_handles` answer.
pub fn entries_from_listing(payload: &serde_json::Value) -> Vec<EntryName> {
    let read = |list: &str, name: &str, unreadable: bool| {
        payload[list]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| {
                Some(EntryName {
                    id: item["id"].as_str()?.to_string(),
                    description: item[name].as_str().map(str::to_string),
                    unreadable,
                })
            })
            .collect::<Vec<_>>()
    };
    let mut entries = read("credentials", "description", false);
    entries.extend(read("unreadable", "name", true));
    entries
}

/// The entries without one id, such as a copy that already carries its source's label.
pub fn without(entries: &[EntryName], id: &str) -> Vec<EntryName> {
    entries
        .iter()
        .filter(|entry| entry.id != id)
        .map(|entry| EntryName {
            id: entry.id.clone(),
            description: entry.description.clone(),
            unreadable: entry.unreadable,
        })
        .collect()
}

impl KernelRuntimeState {
    /// Resolve every reference against the owner's Vault entries once. A leased worker asks its
    /// home kernel, which owns the Vault, for the entry names; the answer is the exact id, so
    /// masking and the home's own checks see the same id.
    pub async fn resolve_entry_refs<'a>(
        &self,
        home: Option<&crate::transport::relay_peer::RemoteExtensionInvocationContext>,
        references: impl IntoIterator<Item = &'a str>,
        exclude: Option<&str>,
    ) -> Result<Vec<String>, DaemonError> {
        let mut entries = self.vault_entry_names(home).await?;
        if let Some(id) = exclude {
            entries = without(&entries, id);
        }
        references
            .into_iter()
            .map(|reference| resolve_entry_ref(&entries, reference))
            .collect()
    }

    /// The entries of the Vault a run uses: this kernel's, or for a leased run its home
    /// kernel's, which lists them itself.
    pub async fn vault_entry_names(
        &self,
        home: Option<&crate::transport::relay_peer::RemoteExtensionInvocationContext>,
    ) -> Result<Vec<EntryName>, DaemonError> {
        let Some(home) = home else {
            let inventory = crate::credential::CharioxCredentialRegistry::user()?.inventory()?;
            let readable = inventory.credentials.into_iter().map(|entry| EntryName {
                id: entry.id,
                description: entry.description,
                unreadable: false,
            });
            let unreadable = inventory.unreadable.into_iter().map(|entry| EntryName {
                id: entry.id,
                description: Some(entry.name),
                unreadable: true,
            });
            return Ok(readable.chain(unreadable).collect());
        };
        let listed = self
            .forward_vault_tool_to_home(
                home.clone(),
                crate::transport::runtime_tools::LIST_CREDENTIAL_HANDLES_TOOL,
                serde_json::json!({}),
            )
            .await?;
        Ok(entries_from_listing(&listed.payload))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, description: Option<&str>) -> EntryName {
        EntryName {
            id: id.into(),
            description: description.map(str::to_string),
            unreadable: false,
        }
    }

    /// Row 3274: a name that also fits an entry this kernel cannot read never means the other one.
    #[test]
    fn a_name_that_fits_an_unreadable_entry_is_refused() {
        let listing = serde_json::json!({
            "credentials": [
                {"id": "good", "description": "Mail password"},
                {"id": "other", "description": "Other"}],
            "unreadable": [{"id": "damaged", "name": "Mail password", "message": "One sentence."}]});
        let entries = entries_from_listing(&listing);
        let refused = |entries: &[EntryName], name: &str| {
            resolve_entry_ref(entries, name).unwrap_err().to_string()
        };
        let both = refused(&entries, "mail password");
        assert!(both.contains("good, damaged (cannot be read)"), "{both}");
        assert_eq!(resolve_entry_ref(&entries, "good").unwrap(), "good");
        assert_eq!(resolve_entry_ref(&entries, "other").unwrap(), "other");
        assert!(refused(&entries, "damaged").contains("cannot read"));
        let alone = without(&entries, "good");
        assert!(refused(&alone, "Mail password").contains("cannot read the Vault entry `damaged`"));
    }

    #[test]
    fn the_home_listing_is_read_as_ids_and_descriptions() {
        let listing = serde_json::json!({"credentials":[
            {"id":"a1","description":"Webhook signing secret","allowed_hosts":["x"]},
            {"id":"b2"},
            {"description":"no id"}]});
        let entries = entries_from_listing(&listing);
        assert_eq!(entries.len(), 2, "an item without an id is skipped");
        assert_eq!(
            resolve_entry_ref(&entries, "webhook signing SECRET").unwrap(),
            "a1"
        );
        assert!(entries_from_listing(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn entry_cases() {
        {
            eprintln!("case: an_excluded_entry_does_not_make_a_name_ambiguous");
            let entries = [
                entry("src", Some("deploy key")),
                entry("copy", Some("deploy key")),
            ];
            assert!(resolve_entry_ref(&entries, "deploy key").is_err());
            let rest = without(&entries, "copy");
            assert_eq!(resolve_entry_ref(&rest, "deploy key").unwrap(), "src");
        }
        {
            eprintln!("case: the_exact_id_wins_even_when_another_entry_is_described_with_it");
            let entries = [
                entry("gen-1", Some("gen-2")),
                entry("gen-2", Some("webhook")),
            ];
            assert_eq!(resolve_entry_ref(&entries, "gen-2").unwrap(), "gen-2");
        }
        {
            eprintln!("case: a_unique_description_names_its_entry_ignoring_case_and_edges");
            let entries = [
                entry("a1", Some("Webhook signing secret")),
                entry("b2", Some("deploy key")),
            ];
            assert_eq!(
                resolve_entry_ref(&entries, "  webhook SIGNING secret ").unwrap(),
                "a1"
            );
        }
        {
            eprintln!("case: an_ambiguous_description_is_refused_and_lists_the_ids");
            let entries = [
                entry("a1", Some("deploy key")),
                entry("b2", Some("Deploy key")),
            ];
            let refused = resolve_entry_ref(&entries, "deploy key")
                .unwrap_err()
                .to_string();
            assert!(
                refused.contains("a1") && refused.contains("b2"),
                "{refused}"
            );
            assert!(refused.contains("more than one"), "{refused}");
        }
    }

    #[test]
    fn a_name_that_matches_nothing_passes_through_for_the_tool_to_refuse() {
        let entries = [entry("a1", Some("deploy key")), entry("b2", None)];
        assert_eq!(resolve_entry_ref(&entries, "nope").unwrap(), "nope");
        assert_eq!(resolve_entry_ref(&entries, "").unwrap(), "");
    }

    #[test]
    fn an_entry_without_a_description_is_only_reachable_by_id() {
        let entries = [entry("b2", None)];
        assert_eq!(resolve_entry_ref(&entries, "b2").unwrap(), "b2");
    }
}
