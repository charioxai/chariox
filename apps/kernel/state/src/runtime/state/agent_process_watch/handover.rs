//! A hot reload keeps the processes agents watch: the next program supervises
//! the same process under the same wake, so its exit or match still wakes the
//! owner. One it cannot supervise again ends its wake with a typed reason.
//! A worker's leased process keeps its wake in its receipt, not in the wake
//! ledger, and is handed over the same way.
use super::*;
use crate::durable_state::agent_lifecycle::Outcome;
use std::os::fd::{AsRawFd, FromRawFd as _};

pub use chariox_kernel_base::boundary_types::WatchedOrigin as Origin;
pub use chariox_kernel_base::boundary_types::{WatchedHandover, WatchedProcessTransfer};

/// How long supervision may take to stop for a hot reload.
pub const STOP_LIMIT: Duration = Duration::from_secs(5);

impl WatchedProcesses {
    /// Stops supervising every running process without an outcome and gives
    /// the next program what it needs to supervise them again, with the pipes
    /// it keeps open until then. One that settled or did not stop in time is
    /// left out: the next program reports it lost.
    pub fn hand_over(&self) -> Vec<WatchedProcessTransfer> {
        self.hand_over_with_settled().0
    }

    /// Like `hand_over`, and also returns any watched processes that exited cleanly during
    /// the handover window (after `stopping` was set and before `supervise` observed
    /// `handing_over`) so their real exit codes are committed instead of reported lost.
    pub fn hand_over_with_settled(
        &self,
    ) -> (Vec<WatchedProcessTransfer>, Vec<ShutdownWatchedProcess>) {
        self.stopping.store(true, Ordering::Release);
        let live: Vec<Owned> = self
            .live
            .lock()
            .map(|live| live.values().cloned().collect())
            .unwrap_or_default();
        for child in &live {
            if let Ok(mut child) = child.lock() {
                child.handing_over = true;
            }
        }
        let deadline = Instant::now() + STOP_LIMIT;
        while Instant::now() < deadline
            && live.iter().any(|child| {
                child.lock().is_ok_and(|c| {
                    !c.lost
                        && ((c.handed_over.is_none() && c.status.is_none())
                            || (c.status.is_some() && c.settled_exit.is_none()))
                })
            })
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut transfers = Vec::new();
        let mut settled = Vec::new();
        for child in &live {
            let Ok(mut child) = child.lock() else {
                continue;
            };
            if child.lost {
                continue;
            }
            if let Some(status) = child.status {
                let (code, timed_out, tail) =
                    if let Some((c, timed_out, tail)) = child.settled_exit.clone() {
                        (c, timed_out, tail)
                    } else {
                        let tail = child.output.as_ref().map(|o| o.text()).unwrap_or_default();
                        (exit_code_of(&status), false, tail)
                    };
                settled.push(ShutdownWatchedProcess {
                    wake_id: child.wake.clone(),
                    exited_before_stop: Some((code, timed_out)),
                    confirmed_stopped: true,
                    output_tail: tail,
                });
                continue;
            }
            let Some(output) = child.handed_over.take() else {
                continue;
            };
            let pipes = std::mem::take(&mut child.pipes);
            let mut origin = child.origin.clone();
            if child.vault_masked {
                origin.vault_output_withheld = true;
            }
            let handover = WatchedHandover {
                wake: child.wake.clone(),
                pid: child.child.id(),
                birth: child.birth,
                fds: pipes.iter().map(AsRawFd::as_raw_fd).collect(),
                origin,
                cgroup: child
                    .resources
                    .as_ref()
                    .and_then(|domain| domain.cgroup_path()),
                output,
            };
            // Dropping the old resource watcher stops the command. The
            // prepared swap holds it even after the runtime is dropped.
            transfers.push(WatchedProcessTransfer {
                handover,
                pipes,
                resources: child.resources.take(),
            });
        }
        (transfers, settled)
    }
}

impl KernelRuntimeState {
    /// Hands over live watched processes for a hot reload and commits any that exited inside
    /// the handover window so the next program delivers their real exit code instead of `lost`.
    pub async fn hand_over_watched_processes(&self) -> Vec<WatchedProcessTransfer> {
        let wakes = self.owned.agent_wakes.clone();
        let Ok((transfers, settled)) =
            tokio::task::spawn_blocking(move || wakes.processes.hand_over_with_settled()).await
        else {
            return Vec::new();
        };
        if !settled.is_empty() {
            self.settle_shutdown_watched_processes(settled, crate::session::unix_epoch_ms());
        }
        transfers
    }

