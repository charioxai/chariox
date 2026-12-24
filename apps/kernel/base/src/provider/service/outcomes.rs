use crate::provider::RuntimeProviderRun;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderRunLivenessReconciliation {
    AlreadyEnded(RuntimeProviderRun),
    ExternalEndpoint(RuntimeProviderRun),
    StillRunning(RuntimeProviderRun),
    NewlyEnded(RuntimeProviderRun),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRunEndedOutcome {
    pub run: RuntimeProviderRun,
}

impl ProviderRunEndedOutcome {
    pub fn run(&self) -> &RuntimeProviderRun {
        &self.run
    }

    pub fn into_run(self) -> RuntimeProviderRun {
        self.run
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSessionRunsTerminatedOutcome {
    pub runs: Vec<ProviderRunEndedOutcome>,
}

impl ProviderSessionRunsTerminatedOutcome {
    pub fn runs(&self) -> &[ProviderRunEndedOutcome] {
        &self.runs
    }

    pub fn into_runs(self) -> Vec<ProviderRunEndedOutcome> {
        self.runs
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRunStartedOutcome {
    pub run: RuntimeProviderRun,
}

impl ProviderRunStartedOutcome {
    pub fn run(&self) -> &RuntimeProviderRun {
        &self.run
    }

    pub fn into_run(self) -> RuntimeProviderRun {
        self.run
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[doc(hidden)]
pub struct ProviderRunParkedOutcome {
    pub run: RuntimeProviderRun,
}

impl ProviderRunParkedOutcome {
    pub fn run(&self) -> &RuntimeProviderRun {
        &self.run
    }

    pub fn into_run(self) -> RuntimeProviderRun {
        self.run
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[doc(hidden)]
pub struct ProviderRunResumedOutcome {
    pub run: RuntimeProviderRun,
}

impl ProviderRunResumedOutcome {
    pub fn run(&self) -> &RuntimeProviderRun {
        &self.run
    }

    pub fn into_run(self) -> RuntimeProviderRun {
        self.run
    }
}
