// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::path::{Path, PathBuf};

/// The slice build context inside a release bundle (`<root>/bin/chariox-kernel`).
pub const RELEASE_BUNDLE_SLICE_BUILD_CONTEXT: &str = "share/chariox/slice-build-context";
/// The slice build context inside a runtime rootfs (`<root>/usr/local/bin/chariox-kernel`).
pub const RUNTIME_ROOTFS_SLICE_BUILD_CONTEXT: &str = "usr/lib/chariox/slice-build-context";
/// The signed runtime rootfs manifest (`scripts/package-runtime-release.mjs`, `apps/setup/machine/remote.mjs`).
pub const RUNTIME_ROOTFS_MANIFEST: &str = "usr/lib/chariox/release-manifest.json";
/// The system-wide slice build context, where the managed image and the Linux
/// release's root install step put it.
pub const SYSTEM_SLICE_BUILD_CONTEXT: &str = "/usr/lib/chariox/slice-build-context";
/// Built-in signed Apps inside a release bundle.
pub const RELEASE_BUNDLE_BUILTIN_APPS: &str = "share/chariox/apps";
/// Built-in signed Apps inside a runtime rootfs.
pub const RUNTIME_ROOTFS_BUILTIN_APPS: &str = "usr/local/share/chariox/apps";

/// The installed Chariox release layout that owns a `chariox-kernel` executable.
///
/// Chariox distributes release kernels in two layouts:
/// - **Release bundle** (`scripts/release-bundle.mjs`, Setup, macOS `.pkg`):
///   `<root>/bin/chariox-kernel` with `<root>/share/chariox/slice-build-context` and
///   `<root>/share/chariox/apps`.
/// - **Runtime rootfs** (`scripts/package-runtime-release.mjs`, BYOM `apps/setup/machine/remote.mjs`,
///   managed host `/`):
///   `<root>/usr/local/bin/chariox-kernel` with `<root>/usr/lib/chariox/slice-build-context` and
///   `<root>/usr/local/share/chariox/apps`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstalledReleaseLayout {
    ReleaseBundle { root: PathBuf },
    RuntimeRootfs { root: PathBuf },
}

impl InstalledReleaseLayout {
    /// Recognizes the installed release layout owning `executable` (following symlinks such as
    /// `<install>/current/bin/chariox-kernel` or `<install>/current/usr/local/bin/chariox-kernel`).
    pub fn detect(executable: &Path) -> Option<Self> {
        let canonical = std::fs::canonicalize(executable).ok()?;
        let bin_dir = canonical.parent()?;
        let prefix = bin_dir.parent()?;

        if let Some(rootfs_root) = runtime_rootfs_root(bin_dir, prefix) {
            if rootfs_root.join(RUNTIME_ROOTFS_MANIFEST).is_file()
                || rootfs_root
                    .join(RUNTIME_ROOTFS_SLICE_BUILD_CONTEXT)
                    .is_dir()
            {
                return Some(Self::RuntimeRootfs { root: rootfs_root });
            }
        }

        Some(Self::ReleaseBundle {
            root: prefix.to_path_buf(),
        })
    }

    pub fn slice_build_context(&self) -> PathBuf {
        match self {
            Self::ReleaseBundle { root } => root.join(RELEASE_BUNDLE_SLICE_BUILD_CONTEXT),
            Self::RuntimeRootfs { root } => root.join(RUNTIME_ROOTFS_SLICE_BUILD_CONTEXT),
        }
    }

    pub fn builtin_apps_dir(&self) -> PathBuf {
        match self {
            Self::ReleaseBundle { root } => root.join(RELEASE_BUNDLE_BUILTIN_APPS),
            Self::RuntimeRootfs { root } => root.join(RUNTIME_ROOTFS_BUILTIN_APPS),
        }
    }
}

/// Ordered slice build context directories for an installed release kernel: first the context
/// owned by the kernel's own release layout, then `system_context` (deduplicated).
pub fn slice_build_context_candidates(
    executable: Option<&Path>,
    system_context: &Path,
) -> Vec<PathBuf> {
    let mut candidates = Vec::with_capacity(2);
    if let Some(layout) = executable.and_then(InstalledReleaseLayout::detect) {
        candidates.push(layout.slice_build_context());
    }
    let system_context = system_context.to_path_buf();
    if !candidates.contains(&system_context) {
        candidates.push(system_context);
    }
    candidates
}

