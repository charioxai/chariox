//! One request to several kernels of the owner. Every target goes through the same gateway
//! forward a single `--kernel` uses; nothing runs between the kernels, so none depends on another.
use std::future::Future;
use std::pin::Pin;

use futures_util::future::join_all;
use serde_json::Value;

use super::{forward_audited, GatewayError, Origin};
use crate::local::{
    GatewayFanOutEntry, GatewayFanOutFailure, GatewayFanOutOutcome, KernelSet, LocalDaemonRequest,
    NOT_APPLICABLE_CODE,
};
use crate::runtime::router::CommandRouter;

/// Runs the request on this kernel, for the callers that may.
pub(crate) type RunHere<'a> =
    Pin<Box<dyn Future<Output = Result<Value, GatewayError>> + Send + 'a>>;

pub(crate) struct FanOut<'a> {
    pub(crate) router: &'a CommandRouter,
    pub(crate) origin: &'a Origin,
    pub(crate) follow_origin: &'a Origin,
    pub(crate) command_id: &'a str,
    pub(crate) request: &'a LocalDaemonRequest,
}

enum Planned<'a> {
    Here(RunHere<'a>),
    There {
        label: String,
        route: String,
        kernel_id: String,
    },
    /// The name does not name one kernel: its own answer, as a single `--kernel` gets it.
    Refused {
        label: String,
        failure: GatewayError,
    },
}

impl FanOut<'_> {
    /// One entry per kernel, in the order the targets were named (this kernel first for `all`).
    /// `here` is how the request runs on this kernel; without it this kernel is not a target.
    /// A kernel named twice, by id and by name or by two names, is one entry and runs the
    /// request once.
    pub(crate) async fn run(
        &self,
        target: &KernelSet,
        here: Option<RunHere<'_>>,
    ) -> Result<Vec<GatewayFanOutEntry>, GatewayError> {
        let gateway = self.router.kernel_gateway();
        let (own_name, own_id) = (gateway.own_name(), self.router.local_daemon_id());
        let (own_name, own_id) = (&own_name, &own_id);
        let mut here = here;
        let mut planned = Vec::new();
        let mut planned_ids = std::collections::BTreeSet::new();
        match target {
            KernelSet::All => {
                planned.extend(here.take().map(Planned::Here));
                planned_ids.insert(own_id.clone());
                for kernel in gateway.kernels().await? {
                    if planned_ids.insert(kernel.kernel_id.clone()) {
                        planned.push(Planned::There {
                            label: kernel.name,
                            route: kernel.kernel_id.clone(),
                            kernel_id: kernel.kernel_id,
                        });
                    }
                }
            }
            KernelSet::Named(names) => {
                // The gateway's own rules decide which kernel a name means, as for a single
                // `--kernel`; only a name it does not know and that is this computer's name,
                // or this kernel's id, is this kernel.
                let resolved = join_all(names.iter().map(|name| async move {
                    if name == own_id {
                        return Ok(own_id.clone());
                    }
                    match gateway.resolve_kernel(name).await {
                        Ok(kernel_id) => Ok(kernel_id),
                        Err(GatewayError::Unknown { .. }) if name == own_name => Ok(own_id.clone()),
                        Err(failure) => Err(failure),
                    }
                }))
                .await;
                for (name, resolved) in names.iter().zip(resolved) {
                    match resolved {
                        Ok(kernel_id) if kernel_id == *own_id => {
                            if let Some(run) = here.take() {
                                planned_ids.insert(kernel_id);
                                planned.push(Planned::Here(run));
                            } else if !planned_ids.contains(&kernel_id) {
                                planned.push(Planned::Refused {
                                    label: name.clone(),
                                    failure: GatewayError::Unknown { name: name.clone() },
                                });
                            }
                        }
                        Ok(kernel_id) => {
                            if planned_ids.insert(kernel_id.clone()) {
                                planned.push(Planned::There {
                                    label: name.clone(),
                                    route: kernel_id.clone(),
                                    kernel_id,
                                });
                            }
                        }
                        Err(failure) => planned.push(Planned::Refused {
                            label: name.clone(),
                            failure,
                        }),
                    }
                }
            }
        }
        let runs = planned.into_iter().map(|planned| async move {
            match planned {
                Planned::Here(run) => GatewayFanOutEntry {
                    kernel: own_name.clone(),
                    kernel_id: Some(own_id.clone()),
                    outcome: outcome_of(run.await),
                },
                Planned::There {
                    label,
                    route,
                    kernel_id,
                } => {
                    // The target keys its receipt by command id, so a retry of the whole
                    // fan-out reaches each kernel with the id it already knows.
                    let command_id = format!("{}:{route}", self.command_id);
                    let answered = forward_audited(
                        self.router,
                        self.origin,
                        self.follow_origin,
                        &command_id,
                        &route,
                        self.request,
                    )
                    .await;
                    GatewayFanOutEntry {
                        kernel: label,
                        kernel_id: Some(kernel_id),
                        outcome: outcome_of(answered),
                    }
                }
                Planned::Refused { label, failure } => GatewayFanOutEntry {
                    kernel: label,
                    kernel_id: None,
                    outcome: outcome_of(Err(failure)),
                },
            }
        });
        Ok(join_all(runs).await)
    }
}

