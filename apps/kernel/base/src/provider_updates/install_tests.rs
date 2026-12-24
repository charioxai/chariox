//! Each installer's layout, as it leaves it on disk, maps to one install with its version.
use std::path::{Path, PathBuf};

use super::{install_of, Install, Installer, Ownership, UpdatePath};
use crate::local::ComponentId;
use crate::test_temp_dir::TestTempDir;

fn file(path: &Path, text: &str) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    path.to_path_buf()
}

fn package(directory: &Path, name: &str, version: &str) {
    file(
        &directory.join("package.json"),
        &format!(r#"{{"name":"{name}","version":"{version}"}}"#),
    );
}

fn link(target: &Path, link: &Path) -> PathBuf {
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(target, link).unwrap();
    link.to_path_buf()
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap()
}

#[test]
fn the_codex_npm_launcher_and_its_nested_platform_binary_are_the_official_package() {
    let temp = TestTempDir::new("provider-install-codex-npm");
    let official = temp.path().join("lib/node_modules/@openai/codex");
    package(&official, "@openai/codex", "0.170.0");
    let launcher = file(&official.join("bin/codex.js"), "");
    // The platform package is published under the official name with a platform version.
    let platform = official.join("node_modules/@openai/codex-linux-x64");
    package(&platform, "@openai/codex", "0.170.0-linux-x64");
    let native = file(
        &platform.join("vendor/x86_64-unknown-linux-musl/bin/codex"),
        "",
    );
    let on_path = link(&launcher, &temp.path().join("bin/codex"));
    let from_launcher = install_of(ComponentId::Codex, &on_path);
    assert_eq!(
        from_launcher,
        Install {
            component: ComponentId::Codex,
            root: canonical(&official),
            executable: canonical(&launcher),
            ownership: Ownership::Npm {
                package: "@openai/codex",
            },
            installed_version: Some("0.170.0".into()),
        }
    );
    let from_native = install_of(ComponentId::Codex, &native);
    assert_eq!(from_native.root, canonical(&official));
    assert_eq!(from_native.ownership, from_launcher.ownership);
    assert_eq!(
        from_native.installed_version,
        from_launcher.installed_version
    );
    assert_eq!(
        from_launcher.update_path("0.177.1"),
        UpdatePath::Kernel(Installer::Npm {
            prefix: canonical(temp.path()),
            package: "@openai/codex"
        }),
        "npm installs the release into the global prefix that holds the install"
    );
}

/// npm runs as the kernel's user, so a prefix another user owns is the person's to update.
#[test]
fn an_npm_prefix_another_user_owns_is_updated_by_the_person() {
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("SKIP giving a directory to another user needs root");
        return;
    }
    let temp = TestTempDir::new("provider-install-npm-other-user");
    let official = temp.path().join("lib/node_modules/@openai/codex");
    package(&official, "@openai/codex", "0.170.0");
    let launcher = file(&official.join("bin/codex.js"), "");
    std::os::unix::fs::chown(temp.path().join("lib/node_modules"), Some(65534), None).unwrap();
    assert_eq!(
        install_of(ComponentId::Codex, &launcher).update_path("0.177.1"),
        UpdatePath::Person(Some("npm install -g @openai/codex@0.177.1".into()))
    );
}

#[test]
fn a_hoisted_platform_package_belongs_to_the_official_package_beside_it() {
    let temp = TestTempDir::new("provider-install-hoisted");
    let modules = temp.path().join("node_modules");
    package(&modules.join("@openai/codex"), "@openai/codex", "0.171.0");
    package(
        &modules.join("@openai/codex-darwin-arm64"),
        "@openai/codex",
        "0.171.0-darwin-arm64",
    );
    let native = file(
        &modules.join("@openai/codex-darwin-arm64/vendor/aarch64-apple-darwin/bin/codex"),
        "",
    );
    let install = install_of(ComponentId::Codex, &native);
    assert_eq!(install.root, canonical(&modules.join("@openai/codex")));
    assert_eq!(install.installed_version.as_deref(), Some("0.171.0"));
    assert_eq!(install.ownership.method(), crate::local::InstallMethod::Npm);
    assert_eq!(
        install.update_path("0.177.1"),
        UpdatePath::Person(None),
        "a project's node_modules is not a global install npm can update by itself"
    );
}

