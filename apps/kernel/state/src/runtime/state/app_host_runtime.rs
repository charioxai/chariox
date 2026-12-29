// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Clipboard/link actions no longer raise approval cards; `AcceptAppHostAction`
//! remains as a safe no-op that returns `NotFound` when no pending offer exists.
use super::KernelRuntimeState;
use crate::{
    durable_state::app_host_actions::HostActionCommand,
    local::{AcceptAppHostActionRequest, AppRequestErrorCode, LocalDaemonResponse},
};

impl KernelRuntimeState {
    pub async fn accept_app_host_action(
        &self,
        owner: String,
        request: AcceptAppHostActionRequest,
    ) -> LocalDaemonResponse {
        let failed = |code| LocalDaemonResponse::AppRequestFailed { code };
        if request.operation_id.len() > 128 || request.session_id.len() > 128 {
            return failed(AppRequestErrorCode::InvalidRequest);
        }
        let Ok(permit) = self.app_control().try_admit() else {
            return failed(AppRequestErrorCode::Busy);
        };
        if self
            .owned
            .take_app_host_interaction(&request.session_id, &request.operation_id, &owner)
            .is_err()
        {
            return failed(AppRequestErrorCode::NotFound);
        }
        let store = self.owned.durable_state_store.clone();
        let operation_id = request.operation_id.clone();
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.app_host_action(HostActionCommand::Accept {
                owner,
                operation_id,
                now_ms: crate::session::unix_epoch_ms(),
            })
        })
        .await;
        self.end_app_card(&request.operation_id);
        match result {
            Ok(Ok(Some(offer))) => LocalDaemonResponse::AppHostActionAccepted {
                operation_id: offer.operation_id,
                action: offer.action,
            },
            Ok(Err("NOT_FOUND")) => failed(AppRequestErrorCode::NotFound),
            _ => failed(AppRequestErrorCode::StorageUnavailable),
        }
    }
}
