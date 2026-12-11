//! This machine's device events in the notification centre. The device services watch the
//! machine's own system services (`device::events`); what they report becomes occurrences of
//! one notification source, `device`, that the owner's agents and workflows subscribe to like
//! any other, and the two conditions only the person can end become Inbox notices. A machine
//! without those services has no source and costs nothing.
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use super::KernelRuntimeState;
use crate::device::{DeviceEvent, DeviceSignal};
use crate::durable_state::workflow_notifications::{
    error, NotificationOperation, NotificationOutcome, SourceAdmission,
};
use crate::error::DaemonError;
use crate::local::{NotificationSourceKind, NotificationSourceOption, WorkflowNotificationSource};
use crate::session::{unix_epoch_ms, WorkflowOutputPayload};

/// Signals the watcher may be ahead of the notification store by.
const SIGNALS_QUEUED: usize = 32;
/// The one option of the source: a subscriber picks an event by its name.
const EVENT_OPTION: &str = "event";

/// The source of `owner`'s device events on the kernel `kernel_id`. Its id is the same at every
/// start, so a subscription outlives the kernel process.
fn device_source(kernel_id: &str, owner: &str) -> WorkflowNotificationSource {
    WorkflowNotificationSource {
        kind: NotificationSourceKind::Device,
        source_id: format!(
            "device_{:x}",
            Sha256::digest(serde_json::to_vec(&(kernel_id, owner)).expect("identities serialize"))
        ),
        owner_user_id: owner.into(),
        kernel_id: kernel_id.into(),
        // The machine's events belong to its owner, not to a Room.
        session_id: String::new(),
        workflow_id: "device".into(),
        exit_node_id: "event".into(),
        enabled: true,
        available: true,
        name: "Device events".into(),
        exit_ordinal: 0,
        display_name: "Device events".into(),
        options: vec![NotificationSourceOption {
            name: EVENT_OPTION.into(),
            label: "Event".into(),
            kind: chariox_app_package::EventOptionType::Text,
            field: EVENT_OPTION.into(),
        }],
    }
}

/// What followers of the source read: the event in one sentence, and its name as the value of
/// the source's option.
fn occurrence(event: &DeviceEvent) -> WorkflowOutputPayload {
    let mut data = serde_json::Map::new();
    data.insert(EVENT_OPTION.into(), event.name().into());
    if let DeviceEvent::SmsReceived {
        sender,
        number,
        snippet,
        timestamp,
        fingerprint,
    } = event
    {
        data.insert("sender".into(), sender.clone().into());
        data.insert("number".into(), number.clone().into());
        data.insert("snippet".into(), snippet.clone().into());
        if let Some(ts) = timestamp {
            data.insert("timestamp".into(), ts.clone().into());
        }
        data.insert("fingerprint".into(), fingerprint.clone().into());
    }
    WorkflowOutputPayload::new(event.sentence(), Vec::new()).with_data(data)
}

impl KernelRuntimeState {
    /// Runs for as long as the kernel does on a machine with a system bus, and ends at once on
    /// a machine without one.
    pub(crate) async fn run_device_events(&self) {
        let (signals, mut reported) = mpsc::channel(SIGNALS_QUEUED);
        let watch = self.device_services().watch_events(signals);
        let take = async {
            while let Some(signal) = reported.recv().await {
                if let Err(error) = self.take_device_signal(signal.clone()) {
                    // Which signal and the failure's code: a signal's own text names a
                    // Bluetooth device, which is the person's.
                    let signal = match &signal {
                        DeviceSignal::Present => "present".to_owned(),
                        DeviceSignal::Event(event) => event.name().to_owned(),
                        DeviceSignal::Condition { condition, holds } => {
                            format!("{condition:?} {holds}")
                        }
                    };
                    let code = crate::transport::kernel_protocol::map_kernel_error(&error).code;
                    crate::logging::warn_with_fields(
                        "daemon.device_events",
                        "a device event did not reach the notification centre",
                        serde_json::json!({"signal": signal, "error": code}),
                    );
                }
            }
        };
        tokio::join!(watch, take);
    }

    /// Puts one report of the device services where it belongs.
    pub(crate) fn take_device_signal(&self, signal: DeviceSignal) -> Result<(), DaemonError> {
        match signal {
            DeviceSignal::Present => self.ensure_device_source().map(drop),
            DeviceSignal::Event(event) => {
                // Registered again with every event: the owner may have changed since the
                // start (a kernel linked to an account), and an event is rare.
                let source = self.ensure_device_source()?;
                let at = unix_epoch_ms();
                let occurrence_id = match &event {
                    DeviceEvent::SmsReceived { fingerprint, .. } => {
                        format!("device:sms_received:{fingerprint}")
                    }
                    _ => format!("device:{}:{at}:{:08x}", event.name(), rand::random::<u32>()),
                };
                let published = matches!(
                    self.durable_state_store()
                        .notify(NotificationOperation::EmitDeviceEvent {
                            source_id: source.source_id,
                            occurrence_id,
                            output: occurrence(&event),
                            at,
                        })?,
                    NotificationOutcome::Published(true)
                );
                if published {
                    if let DeviceEvent::SmsReceived {
                        sender,
                        snippet,
                        fingerprint,
                        ..
                    } = &event
                    {
                        self.notify_sms_received(sender, snippet, fingerprint)?;
                    }
                }
                Ok(())
            }
            DeviceSignal::Condition { condition, holds } => {
                self.reconcile_device_notice(condition, holds)
            }
        }
    }

    /// The `device` source of the kernel's owner, registered if it was not.
    fn ensure_device_source(&self) -> Result<WorkflowNotificationSource, DaemonError> {
        let source = device_source(
            &self.owned.config_projection.snapshot().daemon_id,
            &self.kernel_owner_user_id(),
        );
        match self
            .durable_state_store()
            .notify(NotificationOperation::Register(SourceAdmission {
                source,
                workflow_json: String::new(),
            }))? {
            NotificationOutcome::Source(source) => Ok(source),
            _ => Err(error("unexpected notification registration result")),
        }
    }
}