#[test]
fn claude_and_opencode_npm_installs_read_their_official_package() {
    let temp = TestTempDir::new("provider-install-claude-opencode-npm");
    let claude = temp.path().join("node_modules/@anthropic-ai/claude-code");
    package(&claude, "@anthropic-ai/claude-code", "2.1.300");
    let platform = claude.join("node_modules/@anthropic-ai/claude-code-linux-x64");
    package(&platform, "@anthropic-ai/claude-code-linux-x64", "2.1.300");
    let native = file(&platform.join("claude"), "");
    let install = install_of(ComponentId::Claude, &native);
    assert_eq!(install.root, canonical(&claude));
    assert_eq!(install.installed_version.as_deref(), Some("2.1.300"));
    assert_eq!(
        install.ownership,
        Ownership::Npm {
            package: "@anthropic-ai/claude-code"
        }
    );

    let opencode = temp.path().join("node_modules/@opencode/cli");
    package(&opencode, "@opencode/cli", "2.6.7");
    let platform = temp.path().join("node_modules/@opencode/cli-linux-x64");
    package(&platform, "@opencode/cli-linux-x64", "2.6.7");
    for executable in [
        file(&opencode.join("bin/opencode.exe"), ""),
        file(&platform.join("bin/opencode"), ""),
    ] {
        let install = install_of(ComponentId::Opencode, &executable);
        assert_eq!(install.root, canonical(&opencode));
        assert_eq!(install.installed_version.as_deref(), Some("2.6.7"));
    }
}

/// Version 2 is another npm package with the same command.
#[test]
fn opencode_1_gets_the_command_that_brings_it_to_version_2() {
    let temp = TestTempDir::new("provider-install-opencode-1");
    let root = temp.path().join("lib/node_modules/opencode-ai");
    package(&root, "opencode-ai", "1.19.6");
    let npm = file(&root.join("bin/opencode.exe"), "");
    let install = install_of(ComponentId::Opencode, &npm);
    assert_eq!(install.installed_version.as_deref(), Some("1.19.6"));
    assert_eq!(
        install.ownership,
        Ownership::Npm {
            package: "@opencode/cli"
        },
        "newer releases are looked up where version 2 is published"
    );
    assert_eq!(
        install.update_path("2.6.7"),
        UpdatePath::Person(Some(
            "npm uninstall -g opencode-ai && npm install -g @opencode/cli@2.6.7".into()
        ))
    );
    let brew = file(
        &temp
            .path()
            .join("homebrew/Cellar/opencode/1.19.0/bin/opencode"),
        "",
    );
    let cask = file(
        &temp
            .path()
            .join("homebrew/Caskroom/opencode-beta/1.19.0/opencode"),
        "",
    );
    let own = file(&temp.path().join(".opencode/bin/opencode"), "");
    for (executable, command) in [
        (
            npm,
            "npm uninstall -g opencode-ai && npm install -g @opencode/cli@latest",
        ),
        (brew, "brew upgrade opencode"),
        (cask, "brew upgrade --cask opencode-beta"),
        (own, "curl -fsSL https://opencode.ai/install | bash"),
    ] {
        assert_eq!(super::opencode_2_command(&executable), command);
    }
}