/// A kernel that has no such request or setting is skipped, whatever the reason it has none
/// (an older kernel that never heard of the request, a server without a modem); every other
/// refusal keeps its own code.
fn outcome_of(answered: Result<Value, GatewayError>) -> GatewayFanOutOutcome {
    match answered {
        Ok(response) => GatewayFanOutOutcome::Answered { response },
        Err(failure) if not_applicable(&failure) => GatewayFanOutOutcome::NotApplicable {
            reason: failure.message(),
        },
        Err(failure) => {
            let error = failure.transport_error();
            GatewayFanOutOutcome::Failed {
                error: GatewayFanOutFailure {
                    code: error.code,
                    message: error.message,
                    retryable: error.retryable,
                },
            }
        }
    }
}

fn not_applicable(failure: &GatewayError) -> bool {
    match failure {
        GatewayError::Remote { code, message, .. } => {
            code == NOT_APPLICABLE_CODE
                || (code == "invalid_request"
                    && message
                        .contains(crate::transport::request_decode_error::UNKNOWN_REQUEST_TYPE))
        }
        _ => false,
    }
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::KernelTarget;
    use chariox_relay::protocol::RelayKernelPresence;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    fn router() -> CommandRouter {
        let app = crate::test_support::bootstrap_authenticated_app(
            crate::config::DaemonConfig::for_tests(),
        )
        .unwrap();
        CommandRouter::with_interactive_capacity_from_app(Arc::new(Mutex::new(app)), 32)
    }

    fn presence(kernel_id: &str, relay_alias: &str, machine_alias: &str) -> RelayKernelPresence {
        RelayKernelPresence {
            kernel_id: kernel_id.into(),
            machine_id: "machine-pc".into(),
            machine_alias: Some(machine_alias.into()),
            relay_alias: Some(relay_alias.into()),
            kernel_alias: None,
            available_providers: Vec::new(),
            provider_accounts: Vec::new(),
            capabilities: Vec::new(),
            accepting_remote_leases: false,
            leased_agent_count: 0,
            local_session_count: 0,
            public_key: format!("key-{kernel_id}"),
            kernel_started_at_ms: None,
            local_protocol: None,
        }
    }

    /// This kernel is `daemon-test`, the second kernel `pc-2` of the computer `pc`; the relay
    /// lists the first kernel, `kernel-pc`, as `pc`.
    fn second_kernel_of_pc() -> CommandRouter {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.machine_name_for_tests = Some("pc".into());
        let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
        app.remote_relay_inventory_projection_store().update(
            crate::local::RemoteMachineInventory::default(),
            vec![presence("kernel-pc", "pc", "pc")],
        );
        CommandRouter::with_interactive_capacity_from_app(Arc::new(Mutex::new(app)), 32)
    }

    fn counted_here(runs: &Arc<std::sync::atomic::AtomicU32>) -> Option<RunHere<'static>> {
        let runs = Arc::clone(runs);
        Some(Box::pin(async move {
            runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(serde_json::json!({"ran": "here"}))
        }))
    }

    // `pc` names the first kernel of the computer for the gateway, whoever asks: the second
    // kernel does not run a request meant for `pc` because it shares the computer's name.
    #[tokio::test]
    async fn a_computer_name_means_the_kernel_the_gateway_resolves_not_the_asking_kernel() {
        let router = second_kernel_of_pc();
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let results = run_on(
            &router,
            KernelSet::Named(vec!["pc".into()]),
            counted_here(&runs),
        )
        .await;
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].kernel_id.as_deref(), Some("kernel-pc"));
        assert!(matches!(
            &results[0].outcome,
            GatewayFanOutOutcome::Failed { error } if error.code == "kernel_access_ended"
        ));
    }

    // This kernel named by its id and by its computer's name is one kernel: it runs the request
    // once, and the answer has one entry.
    #[tokio::test]
    async fn a_kernel_named_twice_runs_the_request_once() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.machine_name_for_tests = Some("solo".into());
        let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
        let router =
            CommandRouter::with_interactive_capacity_from_app(Arc::new(Mutex::new(app)), 32);
        let own_id = router.local_daemon_id();
        for names in [
            vec![own_id.clone(), "solo".to_string()],
            vec!["solo".to_string(), own_id.clone()],
            vec![own_id.clone(), own_id.clone()],
        ] {
            let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
            let results = run_on(&router, KernelSet::Named(names), counted_here(&runs)).await;
            assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
            assert_eq!(results.len(), 1);
            assert!(matches!(
                results[0].outcome,
                GatewayFanOutOutcome::Answered { .. }
            ));
        }
    }

    // The first kernel named by its id and by `pc` is one target too.
    #[tokio::test]
    async fn a_remote_kernel_named_by_id_and_by_name_gets_one_request() {
        let router = second_kernel_of_pc();
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let results = run_on(
            &router,
            KernelSet::Named(vec!["kernel-pc".into(), "pc".into()]),
            counted_here(&runs),
        )
        .await;
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(results.len(), 1, "{results:?}");
    }

    fn here_answers(result: Result<Value, GatewayError>) -> Option<RunHere<'static>> {
        Some(Box::pin(async move { result }))
    }

    fn refused_here(code: &str, message: &str) -> Result<Value, GatewayError> {
        Err(GatewayError::Remote {
            name: "this kernel".into(),
            code: code.into(),
            message: message.into(),
            retryable: false,
        })
    }

    async fn run_on(
        router: &CommandRouter,
        target: KernelSet,
        here: Option<RunHere<'static>>,
    ) -> Vec<GatewayFanOutEntry> {
        let origin = Origin {
            grant_id: "ended-grant".into(),
            harness: "claude".into(),
            background_work: None,
        };
        let request = LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest);
        FanOut {
            router,
            origin: &origin,
            follow_origin: &origin,
            command_id: "cmd-1",
            request: &request,
        }
        .run(&target, here)
        .await
        .unwrap()
    }

    // A setting this kernel does not have is skipped, and the kernel that was named but cannot be
    // reached keeps its own error: the answer lists both, nothing is an error of the whole call.
    #[tokio::test]
    async fn a_kernel_without_the_setting_is_skipped_and_an_unreachable_one_keeps_its_error() {
        let router = router();
        let own = router.kernel_gateway().own_name();
        let results = run_on(
            &router,
            KernelSet::Named(vec![own.clone(), "b3".into()]),
            here_answers(refused_here(
                NOT_APPLICABLE_CODE,
                "this computer has no modem",
            )),
        )
        .await;
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].kernel, own);
        assert_eq!(
            results[0].outcome,
            GatewayFanOutOutcome::NotApplicable {
                reason: "this computer has no modem".into()
            }
        );
        assert_eq!(results[1].kernel, "b3");
        assert!(matches!(
            &results[1].outcome,
            GatewayFanOutOutcome::Failed { error } if error.code == "kernel_unknown"
        ));
    }

    // A kernel older than the request does not know its name: skipped like any kernel without it.
    #[tokio::test]
    async fn a_kernel_that_does_not_know_the_request_is_not_applicable() {
        let router = router();
        let own = router.kernel_gateway().own_name();
        let results = run_on(
            &router,
            KernelSet::Named(vec![own]),
            here_answers(refused_here(
                "invalid_request",
                "invalid request: unknown request type `SetMachineName`. update the kernel",
            )),
        )
        .await;
        assert!(matches!(
            results[0].outcome,
            GatewayFanOutOutcome::NotApplicable { .. }
        ));
    }

    #[tokio::test]
    async fn the_kernel_that_answers_is_an_entry_with_its_response() {
        let router = router();
        let results = run_on(
            &router,
            KernelSet::All,
            here_answers(Ok(serde_json::json!({"MachineNameSet": {}}))),
        )
        .await;
        assert_eq!(
            results.len(),
            1,
            "a kernel with no relay has no other kernels"
        );
        assert_eq!(
            results[0].outcome,
            GatewayFanOutOutcome::Answered {
                response: serde_json::json!({"MachineNameSet": {}})
            }
        );
        assert_eq!(
            results[0].kernel_id.as_deref(),
            Some(router.local_daemon_id().as_str())
        );
    }

    #[test]
    fn a_remote_refusal_that_is_not_about_missing_support_stays_a_failure() {
        for code in [
            "kernel_offline",
            "kernel_access_human_only",
            "invalid_request",
        ] {
            let failure = GatewayError::Remote {
                name: "b3".into(),
                code: code.into(),
                message: "refused".into(),
                retryable: false,
            };
            assert!(
                !not_applicable(&failure),
                "{code} without an unknown request type is a real refusal"
            );
        }
    }

    #[test]
    fn the_wire_shapes_of_a_kernel_target_and_its_entries() {
        let parsed = |value: serde_json::Value| serde_json::from_value::<KernelTarget>(value);
        assert_eq!(
            parsed(serde_json::json!("b3")).unwrap(),
            KernelTarget::One("b3".into())
        );
        assert_eq!(
            parsed(serde_json::json!("all")).unwrap(),
            KernelTarget::Several(KernelSet::All)
        );
        assert_eq!(
            parsed(serde_json::json!([" b3 ", "mac", "b3"])).unwrap(),
            KernelTarget::Several(KernelSet::Named(vec!["b3".into(), "mac".into()]))
        );
        for bad in [
            serde_json::json!([]),
            serde_json::json!(["all", "b3"]),
            serde_json::json!([""]),
        ] {
            assert!(parsed(bad).is_err());
        }
        let entry = GatewayFanOutEntry {
            kernel: "b3".into(),
            kernel_id: None,
            outcome: GatewayFanOutOutcome::NotApplicable {
                reason: "no modem".into(),
            },
        };
        assert_eq!(
            serde_json::to_value(&entry).unwrap(),
            serde_json::json!({"kernel": "b3", "outcome": "not_applicable", "reason": "no modem"})
        );
    }
}
