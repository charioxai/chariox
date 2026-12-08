//! The appearance tools' side of the person document (agents/l18plan/PLAN.md
//! B.8): the token registry the kernel checks values against, and what each
//! tool writes to this kernel's copy. The tools themselves, with their owner
//! check and their results, are `runtime/state/appearance_tools.rs`.

pub(crate) mod asset_sniff;
mod edit;
mod registry;
pub(crate) mod theme_archive;
mod token_value;

pub(crate) use edit::{
    check_tokens, plan_reset, plan_set, plan_undo, HeldCopy, LastChange, LayoutChange, Write,
};
pub(crate) use registry::{registry, Base};

use serde::Serialize;
use std::collections::BTreeMap;

/// Token values an agent shows on this kernel's open clients until `ends_at_ms`, over the active theme; never written
/// to the document. The `preview` of the `person_doc` kernel resource.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Preview {
    /// By token name, as an override names it (`accent`, `pane-keyword`).
    pub(crate) tokens: BTreeMap<String, String>,
    pub(crate) seconds: u64,
    /// This kernel's clock; its watches read the resource again at that moment.
    pub(crate) ends_at_ms: u64,
    pub(crate) by: String,
}

#[cfg(test)]
mod tests;
