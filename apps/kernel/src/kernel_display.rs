//! chariox-kernel-display: the Linux native display worker and its C capture/codec build
//! (docs/KERNEL_CRATE_SPLIT.md). The kernel binary runs it; chariox-kernel re-exports it.

/// MP-08/MP-10/MP-11: native capture slot files (`<pool>/<index>`). Defined
/// outside the optional native worker, because the browser controller's crash
/// cleanup runs in every Unix build; the worker allocates exactly these.
pub const RASTER_SLOT_NAMES: [&str; 6] = ["0", "1", "2", "3", "4", "5"];

#[cfg(all(feature = "native-display", target_os = "linux"))]
pub mod display_native;
