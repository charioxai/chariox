// Generated upper facade for split module `app`.
pub use chariox_kernel_base::app::*;

pub(crate) mod daemon_lifecycle;
#[cfg(test)]
pub mod kernel_session;
#[cfg(test)]
pub(crate) mod relay_runtime;
#[path = "upper_services.rs"]
pub(crate) mod upper_wiring;

pub use daemon_lifecycle::DaemonAppLifecycleExt;
pub(crate) use upper_wiring::DaemonAppUpperExt;

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod project_environment_managed_tests;
#[cfg(feature = "test-group-surface")]
#[cfg(test)]
pub mod room_terminal_managed_tests;
#[cfg(test)]
pub mod config_runtime {
    pub use chariox_kernel_base::app::config_runtime::*;
    #[cfg(feature = "test-group-surface")]
    mod tests;
}
#[cfg(test)]
pub mod kernel_agent {
    pub use chariox_kernel_base::app::kernel_agent::*;
    #[cfg(feature = "test-group-surface")]
    mod tests;
    pub mod prompt_commands {
        pub use chariox_kernel_base::app::kernel_agent::prompt_commands::*;
        pub mod queue {
            pub use chariox_kernel_base::app::kernel_agent::prompt_commands::queue::*;
            #[cfg(feature = "test-group-surface")]
            mod quiescence_tests;
        }
    }
}
#[cfg(test)]
pub mod provider_output_claude_native {
    pub use chariox_kernel_base::app::provider_output_claude_native::*;
    #[cfg(feature = "test-group-surface")]
    pub mod tests;
}
#[cfg(test)]
pub mod provider_output_prompt_settlement {
    pub use chariox_kernel_base::app::provider_output_prompt_settlement::*;
    #[cfg(feature = "test-group-surface")]
    mod tests;
}
#[cfg(test)]
pub mod provider_runtime {
    pub use chariox_kernel_base::app::provider_runtime::*;
    #[cfg(feature = "test-group-surface")]
    pub mod tests {
        mod launch;
    }
}
#[cfg(test)]
pub mod remote_agent_binding {
    pub use chariox_kernel_base::app::remote_agent_binding::*;
    #[cfg(feature = "test-group-surface")]
    mod recovery_tests;
    #[cfg(feature = "test-group-surface")]
    mod tests;
}
#[cfg(test)]
pub mod remote_lease {
    pub use chariox_kernel_base::app::remote_lease::*;
    #[cfg(feature = "test-group-surface")]
    mod tests;
    pub mod git_observation {
        pub use chariox_kernel_base::app::remote_lease::git_observation::*;
        #[cfg(feature = "test-group-surface")]
        mod tests;
    }
}
