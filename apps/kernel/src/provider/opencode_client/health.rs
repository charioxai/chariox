//! OpenCode health probing and retry policy.

use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::error::DaemonError;

use super::OpenCodeClient;

#[derive(Debug, Deserialize)]
struct OpenCodeInfo {
    version: String,
}

impl OpenCodeClient {
    pub fn wait_until_healthy(&self, timeout: Duration) -> Result<(), DaemonError> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.check_health() {
                Ok(()) => return Ok(()),
                Err(error) if Instant::now() < deadline => {
                    let _ = error;
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// MP-08 / MP-10 / MP-11: `/api/info` identifies the running official server.
    pub(crate) fn native_skill_server_version(&self) -> Result<String, DaemonError> {
        let version = self.info()?.version;
        if version.trim().is_empty() || version.len() > 128 || version.chars().any(char::is_control)
        {
            return Err(self.protocol_error(
                "opencode_skill_inventory_version",
                "server did not report a valid version identity".into(),
            ));
        }
        Ok(version)
    }

    pub fn check_health(&self) -> Result<(), DaemonError> {
        self.info().map(|_| ())
    }

    fn info(&self) -> Result<OpenCodeInfo, DaemonError> {
        self.send_json_request("GET", "/api/info", None)
    }
}
