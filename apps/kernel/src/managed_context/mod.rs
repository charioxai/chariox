// Generated upper facade for split module `managed_context`.
pub use chariox_kernel_base::managed_context::*;

pub(crate) mod startup_health;

#[cfg(test)]
pub mod outbound_service {
    pub use chariox_kernel_base::managed_context::outbound_service::*;
    #[cfg(feature = "test-group-surface")]
    mod owner_expiry_tests;
    pub mod operation_store {
        pub use chariox_kernel_base::managed_context::outbound_service::operation_store::*;
        #[cfg(feature = "test-group-surface")]
        mod owner_rebinding_tests;
        #[cfg(feature = "test-group-surface")]
        mod tests;
    }
}
#[cfg(test)]
pub mod package {
    pub use chariox_kernel_base::managed_context::package::*;
    #[cfg(feature = "test-group-surface")]
    mod tests;
}
#[cfg(test)]
pub mod transfer {
    pub use chariox_kernel_base::managed_context::transfer::*;
    #[cfg(feature = "test-group-surface")]
    mod tests;
}
