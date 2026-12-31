//! The shared release path accepts only proofs created by either verifier.
//! Version-specific signing and runtime contracts stay in their own modules.
use crate::{
    v2, Capabilities, Declarations, Manifest, Migrations, TrustedPublisher, Ui, VerifiedPackage,
};

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::VerifiedPackage<'_> {}
    impl Sealed for super::v2::VerifiedPackageV2<'_> {}
    impl Sealed for super::VerifiedAppPackage<'_> {}
}

pub struct ManifestRef<'a> {
    pub app_id: &'a String,
    pub version: &'a String,
    pub capabilities: &'a Capabilities,
    pub ui: Option<&'a Ui>,
    pub migrations: &'a Option<Migrations>,
}

#[derive(Clone)]
#[allow(
    clippy::large_enum_variant,
    reason = "Both variants are bounded release manifests; keep them inline alongside VerifiedAppPackage"
)]
pub enum ReleaseManifest {
    Node(Manifest),
    Wasm(v2::ManifestV2),
}
impl ReleaseManifest {
    pub fn node(&self) -> Option<&Manifest> {
        match self {
            Self::Node(manifest) => Some(manifest),
            Self::Wasm(_) => None,
        }
    }
    pub fn wasm(&self) -> Option<&v2::ManifestV2> {
        match self {
            Self::Wasm(manifest) => Some(manifest),
            Self::Node(_) => None,
        }
    }
}

pub trait VerifiedApp: sealed::Sealed {
    fn manifest(&self) -> ManifestRef<'_>;
    fn release_manifest(&self) -> ReleaseManifest;
    fn signer(&self) -> &TrustedPublisher;
    fn declarations(&self) -> &Declarations;
    fn package_digest(&self) -> &str;
    fn files(&self) -> impl Iterator<Item = (&str, &[u8])>;
    fn ui_actions(&self) -> Vec<v2::UiActionDeclaration>;
    /// What the App says its actions do; a v1 package cannot, so it has one group for all.
    fn agent_actions(&self) -> Vec<v2::AgentActionGroup>;
}

macro_rules! proof {
    ($ty:ty, $variant:ident, $ui:expr, $ui_actions:expr, $agent_actions:expr) => {
        impl VerifiedApp for $ty {
            fn manifest(&self) -> ManifestRef<'_> {
                let manifest = self.manifest();
                ManifestRef {
                    app_id: &manifest.app_id,
                    version: &manifest.version,
                    capabilities: &manifest.capabilities,
                    ui: ($ui)(manifest),
                    migrations: &manifest.migrations,
                }
            }
            fn release_manifest(&self) -> ReleaseManifest {
                ReleaseManifest::$variant(self.manifest().clone())
            }
            fn signer(&self) -> &TrustedPublisher {
                self.signer()
            }
            fn declarations(&self) -> &Declarations {
                self.declarations()
            }
            fn package_digest(&self) -> &str {
                self.package_digest()
            }
            fn files(&self) -> impl Iterator<Item = (&str, &[u8])> {
                self.files()
            }
            fn ui_actions(&self) -> Vec<v2::UiActionDeclaration> {
                ($ui_actions)(self)
            }
            fn agent_actions(&self) -> Vec<v2::AgentActionGroup> {
                ($agent_actions)(self)
            }
        }
    };
}
fn v1_ui(manifest: &Manifest) -> Option<&Ui> {
    Some(&manifest.ui)
}
fn v2_ui(manifest: &v2::ManifestV2) -> Option<&Ui> {
    manifest.ui.as_ref()
}
fn undeclared_group(package: &VerifiedPackage<'_>) -> Vec<v2::AgentActionGroup> {
    let tools = &package.declarations().tools;
    v2::AgentActionGroup::undeclared(tools.iter().map(|tool| tool.name.as_str()))
}
proof!(
    VerifiedPackage<'_>,
    Node,
    v1_ui,
    |_: &VerifiedPackage<'_>| Vec::new(),
    undeclared_group
);
proof!(
    v2::VerifiedPackageV2<'_>,
    Wasm,
    v2_ui,
    |package: &v2::VerifiedPackageV2<'_>| package.ui_actions().to_vec(),
    |package: &v2::VerifiedPackageV2<'_>| package.manifest().agent_actions.clone()
);

