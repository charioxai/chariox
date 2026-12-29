//! Parameterized macOS Seatbelt profile for the contained Node.js LTS worker.
//! Paths travel strictly as profile parameters, never interpolated into SBPL.
use std::{
    ffi::{CString, OsStr},
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

const BASE: &str = include_str!("macos.sb");
const APP_READ_BLOCK: &str = concat!(
    "; Read-only App release payload and supervisor-owned host harness.\n",
    "(allow file-read*\n",
    "    (subpath (param \"RELEASE_ROOT\"))\n",
    "    (literal (param \"HARNESS_FILE\")))\n",
);

pub(super) struct Profile {
    pub(super) text: CString,
    pub(super) parameters: Vec<CString>,
}

pub(super) fn profile(
    node_bin: &Path,
    release_root: &Path,
    harness_file: &Path,
    writable_dirs: &[PathBuf],
    extra_dylibs: &[PathBuf],
) -> io::Result<Profile> {
    profile_with_app(
        node_bin,
        Some((release_root, harness_file)),
        writable_dirs,
        extra_dylibs,
    )
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn probe_profile(node_bin: &Path, extra_dylibs: &[PathBuf]) -> io::Result<Profile> {
    profile_with_app(node_bin, None, &[], extra_dylibs)
}

fn profile_with_app(
    node_bin: &Path,
    app: Option<(&Path, &Path)>,
    writable_dirs: &[PathBuf],
    extra_dylibs: &[PathBuf],
) -> io::Result<Profile> {
    let mut text = if app.is_some() {
        BASE.to_owned()
    } else {
        let (before, after) = BASE
            .split_once(APP_READ_BLOCK)
            .ok_or_else(|| invalid("base Seatbelt profile missing App read block"))?;
        format!("{before}{after}")
    };
    let mut parameters = Vec::new();
    let mut parents: Vec<&Path> = Vec::new();

    validate_abs(node_bin)?;
    parameters.extend([param("NODE_BIN")?, param(node_bin)?]);
    collect_parents(node_bin, &mut parents);

    if let Some((release_root, harness_file)) = app {
        for (name, path) in [
            ("RELEASE_ROOT", release_root),
            ("HARNESS_FILE", harness_file),
        ] {
            validate_abs(path)?;
            parameters.extend([param(name)?, param(path)?]);
            collect_parents(path, &mut parents);
        }
    }

    if !extra_dylibs.is_empty() {
        text.push_str("\n(allow file-read* file-map-executable");
        for (index, dylib) in extra_dylibs.iter().enumerate() {
            validate_abs(dylib)?;
            let name = format!("NODE_DYLIB_{index}");
            text.push_str(&format!("\n    (literal (param \"{name}\"))"));
            parameters.extend([param(&name)?, param(dylib)?]);
            collect_parents(dylib, &mut parents);
        }
        text.push_str(")\n");
    }

    if !writable_dirs.is_empty() {
        text.push_str(
            "\n; Installed App private data and tmp directories only.\n\
             (allow file-read* file-write-create file-write-data file-write-unlink",
        );
        for (index, dir) in writable_dirs.iter().enumerate() {
            validate_abs(dir)?;
            let name = format!("APP_FILES_{index}");
            text.push_str(&format!("\n    (subpath (param \"{name}\"))"));
            parameters.extend([param(&name)?, param(dir)?]);
            collect_parents(dir, &mut parents);
        }
        text.push_str(")\n");
    }

    if !parents.is_empty() {
        text.push_str("(allow file-read-metadata");
        for (index, parent) in parents.into_iter().enumerate() {
            let name = format!("APP_PARENT_{index}");
            text.push_str(&format!("\n    (literal (param \"{name}\"))"));
            parameters.extend([param(&name)?, param(parent)?]);
        }
        text.push_str(")\n");
    }

    Ok(Profile {
        text: CString::new(text).map_err(|_| invalid("profile text contains NUL"))?,
        parameters,
    })
}

fn validate_abs(path: &Path) -> io::Result<()> {
    if !path.is_absolute() || path.parent().is_none() {
        return Err(invalid("containment paths must be absolute non-root paths"));
    }
    Ok(())
}

fn collect_parents<'a>(path: &'a Path, parents: &mut Vec<&'a Path>) {
    for ancestor in path.ancestors().skip(1) {
        if !parents.contains(&ancestor) {
            parents.push(ancestor);
        }
    }
}

fn param(value: impl AsRef<OsStr>) -> io::Result<CString> {
    CString::new(value.as_ref().as_bytes()).map_err(|_| invalid("path contains NUL"))
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("APP_SANDBOX_FILES: {reason}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_policy_denies_network_and_fork_by_default() {
        assert!(BASE.contains("(deny default)"));
        assert!(!BASE.contains("(allow network"));
        assert!(!BASE.contains("(allow process-fork"));
        assert!(!BASE.contains("(allow mach-lookup"));
        assert!(!BASE.contains("(allow ipc"));
    }

    #[test]
    fn profile_parameterizes_all_host_paths_without_sbpl_interpolation() {
        let p = profile(
            Path::new("/opt/node/bin/node"),
            Path::new("/private/var/apps/o\"wner)/release"),
            Path::new("/private/tmp/harness/worker-host.mjs"),
            &[
                PathBuf::from("/private/var/apps/o\"wner)/data"),
                PathBuf::from("/private/var/apps/o\"wner)/tmp"),
            ],
            &[PathBuf::from("/opt/homebrew/Cellar/libuv/libuv.1.dylib")],
        )
        .unwrap();
        let text = p.text.to_str().unwrap();
        assert!(!text.contains("o\"wner"));
        assert!(!text.contains("libuv"));
        assert!(text.contains("(param \"NODE_BIN\")"));
        assert!(text.contains("(param \"RELEASE_ROOT\")"));
        assert!(text.contains("(param \"APP_FILES_0\")"));
        assert!(text.contains("(param \"NODE_DYLIB_0\")"));
        let params: Vec<&str> = p.parameters.iter().map(|s| s.to_str().unwrap()).collect();
        assert!(params.contains(&"NODE_BIN"));
        assert!(params.contains(&"/opt/node/bin/node"));
        assert!(params.contains(&"/private/var/apps/o\"wner)/release"));
        assert!(params.contains(&"/opt/homebrew/Cellar/libuv/libuv.1.dylib"));
    }

    #[test]
    fn profile_keeps_app_read_block_in_original_base_position_byte_for_byte() {
        let p = profile(
            Path::new("/opt/node/bin/node"),
            Path::new("/private/var/apps/release"),
            Path::new("/private/tmp/harness/worker-host.mjs"),
            &[],
            &[],
        )
        .unwrap();
        let text = p.text.to_str().unwrap();
        assert!(
            text.starts_with(BASE),
            "App Seatbelt profile must preserve the exact macos.sb base byte-for-byte"
        );
        let app_read_pos = text.find(APP_READ_BLOCK).unwrap();
        let sysctl_pos = text.find("(allow sysctl-read").unwrap();
        assert!(
            app_read_pos < sysctl_pos,
            "App read block must stay at its original position before sysctl-read"
        );
    }

    #[test]
    fn probe_profile_parameterizes_node_without_app_paths() {
        let p = probe_profile(
            Path::new("/opt/node/bin/node"),
            &[PathBuf::from("/opt/homebrew/Cellar/libuv/libuv.1.dylib")],
        )
        .unwrap();
        let text = p.text.to_str().unwrap();
        assert!(text.contains("(param \"NODE_BIN\")"));
        assert!(text.contains("(param \"NODE_DYLIB_0\")"));
        assert!(text.contains("(allow sysctl-read"));
        assert!(!text.contains("RELEASE_ROOT"));
        assert!(!text.contains("HARNESS_FILE"));
        assert!(!text.contains("APP_FILES_0"));
    }
}
