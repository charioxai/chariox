// Generated upper facade for split module `managed_context`.
pub use chariox_kernel_base::managed_context::*;

pub(crate) mod startup_health;

#[cfg(test)]
pub mod outbound_service {
    pub use chariox_kernel_base::managed_context::outbound_service::*;
    mod owner_expiry_tests;
    pub mod operation_store {
        pub use chariox_kernel_base::managed_context::outbound_service::operation_store::*;
        mod owner_rebinding_tests;
        mod tests;
    }
}
#[cfg(test)]
pub mod package {
    pub use chariox_kernel_base::managed_context::package::*;
    mod tests;
}
#[cfg(test)]
pub mod transfer {
    pub use chariox_kernel_base::managed_context::transfer::*;
    mod tests;
}
