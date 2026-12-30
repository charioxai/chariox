// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! What the modem said about the network while one call was dialled. The question runs beside that dial and never
//! delays it; the answer belongs to that call alone, so a failure is never explained by an older one.

use std::sync::{Arc, OnceLock};

use super::modem::ModemBackend;
use crate::error::DaemonError;
use crate::local::CallEndCause;

#[derive(Debug, Clone, Default)]
pub struct NetworkAnswer(Arc<OnceLock<bool>>);

/// An answer that is still on its way.
pub(super) struct NetworkQuestion {
    answer: NetworkAnswer,
    asking: tokio::task::JoinHandle<()>,
}

impl NetworkAnswer {
    /// False while the modem has not answered, and when it could not tell.
    pub(super) fn only_data(&self) -> bool {
        self.0.get() == Some(&true)
    }

    pub(super) fn ask(backend: Arc<dyn ModemBackend>, modem_id: &str) -> NetworkQuestion {
        let answer = Self::default();
        let cell = Arc::clone(&answer.0);
        let modem_id = modem_id.to_owned();
        let asking = tokio::spawn(async move {
            let only_data = backend.network_carries_only_data(&modem_id).await;
            let _ = cell.set(only_data.unwrap_or(false));
        });
        NetworkQuestion { answer, asking }
    }
}

impl NetworkQuestion {
    pub(super) fn keep(self) -> NetworkAnswer {
        self.answer
    }

    /// The words for a dial the modem did not start: on a network that carries only data they say so in place of
    /// the general ones.
    pub(super) async fn explain(self, error: DaemonError) -> DaemonError {
        let general = matches!(
            &error,
            DaemonError::RelayTransport { code, .. } if code == "call_start_failed"
        );
        if !general {
            return error;
        }
        let _ = self.asking.await;
        if !self.answer.only_data() {
            return error;
        }
        let cause = CallEndCause::NoVoiceHere;
        super::refuse(cause.code(), cause.detail(), true)
    }
}
