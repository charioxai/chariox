//! `ReadPersonAsset`, `WritePersonAsset` and `PersonDocSynced.missing` through the router, as a
//! client sends them, and the kernel's sweep of the person's files with an injected clock.
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::local::{
    LocalDaemonRequest, LocalDaemonResponse, ReadPersonAssetRequest, SyncPersonDocRequest,
    WritePersonAssetRequest, PERSON_ASSETS_MAX_TOTAL_BYTES, PERSON_ASSET_CHUNK_BYTES,
    PERSON_ASSET_MAX_BYTES,
};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::runtime::router::CommandRouter;
use crate::{DaemonApp, DaemonConfig, DaemonError};

const CHUNK: usize = PERSON_ASSET_CHUNK_BYTES as usize;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn router(config: DaemonConfig) -> CommandRouter {
    let app = DaemonApp::bootstrap(config).unwrap();
    CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1)
}

fn code(error: &DaemonError) -> String {
    crate::transport::kernel_protocol::map_kernel_error(error).code
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Bytes that differ in every chunk, so a chunk in the wrong place changes the hash.
fn file(size: usize, seed: u8) -> Vec<u8> {
    (0..size)
        .map(|index| (index as u8).wrapping_mul(31).wrapping_add(seed) ^ (index >> 20) as u8)
        .collect()
}

fn reference(bytes: &[u8]) -> Value {
    json!({"sha256": sha256(bytes), "size": bytes.len(), "type": "image/avif"})
}

async fn send(
    router: &CommandRouter,
    user: Option<&str>,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let mut command = KernelCommand::from_local_request("person-assets", None, None, &request);
    command.caller.user_id = user.map(str::to_owned);
    router.dispatch(command, request).await
}

fn write_request(sha256: &str, size: usize, offset: usize, bytes: &[u8]) -> LocalDaemonRequest {
    LocalDaemonRequest::WritePersonAsset(WritePersonAssetRequest {
        sha256: sha256.to_owned(),
        size: size as u64,
        offset: offset as u64,
        data_base64: STANDARD.encode(bytes),
    })
}

/// The owner's client sends the chunk of `bytes` at `offset`; answers `(received, complete)`.
async fn write_chunk(
    router: &CommandRouter,
    bytes: &[u8],
    offset: usize,
) -> Result<(u64, bool), DaemonError> {
    let end = (offset + CHUNK).min(bytes.len());
    let request = write_request(&sha256(bytes), bytes.len(), offset, &bytes[offset..end]);
    match send(router, None, request).await? {
        LocalDaemonResponse::PersonAssetWritten {
            sha256: answered,
            received,
            complete,
        } => {
            assert_eq!(answered, sha256(bytes));
            Ok((received, complete))
        }
        other => panic!("WritePersonAsset answers PersonAssetWritten, not {other:?}"),
    }
}

async fn upload(router: &CommandRouter, bytes: &[u8]) {
    for offset in (0..bytes.len()).step_by(CHUNK) {
        write_chunk(router, bytes, offset).await.unwrap();
    }
}

async fn read_chunk(
    router: &CommandRouter,
    sha256: &str,
    offset: u64,
) -> Result<(Vec<u8>, u64, bool), DaemonError> {
    let request = LocalDaemonRequest::ReadPersonAsset(ReadPersonAssetRequest {
        sha256: sha256.to_owned(),
        offset,
    });
    match send(router, None, request).await? {
        LocalDaemonResponse::PersonAssetChunk {
            sha256: answered,
            offset: answered_offset,
            data_base64,
            size,
            eof,
        } => {
            assert_eq!((answered.as_str(), answered_offset), (sha256, offset));
            Ok((STANDARD.decode(data_base64).unwrap(), size, eof))
        }
        other => panic!("ReadPersonAsset answers PersonAssetChunk, not {other:?}"),
    }
}

/// The owner's sync; answers the hashes the kernel names as missing.
async fn missing_after_sync(router: &CommandRouter, entries: &[Value]) -> Vec<String> {
    let request = LocalDaemonRequest::SyncPersonDoc(SyncPersonDocRequest {
        after: 0,
        entries: entries.to_vec(),
    });
    match send(router, None, request).await.unwrap() {
        LocalDaemonResponse::PersonDocSynced { missing, .. } => missing,
        other => panic!("SyncPersonDoc answers PersonDocSynced, not {other:?}"),
    }
}

fn set(path: &str, ms: u64, value: Value) -> Value {
    json!({"by": "you", "op": "set", "path": path, "stamp": {"ms": ms, "n": 0, "r": "00000000000000aa"}, "value": value})
}

/// Every file in the store's folder, kept or unfinished.
fn stored_files(config: &DaemonConfig) -> Vec<std::path::PathBuf> {
    fn walk(folder: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, found);
            } else {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    walk(&config.person_asset_root(), &mut found);
    found
}

#[tokio::test]
async fn a_file_written_in_chunks_reads_back_and_an_interrupted_upload_resumes() {
    let config = DaemonConfig::for_tests();
    let router = router(config.clone());
    let bytes = file(2 * CHUNK + CHUNK / 2, 7);
    let address = sha256(&bytes);

    assert_eq!(
        write_chunk(&router, &bytes, 0).await.unwrap(),
        (CHUNK as u64, false)
    );
    // The client lost the answer and starts over: the kernel tells it where to continue.
    assert_eq!(
        write_chunk(&router, &bytes, 0).await.unwrap(),
        (CHUNK as u64, false)
    );
    // Several chunks in flight: the last one waits for the one before it.
    let (last, middle) = tokio::join!(
        write_chunk(&router, &bytes, 2 * CHUNK),
        write_chunk(&router, &bytes, CHUNK)
    );
    assert_eq!(middle.unwrap(), (2 * CHUNK as u64, false));
    assert_eq!(last.unwrap(), (bytes.len() as u64, true));
    assert_eq!(
        stored_files(&config),
        vec![config
            .person_asset_root()
            .join("blobs")
            .join(&address[..2])
            .join(&address[2..4])
            .join(&address)],
        "only the kept file remains"
    );

    let mut read = Vec::new();
    for offset in [0, CHUNK, 2 * CHUNK] {
        let (data, size, eof) = read_chunk(&router, &address, offset as u64).await.unwrap();
        assert_eq!(size, bytes.len() as u64);
        assert_eq!(eof, offset == 2 * CHUNK, "eof at {offset}");
        read.extend(data);
    }
    assert_eq!(read, bytes);

    // A kept file is immutable; writing it again only says it is complete.
    assert_eq!(
        write_chunk(&router, &bytes, 0).await.unwrap(),
        (bytes.len() as u64, true)
    );
}

#[tokio::test]
async fn a_file_whose_bytes_do_not_hash_to_its_address_is_refused_and_nothing_is_kept() {
    let config = DaemonConfig::for_tests();
    let router = router(config.clone());
    let bytes = file(CHUNK + 10, 3);
    let claimed = sha256(b"another file");
    write_chunk_as(&router, &claimed, &bytes, 0).await.unwrap();
    let refused = write_chunk_as(&router, &claimed, &bytes, CHUNK)
        .await
        .unwrap_err();
    assert_eq!(code(&refused), "person_asset_hash_mismatch");
    let message = refused.to_string();
    assert!(message.contains(&sha256(&bytes)), "{message}");
    assert!(message.contains(&claimed), "{message}");
    assert_eq!(stored_files(&config), Vec::<std::path::PathBuf>::new());
    let unknown = read_chunk(&router, &claimed, 0).await.unwrap_err();
    assert_eq!(code(&unknown), "person_asset_not_found");
}

async fn write_chunk_as(
    router: &CommandRouter,
    address: &str,
    bytes: &[u8],
    offset: usize,
) -> Result<LocalDaemonResponse, DaemonError> {
    let end = (offset + CHUNK).min(bytes.len());
    let request = write_request(address, bytes.len(), offset, &bytes[offset..end]);
    send(router, None, request).await
}

#[tokio::test]
async fn a_file_over_64_mib_is_refused_naming_its_size() {
    let config = DaemonConfig::for_tests();
    let router = router(config.clone());
    let size = PERSON_ASSET_MAX_BYTES as usize + 1;
    let request = write_request(&sha256(b"print master"), size, 0, b"\x89PNG");
    let refused = send(&router, None, request).await.unwrap_err();
    assert_eq!(code(&refused), "person_asset_too_large");
    let message = refused.to_string();
    assert!(message.contains("67108865 bytes"), "{message}");
    assert!(message.contains("67108864 bytes (64 MiB)"), "{message}");
    assert_eq!(stored_files(&config), Vec::<std::path::PathBuf>::new());

    // A chunk larger than 512 KiB is refused as such.
    let request = write_request(&sha256(b"x"), CHUNK + 1, 0, &vec![0; CHUNK + 1]);
    let refused = send(&router, None, request).await.unwrap_err();
    assert_eq!(code(&refused), "person_asset_chunk_too_large");
}

#[tokio::test]
async fn a_file_past_the_2_gib_total_is_refused_naming_the_total() {
    let config = DaemonConfig::for_tests();
    let router = router(config.clone());
    // 32 files of 64 MiB already fill the 2 GiB (sparse, so the test writes no data).
    for index in 0..32u8 {
        let address = sha256(&[index]);
        let path = config
            .person_asset_root()
            .join("blobs")
            .join(&address[..2])
            .join(&address[2..4])
            .join(&address);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::File::create(&path)
            .unwrap()
            .set_len(PERSON_ASSET_MAX_BYTES)
            .unwrap();
    }
    let bytes = file(1000, 9);
    let refused = write_chunk(&router, &bytes, 0).await.unwrap_err();
    assert_eq!(code(&refused), "person_assets_full");
    let message = refused.to_string();
    let total = PERSON_ASSETS_MAX_TOTAL_BYTES;
    for named in [
        format!("holds {total} bytes"),
        format!("would make {} bytes", total + 1000),
        format!("limit of {total} bytes (2 GiB)"),
    ] {
        assert!(message.contains(&named), "{named} in: {message}");
    }
    assert!(!config
        .person_asset_root()
        .join("partial")
        .join(sha256(&bytes))
        .exists());
}

#[tokio::test]
async fn only_the_kernels_owner_reads_or_writes_the_persons_files() {
    let config = DaemonConfig::for_tests();
    let router = router(config.clone());
    let bytes = file(100, 1);
    let write = write_request(&sha256(&bytes), bytes.len(), 0, &bytes);
    let refused = send(&router, Some("someone-else"), write.clone())
        .await
        .unwrap_err();
    assert_eq!(code(&refused), "not_owner");
    assert_eq!(stored_files(&config), Vec::<std::path::PathBuf>::new());

    upload(&router, &bytes).await;
    let read = LocalDaemonRequest::ReadPersonAsset(ReadPersonAssetRequest {
        sha256: sha256(&bytes),
        offset: 0,
    });
    let refused = send(&router, Some("someone-else"), read.clone())
        .await
        .unwrap_err();
    assert_eq!(code(&refused), "not_owner");

    // A Room collaborator's client over the relay is answered the same at the collaborator gate.
    let collaborator =
        KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
            realm_id: "test".into(),
            subject: "client-member".into(),
            subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
            expires_at_ms: u64::MAX,
            token_id: None,
            user_id: Some("member".into()),
            public_key_thumbprint: None,
        }));
    for request in [read, write] {
        let command = KernelCommand::from_local_request_with_caller(
            "person-assets-collaborator",
            KernelCommandSource::RelayClient,
            collaborator.clone(),
            None,
            None,
            &request,
        );
        let refused = router
            .authorize_relay_collaborator_request(&command, &request)
            .unwrap_err();
        assert_eq!(code(&refused), "not_owner");
    }
}

