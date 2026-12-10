//! Row 1028: the kernel keeps its state in directories of its own. A home or log directory that
//! is `/` or a system directory comes from a broken environment (an empty variable in front of
//! `/chariox`, `HOME=/home`). A kernel started that way made `/` its own and took its machine
//! down, so the kernel refuses to start there, before it creates or changes anything.
use std::path::{Component, Path, PathBuf};

/// Directories that belong to the operating system and to every user of the machine.
const SYSTEM_DIRECTORIES: &[&str] = &[
    "/",
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/home",
    "/lib",
    "/lib32",
    "/lib64",
    "/libx32",
    "/media",
    "/mnt",
    "/opt",
    "/proc",
    "/run",
    "/sbin",
    "/srv",
    "/sys",
    "/tmp",
    "/usr",
    "/usr/local",
    "/var",
    "/var/lib",
    "/var/log",
    "/var/tmp",
    // macOS
    "/Applications",
    "/Library",
    "/System",
    "/Users",
    "/Volumes",
    "/cores",
    "/private",
    "/private/etc",
    "/private/tmp",
    "/private/var",
    "/private/var/tmp",
];

/// The variables that name a directory the kernel creates its own files and folders in.
const HOME_VARIABLES: &[&str] = &[
    "CHARIOX_HOME",
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
    "CHARIOX_LOG_DIR",
];

fn absolute(path: &Path) -> PathBuf {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            _ => normalized.push(component),
        }
    }
    normalized
}

/// `/` or a directory of the operating system, by its own name or by where a link leads.
pub(crate) fn is_system_directory(path: &Path) -> bool {
    let named = |candidate: &Path| {
        SYSTEM_DIRECTORIES
            .iter()
            .any(|system| candidate == Path::new(system))
    };
    let path = absolute(path);
    named(&path) || std::fs::canonicalize(&path).is_ok_and(|real| named(&real))
}

/// Refuses `path` as a directory of the kernel's own: a system directory, or one the kernel
/// would have to create directly under `/`, which is what an empty variable in front of the
/// path leaves.
pub(crate) fn refuse_system_directory(what: &str, path: &Path) -> Result<(), String> {
    let directory = absolute(path);
    if is_system_directory(&directory) {
        return Err(format!(
            "{what} is `{}`, a system directory. The kernel keeps its state in a directory of its own and never changes a system directory: set {what} to a directory that is the kernel's alone, then start it again.",
            directory.display()
        ));
    }
    if directory.parent() == Some(Path::new("/")) && !directory.exists() {
        return Err(format!(
            "{what} is `{}`, which the kernel would have to create directly under `/`. That is what an empty variable in front of the path leaves: set {what} to a directory that is the kernel's alone, then start it again.",
            directory.display()
        ));
    }
    Ok(())
}

/// The check `refuse_system_directories` makes, on the values it is given.
fn refuse_system_directories_in(homes: &[(&str, Option<PathBuf>)]) -> Result<(), String> {
    for (name, home) in homes {
        if let Some(home) = home {
            refuse_system_directory(name, home)?;
        }
    }
    Ok(())
}

/// The first thing a starting kernel does: it refuses a home or log directory that is `/` or a
/// system directory, before any directory is created or tightened.
pub fn refuse_system_directories() -> Result<(), String> {
    let homes = HOME_VARIABLES
        .iter()
        .map(|name| {
            let value = std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from);
            (*name, value)
        })
        .collect::<Vec<_>>();
    refuse_system_directories_in(&homes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_root_and_system_directories_are_never_the_kernels_own() {
        for system in [
            "/",
            "/tmp",
            "/home",
            "/etc",
            "/usr/local",
            "/var/tmp",
            "/tmp/",
            "/usr/../tmp",
        ] {
            assert!(is_system_directory(Path::new(system)), "{system}");
            let refusal = refuse_system_directory("CHARIOX_HOME", Path::new(system)).unwrap_err();
            assert!(refusal.contains("a system directory"), "{refusal}");
        }
        for own in [
            "/root/.chariox",
            "/var/lib/chariox/home",
            "/tmp/chariox-0",
            "/home/ada",
        ] {
            assert!(!is_system_directory(Path::new(own)), "{own}");
        }
    }

    /// The environment of the kernel that set `/` to mode 700 on 2026-12-10: an inline script's
    /// `${d}` was emptied before it ran, which left `HOME=/home` and `CHARIOX_HOME=/chariox`.
    #[test]
    fn the_environment_an_emptied_variable_leaves_is_refused_before_anything_is_created() {
        let home = refuse_system_directories_in(&[
            ("CHARIOX_HOME", None),
            ("HOME", Some(PathBuf::from("/home"))),
        ])
        .unwrap_err();
        assert!(
            home.contains("HOME is `/home`, a system directory"),
            "{home}"
        );
        let top_level = format!("/chariox-row1028-{:x}", rand::random::<u64>());
        let created =
            refuse_system_directories_in(&[("CHARIOX_HOME", Some(PathBuf::from(&top_level)))])
                .unwrap_err();
        assert!(created.contains("directly under `/`"), "{created}");
        assert!(!Path::new(&top_level).exists());
    }

    #[test]
    fn a_directory_of_the_kernels_own_is_accepted() {
        let home = std::env::temp_dir().join(format!("chx-row1028-{:x}", rand::random::<u64>()));
        refuse_system_directories_in(&[
            ("CHARIOX_HOME", Some(home.join("chariox"))),
            ("HOME", Some(home.join("home"))),
            ("XDG_STATE_HOME", None),
        ])
        .unwrap();
        assert!(!home.exists(), "the check creates nothing");
    }
}
