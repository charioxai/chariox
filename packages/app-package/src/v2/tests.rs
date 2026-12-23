use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};

use ed25519_dalek::SigningKey;
use serde_json::{json, Value};

mod agent_actions;
pub(crate) mod components;
mod display;

use super::*;
use crate::{archive, read_inventory, signing_bytes_for, ErrorCode, Limits, TrustedPublisher};

/// Vectors are shared with other implementations. Regenerate one only for a
/// deliberate contract change: `CHARIOX_UPDATE_VECTORS=1 cargo test ...`.
fn check_vectors(file: &str, run: impl Fn(&Value, &Value) -> Value) {
    let path: PathBuf = [env!("CARGO_MANIFEST_DIR"), "tests/vectors/v2", file]
        .iter()
        .collect();
    let mut document: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let shared = document.get("shared").cloned().unwrap_or(Value::Null);
    let update = std::env::var_os("CHARIOX_UPDATE_VECTORS").is_some();
    for case in document["cases"].as_array_mut().unwrap() {
        let actual = run(&shared, &case["input"]);
        if update {
            case["expected"] = actual;
        } else {
            assert!(
                case["expected"] == actual,
                "{file} / {}: encoding changed\nexpected {:#}\nactual   {actual:#}",
                case["name"],
                case["expected"]
            );
        }
    }
    if update {
        fs::write(
            &path,
            serde_json::to_string_pretty(&document).unwrap() + "\n",
        )
        .unwrap();
    }
}

fn key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

fn policy() -> PolicyV2 {
    PolicyV2::new(
        BTreeSet::from([
            RequiredFeature::WasmComponent,
            RequiredFeature::UiActions,
            RequiredFeature::AgentPanel,
            RequiredFeature::Connections,
            RequiredFeature::DirectedEvents,
        ]),
        vec![
            SupportedWorld {
                name: "chariox:app/app".to_owned(),
                major: 1,
                minor: 0,
            },
            SupportedWorld {
                name: "chariox:app/migration".to_owned(),
                major: 1,
                minor: 0,
            },
        ],
        vec![TrustedPublisher {
            publisher_id: "com.example".to_owned(),
            key_id: "developer-1".to_owned(),
            public_key: key().verifying_key(),
        }],
    )
}

struct Fixture {
    manifest: ManifestV2,
    files: BTreeMap<String, Vec<u8>>,
    reviews: BTreeMap<String, ReviewEntry>,
}

fn fixture(shared: &Value) -> Fixture {
    Fixture {
        manifest: serde_json::from_value(shared["manifest"].clone()).unwrap(),
        files: shared["files"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(path, text)| {
                let text = text.as_str().unwrap();
                let bytes = match text.strip_prefix("wit:") {
                    Some(world) => components::build(world, false),
                    None => text.as_bytes().to_vec(),
                };
                (path.clone(), bytes)
            })
            .collect(),
        reviews: serde_json::from_value(shared["reviews"].clone()).unwrap(),
    }
}

fn base() -> Fixture {
    let path: PathBuf = [env!("CARGO_MANIFEST_DIR"), "tests/vectors/v2/package.json"]
        .iter()
        .collect();
    let document: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    fixture(&document["shared"])
}

fn packed(fixture: &Fixture, reviews: &[&str]) -> Vec<u8> {
    let reviews: Vec<_> = reviews
        .iter()
        .map(|k| fixture.reviews[*k].clone())
        .collect();
    pack(
        &fixture.manifest,
        &fixture.files,
        &key(),
        &reviews,
        &Limits::default(),
    )
    .unwrap()
}

fn package_vector(shared: &Value, input: &Value) -> Value {
    let mut fixture = fixture(shared);
    if let Some(ui) = input["ui"].as_str() {
        fixture
            .files
            .insert("ui/index.html".to_owned(), ui.as_bytes().to_vec());
    }
    let reviews: Vec<_> = input["reviews"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k.as_str().unwrap())
        .collect();
    let bytes = packed(&fixture, &reviews);
    let policy = policy();
    let verified = verify(&bytes, &policy).unwrap();
    let entries = archive::parse(&bytes, &policy.limits).unwrap();
    let text = |index: usize| String::from_utf8(entries[index].data.to_vec()).unwrap();
    let manifest_value: Value = serde_json::from_str(&text(0)).unwrap();
    let inventory = read_inventory(entries[1].data, INTEGRITY_SCHEMA_V2, &policy.limits).unwrap();
    let subject = signing_bytes_for(SIGNATURE_SCHEMA_V2, &manifest_value, &inventory).unwrap();
    let signature: Value = serde_json::from_str(&text(2)).unwrap();
    let mut vector = json!({
        "manifestBytes": text(0),
        "inventoryBytes": text(1),
        "signingSubject": String::from_utf8(subject).unwrap(),
        "signatureValue": signature["value"],
        "contentDigest": verified.digests().content,
        "publisherArchiveDigest": verified.digests().publisher_archive,
        "deliveredDigest": verified.digests().delivered,
        "reviewKeyIds": verified.reviews().iter().map(|r| &r.key_id).collect::<Vec<_>>(),
    });
    if input["digestsOnly"] == true {
        for bulky in [
            "manifestBytes",
            "inventoryBytes",
            "signingSubject",
            "signatureValue",
        ] {
            vector.as_object_mut().unwrap().remove(bulky);
        }
    }
    vector
}

#[test]
fn package_vectors_are_stable() {
    check_vectors("package.json", package_vector);
}

