//! The person document: themes, appearance and layout, one copy on every
//! client and kernel the person owns. Every write is one entry; any two
//! copies merge without conflicts, in any order. The TypeScript engine in
//! `packages/kernel-client` (`person-doc*.ts`) runs the same vectors,
//! `fixtures/person-doc/merge-vectors.json`. A theme's files are asset
//! references (`assets.rs`), kept by `crate::person_assets`.

mod assets;
mod canonical;
mod entry;
mod paths;
mod position;
mod resolve;
mod stamp;

pub(crate) use assets::is_sha256;
pub use canonical::{document_hash, merge};
pub use entry::{Entry, Refusal, RefusalCode};
pub use position::{is_position, position_between, PositionRefused};
pub use resolve::{
    resolve, ResolvedAppearance, ResolvedDock, ResolvedDockApp, ResolvedLayout, ResolvedLayouts,
    ResolvedPersonDoc, ResolvedTheme, ResolvedThemeAssets, ResolvedTokens,
};
pub use stamp::{next, observe, Stamp};

#[cfg(test)]
mod tests;
