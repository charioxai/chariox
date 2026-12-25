//! Setup publishes a managed build toolchain version, or a Linux build machine
//! ships a native C compiler together with a configured default Rust toolchain.

use std::io::Read;
use std::path::{Path, PathBuf};

const SYSTEM_C_COMPILERS: &[&str] = &["/usr/bin/cc", "/usr/bin/gcc", "/usr/bin/clang"];
const SYSTEM_RUSTUP_HOME: &str = "/usr/local/rustup";

pub(super) fn installed_version() -> Option<String> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return None;
    }
    let home = std::env::home_dir()?;
    if let Some(managed) = read_version(&home) {
        return Some(managed);
    }
    let env_rustup = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let mut candidates = Vec::new();
    if let Some(path) = env_rustup {
        candidates.push(path);
    }
    candidates.push(home.join(".rustup"));
    candidates.push(PathBuf::from(SYSTEM_RUSTUP_HOME));
    let compilers: Vec<&Path> = SYSTEM_C_COMPILERS.iter().map(Path::new).collect();
    read_system_rust_version(&compilers, &candidates)
}

fn read_version(home: &Path) -> Option<String> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;

    let root = home.join(".local/share/chariox/build-toolchain");
    if !root.join("env/bin/x86_64-conda-linux-gnu-cc").is_file() {
        return None;
    }
    let mut marker = String::new();
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options.open(root.join("version")).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > 32 {
        return None;
    }
    file.take(33).read_to_string(&mut marker).ok()?;
    let version = marker.trim();
    (!version.is_empty()
        && version.len() <= 10
        && version.bytes().all(|byte| byte.is_ascii_digit()))
    .then(|| version.to_owned())
}

fn read_system_rust_version(compilers: &[&Path], rustup_homes: &[PathBuf]) -> Option<String> {
    if !compilers.iter().any(|path| path.is_file()) {
        return None;
    }
    for rustup_home in rustup_homes {
        if let Some(toolchain) = read_rustup_default_toolchain(rustup_home) {
            return Some(format!("rust:{toolchain}"));
        }
    }
    None
}

fn read_rustup_default_toolchain(rustup_home: &Path) -> Option<String> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;

    let settings_path = rustup_home.join("settings.toml");
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options.open(settings_path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > 4096 {
        return None;
    }
    let mut contents = String::new();
    file.take(4097).read_to_string(&mut contents).ok()?;
    let default_toolchain = parse_default_toolchain(&contents)?;
    let bin_dir = rustup_home
        .join("toolchains")
        .join(&default_toolchain)
        .join("bin");
    if !bin_dir.join("cargo").is_file() || !bin_dir.join("rustc").is_file() {
        return None;
    }
    Some(default_toolchain)
}

fn parse_default_toolchain(settings_toml: &str) -> Option<String> {
    for raw_line in settings_toml.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "default_toolchain" {
            continue;
        }
        let value = value.trim();
        let unquoted = value
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))?
            .trim();
        if unquoted.is_empty()
            || unquoted.len() > 128
            || unquoted.contains("..")
            || !unquoted
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return None;
        }
        return Some(unquoted.to_owned());
    }
    None
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod tests {
    use super::{read_system_rust_version, read_version};

    #[test]
    fn build_toolchain_version_requires_the_published_marker_and_compiler() {
        let home = crate::test_support::TestWorktree::new("build-toolchain");
        let root = home.path().join(".local/share/chariox/build-toolchain");
        let bin = root.join("env/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let compiler = bin.join("x86_64-conda-linux-gnu-cc");
        std::fs::write(&compiler, "").unwrap();
        assert_eq!(read_version(home.path()), None);

        let marker = root.join("version");
        std::fs::write(&marker, "42\n").unwrap();
        assert_eq!(read_version(home.path()).as_deref(), Some("42"));
        std::fs::write(&marker, "bad\n").unwrap();
        assert_eq!(read_version(home.path()), None);

        std::fs::write(&marker, "42\n").unwrap();
        std::fs::remove_file(compiler).unwrap();
        assert_eq!(read_version(home.path()), None);
    }

    #[test]
    fn system_rust_toolchain_requires_default_toolchain_binaries_and_c_compiler() {
        let dir = crate::test_support::TestWorktree::new("system-rust-toolchain");
        let compiler = dir.path().join("cc");
        let rustup_home = dir.path().join("rustup");
        let bin = rustup_home
            .join("toolchains")
            .join("stable-x86_64-unknown-linux-gnu")
            .join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(&compiler, "").unwrap();
        std::fs::write(bin.join("cargo"), "").unwrap();
        std::fs::write(bin.join("rustc"), "").unwrap();

        // Missing settings.toml -> not installed.
        assert_eq!(
            read_system_rust_version(&[compiler.as_path()], std::slice::from_ref(&rustup_home)),
            None
        );

        // settings.toml without default_toolchain -> not installed (Row 1169 fail-closed).
        std::fs::write(rustup_home.join("settings.toml"), "version = \"12\"\n").unwrap();
        assert_eq!(
            read_system_rust_version(&[compiler.as_path()], std::slice::from_ref(&rustup_home)),
            None
        );

        // Configured default_toolchain + cargo + rustc + C compiler -> reported.
        std::fs::write(
            rustup_home.join("settings.toml"),
            "default_toolchain = \"stable-x86_64-unknown-linux-gnu\"\nversion = \"12\"\n",
        )
        .unwrap();
        assert_eq!(
            read_system_rust_version(&[compiler.as_path()], std::slice::from_ref(&rustup_home))
                .as_deref(),
            Some("rust:stable-x86_64-unknown-linux-gnu")
        );

        // Missing C compiler -> not installed.
        std::fs::remove_file(&compiler).unwrap();
        assert_eq!(
            read_system_rust_version(&[compiler.as_path()], std::slice::from_ref(&rustup_home)),
            None
        );
    }
}