#[test]
fn review_vectors_are_stable_and_bind_nothing_into_the_publisher_digests() {
    check_vectors("package-reviews.json", package_vector);
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "tests/vectors/v2/package-reviews.json",
    ]
    .iter()
    .collect();
    let document: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let digests: BTreeMap<&str, &Value> = document["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| (case["name"].as_str().unwrap(), &case["expected"]))
        .collect();
    let field = |case: &str, name: &str| digests[case][name].clone();
    for case in ["a", "a-b", "b-a-reordered", "b-removed-a"] {
        for name in ["contentDigest", "publisherArchiveDigest"] {
            assert!(
                field(case, name) == field("none", name),
                "{case} changed {name}"
            );
        }
    }
    assert!(field("none", "deliveredDigest") != field("a", "deliveredDigest"));
    assert!(field("a", "deliveredDigest") != field("a-b", "deliveredDigest"));
    assert!(
        field("a-b", "deliveredDigest") == field("b-a-reordered", "deliveredDigest"),
        "review order must not change the archive"
    );
    assert!(field("a", "deliveredDigest") == field("b-removed-a", "deliveredDigest"));
    assert!(field("a-b", "reviewKeyIds") == json!(["reviewer-a", "reviewer-b"]));
    // A changed UI invalidates what an attestation of the old content bound.
    assert!(field("changed-ui-with-a", "contentDigest") != field("a", "contentDigest"));
    assert!(
        field("changed-ui-with-a", "publisherArchiveDigest")
            != field("a", "publisherArchiveDigest")
    );
}

#[test]
fn app_id_vectors_are_stable() {
    check_vectors("app-id.json", |_, input| {
        match AppId::parse(input["appId"].as_str().unwrap()) {
            Ok(id) => json!({"valid": true, "namespaces": id.namespaces()}),
            Err(_) => json!({"valid": false}),
        }
    });
}

#[test]
fn registration_vectors_are_stable() {
    check_vectors("registration.json", |_, input| {
        let signer = SignerPrincipal::of(&crate::Publisher {
            id: input["signer"]["publisherId"].as_str().unwrap().to_owned(),
            key_id: input["signer"]["keyId"].as_str().unwrap().to_owned(),
            name: "Name".to_owned(),
        });
        match registration_outcome(input["bound"].as_str(), &signer) {
            Ok(outcome) => serde_json::to_value(outcome).unwrap(),
            Err(refusal) => serde_json::to_value(refusal).unwrap(),
        }
    });
}

#[test]
fn world_vectors_are_stable() {
    check_vectors("world.json", |_, input| {
        let Ok(requested) = WorldId::parse(input["requested"].as_str().unwrap()) else {
            return json!({"invalid": true});
        };
        let supported: Vec<SupportedWorld> =
            serde_json::from_value(input["supported"].clone()).unwrap();
        match check_world(&requested, &supported) {
            Ok(()) => json!({"supported": true}),
            Err(refusal) => serde_json::to_value(refusal).unwrap(),
        }
    });
}

fn code(result: crate::Result<impl std::fmt::Debug>) -> ErrorCode {
    result.unwrap_err().code
}

/// Rebuild an archive with one more entry, keeping the sorted-tail rule.
fn with_entry(bytes: &[u8], path: &str, data: &[u8]) -> Vec<u8> {
    let limits = Limits::default();
    let entries = archive::parse(bytes, &limits).unwrap();
    let mut all: Vec<(&str, &[u8])> = entries.iter().map(|e| (e.path.as_str(), e.data)).collect();
    all.push((path, data));
    all[3..].sort_by_key(|entry| entry.0);
    archive::encode(&all, &limits).unwrap()
}

#[test]
fn unknown_signature_formats_are_refused_not_trusted() {
    let bytes = packed(&base(), &[]);
    let policy = policy();
    for (path, data) in [
        ("signatures/other.sig", b"{}".as_slice()),
        ("signatures/reviews/reviewer-a.txt", b"{}"),
        ("signatures/reviews/Bad Id.json", b"{}"),
    ] {
        let tampered = with_entry(&bytes, path, data);
        assert_eq!(
            code(verify(&tampered, &policy)),
            ErrorCode::IncompatibleContract,
            "{path}"
        );
    }
    let future = json!({"schema": "chariox.package-review.v2", "keyId": "reviewer-a"});
    let tampered = with_entry(
        &bytes,
        "signatures/reviews/reviewer-a.json",
        &serde_json::to_vec(&future).unwrap(),
    );
    assert_eq!(
        code(verify(&tampered, &policy)),
        ErrorCode::IncompatibleContract
    );
}

#[test]
fn malformed_review_entries_are_refused() {
    let fixture = base();
    let bytes = packed(&fixture, &[]);
    let policy = policy();
    let mut wrong_key = fixture.reviews["reviewer-a"].clone();
    wrong_key.key_id = "reviewer-b".to_owned();
    let mut not_canonical = serde_json::to_vec_pretty(&fixture.reviews["reviewer-a"]).unwrap();
    not_canonical.push(b'\n');
    for data in [serde_json::to_vec(&wrong_key).unwrap(), not_canonical] {
        let tampered = with_entry(&bytes, "signatures/reviews/reviewer-a.json", &data);
        assert_eq!(
            code(verify(&tampered, &policy)),
            ErrorCode::InvalidSignature
        );
    }
    let many: Vec<_> = (0..=MAX_REVIEWS).map(|i| format!("reviewer-{i}")).collect();
    let mut reviews = Vec::new();
    for name in &many {
        let mut review = fixture.reviews["reviewer-a"].clone();
        review.key_id = name.clone();
        reviews.push(review);
    }
    let limits = Limits::default();
    assert_eq!(
        code(pack(
            &fixture.manifest,
            &fixture.files,
            &key(),
            &reviews,
            &limits
        )),
        ErrorCode::ArchiveLimit
    );
}

fn check_review_json_limit(attestation: Value, limits: Limits, expected: Option<ErrorCode>) {
    let fixture = base();
    let mut review = fixture.reviews["reviewer-a"].clone();
    review.attestation = attestation;
    let mut policy = policy();
    policy.limits = limits;
    let review_bytes = crate::json::canonical(&review).unwrap();
    assert!(review_bytes.len() <= MAX_REVIEW_BYTES);
    let delivered = with_entry(
        &packed(&fixture, &[]),
        "signatures/reviews/reviewer-a.json",
        &review_bytes,
    );
    let verified = verify(&delivered, &policy);
    let packed = pack(
        &fixture.manifest,
        &fixture.files,
        &key(),
        &[review],
        &policy.limits,
    );
    match expected {
        Some(expected) => {
            assert_eq!(code(verified), expected);
            assert_eq!(packed.err().map(|error| error.code), Some(expected));
        }
        None => {
            verified.unwrap();
            verify(&packed.unwrap(), &policy).unwrap();
        }
    }
}

