//! Which install a provider CLI comes from, read from files only: the package manager that
//! owns the executable this kernel launches, the install's root and its version. A check never
//! runs the CLI, so a periodic check costs no process.

use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

use crate::local::{ComponentId, InstallMethod};

pub(super) const COMPONENTS: [ComponentId; 5] = [
    ComponentId::Chariox,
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
    /// Canonical executable launched for this install.
    pub(super) executable: PathBuf,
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
    /// Chariox's own Setup-installed layout (`~/.local/share/chariox/machines/<installId>/`).
    CharioxSetup(super::chariox::CharioxSetup),
    /// Nothing proves who installed it, so no release is ever offered for it.
    Unknown,
}

impl Ownership {
    pub(super) fn method(&self) -> InstallMethod {
        match self {
            Self::Npm { .. } => InstallMethod::Npm,
            Self::HomebrewFormula { .. } | Self::HomebrewCask { .. } => InstallMethod::Homebrew,
            Self::ClaudeNative | Self::CharioxSetup(_) => InstallMethod::Standalone,
            Self::Unknown => InstallMethod::Unknown,
        }
    }
}

/// How a newer release of an install gets installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum UpdatePath {
    /// The kernel runs the installer that owns the install.
    Kernel(Installer),
    /// The person installs it, with this command when one is known.
    Person(Option<String>),
}

/// The installer that owns an install, as the kernel runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Installer {
    /// npm installs the official package into the global prefix that holds the install.
    Npm {
        prefix: PathBuf,
        package: &'static str,
    },
    /// Claude's native installer, run from the version this kernel launches.
    ClaudeNative { executable: PathBuf },
    /// OpenCode's official CLI updater (`opencode upgrade <version> --method <method>`).
    OpencodeOfficial {
        executable: PathBuf,
        method: &'static str,
        bin_dir: Option<PathBuf>,
    },
    /// Chariox's Setup-installed self-updater (signed release bundle + hot reload).
    CharioxSetup(super::chariox::CharioxSetup),
}

impl Install {
    /// npm runs as this kernel's user and updates a global prefix that user owns. OpenCode runs
    /// its own official updater (`opencode upgrade <version> --method brew`) for Homebrew installs
    /// owned by the kernel user.
    pub(super) fn update_path(&self, version: &str) -> UpdatePath {
        match &self.ownership {
            Ownership::Npm { package } if self.root.ends_with(OPENCODE_1_PACKAGE) => {
                UpdatePath::Person(Some(format!(
                    "npm uninstall -g {OPENCODE_1_PACKAGE} && npm install -g {package}@{version}"
                )))
            }
            Ownership::Npm { package } => match npm_global_prefix(&self.root, package) {
                Some(prefix) if owned_by_kernel_user(&prefix.join("lib/node_modules")) => {
                    UpdatePath::Kernel(Installer::Npm { prefix, package })
                }
                Some(_) => UpdatePath::Person(Some(format!("npm install -g {package}@{version}"))),
                None => UpdatePath::Person(None),
            },
            Ownership::HomebrewFormula { name } => {
                if self.component == ComponentId::Opencode {
                    if let Some((cellar, prefix)) = homebrew_prefix(&self.root) {
                        if owned_by_kernel_user(&cellar) {
                            return UpdatePath::Kernel(Installer::OpencodeOfficial {
                                executable: self.executable.clone(),
                                method: "brew",
                                bin_dir: Some(prefix.join("bin")),
                            });
                        }
                    }
                }
                UpdatePath::Person(Some(format!("brew upgrade {name}")))
            }
            Ownership::HomebrewCask { name } => {
                if self.component == ComponentId::Opencode {
                    if let Some((caskroom, prefix)) = homebrew_prefix(&self.root) {
                        if owned_by_kernel_user(&caskroom) {
                            return UpdatePath::Kernel(Installer::OpencodeOfficial {
                                executable: self.executable.clone(),
                                method: "brew",
                                bin_dir: Some(prefix.join("bin")),
                            });
                        }
                    }
                }
                UpdatePath::Person(Some(format!("brew upgrade --cask {name}")))
            }
            Ownership::ClaudeNative => match &self.installed_version {
                Some(installed) => UpdatePath::Kernel(Installer::ClaudeNative {
                    executable: self.root.join(installed),
                }),
                None => UpdatePath::Person(None),
            },
            Ownership::CharioxSetup(setup) => {
                UpdatePath::Kernel(Installer::CharioxSetup(setup.clone()))
            }
            Ownership::Unknown => UpdatePath::Person(None),
        }
    }
}

/// `<prefix>/Cellar/<name>` or `<prefix>/Caskroom/<name>` -> `(Cellar|Caskroom, <prefix>)`.
fn homebrew_prefix(root: &Path) -> Option<(PathBuf, PathBuf)> {
    let container = root.parent()?;
    let prefix = container.parent()?;
    Some((container.to_path_buf(), prefix.to_path_buf()))
}

