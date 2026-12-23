//! OpenCode health probing and retry policy.

use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::error::DaemonError;

use super::OpenCodeClient;

#[derive(Debug, Deserialize)]
struct OpenCodeHealth {
    healthy: bool,
    #[serde(default)]
    version: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OpenCodeInfo {
    version: String,
}

impl OpenCodeClient {
    pub fn wait_until_healthy(&self, timeout: Duration) -> Result<(), DaemonError> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.health() {
                Ok(()) => return Ok(()),
                Err(error) if Instant::now() < deadline => {
                    let _ = error;
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// MP-08 / MP-10 / MP-11: /global/health identifies the running official server.
    pub(crate) fn native_skill_server_version(&self) -> Result<String, DaemonError> {
        let health = self.read_health()?;
        health
            .version
            .filter(|value| {
                health.healthy
                    && !value.trim().is_empty()
                    && value.len() <= 128
                    && !value.chars().any(char::is_control)
            })
            .ok_or_else(|| {
                self.protocol_error(
                    "opencode_skill_inventory_version",
                    "server did not report a valid version identity".into(),
                )
            })
    }
    pub fn check_health(&self) -> Result<(), DaemonError> {
        self.health()
    }

    fn health(&self) -> Result<(), DaemonError> {
        if self.read_health()?.healthy {
            Ok(())
        } else {
            Err(self.protocol_error("health", "provider reported unhealthy".to_string()))
        }
    }

    /// Version 1 reports its health as JSON. Version 2 answers that path with
    /// its web page and reports itself at `/api/info`, which version 1 leaves
    /// unanswered; so the older path is asked first.
    fn read_health(&self) -> Result<OpenCodeHealth, DaemonError> {
        let (status, body) = self.send_request("GET", "/global/health", None)?;
        let version_1 = serde_json::from_slice::<OpenCodeHealth>(&body);
        let web_page = status < 400 && version_1.is_err() && body.trim_ascii().starts_with(b"<");
        let health = if web_page {
            self.send_json_request::<OpenCodeInfo>("GET", "/api/info", None)
                .map(|info| OpenCodeHealth {
                    healthy: true,
                    version: Some(info.version),
                })
        } else if status >= 400 {
            Err(self.protocol_error("health", format!("OpenCode returned HTTP {status}")))
        } else {
            version_1.map_err(|error| self.protocol_error("health", error.to_string()))
        };
        crate::provider::opencode::server_access::note_version_2(
            &self.base_url,
            web_page && health.is_ok(),
        );
        health
    }
}