#[test]
fn review_json_depth_limits_include_the_envelope() {
    // The review root is depth 0; the attestation starts at depth 1.
    let nested = |count| (0..count).fold(json!({}), |value, _| json!({"nested": value}));
    check_review_json_limit(nested(31), Limits::default(), None);
    check_review_json_limit(nested(40), Limits::default(), Some(ErrorCode::ArchiveLimit));
    check_review_json_limit(nested(32), Limits::default(), Some(ErrorCode::ArchiveLimit));
}

#[test]
fn review_json_node_limits_include_the_envelope() {
    let limits = Limits {
        max_json_nodes: 128,
        ..Limits::default()
    };
    // Root, four strings, attestation object and array account for seven nodes.
    check_review_json_limit(json!({"items": vec![0; 121]}), limits.clone(), None);
    check_review_json_limit(
        json!({"items": vec![0; 122]}),
        limits,
        Some(ErrorCode::ArchiveLimit),
    );
}

#[test]
fn review_json_numbers_must_be_interoperable() {
    for number in [9_007_199_254_740_991i64, -9_007_199_254_740_991] {
        check_review_json_limit(json!({"number": number}), Limits::default(), None);
    }
    for number in [9_007_199_254_740_992i64, -9_007_199_254_740_992] {
        check_review_json_limit(
            json!({"number": number}),
            Limits::default(),
            Some(ErrorCode::InvalidSchema),
        );
    }
}

#[test]
fn a_review_never_stands_in_for_the_publisher_signature() {
    let policy = policy();
    let mut untrusted = policy.clone();
    untrusted.trusted_publishers.clear();
    let bytes = packed(&base(), &["reviewer-a"]);
    assert_eq!(
        code(verify(&bytes, &untrusted)),
        ErrorCode::UntrustedPublisher
    );
    verify(&bytes, &policy).unwrap();
}

#[test]
fn compatibility_is_checked_against_world_and_features() {
    let bytes = packed(&base(), &[]);
    let mut no_world = policy();
    no_world.worlds.clear();
    assert_eq!(
        code(verify(&bytes, &no_world)),
        ErrorCode::IncompatibleContract
    );
    let mut no_actions = policy();
    no_actions
        .kernel_features
        .remove(&RequiredFeature::UiActions);
    let error = verify(&bytes, &no_actions).unwrap_err();
    assert_eq!(error.code, ErrorCode::IncompatibleProtocol);
    assert!(error.message.contains("ui-actions"), "{}", error.message);
}

#[test]
fn a_package_cannot_understate_the_features_it_uses() {
    let mut fixture = base();
    fixture.manifest.required_features = vec![RequiredFeature::WasmComponent];
    let limits = Limits::default();
    assert_eq!(
        code(pack(
            &fixture.manifest,
            &fixture.files,
            &key(),
            &[],
            &limits
        )),
        ErrorCode::InvalidManifest
    );
}

#[test]
fn v1_and_v2_do_not_accept_each_others_packages() {
    let bytes = packed(&base(), &[]);
    let v1 = crate::VerificationPolicy::new(500, Vec::new());
    assert_eq!(code(crate::verify(&bytes, &v1)), ErrorCode::InvalidManifest);
    let mut forged = base();
    forged.manifest.schema = "chariox.app.v1".to_owned();
    assert_eq!(
        code(pack(
            &forged.manifest,
            &forged.files,
            &key(),
            &[],
            &Limits::default()
        )),
        ErrorCode::InvalidManifest
    );
}

#[test]
fn tampering_and_serialized_native_code_are_refused() {
    let bytes = packed(&base(), &[]);
    let policy = policy();
    let mut tampered = bytes.clone();
    let position = tampered
        .windows(b"<title>Todo".len())
        .position(|window| window == b"<title>Todo")
        .unwrap();
    tampered[position + 7] = b'X';
    assert_eq!(
        code(verify(&tampered, &policy)),
        ErrorCode::IntegrityMismatch
    );
    let mut fixture = base();
    fixture
        .files
        .insert("runtime/app.cwasm".to_owned(), b"native".to_vec());
    assert_eq!(
        code(pack(
            &fixture.manifest,
            &fixture.files,
            &key(),
            &[],
            &Limits::default()
        )),
        ErrorCode::UnsupportedFeature
    );
}

#[test]
fn ui_action_declarations_are_validated() {
    let mut fixture = base();
    let closed = json!({"type":"object","additionalProperties":false});
    let action = |name: &str, effect: &str, reason: Option<&str>| {
        let mut value =
            json!({"name": name, "description": "d", "inputSchema": closed, "effect": effect});
        if let Some(reason) = reason {
            value["approvalReason"] = json!(reason);
        }
        value
    };
    let cases = [
        vec![action("clear", "approval", None)],
        vec![action("pay", "person_confirmed", None)],
        vec![action("read_it", "read", Some("why"))],
        vec![action("same", "read", None), action("same", "write", None)],
        vec![action("Bad-Name", "read", None)],
    ];
    for actions in cases {
        fixture.files.insert(
            "schemas/ui-actions.json".to_owned(),
            serde_json::to_vec(&json!({"uiActions": actions})).unwrap(),
        );
        assert_eq!(
            code(pack(
                &fixture.manifest,
                &fixture.files,
                &key(),
                &[],
                &Limits::default()
            )),
            ErrorCode::InvalidSchema
        );
    }
    let verified_bytes = packed(&base(), &[]);
    let policy = policy();
    let verified = verify(&verified_bytes, &policy).unwrap();
    let effects: Vec<_> = verified.ui_actions().iter().map(|a| a.effect).collect();
    assert_eq!(
        effects,
        [
            UiActionEffect::Write,
            UiActionEffect::Read,
            UiActionEffect::Approval
        ]
    );
}

