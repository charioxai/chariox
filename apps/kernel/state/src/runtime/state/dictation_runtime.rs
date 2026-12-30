// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel dictation requests; the service owns the model, uploads and transcription.
use super::*;
use crate::local::{DictationCommand, DictationResult};

/// How often a large download looks at the network: about 10 MB on a fast mobile connection.
pub const LOOK_AT_THE_NETWORK: std::time::Duration = std::time::Duration::from_secs(2);

impl KernelRuntimeState {
    pub async fn dictation_request(
        &self,
        command_context: &crate::runtime::command::KernelCommand,
        owner: &str,
        command: DictationCommand,
        from_device_screen: bool,
    ) -> Result<DictationResult, DaemonError> {
        let from_this_device = command_context.same_computer
            || command_context.source == crate::runtime::command::KernelCommandSource::LocalCli
            || command_context
                .caller
                .public_key_thumbprint
                .as_deref()
                .is_some_and(|thumbprint| {
                    self.device_services()
                        .is_device_screen_thumbprint(thumbprint)
                });
        if let DictationCommand::DownloadBetterModel { mobile_data: false } = &command {
            if self.device_services().over_mobile_data().await != Some(false) {
                return Err(DaemonError::RelayTransport {
                    operation: "dictation",
                    code: "dictation_mobile_data".into(),
                    message: "This phone is not on Wi-Fi. Connect to Wi-Fi, or allow the download over mobile data."
                        .into(),
                    retryable: true,
                });
            }
        }
        let watched = match &command {
            DictationCommand::DownloadBetterModel { mobile_data }
                if !self.owned.dictation.better_model_is_downloading() =>
            {
                Some(*mobile_data)
            }
            _ => None,
        };
        let check_muted = match &command {
            DictationCommand::AppendAudio { offset: 0, .. } => from_this_device,
            DictationCommand::TranscribePartial { upload_id, .. }
            | DictationCommand::Transcribe { upload_id, .. } => {
                from_this_device || self.owned.dictation.upload_is_silent(owner, upload_id)
            }
            _ => false,
        };
        if check_muted && self.device_services().default_input_muted().await == Some(true) {
            if let DictationCommand::Transcribe { upload_id, .. } = &command {
                self.owned.dictation.discard_upload(owner, upload_id);
            }
            return Err(DaemonError::RelayTransport {
                operation: "dictation",
                code: "dictation_mic_muted".into(),
                message: "Microphone is muted. Unmute it, then dictate again.".into(),
                retryable: true,
            });
        }
        let needs_resolution = matches!(
            command,
            DictationCommand::Transcribe { .. } | DictationCommand::TranscribePartial { .. }
        );
        let provider = self.owned.dictation.selected_service();
        let remote = provider != crate::local::DictationProvider::Local;
        let _vault_unlock = if let DictationCommand::Transcribe { context, .. } = &command {
            if remote {
                if let Some(context) = context {
                    let session = self.owned.session_store.get_session(&context.session_id)?;
                    if !self.acts_for_room_owner(&session, owner) {
                        return Err(DaemonError::RelayTransport {
                            operation: "dictation",
                            code: "dictation_context_invalid".into(),
                            message: "Dictation can only open a Vault prompt in your own Room."
                                .into(),
                            retryable: false,
                        });
                    }
                }
                Some(
                    self.ensure_vault_unlocked_for_command_context(
                        command_context,
                        context.as_ref().map(|context| context.session_id.as_str()),
                        context.as_ref().map(|context| context.agent_id.as_str()),
                        "dictation",
                    )
                    .await
                    .map_err(|_| DaemonError::RelayTransport {
                        operation: "dictation",
                        code: "dictation_vault_locked".into(),
                        message: "Unlock your kernel's Vault, then try dictation again.".into(),
                        retryable: false,
                    })?,
                )
            } else {
                None
            }
        } else {
            None
        };
        // Unlock can wait for human input; resolve the Vault configuration only after that wait.
        let config = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;
        let hints = if needs_resolution && provider == crate::local::DictationProvider::Openai {
            self.dictation_name_hints(owner).await
        } else if needs_resolution && self.owned.dictation.model_ready() {
            self.dictation_local_name_hints(owner).await
        } else {
            Vec::new()
        };
        let pcm_override = if from_this_device || from_device_screen {
            let owner_filter = self
                .owned
                .calls
                .owner_voice()
                .and_then(|voice| voice.check_for_dictation_filter(owner));
            match &command {
                DictationCommand::Transcribe { upload_id, .. } => {
                    if let Some(raw_pcm) =
                        self.owned.dictation.snapshot_upload_pcm(owner, upload_id)
                    {
                        let filtered = crate::voice::owner_segment_filter::filter_pcm_for_owner(
                            raw_pcm,
                            owner_filter.as_deref(),
                            crate::voice::owner_segment_filter::OwnerFilterMode::KeepUnlessOwnerFits,
                        )
                        .await;
                        if filtered.segments_dropped > 0 || filtered.foreground_trimmed {
                            crate::logging::info_with_fields(
                                "dictation.filter",
                                "filtered open-phone dictation audio",
                                serde_json::json!({
                                    "segments_checked": filtered.segments_checked,
                                    "segments_dropped": filtered.segments_dropped,
                                    "foreground_trimmed": filtered.foreground_trimmed,
                                    "out_bytes": filtered.pcm.len(),
                                }),
                            );
                        }
                        Some(crate::dictation::DictationPcmOverride::Final(filtered.pcm))
                    } else {
                        None
                    }
                }
                DictationCommand::TranscribePartial { upload_id, .. } => {
                    if let Some((generation, total_bytes, raw_pcm)) = self
                        .owned
                        .dictation
                        .snapshot_partial_window(owner, upload_id)
                    {
                        let filtered = crate::voice::owner_segment_filter::filter_pcm_for_owner(
                            raw_pcm,
                            owner_filter.as_deref(),
                            crate::voice::owner_segment_filter::OwnerFilterMode::KeepUnlessOwnerFits,
                        )
                        .await;
                        Some(crate::dictation::DictationPcmOverride::Partial(
                            crate::dictation::FilteredPartialWindow {
                                generation,
                                total_bytes,
                                pcm: filtered.pcm,
                            },
                        ))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        } else {
            None
        };
        let done = self
            .owned
            .dictation
            .handle_with_provider_hints_and_pcm(
                owner,
                command,
                Some(config),
                provider,
                from_device_screen,
                hints,
                pcm_override,
            )
            .await;
        if let (Some(mobile_data), Ok(_)) = (watched, &done) {
            let state = self.clone();
            tokio::spawn(async move { state.watch_better_download(mobile_data).await });
        }
        done
    }

    /// Collects bounded, sanitized vocabulary names for `owner` at dictation time:
    /// Chariox, installed Apps, most recently used agents/Assistants and Rooms, and Contacts
    /// (names only; never numbers, mail addresses or logs).
    pub async fn dictation_name_hints(&self, owner: &str) -> Vec<String> {
        crate::dictation::hints::collect_names(self.dictation_name_sources(owner).await)
    }

    /// Collects up to 300 sanitized local machine names strictly for on-device post-decode
    /// name rescue (kept in kernel memory only; never logged or sent to a remote service).
    pub async fn dictation_local_name_hints(&self, owner: &str) -> Vec<String> {
        crate::dictation::hints::collect_local_names(self.dictation_name_sources(owner).await)
    }

    async fn dictation_name_sources(
        &self,
        owner: &str,
    ) -> crate::dictation::hints::DictationNameSources {
        let store = self.durable_state_store().clone();
        let owner_owned = owner.to_owned();
        let apps = tokio::task::spawn_blocking(move || {
            let mut names = Vec::new();
            let mut cursor: Option<String> = None;
            loop {
                #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
                let page = store.list_app_installations_without_copies(
                    &owner_owned,
                    cursor.as_deref(),
                    100,
                );
                #[cfg(not(any(
                    target_os = "macos",
                    all(target_os = "linux", target_env = "gnu")
                )))]
                let page = store.list_app_installations(&owner_owned, cursor.as_deref(), 100);
                let Ok(page) = page else {
                    break;
                };
                for inst in page.installations {
                    if let Some(display_name) =
                        inst.active.and_then(|active| active.release.display_name)
                    {
                        names.push(display_name);
                    }
                }
                match page.next_cursor {
                    Some(next) => cursor = Some(next),
                    None => break,
                }
            }
            names.sort();
            names
        })
        .await
        .unwrap_or_default();

