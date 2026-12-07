//! Kernel phone calls: ModemManager status, person-owned call policy, and call control.
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum CallCommand {
    /// Returns call policy, detected cellular modems, and active calls.
    Status,
    /// Replaces and persists the person's call policy.
    SetPolicy { policy: crate::calls::CallPolicy },
    /// Lists current calls reported by one modem.
    ListCalls { modem_id: String },
    /// Places an outbound call after checking policy and optional owner confirmation.
    PlaceCall {
        modem_id: String,
        number: String,
        #[serde(default)]
        confirmed: bool,
    },
    /// Answers an incoming call on the specified modem and opens its audio bridge.
    AnswerCall { modem_id: String, call_id: String },
    /// Hangs up an active or ringing call and tears down its audio bridge.
    HangupCall { modem_id: String, call_id: String },
    /// Sends validated DTMF tones on an active call.
    SendDtmf {
        modem_id: String,
        call_id: String,
        digits: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallRequest {
    pub command: CallCommand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum CallResult {
    Status {
        policy: crate::calls::CallPolicy,
        modems: Vec<crate::calls::ModemInfo>,
        active_calls: Vec<crate::calls::ActiveCall>,
    },
    Calls {
        calls: Vec<crate::calls::CallRecord>,
    },
    OutboundOutcome {
        outcome: crate::calls::OutboundCallOutcome,
    },
    Answered {
        call: crate::calls::CallRecord,
        bridge: crate::calls::BridgeHandle,
    },
    HungUp {
        call_id: String,
    },
    DtmfSent {
        call_id: String,
    },
}