#[test]
fn a_signed_person_confirmed_action_names_its_compact_view() {
    let mut fixture = base();
    let mut document: serde_json::Value =
        serde_json::from_slice(&fixture.files["schemas/ui-actions.json"]).unwrap();
    let action = document["uiActions"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|action| action["effect"] == "approval")
        .unwrap();
    action["effect"] = json!("person_confirmed");
    action.as_object_mut().unwrap().remove("approvalReason");
    action["confirmationView"] = json!("review_payment");
    fixture.files.insert(
        "schemas/ui-actions.json".into(),
        serde_json::to_vec(&document).unwrap(),
    );
    let bytes = pack(
        &fixture.manifest,
        &fixture.files,
        &key(),
        &[],
        &Limits::default(),
    )
    .expect("a signed person-confirmed action must declare its confirmation view");
    let verified = verify(&bytes, &policy()).unwrap();
    let actions = serde_json::to_value(verified.ui_actions()).unwrap();
    let action = actions
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["effect"] == "person_confirmed")
        .unwrap();
    assert_eq!(action["confirmationView"], "review_payment");
}

#[test]
fn a_confirmation_view_cannot_be_replaced_in_the_runtime_registration() {
    let signed: UiActionDeclaration = serde_json::from_value(json!({
        "name":"pay", "description":"Pay", "inputSchema":{"type":"object"},
        "effect":"person_confirmed", "confirmationView":"review_payment"
    }))
    .unwrap();
    let mut registered = signed.clone();
    registered.confirmation_view = Some("different_payment".into());
    assert!(matches!(
        check_registration(&[signed], &registered),
        Err(UiActionMismatch::Differs {
            field: UiActionField::ConfirmationView,
            ..
        })
    ));
}

#[test]
fn the_dev_identity_is_a_distinct_principal() {
    let mut fixture = base();
    fixture.manifest.publisher.id = DEV_PUBLISHER_ID.to_owned();
    let bytes = pack(
        &fixture.manifest,
        &fixture.files,
        &key(),
        &[],
        &Limits::default(),
    )
    .unwrap();
    let mut policy = policy();
    policy.trusted_publishers[0].publisher_id = DEV_PUBLISHER_ID.to_owned();
    let verified = verify(&bytes, &policy).unwrap();
    assert_eq!(
        SignerPrincipal::of(&verified.manifest().publisher),
        SignerPrincipal::Dev
    );
}

#[test]
fn ui_action_agreement_vectors_are_stable() {
    check_vectors("ui-action-agreement.json", |shared, input| {
        let declared: Vec<UiActionDeclaration> =
            serde_json::from_value(shared["declared"].clone()).unwrap();
        let registered: Vec<UiActionDeclaration> =
            serde_json::from_value(input["registered"].clone()).unwrap();
        let result = if input["single"].as_bool() == Some(true) {
            check_registration(&declared, &registered[0])
        } else {
            check_agreement(&declared, &registered)
        };
        match result {
            Ok(()) => json!({"agreement": "ok"}),
            Err(mismatch) => serde_json::to_value(mismatch).unwrap(),
        }
    });
}

#[test]
fn a_mismatch_names_the_action_and_the_part_that_differs() {
    let schema = json!({"type":"object","additionalProperties":false});
    let declared = vec![UiActionDeclaration {
        name: "add_todo".to_owned(),
        description: "Add".to_owned(),
        input_schema: schema,
        output_schema: None,
        effect: UiActionEffect::Write,
        approval_reason: None,
        confirmation_view: None,
        standing: None,
    }];
    let mut registered = declared.clone();
    registered[0].effect = UiActionEffect::Read;
    let message = check_agreement(&declared, &registered)
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("add_todo") && message.contains("effect"),
        "{message}"
    );
}

#[test]
fn signed_unknown_component_import_is_refused_before_install() {
    let mut fixture = base();
    fixture.files.insert(
        fixture.manifest.runtime.entry_path().to_owned(),
        components::build(APP_WORLD, true),
    );
    let bytes = packed(&fixture, &[]);
    let policy = policy();
    let Err(error) = verify(&bytes, &policy) else {
        panic!("signed forbidden import was accepted");
    };
    assert_eq!(error.code, ErrorCode::ImportNotAllowed);
    assert!(error.message.contains("forbidden"), "{}", error.message);
    assert!(
        error.message.contains("runtime/app.wasm"),
        "{}",
        error.message
    );
}

#[test]
fn signed_migration_world_cannot_be_used_as_the_app_backend() {
    let mut fixture = base();
    fixture.manifest.world = Some(MIGRATION_WORLD.into());
    fixture.files.insert(
        fixture.manifest.runtime.entry_path().to_owned(),
        components::build(MIGRATION_WORLD, false),
    );
    let bytes = packed(&fixture, &[]);
    let policy = policy();
    let Err(error) = verify(&bytes, &policy) else {
        panic!("signed migration-only App backend was accepted");
    };
    assert_eq!(error.code, ErrorCode::IncompatibleContract);
    for expected in ["runtime/app.wasm", APP_WORLD, MIGRATION_WORLD] {
        assert!(error.message.contains(expected), "{}", error.message);
    }
}

#[test]
fn signed_migrations_cannot_import_the_app_http_surface() {
    let mut fixture = base();
    fixture.files.insert(
        "migrations/001.wasm".into(),
        components::build(APP_WORLD, false),
    );
    let bytes = packed(&fixture, &[]);
    let policy = policy();
    let Err(error) = verify(&bytes, &policy) else {
        panic!("network-capable migration was accepted");
    };
    assert_eq!(error.code, ErrorCode::ImportNotAllowed);
    assert!(
        error.message.contains("migrations/001.wasm"),
        "{}",
        error.message
    );
}

