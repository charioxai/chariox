//! Row 1409: the owner's voice print is recorded, compared, deleted, and never leaves its one private file.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use zeroize::Zeroizing;

use super::agent_call::{CallVoiceKit as _, PhoneVoiceKit};
use super::agent_loop::CallAudioSink;
use super::bridge::{BridgeHandle, CallAudioBridge, CallAudioUse, CallStreams, LoopbackCallBridge};
use super::caller_voice::VoiceMatch;
use super::owner_voice::{OwnerVoice, VoiceModel};
use crate::error::DaemonError;
use crate::test_temp_dir::TestTempDir;
use crate::voice::catalog::FileSpec;

use super::owner_voice_fixture::{
    files_with_print, marks_of_print, put_model, speech, test_service, voice_of, FakeModel,
    PrintMarks,
};

const OWNER: &str = "owner-1";

fn service(state: &Path) -> (Arc<OwnerVoice>, Arc<FakeModel>) {
    put_model(state);
    test_service(state)
}

fn refused(result: Result<(), DaemonError>) -> String {
    result.unwrap_err().to_string()
}

#[tokio::test]
async fn row_1409_the_check_is_off_until_the_owner_records_and_off_again_after_deleting() {
    let state = tempfile::tempdir().unwrap();
    let (voice, model) = service(state.path());
    assert!(voice.check_for(OWNER).is_none(), "off by default");

    voice.record(OWNER, &speech(21, false)).unwrap();
    assert!(voice.check_for("someone-else").is_none());
    let check = voice.check_for(OWNER).unwrap();
    assert_eq!(
        check.compare(speech(5, false)).await.unwrap(),
        VoiceMatch::Fits
    );
    assert_eq!(
        check.compare(speech(5, true)).await.unwrap(),
        VoiceMatch::AnotherVoice
    );

    // What an interrupted save leaves is a print too.
    let prints = state.path().join("owner-voice/prints");
    let marks = marks_of_print(state.path());
    let saved = files_with_print(state.path(), &marks);
    assert_eq!(saved.len(), 1);
    std::fs::copy(&saved[0], prints.join(".chariox-private-00ff.tmp")).unwrap();
    assert_eq!(files_with_print(state.path(), &marks).len(), 2);

    voice.delete(OWNER).unwrap();
    assert!(files_with_print(state.path(), &marks).is_empty());
    assert!(
        !state.path().join("owner-voice").exists(),
        "nothing is kept"
    );
    assert_eq!(model.released.load(Ordering::SeqCst), 1);
    assert!(voice.check_for(OWNER).is_none());
    assert_eq!(
        check.compare(speech(5, true)).await.unwrap(),
        VoiceMatch::NotSure,
        "a call that runs already stops comparing"
    );
    voice.delete(OWNER).unwrap();
}

#[test]
fn row_1409_deleting_one_owner_keeps_the_other() {
    let state = tempfile::tempdir().unwrap();
    let (voice, _) = service(state.path());
    voice.record(OWNER, &speech(21, false)).unwrap();
    voice.record("owner-2", &speech(21, false)).unwrap();
    voice.delete(OWNER).unwrap();
    assert!(!voice.has_print(OWNER) && voice.has_print("owner-2"));
    assert!(voice.check_for("owner-2").is_some());
}

#[test]
fn row_1409_a_short_recording_and_two_people_are_refused() {
    let state = tempfile::tempdir().unwrap();
    let (voice, _) = service(state.path());
    // Pauses do not count as speech.
    let mut paused = speech(12, false);
    paused.extend(vec![0; 20 * 32_000]);
    assert!(refused(voice.record(OWNER, &paused)).contains("20 are needed"));
    let mut both = speech(11, false);
    both.extend(speech(11, true));
    assert!(refused(voice.record(OWNER, &both)).contains("one person"));
    assert!(!voice.has_print(OWNER));
}

