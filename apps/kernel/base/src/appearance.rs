//! The appearance tools' side of the person document (agents/l18plan/PLAN.md
//! B.8): the token registry the kernel checks values against, and what each
//! tool writes to this kernel's copy. The tools themselves, with their owner
//! check and their results, are `runtime/state/appearance_tools.rs`.

pub mod asset_sniff;
mod edit;
mod registry;
pub mod theme_archive;
mod token_value;

pub use edit::{
    check_tokens, plan_reset, plan_set, plan_undo, HeldCopy, LastChange, LayoutChange, Write,
};
pub use registry::{registry, Base};

use serde::Serialize;
use std::collections::BTreeMap;

/// Token values an agent shows on this kernel's open clients until `ends_at_ms`, over the active theme; never written
/// to the document. The `preview` of the `person_doc` kernel resource.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Preview {
    /// By token name, as an override names it (`accent`, `pane-keyword`).
    pub tokens: BTreeMap<String, String>,
    pub seconds: u64,
    /// This kernel's clock; its watches read the resource again at that moment.
    pub ends_at_ms: u64,
    pub by: String,
}

#[cfg(test)]
mod tests;
