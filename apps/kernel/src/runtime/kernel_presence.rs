//! Row 682: what a kernel can tell its owner about the kernels of the owner, itself included.
//!
//! A change about another kernel comes from this kernel's own remote-inventory projection; a
//! change about this kernel (its relay link, a wedge it cannot heal) is reported by this kernel
//! while it still can. Cloud produces none of it.
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KernelPresenceEvent {
    /// Another kernel left the relay's list.
    Offline,
    /// Another kernel is in the relay's list again.
    Online,
    /// Another kernel is in the list as a new process.
    Restarted,
    /// This kernel lost its relay link: it cannot tell anything about the others until it is back.
    RelayLinkLost,
    RelayLinkRestored,
    /// One operation holds this kernel and nothing would start it again.
    Degraded,
    Recovered,
}

impl KernelPresenceEvent {
    fn name(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Online => "online",
            Self::Restarted => "restarted",
            Self::RelayLinkLost => "relay_link_lost",
            Self::RelayLinkRestored => "relay_link_restored",
            Self::Degraded => "degraded",
            Self::Recovered => "recovered",
        }
    }
}

/// One change, as the kernel that saw it tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KernelPresenceChange {
    pub(crate) event: KernelPresenceEvent,
    /// The kernel the change is about.
    pub(crate) kernel_id: String,
    pub(crate) kernel_name: Option<String>,
    /// When this kernel saw the change.
    pub(crate) at_ms: u64,
    /// Since when the reported state holds, as far as this kernel can tell: an offline kernel was
    /// last seen then, a restarted one booted then; otherwise the moment of the change.
    pub(crate) since_ms: u64,
}

/// The words of an occurrence: the notification's output message is this, as JSON.
#[derive(Serialize)]
struct KernelPresenceMessage<'a> {
    title: String,
    event: KernelPresenceEvent,
    kernel_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    kernel_name: Option<&'a str>,
    at_ms: u64,
    since_ms: u64,
}

impl KernelPresenceChange {
    /// One state of one kernel is one occurrence, however often it is seen.
    pub(crate) fn occurrence_id(&self) -> String {
        format!("{}:{}:{}", self.kernel_id, self.event.name(), self.since_ms)
    }

    pub(crate) fn title(&self) -> String {
        let kernel = self.kernel_name.as_deref().unwrap_or(&self.kernel_id);
        match self.event {
            KernelPresenceEvent::Offline => format!("{kernel} went offline"),
            KernelPresenceEvent::Online => format!("{kernel} is back online"),
            KernelPresenceEvent::Restarted => format!("{kernel} restarted"),
            KernelPresenceEvent::RelayLinkLost => {
                "This kernel lost its relay link; it cannot see the other kernels".into()
            }
            KernelPresenceEvent::RelayLinkRestored => "This kernel's relay link is back".into(),
            KernelPresenceEvent::Degraded => {
                "This kernel is degraded: one of its operations does not finish".into()
            }
            KernelPresenceEvent::Recovered => "This kernel is no longer degraded".into(),
        }
    }

    pub(crate) fn message(&self) -> String {
        serde_json::to_string(&KernelPresenceMessage {
            title: self.title(),
            event: self.event,
            kernel_id: &self.kernel_id,
            kernel_name: self.kernel_name.as_deref(),
            at_ms: self.at_ms,
            since_ms: self.since_ms,
        })
        .expect("a kernel presence message serializes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_occurrence_is_one_state_of_one_kernel_and_its_message_names_it() {
        let change = KernelPresenceChange {
            event: KernelPresenceEvent::Offline,
            kernel_id: "kernel-b".into(),
            kernel_name: Some("studio".into()),
            at_ms: 20,
            since_ms: 10,
        };
        assert_eq!(change.occurrence_id(), "kernel-b:offline:10");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&change.message()).unwrap(),
            serde_json::json!({
                "title": "studio went offline",
                "event": "offline",
                "kernel_id": "kernel-b",
                "kernel_name": "studio",
                "at_ms": 20,
                "since_ms": 10,
            })
        );
        // The line an agent's prompt quotes starts with the title.
        assert!(change
            .message()
            .starts_with(r#"{"title":"studio went offline","event":"offline""#));
        let own = KernelPresenceChange {
            event: KernelPresenceEvent::RelayLinkLost,
            kernel_id: "kernel-a".into(),
            kernel_name: None,
            at_ms: 5,
            since_ms: 5,
        };
        assert_eq!(own.occurrence_id(), "kernel-a:relay_link_lost:5");
        assert!(!own.message().contains("kernel_name"));
    }
}