        let mut agent_entries: Vec<(u64, String)> = self
            .list_agents()
            .into_iter()
            .filter(|agent| self.same_owner(agent.owner_user_id(), owner) && !agent.archived())
            .filter_map(|agent| {
                let name = agent.alias()?.to_owned();
                let recency = agent
                    .last_prompt_sent_at_ms()
                    .unwrap_or(0)
                    .max(agent.last_activity_at_ms());
                Some((recency, name))
            })
            .collect();

        let mut room_entries: Vec<(u64, String)> = Vec::new();
        for session in self.list_sessions_for_read() {
            if !self.acts_for_room_owner(&session, owner)
                || session.status() == crate::session::SessionStatus::Ended
            {
                continue;
            }
            let recency = session
                .last_prompt_sent_at_ms()
                .unwrap_or(0)
                .max(session.last_used_at_ms().unwrap_or(0))
                .max(session.last_activity_at_ms());
            if let Some(assistant) = session.assistant() {
                agent_entries.push((recency, assistant.name.clone()));
            }
            if let Some(alias) = session.alias() {
                room_entries.push((recency, alias.to_owned()));
            }
        }
        agent_entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        room_entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        let contacts = self
            .contacts_for_names()
            .await
            .map(|shown| {
                shown
                    .people()
                    .iter()
                    .map(|person| person.details.name.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        crate::dictation::hints::DictationNameSources {
            apps,
            agents: agent_entries.into_iter().map(|(_, name)| name).collect(),
            rooms: room_entries.into_iter().map(|(_, name)| name).collect(),
            contacts,
        }
    }

    /// Ends the download when the phone leaves Wi-Fi, if the person did not agree to mobile data, and when a call needs
    /// the line. What was fetched stays.
    pub async fn watch_better_download(&self, mobile_data: bool) {
        while self.owned.dictation.better_model_is_downloading() {
            if self.owned.calls.call_open() {
                self.owned.dictation.stop_better_download(
                    "The download stopped for a call. Start it again to go on.",
                );
            } else if !mobile_data && self.device_services().over_mobile_data().await == Some(true)
            {
                self.owned.dictation.stop_better_download(
                    "The download stopped because the phone left Wi-Fi. Start it again to go on.",
                );
            }
            tokio::time::sleep(LOOK_AT_THE_NETWORK).await;
        }
    }
}

#[cfg(test)]
mod row_2557_open_phone_mic_tests {
    use super::*;
    use crate::app::DaemonApp;
    use crate::calls::owner_voice_fixture;
    use crate::config::DaemonConfig;
    use crate::dictation::engine::{SpeechEngine, Transcription};
    use crate::dictation::languages::RecognitionLanguages;
    use crate::dictation::{DictationService, ModelSpec};
    use crate::local::{DictationRequest, LocalDaemonRequest};
    use crate::runtime::command::KernelCommand;
    use crate::test_support::TestTempDir;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct RecordingEngine {
        calls: Arc<AtomicUsize>,
        seen_samples: Arc<std::sync::Mutex<Vec<usize>>>,
    }

    impl SpeechEngine for RecordingEngine {
        fn transcribe(
            &self,
            _model: &Path,
            samples: &[f32],
            languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.seen_samples.lock().unwrap().push(samples.len());
            Ok(Transcription {
                text: format!("heard-{}", samples.len()),
                language: languages.label(),
            })
        }

        fn release(&self) {}
    }

    type OpenPhoneRuntimeFixture = (
        TestTempDir,
        KernelRuntimeState,
        Arc<AtomicUsize>,
        Arc<std::sync::Mutex<Vec<usize>>>,
        std::path::PathBuf,
    );

    fn build_open_phone_runtime() -> OpenPhoneRuntimeFixture {
        let dir = TestTempDir::new("row2557-open-phone-mic");
        let path = dir.path().to_path_buf();
        let mut config = DaemonConfig::for_tests().with_session_history_root(path.join("history"));
        config.user_config.state.path = Some(path.join("kernel.sqlite").display().to_string());
        config.user_config.history.operational.path =
            Some(path.join("operational.sqlite").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(path.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(path.join("artifact-index.sqlite").display().to_string());
        let state_root = config.private_runtime_state_root();
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let stt_calls = Arc::new(AtomicUsize::new(0));
        let seen_samples = Arc::new(std::sync::Mutex::new(Vec::new()));
        let model_dir = path.join("dictation");
        std::fs::create_dir_all(&model_dir).unwrap();
        std::fs::write(model_dir.join("model.bin"), b"fake-model-bytes").unwrap();
        app.dictation = DictationService::with_parts(
            model_dir,
            ModelSpec {
                id: "test-model".into(),
                file_name: "model.bin".into(),
                url: "http://127.0.0.1:1/unused".into(),
                sha256: "0".repeat(64),
                size_bytes: 16,
            },
            Arc::new(RecordingEngine {
                calls: Arc::clone(&stt_calls),
                seen_samples: Arc::clone(&seen_samples),
            }),
        );
        let config_proj = app.config_projection_store();
        let sessions = app.session_state_store();
        let agents = app.agents().clone();
        let attachments = app.attachments().clone();
        let providers = app.providers().clone();
        let tracking = app.provider_process_tracking_store();
        let slices = app.slices();
        let projection = app.session_state_projection_store();
        let runs = app.provider_run_projection_store();
        let history = app.operational_history_store();
        let durable = app.durable_state_store();
        let prompts = app.prompt_state_owner();
        let turns = app.active_turn_store();
        let activity = app.prompt_activity_store();
        let claims = app.prompt_workspace_claim_store();
        let outputs = app.structured_output_record_store();
        let terminal = app.terminal_stream_store();
        let workflow = app.workflow_design_event_store();
        let meta = app.metaagent_event_store();
        let workspace = app.workspace_coordinator();
        let state = KernelRuntimeState::new_with_owned_state(
            Arc::new(tokio::sync::Mutex::new(app)),
            config_proj,
            sessions,
            agents,
            attachments,
            providers,
            tracking,
            slices,
            projection,
            runs,
            history,
            durable,
            prompts,
            turns,
            activity,
            claims,
            outputs,
            terminal,
            workflow,
            meta,
            workspace,
        );
        (dir, state, stt_calls, seen_samples, state_root)
    }

    async fn upload_pcm(state: &KernelRuntimeState, owner: &str, upload_id: &str, pcm: &[u8]) {
        use base64::Engine as _;
        let mut offset = 0usize;
        for chunk in pcm.chunks(64 * 1024) {
            let dictation_cmd = DictationCommand::AppendAudio {
                upload_id: upload_id.to_owned(),
                offset: offset as u64,
                pcm_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
            };
            let cmd = KernelCommand::from_local_request(
                "open-phone-mic",
                None,
                None,
                &LocalDaemonRequest::Dictation(DictationRequest {
                    command: dictation_cmd.clone(),
                }),
            );
            state
                .dictation_request(&cmd, owner, dictation_cmd, true)
                .await
                .unwrap();
            offset += chunk.len();
        }
    }

    #[tokio::test]
    async fn open_phone_mic_button_keeps_stranger_only_speech_when_owner_not_present() {
        let (_dir, state, stt_calls, seen, state_root) = build_open_phone_runtime();
        let owner = "owner-mic-guest-alone";
        owner_voice_fixture::put_model(&state_root);
        let owner_voice = state
            .owned
            .calls
            .owner_voice()
            .expect("test modem provides owner_voice");
        // Enroll the quiet voice (`loud = false`) as the owner.
        owner_voice
            .record(owner, &owner_voice_fixture::speech(20, false))
            .unwrap();

        // A guest holds the open phone and deliberately presses the microphone button:
        // no segment fits the owner, so both TranscribePartial and Transcribe must keep the speech.
        let guest_pcm = owner_voice_fixture::speech(4, true);
        upload_pcm(&state, owner, "guest-only", &guest_pcm).await;

        let partial_cmd = DictationCommand::TranscribePartial {
            upload_id: "guest-only".into(),
            context: None,
        };
        let partial_req = KernelCommand::from_local_request(
            "open-phone-mic-partial",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: partial_cmd.clone(),
            }),
        );
        let partial_res = state
            .dictation_request(&partial_req, owner, partial_cmd, true)
            .await
            .unwrap();
        let DictationResult::PartialTranscript {
            text: partial_text, ..
        } = partial_res
        else {
            panic!("expected partial transcript result");
        };
        assert!(
            !partial_text.is_empty(),
            "open-phone TranscribePartial must keep deliberate guest-only speech when owner is absent"
        );

        let transcribe_cmd = DictationCommand::Transcribe {
            upload_id: "guest-only".into(),
            context: None,
        };
        let cmd = KernelCommand::from_local_request(
            "open-phone-mic",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: transcribe_cmd.clone(),
            }),
        );
        let result = state
            .dictation_request(&cmd, owner, transcribe_cmd, true)
            .await
            .unwrap();
        let DictationResult::Transcript { text, .. } = result else {
            panic!("expected transcript result");
        };
        assert!(
            !text.is_empty(),
            "open-phone mic button must keep deliberate guest-only speech when no segment fits the owner"
        );
        assert!(
            stt_calls.load(Ordering::SeqCst) >= 1,
            "guest-only open-phone dictation must reach STT"
        );
        assert!(
            *seen.lock().unwrap().last().unwrap() >= 60_000,
            "full guest speech must reach STT intact"
        );
    }

