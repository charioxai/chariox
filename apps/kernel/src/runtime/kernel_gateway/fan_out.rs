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

enum Planned {
    Here,
    There {
        label: String,
        route: String,
        kernel_id: Option<String>,
    },
}

impl FanOut<'_> {
    /// One entry per target, in the order the targets were named (this kernel first for `all`).
    /// `here` is how the request runs on this kernel; without it this kernel is not a target.
    pub(crate) async fn run(
        &self,
        target: &KernelSet,
        here: Option<RunHere<'_>>,
    ) -> Result<Vec<GatewayFanOutEntry>, GatewayError> {
        let gateway = self.router.kernel_gateway();
        let own_name = gateway.own_name();
        let own_id = self.router.local_daemon_id();
        let mut planned = Vec::new();
        match target {
            KernelSet::All => {
                if here.is_some() {
                    planned.push(Planned::Here);
                }
                for kernel in gateway.kernels().await? {
                    planned.push(Planned::There {
                        label: kernel.name,
                        route: kernel.kernel_id.clone(),
                        kernel_id: Some(kernel.kernel_id),
                    });
                }
            }
            KernelSet::Named(names) => {
                for name in names {
                    let this_kernel = here.is_some() && (*name == own_id || *name == own_name);
                    planned.push(if this_kernel {
                        Planned::Here
                    } else {
                        Planned::There {
                            label: name.clone(),
                            route: name.clone(),
                            kernel_id: None,
                        }
                    });
                }
            }
        }
        let mut here = here;
        let runs = planned.into_iter().map(|planned| {
            let here = if matches!(planned, Planned::Here) {
                here.take()
            } else {
                None
            };
            async {
                match planned {
                    Planned::Here => GatewayFanOutEntry {
                        kernel: own_name.clone(),
                        kernel_id: Some(own_id.clone()),
                        outcome: outcome_of(match here {
                            Some(run) => run.await,
                            None => unreachable!("this kernel is planned only with a way to run"),
                        }),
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
                            kernel_id,
                            outcome: outcome_of(answered),
                        }
                    }
                }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::KernelTarget;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    fn router() -> CommandRouter {
        let app = crate::test_support::bootstrap_authenticated_app(
            crate::config::DaemonConfig::for_tests(),
        )
        .unwrap();
        CommandRouter::with_interactive_capacity_from_app(Arc::new(Mutex::new(app)), 32)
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
            GatewayFanOutOutcome::Failed { error } if error.code == "kernel_access_ended"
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
