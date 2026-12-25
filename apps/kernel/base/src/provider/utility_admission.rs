//! MP-08 / MP-10 / MP-11: kernel-owned input protection at utility submission.
use crate::error::DaemonError;
use std::sync::Arc;

type AdmissionCheck = dyn Fn() -> Result<Box<dyn Send>, DaemonError> + Send + Sync;

#[derive(Clone)]
pub struct ProviderUtilityAdmission(Arc<AdmissionCheck>);

impl ProviderUtilityAdmission {
    pub fn new(
        check: impl Fn() -> Result<Box<dyn Send>, DaemonError> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(check))
    }
    pub fn acquire(&self) -> Result<Box<dyn Send>, DaemonError> {
        (self.0)()
    }
}
