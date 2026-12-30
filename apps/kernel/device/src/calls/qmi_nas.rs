// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The one question the calls service asks the QMI network access service (NAS): does the network the modem is on
//! right now carry data and no calls? ModemManager has no property that says so: a modem on such a network reads as
//! registered. Layout: libqmi `qmi-service-nas.json`, "Get System Info".

use std::time::{Duration, Instant};

use super::qmi_voice::{
    check_qmi_result, encode_qmi_request, parse_qmi_response, QmiCancelToken, QmiVoiceTransport,
};

pub const QMI_SERVICE_NAS: u32 = 0x03;
pub const QMI_NAS_MSG_GET_SYSTEM_INFO: u16 = 0x004D;

const TLV_GSM_SERVICE_STATUS: u8 = 0x12;
const TLV_WCDMA_SERVICE_STATUS: u8 = 0x13;
const TLV_LTE_SERVICE_STATUS: u8 = 0x14;
const TLV_LTE_SYSTEM_INFO: u8 = 0x19;
const TLV_LTE_VOICE_SUPPORT: u8 = 0x21;

const SERVICE_AVAILABLE: u8 = 0x02;
/// The domain "packet switched" alone: no circuit-switched service to fall back to.
const DOMAIN_PACKET_ONLY: u8 = 0x02;

/// Asks the NAS of QRTR node `node`. True only when its answer proves it: no answer, two services on the node or a
/// field that is missing all count as not known.
pub(super) fn network_carries_only_data(
    transport: &dyn QmiVoiceTransport,
    node: u32,
    limit: Duration,
) -> bool {
    let deadline = Instant::now() + limit;
    let cancel = QmiCancelToken::new();
    let Ok(endpoints) = transport.discover_network_endpoints(deadline, &cancel) else {
        return false;
    };
    let mut on_node = endpoints.into_iter().filter(|ep| ep.node == node);
    let (Some(endpoint), None) = (on_node.next(), on_node.next()) else {
        return false;
    };
    let request = encode_qmi_request(1, QMI_NAS_MSG_GET_SYSTEM_INFO, &[]);
    let left = deadline.saturating_duration_since(Instant::now());
    transport
        .exchange_on(endpoint, &request, left, &cancel)
        .is_ok_and(|response| says_only_data(&response))
}

/// LTE serves the modem, says it carries no voice and offers packet service alone, and neither GSM nor WCDMA serves.
fn says_only_data(response: &[u8]) -> bool {
    let Ok(response) = parse_qmi_response(response) else {
        return false;
    };
    if response.msg_id != QMI_NAS_MSG_GET_SYSTEM_INFO || check_qmi_result(&response).is_err() {
        return false;
    }
    let value = |tag: u8| {
        response
            .tlvs
            .iter()
            .find(|(found, _)| *found == tag)
            .map(|(_, value)| *value)
    };
    let serves = |tag: u8| value(tag).and_then(<[u8]>::first) == Some(&SERVICE_AVAILABLE);
    serves(TLV_LTE_SERVICE_STATUS)
        && value(TLV_LTE_VOICE_SUPPORT).and_then(<[u8]>::first) == Some(&0)
        // Two bytes lead this field: whether the domain is known, and the domain.
        && value(TLV_LTE_SYSTEM_INFO)
            .is_some_and(|info| info.starts_with(&[1, DOMAIN_PACKET_ONLY]))
        && !serves(TLV_GSM_SERVICE_STATUS)
        && !serves(TLV_WCDMA_SERVICE_STATUS)
}

#[cfg(test)]
#[path = "qmi_nas_tests.rs"]
mod tests;