#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "Both variants are bounded preparation proofs; keep their similarly sized manifests inline"
)]
pub enum VerifiedAppPackage<'a> {
    Node(VerifiedPackage<'a>),
    Wasm(v2::VerifiedPackageV2<'a>),
}
impl VerifiedApp for VerifiedAppPackage<'_> {
    fn ui_actions(&self) -> Vec<v2::UiActionDeclaration> {
        match self {
            Self::Node(_) => Vec::new(),
            Self::Wasm(package) => package.ui_actions().to_vec(),
        }
    }
    fn agent_actions(&self) -> Vec<v2::AgentActionGroup> {
        match self {
            Self::Node(package) => undeclared_group(package),
            Self::Wasm(package) => package.manifest().agent_actions.clone(),
        }
    }
    fn manifest(&self) -> ManifestRef<'_> {
        match self {
            Self::Node(package) => VerifiedApp::manifest(package),
            Self::Wasm(package) => VerifiedApp::manifest(package),
        }
    }
    fn release_manifest(&self) -> ReleaseManifest {
        match self {
            Self::Node(package) => package.release_manifest(),
            Self::Wasm(package) => package.release_manifest(),
        }
    }
    fn signer(&self) -> &TrustedPublisher {
        match self {
            Self::Node(package) => package.signer(),
            Self::Wasm(package) => package.signer(),
        }
    }
    fn declarations(&self) -> &Declarations {
        match self {
            Self::Node(package) => package.declarations(),
            Self::Wasm(package) => package.declarations(),
        }
    }
    fn package_digest(&self) -> &str {
        match self {
            Self::Node(package) => package.package_digest(),
            Self::Wasm(package) => &package.digests().delivered,
        }
    }
    fn files(&self) -> impl Iterator<Item = (&str, &[u8])> {
        let files: Box<dyn Iterator<Item = (&str, &[u8])> + '_> = match self {
            Self::Node(package) => Box::new(package.files()),
            Self::Wasm(package) => Box::new(package.files()),
        };
        files
    }
}

/// A bounded claim for selecting enrolled trust, never an executable proof.
pub fn inspect_publisher(bytes: &[u8], limits: &crate::Limits) -> crate::Result<crate::Publisher> {
    Ok(match inspect_manifest(bytes, limits)? {
        ReleaseManifest::Node(manifest) => manifest.publisher,
        ReleaseManifest::Wasm(manifest) => manifest.publisher,
    })
}

/// Bounded metadata inspection, never signature or execution authority.
/// Retained archive digests let the supervisor select storage for deletion
/// even after a publisher has been revoked.
pub fn inspect_manifest(bytes: &[u8], limits: &crate::Limits) -> crate::Result<ReleaseManifest> {
    inspect_manifest_and_actions(bytes, limits).map(|(manifest, _)| manifest)
}

/// Bounded metadata inspection of both the manifest and declared actions (when present),
/// without enforcing the active contract floor so older installed packages remain readable.
pub fn inspect_manifest_and_actions(
    bytes: &[u8],
    limits: &crate::Limits,
) -> crate::Result<(ReleaseManifest, Vec<crate::ActionDeclaration>)> {
    let entries = crate::archive::parse(bytes, limits)?;
    let value: serde_json::Value = crate::json::read_json(
        entries[0].data,
        limits.max_metadata_bytes,
        limits,
        crate::ErrorCode::InvalidManifest,
        true,
    )?;
    let manifest = match value["schema"].as_str() {
        Some(v2::APP_SCHEMA_V2) => {
            let manifest: v2::ManifestV2 = serde_json::from_value(value).map_err(|_| {
                crate::PackageError::new(
                    crate::ErrorCode::InvalidManifest,
                    "manifest does not match chariox.app.v2",
                )
            })?;
            manifest.validate(limits)?;
            ReleaseManifest::Wasm(manifest)
        }
        Some(crate::APP_SCHEMA) => {
            ReleaseManifest::Node(crate::inspect_untrusted(bytes, limits)?.manifest)
        }
        _ => {
            return Err(crate::PackageError::new(
                crate::ErrorCode::IncompatibleContract,
                "unsupported App package schema; rebuild as chariox.app.v2",
            ))
        }
    };
    let actions_path = match &manifest {
        ReleaseManifest::Node(m) => m.actions.as_deref(),
        ReleaseManifest::Wasm(m) => m.actions.as_deref(),
    };
    let actions = match actions_path {
        Some(path) => {
            let entry = entries
                .iter()
                .find(|entry| entry.path == path)
                .ok_or_else(|| {
                    crate::PackageError::new(
                        crate::ErrorCode::MissingEntry,
                        "missing actions declaration file",
                    )
                })?;
            crate::declarations::read_actions_document(entry.data, limits)?
        }
        None => Vec::new(),
    };
    Ok((manifest, actions))
}

