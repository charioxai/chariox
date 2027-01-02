// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3125: however an agent starts a command, a hung one is asked about, and by its own process.
use super::*;
use std::io::{BufRead as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::Stdio;

/// What the person is asked, or nothing.
struct Asked {
    command: String,
    can_end: bool,
}

/// Reads one byte of its input, whatever its arguments, as a compiled tool that hangs would.
fn compiled_tool() -> Vec<u8> {
    const CODE: [u8; 27] = [
        0x31, 0xc0, 0x31, 0xff, 0x48, 0x89, 0xe6, 0xba, 1, 0, 0, 0, 0x0f,
        0x05, // read(0, sp, 1)
        0xb8, 60, 0, 0, 0, 0x31, 0xff, 0x0f, 0x05, 0x90, 0x90, 0x90, 0x90, // exit(0)
    ];
    let size = (120 + CODE.len()) as u64;
    let mut elf = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0".to_vec();
    for half in [2u16, 62] {
        elf.extend(half.to_le_bytes());
    }
    elf.extend(1u32.to_le_bytes());
    for word in [0x40_0078u64, 64, 0] {
        elf.extend(word.to_le_bytes());
    }
    elf.extend(0u32.to_le_bytes());
    for half in [64u16, 56, 1, 0, 0, 0] {
        elf.extend(half.to_le_bytes());
    }
    for word in [1u32, 5] {
        elf.extend(word.to_le_bytes());
    }
    for word in [0, 0x40_0000, 0x40_0000, size, size, 0x1000] {
        elf.extend(word.to_le_bytes());
    }
    elf.extend(CODE);
    elf
}

/// Tools in the shapes they are installed in: compiled, a script run through `env`, a script with
/// its interpreter's own path, a link into a package folder, and one that rewrites its title.
fn install_tools(dir: &Path) {
    let bin = dir.join("bin");
    let put = |path: &Path, text: &[u8]| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Written by another process: no thread here can hold it open while it is started.
        let mut tee = crate::process_spawn::command("tee")
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        tee.stdin.take().unwrap().write_all(text).unwrap();
        tee.wait().unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    for tool in [
        "bun", "cargo", "docker", "git", "make", "node", "ssh", "sudo", "uv",
    ] {
        put(&bin.join(tool), &compiled_tool());
    }
    let waits = "import sys\nsys.stdin.read()\n";
    let through_env = format!("#!/usr/bin/env python3\n{waits}");
    put(&bin.join("poetry"), through_env.as_bytes());
    for (tool, script) in [("yarn", "yarn.js"), ("vitest", "vitest.mjs")] {
        let installed = dir.join("lib").join(tool).join("bin").join(script);
        put(&installed, through_env.as_bytes());
        std::os::unix::fs::symlink(&installed, bin.join(tool)).unwrap();
    }
    // pnpm starts its own module, by the full path.
    let module = dir.join("lib/pnpm/bin/pnpm.mjs");
    put(&module, waits.as_bytes());
    let start = format!("#!/bin/sh\nexec python3 {} \"$@\"\n", module.display());
    put(&bin.join("pnpm"), start.as_bytes());
    let python = std::process::Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap()
        .stdout;
    let direct = format!("#!{}\n{waits}", String::from_utf8(python).unwrap().trim());
    put(&bin.join("pytest"), direct.as_bytes());
    put(&bin.join("npm"), b"#!/bin/bash\nexec -a \"npm $*\" cat\n");
    put(
        &bin.join("npx"),
        b"#!/bin/bash\nexec -a \"npm exec $*\" cat\n",
    );
    for case in ["tests/a.py", "tests/b.py"] {
        put(&dir.join(case), b"");
    }
}

/// `ran` starts in a provider that has an idle helper and starts another one with it; `reported`
/// is what the open calls say.
fn asked(dir: &Path, reported: &[&str], ran: &str) -> Option<Asked> {
    asked_after(dir, reported, ran, 1_500, QUIET_AFTER_MS + 60_000)
}

/// As [`asked`], `ahead_ms` after everything ran for `real_ms`.
fn asked_after(
    dir: &Path,
    reported: &[&str],
    ran: &str,
    real_ms: u64,
    ahead_ms: u64,
) -> Option<Asked> {
    asked_of(dir, &calls(reported), "PIPE", &[ran], real_ms, ahead_ms)
}

/// As [`asked_after`], for the provider's own `records` of its open calls. It starts each of `ran`
/// with this `input`: its helpers have a pipe to talk through.
fn asked_of(
    dir: &Path,
    records: &[serde_json::Value],
    input: &str,
    ran: &[&str],
    real_ms: u64,
    ahead_ms: u64,
) -> Option<Asked> {
    let key = format!("row3125-{}", rand::random::<u64>());
    let provider = "import subprocess, sys\n\
        helper = subprocess.Popen(['cat'], stdin=subprocess.PIPE)\n\
        print('up', flush=True)\n\
        sys.stdin.readline()\n\
        late = subprocess.Popen(['cat', '-u'], stdin=subprocess.PIPE)\n\
        stdin = getattr(subprocess, sys.argv[1])\n\
        calls = [subprocess.Popen(['/bin/bash', '-c', ran], stdin=stdin) for ran in sys.argv[2:]]\n\
        print('ran', flush=True)\n\
        sys.stdin.read()\n\
        [call.stdin.close() for call in calls if call.stdin]\n\
        [call.terminate() for call in calls]\n\
        helper.terminate()\n\
        late.terminate()\n\
        [call.wait() for call in calls]\n\
        helper.wait()\n\
        late.wait()\n";
    let path = std::env::var("PATH").unwrap();
    let mut provider = crate::process_spawn::command("python3")
        .args(["-c", provider, input])
        .args(ran)
        .env("PATH", format!("{}:{path}", dir.join("bin").display()))
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut told = std::io::BufReader::new(provider.stdout.take().unwrap());
    let mut line = String::new();
    told.read_line(&mut line).unwrap();
    let domain = PreparedDomain::for_tests().start(provider.id()).unwrap();
    bind(&domain, &key);
    // Past the slack a call's start is read with.
    std::thread::sleep(Duration::from_millis(COMMAND_START_SLACK_MS + 500));
    let started = crate::session::unix_epoch_ms();
    report(&key, records);
    provider.stdin.as_mut().unwrap().write_all(b"go\n").unwrap();
    told.read_line(&mut line).unwrap();
    std::thread::sleep(Duration::from_millis(real_ms));
    let later = crate::session::unix_epoch_ms() + ahead_ms;
    let mut found = None;
    for _ in 0..30 {
        found = still_command_for_key(&key, started - COMMAND_START_SLACK_MS, later);
        if found.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(provider.stdin.take());
    provider.wait().unwrap();
    domain.unbind_key(&key);
    found.map(answer)
}

fn bind(domain: &ProcessDomain, key: &str) {
    domain.bind_provider_key(key);
}

fn answer(still: StillCommand) -> Asked {
    Asked {
        command: still.command,
        can_end: still.can_end,
    }
}

/// An open `bash` call for each line, or one that runs no command.
fn calls(lines: &[&str]) -> Vec<serde_json::Value> {
    if lines.is_empty() {
        return vec![serde_json::json!({
            "id": "search", "tool": "web_search", "status": "running", "input": {"query": "a"}
        })];
    }
    let call = |(id, line)| {
        serde_json::json!({
            "id": format!("call-{id}"), "tool": "bash", "status": "running",
            "input": {"command": line}
        })
    };
    lines.iter().enumerate().map(call).collect()
}

fn report(key: &str, records: &[serde_json::Value]) {
    let mut calls = crate::app::ActivePromptState::default();
    for record in records {
        calls.observe_provider_tool(None, record.to_string().as_bytes());
    }
    set_open_tools_for_key(key, calls.open_tools(), true);
}

#[test]
fn row3125_every_usual_way_to_start_a_command_is_asked_about() {
    // What the agent wrote, and what the question must name. Without an End where the shell or the
    // tool changed the words: what runs then cannot be proven to be this command.
    let ways = [
        ("npm test", "npm test"),
        ("npm run build", "npm run build"),
        ("pnpm test", "pnpm.mjs test"),
        ("yarn test", "yarn test"),
        ("npx vitest run", "npx vitest run"),
        ("vitest run", "vitest run"),
        ("bun test", "bun test"),
        ("cargo test --workspace", "cargo test --workspace"),
        ("make -j4", "make -j4"),
        ("pytest -q", "pytest -q"),
        ("pytest tests/*.py", "pytest tests/*.py"),
        ("CASES=tests/a.py; pytest $CASES", "pytest $CASES"),
        ("python3 -m code", "python3 -m code"),
        ("node server.js", "node server.js"),
        ("uv run app.py", "uv run app.py"),
        ("poetry run check", "poetry run check"),
        ("bash -c 'cargo test'", "cargo test"),
        ("cd tests && pnpm test", "pnpm.mjs test"),
        ("CI=1 cargo test", "cargo test"),
        ("time cargo test", "cargo test"),
        ("timeout 600 cargo test", "timeout 600 cargo test"),
        ("sudo make install", "sudo make install"),
        ("cargo test | tail -5", "cargo test | tail -5"),
        ("cargo test > out.log 2>&1", "cargo test"),
        ("nohup cargo test", "cargo test"),
        ("sleep 50 & wait", "sleep 50"),
        ("sleep 50 <<'END'\nhello\nEND", "sleep 50"),
        ("git fetch origin", "git fetch origin"),
        ("docker compose up", "docker compose up"),
        ("ssh build uptime", "ssh build uptime"),
    ];
    let dir = tempfile::tempdir().unwrap();
    install_tools(dir.path());
    let mut missed = Vec::new();
    for some in ways.chunks(6) {
        let answers = std::thread::scope(|scope| {
            some.iter()
                .map(|(line, _)| scope.spawn(|| asked(dir.path(), &[*line], line)))
                .collect::<Vec<_>>()
                .into_iter()
                .map(|asked| asked.join().unwrap())
                .collect::<Vec<_>>()
        });
        for ((line, named), asked) in some.iter().zip(answers) {
            let (command, can_end) = match &asked {
                Some(asked) => (asked.command.as_str(), asked.can_end),
                None => ("not asked", false),
            };
            eprintln!("WAY | {line:?} | {command:?} | End: {can_end}");
            let changed = ["npx", "*", "$"].iter().any(|sign| line.contains(sign));
            if can_end == changed || !command.contains(named) {
                missed.push(*line);
            }
        }
    }
    assert!(
        missed.is_empty(),
        "not asked about by its own process: {missed:?}"
    );
}

/// Claude Code keeps a shell of its own around every command, here as its current version writes it.
#[test]
fn row3125_a_command_in_claudes_shell_is_asked_about() {
    let dir = tempfile::tempdir().unwrap();
    install_tools(dir.path());
    std::fs::write(dir.path().join("snapshot.sh"), "").unwrap();
    let mut missed = Vec::new();
    for line in [
        "pnpm test",
        "cargo test | tail -5",
        "cargo test --workspace > 'out file.log' 2>&1; echo \"done $?\"",
        "CASES=tests/a.py; pytest $CASES",
    ] {
        let ran = format!(
            "source {}/snapshot.sh 2>/dev/null || true && \\builtin shopt -u extglob failglob \
             2>/dev/null || true && {{ \\builtin unalias -- 'which'; }} >/dev/null 2>&1 || true \
             && {{ 'eval' 'case x in *) ;; esac' 2>/dev/null || :; }} && eval '{}' && pwd -P >| \
             /dev/null",
            dir.path().display(),
            line.replace('\'', "'\"'\"'"),
        );
        let answer = asked(dir.path(), &[line], &ran);
        let command = answer.as_ref().map(|asked| asked.command.as_str());
        let can_end = answer.as_ref().is_some_and(|asked| asked.can_end);
        // This shell stays, so the whole line proves the command.
        eprintln!("WAY | Claude Code: {line:?} | {command:?} | End: {can_end}");
        if !can_end {
            missed.push(line);
        }
    }
    assert!(
        missed.is_empty(),
        "not asked about by its own process: {missed:?}"
    );
}

/// The open call says `cat -v`, and another call's script runs a `cat -v` of its own.
#[test]
fn row3125_a_program_inside_another_call_cannot_be_ended() {
    let dir = tempfile::tempdir().unwrap();
    let ran = "python3 -c 'import subprocess; subprocess.run([\"cat\", \"-v\"])'; true";
    let asked = asked(dir.path(), &["cat -v", "check $ALL"], ran).unwrap();
    assert!(!asked.can_end, "{} would be ended", asked.command);
}

/// The next kernel program is not told which calls were open. What runs still counts as running,
/// and a hung command is asked about, without a guess at which one to end.
#[test]
fn row3125_a_command_that_outlives_a_kernel_change_is_still_seen() {
    let key = format!("row3125-{}", rand::random::<u64>());
    let mut provider = crate::process_spawn::command("sh")
        .args(["-c", "cat; true"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let domain = PreparedDomain::for_tests().start(provider.id()).unwrap();
    domain.bind_adopted_provider_key(&key);
    wake_for_key(&key);
    let mut asked = None;
    for _ in 0..50 {
        let later = crate::session::unix_epoch_ms() + QUIET_AFTER_MS + 60_000;
        asked = still_command_for_key(&key, 0, later);
        if asked.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let running = running_command_for_key(&key, None, crate::session::unix_epoch_ms());
    // The first call told here ends the guess.
    report(&key, &calls(&["cargo test"]));
    let after = running_command_for_key(&key, None, crate::session::unix_epoch_ms());
    drop(provider.stdin.take());
    provider.wait().unwrap();
    domain.unbind_key(&key);
    assert!(
        running.is_some(),
        "a command that runs must not read as a stalled agent"
    );
    assert!(!asked.expect("a hung command is told").can_end);
    assert!(after.is_none());
}

/// What a provider starts for itself during a turn may rightly wait for ever.
#[test]
fn row3125_an_idle_helper_is_not_asked_about() {
    let dir = tempfile::tempdir().unwrap();
    // Beside a command that works. The helpers did nothing for longer than the limit by then, the
    // command worked until just now.
    let works = "python3 -c 'while True: pass'";
    let ahead = STILL_AFTER_MS - 4_000;
    let asked_about = asked_after(dir.path(), &[works], works, 8_000, ahead);
    assert!(asked_about.is_none_or(|asked| panic!("asked about {}", asked.command)));
    // The same command, had it stopped working, is asked about.
    let waits = "python3 -c 'input()'";
    let asked_about = asked_after(dir.path(), &[waits], waits, 8_000, ahead).unwrap();
    assert!(asked_about.can_end && asked_about.command.contains("input()"));
    // An open call that is no command runs nothing that could hang.
    assert!(asked(dir.path(), &[], "cat").is_none());
}

/// The commands of a provider's own helper agent, and those inside a Codex script, are not told.
#[test]
fn row3125_a_hung_command_nobody_told_of_is_asked_about() {
    let dir = tempfile::tempdir().unwrap();
    let ahead = STILL_AFTER_MS - 4_000;
    let hung = "python3 -c 'import time; time.sleep(50)'";
    let works = "python3 -c 'while True: pass'";
    let steps = [
        (
            "OpenCode helper agent",
            serde_json::json!({
                "id": "a", "tool": "task", "status": "running",
                "input": {"description": "Check", "prompt": "Run the tests", "subagent_type": "general"}
            }),
        ),
        (
            "Codex script",
            serde_json::json!({"id": "a", "tool": "exec", "status": "running"}),
        ),
        (
            "Codex helper agent",
            serde_json::json!({"id": "a", "tool": "wait_agent", "status": "running"}),
        ),
    ];
    let mut wrong = Vec::new();
    for (name, step) in &steps {
        let mut check = |case: &str, ran: &[&str], expected: bool| {
            let asked = asked_of(
                dir.path(),
                std::slice::from_ref(step),
                "DEVNULL",
                ran,
                8_000,
                ahead,
            );
            let as_expected = match &asked {
                Some(asked) => expected && !asked.can_end && asked.command.is_empty(),
                None => !expected,
            };
            eprintln!(
                "STEP | {name}: {case} | asked: {} | {as_expected}",
                asked.is_some()
            );
            if !as_expected {
                wrong.push(format!("{name}: {case}"));
            }
        };
        check("a hung command", &[hung], true);
        check("a hung command beside one that works", &[works, hung], true);
        check("a command that works", &[works], false);
        check("only idle helpers", &[], false);
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn row3125_a_command_under_a_prefixed_name_is_known() {
    let dir = tempfile::tempdir().unwrap();
    let step = serde_json::json!({
        "id": "a", "tool": "default_api:run_command", "status": "running",
        "input": {"CommandLine": "sleep 50"}
    });
    let ahead = QUIET_AFTER_MS + 60_000;
    let asked = asked_of(dir.path(), &[step], "PIPE", &["sleep 50"], 1_500, ahead).unwrap();
    assert!(asked.can_end && asked.command == "sleep 50");
}
