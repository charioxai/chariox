// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08/MP-10/MP-11: Cloud enrollment keeps the OS owner's existing work.
use crate::app::DaemonApp;
use crate::durable_state::owner_enrollment::{EnrolledRoom, OwnerEnrollment};
use crate::error::DaemonError;
use crate::session::DEFAULT_LOCAL_USER_ID;
use std::collections::BTreeSet;

impl DaemonApp {
    pub fn enroll_existing_local_state(&self) -> Result<(), DaemonError> {
        let Some(owner) = self.signed_in_person() else {
            return Ok(());
        };
        // The account is persisted before this. Startup runs it again, so an interrupted
        // sign-in is finished there; work of other people is untouched.
        let _pause_folder_revocation = self.app_control.pause_folder_grant_revocation();
        let run_error = self.change_owners(&[DEFAULT_LOCAL_USER_ID.to_owned()], owner, None)?;
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        self.app_control
            .enroll_owner(DEFAULT_LOCAL_USER_ID, owner)?;
        drop(_pause_folder_revocation);
        if let Err(error) = self.history_follows_owners(&[DEFAULT_LOCAL_USER_ID.to_owned()], owner)
        {
            crate::logging::warn_with_fields(
                "kernel",
                "searchable history follows its owner at the next start",
                serde_json::json!({"error": error.to_string()}),
            );
        }
        run_error.map_or(Ok(()), Err)
    }

    pub fn signed_in_person(&self) -> Option<&str> {
        let owner = self.config.cloud_relay.as_ref()?.user_id.trim();
        (!owner.is_empty() && owner != DEFAULT_LOCAL_USER_ID).then_some(owner)
    }

    /// Hands everything in the durable state that belongs to `accounts` to `owner`, all of
    /// it or none, and lets memory follow. `order` is the join order this carries out.
    /// Answers the error of a run that could not follow, once everything else has.
    pub fn change_owners(
        &self,
        accounts: &[String],
        owner: &str,
        order: Option<i64>,
    ) -> Result<Option<DaemonError>, DaemonError> {
        let ids = self
            .sessions
            .list_all_sessions()
            .into_iter()
            .filter(|room| {
                room.host_daemon_id() == self.config.daemon_id
                    && accounts
                        .iter()
                        .any(|account| account == room.owner_user_id())
            })
            .map(|room| room.id().to_owned())
            .collect::<BTreeSet<_>>();
        let (first_error, updated) = self.sessions.with_room_writers(&ids, || {
            let mut enrollments = Vec::with_capacity(accounts.len());
            let mut owned_rooms = BTreeSet::new();
            let mut room_cards = Vec::new();
            let sessions = self.sessions.read();
            for old in accounts {
                let mut enrollment = OwnerEnrollment::new(old, owner);
                for mut project in sessions.durable_projects() {
                    if project.owner_user_id() == old {
                        project.change_owner(old, owner);
                        enrollment.projects.push(project);
                    }
                }
                enrollments.push(enrollment);
            }
            for mut session in sessions.list_all_sessions() {
                if session.host_daemon_id() != self.config.daemon_id {
                    continue;
                }
                let moving = accounts
                    .iter()
                    .position(|old| old == session.owner_user_id());
                if let Some(index) = moving {
                    if !ids.contains(session.id()) {
                        return Err(DaemonError::LocalTransport {
                            operation: "change owners",
                            message: "A Room was created during sign-in. Please try again.".into(),
                        });
                    }
                    let old = &accounts[index];
                    let mut agents = self.agents.get_session_agents(session.id());
                    agents.retain(|agent| agent.owner_user_id() == old);
                    for agent in &mut agents {
                        agent.set_owner_user_id(owner);
                    }
                    session.change_owner(old, owner);
                    enrollments[index].rooms.push(EnrolledRoom {
                        session: session.clone(),
                        agents,
                    });
                }
                if session.owner_user_id() == owner {
                    owned_rooms.insert(session.id().to_owned());
                    room_cards.extend(
                        session
                            .named_active_interactions()
                            .iter()
                            .map(|question| question.id().to_owned()),
                    );
                }
            }
            for enrollment in &mut enrollments {
                enrollment.owned_rooms.clone_from(&owned_rooms);
                enrollment.room_cards.clone_from(&room_cards);
            }
            drop(sessions);
            let _publication = self.sessions.begin_room_publication(&self.durable_state);
            let enrollments = self.durable_state.enroll_owners(enrollments, order)?;
            // Memory follows only what is stored: after a refused write nothing has moved.
            let mut first_error = None;
            let mut updated = Vec::new();
            for enrollment in enrollments {
                self.sessions.restore_projects(enrollment.projects);
                for EnrolledRoom { session, agents } in enrollment.rooms {
                    // An agent may have changed since it was read: only its owner is set.
                    for agent in agents {
                        let followed = self.agents.enroll_agent_owner(
                            &self.durable_state,
                            &enrollment.old,
                            &agent,
                        );
                        first_error = first_error.or(followed.err());
                    }
                    // Only the first sign-in happens while something runs; accounts are joined
                    // at a start, before the first run and the first client.
                    if enrollment.old == DEFAULT_LOCAL_USER_ID {
                        let runs = self
                            .providers
                            .write()
                            .enroll_local_run_owner(session.id(), owner);
                        match runs {
                            Ok(runs) => runs
                                .into_iter()
                                .for_each(|run| self.update_provider_run_projection(run)),
                            Err(error) => first_error = first_error.or(Some(error)),
                        }
                        self.attachments
                            .write()
                            .enroll_local_session_owner(session.id(), owner);
                    }
                    let mut sessions = self.sessions.write();
                    let mut live = sessions.get_session(session.id())?;
                    live.change_owner(&enrollment.old, owner);
                    updated.push(sessions.restore_session(live));
                }
            }
            Ok((first_error, updated))
        })?;
        let sessions = self.sessions.read();
        // Every Room of the owner, not only those above: an earlier kernel left their tasks behind.
        let rooms = sessions
            .list_all_sessions()
            .into_iter()
            .filter(|session| {
                session.owner_user_id() == owner
                    && session.host_daemon_id() == self.config.daemon_id
            })
            .map(|session| session.id().to_string())
            .collect();
        drop(sessions);
        if let Err(error) =
            self.durable_state
                .enroll_task_owner(rooms, DEFAULT_LOCAL_USER_ID, owner)
        {
            // `enroll_owners` already committed the App installation move; migrate App sidecars
            // before returning so folder grants are not left orphaned under the old owner.
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            for old in accounts {
                let _ = self.app_control.enroll_owner(old, owner);
            }
            return Err(error);
        }
        for session in updated {
            self.update_session_projection(session);
        }
        self.person_inbox_changes.record_change();
        Ok(first_error)
    }

