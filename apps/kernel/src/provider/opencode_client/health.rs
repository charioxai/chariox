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
struct OpenCodeInfo {
    version: String,
}

impl OpenCodeClient {
    pub fn wait_until_healthy(&self, timeout: Duration) -> Result<(), DaemonError> {
        self.wait_until_healthy_until(timeout, || false)
    }

    pub(crate) fn wait_until_healthy_until(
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

    /// Lets OpenCode end the install it runs inside the server, which answers nothing meanwhile.
    /// Returns once the package is there, or once OpenCode has stopped installing without it.
    pub(crate) fn wait_for_install(
        &self,
        pending: impl Fn() -> bool,
        running: impl Fn() -> bool,
    ) -> Result<(), DaemonError> {
        // Reading its settings makes OpenCode begin. The answer may only come after the install.
        self.ask_without_answer("/api/config", Duration::from_secs(5));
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
            self.send_request_once("GET", "/experimental/tool/ids", None, TOOLS_LOAD_WITHIN, ""),
            Ok((500, _))
        )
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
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