#[test]
fn signed_malformed_components_are_refused() {
    let mut fixture = base();
    fixture.files.insert(
        fixture.manifest.runtime.entry_path().to_owned(),
        b"malformed component".to_vec(),
    );
    let bytes = packed(&fixture, &[]);
    let policy = policy();
    let Err(error) = verify(&bytes, &policy) else {
        panic!("malformed component was accepted");
    };
    assert_eq!(error.code, ErrorCode::InvalidComponent);
}

#[test]
fn package_policy_cannot_admit_unregistered_worlds_or_migrations() {
    let mut fixture = base();
    fixture.manifest.world = Some("chariox:app/app@1.0.1".into());
    let bytes = packed(&fixture, &[]);
    let policy = policy();
    let error = verify(&bytes, &policy).unwrap_err();
    assert_eq!(error.code, ErrorCode::IncompatibleContract);
    assert!(error.message.contains("1.0.1"));
    let bytes = packed(&base(), &[]);
    let mut no_migration = policy;
    no_migration
        .worlds
        .retain(|world| world.name != "chariox:app/migration");
    let error = verify(&bytes, &no_migration).unwrap_err();
    assert_eq!(error.code, ErrorCode::IncompatibleContract);
    assert!(error.message.contains("chariox:app/migration@1.0.0"));
}

#[test]
fn kernel_verifier_admits_the_registered_signed_migration_world() {
    let mut fixture = base();
    if let Some(actions) = fixture.manifest.ui_actions.take() {
        fixture.files.remove(&actions);
    }
    fixture.manifest.required_features = fixture.manifest.derive_features();
    let bytes = packed(&fixture, &[]);
    let policy = crate::VerificationPolicy::new(619, policy().trusted_publishers);
    assert!(matches!(
        crate::verify_app(&bytes, &policy),
        Ok(crate::VerifiedAppPackage::Wasm(_))
    ));
}

fn routing_fixture() -> Fixture {
    let mut fixture = base();
    if let Some(actions) = fixture.manifest.ui_actions.take() {
        fixture.files.remove(&actions);
    }
    fixture.manifest.world = Some(APP_WORLD_1_1.into());
    fixture.manifest.capabilities.event_routing = Some(crate::EventRouting {
        generator: "dev.chariox.github".into(),
        incoming: vec!["pull_request".into()],
        max_routes: 50,
    });
    fixture.manifest.required_features = fixture.manifest.derive_features();
    let component = fixture.manifest.runtime.entry_path().to_owned();
    fixture
        .files
        .insert(component, components::build(APP_WORLD_1_1, false));
    fixture
}

#[test]
fn an_app_with_event_routing_needs_the_minor_world_its_feature_and_its_import() {
    let routed = routing_fixture();
    assert!(routed
        .manifest
        .required_features
        .contains(&RequiredFeature::EventRouting));
    let kernel = crate::VerificationPolicy::new(1009, policy().trusted_publishers);
    assert!(matches!(
        crate::verify_app(&packed(&routed, &[]), &kernel),
        Ok(crate::VerifiedAppPackage::Wasm(_))
    ));

    // The capability without the minor world cannot be used: refused when signed.
    let mut old_world = routing_fixture();
    old_world.manifest.world = Some(APP_WORLD.into());
    assert!(old_world.manifest.validate(&Limits::default()).is_err());

    // The feature list must match what the package uses.
    let mut understated = routing_fixture();
    understated.manifest.required_features = vec![RequiredFeature::WasmComponent];
    assert!(understated.manifest.validate(&Limits::default()).is_err());

    // A 1.0.0 component under a 1.1.0 manifest world is still a valid App; the
    // import-bearing component is refused under 1.0.0 by the admission world.
    let mut mismatched = routing_fixture();
    mismatched.manifest.capabilities.event_routing = None;
    mismatched.manifest.world = Some(APP_WORLD.into());
    mismatched.manifest.required_features = mismatched.manifest.derive_features();
    let error = verify(&packed(&mismatched, &[]), &policy()).unwrap_err();
    assert_eq!(error.code, ErrorCode::ImportNotAllowed);
}

fn workspace_fixture() -> Fixture {
    let mut fixture = routing_fixture();
    fixture.manifest.capabilities.event_routing = None;
    fixture.manifest.capabilities.workspace = Some(crate::WorkspaceAccess {
        credential: "github".into(),
    });
    fixture.manifest.capabilities.network = vec![crate::NetworkDestination {
        origin: crate::WORKSPACE_ACCOUNT_ORIGIN.into(),
        methods: vec![crate::HttpMethod::Get],
        credential: Some("github".into()),
        routes: vec![crate::CredentialRoute {
            method: crate::HttpMethod::Get,
            path: "/user".into(),
            safety: crate::RouteSafety::Read,
            redirect_hosts: Vec::new(),
            graphql: None,
        }],
    }];
    fixture.manifest.required_features = fixture.manifest.derive_features();
    fixture
}

#[test]
fn an_app_with_workspace_access_needs_the_minor_world_and_its_feature() {
    let shipped = workspace_fixture();
    assert!(shipped
        .manifest
        .required_features
        .contains(&RequiredFeature::Workspace));
    assert!(!shipped
        .manifest
        .required_features
        .contains(&RequiredFeature::EventRouting));
    shipped.manifest.validate(&Limits::default()).unwrap();

    let mut old_world = workspace_fixture();
    old_world.manifest.world = Some(APP_WORLD.into());
    assert!(old_world.manifest.validate(&Limits::default()).is_err());

    let mut understated = workspace_fixture();
    understated.manifest.required_features = vec![RequiredFeature::WasmComponent];
    assert!(understated.manifest.validate(&Limits::default()).is_err());
}

fn schedules_fixture() -> Fixture {
    let mut fixture = routing_fixture();
    fixture.manifest.capabilities.event_routing = None;
    fixture.manifest.capabilities.schedules = Some(crate::ScheduleAccess {
        incoming: vec!["daily_digest".into()],
        max_schedules: 4,
    });
    fixture.manifest.required_features = fixture.manifest.derive_features();
    fixture
}

