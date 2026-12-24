use crate::provider::run_actor::RunStop;
use crate::provider::RuntimeProviderRun;

/// Runs marked ended whose programs were told to stop. `finish` waits for the programs, so a
/// shared service is released before it.
#[must_use = "the programs are only stopped for sure once `finish` returned"]
pub(crate) struct EndingRuns<T> {
    pub(super) outcome: T,
    pub(super) stops: Vec<RunStop>,
}

impl<T> EndingRuns<T> {
    pub(crate) fn finish(self) -> T {
        for stop in self.stops {
            let run_id = stop.provider_run_id().to_string();
            stop.wait();
            crate::provider::mcp_proxy::shutdown_provider_mcp_proxy_run(&run_id);
        }
        self.outcome
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProviderRunLivenessReconciliation {
    AlreadyEnded(RuntimeProviderRun),
    ExternalEndpoint(RuntimeProviderRun),
    StillRunning(RuntimeProviderRun),
    NewlyEnded(RuntimeProviderRun),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderRunEndedOutcome {
    pub(super) run: RuntimeProviderRun,
}

impl ProviderRunEndedOutcome {
    pub(crate) fn run(&self) -> &RuntimeProviderRun {
        &self.run
    }

    pub(crate) fn into_run(self) -> RuntimeProviderRun {
        self.run
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderSessionRunsTerminatedOutcome {
    pub(super) runs: Vec<ProviderRunEndedOutcome>,
}

impl ProviderSessionRunsTerminatedOutcome {
    pub(crate) fn runs(&self) -> &[ProviderRunEndedOutcome] {
        &self.runs
    }

    pub(crate) fn into_runs(self) -> Vec<ProviderRunEndedOutcome> {
        self.runs
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderRunStartedOutcome {
    pub(super) run: RuntimeProviderRun,
}

impl ProviderRunStartedOutcome {
    pub(crate) fn run(&self) -> &RuntimeProviderRun {
        &self.run
    }

    pub(crate) fn into_run(self) -> RuntimeProviderRun {
        self.run
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[doc(hidden)]
pub struct ProviderRunParkedOutcome {
    pub(super) run: RuntimeProviderRun,
}

impl ProviderRunParkedOutcome {
    pub(crate) fn run(&self) -> &RuntimeProviderRun {
        &self.run
    }

    pub(crate) fn into_run(self) -> RuntimeProviderRun {
        self.run
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[doc(hidden)]
pub struct ProviderRunResumedOutcome {
    pub(super) run: RuntimeProviderRun,
}

impl ProviderRunResumedOutcome {
    pub(crate) fn run(&self) -> &RuntimeProviderRun {
        &self.run
    }

    pub(crate) fn into_run(self) -> RuntimeProviderRun {
        self.run
    }
}
