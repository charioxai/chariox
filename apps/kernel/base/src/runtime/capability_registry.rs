use std::path::PathBuf;

use crate::error::DaemonError;

pub fn ensure_mcp_exists(workspace_id: Option<&str>, name: &str) -> Result<(), DaemonError> {
    let registry = crate::mcp::CharioxMcpRegistry::new(mcp_registry_roots(workspace_id)?);
    if registry.get(name)?.is_none() {
        return Err(DaemonError::LocalTransport {
            operation: "agent.extension.grant",
            message: format!("MCP `{name}` is not installed"),
        });
    }
    Ok(())
}

pub fn ensure_script_exists(workspace_id: Option<&str>, name: &str) -> Result<(), DaemonError> {
    let registry = crate::script::CharioxScriptRegistry::new(script_registry_roots(workspace_id)?);
    if registry.get(name)?.is_none() {
        return Err(DaemonError::LocalTransport {
            operation: "agent.extension.grant",
            message: format!("script `{name}` is not registered"),
        });
    }
    Ok(())
}

pub fn ensure_connector_exists(name: &str) -> Result<(), DaemonError> {
    let registry = crate::connector::CharioxConnectorRegistry::user()?;
    if registry.get(name)?.is_none() {
        return Err(DaemonError::LocalTransport {
            operation: "agent.extension.grant",
            message: format!("connector `{name}` is not registered"),
        });
    }
    Ok(())
}

pub fn ensure_credential_exists(name: &str) -> Result<(), DaemonError> {
    let registry = crate::credential::CharioxCredentialRegistry::user()?;
    if registry.get(name)?.is_none() {
        return Err(DaemonError::LocalTransport {
            operation: "agent.extension.grant",
            message: format!("credential `{name}` is not registered"),
        });
    }
    Ok(())
}

pub fn ensure_environment_exists(
    workspace_id: Option<&str>,
    name: &str,
) -> Result<(), DaemonError> {
    let registry =
        crate::script::CharioxEnvironmentRegistry::new(environment_registry_roots(workspace_id)?);
    if registry.get(name)?.is_none() {
        return Err(DaemonError::LocalTransport {
            operation: "agent.extension.grant",
            message: format!("environment `{name}` is not registered"),
        });
    }
    Ok(())
}

pub fn mcp_registry_roots(workspace_id: Option<&str>) -> Result<Vec<PathBuf>, DaemonError> {
    let workspace = registry_workspace_root(workspace_id)?;
    let mut roots = Vec::new();
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = workspace;
    #[cfg(any(test, feature = "test-support"))]
    if workspace_id.is_some_and(|value| !value.trim().is_empty()) {
        roots.push(crate::mcp::CharioxMcpRegistry::project_root(&workspace));
    }
    roots.extend(user_only_root(
        crate::mcp::CharioxMcpRegistry::user_root(),
        "MCP registry root",
        "HOME must be set to resolve ~/.chariox/mcps",
    )?);
    Ok(roots)
}

pub fn script_registry_roots(workspace_id: Option<&str>) -> Result<Vec<PathBuf>, DaemonError> {
    let workspace = registry_workspace_root(workspace_id)?;
    let mut roots = Vec::new();
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = workspace;
    #[cfg(any(test, feature = "test-support"))]
    if workspace_id.is_some_and(|value| !value.trim().is_empty()) {
        roots.push(crate::script::CharioxScriptRegistry::project_root(
            &workspace,
        ));
    }
    roots.extend(user_only_root(
        crate::script::CharioxScriptRegistry::user_root(),
        "script registry root",
        "HOME must be set to resolve ~/.chariox/scripts",
    )?);
    Ok(roots)
}

pub fn environment_registry_roots(workspace_id: Option<&str>) -> Result<Vec<PathBuf>, DaemonError> {
    let workspace = registry_workspace_root(workspace_id)?;
    let mut roots = Vec::new();
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = workspace;
    #[cfg(any(test, feature = "test-support"))]
    if workspace_id.is_some_and(|value| !value.trim().is_empty()) {
        roots.push(crate::script::CharioxEnvironmentRegistry::project_root(
            &workspace,
        ));
    }
    roots.extend(user_only_root(
        crate::script::CharioxEnvironmentRegistry::user_root(),
        "environment registry root",
        "HOME must be set to resolve ~/.chariox/envs",
    )?);
    Ok(roots)
}

pub fn registry_workspace_root(workspace_id: Option<&str>) -> Result<PathBuf, DaemonError> {
    match workspace_id {
        Some(value) if !value.trim().is_empty() => Ok(PathBuf::from(value)),
        _ => std::env::current_dir().map_err(|error| DaemonError::LocalTransport {
            operation: "registry.roots",
            message: format!("failed to resolve current directory: {error}"),
        }),
    }
}

pub fn user_only_root(
    root: Option<PathBuf>,
    field: &'static str,
    message: &'static str,
) -> Result<Vec<PathBuf>, DaemonError> {
    root.map(|root| vec![root])
        .ok_or(DaemonError::InvalidConfig { field, message })
}
