// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Telephony and SMS served by a pack program: the kernel's [`ModemBackend`] and [`SmsBackend`] over device
//! service v1.

use super::wire::services::{sms, telephony};
use super::PackClient;
use crate::calls::{
    ModemBackend, ModemCall, ModemCallDirection, ModemCallState, ModemFuture, ModemInfo,
};
use crate::error::DaemonError;
use crate::messages::sms_backend::{
    ModemSmsItem, ModemSmsStatus, SmsBackend, SmsFuture, SmsSignal,
};
use serde_json::json;

/// What a telephony event means for the calls service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelephonySignal {
    Modems,
    Calls,
}

pub struct SocketModemBackend {
    client: PackClient,
}

impl SocketModemBackend {
    pub fn new(client: PackClient) -> Self {
        Self { client }
    }

    pub fn client(&self) -> &PackClient {
        &self.client
    }

    /// Follows the pack's telephony events until it hangs up; `on_signal` runs for each one.
    pub fn follow(&self, mut on_signal: impl FnMut(TelephonySignal)) -> Result<(), DaemonError> {
        for event in self.client.subscribe()? {
            match event.event.as_str() {
                telephony::EVENT_MODEMS => on_signal(TelephonySignal::Modems),
                telephony::EVENT_CALLS => on_signal(TelephonySignal::Calls),
                _ => {}
            }
        }
        Ok(())
    }
}

fn modem_info(modem: telephony::Modem) -> ModemInfo {
    ModemInfo {
        dbus_path: format!("pack:modem/{}", modem.id),
        id: modem.id,
        manufacturer: modem.manufacturer,
        model: modem.model,
        state: modem.state,
        own_numbers: modem.own_numbers,
        voice_capable: modem.voice_capable,
    }
}

fn modem_call(call: telephony::Call) -> Result<ModemCall, DaemonError> {
    crate::calls::validate_call_id(&call.id)?;
    crate::calls::validate_modem_id(&call.modem_id)?;
    let direction = match call.direction {
        telephony::Direction::Incoming => ModemCallDirection::Incoming,
        telephony::Direction::Outgoing => ModemCallDirection::Outgoing,
        telephony::Direction::Unknown => {
            return Err(crate::calls::refuse(
                "calls_modem_parse_failed",
                "The device pack named a call without a direction.",
                false,
            ))
        }
    };
    let state = match call.state {
        telephony::CallState::Unknown => ModemCallState::Unknown,
        telephony::CallState::Dialing => ModemCallState::Dialing,
        telephony::CallState::RingingOut => ModemCallState::RingingOut,
        telephony::CallState::RingingIn => ModemCallState::RingingIn,
        telephony::CallState::Active => ModemCallState::Active,
        telephony::CallState::Held => ModemCallState::Held,
        telephony::CallState::Waiting => ModemCallState::Waiting,
        telephony::CallState::Terminated => ModemCallState::Terminated,
    };
    Ok(ModemCall {
        dbus_path: format!("pack:call/{}", call.id),
        id: call.id,
        modem_id: call.modem_id,
        number: call.number,
        direction,
        state,
        state_reason: call.state_reason,
        audio_port: None,
        audio_format: None,
        started_at_ms: call.started_at_ms,
    })
}

impl ModemBackend for SocketModemBackend {
    fn list_modems(&self) -> ModemFuture<'_, Vec<ModemInfo>> {
        Box::pin(async move {
            let modems: Vec<telephony::Modem> = self
                .client
                .call_async(telephony::LIST_MODEMS, serde_json::Value::Null)
                .await?;
            Ok(modems.into_iter().map(modem_info).collect())
        })
    }

    fn list_calls(&self, modem_id: &str) -> ModemFuture<'_, Vec<ModemCall>> {
        let params = json!(telephony::ModemParams {
            modem_id: modem_id.into()
        });
        Box::pin(async move {
            crate::calls::validate_modem_id(params["modem_id"].as_str().unwrap_or_default())?;
            let calls: Vec<telephony::Call> = self
                .client
                .call_async(telephony::LIST_CALLS, params)
                .await?;
            calls.into_iter().map(modem_call).collect()
        })
    }

    fn list_call_ids(&self, modem_id: &str) -> ModemFuture<'_, Vec<String>> {
        let modem_id = modem_id.to_string();
        Box::pin(async move {
            let calls = self.list_calls(&modem_id).await?;
            Ok(calls.into_iter().map(|call| call.id).collect())
        })
    }

    fn read_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
        let modem_id = modem_id.to_string();
        let call_id = call_id.to_string();
        Box::pin(async move {
            crate::calls::validate_call_id(&call_id)?;
            let calls = self.list_calls(&modem_id).await?;
            calls
                .into_iter()
                .find(|call| call.id == call_id)
                .ok_or_else(|| {
                    crate::calls::refuse(
                        "calls_not_found",
                        format!("No call `{call_id}` on modem `{modem_id}`."),
                        false,
                    )
                })
        })
    }

    fn delete_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
        let checked = crate::calls::validate_modem_id(modem_id)
            .and_then(|_| crate::calls::validate_call_id(call_id))
            .map(|_| ());
        Box::pin(async move {
            checked?;
            Ok(())
        })
    }

    fn create_and_start_call(&self, modem_id: &str, number: &str) -> ModemFuture<'_, ModemCall> {
        let params = json!(telephony::DialParams {
            modem_id: modem_id.into(),
            number: number.into(),
        });
        Box::pin(async move {
            let call: telephony::Call = self.client.call_async(telephony::DIAL, params).await?;
            modem_call(call)
        })
    }

    fn accept_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
        let params = json!(telephony::CallParams {
            modem_id: modem_id.into(),
            call_id: call_id.into(),
        });
        Box::pin(async move {
            let call: telephony::Call = self.client.call_async(telephony::ACCEPT, params).await?;
            modem_call(call)
        })
    }

    fn hangup_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
        let params = json!(telephony::CallParams {
            modem_id: modem_id.into(),
            call_id: call_id.into(),
        });
        Box::pin(async move {
            let _: serde_json::Value = self.client.call_async(telephony::HANGUP, params).await?;
            Ok(())
        })
    }

    fn send_dtmf(&self, modem_id: &str, call_id: &str, tones: &str) -> ModemFuture<'_, ()> {
        let checked = crate::calls::validate_dtmf_tones(tones).map(|_| ());
        let params = json!(telephony::DtmfParams {
            modem_id: modem_id.into(),
            call_id: call_id.into(),
            tones: tones.into(),
        });
        Box::pin(async move {
            checked?;
            let _: serde_json::Value = self.client.call_async(telephony::SEND_DTMF, params).await?;
            Ok(())
        })
    }
}

