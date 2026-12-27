// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use chariox_device_interface::services::sms;
use serde_json::json;

use crate::error::DaemonError;
use crate::messages::sms_backend::{
    ModemSmsItem, ModemSmsStatus, OnSmsHandover, SmsBackend, SmsFuture, SmsSendHandover, SmsSignal,
};

use super::client::PackClient;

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

    fn send_sms(
        &self,
        number: &str,
        text: &str,
        _on_handover: Option<OnSmsHandover>,
    ) -> SmsFuture<'_, SmsSendHandover> {
        let params = json!(sms::SendParams {
            number: number.into(),
            text: text.into(),
        });
        Box::pin(async move {
            let sent: sms::Sent = self.client.call_async(sms::SEND, params).await?;
            Ok(SmsSendHandover::Sent {
                modem_sms_path: sent.handle,
            })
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
