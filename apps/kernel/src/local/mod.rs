// Generated upper facade for split module `local`.
pub use chariox_kernel_base::local::*;

pub(crate) mod client;
pub(crate) mod harness;
#[cfg(test)]
pub(crate) mod test_support;

pub use client::LocalDaemonClient;

pub use harness::{run_local_harness, LocalHarnessReport};

#[cfg(test)]
pub mod api {
    pub use chariox_kernel_base::local::api::*;
    mod tests;
}
#[cfg(test)]
pub mod provider_requests {
    pub use chariox_kernel_base::local::provider_requests::*;
    pub mod catalog {
        pub use chariox_kernel_base::local::provider_requests::catalog::*;
        mod codex_refresh_tests;
    }
}