pub struct SocketSmsBackend {
    client: PackClient,
}

impl SocketSmsBackend {
    pub fn new(client: PackClient) -> Self {
        Self { client }
    }
}

fn sms_item(message: sms::Message) -> ModemSmsItem {
    ModemSmsItem {
        dbus_path: message.handle,
        number: message.number,
        text: message.text,
        timestamp_ms: message.timestamp_ms,
        received: message.received,
    }
}

impl SmsBackend for SocketSmsBackend {
    fn sms_capable_hint(&self) -> bool {
        true
    }

    fn status(&self) -> SmsFuture<'_, ModemSmsStatus> {
        Box::pin(async move {
            let status: sms::Status = self
                .client
                .call_async(sms::STATUS, serde_json::Value::Null)
                .await?;
            Ok(ModemSmsStatus {
                sms_capable: status.sms_capable,
                modem_name: status.modem_name,
            })
        })
    }

    fn list_received(&self) -> SmsFuture<'_, Vec<ModemSmsItem>> {
        Box::pin(async move {
            let messages: Vec<sms::Message> = self
                .client
                .call_async(sms::LIST_RECEIVED, serde_json::Value::Null)
                .await?;
            Ok(messages.into_iter().map(sms_item).collect())
        })
    }

    fn send_sms(&self, number: &str, text: &str) -> SmsFuture<'_, String> {
        let params = json!(sms::SendParams {
            number: number.into(),
            text: text.into(),
        });
        Box::pin(async move {
            let sent: sms::Sent = self.client.call_async(sms::SEND, params).await?;
            Ok(sent.handle)
        })
    }

    fn delete_sms(&self, dbus_path: &str) -> SmsFuture<'_, ()> {
        let params = json!(sms::DeleteParams {
            handle: dbus_path.into()
        });
        Box::pin(async move {
            let _: serde_json::Value = self.client.call_async(sms::DELETE, params).await?;
            Ok(())
        })
    }

    fn subscribe(&self) -> SmsFuture<'_, Option<tokio::sync::mpsc::Receiver<SmsSignal>>> {
        let client = self.client.clone();
        Box::pin(async move {
            let events = tokio::task::spawn_blocking(move || client.subscribe())
                .await
                .map_err(|error| DaemonError::RelayTransport {
                    operation: "device",
                    code: "device_request_failed".into(),
                    message: error.to_string(),
                    retryable: true,
                })??;
            let (tx, rx) = tokio::sync::mpsc::channel(64);
            std::thread::Builder::new()
                .name("device-pack-sms".into())
                .spawn(move || {
                    for event in events {
                        let signal = match event.event.as_str() {
                            sms::EVENT_MODEM => SmsSignal::Modem,
                            sms::EVENT_RECEIVED => match serde_json::from_value(event.data) {
                                Ok(message) => SmsSignal::Received(sms_item(message).arrived_now()),
                                Err(_) => continue,
                            },
                            _ => continue,
                        };
                        if tx.blocking_send(signal).is_err() {
                            return;
                        }
                    }
                })
                .map_err(|error| DaemonError::RelayTransport {
                    operation: "device",
                    code: "device_request_failed".into(),
                    message: error.to_string(),
                    retryable: true,
                })?;
            Ok(Some(rx))
        })
    }
}