#[test]
fn an_app_with_schedules_needs_the_minor_world_its_feature_and_its_import() {
    let scheduled = schedules_fixture();
    assert!(scheduled
        .manifest
        .required_features
        .contains(&RequiredFeature::Schedules));
    assert!(!scheduled
        .manifest
        .required_features
        .contains(&RequiredFeature::EventRouting));
    let kernel = crate::VerificationPolicy::new(1024, policy().trusted_publishers);
    assert!(matches!(
        crate::verify_app(&packed(&scheduled, &[]), &kernel),
        Ok(crate::VerifiedAppPackage::Wasm(_))
    ));

    let mut old_world = schedules_fixture();
    old_world.manifest.world = Some(APP_WORLD.into());
    assert!(old_world.manifest.validate(&Limits::default()).is_err());

    let mut understated = schedules_fixture();
    understated.manifest.required_features = vec![RequiredFeature::WasmComponent];
    assert!(understated.manifest.validate(&Limits::default()).is_err());

    let mut mismatched = schedules_fixture();
    mismatched.manifest.capabilities.schedules = None;
    mismatched.manifest.world = Some(APP_WORLD.into());
    mismatched.manifest.required_features = mismatched.manifest.derive_features();
    let error = verify(&packed(&mismatched, &[]), &policy()).unwrap_err();
    assert_eq!(error.code, ErrorCode::ImportNotAllowed);
}

#[test]
fn idempotent_tool_policy_is_signed_and_defaults_to_no_retries() {
    let fixture = base();
    let original = serde_json::to_value(&fixture.manifest).unwrap();
    assert!(original.get("idempotentTools").is_none());
    let mut declared = original;
    declared["idempotentTools"] = json!(["list"]);
    let manifest: ManifestV2 =
        serde_json::from_value(declared).expect("v2 supports explicit retry declarations");
    let serialized = serde_json::to_value(&manifest).unwrap();
    assert_eq!(serialized["idempotentTools"], json!(["list"]));
}

#[test]
fn idempotent_tool_policy_rejects_undeclared_names_and_changes_signed_content() {
    let mut fixture = base();
    let original = packed(&fixture, &[]);
    let original_digest = verify(&original, &policy())
        .unwrap()
        .digests()
        .content
        .clone();
    fixture.manifest.idempotent_tools = vec!["create_todo".into()];
    let declared = packed(&fixture, &[]);
    let verified = verify(&declared, &policy()).unwrap();
    assert_ne!(verified.digests().content, original_digest);
    assert_eq!(verified.manifest().idempotent_tools, ["create_todo"]);
    fixture.manifest.idempotent_tools = vec!["absent".into()];
    assert!(pack(
        &fixture.manifest,
        &fixture.files,
        &key(),
        &[],
        &Limits::default()
    )
    .is_err());
    for names in [
        vec!["create_todo", "create_todo"],
        vec!["z", "a"],
        vec!["Bad-Name"],
    ] {
        fixture.manifest.idempotent_tools = names.into_iter().map(String::from).collect();
        assert!(fixture.manifest.validate(&Limits::default()).is_err());
    }
}

#[test]
fn generic_verifier_accepts_declared_ui_actions() {
    let fixture = base();
    let bytes = packed(&fixture, &[]);
    let generic = crate::VerificationPolicy::new(500, policy().trusted_publishers.clone());
    let verified = crate::verify_app(&bytes, &generic).unwrap();
    assert!(!crate::VerifiedApp::ui_actions(&verified).is_empty());
}

#[test]
fn generic_verifier_refuses_a_signed_unknown_required_feature() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use ed25519_dalek::Signer;
    use sha2::Digest;
    let fixture = base();
    let bytes = packed(&fixture, &[]);
    let entries = archive::parse(&bytes, &Limits::default()).unwrap();
    let mut manifest: Value = serde_json::from_slice(entries[0].data).unwrap();
    manifest["requiredFeatures"]
        .as_array_mut()
        .unwrap()
        .push(json!("future-not-advertised"));
    let inventory =
        read_inventory(entries[1].data, INTEGRITY_SCHEMA_V2, &Limits::default()).unwrap();
    let subject = signing_bytes_for(SIGNATURE_SCHEMA_V2, &manifest, &inventory).unwrap();
    let signature = json!({"key_id":manifest["publisher"]["keyId"],"algorithm":"ed25519","digest":format!("sha256:{:x}",sha2::Sha256::digest(&subject)),"value":STANDARD.encode(key().sign(&subject).to_bytes())});
    let manifest = serde_json_canonicalizer::to_vec(&manifest).unwrap();
    let signature = serde_json_canonicalizer::to_vec(&signature).unwrap();
    let mut forged = vec![
        (archive::CONTROL_PATHS[0], manifest.as_slice()),
        (archive::CONTROL_PATHS[1], entries[1].data),
        (archive::CONTROL_PATHS[2], signature.as_slice()),
    ];
    forged.extend(
        entries[3..]
            .iter()
            .map(|entry| (entry.path.as_str(), entry.data)),
    );
    let bytes = archive::encode(&forged, &Limits::default()).unwrap();
    let generic = crate::VerificationPolicy::new(500, policy().trusted_publishers.clone());
    assert_eq!(
        code(crate::verify_app(&bytes, &generic)),
        crate::ErrorCode::InvalidManifest
    );
}

fn actions_with_standing(
    effect: &str,
    standing: Value,
    properties: Value,
) -> crate::Result<Vec<UiActionDeclaration>> {
    let mut action = json!({
        "name": "merge_pull_request", "description": "Merge", "effect": effect,
        "inputSchema": {"type": "object", "additionalProperties": false, "properties": properties, "required": ["repo"]},
        "standing": standing
    });
    match effect {
        "approval" => action["approvalReason"] = json!("Merges the pull request"),
        "person_confirmed" => action["confirmationView"] = json!("preview_merge"),
        _ => {}
    }
    let document = serde_json::to_vec(&json!({"uiActions": [action]})).unwrap();
    super::ui_actions::read_ui_actions(&document, &Limits::default())
}

