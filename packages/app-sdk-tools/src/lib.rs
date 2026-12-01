//! Build-time WASI compatibility. This never extends kernel admission.

#[cfg(feature = "component-drills")]
pub mod catalog_path;
mod compat;
pub use compat::prepare_component;