/// `<prefix>/lib/node_modules/<package>`: where `npm install --global` puts a package.
fn npm_global_prefix(root: &Path, package: &str) -> Option<PathBuf> {
    let modules = root.ancestors().nth(package.split('/').count())?;
    let lib = modules.parent()?;
    (root.ends_with(package) && modules.file_name()? == "node_modules" && lib.file_name()? == "lib")
        .then(|| lib.parent().map(Path::to_path_buf))
        .flatten()
}

#[cfg(unix)]
fn owned_by_kernel_user(directory: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata(directory).is_ok_and(|metadata| metadata.uid() == unsafe { libc::geteuid() })
}

#[cfg(not(unix))]
fn owned_by_kernel_user(directory: &Path) -> bool {
    directory.is_dir()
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
            official: "@opencode/cli",
            platform_prefix: "cli-",
        }),
        ComponentId::Chariox | ComponentId::Antigravity => None,
    }
}

/// OpenCode 1 on npm. OpenCode 2 is another package with the same command, so npm installs it only
/// once this one is gone.
const OPENCODE_1_PACKAGE: &str = "opencode-ai";

/// The command that brings the OpenCode of `executable` to version 2.
pub(super) fn opencode_2_command(executable: &Path) -> String {
    let install = install_of(ComponentId::Opencode, executable);
    match (&install.ownership, install.update_path("latest")) {
        (Ownership::HomebrewFormula { name }, _) => format!("brew upgrade {name}"),
        (Ownership::HomebrewCask { name }, _) => format!("brew upgrade --cask {name}"),
        (_, UpdatePath::Person(Some(command))) => command,
        _ => "curl -fsSL https://opencode.ai/install | bash".into(),
    }
}

/// The install of the executable this kernel launches for `component`, if it has one.
pub(super) fn launched_install(component: ComponentId) -> Option<Install> {
    let executable = match component {
        ComponentId::Chariox => return Some(this_kernel()),
        ComponentId::Claude => crate::provider::resolve_claude_executable(),
        ComponentId::Codex => crate::provider::resolve_codex_executable(),
        ComponentId::Opencode => crate::provider::resolve_opencode_executable(),
        ComponentId::Antigravity => crate::provider::resolve_antigravity_executable(),
    }
    .ok()?;
    Some(install_of(component, &executable))
}

/// This kernel itself: recognizes Setup-installed layouts (`~/.local/share/chariox/machines/<id>`)
/// with their pinned release public key; other binaries stay `Ownership::Unknown`.
fn this_kernel() -> Install {
    let executable = std::env::current_exe().unwrap_or_default();
    chariox_install_from(&executable)
}

pub(super) fn chariox_install_from(executable: &Path) -> Install {
    if let Some((setup, version)) = super::chariox::detect_setup_install(executable) {
        let canonical =
            std::fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
        return Install {
            component: ComponentId::Chariox,
            root: setup.root.clone(),
            executable: canonical,
            ownership: Ownership::CharioxSetup(setup),
            installed_version: version,
        };
    }
    Install {
        component: ComponentId::Chariox,
        root: executable.to_path_buf(),
        executable: executable.to_path_buf(),
        ownership: Ownership::Unknown,
        installed_version: Some(crate::release_version().to_string()),
    }
}

pub(super) fn install_of(component: ComponentId, executable: &Path) -> Install {
    let executable = std::fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
    // A Homebrew bundle can carry an npm tree or a native binary: its receipt path decides first.
    homebrew_install(component, &executable)
        .or_else(|| npm_install(component, &executable))
        .or_else(|| claude_native_install(component, &executable))
        .unwrap_or(Install {
            component,
            root: executable.clone(),
            executable,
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
        executable: executable.to_path_buf(),
        ownership,
        installed_version: Some(version.to_string()),
    })
}

fn npm_install(component: ComponentId, executable: &Path) -> Option<Install> {
    let package = npm_package(component)?;
    let version_1 = (component == ComponentId::Opencode).then_some(NpmPackage {
        official: OPENCODE_1_PACKAGE,
        platform_prefix: "opencode-",
    });
    let root = executable.ancestors().skip(1).find_map(|directory| {
        std::iter::once(&package)
            .chain(&version_1)
            .find_map(|package| official_package_root(directory, package))
    })?;
    let installed_version = read_package_json(&root).and_then(|manifest| manifest.version);
    Some(Install {
        component,
        root,
        executable: executable.to_path_buf(),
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
        executable: executable.to_path_buf(),
        ownership: Ownership::ClaudeNative,
        installed_version: Some(version.to_string()),
    })
}

#[cfg(test)]
#[path = "install_tests.rs"]
mod tests;