    /// The first pass after a hot reload: supervises again each process the
    /// previous program handed over, under its wake. One that is gone ends its
    /// wake with `watch_lost_on_reload`; it is never relaunched.
    pub fn adopt_watched_processes(
        &self,
        handed_over: Vec<WatchedHandover>,
        now: u64,
    ) -> Result<(), DaemonError> {
        if handed_over.is_empty() {
            return Ok(());
        }
        for handover in handed_over {
            // SAFETY: the previous program left these descriptors open for this
            // one alone, and nothing else owns them.
            let streams: Vec<OwnedFd> = handover
                .fds
                .iter()
                .map(|fd| unsafe { OwnedFd::from_raw_fd(*fd) })
                .collect();
            let Some(wake) = self.supervised_wake(&handover.wake)? else {
                if let Some(root) = handover.origin.disposable_home_root.as_deref() {
                    super::disposable::cleanup_dir(root);
                }
                crate::logging::warn_with_fields(
                    "agent_process_watch.handover",
                    "a handed-over process has no armed wake; it is not supervised",
                    serde_json::json!({"wake": handover.wake, "pid": handover.pid}),
                );
                continue;
            };
            let same_process = super::super::agent_process_group::birth(handover.pid)
                .is_ok_and(|birth| birth == handover.birth);
            let kept = streams
                .iter()
                .map(OwnedFd::try_clone)
                .collect::<std::io::Result<Vec<_>>>();
            match (same_process, kept) {
                (true, Ok(kept)) => self.supervise_again(&wake, handover, streams, kept),
                _ => {
                    if let Some(root) = handover.origin.disposable_home_root.as_deref() {
                        super::disposable::cleanup_dir(root);
                    }
                    let outcome = self.apply_agent_process_receipt(Operation::ProcessExited {
                        id: wake.id.clone(),
                        exit_code: None,
                        tail: format!(
                            "watch_lost_on_reload: process {} gone, exit unknown",
                            handover.pid
                        ),
                        now,
                    })?;
                    // A leased process's receipt tells only its home.
                    if let Outcome::Wakes(wakes) = outcome {
                        for wake in wakes {
                            self.wake_notice(&wake, format!("Wake alert: watched process '{}' could not be watched again after a kernel hot reload; its exit is unknown", wake.label));
                            self.schedule_wake_delivery(&wake);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// The wake a handed-over process still answers to: one that is armed,
    /// including one being cancelled, in the wake ledger or, for a worker's
    /// leased process, in its receipt.
    pub fn supervised_wake(&self, id: &str) -> Result<Option<AgentWake>, DaemonError> {
        let store = &self.owned.durable_state_store;
        let wake = match store.leased_process_receipt(id)? {
            Some(receipt) => Some(receipt.wake),
            None => store
                .agent_wakes(None, None)?
                .into_iter()
                .find(|wake| wake.id == id),
        };
        Ok(wake.filter(|wake| {
            wake.kind == "process"
                && matches!(wake.state.as_str(), "starting" | "running" | "cancelling")
        }))
    }

    pub fn supervise_again(
        &self,
        wake: &AgentWake,
        handover: WatchedHandover,
        streams: Vec<OwnedFd>,
        kept: Vec<OwnedFd>,
    ) {
        let WatchedHandover {
            pid,
            birth,
            origin,
            cgroup,
            output,
            ..
        } = handover;
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        // A match the previous program saw as it stopped may not have been
        // heard; the ledger counts a match once, so saying it again is safe.
        if let Some(line) = output.matched_line() {
            let _ = sender.send(Signal::Matched(line));
        }
        let output = Arc::new(Output::restored(output));
        let readers = self.drain_streams(
            streams,
            &origin,
            wake.match_text.clone(),
            &output,
            &sender,
            Arc::from([]),
        );
        let mut child = OwnedChild::adopted(pid, birth, &wake.id, origin.clone(), kept);
        child.vault_masked = origin.vault_output_withheld;
        child.output = Some(output.clone());
        child.resources = match crate::runtime::process_resources::PreparedDomain::adopted(
            &origin.unit,
            cgroup.as_deref(),
        ) {
            Ok(resources) => watch_resources(resources, pid, &wake.id, &origin),
            Err(error) => {
                crate::logging::error_with_fields(
                    "agent_process_watch.handover",
                    "a handed-over process's resource monitoring could not start",
                    serde_json::json!({"error": error.to_string()}),
                );
                None
            }
        };
        let owned: Owned = Arc::new(std::sync::Mutex::new(child));
        let activity = self.owned.begin_managed_activity_mutation();
        if let Ok(mut live) = self.owned.agent_wakes.processes.live.lock() {
            live.insert(wake.id.clone(), owned.clone());
        }
        activity.record();
        supervise(owned, readers, output, sender);
        self.deliver_process_signals(
            wake.id.clone(),
            wake.room_id.clone(),
            wake.agent_id.clone(),
            receiver,
        );
        // The previous program's termination did not outlive it: ask again,
        // and force it after the grace period, until the process is gone.
        if wake.state == "cancelling" {
            self.owned.agent_wakes.processes.terminate(&wake.id);
        }
    }
}
