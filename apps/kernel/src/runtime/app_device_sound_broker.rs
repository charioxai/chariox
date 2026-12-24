// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1764: `device.sound`, how the built-in Music App plays a song or a station on this machine. Gated by
//! `capabilities.deviceSound` and the Chariox built-in publisher, as the Camera's channel is. The App sees what it
//! plays itself, never what another App plays.
use super::app_event_routing_broker::RoutingHostSlot;
use super::app_sound::{is_volume, Direction, SoundList};
use chariox_app_runtime::{wire::RemoteError, worker_peer::BrokerRequest};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

const MAX_WAIT_MS: u64 = 25_000;

#[derive(Clone)]
pub(crate) struct AppDeviceSoundBroker {
    enabled: bool,
    owner: String,
    installation: String,
    host: RoutingHostSlot,
}

#[derive(Debug, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum SoundCommand {
    Play { list: SoundList },
    Pause {},
    Resume {},
    Next {},
    Previous {},
    Seek { position_ms: u64 },
    Volume { volume: f64 },
    Stop {},
    Status {},
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SoundParams {
    #[serde(default)]
    command: Option<SoundCommand>,
    #[serde(default)]
    wait_change_since: Option<u64>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

impl AppDeviceSoundBroker {
    pub(crate) fn new(
        enabled: bool,
        owner: String,
        installation: String,
        host: RoutingHostSlot,
    ) -> Self {
        Self {
            enabled,
            owner,
            installation,
            host,
        }
    }

    pub(crate) async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        if !self.enabled {
            return Err(error(
                "CAPABILITY_DENIED",
                "This App does not hold the deviceSound capability.",
            ));
        }
        let host = self.host.get().ok_or_else(|| RemoteError {
            code: "UNAVAILABLE".into(),
            message: "Chariox is still starting. Try again in a moment.".into(),
            retryable: Some(true),
        })?;
        let params: SoundParams = serde_json::from_value(request.params).map_err(|reason| {
            error(
                "INVALID_ARGUMENT",
                &format!("Invalid device.sound parameters: {reason}"),
            )
        })?;
        let (owner, app) = (self.owner.as_str(), self.installation.as_str());
        if let Some(since) = params.wait_change_since {
            let wait = Duration::from_millis(params.timeout_ms.unwrap_or(MAX_WAIT_MS));
            return host
                .state
                .wait_app_sound(
                    owner,
                    app,
                    since,
                    wait.min(Duration::from_millis(MAX_WAIT_MS)),
                )
                .await;
        }
        let command = params
            .command
            .ok_or_else(|| error("INVALID_ARGUMENT", "Give command or waitChangeSince."))?;
        // A page reads the state by itself when it opens: no press.
        if !matches!(command, SoundCommand::Status {}) {
            host.state.app_sounds().asked_by(&request.callers);
        }
        host.state.app_sound(owner, app, command).await
    }
}

impl SoundCommand {
    pub(crate) fn direction(&self) -> Option<Direction> {
        match self {
            Self::Next {} => Some(Direction::Next),
            Self::Previous {} => Some(Direction::Previous),
            _ => None,
        }
    }

    pub(crate) fn check(&self) -> Result<(), RemoteError> {
        match self {
            Self::Play { list } => list.check().map_err(|why| error("INVALID_ARGUMENT", why)),
            Self::Volume { volume } if !is_volume(*volume) => {
                Err(error("INVALID_ARGUMENT", "volume goes from 0 to 1"))
            }
            _ => Ok(()),
        }
    }
}

pub(crate) fn error(code: &str, message: &str) -> RemoteError {
    RemoteError {
        code: code.into(),
        message: message.into(),
        retryable: Some(false),
    }
}