#[tokio::test]
async fn a_sync_names_the_files_the_kernels_document_refers_to_that_it_does_not_hold() {
    let router = router(DaemonConfig::for_tests());
    let (background, tile, font) = (file(300, 1), file(200, 2), file(100, 3));
    let mut expected = vec![sha256(&background), sha256(&tile), sha256(&font)];
    expected.sort();
    let entries = [
        set(
            "themes.harbour.tokens.global.background-image",
            1,
            reference(&background),
        ),
        set("themes.harbour.assets.tiles.files", 2, reference(&tile)),
        set(
            "themes.harbour.assets.fonts.inter",
            3,
            json!({"family": "Inter", "file": reference(&font)}),
        ),
        set(
            "themes.harbour.tokens.global.background-dim",
            4,
            json!("30%"),
        ),
    ];
    assert_eq!(missing_after_sync(&router, &entries).await, expected);

    upload(&router, &background).await;
    expected.retain(|hash| *hash != sha256(&background));
    assert_eq!(missing_after_sync(&router, &[]).await, expected);

    // A cleared reference is no longer needed.
    let cleared = set("themes.harbour.assets.tiles.files", 5, Value::Null);
    assert_eq!(
        missing_after_sync(&router, &[cleared]).await,
        vec![sha256(&font)]
    );
    upload(&router, &font).await;
    assert_eq!(missing_after_sync(&router, &[]).await, Vec::<String>::new());
}