    /// The searchable history is a file of its own, so it follows after the durable state.
    /// Running it again changes nothing.
    pub fn history_follows_owners(
        &self,
        accounts: &[String],
        owner: &str,
    ) -> Result<(), DaemonError> {
        let owned_rooms = self
            .sessions
            .list_all_sessions()
            .into_iter()
            .filter(|room| {
                room.host_daemon_id() == self.config.daemon_id && room.owner_user_id() == owner
            })
            .map(|room| room.id().to_owned())
            .collect::<BTreeSet<_>>();
        for old in accounts {
            self.operational_history
                .enroll_public_history_owner(old, owner, &owned_rooms)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod first_sign_in_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable_state::agent_lifecycle::{
        AgentTaskExecution, Operation as TaskOperation, Outcome,
    };
    #[test]
    fn cloud_enrollment_adopts_existing_work_and_preserves_collaborators_after_restart() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("enrollment-owner-restart");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path =
            Some(root.path().join("kernel/state.db").display().to_string());
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(root.session_request())
            .unwrap();
        let (_, invite) = app
            .sessions
            .write()
            .create_session_invite(
                session.id(),
                "collaborator-invite".into(),
                DEFAULT_LOCAL_USER_ID.into(),
                None,
                Some(1),
                crate::session::CollaborationLevel::Private,
            )
            .unwrap();
        app.sessions
            .write()
            .join_session_invite(session.id(), invite.invite_id(), "collaborator".into(), 1)
            .unwrap();
        let trigger = app
            .sessions
            .write()
            .create_agent_schedule_trigger(
                session.id(),
                agent.id(),
                DEFAULT_LOCAL_USER_ID,
                crate::session::AgentSchedule::interval(
                    3600,
                    crate::session::AgentTriggerRepeat::Once,
                ),
                crate::session::AgentTriggerBusyPolicy::Queue,
                Some("once".into()),
            )
            .unwrap();
        let foreign_root = crate::test_support::TestWorktree::new("enrollment-foreign-owner");
        let (foreign, _) = crate::app::KernelSessionService::new(&mut app)
            .create_session(
                foreign_root
                    .session_request()
                    .with_owner_user_id("other-person"),
            )
            .unwrap();
        app.save_durable_state_snapshot().unwrap();
        // Simulate interruption after the normal enrollment record is persisted
        // and before local records are adopted. Startup must finish that work.
        app.config
            .persist_cloud_relay_profile(Some(crate::config::PersistedCloudRelayProfile {
                user_id: "enrolled-person".into(),
                realm_id: "realm".into(),
                kernel_id: Some(app.config.daemon_id.clone()),
                ..Default::default()
            }))
            .unwrap();
        let config = app.config.clone();
        drop(app);
        let app = DaemonApp::bootstrap(config).unwrap();
        let adopted = app.sessions.get_session(session.id()).unwrap();
        assert_eq!(adopted.owner_user_id(), "enrolled-person");
        assert!(!adopted.has_member(DEFAULT_LOCAL_USER_ID));
        assert_eq!(
            adopted
                .members()
                .iter()
                .find(|m| m.user_id() == "collaborator")
                .unwrap()
                .collaboration_level(),
            crate::session::CollaborationLevel::Private
        );
        assert_eq!(
            app.agents.get_agent(agent.id()).unwrap().owner_user_id(),
            "enrolled-person"
        );
        assert_eq!(
            adopted
                .agent_triggers()
                .iter()
                .find(|t| t.id() == trigger.id())
                .unwrap()
                .created_by_user_id(),
            Some("enrolled-person")
        );
        assert_eq!(
            app.sessions
                .get_project(session.project_id())
                .unwrap()
                .owner_user_id(),
            "enrolled-person"
        );
        assert_eq!(
            app.sessions
                .get_session(foreign.id())
                .unwrap()
                .owner_user_id(),
            "other-person"
        );
        assert!(!adopted.has_member("other-person"));
        let config = app.config.clone();
        drop(app);
        let app = DaemonApp::bootstrap(config).unwrap();
        let restored = app.sessions.get_session(session.id()).unwrap();
        assert_eq!(restored.owner_user_id(), "enrolled-person");
        assert_eq!(restored.agent_triggers().len(), 1);
    }

    fn gated_admission(
        app: &DaemonApp,
        session_id: &str,
        workflow_id: &str,
        occurrence: &str,
    ) -> crate::durable_state::workflow_gate::Admission {
        let session = app.sessions.get_session(session_id).unwrap();
        let workflow = session
            .workflows()
            .iter()
            .find(|w| w.id() == workflow_id)
            .unwrap()
            .clone();
        let queue = session
            .workflow_prompt_queues()
            .iter()
            .find(|q| q.workflow_id() == workflow_id)
            .unwrap()
            .id()
            .to_string();
        let template =
            crate::session::WorkflowQueuedPrompt::new(crate::session::WorkflowQueuedPromptInput {
                id: format!("queued-{occurrence}"),
                queue_id: queue,
                workflow_id: workflow_id.into(),
                endpoint_id: "endpoint".into(),
                prompt: Some("gated".into()),
                publication_invocation: None,
                source: crate::session::WorkflowQueuedPromptSource::Manual,
                schedule_id: None,
            });
        crate::durable_state::workflow_gate::Admission::from_prompt(
            &session,
            &workflow,
            template,
            "binding".into(),
            chariox_app_runtime::workflow_gate::TriggerKind::Manual,
            occurrence.into(),
            crate::session::unix_epoch_ms() + 120_000,
            None,
            None,
            None,
        )
        .unwrap()
    }

    #[test]
    fn cloud_enrollment_reowns_gate_entries_and_admits_for_the_enrolled_owner() {
        use crate::durable_state::workflow_gate::{Operation, Outcome};
        use chariox_app_runtime::workflow_gate as gate;
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("enrollment-gate-owner");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path =
            Some(root.path().join("kernel/state.db").display().to_string());
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, _) = crate::app::KernelSessionService::new(&mut app)
            .create_session(root.session_request())
            .unwrap();
        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("gated".into()))
            .unwrap();
        let component = b"gate-component".to_vec();
        let definition = gate::Definition {
            abi: gate::ABI.into(),
            module_sha256: gate::sha256(&component),
            config: Default::default(),
            config_sha256: gate::sha256(b"{}"),
        };
        let mut gated = app.sessions.get_session(session.id()).unwrap();
        let w = gated.workflow_mut(workflow.id()).unwrap();
        w.add_endpoint(crate::session::WorkflowEndpointDefinition::new(
            "endpoint", None, "triage",
        ));
        w.set_gate(Some(definition.clone()));
        let gated = app.sessions.write().restore_session(gated);
        app.durable_state
            .persist_workflow_runtime_transition(&gated, "test_gate")
            .unwrap();
        app.durable_state
            .gate(Operation::Put {
                owner: DEFAULT_LOCAL_USER_ID.into(),
                digest: definition.module_sha256.clone(),
                component,
            })
            .unwrap();
        let accept = |app: &DaemonApp, occurrence: &str| match app.durable_state.gate(
            Operation::Accept(Box::new(gated_admission(
                app,
                session.id(),
                workflow.id(),
                occurrence,
            ))),
        ) {
            Ok(Outcome::Entry(entry)) => Ok(entry),
            Ok(_) => panic!("accept returns an entry"),
            Err(error) => Err(error.to_string()),
        };
        let first = accept(&app, "first").unwrap();
        accept(&app, "second").unwrap();
        app.config
            .persist_cloud_relay_profile(Some(crate::config::PersistedCloudRelayProfile {
                user_id: "enrolled-person".into(),
                realm_id: "realm".into(),
                kernel_id: Some(app.config.daemon_id.clone()),
                ..Default::default()
            }))
            .unwrap();
        let config = app.config.clone();
        drop(app);
        let app = DaemonApp::bootstrap(config).unwrap();
        let entries = |app: &DaemonApp, owner: &str| {
            app.durable_state
                .gate_entries(owner, session.id(), workflow.id(), None, 100)
                .unwrap()
                .0
                .len()
        };
        assert_eq!(entries(&app, "enrolled-person"), 2);
        assert_eq!(entries(&app, DEFAULT_LOCAL_USER_ID), 0);
        match app
            .durable_state
            .gate(Operation::Cancel {
                owner: "enrolled-person".into(),
                id: first.entry_id.clone(),
                reason: "owner".into(),
            })
            .unwrap()
        {
            Outcome::Entry(entry) => assert_eq!(
                entry.disposition,
                crate::durable_state::workflow_gate::Disposition::Cancelled
            ),
            _ => panic!("cancel returns the entry"),
        }
        accept(&app, "after-enrollment").unwrap();
        // The enrolled endpoint owner is durable, not only in this process.
        let config = app.config.clone();
        drop(app);
        let app = DaemonApp::bootstrap(config).unwrap();
        accept(&app, "after-restart").unwrap();
        assert_eq!(entries(&app, "enrolled-person"), 4);
    }

    #[test]
    fn app_owner_enrollment_moves_only_local_records_and_a_second_pass_changes_nothing() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("enrollment-app-records");
        let path = root.path().join("kernel/state.db");
        let store = crate::durable_state::DurableKernelStateStore::open(path.clone()).unwrap();
        crate::durable_state::app_state::fixture_inbox_installation(&store, DEFAULT_LOCAL_USER_ID);
        let owners = || {
            let db = rusqlite::Connection::open(&path).unwrap();
            let mut q = db
                .prepare("SELECT DISTINCT owner_id FROM app_installations ORDER BY 1")
                .unwrap();
            q.query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert_eq!(owners(), [DEFAULT_LOCAL_USER_ID]);
        store
            .enroll_owner(OwnerEnrollment::new(
                DEFAULT_LOCAL_USER_ID,
                "enrolled-person",
            ))
            .unwrap();
        assert_eq!(owners(), ["enrolled-person"]);
        store
            .enroll_owner(OwnerEnrollment::new(
                DEFAULT_LOCAL_USER_ID,
                "enrolled-person",
            ))
            .unwrap();
        assert_eq!(owners(), ["enrolled-person"]);
        store
            .enroll_owner(OwnerEnrollment::new("other-person", "third-person"))
            .unwrap();
        assert_eq!(owners(), ["enrolled-person"]);
    }

    /// Every owner-keyed table is either adopted by enrollment or named here
    /// with the reason it is not. A new owner-keyed table fails until classified.
    #[test]
    fn every_owner_keyed_table_is_classified_for_enrollment() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("enrollment-owner-tables");
        let path = root.path().join("kernel/state.db");
        let store = crate::durable_state::DurableKernelStateStore::open(path.clone()).unwrap();
        drop(store);
        let db = rusqlite::Connection::open(path).unwrap();
        let mut q = db
            .prepare("SELECT m.name FROM sqlite_master m JOIN pragma_table_info(m.name) c WHERE m.type='table' AND c.name='owner_id' ORDER BY m.name")
            .unwrap();
        let tables = q
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<std::collections::BTreeSet<_>, _>>()
            .unwrap();
        // Adopted with their Rooms by the gate step.
        const ADOPTED: &[&str] = &[
            "workflow_gate_entries",
            "workflow_gate_lanes",
            "workflow_gate_modules",
            "workflow_gate_state",
        ];
        // owner_id is the kernel (host daemon) id, which enrollment keeps.
        const KERNEL_KEYED: &[&str] = &[
            "durable_event_delivery_receipts",
            "durable_room_environments",
            "durable_room_setups",
            "durable_room_setup_storage_failures",
            "durable_state_metadata",
            "durable_state_owner_checkpoint_entities",
            "durable_state_owner_checkpoint_manifest",
            "durable_workflow_dispatch_intents",
            "durable_workflow_hot_entities",
            "durable_workflow_runs",
            "project_archive_ended_sessions",
            "retired_sessions",
        ];
        // Adopted by the notification step: sources, subscriptions, watchers,
        // grants and remote-install metadata follow their Rooms and Apps.
        const NOTIFICATION_ADOPTED: &[&str] = &[
            "notification_watchers",
            "workflow_notification_exit_sources",
            "workflow_notification_generations",
            "workflow_notification_grants",
            "workflow_notification_remote_installs",
            "workflow_notification_source_cache",
            "workflow_notification_source_fence",
        ];
        // Adopted by the owner view step: a revoked owner view stays revoked.
        const OWNER_VIEW_ADOPTED: &[&str] = &["owner_view_revocations"];
        // Adopted by the App step: an App stays with its Rooms.
        const APP_ADOPTED: &[&str] = crate::durable_state::owner_enrollment::APP_OWNER_TABLES;
        // Follow their projects.
        const RESOURCES_ADOPTED: &[&str] = &["created_resources"];
        let classified = ADOPTED
            .iter()
            .chain(KERNEL_KEYED)
            .chain(NOTIFICATION_ADOPTED)
            .chain(OWNER_VIEW_ADOPTED)
            .chain(APP_ADOPTED)
            .chain(RESOURCES_ADOPTED)
            .map(|t| t.to_string())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            tables.difference(&classified).collect::<Vec<_>>(),
            Vec::<&String>::new(),
            "classify each new owner_id table for Cloud enrollment"
        );
        assert_eq!(
            classified.difference(&tables).collect::<Vec<_>>(),
            Vec::<&String>::new(),
            "drop classifications for tables that no longer exist"
        );
    }

    #[test]
    fn cloud_enrollment_adopts_notification_sources_subscriptions_watchers_and_metadata() {
        use crate::durable_state::workflow_notifications::{
            watcher::{WatcherOperation, WatcherRecord},
            NotificationOperation, SourceAdmission,
        };
        use crate::local::{
            NotificationSourceKind, WatcherCoalesce, WatcherEventDeclaration, WatcherHealth,
            WatcherManifest, WatcherMode, WatcherScript, WatcherState, WorkflowNotificationSource,
            WorkflowNotificationSourceSummary, WorkflowNotificationSubscription,
            WorkflowNotificationTargetKind,
        };

        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("enrollment-notifications");
        let path = root.path().join("kernel/state.db");
        let store = crate::durable_state::DurableKernelStateStore::open(path.clone()).unwrap();

        let make_watcher = |watcher_id: &str, owner: &str| WatcherRecord {
            watcher_id: watcher_id.into(),
            owner_id: owner.into(),
            source_id: format!("watcher_{watcher_id}"),
            kernel_id: "kernel-1".into(),
            session_id: "room-1".into(),
            creator_agent_id: None,
            owner_activation: false,
            manifest: WatcherManifest {
                name: format!("watch-{watcher_id}"),
                sentence: "Watches status".into(),
                mode: WatcherMode::Poll { every_s: 60 },
                command: vec!["true".into()],
                events: vec![WatcherEventDeclaration {
                    name: "changed".into(),
                    keyed: false,
                }],
                coalesce: WatcherCoalesce::Every,
                debounce_s: 0,
            },
            script: WatcherScript {
                file_name: "watch.sh".into(),
                text: "#!/bin/sh\n".into(),
            },
            state: WatcherState::Draft,
            health: WatcherHealth::Ok,
            revision: 1,
            dry_run: None,
            cursor: None,
            reading: None,
            last_check_ms: None,
            last_ok_ms: None,
            active_since_ms: None,
            last_fired_ms: None,
            fired_count: 0,
            fired_window: Vec::new(),
            held: Vec::new(),
            held_release_ms: None,
            last_failure_output: None,
            created_ms: 1,
        };

        store
            .watcher_write(WatcherOperation::Create(Box::new(make_watcher(
                "w-local",
                DEFAULT_LOCAL_USER_ID,
            ))))
            .unwrap();
        store
            .watcher_write(WatcherOperation::Create(Box::new(make_watcher(
                "w-foreign",
                "other-person",
            ))))
            .unwrap();

        let local_sub = WorkflowNotificationSubscription {
            subscription_id: "sub-local".into(),
            source_id: "watcher_w-local".into(),
            owner_user_id: DEFAULT_LOCAL_USER_ID.into(),
            created_by_user_id: DEFAULT_LOCAL_USER_ID.into(),
            target_kernel_id: "kernel-1".into(),
            target_kind: WorkflowNotificationTargetKind::Agent,
            session_id: "room-1".into(),
            workflow_id: String::new(),
            publication_id: "trig-1".into(),
            endpoint_id: "agent-1".into(),
            queue_id: "agent-1".into(),
            source_available: true,
            source_kernel_id: "kernel-1".into(),
            agent_id: Some("agent-1".into()),
            trigger_id: Some("trig-1".into()),
        };
        let collab_sub = WorkflowNotificationSubscription {
            subscription_id: "sub-collab".into(),
            created_by_user_id: "collaborator".into(),
            publication_id: "trig-2".into(),
            trigger_id: Some("trig-2".into()),
            ..local_sub.clone()
        };
        store
            .notify(NotificationOperation::RemoteAttach {
                subscription: local_sub.clone(),
            })
            .unwrap();
        store
            .notify(NotificationOperation::RemoteAttach {
                subscription: collab_sub.clone(),
            })
            .unwrap();

        // Also seed a deterministic KernelPresence source + cached peer sources + remote install / grants / generations / fence.
        let presence = WorkflowNotificationSource {
            kind: NotificationSourceKind::KernelPresence,
            source_id: "kernel_presence_local_stable".into(),
            owner_user_id: DEFAULT_LOCAL_USER_ID.into(),
            kernel_id: "kernel-1".into(),
            session_id: "kernel_presence".into(),
            workflow_id: "kernel_presence".into(),
            exit_node_id: "event".into(),
            enabled: true,
            available: true,
            name: "kernel_presence".into(),
            exit_ordinal: 0,
            display_name: "Kernel presence".into(),
            options: Vec::new(),
        };
        store
            .notify(NotificationOperation::Register(SourceAdmission {
                source: presence.clone(),
                workflow_json: String::new(),
            }))
            .unwrap();
        store
            .notify(NotificationOperation::Cache {
                owner: DEFAULT_LOCAL_USER_ID.into(),
                kernel: "peer-kernel".into(),
                sources: vec![WorkflowNotificationSourceSummary {
                    kind: NotificationSourceKind::WorkflowExit,
                    source_id: "peer-src".into(),
                    kernel_id: "peer-kernel".into(),
                    session_id: "peer-room".into(),
                    workflow_id: "peer-wf".into(),
                    exit_node_id: "exit-1".into(),
                    exit_ordinal: 1,
                    name: "peer".into(),
                    display_name: "peer".into(),
                    available: true,
                    options: Vec::new(),
                }],
            })
            .unwrap();
        {
            let db = rusqlite::Connection::open(&path).unwrap();
            db.execute(
                "INSERT INTO workflow_notification_grants VALUES (?1,'sub-local','grant-1')",
                [DEFAULT_LOCAL_USER_ID],
            )
            .unwrap();
            db.execute(
                "INSERT INTO workflow_notification_generations VALUES (?1,'sub-local',3)",
                [DEFAULT_LOCAL_USER_ID],
            )
            .unwrap();
            db.execute(
                "INSERT INTO workflow_notification_source_fence VALUES (?1,'sub-local',2)",
                [DEFAULT_LOCAL_USER_ID],
            )
            .unwrap();
            let sub_json = serde_json::to_string(&local_sub).unwrap();
            db.execute(
                "INSERT INTO workflow_notification_remote_installs(owner_id,subscription_id,source_kernel_id,state,prior_json,desired_json,next_attempt_at_ms,attempts,generation,dirty,established)
                 VALUES (?1,'sub-local','peer-kernel','reconcile',?2,?2,0,0,1,0,1)",
                rusqlite::params![DEFAULT_LOCAL_USER_ID, sub_json],
            )
            .unwrap();
        }

        // The second pass must change nothing.
        store
            .enroll_owner(OwnerEnrollment::new(
                DEFAULT_LOCAL_USER_ID,
                "enrolled-person",
            ))
            .unwrap();
        store
            .enroll_owner(OwnerEnrollment::new(
                DEFAULT_LOCAL_USER_ID,
                "enrolled-person",
            ))
            .unwrap();

        let (local_sources, local_subs, _) =
            store.notification_inventory(DEFAULT_LOCAL_USER_ID).unwrap();
        assert!(local_sources.is_empty(), "{local_sources:?}");
        assert!(local_subs.is_empty(), "{local_subs:?}");

        let (sources, subs, _) = store.notification_inventory("enrolled-person").unwrap();
        assert_eq!(sources.len(), 2, "{sources:?}");
        assert!(sources.iter().all(|s| s.owner_user_id == "enrolled-person"));
        assert!(sources.iter().any(|s| s.source_id == "watcher_w-local"));
        assert!(sources
            .iter()
            .any(|s| s.source_id == "kernel_presence_local_stable"));

        let adopted_local = subs
            .iter()
            .find(|s| s.subscription_id == "sub-local")
            .unwrap();
        assert_eq!(adopted_local.owner_user_id, "enrolled-person");
        assert_eq!(adopted_local.created_by_user_id, "enrolled-person");
        let adopted_collab = subs
            .iter()
            .find(|s| s.subscription_id == "sub-collab")
            .unwrap();
        assert_eq!(adopted_collab.owner_user_id, "enrolled-person");
        assert_eq!(
            adopted_collab.created_by_user_id, "collaborator",
            "collaborator identity must stay unchanged on enrollment"
        );

        assert!(store
            .watchers(Some(DEFAULT_LOCAL_USER_ID))
            .unwrap()
            .is_empty());
        let enrolled_watchers = store.watchers(Some("enrolled-person")).unwrap();
        assert_eq!(enrolled_watchers.len(), 1);
        assert_eq!(enrolled_watchers[0].watcher_id, "w-local");
        assert_eq!(enrolled_watchers[0].owner_id, "enrolled-person");

        let foreign_watchers = store.watchers(Some("other-person")).unwrap();
        assert_eq!(foreign_watchers.len(), 1);
        assert_eq!(foreign_watchers[0].watcher_id, "w-foreign");

        assert_eq!(
            store
                .notification_cached_sources("enrolled-person")
                .unwrap()
                .len(),
            1
        );
        let db = rusqlite::Connection::open(&path).unwrap();
        let grant_owner: String = db
            .query_row(
                "SELECT owner_id FROM workflow_notification_grants WHERE subscription_id='sub-local'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(grant_owner, "enrolled-person");
        let gen_owner: String = db
            .query_row(
                "SELECT owner_id FROM workflow_notification_generations WHERE subscription_id='sub-local'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(gen_owner, "enrolled-person");
        let fence_owner: String = db
            .query_row(
                "SELECT owner_id FROM workflow_notification_source_fence WHERE subscription_id='sub-local'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fence_owner, "enrolled-person");
        let (ri_owner, ri_prior, ri_desired): (String, String, String) = db
            .query_row(
                "SELECT owner_id, prior_json, desired_json FROM workflow_notification_remote_installs WHERE subscription_id='sub-local'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(ri_owner, "enrolled-person");
        let ri_prior: WorkflowNotificationSubscription = serde_json::from_str(&ri_prior).unwrap();
        let ri_desired: WorkflowNotificationSubscription =
            serde_json::from_str(&ri_desired).unwrap();
        assert_eq!(ri_prior.owner_user_id, "enrolled-person");
        assert_eq!(ri_desired.owner_user_id, "enrolled-person");
    }

    const PERSON: &str = "enrolled-person";

    fn give_goal(app: &DaemonApp, owner: &str, room: &str, agent: &str, task: &str) {
        let now = crate::session::unix_epoch_ms();
        for operation in [
            TaskOperation::Begin {
                owner: owner.into(),
                room: room.into(),
                agent: agent.into(),
                prompt: task.into(),
                run: None,
                now,
            },
            TaskOperation::StartGoal {
                task: task.into(),
                owner: owner.into(),
                objective: "finish the drill".into(),
                minutes: 10,
                now,
            },
        ] {
            app.durable_state.agent_lifecycle(operation).unwrap();
        }
    }

    fn task(app: &DaemonApp, room: &str) -> AgentTaskExecution {
        app.durable_state
            .agent_tasks(Some(room), None)
            .unwrap()
            .remove(0)
    }

    fn edit(app: &DaemonApp, room: &str, owner: &str) -> Result<Outcome, DaemonError> {
        let task = task(app, room);
        app.durable_state
            .agent_lifecycle(TaskOperation::ControlGoal {
                task: task.task_id,
                owner: owner.into(),
                revision: task.revision,
                action: "edit".into(),
                value: Some("finish it twice".into()),
                now: crate::session::unix_epoch_ms(),
            })
    }

    #[test]
    fn row_2006_goals_from_before_the_sign_in_obey_the_signed_in_owner() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("enrollment-goal-owner");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path =
            Some(root.path().join("kernel/state.db").display().to_string());
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let mut room = |owner: &str| {
            let root = crate::test_support::TestWorktree::new("enrollment-goal-room");
            let (room, agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(root.session_request().with_owner_user_id(owner))
                .unwrap();
            (room.id().to_string(), agent.id().to_string(), root)
        };
        let (own, other) = (room(DEFAULT_LOCAL_USER_ID), room("other-person"));
        give_goal(&app, DEFAULT_LOCAL_USER_ID, &own.0, &own.1, "own-goal");
        give_goal(&app, "other-person", &other.0, &other.1, "other-goal");
        app.save_durable_state_snapshot().unwrap();
        app.persist_cloud_relay_profile(Some(crate::config::PersistedCloudRelayProfile {
            user_id: PERSON.into(),
            realm_id: "realm".into(),
            kernel_id: Some(app.config.daemon_id.clone()),
            ..Default::default()
        }))
        .unwrap();

        let enrolled = task(&app, &own.0);
        assert_eq!(enrolled.owner_user_id, PERSON);
        assert_eq!(enrolled.goal.unwrap().owner_user_id, PERSON);
        edit(&app, &own.0, DEFAULT_LOCAL_USER_ID).unwrap_err();
        edit(&app, &own.0, PERSON).unwrap();
        assert_eq!(task(&app, &other.0).owner_user_id, "other-person");

        // Signed in with an earlier kernel: the Room has its owner, its goal does not.
        app.durable_state
            .enroll_task_owner(vec![own.0.clone()], PERSON, DEFAULT_LOCAL_USER_ID)
            .unwrap();
        assert_eq!(task(&app, &own.0).owner_user_id, DEFAULT_LOCAL_USER_ID);
        let config = app.config.clone();
        drop(app);
        let app = DaemonApp::bootstrap(config).unwrap();
        edit(&app, &own.0, PERSON).unwrap();
        assert_eq!(task(&app, &other.0).owner_user_id, "other-person");

        // Joined with that account (row 1900): its goals come along with its Rooms.
        let joined = app.change_owners(&["other-person".into()], PERSON, None);
        assert!(joined.unwrap().is_none());
        assert_eq!(task(&app, &other.0).owner_user_id, PERSON);
        edit(&app, &other.0, PERSON).unwrap();
    }
}