#[test]
fn homebrew_receipt_paths_win_over_a_bundled_npm_tree() {
    let temp = TestTempDir::new("provider-install-homebrew");
    let keg = temp.path().join("homebrew/Cellar/opencode/1.19.0_1");
    // A formula may bundle the npm package; Homebrew still owns the install.
    package(
        &keg.join("libexec/lib/node_modules/@opencode/cli"),
        "@opencode/cli",
        "1.19.0",
    );
    let binary = file(
        &keg.join("libexec/lib/node_modules/@opencode/cli/bin/opencode"),
        "",
    );
    let on_path = link(&binary, &temp.path().join("homebrew/bin/opencode"));
    let install = install_of(ComponentId::Opencode, &on_path);
    assert_eq!(
        install,
        Install {
            component: ComponentId::Opencode,
            root: canonical(&temp.path().join("homebrew/Cellar/opencode")),
            executable: canonical(&binary),
            ownership: Ownership::HomebrewFormula {
                name: "opencode".into()
            },
            installed_version: Some("1.19.0".into()),
        }
    );
    assert_eq!(
        install.update_path("2.6.7"),
        UpdatePath::Kernel(Installer::OpencodeOfficial {
            executable: canonical(&binary),
            method: "brew",
            bin_dir: Some(canonical(&temp.path().join("homebrew")).join("bin")),
        })
    );

    let cask = file(
        &temp
            .path()
            .join("homebrew/Caskroom/codex/0.170.0/codex-aarch64-apple-darwin"),
        "",
    );
    let install = install_of(ComponentId::Codex, &cask);
    assert_eq!(
        install.root,
        canonical(&temp.path().join("homebrew/Caskroom/codex"))
    );
    assert_eq!(install.installed_version.as_deref(), Some("0.170.0"));
    assert_eq!(
        install.update_path("0.177.1"),
        UpdatePath::Person(Some("brew upgrade --cask codex".into()))
    );
}

#[test]
fn claude_native_keeps_one_identity_across_versions_and_unproven_installs_are_unknown() {
    let temp = TestTempDir::new("provider-install-native");
    let versions = temp.path().join(".local/share/claude/versions");
    let old = file(&versions.join("2.1.296"), "");
    let current = file(&versions.join("2.1.327"), "");
    let on_path = link(&current, &temp.path().join(".local/bin/claude"));
    let install = install_of(ComponentId::Claude, &on_path);
    assert_eq!(install.ownership, Ownership::ClaudeNative);
    assert_eq!(
        install.ownership.method(),
        crate::local::InstallMethod::Standalone
    );
    assert_eq!(install.installed_version.as_deref(), Some("2.1.327"));
    assert_eq!(install.root, install_of(ComponentId::Claude, &old).root);
    assert_eq!(
        install.update_path("2.1.341"),
        UpdatePath::Kernel(Installer::ClaudeNative {
            executable: canonical(&current)
        }),
        "Claude's installer runs from the version this kernel launches"
    );

    // OpenCode's own installer and Antigravity leave no version a file read can prove.
    let opencode = file(&temp.path().join(".opencode/bin/opencode"), "");
    let agy = file(&temp.path().join(".local/bin/agy"), "");
    for (component, executable) in [
        (ComponentId::Opencode, opencode),
        (ComponentId::Antigravity, agy),
    ] {
        let install = install_of(component, &executable);
        assert_eq!(install.ownership, Ownership::Unknown);
        assert_eq!(install.installed_version, None);
        assert_eq!(install.update_path("1.0.0"), UpdatePath::Person(None));
        assert_eq!(install.root, canonical(&executable));
    }
}

/// What this machine's own installs are: run with `--ignored --nocapture` and the PATH and
/// HOME the kernel runs with.
#[test]
#[ignore = "reads the provider CLIs installed on the machine running it"]
fn report_this_machines_provider_installs() {
    for component in super::COMPONENTS {
        match super::launched_install(component) {
            Some(install) => eprintln!(
                "provider install {component:?}: method {:?}, version {:?}, root {}",
                install.ownership.method(),
                install.installed_version,
                install.root.display()
            ),
            None => eprintln!("provider install {component:?}: not installed"),
        }
    }
}