#[test]
fn a_standing_declaration_names_a_closed_class_and_the_required_text_property_with_the_repository()
{
    let repo = json!({"repo": {"type": "string"}, "account": {"type": "string"}});
    let declared = actions_with_standing(
        "person_confirmed",
        json!({"class": "merge", "repo": "repo", "account": "account"}),
        repo.clone(),
    )
    .unwrap();
    assert_eq!(
        declared[0].standing_use(&json!({"repo": "Owner/Name"})),
        Some(StandingUse {
            class: StandingClass::Merge,
            repo: "owner/name".into(),
            account: None
        })
    );
    assert_eq!(
        declared[0]
            .standing_use(&json!({"repo": "o/r", "account": "home"}))
            .unwrap()
            .account
            .as_deref(),
        Some("home"),
        "the account the call names"
    );
    assert_eq!(declared[0].standing_use(&json!({"other": 1})), None);
    // Only what asks can carry it, and only a class that exists.
    assert!(actions_with_standing(
        "write",
        json!({"class": "merge", "repo": "repo", "account": "account"}),
        repo.clone()
    )
    .is_err());
    assert!(actions_with_standing(
        "person_confirmed",
        json!({"class": "force_push", "repo": "repo", "account": "account"}),
        repo.clone()
    )
    .is_err());
    assert!(actions_with_standing(
        "person_confirmed",
        json!({"class": "merge", "repo": "missing", "account": "account"}),
        repo.clone()
    )
    .is_err());
    assert!(actions_with_standing(
        "person_confirmed",
        json!({"class": "merge", "repo": "repo", "account": "account"}),
        json!({"repo": {"type": "integer"}})
    )
    .is_err());
    assert!(
        actions_with_standing(
            "person_confirmed",
            json!({"class": "merge", "repo": "repo", "account": "other"}),
            repo.clone()
        )
        .is_err(),
        "the account property must be a text property of the input"
    );
    assert!(actions_with_standing(
        "person_confirmed",
        json!({"class": "merge", "repo": "repo", "account": "account", "branch": "x"}),
        repo
    )
    .is_err());
}

#[test]
fn a_standing_declaration_cannot_be_added_in_the_runtime_registration() {
    let signed: UiActionDeclaration = serde_json::from_value(json!({
        "name":"merge_pull_request", "description":"Merge", "inputSchema":{"type":"object"},
        "effect":"person_confirmed", "confirmationView":"preview_merge"
    }))
    .unwrap();
    let mut registered = signed.clone();
    registered.standing = Some(StandingDeclaration {
        class: StandingClass::Merge,
        repo: Some("repo".into()),
        account: "account".into(),
    });
    assert!(matches!(
        check_registration(&[signed], &registered),
        Err(UiActionMismatch::Differs {
            field: UiActionField::Standing,
            ..
        })
    ));
}

fn node_fixture() -> Fixture {
    let mut fixture = base();
    fixture.files.remove("runtime/app.wasm");
    fixture.files.remove("migrations/001.wasm");
    fixture.files.insert(
        "runtime/index.mjs".into(),
        b"export default { tools: { create_todo: async (input) => ({ created: input }) } };\n"
            .to_vec(),
    );
    fixture.manifest.world = None;
    fixture.manifest.broker_contract = Some(BROKER_CONTRACT_1_0.into());
    fixture.manifest.runtime = RuntimeV2::Node {
        entry: "runtime/index.mjs".into(),
    };
    fixture.manifest.migrations = None;
    fixture.manifest.build = Build {
        language: "typescript".into(),
        toolchain: "node-22-lts".into(),
        sdk_version: "0.2.0".into(),
    };
    fixture.manifest.required_features = fixture.manifest.derive_features();
    fixture
}

fn node_policy() -> PolicyV2 {
    let mut policy = policy();
    policy.kernel_features.insert(RequiredFeature::NodeV8);
    policy.kernel_features.insert(RequiredFeature::EventRouting);
    policy.kernel_features.insert(RequiredFeature::Workspace);
    policy
        .kernel_features
        .insert(RequiredFeature::CredentialedHttp);
    policy
}

#[test]
fn node_v2_package_shares_signing_subject_reviews_display_ui_actions_and_idempotent_tools() {
    let mut fixture = node_fixture();
    fixture.manifest.display_name = Some("Todo Node".into());
    fixture.manifest.idempotent_tools = vec!["create_todo".into()];
    let manifest_json = serde_json::to_value(&fixture.manifest).unwrap();
    assert_eq!(
        manifest_json["runtime"],
        json!({"engine": "node", "entry": "runtime/index.mjs"})
    );
    assert_eq!(manifest_json["brokerContract"], json!("1.0.0"));
    assert!(manifest_json.get("world").is_none());
    assert!(fixture
        .manifest
        .required_features
        .contains(&RequiredFeature::NodeV8));
    assert!(!fixture
        .manifest
        .required_features
        .contains(&RequiredFeature::WasmComponent));

    let without_review = packed(&fixture, &[]);
    let with_review = packed(&fixture, &["reviewer-a"]);
    let verified_plain = verify(&without_review, &node_policy()).unwrap();
    let verified_reviewed = verify(&with_review, &node_policy()).unwrap();

    assert_eq!(
        verified_plain.digests().content,
        verified_reviewed.digests().content
    );
    assert_eq!(
        verified_plain.digests().publisher_archive,
        verified_reviewed.digests().publisher_archive
    );
    assert_ne!(
        verified_plain.digests().delivered,
        verified_reviewed.digests().delivered
    );
    assert_eq!(verified_reviewed.reviews().len(), 1);
    assert_eq!(
        verified_plain.manifest().display_name.as_deref(),
        Some("Todo Node")
    );
    assert_eq!(verified_plain.manifest().idempotent_tools, ["create_todo"]);
    assert!(!verified_plain.ui_actions().is_empty());

    // Kernel's verify_app accepts Node v2 packages with the same publisher policy.
    let kernel = crate::VerificationPolicy::new(1009, policy().trusted_publishers);
    let verified_app = crate::verify_app(&without_review, &kernel).unwrap();
    assert!(matches!(verified_app, crate::VerifiedAppPackage::Wasm(_)));
}

