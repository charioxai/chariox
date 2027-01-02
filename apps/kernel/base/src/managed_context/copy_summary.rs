// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Keep only display names from the package. A retry uses the same inventory
//! even if the source's files or connections have changed in the meantime.
use crate::managed_context::kernel::KernelExtensionDependency;
use crate::managed_context::package::{
    ManagedContextPackageEventConnections, ManagedContextPackageKernel,
};

pub(super) fn append_names(
    names: &mut Vec<String>,
    kernel: &ManagedContextPackageKernel,
    connections: &ManagedContextPackageEventConnections,
) {
    if let ManagedContextPackageKernel::FromKernel(snapshot) = kernel {
        for dependency in &snapshot.payload.dependencies {
            match dependency {
                KernelExtensionDependency::UserRules { .. } => names.push("user-rules.md".into()),
                KernelExtensionDependency::Environment { name, .. }
                | KernelExtensionDependency::UserConnectorAdapter { name, .. }
                | KernelExtensionDependency::BundledConnectorAdapter { name, .. } => {
                    names.push(name.clone())
                }
                KernelExtensionDependency::Credential { .. } => {}
            }
        }
        names.extend(
            snapshot
                .payload
                .extensions
                .iter()
                .map(|package| package.name.clone()),
        );
    }
    if let ManagedContextPackageEventConnections::Selected { records } = connections {
        names.extend(records.iter().map(|record| record.copy_name()));
    }
}

pub(super) fn describe(names: &[String], target: &str) -> Option<String> {
    (!names.is_empty()).then(|| format!("{} copied to {target}", names.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exported_connections_are_named() {
        let connection = serde_json::from_value(serde_json::json!({
            "generatorId": "dev.chariox.github",
            "connectionId": "unpublished-id",
            "eventOwnerId": "never-display-this",
            "status": crate::local::EventConnectionStatus::Ready
        }))
        .unwrap();
        let mut names = Vec::new();
        append_names(
            &mut names,
            &ManagedContextPackageKernel::Empty,
            &ManagedContextPackageEventConnections::None,
        );
        assert!(describe(&names, "Studio").is_none());
        append_names(
            &mut names,
            &ManagedContextPackageKernel::Empty,
            &ManagedContextPackageEventConnections::Selected {
                records: vec![connection],
            },
        );
        assert_eq!(
            describe(&names, "Studio").as_deref(),
            Some("GitHub connection copied to Studio")
        );
    }
}
