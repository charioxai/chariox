// Generated upper facade for split module `durable_state`.
pub use chariox_kernel_state::durable_state::*;

#[cfg(test)]
pub mod app_active_release {
    pub use chariox_kernel_base::durable_state::app_active_release::*;
    #[cfg(feature = "test-group-surface")]
    mod tests;
}
#[cfg(test)]
pub mod app_event_delivery {
    pub use chariox_kernel_base::durable_state::app_event_delivery::*;
    #[cfg(feature = "test-group-surface")]
    mod tests;
}
