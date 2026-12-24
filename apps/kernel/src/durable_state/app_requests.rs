//! What an App asks of the person: files, a folder, a link, a text to copy, a file to save, an approval.
//! The person waits for the card, so a committed change of these requests is signalled at once.
use super::DurableKernelStateStore;

impl DurableKernelStateStore {
    /// A request was made, or one was answered and lets the next in line show.
    pub(crate) fn signal_app_request(&self) {
        self.app_request_changed.notify_one();
    }

    /// Resolves on the next change, or at once for one nobody waited for yet.
    pub(crate) async fn wait_for_app_request(&self) {
        self.app_request_changed.notified().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable_state::app_file_exports::{FileExport, FileExportCommand};
    use crate::durable_state::app_file_grants::{FileGrantCommand, FilePick, PickState};
    use crate::durable_state::app_host_actions::{HostActionCommand, HostOffer};
    use futures_util::FutureExt;

    #[test]
    fn every_request_and_answer_signals_once_and_only_expiry_does_not() {
        let root = tempfile::tempdir().unwrap();
        let store = DurableKernelStateStore::open_owned(root.path().join("kernel.sqlite")).unwrap();
        rusqlite::Connection::open(store.path()).unwrap().execute_batch(
            "INSERT INTO app_installations(installation_id,app_id,owner_id,generation,allocated_generation,active_json)
             VALUES('docs','com.example.docs','alice',3,3,'{}')",
        ).unwrap();
        let now_ms = crate::session::unix_epoch_ms();
        let expires_ms = now_ms + 60_000;
        let signalled = || store.wait_for_app_request().now_or_never().is_some();
        assert!(!signalled(), "nothing was asked yet");
        store
            .app_host_action(HostActionCommand::Create(HostOffer {
                operation_id: "link".into(),
                owner: "alice".into(),
                installation: "docs".into(),
                generation: 3,
                action: crate::local::AppHostAction::OpenLink {
                    url: "https://example.org/a".into(),
                },
                expires_ms,
            }))
            .unwrap();
        assert!(signalled(), "a link");
        store
            .app_host_action(HostActionCommand::Decline {
                owner: "alice".into(),
                operation_id: "link".into(),
                now_ms,
            })
            .unwrap();
        assert!(signalled(), "an answer lets the next one show");
        store
            .app_file_grant(FileGrantCommand::Create(FilePick {
                operation_id: "pick".into(),
                owner: "alice".into(),
                installation: "docs".into(),
                generation: 3,
                accept: vec![],
                multiple: false,
                state: PickState::Pending,
                expires_ms,
                grants: vec![],
            }))
            .unwrap();
        assert!(signalled(), "a file to choose");
        store
            .app_file_export(FileExportCommand::Create {
                export: FileExport {
                    operation_id: "export".into(),
                    owner: "alice".into(),
                    installation: "docs".into(),
                    generation: 3,
                    name: "notes.md".into(),
                    size: 2,
                    state: "pending".into(),
                    expires_ms,
                },
                contents: b"hi".to_vec(),
            })
            .unwrap();
        assert!(signalled(), "a file to save");
        store
            .app_host_action(HostActionCommand::Expire { now_ms })
            .unwrap();
        store
            .app_file_grant(FileGrantCommand::Expire { now_ms })
            .unwrap();
        store
            .app_file_export(FileExportCommand::Expire { now_ms })
            .unwrap();
        assert!(!signalled(), "the pass that shows the cards expires, too");
    }
}