fn runtime_rootfs_root(bin_dir: &Path, local_dir: &Path) -> Option<PathBuf> {
    if bin_dir.file_name()?.to_str()? != "bin" {
        return None;
    }
    if local_dir.file_name()?.to_str()? != "local" {
        return None;
    }
    let usr_dir = local_dir.parent()?;
    if usr_dir.file_name()?.to_str()? != "usr" {
        return None;
    }
    Some(usr_dir.parent()?.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_temp_dir::TestTempDir;

    #[test]
    fn detects_release_bundle_and_runtime_rootfs_layouts() {
        let root = TestTempDir::new("release-layout");

        // 1. Setup / release bundle layout: <release>/bin/chariox-kernel
        let bundle = root.path().join("bundle");
        let bundle_kernel = bundle.join("bin/chariox-kernel");
        std::fs::create_dir_all(bundle_kernel.parent().unwrap()).unwrap();
        std::fs::write(&bundle_kernel, "").unwrap();
        let canonical_bundle = std::fs::canonicalize(&bundle).unwrap();
        let detected = InstalledReleaseLayout::detect(&bundle_kernel).unwrap();
        assert_eq!(
            detected,
            InstalledReleaseLayout::ReleaseBundle {
                root: canonical_bundle.clone()
            }
        );
        assert_eq!(
            detected.slice_build_context(),
            canonical_bundle.join("share/chariox/slice-build-context")
        );
        assert_eq!(
            detected.builtin_apps_dir(),
            canonical_bundle.join("share/chariox/apps")
        );

        // 2. BYOM runtime rootfs layout: <release>/usr/local/bin/chariox-kernel + usr/lib/chariox/release-manifest.json
        let rootfs = root.path().join("rootfs");
        let rootfs_kernel = rootfs.join("usr/local/bin/chariox-kernel");
        let rootfs_manifest = rootfs.join("usr/lib/chariox/release-manifest.json");
        std::fs::create_dir_all(rootfs_kernel.parent().unwrap()).unwrap();
        std::fs::create_dir_all(rootfs_manifest.parent().unwrap()).unwrap();
        std::fs::write(&rootfs_kernel, "").unwrap();
        std::fs::write(&rootfs_manifest, "{}").unwrap();
        let canonical_rootfs = std::fs::canonicalize(&rootfs).unwrap();
        let detected = InstalledReleaseLayout::detect(&rootfs_kernel).unwrap();
        assert_eq!(
            detected,
            InstalledReleaseLayout::RuntimeRootfs {
                root: canonical_rootfs.clone()
            }
        );
        assert_eq!(
            detected.slice_build_context(),
            canonical_rootfs.join("usr/lib/chariox/slice-build-context")
        );
        assert_eq!(
            detected.builtin_apps_dir(),
            canonical_rootfs.join("usr/local/share/chariox/apps")
        );

        // 3. macOS .pkg-style <root>/usr/local/bin/chariox-kernel without usr/lib/chariox manifest or context
        // stays ReleaseBundle at <root>/usr/local so it resolves <root>/usr/local/share/chariox/slice-build-context.
        let mac_pkg = root.path().join("mac-pkg");
        let mac_kernel = mac_pkg.join("usr/local/bin/chariox-kernel");
        std::fs::create_dir_all(mac_kernel.parent().unwrap()).unwrap();
        std::fs::write(&mac_kernel, "").unwrap();
        let canonical_mac_prefix = std::fs::canonicalize(mac_pkg.join("usr/local")).unwrap();
        let detected = InstalledReleaseLayout::detect(&mac_kernel).unwrap();
        assert_eq!(
            detected,
            InstalledReleaseLayout::ReleaseBundle {
                root: canonical_mac_prefix.clone()
            }
        );
        assert_eq!(
            detected.slice_build_context(),
            canonical_mac_prefix.join("share/chariox/slice-build-context")
        );

        // 4. Deduplicates when layout context equals system context.
        let candidates = slice_build_context_candidates(
            Some(&rootfs_kernel),
            &canonical_rootfs.join("usr/lib/chariox/slice-build-context"),
        );
        assert_eq!(
            candidates,
            vec![canonical_rootfs.join("usr/lib/chariox/slice-build-context")]
        );
    }
}