#[test]
fn node_v2_manifest_validates_entry_broker_contract_world_exclusivity_and_features() {
    // Missing brokerContract on Node runtime.
    let mut missing_contract = node_fixture();
    missing_contract.manifest.broker_contract = None;
    assert_eq!(
        missing_contract
            .manifest
            .validate(&Limits::default())
            .unwrap_err()
            .code,
        ErrorCode::InvalidManifest
    );

    // Specifying world on Node runtime is rejected.
    let mut with_world = node_fixture();
    with_world.manifest.world = Some(APP_WORLD.into());
    assert_eq!(
        with_world
            .manifest
            .validate(&Limits::default())
            .unwrap_err()
            .code,
        ErrorCode::InvalidManifest
    );

    // Specifying brokerContract on WASM runtime is rejected.
    let mut wasm_with_contract = base();
    wasm_with_contract.manifest.broker_contract = Some(BROKER_CONTRACT_1_0.into());
    assert_eq!(
        wasm_with_contract
            .manifest
            .validate(&Limits::default())
            .unwrap_err()
            .code,
        ErrorCode::InvalidManifest
    );

    // Unsupported brokerContract version is rejected.
    let mut bad_contract = node_fixture();
    bad_contract.manifest.broker_contract = Some("2.0.0".into());
    assert_eq!(
        bad_contract
            .manifest
            .validate(&Limits::default())
            .unwrap_err()
            .code,
        ErrorCode::InvalidManifest
    );

    // Entry outside runtime/ or wrong extension (.wasm, .node, .ts) is rejected.
    for (bad_entry, expected_code) in [
        ("index.mjs", ErrorCode::InvalidManifest),
        ("ui/index.mjs", ErrorCode::InvalidManifest),
        ("runtime/app.wasm", ErrorCode::InvalidManifest),
        ("runtime/native.node", ErrorCode::InvalidManifest),
        ("runtime/index.ts", ErrorCode::InvalidManifest),
        ("runtime/../escape.mjs", ErrorCode::InvalidPath),
    ] {
        let mut bad = node_fixture();
        bad.manifest.runtime = RuntimeV2::Node {
            entry: bad_entry.into(),
        };
        assert_eq!(
            bad.manifest.validate(&Limits::default()).unwrap_err().code,
            expected_code,
            "entry `{bad_entry}` should be rejected"
        );
    }

    // `.js` inside runtime/ is accepted as well as `.mjs`.
    let mut js_entry = node_fixture();
    js_entry.files.remove("runtime/index.mjs");
    js_entry
        .files
        .insert("runtime/index.js".into(), b"export default {};\n".to_vec());
    js_entry.manifest.runtime = RuntimeV2::Node {
        entry: "runtime/index.js".into(),
    };
    let bytes = packed(&js_entry, &[]);
    assert!(verify(&bytes, &node_policy()).is_ok());

    // Tagged union rejects mismatched fields in JSON (`engine: "node"` with `component`, or `engine: "wasm"` with `entry`).
    let mut json_node = serde_json::to_value(&node_fixture().manifest).unwrap();
    json_node["runtime"] = json!({"engine": "node", "component": "runtime/index.mjs"});
    assert!(serde_json::from_value::<ManifestV2>(json_node).is_err());

    let mut json_wasm = serde_json::to_value(&base().manifest).unwrap();
    json_wasm["runtime"] = json!({"engine": "wasm", "entry": "runtime/app.wasm"});
    assert!(serde_json::from_value::<ManifestV2>(json_wasm).is_err());

    // Kernel without RequiredFeature::NodeV8 refuses a Node v2 package.
    let bytes = packed(&node_fixture(), &[]);
    let err = verify(&bytes, &policy()).unwrap_err();
    assert_eq!(err.code, ErrorCode::IncompatibleProtocol);
    assert!(err.message.contains("node-v8"), "{}", err.message);

    // Policy that drops brokerContract 1.1.0 refuses a 1.1.0 Node package.
    let mut v11 = node_fixture();
    v11.manifest.broker_contract = Some(BROKER_CONTRACT_1_1.into());
    v11.manifest.capabilities.event_routing = Some(crate::EventRouting {
        generator: "dev.chariox.github".into(),
        incoming: vec!["pull_request".into()],
        max_routes: 10,
    });
    v11.manifest.required_features = v11.manifest.derive_features();
    let v11_bytes = packed(&v11, &[]);
    assert!(verify(&v11_bytes, &node_policy()).is_ok());
    let mut only_1_0 = node_policy();
    only_1_0.broker_contracts = vec![BROKER_CONTRACT_1_0.into()];
    assert_eq!(
        verify(&v11_bytes, &only_1_0).unwrap_err().code,
        ErrorCode::IncompatibleContract
    );

    // 1.1.0 capabilities under brokerContract 1.0.0 are rejected.
    let mut bad_1_0 = v11;
    bad_1_0.manifest.broker_contract = Some(BROKER_CONTRACT_1_0.into());
    assert_eq!(
        bad_1_0
            .manifest
            .validate(&Limits::default())
            .unwrap_err()
            .code,
        ErrorCode::InvalidManifest
    );

    // Native `.node` addons are rejected at pack time and non-UTF-8 entry payloads at verify time.
    let mut with_addon = node_fixture();
    with_addon
        .files
        .insert("runtime/evil.node".into(), b"\x7fELF".to_vec());
    assert_eq!(
        pack(
            &with_addon.manifest,
            &with_addon.files,
            &key(),
            &[],
            &Limits::default()
        )
        .unwrap_err()
        .code,
        ErrorCode::UnsupportedFeature
    );

    let mut invalid_utf8 = node_fixture();
    invalid_utf8
        .files
        .insert("runtime/index.mjs".into(), vec![0xff, 0xfe, 0x00]);
    assert_eq!(
        verify(&packed(&invalid_utf8, &[]), &node_policy())
            .unwrap_err()
            .code,
        ErrorCode::InvalidComponent
    );
}
