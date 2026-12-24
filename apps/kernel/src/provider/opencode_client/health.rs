//! OpenCode health probing and retry policy.

use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::error::DaemonError;

use super::OpenCodeClient;

/// 200 s were measured on a fast machine.
const INSTALL_LIMIT: Duration = Duration::from_secs(15 * 60);
const INSTALL_STARTS_WITHIN: Duration = Duration::from_secs(20);
const TOOLS_LOAD_WITHIN: Duration = Duration::from_secs(30);

#[derive(Debug, Deserialize)]
struct OpenCodeHealth {
    healthy: bool,
    #[serde(default)]
    version: Option<String>,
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

    /// Lets OpenCode end the install it runs inside the server, which answers nothing meanwhile.
    /// Returns once the package is there, or once OpenCode has stopped installing without it.
    pub(crate) fn wait_for_install(
        &self,
        pending: impl Fn() -> bool,
        running: impl Fn() -> bool,
    ) -> Result<(), DaemonError> {
        // Reading its settings makes OpenCode begin. The answer may only come after the install.
        self.ask_without_answer("/config", Duration::from_secs(5));
        let began = Instant::now();
        let mut last_running = began;
        while pending() {
            if running() {
                last_running = Instant::now();
            } else if last_running.elapsed() > INSTALL_STARTS_WITHIN {
                return Ok(());
            }
            if began.elapsed() > INSTALL_LIMIT {
                return Err(self.protocol_error(
                    "opencode_install",
                    "OpenCode did not finish installing what your own tools and plugins need"
                        .into(),
                ));
            }
            self.check_listening()?;
            std::thread::sleep(Duration::from_secs(1));
        }
        Ok(())
    }

    /// OpenCode answers this question by loading the person's own tools, as it does for a message.
    /// It works without a plugin that does not load, but not without a tool.
    pub(crate) fn tools_fail_to_load(&self) -> bool {
        matches!(
            self.send_request_once("GET", "/experimental/tool/ids", None, TOOLS_LOAD_WITHIN),
            Ok((500, _))
        )
    }

    /// MP-08 / MP-10 / MP-11: /global/health identifies the running official server.
    pub(crate) fn native_skill_server_version(&self) -> Result<String, DaemonError> {
        let health: OpenCodeHealth = self.send_json_request("GET", "/global/health", None)?;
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
        let health: OpenCodeHealth = self.send_json_request("GET", "/global/health", None)?;
        if health.healthy {
            Ok(())
        } else {
            Err(self.protocol_error("health", "provider reported unhealthy".to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::net::TcpListener;

    #[test]
    fn the_start_waits_for_a_silent_install_and_ends_with_a_server_that_is_gone() {
        // It accepts connections and answers nothing, as while OpenCode installs.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let client = OpenCodeClient::new("provider-run-test", format!("http://{address}")).unwrap();

        let looked = Cell::new(0);
        client
            .wait_for_install(
                || {
                    looked.set(looked.get() + 1);
                    looked.get() < 4
                },
                || true,
            )
            .unwrap();
        assert_eq!(looked.get(), 4);

        drop(listener);
        client.wait_for_install(|| true, || true).unwrap_err();
    }
}
