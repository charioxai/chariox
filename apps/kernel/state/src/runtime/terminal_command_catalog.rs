use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::error::DaemonError;
use crate::local::{
    LocalDaemonResponse, TerminalCommandCatalog, TerminalCommandCatalogExecutionTarget,
    TerminalCommandCatalogNode, TerminalCommandCatalogNodeKind, TerminalCommandCatalogSurface,
};

const CATALOG_JSON_FRAGMENTS: &[(&str, &str)] = &[
    (
        "core",
        include_str!("../../../src/runtime/terminal_command_catalog/catalog/core.json"),
    ),
    (
        "extensions",
        include_str!("../../../src/runtime/terminal_command_catalog/catalog/extensions.json"),
    ),
    (
        "workflow",
        include_str!("../../../src/runtime/terminal_command_catalog/catalog/workflow.json"),
    ),
    (
        "notifications",
        include_str!("../../../src/runtime/terminal_command_catalog/catalog/notifications.json"),
    ),
    (
        "workspace",
        include_str!("../../../src/runtime/terminal_command_catalog/catalog/workspace.json"),
    ),
    (
        "provider",
        include_str!("../../../src/runtime/terminal_command_catalog/catalog/provider.json"),
    ),
    (
        "apps",
        include_str!("../../../src/runtime/terminal_command_catalog/catalog/apps.json"),
    ),
];

#[derive(Debug, Deserialize)]
struct RawCommandNode {
    id: String,
    label: String,
    description: String,
    value: String,
    #[serde(default)]
    search_aliases: Vec<String>,
    #[serde(default)]
    intents: Vec<String>,
    #[serde(default)]
    examples: Vec<String>,
    #[serde(default)]
    kind: Option<TerminalCommandCatalogNodeKind>,
    #[serde(default)]
    execution_target: Option<TerminalCommandCatalogExecutionTarget>,
    #[serde(default)]
    surfaces: Vec<TerminalCommandCatalogSurface>,
    #[serde(default)]
    dynamic_source: Option<String>,
    #[serde(default)]
    children: Vec<RawCommandNode>,
}

fn retire_workspace_sync_commands(nodes: &mut Vec<RawCommandNode>) {
    nodes.retain(|node| {
        !node.value.starts_with("/workspace sync")
            && !node.value.starts_with("/config workspace-live-sync")
    });
    for node in nodes {
        retire_workspace_sync_commands(&mut node.children);
        node.search_aliases
            .retain(|alias| !alias.to_lowercase().contains("live sync"));
        node.description = node
            .description
            .replace(", live sync,", ",")
            .replace(", and live sync readiness", " readiness");
    }
}

pub fn terminal_command_catalog_response() -> Result<LocalDaemonResponse, DaemonError> {
    Ok(LocalDaemonResponse::TerminalCommandCatalog {
        catalog: terminal_command_catalog()?,
    })
}

pub fn terminal_command_catalog() -> Result<TerminalCommandCatalog, DaemonError> {
    let mut raw = Vec::new();
    for (name, source) in CATALOG_JSON_FRAGMENTS {
        let mut fragment =
            serde_json::from_str::<Vec<RawCommandNode>>(source).map_err(|error| {
                DaemonError::LocalTransport {
                    operation: "terminal_command_catalog.parse",
                    message: format!("{name}: {error}"),
                }
            })?;
        raw.append(&mut fragment);
    }
    // MP-08 OWNER-20: retain the discontinued implementation/catalog source,
    // but omit its commands and help from every client projection.
    retire_workspace_sync_commands(&mut raw);
    let nodes = raw.into_iter().map(enrich_node).collect::<Vec<_>>();
    let revision = catalog_revision(&nodes)?;
    Ok(TerminalCommandCatalog { revision, nodes })
}

