// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::calls::qmi_voice::encode_qmi_request;

const DATA_ONLY: &[(u8, &[u8])] = &[
    (0x02, &[0, 0, 0, 0]),
    (0x14, &[2, 2, 0]),
    (0x19, &[1, 2, 1, 2]),
    (0x21, &[0]),
];

/// A response is a request's layout with the response flag.
fn response(tlvs: &[(u8, &[u8])]) -> Vec<u8> {
    let mut packet = encode_qmi_request(1, QMI_NAS_MSG_GET_SYSTEM_INFO, tlvs);
    packet[0] = 0x02;
    packet
}

fn with(tag: u8, value: Option<&'static [u8]>) -> Vec<u8> {
    let mut tlvs: Vec<(u8, &[u8])> = DATA_ONLY
        .iter()
        .copied()
        .filter(|(found, _)| *found != tag)
        .collect();
    tlvs.extend(value.map(|value| (tag, value)));
    response(&tlvs)
}

#[test]
fn only_a_full_answer_without_any_voice_says_data_only() {
    assert!(says_only_data(&response(DATA_ONLY)));
    for (why, packet) in [
        ("the query failed", with(0x02, Some(&[1, 0, 3, 0]))),
        ("LTE carries voice", with(0x21, Some(&[1]))),
        ("nothing about voice", with(0x21, None)),
        ("circuit fallback", with(0x19, Some(&[1, 3, 1, 3]))),
        ("domain not known", with(0x19, Some(&[0, 2, 1, 2]))),
        ("LTE does not serve", with(0x14, Some(&[0, 0, 0]))),
        ("GSM serves too", with(0x12, Some(&[2, 2, 0]))),
        ("WCDMA serves too", with(0x13, Some(&[2, 2, 0]))),
        ("not a response", vec![0; 3]),
    ] {
        assert!(!says_only_data(&packet), "{why}");
    }
}
