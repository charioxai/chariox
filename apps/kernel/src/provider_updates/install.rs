//! Which install a provider CLI comes from, read from files only: the package manager that
//! owns the executable this kernel launches, the install's root and its version. A check never
//! runs the CLI, so a periodic check costs no process.

use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

use crate::local::{ComponentId, InstallMethod};

pub(super) const COMPONENTS: [ComponentId; 4] = [
    ComponentId::Claude,
    ComponentId::Codex,
    ComponentId::Opencode,
    ComponentId::Antigravity,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Install {
    pub(super) component: ComponentId,
    /// Canonical and the same across versions, so one install keeps one identity through updates.
    pub(super) root: PathBuf,
    pub(super) ownership: Ownership,
    pub(super) installed_version: Option<String>,
}

/// Who installed the CLI, proven from files the installer left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Ownership {
    /// The official npm package, at its root directory.
    Npm {
        package: &'static str,
    },
    HomebrewFormula {
        name: String,
    },
    HomebrewCask {
        name: String,
    },
    /// Anthropic's native installer: one file per version under `claude/versions`.
    ClaudeNative,
    /// Nothing proves who installed it, so no release is ever offered for it.
    Unknown,
}

impl Ownership {
    pub(super) fn method(&self) -> InstallMethod {
        match self {
            Self::Npm { .. } => InstallMethod::Npm,
            Self::HomebrewFormula { .. } | Self::HomebrewCask { .. } => InstallMethod::Homebrew,
            Self::ClaudeNative => InstallMethod::Standalone,
            Self::Unknown => InstallMethod::Unknown,
        }
    }

    /// Homebrew owns its installs: the person updates them with Homebrew.
    pub(super) fn manual_instruction(&self) -> Option<String> {
        match self {
            Self::HomebrewFormula { name } => Some(format!("brew upgrade {name}")),
            Self::HomebrewCask { name } => Some(format!("brew upgrade --cask {name}")),
            Self::Npm { .. } | Self::ClaudeNative | Self::Unknown => None,
        }
    }
}

/// The official npm package of a component and the name prefix of its per-platform packages.
struct NpmPackage {
    official: &'static str,
    platform_prefix: &'static str,
}

fn npm_package(component: ComponentId) -> Option<NpmPackage> {
    match component {
        ComponentId::Claude => Some(NpmPackage {
            official: "@anthropic-ai/claude-code",
            platform_prefix: "claude-code-",
        }),
        ComponentId::Codex => Some(NpmPackage {
            official: "@openai/codex",
            platform_prefix: "codex-",
        }),
        ComponentId::Opencode => Some(NpmPackage {
            official: "opencode-ai",
            platform_prefix: "opencode-",
        }),
        ComponentId::Antigravity => None,
    }
}

/// The install of the executable this kernel launches for `component`, if it has one.
pub(super) fn launched_install(component: ComponentId) -> Option<Install> {
    let executable = match component {
        ComponentId::Claude => crate::provider::resolve_claude_executable(),
        ComponentId::Codex => crate::provider::resolve_codex_executable(),
        ComponentId::Opencode => crate::provider::resolve_opencode_executable(),
        ComponentId::Antigravity => crate::provider::resolve_antigravity_executable(),
    }
    .ok()?;
    Some(install_of(component, &executable))
}

pub(super) fn install_of(component: ComponentId, executable: &Path) -> Install {
    let executable = std::fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
    // A Homebrew bundle can carry an npm tree or a native binary: its receipt path decides first.
    homebrew_install(component, &executable)
        .or_else(|| npm_install(component, &executable))
        .or_else(|| claude_native_install(component, &executable))
        .unwrap_or(Install {
            component,
            root: executable,
            ownership: Ownership::Unknown,
            installed_version: None,
        })
}

/// `<prefix>/Cellar/<formula>/<version>/…` or `<prefix>/Caskroom/<cask>/<version>/…`.
fn homebrew_install(component: ComponentId, executable: &Path) -> Option<Install> {
    let parts: Vec<&str> = executable
        .components()
        .map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => Some(""),
        })
        .collect::<Option<_>>()?;
    let at = parts
        .iter()
        .rposition(|part| *part == "Cellar" || *part == "Caskroom")?;
    let (name, version) = (parts.get(at + 1)?, parts.get(at + 2)?);
    if parts.len() <= at + 3 || name.is_empty() || version.is_empty() {
        return None;
    }
    let root: PathBuf = executable.components().take(at + 2).collect();
    let (ownership, version) = if parts[at] == "Cellar" {
        // `1.2.3_1` is the formula's first rebuild of release 1.2.3.
        let release = version
            .rsplit_once('_')
            .map_or(*version, |(release, rebuild)| {
                if rebuild.bytes().all(|byte| byte.is_ascii_digit()) {
                    release
                } else {
                    version
                }
            });
        (
            Ownership::HomebrewFormula {
                name: name.to_string(),
            },
            release,
        )
    } else {
        (
            Ownership::HomebrewCask {
                name: name.to_string(),
            },
            *version,
        )
    };
    Some(Install {
        component,
        root,
        ownership,
        installed_version: Some(version.to_string()),
    })
}

fn npm_install(component: ComponentId, executable: &Path) -> Option<Install> {
    let package = npm_package(component)?;
    let root = executable
        .ancestors()
        .skip(1)
        .find_map(|directory| official_package_root(directory, &package))?;
    let installed_version = read_package_json(&root).and_then(|manifest| manifest.version);
    Some(Install {
        component,
        root,
        ownership: Ownership::Npm {
            package: package.official,
        },
        installed_version,
    })
}

/// The official package directory `directory` is or belongs to. A platform package nests
/// inside the official one or, hoisted, sits beside it.
fn official_package_root(directory: &Path, package: &NpmPackage) -> Option<PathBuf> {
    if directory.ends_with(package.official)
        && package_name(directory).as_deref() == Some(package.official)
    {
        return Some(directory.to_path_buf());
    }
    let name = directory.file_name()?.to_str()?;
    if !name.starts_with(package.platform_prefix) {
        return None;
    }
    let official_name = package.official.rsplit('/').next()?;
    let sibling = directory.parent()?.join(official_name);
    (sibling != directory && package_name(&sibling).as_deref() == Some(package.official))
        .then_some(sibling)
}

#[derive(Deserialize)]
struct PackageJson {
    name: Option<String>,
    version: Option<String>,
}

fn read_package_json(directory: &Path) -> Option<PackageJson> {
    let bytes = std::fs::read(directory.join("package.json")).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn package_name(directory: &Path) -> Option<String> {
    read_package_json(directory)?.name
}

/// `…/claude/versions/<version>`: the native installer keeps every version beside the others.
fn claude_native_install(component: ComponentId, executable: &Path) -> Option<Install> {
    if component != ComponentId::Claude {
        return None;
    }
    let versions = executable.parent()?;
    if versions.file_name()? != "versions" || versions.parent()?.file_name()? != "claude" {
        return None;
    }
    let version = executable.file_name()?.to_str()?;
    let numeric = version.split('.').count() >= 2
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
    numeric.then(|| Install {
        component,
        root: versions.to_path_buf(),
        ownership: Ownership::ClaudeNative,
        installed_version: Some(version.to_string()),
    })
}

#[cfg(test)]
#[path = "install_tests.rs"]
mod tests;
