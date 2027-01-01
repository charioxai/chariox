// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Read the files in an owner-selected workspace. No package manager, network or scripts.
use super::{error, DaemonError, Value};
use semver::Version;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Read};
use std::path::Path;

#[derive(Default)]
pub struct Inventory {
    packages: BTreeMap<String, BTreeMap<String, BTreeSet<Version>>>,
}

impl Inventory {
    /// Start a fresh scan for each public batch. An atomic file replacement is a change too.
    pub fn read(root: &Path) -> Result<Self, DaemonError> {
        let mut libraries = Self::default();
        libraries.add_workspace(root)?;
        Ok(libraries)
    }

    pub fn add_workspace(&mut self, root: &Path) -> Result<(), DaemonError> {
        let mut local = Self::default();
        if let Some(text) = manifest(root, "package-lock.json")? {
            let lock: Value =
                serde_json::from_str(&text).map_err(|_| error("Cannot read package-lock.json"))?;
            if let Some(entries) = lock["packages"].as_object() {
                for (path, entry) in entries {
                    let Some((_, name)) = path.rsplit_once("node_modules/") else {
                        continue;
                    };
                    if entry["link"] == true {
                        continue;
                    }
                    local.add(
                        "npm",
                        entry["name"].as_str().unwrap_or(name),
                        entry["version"].as_str(),
                    );
                }
            } else {
                local.npm_dependency_tree(&lock);
            }
        }
        if let Some(text) = manifest(root, "package.json")? {
            let package: Value =
                serde_json::from_str(&text).map_err(|_| error("Cannot read package.json"))?;
            for key in [
                "dependencies",
                "devDependencies",
                "optionalDependencies",
                "peerDependencies",
            ] {
                for (name, spec) in package[key].as_object().into_iter().flatten() {
                    let Some(spec) = spec.as_str() else { continue };
                    if spec.starts_with("file:")
                        || spec.starts_with("workspace:")
                        || spec.contains("://")
                    {
                        continue;
                    }
                    let (name, spec) = spec
                        .strip_prefix("npm:")
                        .and_then(|v| v.rsplit_once('@'))
                        .unwrap_or((name, spec));
                    if !local.has("npm", name) {
                        local.add("npm", name, Some(spec));
                    }
                }
            }
        }
        if let Some(text) = manifest(root, "Cargo.lock")? {
            let lock: toml::Value =
                toml::from_str(&text).map_err(|_| error("Cannot read Cargo.lock"))?;
            for entry in lock
                .get("package")
                .and_then(toml::Value::as_array)
                .into_iter()
                .flatten()
            {
                if !matches!(
                    entry.get("source").and_then(toml::Value::as_str),
                    Some(
                        "registry+https://github.com/rust-lang/crates.io-index"
                            | "sparse+https://index.crates.io/"
                    )
                ) {
                    continue;
                }
                if let Some(name) = entry.get("name").and_then(toml::Value::as_str) {
                    local.add(
                        "crates.io",
                        name,
                        entry.get("version").and_then(toml::Value::as_str),
                    );
                }
            }
        }
        if let Some(text) = manifest(root, "Cargo.toml")? {
            let project: toml::Value =
                toml::from_str(&text).map_err(|_| error("Cannot read Cargo.toml"))?;
            local.cargo_manifest(&project);
            if let Some(workspace) = project.get("workspace") {
                local.cargo_manifest(workspace);
            }
            for target in project
                .get("target")
                .and_then(toml::Value::as_table)
                .into_iter()
                .flat_map(|t| t.values())
            {
                local.cargo_manifest(target);
            }
        }
        for (registry, packages) in local.packages {
            let dest = self.packages.entry(registry).or_default();
            for (name, versions) in packages {
                dest.entry(name).or_default().extend(versions);
            }
        }
        Ok(())
    }

    fn npm_dependency_tree(&mut self, entry: &Value) {
        for (name, item) in entry["dependencies"].as_object().into_iter().flatten() {
            self.add("npm", name, item["version"].as_str());
            self.npm_dependency_tree(item);
        }
    }

    fn cargo_manifest(&mut self, entry: &toml::Value) {
        for key in ["dependencies", "build-dependencies", "dev-dependencies"] {
            for (name, item) in entry
                .get(key)
                .and_then(toml::Value::as_table)
                .into_iter()
                .flatten()
            {
                if ["path", "git", "registry", "workspace"]
                    .iter()
                    .any(|k| item.get(*k).is_some())
                {
                    continue;
                }
                let name = item
                    .get("package")
                    .and_then(toml::Value::as_str)
                    .unwrap_or(name);
                if !self.has("crates.io", name) {
                    // Cargo's bare version is a requirement, not an installed version.
                    let spec = item
                        .as_str()
                        .or_else(|| item.get("version").and_then(toml::Value::as_str));
                    self.add("crates.io", name, spec.and_then(|v| v.strip_prefix('=')));
                }
            }
        }
    }

    fn has(&self, ecosystem: &str, name: &str) -> bool {
        self.versions(ecosystem, name).is_some()
    }

    fn add(&mut self, ecosystem: &str, name: &str, version: Option<&str>) {
        let versions = self
            .packages
            .entry(ecosystem.into())
            .or_default()
            .entry(name.into())
            .or_default();
        if let Some(v) = version.and_then(|v| Version::parse(v).ok()) {
            versions.insert(v);
        }
    }

    pub(super) fn versions(&self, ecosystem: &str, name: &str) -> Option<&BTreeSet<Version>> {
        self.packages.get(ecosystem)?.get(name)
    }
}

fn manifest(root: &Path, name: &str) -> Result<Option<String>, DaemonError> {
    const MAX: u64 = 32 * 1024 * 1024;
    let fail = || error(format!("Cannot read {name} in the project"));
    let path = root.join(name);
    match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Ok(m) if m.is_file() && m.len() <= MAX => {}
        _ => return Err(fail()),
    }
    let mut text = String::new();
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.read(true).open(path).map_err(|_| fail())?;
    if !file.metadata().map_err(|_| fail())?.is_file() {
        return Err(fail());
    }
    if file
        .take(MAX + 1)
        .read_to_string(&mut text)
        .map_err(|_| fail())? as u64
        > MAX
    {
        return Err(fail());
    }
    Ok(Some(text))
}
