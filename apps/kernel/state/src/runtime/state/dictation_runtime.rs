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
        mut command: DictationCommand,
        from_device_screen: bool,
    ) -> Result<DictationResult, DaemonError> {
        if let DictationCommand::SetService { origin, .. } = &mut command {
            if origin.is_none() {
                let by = match command_context.source {
                    crate::runtime::command::KernelCommandSource::LocalCli => {
                        crate::local::DictationServiceOriginKind::Cli
                    }
                    _ => crate::local::DictationServiceOriginKind::Settings,
                };
                *origin = Some(crate::local::DictationServiceOrigin {
                    by,
                    at_ms: crate::dictation::now_epoch_ms(),
                });
            }
        }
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
        let hints = if needs_resolution
            && (provider == crate::local::DictationProvider::Openai
                || (provider == crate::local::DictationProvider::Local
                    && self.owned.dictation.model_ready()))
        {
            self.dictation_name_hints(owner).await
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
                    if !remote {
                        if let Some((generation, committed_bytes, tail_pcm)) = self
                            .owned
                            .dictation
                            .snapshot_local_uncommitted_tail(owner, upload_id)
                            .await
                        {
                            let mode = if self
                                .owned
                                .dictation
                                .is_upload_owner_matched(owner, upload_id, generation)
                            {
                                crate::voice::owner_segment_filter::OwnerFilterMode::DropStrangerOnly
                            } else {
                                crate::voice::owner_segment_filter::OwnerFilterMode::KeepUnlessOwnerFits
                            };
                            let filtered =
                                crate::voice::owner_segment_filter::filter_pcm_for_owner_with_edges(
                                    tail_pcm,
                                    owner_filter.as_deref(),
                                    mode,
                                    committed_bytes == 0,
                                    true,
                                )
                                .await;
                            if filtered.owner_matched {
                                self.owned
                                    .dictation
                                    .mark_upload_owner_matched(owner, upload_id, generation);
                            }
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
                            Some(crate::dictation::DictationPcmOverride::FinalTail {
                                generation,
                                committed_bytes,
                                pcm: filtered.pcm,
                            })
                        } else {
                            None
                        }
                    } else if let Some(raw_pcm) =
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
                    if !remote {
                        // Detect >= 450 ms pause on RAW uncommitted PCM (in original upload
                        // coordinates) BEFORE foreground trimming shortens trailing silence to
                        // 300 ms, then owner-filter only the selected speech piece.
                        if let Some(piece) = self
                            .owned
                            .dictation
                            .snapshot_local_pause_piece(owner, upload_id)
                        {
                            let mode = if self.owned.dictation.is_upload_owner_matched(
                                owner,
                                upload_id,
                                piece.generation,
                            ) {
                                crate::voice::owner_segment_filter::OwnerFilterMode::DropStrangerOnly
                            } else {
                                crate::voice::owner_segment_filter::OwnerFilterMode::KeepUnlessOwnerFits
                            };
                            let pcm = if piece.cut_abs_bytes.is_some() {
                                let filtered =
                                    crate::voice::owner_segment_filter::filter_pcm_for_owner_with_edges(
                                        piece.piece_pcm,
                                        owner_filter.as_deref(),
                                        mode,
                                        piece.committed_start_bytes == 0,
                                        false,
                                    )
                                    .await;
                                if filtered.owner_matched {
                                    self.owned.dictation.mark_upload_owner_matched(
                                        owner,
                                        upload_id,
                                        piece.generation,
                                    );
                                }
                                filtered.pcm
                            } else if !piece.piece_pcm.is_empty() {
                                let filtered =
                                    crate::voice::owner_segment_filter::filter_pcm_for_owner_with_edges(
                                        piece.piece_pcm,
                                        owner_filter.as_deref(),
                                        mode,
                                        false,
                                        false,
                                    )
                                    .await;
                                if filtered.owner_matched {
                                    self.owned.dictation.mark_upload_owner_matched(
                                        owner,
                                        upload_id,
                                        piece.generation,
                                    );
                                }
                                filtered.pcm
                            } else {
                                Vec::new()
                            };
                            Some(crate::dictation::DictationPcmOverride::Partial(
                                crate::dictation::FilteredPartialWindow {
                                    generation: piece.generation,
                                    total_bytes: piece.total_bytes,
                                    local_pause_start_bytes: Some(piece.committed_start_bytes),
                                    local_pause_cut_abs: Some(piece.cut_abs_bytes),
                                    pcm,
                                },
                            ))
                        } else {
                            None
                        }
                    } else if let Some((generation, total_bytes, raw_pcm)) = self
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
                                local_pause_start_bytes: None,
                                local_pause_cut_abs: None,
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

    /// Background lifecycle for the better speech model on phones (`Better::for_this_machine`):
    /// 1. Downloads/resumes automatically over Wi-Fi when no call is open and the person has not
    ///    explicitly chosen the small model or an unsupported language.
    /// 2. If the better model is already on disk without an explicit user opt-out, runs its
    ///    one-shot smoke check (`let_better_work`) so it can take over.
    /// 3. Keeps the chosen better model loaded across unlocked and locked rest (reloading before
    ///    the next press once memory/thermal/battery pressure clears).
    #[cfg(any(
        any(test, feature = "test-support"),
        all(target_os = "linux", not(chariox_device_unsupported))
    ))]
    pub async fn auto_download_better_model_loop(&self) {
        if self.owned.dictation.better.is_none() {
            return;
        }
        let device = self.device_services();
        let calls = &self.owned.calls;
        let mut network = device.follow(crate::device::Followed::Area(
            crate::local::DeviceArea::Network,
        ));
        while !self.owned.dictation.better_is_ready() {
            let seen = calls.changes().sequence();
            if !calls.call_open() && device.over_mobile_data().await == Some(false) {
                if self.owned.dictation.try_start_auto_better_download() {
                    self.watch_better_download(false).await;
                }
            }
            if self.owned.dictation.better_is_ready() {
                break;
            }
            tokio::select! {
                () = calls.changes().wait_for_change_after(seen) => {}
                _ = network.changed() => {}
                () = tokio::time::sleep(std::time::Duration::from_secs(300)) => {}
            }
        }
        loop {
            self.maintain_better_model_once().await;
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
    }

    #[cfg(any(
        any(test, feature = "test-support"),
        all(target_os = "linux", not(chariox_device_unsupported))
    ))]
    pub(super) async fn maintain_better_model_once(&self) {
        let device = self.device_services();
        let calls = &self.owned.calls;
        if !calls.call_open()
            && device.speech_rest_when_kept(false) == crate::speech_rest::Rest::Kept
        {
            if self.owned.dictation.better_needs_takeover() {
                let dictation = Arc::clone(&self.owned.dictation);
                let _ = tokio::task::spawn_blocking(move || dictation.let_better_work()).await;
            }
            if self.owned.dictation.better_is_chosen() && !self.owned.dictation.better_is_loaded() {
                self.owned.dictation.warm_better_in_background();
            }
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
                text: format!("owner speech heard-{}", samples.len()),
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
        // no segment fits the owner, so both TranscribePartial (after a pause) and Transcribe must keep the speech.
        let mut guest_pcm = owner_voice_fixture::speech(4, true);
        guest_pcm.extend(std::iter::repeat_n(0_u8, 16_000 * 2 * 600 / 1000));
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

        // Upload initial 2 s of owner speech + 600 ms pause (83,200 bytes).
        let mut first_chunk = owner_voice_fixture::speech(2, false);
        first_chunk.extend(std::iter::repeat_n(0_u8, 16_000 * 2 * 600 / 1000));
        let first_len = first_chunk.len() as u64;
        upload_pcm(&state, owner, "watermark-upload", &first_chunk).await;

        // Snapshot pause piece BEFORE concurrent append, then append a second 2 s + 600 ms
        // pause clause to reproduce an AppendAudio landing while async owner filtering suspends.
        let piece = state
            .owned
            .dictation
            .snapshot_local_pause_piece(owner, "watermark-upload")
            .expect("partial snapshot exists");
        assert_eq!(piece.total_bytes, first_len);
        let first_cut = piece
            .cut_abs_bytes
            .expect("first pause-terminated clause must yield a cut");

        let mut second_chunk = owner_voice_fixture::speech(2, false);
        second_chunk.extend(std::iter::repeat_n(0_u8, 16_000 * 2 * 600 / 1000));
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

        // Now deliver the pre-append filtered partial paired with its original watermark & cut.
        let owner_filter = owner_voice.check_for_dictation_filter(owner);
        let filtered = crate::voice::owner_segment_filter::filter_pcm_for_owner(
            piece.piece_pcm,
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
                        generation: piece.generation,
                        total_bytes: piece.total_bytes,
                        local_pause_start_bytes: Some(piece.committed_start_bytes),
                        local_pause_cut_abs: Some(Some(first_cut)),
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
            first_processed, first_cut,
            "partial must record its original pre-append commit cut ({first_cut}), never the later upload length"
        );

        // Immediate catch-up TranscribePartial must NOT hit the stale cache: it must decode the
        // newly appended second clause and advance processed_bytes past first_len.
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
        assert!(
            catchup_processed > first_len
                && catchup_processed <= first_len + second_chunk.len() as u64,
            "catch-up partial must commit the newly appended second clause: got {catchup_processed} (first_len={first_len})"
        );
        let samples_seen = seen.lock().unwrap().clone();
        assert_eq!(
            samples_seen.len(),
            2,
            "catch-up partial must invoke STT a second time instead of returning stale cache"
        );
    }

    #[tokio::test]
    async fn part3a_dictation_request_preserves_pause_before_foreground_trimming_and_stop_rehears_with_context(
    ) {
        // Reviewer P2 #2 + pieces-with-context: even without an enrolled voice print,
        // filter_pcm_for_owner foreground trimming keeps only 300 ms of trailing silence.
        // dictation_request must detect the >= 450 ms pause on raw PCM BEFORE filtering so clause 1
        // appears provisionally while speaking, and Stop hears the open tail TOGETHER with clause 1's
        // bounded provisional context.
        let (_dir, state, stt_calls, seen, _state_root) = build_open_phone_runtime();
        let owner = "owner-p2-raw-pause";
        let mut clause1 = owner_voice_fixture::speech(1, false);
        clause1.extend(std::iter::repeat_n(0_u8, 16_000 * 2 * 600 / 1000));
        upload_pcm(&state, owner, "p2-pause", &clause1).await;

        let partial_cmd = DictationCommand::TranscribePartial {
            upload_id: "p2-pause".into(),
            context: None,
        };
        let partial_req = KernelCommand::from_local_request(
            "open-phone-p2-partial",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: partial_cmd.clone(),
            }),
        );
        let DictationResult::PartialTranscript {
            text,
            processed_bytes,
            ..
        } = state
            .dictation_request(&partial_req, owner, partial_cmd, true)
            .await
            .unwrap()
        else {
            panic!("expected partial transcript");
        };
        assert!(
            !text.is_empty(),
            "clause followed by 600 ms pause must commit through dictation_request despite 300 ms foreground trim"
        );
        assert!(
            processed_bytes >= 32_000 && processed_bytes <= clause1.len() as u64,
            "commit watermark {processed_bytes} must fall inside clause 1's trailing pause"
        );
        assert_eq!(stt_calls.load(Ordering::SeqCst), 1);

        // Append 1 s tail and call Transcribe (Stop): must hear [provisional clause 1 + 1 s tail] together.
        let tail = owner_voice_fixture::speech(1, false);
        {
            use base64::Engine as _;
            let append_cmd = DictationCommand::AppendAudio {
                upload_id: "p2-pause".into(),
                offset: clause1.len() as u64,
                pcm_base64: base64::engine::general_purpose::STANDARD.encode(&tail),
            };
            let append_req = KernelCommand::from_local_request(
                "open-phone-p2-tail-append",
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
        let stop_cmd = DictationCommand::Transcribe {
            upload_id: "p2-pause".into(),
            context: None,
        };
        let stop_req = KernelCommand::from_local_request(
            "open-phone-p2-stop",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: stop_cmd.clone(),
            }),
        );
        let DictationResult::Transcript {
            text: final_text, ..
        } = state
            .dictation_request(&stop_req, owner, stop_cmd, true)
            .await
            .unwrap()
        else {
            panic!("expected final transcript");
        };
        assert_eq!(stt_calls.load(Ordering::SeqCst), 2);
        assert!(
            !final_text.is_empty(),
            "final transcript must return the context-decoded utterance: {final_text:?}"
        );
        let samples = seen.lock().unwrap().clone();
        assert!(
            samples[1] > samples[0] && samples[1] < 64_000,
            "Stop must decode [provisional clause 1 + ~1 s tail] together (bounded, > clause 1 alone), got {} vs {}",
            samples[1],
            samples[0]
        );
    }

    #[tokio::test]
    async fn part3a_dictation_request_beyond_30s_keeps_original_upload_commit_coordinates() {
        // Reviewer P2 #3: 35 s continuous speech + 550 ms pause + 1 s new speech (> 30 s window).
        // First pause commit must record exact original upload byte offset (~35.27 s, NOT ~28.7 s),
        // and the next pause must decode only the ~1 s second clause without duplicating speech.
        let (_dir, state, stt_calls, seen, _state_root) = build_open_phone_runtime();
        let owner = "owner-p2-beyond30s";
        let speech_35s = owner_voice_fixture::speech(35, false);
        let pause_550ms = vec![0_u8; 16_000 * 2 * 550 / 1000];
        let speech_1s = owner_voice_fixture::speech(1, false);
        let mut initial =
            Vec::with_capacity(speech_35s.len() + pause_550ms.len() + speech_1s.len());
        initial.extend_from_slice(&speech_35s);
        initial.extend_from_slice(&pause_550ms);
        initial.extend_from_slice(&speech_1s);
        upload_pcm(&state, owner, "p2-long", &initial).await;

        let partial_cmd = DictationCommand::TranscribePartial {
            upload_id: "p2-long".into(),
            context: None,
        };
        let partial_req = KernelCommand::from_local_request(
            "open-phone-p2-long-1",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: partial_cmd.clone(),
            }),
        );
        let DictationResult::PartialTranscript {
            processed_bytes: first_cut,
            ..
        } = state
            .dictation_request(&partial_req, owner, partial_cmd.clone(), true)
            .await
            .unwrap()
        else {
            panic!("expected partial transcript");
        };
        let min_expected = speech_35s.len() as u64;
        let max_expected = (speech_35s.len() + pause_550ms.len()) as u64;
        assert!(
            first_cut >= min_expected && first_cut <= max_expected,
            "commit watermark {first_cut} must stay in original upload coordinates ({min_expected}..={max_expected}), not 30 s window-relative"
        );
        assert_eq!(stt_calls.load(Ordering::SeqCst), 1);

        // Append another 550 ms pause so the 1 s clause commits on the second partial.
        {
            use base64::Engine as _;
            let append_cmd = DictationCommand::AppendAudio {
                upload_id: "p2-long".into(),
                offset: initial.len() as u64,
                pcm_base64: base64::engine::general_purpose::STANDARD.encode(&pause_550ms),
            };
            let append_req = KernelCommand::from_local_request(
                "open-phone-p2-long-append",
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
        let partial_req2 = KernelCommand::from_local_request(
            "open-phone-p2-long-2",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: partial_cmd.clone(),
            }),
        );
        let DictationResult::PartialTranscript {
            processed_bytes: second_cut,
            ..
        } = state
            .dictation_request(&partial_req2, owner, partial_cmd, true)
            .await
            .unwrap()
        else {
            panic!("expected second partial transcript");
        };
        assert!(
            second_cut >= initial.len() as u64,
            "second commit watermark {second_cut} must advance past the 1 s new speech ({})",
            initial.len()
        );
        assert_eq!(stt_calls.load(Ordering::SeqCst), 2);
        let samples = seen.lock().unwrap().clone();
        assert!(
            samples[0] >= 480_000,
            "first piece must cover the ~35 s clause, got {} samples",
            samples[0]
        );
        // Second decode includes ONLY the bounded 2.0 s overlap context (32 k samples) + ~1 s new
        // speech + padding (~65 k samples), nowhere near re-decoding the 35 s clause (>480 k samples).
        assert!(
            samples[1] >= 40_000 && samples[1] < 85_000 && samples[1] * 4 < samples[0],
            "second decode after 35 s commit must carry bounded 2.0 s context + ~1 s new speech (no unbounded re-decode), got {} samples (first={})",
            samples[1],
            samples[0]
        );
    }

    #[tokio::test]
    async fn part3a_committed_owner_piece_drops_following_stranger_tail_and_keeps_guest_only_working(
    ) {
        // Reviewer P2 (recording-wide owner detection across committed pieces):
        // 1) Owner dictates 2 s + 1 s pause -> partial commits owner clause (marks owner_matched),
        //    then 4 s loud stranger speaks and Stop runs -> stranger tail must be dropped and
        //    never reach STT, returning the committed owner text intact.
        // 2) Deliberate guest-only dictation (stranger commits a pause piece, then speaks a
        //    second clause and presses Stop) must stay intact and decode both pieces.
        let (_dir, state, stt_calls, seen, state_root) = build_open_phone_runtime();
        let owner = "owner-p2-cross-piece";
        owner_voice_fixture::put_model(&state_root);
        let owner_voice = state
            .owned
            .calls
            .owner_voice()
            .expect("test modem provides owner_voice");
        owner_voice
            .record(owner, &owner_voice_fixture::speech(20, false))
            .unwrap();

        // Case 1: Owner 2 s + 1 s pause -> partial commit -> append 4 s loud stranger -> Stop.
        let mut owner_clause = vec![0u8; 16_000 * 2 / 2]; // 0.5 s lead
        owner_clause.extend_from_slice(&owner_voice_fixture::speech(2, false));
        owner_clause.extend_from_slice(&vec![0u8; 16_000 * 2]); // 1.0 s pause
        upload_pcm(&state, owner, "owner-then-stranger", &owner_clause).await;

        let partial_cmd = DictationCommand::TranscribePartial {
            upload_id: "owner-then-stranger".into(),
            context: None,
        };
        let partial_req = KernelCommand::from_local_request(
            "open-phone-p2-owner-partial",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: partial_cmd.clone(),
            }),
        );
        let DictationResult::PartialTranscript {
            text: committed_text,
            ..
        } = state
            .dictation_request(&partial_req, owner, partial_cmd, true)
            .await
            .unwrap()
        else {
            panic!("expected partial transcript for committed owner clause");
        };
        assert!(!committed_text.is_empty(), "owner clause must commit");
        assert_eq!(stt_calls.load(Ordering::SeqCst), 1);

        // Append 4 s loud stranger + 0.5 s tail and press Stop.
        let mut stranger_tail = owner_voice_fixture::speech(4, true);
        stranger_tail.extend_from_slice(&vec![0u8; 16_000 * 2 / 2]);
        {
            use base64::Engine as _;
            let mut off = owner_clause.len();
            for chunk in stranger_tail.chunks(64 * 1024) {
                let append_cmd = DictationCommand::AppendAudio {
                    upload_id: "owner-then-stranger".into(),
                    offset: off as u64,
                    pcm_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
                };
                let append_req = KernelCommand::from_local_request(
                    "open-phone-p2-stranger-append",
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
                off += chunk.len();
            }
        }
        let stop_cmd = DictationCommand::Transcribe {
            upload_id: "owner-then-stranger".into(),
            context: None,
        };
        let stop_req = KernelCommand::from_local_request(
            "open-phone-p2-owner-stop",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: stop_cmd.clone(),
            }),
        );
        let DictationResult::Transcript {
            text: final_text, ..
        } = state
            .dictation_request(&stop_req, owner, stop_cmd, true)
            .await
            .unwrap()
        else {
            panic!("expected final transcript");
        };
        assert_eq!(
            final_text, committed_text,
            "final transcript must keep committed owner text without stranger tail"
        );
        assert_eq!(
            stt_calls.load(Ordering::SeqCst),
            1,
            "stranger tail after committed owner clause must be dropped before STT (seen={:?})",
            seen.lock().unwrap()
        );

        // Case 2: Guest-only dictation (stranger 2 s + 1 s pause -> partial -> stranger 2 s -> Stop).
        let mut guest_first = owner_voice_fixture::speech(2, true);
        guest_first.extend_from_slice(&vec![0u8; 16_000 * 2]); // 1.0 s pause
        upload_pcm(&state, owner, "guest-two-pieces", &guest_first).await;
        let guest_partial_cmd = DictationCommand::TranscribePartial {
            upload_id: "guest-two-pieces".into(),
            context: None,
        };
        let guest_partial_req = KernelCommand::from_local_request(
            "open-phone-p2-guest-partial",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: guest_partial_cmd.clone(),
            }),
        );
        let DictationResult::PartialTranscript {
            text: guest_p_text, ..
        } = state
            .dictation_request(&guest_partial_req, owner, guest_partial_cmd, true)
            .await
            .unwrap()
        else {
            panic!("expected guest partial transcript");
        };
        assert!(!guest_p_text.is_empty());
        assert_eq!(stt_calls.load(Ordering::SeqCst), 2);

        let guest_second = owner_voice_fixture::speech(2, true);
        {
            use base64::Engine as _;
            let mut off = guest_first.len();
            for chunk in guest_second.chunks(64 * 1024) {
                let append_cmd = DictationCommand::AppendAudio {
                    upload_id: "guest-two-pieces".into(),
                    offset: off as u64,
                    pcm_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
                };
                let append_req = KernelCommand::from_local_request(
                    "open-phone-p2-guest-append",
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
                off += chunk.len();
            }
        }
        let guest_stop_cmd = DictationCommand::Transcribe {
            upload_id: "guest-two-pieces".into(),
            context: None,
        };
        let guest_stop_req = KernelCommand::from_local_request(
            "open-phone-p2-guest-stop",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: guest_stop_cmd.clone(),
            }),
        );
        let DictationResult::Transcript {
            text: guest_final, ..
        } = state
            .dictation_request(&guest_stop_req, owner, guest_stop_cmd, true)
            .await
            .unwrap()
        else {
            panic!("expected guest final transcript");
        };
        assert!(!guest_final.is_empty());
        assert_eq!(
            stt_calls.load(Ordering::SeqCst),
            3,
            "guest-only dictation across committed pause + Stop must keep both pieces"
        );
    }

    #[tokio::test]
    async fn part3a_owner_words_before_and_after_dropped_stranger_piece_both_survive() {
        // Owner speaks piece 1 -> pause -> stranger speaks piece 2 -> pause (dropped!) ->
        // owner speaks piece 3 -> Stop: both owner pieces must reach STT and survive in order,
        // while the stranger piece between them is dropped and never reaches STT.
        let (_dir, state, stt_calls, seen, state_root) = build_open_phone_runtime();
        let owner = "owner-p2-sandwich";
        owner_voice_fixture::put_model(&state_root);
        let owner_voice = state
            .owned
            .calls
            .owner_voice()
            .expect("test modem provides owner_voice");
        owner_voice
            .record(owner, &owner_voice_fixture::speech(20, false))
            .unwrap();

        let mut offset = 0usize;
        async fn append_pcm_from(
            state: &KernelRuntimeState,
            owner: &str,
            upload_id: &str,
            off: &mut usize,
            pcm: &[u8],
        ) {
            use base64::Engine as _;
            for (i, chunk) in pcm.chunks(64 * 1024).enumerate() {
                let chunk_off = *off as u64;
                let cmd = DictationCommand::AppendAudio {
                    upload_id: upload_id.to_owned(),
                    offset: chunk_off,
                    pcm_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
                };
                let req = KernelCommand::from_local_request(
                    &format!("sandwich-append-{chunk_off}-{i}"),
                    None,
                    None,
                    &LocalDaemonRequest::Dictation(DictationRequest {
                        command: cmd.clone(),
                    }),
                );
                state
                    .dictation_request(&req, owner, cmd, true)
                    .await
                    .unwrap();
                *off += chunk.len();
            }
        }

        // 1) Owner piece 1 (2 s speech + 1 s pause) -> partial commits piece 1.
        let mut p1 = vec![0u8; 16_000]; // 0.5 s lead
        p1.extend_from_slice(&owner_voice_fixture::speech(2, false));
        p1.extend_from_slice(&vec![0u8; 16_000 * 2]); // 1.0 s pause
        append_pcm_from(&state, owner, "owner-sandwich", &mut offset, &p1).await;
        let partial1_cmd = DictationCommand::TranscribePartial {
            upload_id: "owner-sandwich".into(),
            context: None,
        };
        let partial1_req = KernelCommand::from_local_request(
            "sandwich-p1",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: partial1_cmd.clone(),
            }),
        );
        let DictationResult::PartialTranscript { text: t1, .. } = state
            .dictation_request(&partial1_req, owner, partial1_cmd, true)
            .await
            .unwrap()
        else {
            panic!("expected partial 1");
        };
        assert!(!t1.is_empty());
        assert_eq!(stt_calls.load(Ordering::SeqCst), 1);

        // 2) Loud stranger piece (2 s speech + 1 s pause) -> partial drops it (zero extra STT).
        let mut stranger = owner_voice_fixture::speech(2, true);
        stranger.extend_from_slice(&vec![0u8; 16_000 * 2]); // 1.0 s pause
        append_pcm_from(&state, owner, "owner-sandwich", &mut offset, &stranger).await;
        let partial2_cmd = DictationCommand::TranscribePartial {
            upload_id: "owner-sandwich".into(),
            context: None,
        };
        let partial2_req = KernelCommand::from_local_request(
            "sandwich-p2",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: partial2_cmd.clone(),
            }),
        );
        let DictationResult::PartialTranscript { text: t2, .. } = state
            .dictation_request(&partial2_req, owner, partial2_cmd, true)
            .await
            .unwrap()
        else {
            panic!("expected partial 2");
        };
        assert_eq!(
            t2, t1,
            "dropped stranger piece must leave owner text unchanged"
        );
        assert_eq!(
            stt_calls.load(Ordering::SeqCst),
            1,
            "dropped stranger piece between owner pieces must never reach STT (seen={:?})",
            seen.lock().unwrap()
        );

        // 3) Owner piece 2 (2 s speech) -> Stop decodes piece 2 and returns both owner pieces.
        let p3 = owner_voice_fixture::speech(2, false);
        append_pcm_from(&state, owner, "owner-sandwich", &mut offset, &p3).await;
        let stop_cmd = DictationCommand::Transcribe {
            upload_id: "owner-sandwich".into(),
            context: None,
        };
        let stop_req = KernelCommand::from_local_request(
            "sandwich-stop",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: stop_cmd.clone(),
            }),
        );
        let DictationResult::Transcript {
            text: final_text, ..
        } = state
            .dictation_request(&stop_req, owner, stop_cmd, true)
            .await
            .unwrap()
        else {
            panic!("expected final transcript");
        };
        assert_eq!(
            stt_calls.load(Ordering::SeqCst),
            2,
            "owner piece 1 and [owner piece 1 context + owner piece 2] must decode without stranger audio (seen={:?})",
            seen.lock().unwrap()
        );
        let samples = seen.lock().unwrap().clone();
        assert!(
            samples[1] > samples[0] + 24_000 && samples[1] < 96_000,
            "Stop after dropped stranger must hear owner piece 1 context + owner piece 2 together without stranger audio: seen={samples:?}"
        );
        assert!(
            !final_text.is_empty() && final_text != t1,
            "final transcript must reflect both owner pieces before and after dropped stranger: t1={t1:?} final={final_text:?}"
        );
    }

    #[tokio::test]
    async fn agy3_stop_freezes_watermark_and_fails_closed_against_unfiltered_fallback() {
        let (_dir, state, stt_calls, seen, _state_root) = build_open_phone_runtime();
        let owner = "owner-failclosed";
        let p1 = owner_voice_fixture::speech(1, false);
        upload_pcm(&state, owner, "stop-fc", &p1).await;

        // Snapshot tail freezes finalizing; a deliberately mismatched FinalTail override
        // must fail closed (never fall back to unfiltered raw_pcm).
        let (generation, committed, _tail) = state
            .owned
            .dictation
            .snapshot_local_uncommitted_tail(owner, "stop-fc")
            .await
            .expect("tail snapshot");
        assert_eq!(committed, 0);
        let res = state
            .owned
            .dictation
            .handle_with_provider_hints_and_pcm(
                owner,
                DictationCommand::Transcribe {
                    upload_id: "stop-fc".into(),
                    context: None,
                },
                None,
                crate::local::DictationProvider::Local,
                true,
                Vec::new(),
                Some(crate::dictation::DictationPcmOverride::FinalTail {
                    generation,
                    committed_bytes: committed + 16_000,
                    pcm: Vec::new(),
                }),
            )
            .await
            .unwrap();
        let DictationResult::Transcript { text, .. } = res else {
            panic!("expected transcript");
        };
        assert!(
            text.is_empty() && stt_calls.load(Ordering::SeqCst) == 0 && seen.lock().unwrap().is_empty(),
            "mismatched FinalTail override must fail closed instead of transcribing unfiltered raw_pcm (text={text:?}, seen={:?})",
            seen.lock().unwrap()
        );
    }

    #[tokio::test]
    async fn row3142_dictation_request_streams_continuous_preview_and_preserves_internal_pause() {
        let (_dir, state, stt_calls, seen, _state_root) = build_open_phone_runtime();
        let owner = "owner-r3142-live";

        // Part A: 2.0 s continuous speech with NO pause through dictation_request must produce
        // non-empty live preview text (not wait blank for a 450 ms pause).
        let chunk_500ms = owner_voice_fixture::speech(1, false)[..16_000].to_vec();
        let mut offset = 0u64;
        let mut last_preview = String::new();
        for _ in 0..4 {
            use base64::Engine as _;
            let append_cmd = DictationCommand::AppendAudio {
                upload_id: "r3142-cont".into(),
                offset,
                pcm_base64: base64::engine::general_purpose::STANDARD.encode(&chunk_500ms),
            };
            let append_req = KernelCommand::from_local_request(
                "r3142-cont-append",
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
            offset += chunk_500ms.len() as u64;
            let partial_cmd = DictationCommand::TranscribePartial {
                upload_id: "r3142-cont".into(),
                context: None,
            };
            let partial_req = KernelCommand::from_local_request(
                "r3142-cont-partial",
                None,
                None,
                &LocalDaemonRequest::Dictation(DictationRequest {
                    command: partial_cmd.clone(),
                }),
            );
            if let DictationResult::PartialTranscript { text, .. } = state
                .dictation_request(&partial_req, owner, partial_cmd, true)
                .await
                .unwrap()
            {
                last_preview = text;
            }
        }
        assert!(
            !last_preview.is_empty(),
            "continuous 2.0 s speech without a 450 ms pause must show live preview through dictation_request"
        );
        assert!(
            stt_calls.load(Ordering::SeqCst) >= 2,
            "continuous speech must invoke live preview STT passes"
        );

        // Part B: fi_prose_split geometry (200 ms silence + 1.38 s loud speech + 420 ms soft
        // trailing syllable at -30 dBFS + 700 ms pause + 1.4 s clause 2 + 390 ms silence).
        // Pause-commit + Stop must preserve the soft trailing syllable AND full 700 ms internal
        // pause instead of trimming a ~470 ms hole out of the middle of the utterance.
        seen.lock().unwrap().clear();
        let make_tone = |ms: usize, amp: f32| -> Vec<u8> {
            let samples = 16 * ms;
            let mut out = Vec::with_capacity(samples * 2);
            for i in 0..samples {
                let s = ((2.0 * std::f32::consts::PI * 300.0 * i as f32 / 16_000.0).sin() * amp)
                    .round() as i16;
                out.extend_from_slice(&s.to_le_bytes());
            }
            out
        };
        let mut clause1 = vec![0u8; 16 * 200 * 2];
        clause1.extend_from_slice(&make_tone(1_380, 12_000.0)); // ~-11 dBFS foreground
        clause1.extend_from_slice(&make_tone(420, 600.0)); // ~-35 dBFS soft trailing syllable
        clause1.extend(std::iter::repeat_n(0u8, 16 * 700 * 2)); // 700 ms internal pause
        let mut clause2 = make_tone(1_400, 12_000.0);
        clause2.extend(std::iter::repeat_n(0u8, 16 * 390 * 2));

        let mut whole = clause1.clone();
        whole.extend_from_slice(&clause2);
        let (whole_trimmed, _) =
            crate::voice::owner_segment_filter::trim_dictation_foreground_pcm(&whole);

        upload_pcm(&state, owner, "r3142-fi", &clause1).await;
        let p_cmd = DictationCommand::TranscribePartial {
            upload_id: "r3142-fi".into(),
            context: None,
        };
        let p_req = KernelCommand::from_local_request(
            "r3142-fi-partial",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: p_cmd.clone(),
            }),
        );
        let _ = state
            .dictation_request(&p_req, owner, p_cmd, true)
            .await
            .unwrap();

        {
            use base64::Engine as _;
            let a_cmd = DictationCommand::AppendAudio {
                upload_id: "r3142-fi".into(),
                offset: clause1.len() as u64,
                pcm_base64: base64::engine::general_purpose::STANDARD.encode(&clause2),
            };
            let a_req = KernelCommand::from_local_request(
                "r3142-fi-append",
                None,
                None,
                &LocalDaemonRequest::Dictation(DictationRequest {
                    command: a_cmd.clone(),
                }),
            );
            state
                .dictation_request(&a_req, owner, a_cmd, true)
                .await
                .unwrap();
        }
        let s_cmd = DictationCommand::Transcribe {
            upload_id: "r3142-fi".into(),
            context: None,
        };
        let s_req = KernelCommand::from_local_request(
            "r3142-fi-stop",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: s_cmd.clone(),
            }),
        );
        let _ = state
            .dictation_request(&s_req, owner, s_cmd, true)
            .await
            .unwrap();

        let heard_stop_samples = *seen.lock().unwrap().last().expect("stop STT call");
        let expected_samples = whole_trimmed.len() / 2 + 2 * crate::dictation::WHISPER_PAD_SAMPLES;
        assert_eq!(
            heard_stop_samples, expected_samples,
            "Stop must hear the exact contiguous utterance (soft trailing syllable + 700 ms pause intact) matching whole-utterance trim, got {heard_stop_samples} vs expected {expected_samples}"
        );
    }

    #[tokio::test]
    async fn row3142_owner_clause_followed_by_continuous_stranger_preview_never_leaks_to_stt_or_stop(
    ) {
        let (_dir, state, stt_calls, _seen, state_root) = build_open_phone_runtime();
        let owner = "owner-r3142-stranger-preview";
        owner_voice_fixture::put_model(&state_root);
        state
            .owned
            .calls
            .owner_voice()
            .expect("test modem provides owner_voice")
            .record(owner, &owner_voice_fixture::speech(20, false))
            .unwrap();

        // 1) Owner speaks a clause and pauses -> commits owner clause and records owner_matched.
        let mut p1 = vec![0u8; 16_000];
        p1.extend_from_slice(&owner_voice_fixture::speech(2, false));
        p1.extend_from_slice(&vec![0u8; 16_000 * 2]);
        let mut offset = 0u64;
        {
            use base64::Engine as _;
            let cmd = DictationCommand::AppendAudio {
                upload_id: "r3142-sp".into(),
                offset,
                pcm_base64: base64::engine::general_purpose::STANDARD.encode(&p1),
            };
            let req = KernelCommand::from_local_request(
                "r3142-sp-a1",
                None,
                None,
                &LocalDaemonRequest::Dictation(DictationRequest {
                    command: cmd.clone(),
                }),
            );
            state
                .dictation_request(&req, owner, cmd, true)
                .await
                .unwrap();
            offset += p1.len() as u64;
        }
        let p1_cmd = DictationCommand::TranscribePartial {
            upload_id: "r3142-sp".into(),
            context: None,
        };
        let p1_req = KernelCommand::from_local_request(
            "r3142-sp-p1",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: p1_cmd.clone(),
            }),
        );
        let DictationResult::PartialTranscript {
            text: owner_text, ..
        } = state
            .dictation_request(&p1_req, owner, p1_cmd, true)
            .await
            .unwrap()
        else {
            panic!("expected owner partial");
        };
        assert!(!owner_text.is_empty());
        assert_eq!(stt_calls.load(Ordering::SeqCst), 1);

        // 2) Nearby stranger speaks continuously (2.0 s, NO pause) across 4 preview polls:
        //    DropStrangerOnly must drop stranger audio before STT so live preview never leaks it.
        let stranger_chunk = owner_voice_fixture::speech(1, true)[..16_000].to_vec();
        for i in 0..4 {
            use base64::Engine as _;
            let a_cmd = DictationCommand::AppendAudio {
                upload_id: "r3142-sp".into(),
                offset,
                pcm_base64: base64::engine::general_purpose::STANDARD.encode(&stranger_chunk),
            };
            let a_req = KernelCommand::from_local_request(
                &format!("r3142-sp-s-{i}"),
                None,
                None,
                &LocalDaemonRequest::Dictation(DictationRequest {
                    command: a_cmd.clone(),
                }),
            );
            state
                .dictation_request(&a_req, owner, a_cmd, true)
                .await
                .unwrap();
            offset += stranger_chunk.len() as u64;

            let pr_cmd = DictationCommand::TranscribePartial {
                upload_id: "r3142-sp".into(),
                context: None,
            };
            let pr_req = KernelCommand::from_local_request(
                &format!("r3142-sp-pr-{i}"),
                None,
                None,
                &LocalDaemonRequest::Dictation(DictationRequest {
                    command: pr_cmd.clone(),
                }),
            );
            let DictationResult::PartialTranscript { text, .. } = state
                .dictation_request(&pr_req, owner, pr_cmd, true)
                .await
                .unwrap()
            else {
                panic!("expected partial");
            };
            assert_eq!(
                text, owner_text,
                "continuous stranger speech after owner clause must not enter live preview"
            );
        }
        // Chunk 0 has only 500 ms of stranger speech (below MIN_CHECK_VOICED_FRAMES = 600 ms) plus
        // trailing pause silence, so at most that single unscored pass can reach STT (and is
        // withheld by LocalAgreement-2); chunks 1..3 (>= 600 ms voiced) must all be dropped before STT.
        assert!(
            stt_calls.load(Ordering::SeqCst) <= 2,
            "continuous stranger preview >= 600 ms must be dropped before reaching STT (calls={})",
            stt_calls.load(Ordering::SeqCst)
        );

        // 3) Stop must still return only the owner's text.
        let s_cmd = DictationCommand::Transcribe {
            upload_id: "r3142-sp".into(),
            context: None,
        };
        let s_req = KernelCommand::from_local_request(
            "r3142-sp-stop",
            None,
            None,
            &LocalDaemonRequest::Dictation(DictationRequest {
                command: s_cmd.clone(),
            }),
        );
        let DictationResult::Transcript {
            text: final_text, ..
        } = state
            .dictation_request(&s_req, owner, s_cmd, true)
            .await
            .unwrap()
        else {
            panic!("expected final transcript");
        };
        assert_eq!(final_text, owner_text);
    }

    #[tokio::test(start_paused = true)]
    async fn row3142_auto_download_better_model_loop_does_not_reload_on_unwritable_settings() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        struct CountingBetter {
            loaded: AtomicBool,
            transcribe_calls: AtomicUsize,
            release_calls: AtomicUsize,
        }
        impl SpeechEngine for CountingBetter {
            fn is_loaded(&self) -> bool {
                self.loaded.load(Ordering::SeqCst)
            }
            fn transcribe(
                &self,
                _model: &Path,
                _samples: &[f32],
                languages: &RecognitionLanguages,
            ) -> Result<Transcription, String> {
                self.transcribe_calls.fetch_add(1, Ordering::SeqCst);
                self.loaded.store(true, Ordering::SeqCst);
                Ok(Transcription {
                    text: "better".into(),
                    language: languages.label(),
                })
            }
            fn release(&self) {
                self.release_calls.fetch_add(1, Ordering::SeqCst);
                self.loaded.store(false, Ordering::SeqCst);
            }
        }

        let dir = TestTempDir::new("row3142-better-loop-unwritable");
        let path = dir.path().to_path_buf();
        let mut config = DaemonConfig::for_tests().with_session_history_root(path.join("history"));
        config.user_config.state.path = Some(path.join("kernel.sqlite").display().to_string());
        config.user_config.history.operational.path =
            Some(path.join("operational.sqlite").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(path.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(path.join("artifact-index.sqlite").display().to_string());
        let mut app = DaemonApp::bootstrap(config).unwrap();

        let model_dir = path.join("dictation");
        std::fs::create_dir_all(&model_dir).unwrap();
        let small_spec = ModelSpec {
            id: "small.bin".into(),
            file_name: "small.bin".into(),
            url: String::new(),
            sha256: String::new(),
            size_bytes: 5,
        };
        let better_spec = ModelSpec {
            id: "better.bin".into(),
            file_name: "better.bin".into(),
            url: String::new(),
            sha256: String::new(),
            size_bytes: 6,
        };
        std::fs::write(small_spec.path(&model_dir), b"small").unwrap();
        std::fs::write(better_spec.path(&model_dir), b"better").unwrap();
        // Start with small_model=true, then replace settings.json with a non-empty directory so
        // save_settings fails deterministically even as root.
        std::fs::write(
            model_dir.join("settings.json"),
            br#"{"service":"local","small_model":true}"#,
        )
        .unwrap();

        let better_engine = Arc::new(CountingBetter {
            loaded: AtomicBool::new(false),
            transcribe_calls: AtomicUsize::new(0),
            release_calls: AtomicUsize::new(0),
        });
        let dictation = DictationService::with_models(
            model_dir.clone(),
            small_spec,
            Arc::new(RecordingEngine {
                calls: Arc::new(AtomicUsize::new(0)),
                seen_samples: Arc::new(std::sync::Mutex::new(Vec::new())),
            }),
            Some(crate::dictation::models::Better::with_parts(
                better_spec,
                better_engine.clone(),
                model_dir.join("lib"),
                Vec::new(),
            )),
        );
        dictation.set_memory_allows_preload(Arc::new(|| true));
        std::fs::remove_file(model_dir.join("settings.json")).unwrap();
        std::fs::create_dir_all(model_dir.join("settings.json")).unwrap();
        std::fs::write(model_dir.join("settings.json").join("blocker"), b"x").unwrap();
        app.dictation = dictation;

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
        let loop_state = state.clone();
        let handle = tokio::spawn(async move {
            loop_state.auto_download_better_model_loop().await;
        });

        // Advance across 5 full 30-second rounds of the real loop.
        for _ in 0..5 {
            for _ in 0..20 {
                std::thread::sleep(std::time::Duration::from_millis(5));
                tokio::task::yield_now().await;
            }
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
        handle.abort();

        // Only if this host itself isn't thermally/memory-constrained under speech_rest_when_kept:
        if state.device_services().speech_rest_when_kept(false) == crate::speech_rest::Rest::Kept {
            assert_eq!(
                better_engine.transcribe_calls.load(Ordering::SeqCst),
                1,
                "auto_download_better_model_loop must not reload better model on subsequent rounds after save_settings fails"
            );
            assert!(better_engine.release_calls.load(Ordering::SeqCst) >= 1);
            assert!(!state.owned.dictation.better_is_chosen());
            assert!(!state.owned.dictation.better_needs_takeover());
        }
    }
}
