//! Kernel phone call requests: ModemManager status, person-owned call policy, and call control.
use super::*;
use crate::local::{CallCommand, CallResult};

impl KernelRuntimeState {
    pub(crate) async fn calls_request(
        &self,
        command: CallCommand,
    ) -> Result<CallResult, DaemonError> {
        match command {
            CallCommand::Status => {
                let policy = self.owned.calls.policy();
                let modems = self.owned.calls.list_modems().await.unwrap_or_default();
                let active_calls = self.owned.calls.active_calls();
                Ok(CallResult::Status {
                    policy,
                    modems,
                    active_calls,
                })
            }
            CallCommand::SetPolicy { policy } => {
                let saved = self.owned.calls.update_policy(policy)?;
                let modems = self.owned.calls.list_modems().await.unwrap_or_default();
                let active_calls = self.owned.calls.active_calls();
                Ok(CallResult::Status {
                    policy: saved,
                    modems,
                    active_calls,
                })
            }
            CallCommand::ListCalls { modem_id } => {
                let calls = self.owned.calls.list_calls(&modem_id).await?;
                Ok(CallResult::Calls { calls })
            }
            CallCommand::PlaceCall {
                modem_id,
                number,
                confirmed,
            } => {
                let outcome = self
                    .owned
                    .calls
                    .place_call(&modem_id, &number, confirmed)
                    .await?;
                Ok(CallResult::OutboundOutcome { outcome })
            }
            CallCommand::AnswerCall { modem_id, call_id } => {
                let (call, bridge) = self.owned.calls.answer_call(&modem_id, &call_id).await?;
                Ok(CallResult::Answered { call, bridge })
            }
            CallCommand::HangupCall { modem_id, call_id } => {
                self.owned.calls.hangup_call(&modem_id, &call_id).await?;
                Ok(CallResult::HungUp { call_id })
            }
            CallCommand::SendDtmf {
                modem_id,
                call_id,
                digits,
            } => {
                self.owned
                    .calls
                    .send_dtmf(&modem_id, &call_id, &digits)
                    .await?;
                Ok(CallResult::DtmfSent { call_id })
            }
        }
    }
}