fn enrich_node(raw: RawCommandNode) -> TerminalCommandCatalogNode {
    let children = raw
        .children
        .into_iter()
        .map(enrich_node)
        .collect::<Vec<_>>();
    let kind = raw
        .kind
        .unwrap_or_else(|| infer_kind(&raw.id, &raw.value, &children));
    let execution_target = raw
        .execution_target
        .unwrap_or_else(|| infer_execution_target(&kind, &raw.id));
    let surfaces = if raw.surfaces.is_empty() {
        vec![TerminalCommandCatalogSurface::Session]
    } else {
        raw.surfaces
    };
    let dynamic_source = raw.dynamic_source.or_else(|| infer_dynamic_source(&raw.id));
    TerminalCommandCatalogNode {
        id: raw.id,
        label: raw.label,
        description: raw.description,
        value: raw.value,
        kind,
        execution_target,
        surfaces,
        search_aliases: raw.search_aliases,
        intents: raw.intents,
        examples: raw.examples,
        dynamic_source,
        children,
    }
}

fn infer_kind(
    id: &str,
    value: &str,
    children: &[TerminalCommandCatalogNode],
) -> TerminalCommandCatalogNodeKind {
    if id == "meta" {
        return TerminalCommandCatalogNodeKind::PromptPrefix;
    }
    if matches!(
        id,
        "provider" | "account" | "model" | "variant" | "mode" | "permissions" | "view"
    ) {
        return TerminalCommandCatalogNodeKind::Dynamic;
    }
    if !children.is_empty() || value.ends_with(' ') {
        return TerminalCommandCatalogNodeKind::Group;
    }
    TerminalCommandCatalogNodeKind::Command
}

fn infer_execution_target(
    kind: &TerminalCommandCatalogNodeKind,
    id: &str,
) -> TerminalCommandCatalogExecutionTarget {
    if *kind == TerminalCommandCatalogNodeKind::PromptPrefix {
        return TerminalCommandCatalogExecutionTarget::PromptPrefix;
    }
    if matches!(
        id,
        "view" | "view-split" | "view-individual" | "exit" | "quit"
    ) {
        return TerminalCommandCatalogExecutionTarget::TerminalLocal;
    }
    TerminalCommandCatalogExecutionTarget::Kernel
}

fn infer_dynamic_source(id: &str) -> Option<String> {
    match id {
        "provider" => Some("provider_catalog.providers".to_string()),
        "account" => Some("provider_accounts.profiles".to_string()),
        "model" => Some("provider_catalog.models".to_string()),
        "variant" => Some("provider_catalog.variants".to_string()),
        "mode" => Some("session_config.modes".to_string()),
        "permissions" => Some("session_config.permissions".to_string()),
        "view" => Some("terminal.views".to_string()),
        _ => None,
    }
}

