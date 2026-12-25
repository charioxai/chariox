pub use chariox_kernel_base::test_support::*;

pub mod allocation;
mod runtime_mcp;
mod skill_catalog;

pub use runtime_mcp::{TestRuntimeMcp, TestWorktreeRuntimeMcpExt};
pub use skill_catalog::install_skill_through_requests;

extern "C" fn register_upper_test_app_bootstrap() {
    chariox_kernel_base::mark_running_in_test_harness();
    crate::register_upper_app_bootstrap();
}

#[cfg(target_os = "linux")]
#[used]
#[link_section = ".init_array"]
static REGISTER_UPPER_TEST_APP_BOOTSTRAP: extern "C" fn() = register_upper_test_app_bootstrap;

#[cfg(target_os = "macos")]
#[used]
#[link_section = "__DATA,__mod_init_func"]
static REGISTER_UPPER_TEST_APP_BOOTSTRAP: extern "C" fn() = register_upper_test_app_bootstrap;

#[cfg(target_os = "windows")]
#[used]
#[link_section = ".CRT$XCU"]
static REGISTER_UPPER_TEST_APP_BOOTSTRAP: extern "C" fn() = register_upper_test_app_bootstrap;