#[tokio::test]
async fn the_sweep_keeps_referenced_files_and_deletes_files_unreferenced_for_30_days() {
    let config = DaemonConfig::for_tests();
    let router = router(config.clone());
    let state = router.runtime_state();
    let (kept, dropped) = (file(500, 4), file(400, 5));
    upload(&router, &kept).await;
    upload(&router, &dropped).await;
    let image = "themes.harbour.tokens.global.background-image";
    missing_after_sync(&router, &[set(image, 1, reference(&kept))]).await;
    let now = SystemTime::now();

    assert_eq!(
        state.sweep_person_assets(now + 29 * DAY).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        state.sweep_person_assets(now + 31 * DAY).unwrap(),
        vec![sha256(&dropped)]
    );
    assert_eq!(
        read_chunk(&router, &sha256(&kept), 0).await.unwrap().0,
        kept
    );
    let gone = read_chunk(&router, &sha256(&dropped), 0).await.unwrap_err();
    assert_eq!(code(&gone), "person_asset_not_found");

    // Once no live entry refers to it, the kept file has 30 days from the last sweep that saw it referred to.
    missing_after_sync(&router, &[set(image, 2, json!("builtin:linen"))]).await;
    assert_eq!(
        state.sweep_person_assets(now + 60 * DAY).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        state.sweep_person_assets(now + 61 * DAY).unwrap(),
        vec![sha256(&kept)]
    );
    assert_eq!(stored_files(&config), Vec::<std::path::PathBuf>::new());
}

#[tokio::test]
async fn the_sweep_keeps_the_photo_of_a_contact_until_the_contact_is_deleted() {
    let router = router(DaemonConfig::for_tests());
    let state = router.runtime_state();
    let photo = file(300, 6);
    upload(&router, &photo).await;
    let change = |change| {
        state.change_person_contacts(|_| Ok(vec![change])).unwrap();
    };
    change(
        crate::durable_state::person_contacts::ContactChange::Create {
            id: "one".into(),
            details: crate::person_contacts::Details {
                name: "Person A".into(),
                photo: Some(sha256(&photo)),
                ..Default::default()
            },
        },
    );
    let now = SystemTime::now();
    assert_eq!(
        state.sweep_person_assets(now + 31 * DAY).unwrap(),
        Vec::<String>::new()
    );
    change(crate::durable_state::person_contacts::ContactChange::Delete { id: "one".into() });
    assert_eq!(
        state.sweep_person_assets(now + 62 * DAY).unwrap(),
        vec![sha256(&photo)]
    );
}
