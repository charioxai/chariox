//! Recheck the normalized capability decision on the existing kernel writer.
use super::*;
use chariox_app_runtime::installation::activation::{
    approval_requirement, ApprovalRequirement, AuthoritySet,
};
use rusqlite::{params, OptionalExtension, Transaction};

fn read(tx: &Transaction<'_>, id: &str, generation: u64) -> Result<Option<AuthoritySet>> {
    let json: Option<String> = store::sql(tx.query_row("SELECT authority_json FROM app_installation_authority WHERE installation_id=?1 AND generation=?2", params![id,generation as i64], |r| r.get(0)).optional())?;
    let stored: Option<AuthoritySet> = json
        .map(|value| serde_json::from_str(&value).map_err(|_| InstallOperationError::Storage))
        .transpose()?;
    // Older generations predate the normalized table, or hold a record
    // from before a right had its own atom. Their committed review is
    // derived from the verified package, with the same protected routes;
    // input schemas never grant authority.
    let review: Option<String> = store::sql(tx.query_row("SELECT review_json FROM app_installation_operations WHERE installation_id=?1 AND generation=?2 AND phase='committed' AND review_json IS NOT NULL LIMIT 1", params![id,generation as i64], |r| r.get(0)).optional())?;
    let Some(review) = review else {
        return Ok(stored);
    };
    let review: serde_json::Value =
        serde_json::from_str(&review).map_err(|_| InstallOperationError::Storage)?;
    let capabilities = serde_json::from_value(review["capabilities"].clone())
        .map_err(|_| InstallOperationError::Storage)?;
    let mut actions = review["actions"]
        .as_array()
        .cloned()
        .ok_or(InstallOperationError::Storage)?;
    for action in &mut actions {
        action["inputSchema"] = serde_json::json!({});
    }
    let actions: Vec<chariox_app_package::ActionDeclaration> =
        serde_json::from_value(actions.into()).map_err(|_| InstallOperationError::Storage)?;
    let reviewed = AuthoritySet::of(&capabilities, &actions);
    Ok(Some(match stored {
        Some(stored) => stored.or(reviewed),
        None => reviewed,
    }))
}

/// Whether the owner's approval of the installed release covers the staged one, by the one approval
/// rule. `None` for an installed release the kernel holds no record of rights for.
pub fn requirement_in(
    tx: &Transaction<'_>,
    token: &StageToken,
) -> Result<Option<ApprovalRequirement>> {
    let approved = read(tx, &token.installation_id, token.base_generation)?;
    let candidate = read(tx, &token.installation_id, token.generation)?;
    Ok(approved
        .zip(candidate)
        .map(|(approved, candidate)| approval_requirement(Some(&approved), &candidate)))
}

/// Every right of the staged release, for a question about an installed release without a record: none
/// of them can be shown as already approved. A release that asks for nothing adds nothing.
pub fn unrecorded_requirement_in(
    tx: &Transaction<'_>,
    token: &StageToken,
) -> Result<Option<ApprovalRequirement>> {
    Ok(read(tx, &token.installation_id, token.generation)?
        .map(|candidate| approval_requirement(Some(&AuthoritySet::default()), &candidate)))
}

pub fn reuses_in(tx: &Transaction<'_>, token: &StageToken) -> Result<bool> {
    Ok(requirement_in(tx, token)? == Some(ApprovalRequirement::Reuse))
}
