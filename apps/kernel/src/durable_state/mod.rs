// Generated upper facade for split module `durable_state`.
pub use chariox_kernel_base::durable_state::*;

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_http;
pub(crate) mod app_snapshot_restore;

#[cfg(test)]
pub mod app_active_release {
    pub use chariox_kernel_base::durable_state::app_active_release::*;
    mod tests;
}
#[cfg(test)]
pub mod app_event_delivery {
    pub use chariox_kernel_base::durable_state::app_event_delivery::*;
    mod tests;
}
