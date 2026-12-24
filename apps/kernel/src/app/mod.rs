// Generated upper facade for split module `app`.
pub use chariox_kernel_base::app::*;

pub(crate) mod daemon_lifecycle;
pub(crate) mod kernel_session;
pub(crate) mod relay_runtime;
pub(crate) mod upper_services;

pub use daemon_lifecycle::DaemonAppLifecycleExt;
pub(crate) use upper_services::DaemonAppUpperExt;

#[cfg(test)]
mod project_environment_managed_tests;
#[cfg(test)]
pub mod room_terminal_managed_tests;
#[cfg(test)]
pub mod config_runtime {
    pub use chariox_kernel_base::app::config_runtime::*;
    mod tests;
}
#[cfg(test)]
pub mod kernel_agent {
    pub use chariox_kernel_base::app::kernel_agent::*;
    mod tests;
    pub mod prompt_commands {
        pub use chariox_kernel_base::app::kernel_agent::prompt_commands::*;
        pub mod queue {
            pub use chariox_kernel_base::app::kernel_agent::prompt_commands::queue::*;
            mod quiescence_tests;
        }
    }
}
#[cfg(test)]
pub mod provider_output_claude_native {
    pub use chariox_kernel_base::app::provider_output_claude_native::*;
    pub mod tests;
}
#[cfg(test)]
pub mod provider_output_prompt_settlement {
    pub use chariox_kernel_base::app::provider_output_prompt_settlement::*;
    mod tests;
}
#[cfg(test)]
pub mod provider_runtime {
    pub use chariox_kernel_base::app::provider_runtime::*;
    pub mod tests {
        mod launch;
    }
}
#[cfg(test)]
pub mod remote_agent_binding {
    pub use chariox_kernel_base::app::remote_agent_binding::*;
    mod recovery_tests;
    mod tests;
}
#[cfg(test)]
pub mod remote_lease {
    pub use chariox_kernel_base::app::remote_lease::*;
    mod tests;
    pub mod git_observation {
        pub use chariox_kernel_base::app::remote_lease::git_observation::*;
        mod tests;
    }
}