/// Features this kernel wires and enforces for v2 App packages.
///
/// `RequiredFeature::Voice` is intentionally omitted until the kernel wires
/// the `Voice` protocol, App voice setup gating, and App voice host APIs so
/// installation never promises an unwired capability.
pub(crate) fn supported_v2_kernel_features() -> std::collections::BTreeSet<v2::RequiredFeature> {
    [
        v2::RequiredFeature::WasmComponent,
        v2::RequiredFeature::NodeV8,
        v2::RequiredFeature::UiActions,
        v2::RequiredFeature::AgentPanel,
        v2::RequiredFeature::Connections,
        v2::RequiredFeature::DirectedEvents,
        v2::RequiredFeature::CredentialedHttp,
        v2::RequiredFeature::EventRouting,
        v2::RequiredFeature::Schedules,
        v2::RequiredFeature::Workspace,
        v2::RequiredFeature::TcpTls,
    ]
    .into()
}

/// Restart reads retain v1 while P1 ports the installed Apps. New v2 installs
/// and restarts use exactly the same publisher policy and signature verifier.
pub fn verify_app<'a>(
    bytes: &'a [u8],
    policy: &crate::VerificationPolicy,
) -> crate::Result<VerifiedAppPackage<'a>> {
    let entries = crate::archive::parse(bytes, &policy.limits)?;
    let value: serde_json::Value = crate::json::read_json(
        entries[0].data,
        policy.limits.max_metadata_bytes,
        &policy.limits,
        crate::ErrorCode::InvalidManifest,
        true,
    )?;
    if value["schema"] == v2::APP_SCHEMA_V2 {
        let mut v2_policy = v2::PolicyV2::new(
            supported_v2_kernel_features(),
            [("chariox:app/app", 1), ("chariox:app/migration", 0)]
                .map(|(name, minor)| v2::SupportedWorld {
                    name: name.into(),
                    major: 1,
                    minor,
                })
                .into(),
            policy.trusted_publishers.clone(),
        );
        v2_policy.limits = policy.limits.clone();
        v2_policy.resource_policies = policy.resource_policies.clone();
        v2::verify(bytes, &v2_policy).map(VerifiedAppPackage::Wasm)
    } else {
        crate::verify(bytes, policy).map(VerifiedAppPackage::Node)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ed25519_dalek::SigningKey;

    use super::*;
    use crate::{ErrorCode, Limits, VerificationPolicy, VoiceCapability};

    fn signed_v2_package(voice: Vec<VoiceCapability>) -> (Vec<u8>, VerificationPolicy) {
        let key = SigningKey::from_bytes(&[41; 32]);
        let mut manifest: v2::ManifestV2 = serde_json::from_value(serde_json::json!({
            "schema": v2::APP_SCHEMA_V2,
            "appId": "com.example.voice.probe",
            "version": "1.0.0",
            "publisher": { "id": "com.example", "keyId": "publisher-1", "name": "Example" },
            "appContractVersion": 3,
            "resourcePolicy": "chariox.app.resources.v1",
            "brokerContract": "1.0.0",
            "requiredFeatures": ["node-v8"],
            "runtime": { "engine": "node", "entry": "runtime/index.mjs" },
            "build": { "language": "javascript", "toolchain": "node-lts@22", "sdkVersion": "0.1.0" },
            "ui": { "entry": "ui/index.html" },
            "capabilities": { "voice": voice }
        }))
        .unwrap();
        manifest.required_features = manifest.derive_features();
        let files = BTreeMap::from([
            (
                "runtime/index.mjs".into(),
                b"export default { register() {} };\n".to_vec(),
            ),
            ("ui/index.html".into(), b"<!doctype html>".to_vec()),
        ]);
        let bytes = v2::pack(&manifest, &files, &key, &[], &Limits::default()).unwrap();
        let policy = VerificationPolicy::new(
            1039,
            vec![TrustedPublisher {
                publisher_id: "com.example".into(),
                key_id: "publisher-1".into(),
                public_key: key.verifying_key(),
            }],
        );
        (bytes, policy)
    }

    #[test]
    fn verify_app_refuses_unwired_voice_capabilities_while_accepting_non_voice_apps() {
        let (non_voice_bytes, non_voice_policy) = signed_v2_package(Vec::new());
        let verified = verify_app(&non_voice_bytes, &non_voice_policy).unwrap();
        assert!(verified.manifest().capabilities.voice.is_empty());

        for declared in [
            vec![VoiceCapability::Duplex],
            vec![VoiceCapability::Listen, VoiceCapability::Speak],
        ] {
            let (voice_bytes, voice_policy) = signed_v2_package(declared);
            let error = match verify_app(&voice_bytes, &voice_policy) {
                Ok(_) => panic!("verify_app must refuse unwired capabilities.voice"),
                Err(error) => error,
            };
            assert_eq!(error.code, ErrorCode::IncompatibleProtocol);
            assert!(
                error.message.contains("\"voice\""),
                "unexpected error message: {}",
                error.message
            );
        }
    }
}
