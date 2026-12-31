// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

#![recursion_limit = "256"]

pub mod calls;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub mod device;
#[cfg(any(not(target_os = "linux"), chariox_device_unsupported))]
#[path = "device/unsupported.rs"]
pub mod device;
pub mod device_interface;
pub mod voice;

// Lower kernel modules kept at `crate::*` paths inside `chariox-kernel-device`.
pub(crate) use chariox_kernel_base::account_profile;
pub(crate) use chariox_kernel_base::boundary_stores;
pub(crate) use chariox_kernel_base::config;
pub(crate) use chariox_kernel_base::device_shared;
pub(crate) use chariox_kernel_base::dictation;
pub(crate) use chariox_kernel_base::durable_state;
pub(crate) use chariox_kernel_base::error;
pub(crate) use chariox_kernel_base::local;
pub(crate) use chariox_kernel_base::logging;
#[cfg(test)]
pub(crate) use chariox_kernel_base::messages;
pub(crate) use chariox_kernel_base::outbound_dial;
pub(crate) use chariox_kernel_base::person_contacts;
pub(crate) use chariox_kernel_base::phone_cores;
pub(crate) use chariox_kernel_base::phone_number;
pub(crate) use chariox_kernel_base::process_spawn;
pub(crate) use chariox_kernel_base::runtime;
pub(crate) use chariox_kernel_base::secret;
pub(crate) use chariox_kernel_base::secret_redaction;
pub(crate) use chariox_kernel_base::session;
pub(crate) use chariox_kernel_base::speech_rest;
#[cfg(any(
    test,
    all(
        feature = "test-support",
        target_os = "linux",
        not(chariox_device_unsupported)
    )
))]
pub(crate) use chariox_kernel_base::test_support;
#[cfg(test)]
pub(crate) use chariox_kernel_base::test_temp_dir;
pub(crate) use chariox_kernel_base::voice_capabilities;

pub(crate) use chariox_kernel_base::DaemonConfig;
#[cfg(test)]
pub(crate) use chariox_kernel_base::DaemonError;

/// Concrete device/calls/voice service instances constructed for `DaemonApp`.
pub struct DeviceAppBundle {
    pub calls: std::sync::Arc<calls::CallService>,
    pub device: std::sync::Arc<device::DeviceServices>,
    pub voice: std::sync::Arc<voice::VoiceService>,
}

/// Construct `CallService`, `DeviceServices`, and `VoiceService` with the shared `ReplyListeners`
/// held by `DaemonApp` (no new trait layer; identical construction to pre-split `DaemonApp::bootstrap`).
pub fn build_device_services(
    config: &DaemonConfig,
    dictation: std::sync::Arc<dictation::DictationService>,
    voice_replies: std::sync::Arc<device_shared::voice_replies::ReplyListeners>,
) -> DeviceAppBundle {
    #[cfg(any(test, feature = "test-support"))]
    let use_test_devices =
        chariox_kernel_base::is_test_harness() || config.test_state_root.is_some();
    #[cfg(not(any(test, feature = "test-support")))]
    let use_test_devices = false;

    let calls = if use_test_devices {
        #[cfg(any(test, feature = "test-support"))]
        {
            let _ = &dictation;
            calls::CallService::with_test_live_voice(
                config.private_runtime_state_root().join("calls"),
                voice_capabilities::DuplexSessionManager::with_endpoint_overrides(
                    config.duplex_voice_endpoint_overrides_for_tests.clone(),
                ),
            )
        }
        #[cfg(not(any(test, feature = "test-support")))]
        unreachable!()
    } else {
        calls::CallService::for_machine(
            config.private_runtime_state_root().join("calls"),
            config.user_config.credential_vault.clone(),
            dictation,
            &device_interface::DeviceRegistry::of_this_machine(),
        )
    };
    let device = std::sync::Arc::new(device::DeviceServices::new(if use_test_devices {
        #[cfg(any(test, feature = "test-support"))]
        {
            device::DeviceEnvironment::without_buses(&config.private_runtime_state_root())
        }
        #[cfg(not(any(test, feature = "test-support")))]
        unreachable!()
    } else {
        device::DeviceEnvironment::of_this_machine(
            config.private_runtime_state_root().join("device"),
        )
    }));
    let voice = voice::VoiceService::with_replies(
        config.private_runtime_state_root().join("voice"),
        voice_replies,
    );
    DeviceAppBundle {
        calls,
        device,
        voice,
    }
}

#[cfg(test)]
mod device_test_bootstrap {
    extern "C" fn register_device_test_upper_app_bootstrap() {
        chariox_kernel_base::mark_running_in_test_harness();
        chariox_kernel_base::app::upper_services::register_noop_upper_app_bootstrap_for_test();
    }

    #[cfg(target_os = "linux")]
    #[used]
    #[link_section = ".init_array"]
    static REGISTER_DEVICE_TEST_UPPER_APP_BOOTSTRAP: extern "C" fn() =
        register_device_test_upper_app_bootstrap;

    #[cfg(target_os = "macos")]
    #[used]
    #[link_section = "__DATA,__mod_init_func"]
    static REGISTER_DEVICE_TEST_UPPER_APP_BOOTSTRAP: extern "C" fn() =
        register_device_test_upper_app_bootstrap;

    #[cfg(target_os = "windows")]
    #[used]
    #[link_section = ".CRT$XCU"]
    static REGISTER_DEVICE_TEST_UPPER_APP_BOOTSTRAP: extern "C" fn() =
        register_device_test_upper_app_bootstrap;
}