/// Personal data: beside its own private file, no log, diagnostic file, copy to another machine or file request has it.
#[tokio::test]
async fn row_1409_the_voice_print_never_leaves_its_file() {
    crate::test_support::isolated_env_test!();
    let home = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", home.path());
    std::env::set_var("CHARIOX_HOME", home.path().join("chariox"));
    std::env::remove_var("CHARIOX_LOG_DIR");
    std::env::set_var("CHARIOX_LOG_LEVEL", "debug");
    let state = home.path().join("chariox");
    let log = crate::logging::init_process_logger("owner-voice-test").unwrap();
    assert!(log.starts_with(home.path()));
    let (voice, _) = service(&state);
    voice.record(OWNER, &speech(21, false)).unwrap();
    let check = voice.check_for(OWNER).unwrap();
    check.compare(speech(5, false)).await.unwrap();
    crate::logging::info_with_fields(
        "calls.voice",
        "compared",
        serde_json::json!({"session_id": "session-1"}),
    );
    drop(crate::logging::ProcessLogGuard);

    let bundle = crate::runtime::debug_bundle_control::execute_export_debug_bundle_request(
        crate::local::ExportDebugBundleRequest {
            session_id: "session-1".into(),
            bundle_label: None,
            limit: None,
        },
    )
    .unwrap();
    let crate::local::LocalDaemonResponse::DebugBundleExported {
        bundle_dir,
        record_count,
        ..
    } = bundle
    else {
        panic!("no diagnostic file");
    };
    assert!(record_count > 0, "the log was read");
    assert!(Path::new(&bundle_dir).starts_with(home.path()));

    let copy = crate::managed_context::kernel::export_kernel_context_without_credentials(
        crate::managed_context::kernel::KernelContextExportRequest {
            context_id: "context-1".into(),
            source_kernel_id: "source".into(),
            source_key_thumbprint: "a".repeat(64),
            target_kernel_id: "target".into(),
            target_key_thumbprint: "b".repeat(64),
            vault: None,
            allowed_claude_provider_credential_ids: None,
        },
    )
    .unwrap();
    std::fs::write(
        home.path().join("copy.json"),
        serde_json::to_vec(&copy).unwrap(),
    )
    .unwrap();
    assert!(!serde_json::to_string(&copy)
        .unwrap()
        .contains("owner-voice"));

    let marks = marks_of_print(&state);
    let holders = files_with_print(home.path(), &marks);
    assert_eq!(holders.len(), 1, "{holders:?}");
    assert!(holders[0].starts_with(state.join("owner-voice/prints")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&holders[0]).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let guard = crate::machine_files::StateGuard::new(None);
    assert!(guard.check(&holders[0]).is_err(), "Files never reads it");

    // The search above would have seen a print in the log.
    crate::logging::info_with_fields(
        "calls.voice",
        "control",
        serde_json::json!({"call": &marks.call}),
    );
    drop(crate::logging::ProcessLogGuard);
    let holders = files_with_print(home.path(), &marks);
    assert!(holders.len() == 2 && holders.contains(&log), "{holders:?}");
}

/// A bridge whose streams need no sound card.
struct SilentBridge(LoopbackCallBridge);

struct NoSound;

impl CallAudioSink for NoSound {
    fn write_16khz_pcm(&self, _pcm: &[u8]) -> Result<(), DaemonError> {
        Ok(())
    }
    fn stop_playback(&self) -> Result<(), DaemonError> {
        Ok(())
    }
}

impl CallAudioBridge for SilentBridge {
    fn start_bridge(&self, call: &str, uses: CallAudioUse) -> Result<BridgeHandle, DaemonError> {
        self.0.start_bridge(call, uses)
    }
    fn stop_bridge(&self, call: &str) -> Result<(), DaemonError> {
        self.0.stop_bridge(call)
    }
    fn set_audio_route(&self, call: &str, muted: bool, speaker: bool) -> Result<(), DaemonError> {
        self.0.set_audio_route(call, muted, speaker)
    }
    fn hand_to_person(&self, call: &str) -> Result<(), DaemonError> {
        self.0.hand_to_person(call)
    }
    fn open_streams(&self, _handle: &BridgeHandle) -> Result<CallStreams, DaemonError> {
        let capture = super::alsa_bridge::SliceCallAudioCapture::new(Vec::new());
        Ok((Box::new(capture), Arc::new(NoSound)))
    }
}

/// The phone's own call voice asks for the check only once the owner of the call recorded their voice.
#[tokio::test]
async fn row_1409_the_phones_call_voice_brings_the_check() {
    let state = tempfile::tempdir().unwrap();
    let (voice, _) = service(state.path());
    let bridge = Arc::new(SilentBridge(LoopbackCallBridge::new()));
    let handle = bridge.start_bridge("1", CallAudioUse::KernelVoice).unwrap();
    let kit = PhoneVoiceKit::new(
        state.path(),
        crate::dictation::DictationService::new(state.path().join("dictation")),
        bridge,
        Some(voice.clone()),
    );
    let has_check = || kit.open(&handle, OWNER).unwrap().voice_check.is_some();
    assert!(!has_check());
    voice.record(OWNER, &speech(21, false)).unwrap();
    assert!(has_check());
    voice.delete(OWNER).unwrap();
    assert!(!has_check());
}

#[tokio::test]
async fn row_1409_the_locked_phone_knows_its_owner_by_one_sentence() {
    let temp = TestTempDir::new("owner-voice-microphone");
    let (voice, _) = service(temp.path());
    assert!(
        voice.check_for_microphone("owner").is_none(),
        "no recording"
    );
    voice.record("owner", &speech(21, true)).unwrap();
    assert!(voice.check_for_microphone("somebody").is_none());
    let check = voice.check_for_microphone("owner").unwrap();
    // A long sentence is more than the model takes at once.
    for (said, answer) in [
        (speech(1, true), VoiceMatch::Fits),
        (speech(14, true), VoiceMatch::Fits),
        (speech(1, false), VoiceMatch::AnotherVoice),
        (vec![0; 200], VoiceMatch::NotSure),
    ] {
        assert_eq!(check.compare(said).await.unwrap(), answer);
    }
    voice.delete("owner").unwrap();
    assert_ne!(
        check.compare(speech(1, true)).await.ok(),
        Some(VoiceMatch::Fits),
        "a deleted voice opens nothing"
    );
}

#[tokio::test]
async fn row_1409_a_press_loads_the_voice_check_only_when_it_is_its_turn() {
    let temp = TestTempDir::new("owner-voice-turn");
    let (voice, model) = service(temp.path());
    voice.record("owner", &speech(21, true)).unwrap();
    let loaded = || model.loaded.load(Ordering::SeqCst);
    let before = loaded();
    let check = voice.check_for_microphone("owner").unwrap();
    // A load of its own would begin on another thread.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(loaded(), before, "it takes the recogniser's turn");
    check.prepare();
    assert_eq!(loaded(), before + 1);
}

#[tokio::test(start_paused = true)]
async fn row_1409_a_press_that_nobody_follows_with_words_keeps_no_model_in_memory() {
    let temp = TestTempDir::new("owner-voice-idle");
    let (voice, model) = service(temp.path());
    voice.record("owner", &speech(21, true)).unwrap();
    let released = model.released.load(Ordering::SeqCst);
    let pressed = tokio::time::Instant::now();
    let check = voice.check_for_microphone("owner").unwrap();
    check.prepare();
    drop(check);
    // The model works on threads of its own, which the test's clock does not wait for.
    while model.released.load(Ordering::SeqCst) == released {
        assert!(
            pressed.elapsed() < Duration::from_secs(5000),
            "the model stays"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(pressed.elapsed() >= Duration::from_secs(300));
    assert_eq!(model.released.load(Ordering::SeqCst), released + 1);
}