    #[tokio::test]
    async fn open_phone_mic_button_keeps_owner_and_drops_loud_stranger_segment() {
        let (_dir, state, stt_calls, seen, state_root) = build_open_phone_runtime();
        let owner = "owner-mic-mixed";
        owner_voice_fixture::put_model(&state_root);
        let owner_voice = state
            .owned
            .calls
            .owner_voice()
            .expect("test modem provides owner_voice");
        // Enroll quiet voice (`loud = false`) as owner.
        owner_voice
            .record(owner, &owner_voice_fixture::speech(20, false))
            .unwrap();

        // Owner speaks 2 s (`loud = false`), 1 s pause, then loud stranger speaks 4 s (`loud = true`).
        let mut mixed = vec![0u8; 16_000 * 2 / 2]; // 0.5 s silence
        mixed.extend_from_slice(&owner_voice_fixture::speech(2, false));
        mixed.extend_from_slice(&vec![0u8; 16_000 * 2]); // 1.0 s pause
        mixed.extend_from_slice(&owner_voice_fixture::speech(4, true));
        mixed.extend_from_slice(&vec![0u8; 16_000 * 2 / 2]); // 0.5 s silence

        upload_pcm(&state, owner, "mixed-owner-stranger", &mixed).await;
        let transcribe_cmd = DictationCommand::Transcribe {
            upload_id: "mixed-owner-stranger".into(),
            context: None,
        };
        let cmd = KernelCommand::from_local_request(
            "open-phone-mic",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: transcribe_cmd.clone(),
            }),
        );
        let result = state
            .dictation_request(&cmd, owner, transcribe_cmd, true)
            .await
            .unwrap();
        let DictationResult::Transcript { text, .. } = result else {
            panic!("expected transcript result");
        };
        assert!(
            !text.is_empty(),
            "owner sentence must be kept and transcribed"
        );
        assert_eq!(stt_calls.load(Ordering::SeqCst), 1);
        let samples = seen.lock().unwrap()[0];
        // Owner speech (~2 s = 32,000 samples + ~0.7 s padding + 0.5 s Whisper pad = ~51,200 samples),
        // well below the full mixed 8 s recording (~136,000 samples).
        assert!(
            samples < 75_000,
            "4 s stranger segment must be dropped before STT; got {samples} samples"
        );
        assert!(
            samples >= 30_000,
            "owner 2 s sentence must not be cut; got {samples} samples"
        );
    }

    #[tokio::test]
    async fn open_phone_mic_button_never_cuts_owner_alone() {
        let (_dir, state, stt_calls, seen, state_root) = build_open_phone_runtime();
        let owner = "owner-mic-alone";
        owner_voice_fixture::put_model(&state_root);
        let owner_voice = state
            .owned
            .calls
            .owner_voice()
            .expect("test modem provides owner_voice");
        owner_voice
            .record(owner, &owner_voice_fixture::speech(20, false))
            .unwrap();

        let owner_pcm = owner_voice_fixture::speech(3, false);
        upload_pcm(&state, owner, "owner-alone", &owner_pcm).await;
        let transcribe_cmd = DictationCommand::Transcribe {
            upload_id: "owner-alone".into(),
            context: None,
        };
        let cmd = KernelCommand::from_local_request(
            "open-phone-mic",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: transcribe_cmd.clone(),
            }),
        );
        let result = state
            .dictation_request(&cmd, owner, transcribe_cmd, true)
            .await
            .unwrap();
        let DictationResult::Transcript { text, .. } = result else {
            panic!("expected transcript result");
        };
        assert!(!text.is_empty(), "owner alone must always be transcribed");
        assert_eq!(stt_calls.load(Ordering::SeqCst), 1);
        let samples = seen.lock().unwrap()[0];
        assert!(
            samples >= 48_000,
            "owner 3 s speech must remain intact; got {samples} samples"
        );
    }

    #[tokio::test]
    async fn review_p2_concurrent_append_during_partial_filter_is_not_marked_processed() {
        let (_dir, state, _stt_calls, seen, state_root) = build_open_phone_runtime();
        let owner = "owner-partial-watermark";
        owner_voice_fixture::put_model(&state_root);
        let owner_voice = state
            .owned
            .calls
            .owner_voice()
            .expect("test modem provides owner_voice");
        owner_voice
            .record(owner, &owner_voice_fixture::speech(20, false))
            .unwrap();

        // Upload initial 2 s of owner speech (64,000 bytes).
        let first_chunk = owner_voice_fixture::speech(2, false);
        let first_len = first_chunk.len() as u64;
        upload_pcm(&state, owner, "watermark-upload", &first_chunk).await;

        // Snapshot watermark BEFORE concurrent append, then append 2 s more (total 128,000 bytes)
        // to reproduce an AppendAudio landing while the async owner comparison is suspended.
        let (snap_gen, snap_total, raw_window) = state
            .owned
            .dictation
            .snapshot_partial_window(owner, "watermark-upload")
            .expect("partial snapshot exists");
        assert_eq!(snap_total, first_len);

        let second_chunk = owner_voice_fixture::speech(2, false);
        {
            use base64::Engine as _;
            let append_cmd = DictationCommand::AppendAudio {
                upload_id: "watermark-upload".into(),
                offset: first_len,
                pcm_base64: base64::engine::general_purpose::STANDARD.encode(&second_chunk),
            };
            let append_req = KernelCommand::from_local_request(
                "open-phone-append",
                None,
                None,
                &LocalDaemonRequest::Dictation(DictationRequest {
                    command: append_cmd.clone(),
                }),
            );
            state
                .dictation_request(&append_req, owner, append_cmd, true)
                .await
                .unwrap();
        }

        // Now deliver the pre-append filtered partial paired with its original watermark.
        let owner_filter = owner_voice.check_for_dictation_filter(owner);
        let filtered = crate::voice::owner_segment_filter::filter_pcm_for_owner(
            raw_window,
            owner_filter.as_deref(),
            crate::voice::owner_segment_filter::OwnerFilterMode::KeepUnlessOwnerFits,
        )
        .await;
        let first_partial = state
            .owned
            .dictation
            .handle_with_provider_hints_and_pcm(
                owner,
                DictationCommand::TranscribePartial {
                    upload_id: "watermark-upload".into(),
                    context: None,
                },
                None,
                crate::local::DictationProvider::Local,
                true,
                Vec::new(),
                Some(crate::dictation::DictationPcmOverride::Partial(
                    crate::dictation::FilteredPartialWindow {
                        generation: snap_gen,
                        total_bytes: snap_total,
                        pcm: filtered.pcm,
                    },
                )),
            )
            .await
            .unwrap();
        let DictationResult::PartialTranscript {
            processed_bytes: first_processed,
            ..
        } = first_partial
        else {
            panic!("expected partial transcript");
        };
        assert_eq!(
            first_processed, first_len,
            "partial must record its original pre-append watermark ({first_len}), never the later upload length"
        );

        // Immediate catch-up TranscribePartial must NOT hit the stale cache: it must decode the
        // full 4 s (first + appended second chunk) and advance processed_bytes to 128,000.
        let catchup_cmd = DictationCommand::TranscribePartial {
            upload_id: "watermark-upload".into(),
            context: None,
        };
        let catchup_req = KernelCommand::from_local_request(
            "open-phone-catchup",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: catchup_cmd.clone(),
            }),
        );
        let catchup = state
            .dictation_request(&catchup_req, owner, catchup_cmd, true)
            .await
            .unwrap();
        let DictationResult::PartialTranscript {
            processed_bytes: catchup_processed,
            ..
        } = catchup
        else {
            panic!("expected catch-up partial transcript");
        };
        assert_eq!(
            catchup_processed,
            first_len + second_chunk.len() as u64,
            "catch-up partial must decode the newly appended trailing audio"
        );
        let samples_seen = seen.lock().unwrap().clone();
        assert_eq!(
            samples_seen.len(),
            2,
            "catch-up partial must invoke STT a second time instead of returning stale cache"
        );
        assert!(
            samples_seen[1] > samples_seen[0],
            "catch-up partial must decode more samples than pre-append partial: {samples_seen:?}"
        );
    }
}
