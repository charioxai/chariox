//! Shell integration: the shell itself says when a typed command starts and
//! finishes (OSC 133 `C` and `D;<status>`), so completion does not depend on
//! sampling which process group owns the terminal. The hooks are handed to
//! the shell at start through its environment; no rc file is edited.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What a shell reports about the command line it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ShellMark {
    CommandStarted,
    /// `jobs` are the process groups in the shell's job table: the only way
    /// to tell which line started a background job, whatever the kernel
    /// sampled in between.
    CommandFinished {
        exit_code: Option<u32>,
        jobs: Vec<u32>,
    },
}

const OSC_PREFIX: &[u8] = b"133;";
/// Longer bodies are not ours: a `D` mark lists the shell's jobs.
const MAX_BODY: usize = 4096;

#[derive(Default)]
enum Scan {
    #[default]
    Idle,
    Escape,
    Body(Vec<u8>),
    BodyEscape(Vec<u8>),
}

/// Finds marks in the raw output, whatever the chunking.
#[derive(Default)]
pub(super) struct MarkScanner {
    scan: Scan,
}

impl MarkScanner {
    pub(super) fn feed(&mut self, bytes: &[u8]) -> Vec<ShellMark> {
        let mut marks = Vec::new();
        for &byte in bytes {
            self.scan = match (std::mem::take(&mut self.scan), byte) {
                (Scan::Idle, 0x1b) | (Scan::Escape, 0x1b) => Scan::Escape,
                (Scan::Idle, _) => Scan::Idle,
                (Scan::Escape, b']') => Scan::Body(Vec::new()),
                (Scan::Escape, _) => Scan::Idle,
                (Scan::Body(body), 0x07) => {
                    marks.extend(parse(&body));
                    Scan::Idle
                }
                (Scan::Body(body), 0x1b) => Scan::BodyEscape(body),
                (Scan::Body(mut body), byte) => {
                    body.push(byte);
                    if body.len() > MAX_BODY {
                        Scan::Idle
                    } else {
                        Scan::Body(body)
                    }
                }
                (Scan::BodyEscape(body), b'\\') => {
                    marks.extend(parse(&body));
                    Scan::Idle
                }
                (Scan::BodyEscape(_), _) => Scan::Idle,
            };
        }
        marks
    }
}

fn parse(body: &[u8]) -> Option<ShellMark> {
    let rest = body.strip_prefix(OSC_PREFIX)?;
    match rest {
        b"C" => Some(ShellMark::CommandStarted),
        b"D" => Some(ShellMark::CommandFinished {
            exit_code: None,
            jobs: Vec::new(),
        }),
        _ => {
            let fields = std::str::from_utf8(rest.strip_prefix(b"D;")?).ok()?;
            let (status, jobs) = fields.split_once(';').unwrap_or((fields, ""));
            Some(ShellMark::CommandFinished {
                exit_code: status.parse().ok(),
                jobs: jobs.split(',').filter_map(|job| job.parse().ok()).collect(),
            })
        }
    }
}

/// The hooks for the shells that support them.
pub(super) struct ShellIntegration {
    zsh_dir: Option<PathBuf>,
    bash_startup: Option<PathBuf>,
}

/// zsh reads its startup files from `$ZDOTDIR`. This one points there only
/// for `.zshenv`: it hands `$ZDOTDIR` back, reads the user's own `.zshenv`,
/// and adds the marks at the first prompt, after every rc file ran.
const ZSH_ENV: &str = r#"# Chariox terminal integration. Not a place to edit: the kernel rewrites it.
if [[ -n "${CHARIOX_ORIG_ZDOTDIR+x}" ]]; then
  if [[ -n "$CHARIOX_ORIG_ZDOTDIR" ]]; then ZDOTDIR="$CHARIOX_ORIG_ZDOTDIR"; else unset ZDOTDIR; fi
  unset CHARIOX_ORIG_ZDOTDIR
