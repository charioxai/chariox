//! Row 1409: listens after a double press of the phone's power key and shows what it hears on the lock screen.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use std::sync::Arc;

use super::KernelRuntimeState;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use crate::local::{LockTalk, LockTalkState};

/// A press older than this belongs to the time before this machine's Chariox started.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
const FRESH_MS: u64 = 2_000;

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
fn since_boot_ms() -> Option<u64> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime only writes the timespec it is given.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut now) } != 0 {
        return None;
    }
    Some(u64::try_from(now.tv_sec).ok()? * 1000 + u64::try_from(now.tv_nsec).ok()? / 1_000_000)
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
fn is_fresh(pressed_ms: u64) -> bool {
    let age_ms = since_boot_ms().map(|now| now.saturating_sub(pressed_ms));
    let fresh = age_ms.is_some_and(|age| age <= FRESH_MS);
    if fresh {
        crate::logging::info_with_fields(
            "voice.press_to_talk",
            "the power key was pressed twice",
            serde_json::json!({ "seen_after_ms": age_ms }),
        );
    }
    fresh
}

impl KernelRuntimeState {
    /// The phone stops listening when the key handler takes the press back (one more press, a dark screen), when a
    /// call comes, and when the phone is unlocked: outside the lock screen nothing would say that it records.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) async fn run_press_to_talk(&self) {
        let device = self.device_services();
        let mut presses = device.subscribe_talk_press();
        loop {
            let pressed = *presses.borrow_and_update();
            if pressed.is_some_and(is_fresh) && !self.owned.calls.call_open() {
                tokio::select! {
                    biased;
                    changed = presses.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        continue;
                    }
                    () = self.call_opens() => device.show_talk(None),
                    talk = self.listen_on_lock_screen() => device.show_talk(talk),
                }
            } else {
                device.show_talk(None);
            }
            if presses.changed().await.is_err() {
                return;
            }
        }
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn call_opens(&self) {
        let calls = &self.owned.calls;
        loop {
            let seen = calls.changes().sequence();
            if calls.call_open() {
                return;
            }
            calls.changes().wait_for_change_after(seen).await;
        }
    }

    /// What stays on the lock screen, or `None` when the phone was unlocked meanwhile.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn listen_on_lock_screen(&self) -> Option<LockTalk> {
        use crate::voice::press_to_talk::{listen, record};
        let device = self.device_services();
        let failed = |state| {
            Some(LockTalk {
                state,
                words: String::new(),
            })
        };
        let dictation = self.dictation_service();
        if !dictation.model_ready() {
            device.lock_to_talk().await;
            return failed(LockTalkState::NoSpeechModel);
        }
        let Some(Ok(recorder)) = device
            .sound_recorder()
            .map(|(recorder, runtime_dir)| record(&recorder, &runtime_dir))
        else {
            device.lock_to_talk().await;
            return failed(LockTalkState::NoMicrophone);
        };
        device.lock_to_talk().await;
        let mut locked = device.subscribe_lock_changes();
        let transcriber: Arc<dyn crate::calls::CallTranscriber> =
            Arc::new(crate::calls::LocalCallTranscriber::for_phone_call(
                dictation,
                &self.kernel_owner_user_id(),
            ));
        transcriber.warm();
        tokio::select! {
            _ = locked.wait_for(|locked| !locked) => None,
            talk = listen(recorder, transcriber, |talk| device.show_talk(Some(talk))) => Some(talk),
        }
    }

    #[cfg(not(all(target_os = "linux", not(chariox_device_unsupported))))]
    pub(super) async fn run_press_to_talk(&self) {}
}
