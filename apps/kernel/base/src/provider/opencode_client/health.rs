// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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
        self.wait_until_healthy_until(timeout, || false)
    }

    pub fn wait_until_healthy_until(
        &self,
        timeout: Duration,
        mut should_stop: impl FnMut() -> bool,
    ) -> Result<(), DaemonError> {
        let deadline = Instant::now() + timeout;
        loop {
            if should_stop() {
                return Err(self.protocol_error(
                    "health",
                    "provider run stopped while waiting for OpenCode health".to_string(),
                ));
            }
            match self.check_health() {
                Ok(()) => return Ok(()),
                Err(error) if Instant::now() < deadline => {
                    let _ = error;
                    let step_deadline = (Instant::now() + Duration::from_millis(100)).min(deadline);
                    while Instant::now() < step_deadline {
                        if should_stop() {
                            return Err(self.protocol_error(
                                "health",
                                "provider run stopped while waiting for OpenCode health"
                                    .to_string(),
                            ));
                        }
                        let remaining = step_deadline.saturating_duration_since(Instant::now());
                        std::thread::sleep(remaining.min(Duration::from_millis(25)));
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// MP-08 / MP-10 / MP-11: `/api/info` identifies the running official server.
    pub fn native_skill_server_version(&self) -> Result<String, DaemonError> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[test]
    fn row_419_wait_until_healthy_stops_promptly_when_cancelled() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let client = OpenCodeClient::new("opencode-row-419", format!("http://{addr}")).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let trigger = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            trigger.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let result = client
            .wait_until_healthy_until(Duration::from_secs(30), || stop.load(Ordering::Acquire));
        handle.join().unwrap();
        assert!(
            result.is_err(),
            "cancelled startup wait must return an error"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "cancelled OpenCode health wait must not block for 30 s (elapsed: {:?})",
            started.elapsed()
        );
    }
}
