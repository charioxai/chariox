//! The shell Claude runs an agent's commands in, with an empty input.
//!
//! Claude closes the input of a plain command, but not of one that holds a `<` anywhere (a file
//! read in, a here-document): that one gets a socket nobody writes to or closes. A part of it that
//! reads its input (a search whose file list came out empty, `cat`, a program that asks something)
//! then waits for ever, and the turn with it. The kernel hands Claude a small front for the
//! person's own shell instead: the same shell, the same arguments, and an input that ends at once.
//! What a command pipes or redirects itself is untouched.
use std::io;
use std::path::{Path, PathBuf};

use super::is_executable_file;

/// Read by Claude before it looks for a shell; it takes only a path that names bash or zsh.
pub(super) const CLAUDE_SHELL_ENV: &str = "CLAUDE_CODE_SHELL";
const KINDS: [&str; 2] = ["zsh", "bash"];

/// The shell the person chose in Claude's own settings, which lie beside its state file (or in
/// `.claude` there). The settings the kernel passes would win over it.
pub(super) fn chosen_in_settings(state_file: &Path) -> Option<PathBuf> {
    let folder = state_file.parent()?;
    ["settings.json", ".claude/settings.json"]
        .into_iter()
        .filter_map(|name| std::fs::read(folder.join(name)).ok())
        .filter_map(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .find_map(|settings| Some(settings["env"][CLAUDE_SHELL_ENV].as_str()?.into()))
}

/// Writes the front for the person's shell into `folder`: the `chosen` one first. `None` on a machine without bash or
/// zsh: Claude then reports the missing shell itself.
pub(super) fn materialize(folder: &Path, chosen: Option<PathBuf>) -> io::Result<Option<PathBuf>> {
    let [claude, shell] =
        [CLAUDE_SHELL_ENV, "SHELL"].map(|name| std::env::var_os(name).map(PathBuf::from));
    let Some((shell, kind)) = persons_shell([chosen, claude, shell]) else {
        return Ok(None);
    };
    let front = folder.join(kind);
    std::fs::write(&front, front_of(&shell))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&front, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(Some(front))
}

/// The shell Claude would take: the one the environment names, else zsh or bash as installed.
fn persons_shell<const N: usize>(named: [Option<PathBuf>; N]) -> Option<(PathBuf, &'static str)> {
    let kind_of = |path: &Path| {
        let name = path.file_name()?.to_str()?;
        KINDS.into_iter().find(|kind| name.contains(kind))
    };
    named
        .into_iter()
        .flatten()
        .filter(|path| path.is_absolute() && is_executable_file(path))
        .find_map(|path| kind_of(&path).map(|kind| (path, kind)))
        .or_else(|| {
            let installed: Vec<PathBuf> = std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
                .unwrap_or_default()
                .into_iter()
                .chain(["/bin", "/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"].map(Into::into))
                .filter(|folder: &PathBuf| folder.is_absolute())
                .collect();
            KINDS.into_iter().find_map(|kind| {
                installed
                    .iter()
                    .map(|folder| folder.join(kind))
                    .find(|path| is_executable_file(path))
                    .map(|path| (path, kind))
            })
        })
}

/// Commands see the person's shell in `SHELL`, not this front: a terminal program they start opens
/// a shell that can be typed into.
fn front_of(shell: &Path) -> String {
    let shell = shell.display().to_string().replace('\'', r"'\''");
    format!(
        "#!/bin/sh\nunset {CLAUDE_SHELL_ENV}\nSHELL='{shell}'\nexport SHELL\nexec '{shell}' \"$@\" </dev/null\n"
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// Runs `command` as Claude does: `<shell> -c <command>` with an input that stays open.
    fn run(front: &Path, command: &str) -> Option<String> {
        let mut child = Command::new(front)
            .args(["-c", command])
            .env(CLAUDE_SHELL_ENV, front)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let _open_input = child.stdin.take();
        let end = Instant::now() + Duration::from_secs(10);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > end {
                child.kill().unwrap();
                child.wait().unwrap();
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let out = child.wait_with_output().unwrap();
        Some(String::from_utf8(out.stdout).unwrap())
    }

    #[test]
    fn row1964_a_command_that_reads_its_input_ends_instead_of_waiting_for_ever() {
        let folder = tempfile::tempdir().unwrap();
        let front = materialize(folder.path(), None).unwrap().expect("a shell");
        // The search that stood still for 28 minutes: its file list was empty.
        assert_eq!(
            run(&front, "grep Birnbaum; echo $?").as_deref(),
            Some("1\n")
        );
        assert_eq!(run(&front, "cat; echo end").as_deref(), Some("end\n"));
        // What a command gives itself still arrives.
        assert_eq!(run(&front, "echo pear | cat").as_deref(), Some("pear\n"));
        assert_eq!(run(&front, "cat <<X\nplum\nX").as_deref(), Some("plum\n"));
        // Later shells are the person's own, and an agent's own Claude looks for itself.
        let seen = run(&front, "echo \"$SHELL ${CLAUDE_CODE_SHELL-none}\"").unwrap();
        assert!(!seen.contains(folder.path().to_str().unwrap()), "{seen}");
        assert!(seen.ends_with(" none\n"), "{seen}");
    }

    #[test]
    fn row1964_a_shell_chosen_in_claudes_settings_comes_first() {
        let folder = tempfile::tempdir().unwrap();
        let state = folder.path().join(".claude.json");
        assert_eq!(chosen_in_settings(&state), None);
        std::fs::create_dir(folder.path().join(".claude")).unwrap();
        for name in [".claude/settings.json", "settings.json"] {
            let shell = format!("/chosen/{}/bash", name.len());
            let settings = serde_json::json!({ "env": { CLAUDE_SHELL_ENV: shell } });
            std::fs::write(folder.path().join(name), settings.to_string()).unwrap();
            assert_eq!(chosen_in_settings(&state), Some(shell.into()));
        }
    }

    #[test]
    fn row1964_the_named_shell_is_kept_and_a_strange_one_is_not() {
        let folder = tempfile::tempdir().unwrap();
        let place = |name: &str| {
            use std::os::unix::fs::PermissionsExt;
            let path = folder.path().join(name);
            std::fs::write(&path, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            path
        };
        let (zsh, bash, fish) = (place("zsh"), place("bash-5"), place("fish"));
        assert_eq!(
            persons_shell([None, Some(zsh.clone())]),
            Some((zsh.clone(), "zsh"))
        );
        assert_eq!(
            persons_shell([Some(bash.clone()), Some(zsh.clone())]),
            Some((bash, "bash"))
        );
        assert_eq!(
            persons_shell([Some(fish), Some(zsh.clone())]),
            Some((zsh, "zsh"))
        );
        assert!(front_of(Path::new("/it's/bash")).contains(r"exec '/it'\''s/bash' "));
    }
}