fn catalog_revision(nodes: &[TerminalCommandCatalogNode]) -> Result<String, DaemonError> {
    let serialized = serde_json::to_vec(nodes).map_err(|error| DaemonError::LocalTransport {
        operation: "terminal_command_catalog.revision",
        message: error.to_string(),
    })?;
    let hash = Sha256::digest(serialized);
    Ok(format!("sha256:{hash:x}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect<'a>(
        nodes: &'a [TerminalCommandCatalogNode],
        out: &mut Vec<&'a TerminalCommandCatalogNode>,
    ) {
        for node in nodes {
            out.push(node);
            collect(&node.children, out);
        }
    }

    // MP-08 / MP-10 / MP-11: SV-01 must not complete Skills to Extensions.
    #[test]
    fn terminal_command_catalog_separates_skills_from_extensions() {
        let catalog = terminal_command_catalog().unwrap();
        let skills = catalog
            .nodes
            .iter()
            .find(|node| node.id == "skills")
            .unwrap();
        assert_eq!(skills.value, "/skills ");
        assert!(skills
            .children
            .iter()
            .any(|node| node.value == "/skills from "));
        let mut nodes = Vec::new();
        collect(&catalog.nodes, &mut nodes);
        assert!(!nodes.iter().any(|node| node.value.starts_with("/skill ")
            || node.value.starts_with("/extension grants skill")));
        assert!(nodes
            .iter()
            .any(|node| node.value == "/extension grants mcp "));
    }

    #[test]
    fn terminal_command_catalog_includes_meta_prompt_prefix() {
        let catalog = terminal_command_catalog().expect("catalog should load");
        let mut nodes = Vec::new();
        collect(&catalog.nodes, &mut nodes);

        let meta = nodes
            .into_iter()
            .find(|node| node.id == "meta")
            .expect("meta command should be present");
        assert_eq!(meta.value, "/meta ");
        assert_eq!(meta.kind, TerminalCommandCatalogNodeKind::PromptPrefix);
        assert_eq!(
            meta.execution_target,
            TerminalCommandCatalogExecutionTarget::PromptPrefix
        );
        assert!(catalog.revision.starts_with("sha256:"));
    }

    #[test]
    fn terminal_command_catalog_marks_dynamic_roots() {
        let catalog = terminal_command_catalog().expect("catalog should load");
        let provider = catalog
            .nodes
            .iter()
            .find(|node| node.id == "provider")
            .expect("provider command should be present");

        assert_eq!(provider.kind, TerminalCommandCatalogNodeKind::Dynamic);
        assert_eq!(
            provider.dynamic_source.as_deref(),
            Some("provider_catalog.providers")
        );
        for (id, source) in [
            ("mode", "session_config.modes"),
            ("permissions", "session_config.permissions"),
        ] {
            let node = catalog
                .nodes
                .iter()
                .find(|node| node.id == id)
                .unwrap_or_else(|| panic!("{id} command should be present"));
            assert_eq!(node.kind, TerminalCommandCatalogNodeKind::Dynamic);
            assert_eq!(node.dynamic_source.as_deref(), Some(source));
            assert_eq!(
                node.surfaces,
                vec![
                    TerminalCommandCatalogSurface::Session,
                    TerminalCommandCatalogSurface::RoomList,
                ]
            );
        }
    }

    #[test]
    fn terminal_command_catalog_lists_app_install_as_an_exact_session_command() {
        let catalog = terminal_command_catalog().expect("catalog should load");
        let mut nodes = Vec::new();
        collect(&catalog.nodes, &mut nodes);
        let install = nodes
            .into_iter()
            .find(|node| node.id == "app-install")
            .expect("app install should be present");

        // No trailing space: an exact `/app install` submits (the web opens its
        // package picker) instead of completing to the `/app` group.
        assert_eq!(install.value, "/app install");
        assert_eq!(install.kind, TerminalCommandCatalogNodeKind::Command);
        assert_eq!(
            install.execution_target,
            TerminalCommandCatalogExecutionTarget::TerminalLocal
        );
        assert_eq!(
            install.surfaces,
            vec![TerminalCommandCatalogSurface::Session]
        );
    }

    #[test]
    fn terminal_command_catalog_registers_workflow_trigger_lifecycle() {
        let catalog = terminal_command_catalog().expect("catalog should load");
        let workflow = catalog
            .nodes
            .iter()
            .find(|node| node.id == "workflow")
            .expect("workflow command should be present");
        let trigger = workflow
            .children
            .iter()
            .find(|node| node.id == "workflow-trigger")
            .expect("workflow trigger commands should be present");

        // MP-08 / MP-10: source settings must be discoverable beside subscriptions.
        let settings = workflow
            .children
            .iter()
            .find(|node| node.id == "workflow-notifications")
            .expect("workflow notification settings should be present");
        assert_eq!(
            settings
                .children
                .iter()
                .map(|node| node.value.as_str())
                .collect::<Vec<_>>(),
            vec![
                "/workflow notifications on ",
                "/workflow notifications off "
            ]
        );
        assert_eq!(trigger.value, "/workflow trigger ");
        assert_eq!(
            trigger
                .children
                .iter()
                .map(|node| node.value.as_str())
                .collect::<Vec<_>>(),
            vec![
                "/workflow trigger list",
                "/workflow trigger notification ",
                "/workflow trigger create ",
                "/workflow trigger show ",
                "/workflow trigger export ",
                "/workflow trigger config ",
                "/workflow trigger event ",
                "/workflow trigger disable ",
            ]
        );
    }

    /// Every `/app` subcommand a terminal runs has its own entry, so the
    /// palette offers it as typed instead of a neighbour whose description
    /// mentions it (`/app dev stop` used to select `/app dev `).
    #[test]
    fn terminal_command_catalog_lists_every_app_subcommand_the_terminals_run() {
        let catalog = terminal_command_catalog().expect("catalog should load");
        let mut nodes = Vec::new();
        collect(&catalog.nodes, &mut nodes);
        let node = |id: &str| {
            *nodes
                .iter()
                .find(|node| node.id == id)
                .unwrap_or_else(|| panic!("{id} should be present"))
        };
        use TerminalCommandCatalogExecutionTarget::{Kernel, TerminalLocal};
        use TerminalCommandCatalogSurface::{RoomList, Session};
        for (id, value, target, surfaces) in [
            (
                "app-dev-stop",
                "/app dev stop",
                TerminalLocal,
                vec![Session],
            ),
            ("app-operation", "/app operation ", Kernel, vec![Session]),
            ("app-cancel", "/app cancel ", Kernel, vec![Session]),
            (
                "app-publisher",
                "/app publisher ",
                TerminalLocal,
                vec![Session],
            ),
            (
                "app-publisher-enroll",
                "/app publisher enroll ",
                TerminalLocal,
                vec![Session],
            ),
            (
                "app-publisher-status",
                "/app publisher status",
                TerminalLocal,
                vec![Session],
            ),
            (
                "app-publisher-cancel",
                "/app publisher cancel",
                TerminalLocal,
                vec![Session],
            ),
            (
                "app-connection",
                "/app connection ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-connection-list",
                "/app connection list ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-connection-grant",
                "/app connection grant ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-connection-revoke",
                "/app connection revoke ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-account",
                "/app account ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-account-list",
                "/app account list ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-account-grant",
                "/app account grant ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-account-revoke",
                "/app account revoke ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-agents",
                "/app agents ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-agents-allow",
                "/app agents allow ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-agents-ask",
                "/app agents ask ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-agents-off",
                "/app agents off ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-agents-end",
                "/app agents end ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-automation-pause",
                "/app automation pause ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-inbox-pause",
                "/app inbox pause ",
                Kernel,
                vec![Session, RoomList],
            ),
            (
                "app-inbox-resume",
                "/app inbox resume ",
                Kernel,
                vec![Session, RoomList],
            ),
        ] {
            let found = node(id);
            assert_eq!(found.value, value, "{id}");
            assert_eq!(found.execution_target, target, "{id}");
            assert_eq!(found.surfaces, surfaces, "{id}");
        }
        // An exact command with no arguments submits as typed.
        assert_eq!(
            node("app-dev-stop").kind,
            TerminalCommandCatalogNodeKind::Command
        );
        // The dev entry no longer describes its stop form, so a typed
        // `/app dev stop` matches only its own entry.
        assert!(!node("app-dev").description.contains("stop"));
        // A file request or offer is answered in the session that shows it.
        for id in ["app-file", "app-file-grant", "app-file-save"] {
            assert_eq!(node(id).surfaces, vec![Session], "{id}");
        }
        // `/app inbox move` ran MoveEventBindingToApp, retired in protocol 365.
        assert!(nodes.iter().all(|node| node.id != "app-inbox-move"));
    }
}

#[cfg(test)]
mod owner20_tests {
    #[test]
    fn mp08_owner20_discontinued_sync_absent_from_all_client_command_help() {
        let catalog = super::terminal_command_catalog().unwrap();
        let json = serde_json::to_string(&catalog).unwrap().to_lowercase();
        assert!(
            !json.contains("live sync"),
            "discontinued help still projected"
        );
        assert!(!json.contains("/workspace sync"));
    }

    #[test]
    fn raw_command_node_uses_canonical_search_aliases_and_ignores_camel_case_alias() {
        let catalog = super::terminal_command_catalog().unwrap();
        let sudo = catalog
            .nodes
            .iter()
            .find(|node| node.id == "sudo")
            .expect("sudo command present");
        assert!(
            sudo.search_aliases.iter().any(|alias| alias == "elevate"),
            "canonical search_aliases must load from embedded catalog JSON"
        );

        let camel_only: super::RawCommandNode = serde_json::from_value(serde_json::json!({
            "id": "sample",
            "label": "/sample",
            "description": "sample",
            "value": "/sample ",
            "searchAliases": ["legacy-camel"]
        }))
        .expect("deserialize raw command node");
        assert!(
            camel_only.search_aliases.is_empty(),
            "removed camelCase searchAliases key must not populate search_aliases"
        );
    }
}
