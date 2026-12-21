// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Local 1031: the person's files (docs/PROTOCOL.md, "Person assets"): asset references in the
//! person document, `ReadPersonAsset` / `WritePersonAsset` with their answers and error codes, the
//! limits, and `PersonDocSynced.missing`.
use crate::local::*;
use crate::person_assets;
use crate::person_doc::Entry;
use serde_json::json;
use sha2::{Digest, Sha256};

#[test]
fn person_assets_1031_snapshot_and_hash() {
    let bytes = include_bytes!("person-assets-1031.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "d9171eb35f9cd1a9df6a98e81510ce0b391a52107c7eac2a408c8c06977a450f"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    assert_eq!(
        fixture["limits"],
        json!({
            "file_max_bytes": PERSON_ASSET_MAX_BYTES,
            "total_max_bytes": PERSON_ASSETS_MAX_TOTAL_BYTES,
            "chunk_bytes": PERSON_ASSET_CHUNK_BYTES,
        })
    );
    assert_eq!(
        fixture["errors"],
        json!([
            crate::runtime::router::person_doc::NOT_OWNER,
            person_assets::INVALID,
            person_assets::NOT_FOUND,
            person_assets::TOO_LARGE,
            person_assets::FULL,
            person_assets::CHUNK_TOO_LARGE,
            person_assets::OFFSET_MISMATCH,
            person_assets::HASH_MISMATCH,
            person_assets::STORE_FAILED,
        ])
    );
    for wire in fixture["requests"].as_array().unwrap() {
        let parsed: LocalDaemonRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), *wire);
    }
    for wire in fixture["responses"].as_array().unwrap() {
        let parsed: LocalDaemonResponse = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), *wire);
    }
    // The theme's image token and files are asset references the engine accepts.
    for entry in fixture["requests"][0]["SyncPersonDoc"]["entries"]
        .as_array()
        .unwrap()
    {
        Entry::parse(entry).unwrap();
    }
    // A chunk names its file and where it goes; the kernel keeps nothing else about an upload.
    for forged in [
        json!({"ReadPersonAsset":{"sha256":"ab"}}),
        json!({"ReadPersonAsset":{"sha256":"ab","offset":0,"length":10}}),
        json!({"WritePersonAsset":{"sha256":"ab","offset":0,"data_base64":""}}),
        json!({"WritePersonAsset":{"sha256":"ab","size":1,"offset":-1,"data_base64":""}}),
        json!({"WritePersonAsset":{"sha256":"ab","size":1,"offset":0,"data_base64":"","upload_id":"x"}}),
    ] {
        assert!(serde_json::from_value::<LocalDaemonRequest>(forged).is_err());
    }
}
