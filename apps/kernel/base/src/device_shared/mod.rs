//! Shared data types, constants, and stateless helpers read by both `chariox-kernel-base`
//! and `chariox-kernel-device`.

pub mod call_policy;
pub mod call_prompt;
pub mod names;
#[cfg(all(target_os = "linux", any(test, feature = "test-support")))]
pub mod test_bus;
pub mod thermal;
pub mod voice_replies;
pub mod voice_spoken;
pub mod voice_types;
