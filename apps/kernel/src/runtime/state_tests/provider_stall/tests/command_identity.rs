// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::runtime::process_resources::{running_command_for_key, samples_for_key, PreparedDomain};
use std::process::Stdio;

#[tokio::test(flavor = "multi_thread")]
async fn row3125_direct_program_at_provider_launch_is_a_command() {
    check_command("direct").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn row3125_end_command_under_a_helper_leaves_the_helper_running() {
    check_command("nested").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn row3125_helpers_without_a_command_cannot_mask_provider_silence() {
    check_command("helpers").await;
}

async fn check_command(case: &str) {
    let step = running_step(&format!("row3125-{case}")).await;
    let owned = &step.runtime.owned;
    let run = owned
        .provider_store
        .get_run_for_agent(&step.room, &step.agent)
        .unwrap()
        .id()
        .to_owned();
    let dir = tempfile::tempdir().unwrap();
    // The provider and its helper stay alive on the same input pipe after the command exits.
    // The unrelated sibling even runs the same executable with a different argument.
    let script = r#"
import pathlib, subprocess, sys, time
mode = sys.argv[1]
def start(*args):
    return subprocess.Popen(args)
kids = []
if mode in ('helpers', 'nested'):
    kids.append(start('cat', '-u'))
    kids.append(start(sys.executable, '-c', sys.argv[2], 'child' if mode=='nested' else 'idle', ''))
elif mode != 'idle':
    if mode == 'child': time.sleep(2.8)
    cmd = start('cat', '-v')
    pathlib.Path('selected').write_text(str(cmd.pid))
    cmd.wait()
    pathlib.Path('continued').touch()
sys.stdin.read()
for p in kids: p.wait()
"#;
    let mut provider = crate::process_spawn::command("python3")
        .args(["-c", script, case, script])
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let domain = PreparedDomain::for_tests().start(provider.id()).unwrap();
    domain.bind_key(&run);
    owned.note_prompt_started(&run);
    if case == "nested" {
        // The helper was there before the provider's first command.
        tokio::time::sleep(std::time::Duration::from_millis(2_500)).await;
    }
    if case != "helpers" {
        owned.note_prompt_tool_output(&run, Some("tool-call"),
            br#"{"id":"tool-call","tool":"bash","status":"running","input":{"command":"/bin/bash -lc 'cat -v'"}}"#);
    }
    let later = crate::session::unix_epoch_ms() + STALLED_AFTER_MS + 60_000;
    for _ in 0..80 {
        step.runtime.reconcile_provider_stalls(later).await.unwrap();
        if case == "helpers" && samples_for_key(&run).len() == 3
            || owned
                .provider_stalls
                .lock()
                .unwrap()
                .get(&step.agent)
                .is_some_and(|s| s.notice.still.is_some())
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let samples = samples_for_key(&run);
    let active = running_command_for_key(&run, None, crate::session::unix_epoch_ms());
    let notice = owned
        .provider_stalls
        .lock()
        .unwrap()
        .get(&step.agent)
        .map(|s| s.notice.clone());
    let selected = std::fs::read_to_string(dir.path().join("selected"))
        .ok()
        .and_then(|v| v.parse::<u32>().ok());
    let target = notice
        .as_ref()
        .and_then(|n| n.still.as_ref())
        .and_then(|still| {
            samples
                .iter()
                .find(|s| s.process_id == still.process_id)
                .map(|s| s.pid)
        });
    let continued = dir.path().join("continued");
    if target.is_some() && target == selected {
        step.runtime
            .apply_stall_action_at(notice.as_ref().unwrap(), RecoveryAction::EndCommand, later)
            .await
            .unwrap();
        for _ in 0..50 {
            if continued.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
    let advanced = continued.exists();
    let provider_alive = provider.try_wait().unwrap().is_none();
    drop(provider.stdin.take());
    provider.wait().unwrap();
    owned.clear_prompt_activity(&run);
    domain.unbind_key(&run);
    if case == "helpers" {
        assert_eq!(samples.len(), 3);
        assert_eq!(active, None, "idle provider helpers are not tool calls");
        assert!(target.is_none());
    } else {
        assert!(selected.is_some());
        assert_eq!(target, selected, "End must target the exact tool process");
        assert!(
            advanced && provider_alive,
            "the caller continued and the provider survived"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn row3125_a_returned_call_is_no_longer_the_turns_wait() {
    returned_call(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn row3125_resume_still_guards_a_child_left_running_by_a_returned_call() {
    returned_call(true).await;
}

async fn returned_call(resume: bool) {
    let step = running_step("row3125-returned").await;
    let owned = &step.runtime.owned;
    let run = owned
        .provider_store
        .get_run_for_agent(&step.room, &step.agent)
        .unwrap()
        .id()
        .to_owned();
    let mut provider = crate::process_spawn::command("sh")
        .args(["-c", "cat -v; true"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let domain = PreparedDomain::for_tests().start(provider.id()).unwrap();
    domain.bind_provider_key(&run);
    owned.note_prompt_started(&run);
    owned.note_prompt_tool_output(
        &run,
        Some("call"),
        br#"{"id":"call","tool":"bash","status":"running","input":{"command":"cat -v"}}"#,
    );
    let later = crate::session::unix_epoch_ms() + STALLED_AFTER_MS + 60_000;
    let still = || crate::runtime::process_resources::still_command_for_key(&run, 0, later);
    for _ in 0..80 {
        if still().is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(still().is_some(), "open call is observed");
    owned.note_prompt_tool_output(
        &run,
        Some("call"),
        br#"{"id":"call","tool":"bash","status":"completed"}"#,
    );
    assert!(owned
        .prompt_activity
        .read()
        .get(&run)
        .unwrap()
        .running_tool()
        .is_none());
    assert!(samples_for_key(&run).iter().any(|p| p.command == "cat"));
    if resume {
        let prompt = step.prompts().remove(0);
        let agent = owned.agent_store.get_agent(&step.agent).unwrap();
        let mut notice = step.notice(&prompt);
        notice.run = Some(run.clone());
        step.runtime
            .recover_stalled_turn(&notice, &agent, &prompt, RecoveryAction::Resume)
            .await
            .unwrap();
        assert_eq!(
            step.prompts().first().map(|p| p.id().to_owned()),
            Some(prompt.id().to_owned())
        );
    } else {
        assert!(still().is_none());
        assert!(running_command_for_key(&run, None, crate::session::unix_epoch_ms()).is_none());
        step.runtime.reconcile_provider_stalls(later).await.unwrap();
        assert!(!owned
            .provider_stalls
            .lock()
            .unwrap()
            .get(&step.agent)
            .is_some_and(|s| s.notice.still.is_some()));
    }
    drop(provider.stdin.take());
    provider.wait().unwrap();
    owned.clear_prompt_activity(&run);
    domain.unbind_key(&run);
}