fi
[[ -r "${ZDOTDIR:-$HOME}/.zshenv" ]] && source "${ZDOTDIR:-$HOME}/.zshenv"
__chariox_precmd() {
  local status_code=$? word
  local -a pgids
  # One word per job, `state:mark:pid=state[:pid=state...]`: the first pid is
  # the process group the job leads.
  for word in ${(v)jobstates}; do
    word=${word#*:*:}
    pgids+=(${word%%=*})
  done
  print -rn -- $'\e]133;D;'"$status_code;${(j:,:)pgids}"$'\a'
}
__chariox_preexec() { print -rn -- $'\e]133;C\a'; }
__chariox_install() {
  # `$jobstates` comes from this module; not every build loads it on use.
  zmodload zsh/parameter 2>/dev/null
  if [[ -n "${CHARIOX_MACOS_CLIPBOARD_NOTICE-}" ]]; then
    print -r -- "$CHARIOX_MACOS_CLIPBOARD_NOTICE"
    unset CHARIOX_MACOS_CLIPBOARD_NOTICE
  fi
  precmd_functions=(${precmd_functions:#__chariox_install})
  precmd_functions=(__chariox_precmd $precmd_functions)
  preexec_functions=(__chariox_preexec $preexec_functions)
}
precmd_functions+=(__chariox_install)
"#;

impl ShellIntegration {
    /// Write the zsh startup stub under `root`. A shell that cannot be given
    /// marks falls back to sampling the foreground process group.
    pub(super) fn install(root: &Path) -> Self {
        let dir = root.join("zsh");
        let written = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(dir.join(".zshenv"), ZSH_ENV));
        let zsh_dir = match written {
            Ok(()) => Some(dir),
            Err(error) => {
                crate::logging::error_with_fields(
                    "room_terminal.shell_integration",
                    "zsh terminals will not report command completion: stub not written",
                    serde_json::json!({ "error": error.to_string() }),
                );
                None
            }
        };
        let bash_path = root.join("bash-startup.sh");
        let bash_startup = match std::fs::write(&bash_path, include_str!("bash_startup.sh")) {
            Ok(()) => Some(bash_path),
            Err(error) => {
                crate::logging::error_with_fields(
                    "room_terminal.shell_integration",
                    "bash terminals will not report command completion: stub not written",
                    serde_json::json!({ "error": error.to_string() }),
                );
                None
            }
        };
        Self {
            zsh_dir,
            bash_startup,
        }
    }

    pub(super) fn arguments(&self, shell: &str) -> Vec<String> {
        let mut args = Vec::new();
        if Path::new(shell)
            .file_name()
            .is_some_and(|name| name == "bash")
            && self.bash_startup.is_some()
        {
            // Run the normal login files from the first prompt hook, then
            // compose integration with what those files installed.
            args.extend(["--noprofile".into(), "--norc".into()]);
        }
        args.extend(["-l".into(), "-i".into()]);
        args
    }

    /// The startup files a shell reads to report marks.
    pub(super) fn files(&self) -> Vec<PathBuf> {
        self.zsh_dir
            .iter()
            .chain(&self.bash_startup)
            .cloned()
            .collect()
    }

    /// Environment that makes `shell` (a login shell path) report marks.
    pub(super) fn environment(&self, shell: &str) -> BTreeMap<String, String> {
        let name = Path::new(shell)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let mut env = BTreeMap::new();
        match name {
            "bash" => {
                if let Some(path) = &self.bash_startup {
                    let quoted = path.to_string_lossy().replace('\'', "'\\''");
                    env.insert("PROMPT_COMMAND".into(), format!("source '{quoted}'"));
                }
            }
            "zsh" => {
                if let Some(dir) = &self.zsh_dir {
                    env.insert(
                        "CHARIOX_ORIG_ZDOTDIR".to_string(),
                        std::env::var("ZDOTDIR").unwrap_or_default(),
                    );
                    env.insert("ZDOTDIR".to_string(), dir.display().to_string());
                }
            }
            _ => {}
        }
        env
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_marks_split_across_chunks_with_either_terminator() {
        let mut scanner = MarkScanner::default();
        let mut marks = scanner.feed(b"out\x1b]133");
        marks.extend(scanner.feed(b";C\x07more\x1b]133;D;7\x1b"));
        marks.extend(scanner.feed(b"\\\x1b]133;D\x07"));
        assert_eq!(
            marks,
            vec![
                ShellMark::CommandStarted,
                ShellMark::CommandFinished {
                    exit_code: Some(7),
                    jobs: Vec::new()
                },
                ShellMark::CommandFinished {
                    exit_code: None,
                    jobs: Vec::new()
                },
            ]
        );
    }

    #[test]
    fn a_finished_line_reports_the_jobs_the_shell_holds() {
        let mut scanner = MarkScanner::default();
        assert_eq!(
            scanner.feed(b"\x1b]133;D;0;4242,4243\x07\x1b]133;D;1;\x07"),
            vec![
                ShellMark::CommandFinished {
                    exit_code: Some(0),
                    jobs: vec![4242, 4243]
                },
                ShellMark::CommandFinished {
                    exit_code: Some(1),
                    jobs: Vec::new()
                },
            ]
        );
    }

    #[test]
    fn other_sequences_and_oversized_bodies_are_not_marks() {
        let mut scanner = MarkScanner::default();
        let mut input = b"\x1b]0;title\x07\x1b[31mred\x1b[0m\x1b]133;".to_vec();
        input.extend(vec![b'x'; MAX_BODY + 1]);
        input.extend(b"\x07\x1b]1337;D;1\x07");
        assert!(scanner.feed(&input).is_empty());
        assert_eq!(
            scanner.feed(b"\x1b]133;D;0\x07"),
            vec![ShellMark::CommandFinished {
                exit_code: Some(0),
                jobs: Vec::new()
            }]
        );
    }

    #[test]
    fn login_profile_can_replace_both_bash_hooks_without_losing_completion() {
        use crate::pty::{PtyManager, PtySpawnRequest};
        use std::time::{Duration, Instant};
        let bash = std::env::var("CHARIOX_TEST_BASH").unwrap_or_else(|_| "/bin/bash".into());
        for (index, hooks) in [
            "PROMPT_COMMAND=:",
            "PS0='profile-start '",
            "PROMPT_COMMAND=:\nPS0='profile-start '",
            "PROMPT_COMMAND='printf hook-one; printf hook-two'",
            "PROMPT_COMMAND=('printf hook-one' 'printf hook-two')",
            "declare -ax PROMPT_COMMAND=('printf hook-one' 'printf hook-two')",
            r#"hook=profile-hook; status_code=profile-status; PROMPT_COMMAND='printf "$hook/$status_code"'"#,
        ]
        .into_iter()
        .enumerate()
        {
            let root = std::env::temp_dir().join(format!(
                "chariox-hook-profile-{}-{index}",
                std::process::id()
            ));
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(
                root.join(".bash_profile"),
                format!("{hooks}\nalias profile_alias='echo profile-loaded'\n"),
            )
            .unwrap();
            let integration = ShellIntegration::install(&root.join("integration"));
            let mut env = integration.environment(&bash);
            env.insert("HOME".into(), root.display().to_string());
            env.insert("TERM".into(), "dumb".into());
            let mut pty = PtyManager::default();
            pty.spawn_interactive(PtySpawnRequest {
                agent: None,
                process_key: "hooks".into(),
                provider_run_id: "hooks".into(),
                program: bash.clone(),
                args: integration.arguments(&bash),
                env,
                env_remove: vec![],
                working_directory: Some(root.clone()),
                cols: 100,
                rows: 30,
            })
            .unwrap();
            let mut scanner = MarkScanner::default();
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut initial = Vec::new();
            while Instant::now() < deadline && initial.is_empty() {
                for chunk in pty.drain_output("hooks").unwrap() {
                    initial.extend(scanner.feed(&chunk.bytes));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            pty.write_input("hooks", b"profile_alias; (exit 7)\r")
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut marks = Vec::new();
            let mut output = Vec::new();
            while Instant::now() < deadline
                && !marks.contains(&ShellMark::CommandFinished {
                    exit_code: Some(7),
                    jobs: Vec::new()
                })
            {
                for chunk in pty.drain_output("hooks").unwrap() {
                    marks.extend(scanner.feed(&chunk.bytes));
                    output.extend_from_slice(&chunk.bytes);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            pty.remove_process_retrying("hooks").unwrap();
            std::fs::remove_dir_all(&root).unwrap();
            assert!(
                String::from_utf8_lossy(&output).contains("profile-loaded"),
                "the login profile alias did not run"
            );
            if hooks.contains("hook-one") {
                let output = String::from_utf8_lossy(&output);
                assert!(output.contains("hook-onehook-two"), "{hooks}: {output}");
            }
            if hooks.contains("profile-hook") {
                let output = String::from_utf8_lossy(&output);
                assert!(output.contains("profile-hook/profile-status"), "{output}");
            }
            assert!(
                marks.contains(&ShellMark::CommandStarted),
                "{hooks}: {marks:?}"
            );
            assert!(
                marks.contains(&ShellMark::CommandFinished {
                    exit_code: Some(7),
                    jobs: Vec::new()
                }),
                "{hooks}: {marks:?}"
            );
        }
    }

    #[test]
    fn only_bash_and_zsh_are_given_hooks() {
        let root = std::env::temp_dir().join(format!("chariox-marks-{}", std::process::id()));
        let integration = ShellIntegration::install(&root);
        assert!(integration
            .environment("/bin/bash")
            .contains_key("PROMPT_COMMAND"));
        assert!(integration
            .environment("/usr/bin/zsh")
            .contains_key("ZDOTDIR"));
        assert!(integration.environment("/bin/sh").is_empty());
        assert!(root.join("zsh/.zshenv").is_file());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn row959_bash_and_zsh_startup_print_macos_clipboard_notice_once_and_unset_it() {
        let root = std::env::temp_dir().join(format!(
            "chariox-r959-notice-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let integration = ShellIntegration::install(&root);
        let zshenv = std::fs::read_to_string(root.join("zsh/.zshenv")).unwrap();
        assert!(zshenv.contains("CHARIOX_MACOS_CLIPBOARD_NOTICE"));
        assert!(zshenv.contains("unset CHARIOX_MACOS_CLIPBOARD_NOTICE"));

        let notice = "chariox: macOS clipboard (pbpaste/pbcopy) is unavailable";
        let startup = root.join("bash-startup.sh");
        let output = std::process::Command::new("bash")
            .args([
                "-c",
                r#"source "$1"; printf 'AFTER=[%s]\n' "${CHARIOX_MACOS_CLIPBOARD_NOTICE-}""#,
                "bash",
                startup.to_str().unwrap(),
            ])
            .env("HOME", &root)
            .env("CHARIOX_MACOS_CLIPBOARD_NOTICE", notice)
            .output()
            .expect("run bash startup script");
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains(notice), "missing notice in: {stdout}");
        assert!(
            stdout.contains("AFTER=[]"),
            "notice env var must be unset after printing once: {stdout}"
        );

        let quiet = std::process::Command::new("bash")
            .args(["-c", r#"source "$1""#, "bash", startup.to_str().unwrap()])
            .env("HOME", &root)
            .env_remove("CHARIOX_MACOS_CLIPBOARD_NOTICE")
            .output()
            .expect("run bash startup script without notice");
        assert!(quiet.status.success(), "{quiet:?}");
        assert!(
            !String::from_utf8_lossy(&quiet.stdout).contains("macOS clipboard"),
            "must stay silent when notice env var is unset"
        );
        let _ = integration;
        let _ = std::fs::remove_dir_all(root);
    }
}
