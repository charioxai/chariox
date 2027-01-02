// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3125: every way a turn of each provider can stand and wait for a command. Whoever hangs is
//! asked about, "End command" only where the process is certain, and what a provider starts for
//! itself never is. The steps are those Codex 0.177.3 and OpenCode 2.6.7 sent on 2026-12-31 to a
//! kernel, and those kept from real runs of Claude Code and Antigravity.
use super::*;
use crate::runtime::process_resources::{samples_for_key, PreparedDomain};
use serde_json::{json, Value};
use std::io::{BufRead as _, Write as _};
use std::process::{Command, Stdio};
use std::time::Duration;

/// How long the processes are watched before the question, and how long ago what works last did.
const WATCHED: Duration = Duration::from_secs(8);
const WORKED_AGO_MS: u64 = 4_000;

/// Starts what it is told to, itself or through a program of its own that has no input.
const PROVIDER: &str = r#"
import json, os, shutil, subprocess, sys
me, script, kids, own, told = sys.argv[1], sys.argv[2], [], {}, None
python = shutil.which('python3')
jobs, done = (sys.stdin, 1) if me == 'provider' else (os.fdopen(30), 31)
for line in jobs:
    job = json.loads(line)
    if job['by'] != me and job['by'] not in own:
        ours, theirs = os.pipe()
        os.dup2(ours, 30); os.dup2(1, 31)
        kids.append(subprocess.Popen([job['by'], '-c', script, job['by'], script], executable=python,
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, pass_fds=(30, 31), start_new_session=True))
        own[job['by']] = os.fdopen(theirs, 'w')
    if job['by'] != me:
        print(line.strip(), file=own[job['by']], flush=True)
        continue
    if job['argv']:
        given = {'none': subprocess.DEVNULL, 'pipe': subprocess.PIPE}.get(job['input'])
        given = os.openpty()[1] if given is None else given
        kids.append(subprocess.Popen(job['argv'], executable=job.get('file'), stdin=given,
            stdout=subprocess.DEVNULL, start_new_session=True))
    os.write(done, b'ok\n')
for program in own.values(): program.close()
for kid in kids:
    if me != 'provider' or kid.args[0] not in own: kid.kill()
    kid.wait()
"#;

enum Do {
    /// The provider sends this record.
    Tell(Value),
    /// `by` starts `argv` with this input.
    Run(&'static str, &'static str, Vec<String>),
    /// Longer than the slack a start is read with, and its rounding.
    Later,
}
use Do::{Later, Run, Tell};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Asks {
    /// About this process, which can be ended.
    End(&'static str),
    /// About this process, which cannot.
    KeepWaiting(&'static str),
    /// That the agent stalled.
    Agent,
    Nothing,
}

struct Case {
    provider: &'static str,
    way: &'static str,
    steps: Vec<Do>,
    expected: Asks,
}

fn words(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|word| (*word).to_owned()).collect()
}

fn hangs(label: &str) -> Vec<String> {
    words(&["python3", "-c", "import signal; signal.pause()", label])
}

fn works(label: &str) -> Vec<String> {
    let code = "import time\nwhile True: time.sleep(.2)";
    words(&["python3", "-c", code, label])
}

fn line(label: &str) -> String {
    format!("python3 -c 'import signal; signal.pause()' {label}")
}

/// As Claude Code runs a line: its shell stays around it.
fn in_claudes_shell(line: &str) -> Vec<String> {
    let line = line.replace('\'', "'\"'\"'");
    let script =
        format!("source /dev/null 2>/dev/null || true && eval '{line}' && pwd -P >| /dev/null");
    words(&["/bin/bash", "-c", &script])
}

/// A helper the provider talks to, such as a connected tool or a language server.
fn talks(provider: &'static str) -> Do {
    Run(provider, "pipe", words(&["cat", "-u"]))
}

/// A connected tool that has a browser of its own from its sixth second on.
fn starts_a_browser() -> Vec<String> {
    let browser = "import ctypes, signal; ctypes.CDLL(None).prctl(1, 9); signal.pause()";
    let code = format!(
        "import subprocess, sys, time; time.sleep(6); \
         subprocess.Popen(['python3', '-c', '{browser}', 'B'], stdin=subprocess.DEVNULL); \
         sys.stdin.read()"
    );
    words(&["python3", "-c", &code])
}

fn cases() -> Vec<Case> {
    let claude = |id: &str, tool: &str, input: Value| {
        Tell(
            json!({"tool": tool, "status": "running", "input": input, "id": id, "started_at_ms": 0}),
        )
    };
    // `run_in_background`: the launch returns, the command goes on.
    let claude_background = |id: &str, tool: &str, input: Value| {
        Tell(
            json!({"tool": tool, "status": "completed", "input": input, "id": id,
            "started_at_ms": 0, "background": true, "finished_at_ms": null}),
        )
    };
    let step = |id: &str, tool: &str, status: &str| {
        Tell(json!({"id": id, "tool": tool, "status": status}))
    };
    let codex_command = |id: &str, label: &str| {
        Tell(
            json!({"id": id, "tool": "bash", "status": "running", "description": "cwd /work",
            "input": {"command": format!("/bin/bash -lc \"{}\"", line(label)), "cwd": "/work"},
            "raw": "process_id: 88319", "started_at_ms": 0}),
        )
    };
    let codex_wait = |id: &str| {
        Tell(
            json!({"id": id, "tool": "wait", "status": "running", "started_at_ms": 0,
            "input": {"model": null, "prompt": null, "reasoningEffort": null, "receiverThreadIds": ["helper"]}}),
        )
    };
    let opencode = |id: &str, tool: &str, status: &str, input: Value| {
        Tell(json!({"id": id, "tool": tool, "status": status, "started_at_ms": 0, "input": input}))
    };
    let helper = || json!({"agent": "general", "description": "Hang", "prompt": "Run it", "subagent_type": "general"});
    let agy = |tool: &str, input: Value| {
        Tell(
            json!({"id": "call_build", "tool": tool, "status": "in_progress", "title": null,
            "input": input, "output": null, "started_at_ms": 0}),
        )
    };
    let agy_paused = |tool: &str, input: Value| {
        Tell(
            json!({"id": "call_build", "tool": tool, "status": "completed", "title": null,
            "input": input, "output": null, "started_at_ms": 0, "background": true,
            "ephemeral_background": true, "finished_at_ms": null}),
        )
    };
    let agy_line = |label: &str| json!({"CommandLine": line(label), "WaitMsBeforeAsync": 5000});
    let pty = "opencode-pty";
    let case = |provider, way, expected, steps| Case {
        provider,
        way,
        steps,
        expected,
    };
    let mut cases = vec![
        case(
            "claude",
            "direct command",
            Asks::End("A"),
            vec![
                talks("provider"),
                claude(
                    "a",
                    "Bash",
                    json!({"command": line("A"), "description": "Hang"}),
                ),
                Run("provider", "none", in_claudes_shell(&line("A"))),
            ],
        ),
        case(
            "claude",
            "command in the background, waited for",
            Asks::End("A"),
            vec![
                claude(
                    "a",
                    "Bash",
                    json!({"command": line("A"), "run_in_background": true}),
                ),
                Run("provider", "none", in_claudes_shell(&line("A"))),
                claude_background(
                    "a",
                    "Bash",
                    json!({"command": line("A"), "run_in_background": true}),
                ),
            ],
        ),
        case(
            "claude",
            "TaskOutput for a command that began earlier",
            Asks::Nothing,
            vec![
                claude(
                    "a",
                    "Bash",
                    json!({"command": line("A"), "run_in_background": true}),
                ),
                Run("provider", "none", in_claudes_shell(&line("A"))),
                claude_background(
                    "a",
                    "Bash",
                    json!({"command": line("A"), "run_in_background": true}),
                ),
                Later,
                claude(
                    "b",
                    "TaskOutput",
                    json!({"task_id": "task", "block": true, "timeout": 600000}),
                ),
            ],
        ),
        case(
            "claude",
            "own helper agent, its command told",
            Asks::End("A"),
            vec![
                claude(
                    "a",
                    "Agent",
                    json!({"description": "Check", "prompt": "Run it"}),
                ),
                Later,
                claude("b", "Bash", json!({"command": line("A")})),
                Run("provider", "none", in_claudes_shell(&line("A"))),
            ],
        ),
        case(
            "claude",
            "own helper agent, its command not told",
            Asks::KeepWaiting("A"),
            vec![
                claude(
                    "a",
                    "Agent",
                    json!({"description": "Check", "prompt": "Run it"}),
                ),
                Later,
                talks("provider"),
                Run("provider", "none", in_claudes_shell(&line("A"))),
            ],
        ),
        case(
            "claude",
            "Monitor script, waited for",
            Asks::KeepWaiting("A"),
            vec![
                claude(
                    "a",
                    "Monitor",
                    json!({"command": line("A"), "description": "Watch"}),
                ),
                Run("provider", "none", in_claudes_shell(&line("A"))),
                claude_background(
                    "a",
                    "Monitor",
                    json!({"command": line("A"), "description": "Watch"}),
                ),
            ],
        ),
        case(
            "claude",
            "nothing hangs: a server in the background, a test works",
            Asks::Nothing,
            vec![
                claude(
                    "a",
                    "Bash",
                    json!({"command": line("SERVER"), "run_in_background": true}),
                ),
                Run("provider", "none", in_claudes_shell(&line("SERVER"))),
                claude_background(
                    "a",
                    "Bash",
                    json!({"command": line("SERVER"), "run_in_background": true}),
                ),
                Later,
                claude("b", "Bash", json!({"command": "python3 -m work WORKS"})),
                Run("provider", "none", works("WORKS")),
            ],
        ),
        case(
            "codex",
            "direct command",
            Asks::End("A"),
            vec![
                talks("provider"),
                step("call_1", "exec_command", "running"),
                codex_command("call_1", "A"),
                Run("provider", "none", hangs("A")),
            ],
        ),
        case(
            "codex",
            "exec step, then two waits",
            Asks::End("A"),
            vec![
                step("call_1", "exec", "running"),
                codex_command("exec-1", "A"),
                Run("provider", "none", hangs("A")),
                Later,
                step("call_1", "exec", "completed"),
                step("call_2", "wait", "running"),
                Later,
                step("call_2", "wait", "completed"),
                step("call_3", "wait", "running"),
            ],
        ),
        case(
            "codex",
            "own helper agent, waited for in a script",
            Asks::KeepWaiting("A"),
            vec![
                Run("codex-code-mode-host", "pipe", vec![]),
                step("call_1", "exec", "running"),
                codex_wait("exec-1"),
                Later,
                talks("provider"),
                Run("provider", "none", hangs("A")),
            ],
        ),
        case(
            "codex",
            "own helper agent, wait_agent",
            Asks::KeepWaiting("A"),
            vec![
                step("call_1", "wait_agent", "running"),
                codex_wait("call_1"),
                Later,
                Run("provider", "none", hangs("A")),
            ],
        ),
        case(
            "codex",
            "wait_agent for a command that began earlier",
            Asks::Nothing,
            vec![
                Run("provider", "none", hangs("A")),
                Later,
                step("call_1", "wait_agent", "running"),
                codex_wait("call_1"),
            ],
        ),
        case(
            "codex",
            "nothing hangs: its own programs are idle",
            Asks::Nothing,
            vec![
                step("call_1", "exec", "running"),
                Run("codex-code-mode-host", "pipe", vec![]),
                talks("provider"),
            ],
        ),
        case(
            "opencode",
            "direct command, its first",
            Asks::End("A"),
            vec![
                talks("provider"),
                step("a", "bash", "pending"),
                opencode(
                    "a",
                    "bash",
                    "running",
                    json!({"command": line("A"), "timeout": 600000}),
                ),
                Run(pty, "none", hangs("A")),
            ],
        ),
        case(
            "opencode",
            "direct command, its second",
            Asks::End("A"),
            vec![
                opencode(
                    "a",
                    "bash",
                    "running",
                    json!({"command": "true", "timeout": 600000}),
                ),
                Run(pty, "none", words(&["true"])),
                opencode(
                    "a",
                    "bash",
                    "completed",
                    json!({"command": "true", "timeout": 600000}),
                ),
                Later,
                step("b", "bash", "pending"),
                opencode(
                    "b",
                    "bash",
                    "running",
                    json!({"command": line("A"), "timeout": 600000}),
                ),
                Run(pty, "none", hangs("A")),
            ],
        ),
        case(
            "opencode",
            "command moved to the background, another works",
            Asks::Nothing,
            vec![
                opencode(
                    "a",
                    "bash",
                    "running",
                    json!({"command": line("A"), "timeout": 12000}),
                ),
                Run(pty, "none", hangs("A")),
                Later,
                opencode(
                    "a",
                    "bash",
                    "completed",
                    json!({"command": line("A"), "timeout": 12000}),
                ),
                opencode(
                    "b",
                    "bash",
                    "running",
                    json!({"command": "python3 -m work WORKS"}),
                ),
                Run(pty, "none", works("WORKS")),
            ],
        ),
        case(
            "opencode",
            "own helper agent",
            Asks::KeepWaiting("A"),
            vec![
                step("a", "task", "pending"),
                opencode("a", "task", "running", helper()),
                Later,
                talks("provider"),
                Run(pty, "none", hangs("A")),
            ],
        ),
        case(
            "opencode",
            "own helper agent, another command of it works",
            Asks::KeepWaiting("A"),
            vec![
                opencode("a", "task", "running", helper()),
                Run(pty, "none", works("WORKS")),
                Run(pty, "none", hangs("A")),
            ],
        ),
        case(
            "opencode",
            "own helper agent in the background, no step open",
            Asks::Agent,
            vec![
                opencode("a", "task", "running", helper()),
                Run(pty, "none", hangs("A")),
                opencode("a", "task", "completed", helper()),
            ],
        ),
        case(
            "opencode",
            "nothing hangs: helper agent thinks, its programs are idle",
            Asks::Nothing,
            vec![
                opencode("a", "task", "running", helper()),
                Run(pty, "none", words(&["true"])),
                talks("provider"),
            ],
        ),
        case(
            "antigravity",
            "direct command",
            Asks::End("A"),
            vec![
                talks("provider"),
                agy("run_command", agy_line("A")),
                Run(
                    "provider",
                    "terminal",
                    words(&["/bin/bash", "-c", &line("A")]),
                ),
            ],
        ),
        case(
            "antigravity",
            "direct command, prefixed name",
            Asks::End("A"),
            vec![
                agy("default_api:run_command", agy_line("A")),
                Run(
                    "provider",
                    "terminal",
                    words(&["/bin/bash", "-c", &line("A")]),
                ),
            ],
        ),
        case(
            "antigravity",
            "command in the background, waited for",
            Asks::End("A"),
            vec![
                agy("run_command", agy_line("A")),
                Run(
                    "provider",
                    "terminal",
                    words(&["/bin/bash", "-c", &line("A")]),
                ),
                step("call_build", "run_command", "completed"),
                agy_paused("run_command", agy_line("A")),
            ],
        ),
        case(
            "antigravity",
            "nothing hangs: helper agent thinks",
            Asks::Nothing,
            vec![
                agy(
                    "invoke_subagent",
                    json!({"Role": "Builder", "Prompt": "Run it"}),
                ),
                agy_paused(
                    "invoke_subagent",
                    json!({"Role": "Builder", "Prompt": "Run it"}),
                ),
                talks("provider"),
            ],
        ),
    ];
    for (way, tool) in [
        ("own helper agent", "invoke_subagent"),
        (
            "own helper agent, prefixed name",
            "default_api:invoke_subagent",
        ),
    ] {
        cases.push(case(
            "antigravity",
            way,
            Asks::KeepWaiting("A"),
            vec![
                agy(tool, json!({"Role": "Builder", "Prompt": "Run it"})),
                agy_paused(tool, json!({"Role": "Builder", "Prompt": "Run it"})),
                Later,
                talks("provider"),
                Run(
                    "provider",
                    "terminal",
                    words(&["/bin/bash", "-c", &line("A")]),
                ),
            ],
        ));
    }
    // Nothing these steps wait for hangs: another step's server, or the browser of a helper.
    let server = |provider, tool: &str| {
        let input = json!({"command": line("SERVER"), "run_in_background": true});
        vec![
            claude("a", tool, json!({"question": "Which one?"})),
            claude("b", "bash", input.clone()),
            Run(provider, "none", hangs("SERVER")),
            claude_background("b", "bash", input),
        ]
    };
    for (provider, by, tool) in [
        ("claude", "provider", "AskUserQuestion"),
        ("codex", "provider", "chariox.agents.run"),
        ("opencode", pty, "question"),
        ("antigravity", "provider", "search_web"),
    ] {
        let way = "nothing hangs: a question, a web search, beside a new server";
        cases.push(case(provider, way, Asks::Nothing, server(by, tool)));
        let way = "nothing hangs: a connected tool starts its browser";
        let steps = vec![
            Run("provider", "pipe", starts_a_browser()),
            Later,
            claude("a", tool, json!({"question": "Which one?"})),
            Later,
        ];
        cases.push(case(provider, way, Asks::Nothing, steps));
    }
    let given = format!("exec {} <<END\ntext\nEND", line("A"));
    cases.push(case(
        "codex",
        "own helper agent, a command that is given text",
        Asks::KeepWaiting("A"),
        vec![
            step("call_1", "wait_agent", "running"),
            codex_wait("call_1"),
            Later,
            Run("provider", "none", words(&["dash", "-c", &given])),
        ],
    ));
    for provider in ["claude", "codex", "opencode", "antigravity"] {
        cases.push(case(provider, "nothing hangs: a web search, helpers are idle", Asks::Nothing, vec![
            talks("provider"),
            Tell(json!({"id": "a", "tool": "web_search", "status": "running", "input": {"query": "a"}})),
            talks("provider"),
        ]));
    }
    cases
}

struct Turn {
    step: Step,
    run: String,
    /// When each step began: a later record of it says the same.
    began: std::collections::BTreeMap<String, u64>,
    provider: std::process::Child,
    told: std::io::BufReader<std::process::ChildStdout>,
    domain: crate::runtime::process_resources::ProcessDomain,
}

impl Turn {
    async fn start(name: &str, provider: &str) -> Self {
        let step = running_step(name).await;
        let owned = &step.runtime.owned;
        let run = owned
            .provider_store
            .get_run_for_agent(&step.room, &step.agent)
            .unwrap()
            .id()
            .to_owned();
        let mut provider = named(provider)
            .args(["-c", PROVIDER, "provider", PROVIDER])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let told = std::io::BufReader::new(provider.stdout.take().unwrap());
        // A program started at once with the provider counts as part of it.
        tokio::time::sleep(Duration::from_millis(4_000)).await;
        let domain = PreparedDomain::for_tests().start(provider.id()).unwrap();
        domain.bind_key(&run);
        owned.note_prompt_started(&run);
        Self {
            step,
            run,
            began: Default::default(),
            provider,
            told,
            domain,
        }
    }

    async fn act(&mut self, steps: &[Do]) {
        for step in steps {
            match step {
                Later => tokio::time::sleep(Duration::from_millis(4_000)).await,
                Tell(record) => {
                    let mut record = record.clone();
                    let id = record["id"].as_str().unwrap().to_owned();
                    if record.get("started_at_ms").is_some() {
                        let now = crate::session::unix_epoch_ms();
                        record["started_at_ms"] =
                            json!(self.began.entry(id.clone()).or_insert(now));
                    }
                    let owned = &self.step.runtime.owned;
                    owned.note_prompt_tool_output(
                        &self.run,
                        Some(&id),
                        record.to_string().as_bytes(),
                    );
                }
                Run(by, input, argv) => {
                    let job = json!({"by": by, "input": input, "argv": argv});
                    writeln!(self.provider.stdin.as_mut().unwrap(), "{job}").unwrap();
                    self.told.read_line(&mut String::new()).unwrap();
                }
            }
        }
    }

    /// When what stands still since [`WATCHED`] did so for ten minutes, and nothing else did.
    fn later() -> u64 {
        crate::session::unix_epoch_ms() + STALLED_AFTER_MS - WORKED_AGO_MS
    }

    async fn asks(&self) -> (Asks, Option<StallNotice>) {
        tokio::time::sleep(WATCHED).await;
        let owned = &self.step.runtime.owned;
        let mut notice = None;
        for _ in 0..15 {
            self.step
                .runtime
                .reconcile_provider_stalls(Self::later())
                .await
                .unwrap();
            notice = owned
                .provider_stalls
                .lock()
                .unwrap()
                .get(&self.step.agent)
                .map(|stall| stall.notice.clone());
            if notice.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let Some(asked) = notice.clone() else {
            return (Asks::Nothing, None);
        };
        let Some(still) = asked.still.as_ref() else {
            return (Asks::Agent, notice);
        };
        let room = owned.session_snapshot(&self.step.room).unwrap();
        let card = room
            .active_interactions()
            .iter()
            .find(|card| card.id() == asked.id());
        let can_end = card
            .unwrap()
            .choices()
            .iter()
            .any(|choice| choice.id() == "end_command");
        let samples = samples_for_key(&self.run);
        let pid = samples
            .iter()
            .find(|p| p.process_id == still.process_id)
            .map(|p| p.pid);
        let argv = pid.and_then(|pid| std::fs::read(format!("/proc/{pid}/cmdline")).ok());
        let argv = String::from_utf8_lossy(&argv.unwrap_or_default()).replace('\0', " ");
        let process = if argv.starts_with("opencode-pty") {
            "opencode-pty"
        } else {
            ["SERVER", "WORKS", "A", "B"]
                .into_iter()
                .find(|label| argv.split([' ', '\'']).any(|word| word == *label))
                .unwrap_or("not known")
        };
        let asks = if can_end {
            Asks::End(process)
        } else {
            Asks::KeepWaiting(process)
        };
        (asks, notice)
    }

    fn end(mut self) {
        drop(self.provider.stdin.take());
        self.provider.wait().unwrap();
        self.step.runtime.owned.clear_prompt_activity(&self.run);
        self.domain.unbind_key(&self.run);
    }
}

/// Python under the name the provider's own program has.
fn named(provider: &str) -> Command {
    use std::os::unix::process::CommandExt as _;
    let mut command = crate::process_spawn::command("python3");
    command.arg0(match provider {
        "antigravity" => "agy",
        name => name,
    });
    command
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row3125_every_way_to_wait_for_a_command() {
    let mut wrong = Vec::new();
    let mut cases = cases().into_iter().enumerate().peekable();
    while cases.peek().is_some() {
        let together = cases.by_ref().take(20).map(|(at, case)| async move {
            let mut turn = Turn::start(&format!("row3125-wait-{at}"), case.provider).await;
            turn.act(&case.steps).await;
            let (asks, _) = turn.asks().await;
            let runs = samples_for_key(&turn.run)
                .iter()
                .map(|p| format!("{} {:.40}", p.pid, p.command))
                .collect::<Vec<_>>();
            turn.end();
            (case, asks, runs)
        });
        for (case, asks, runs) in futures_util::future::join_all(together).await {
            let good = if asks == case.expected {
                "as expected"
            } else {
                "WRONG"
            };
            eprintln!(
                "TABLE | {} | {} | {asks:?} | {good}",
                case.provider, case.way
            );
            if asks != case.expected {
                wrong.push(format!(
                    "{}, {}: {asks:?}, not {:?}; it ran {runs:?}",
                    case.provider, case.way, case.expected
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// "Keep waiting" is about the one command, not about the helper agent that runs it.
#[tokio::test(flavor = "multi_thread")]
async fn row3125_keep_waiting_leaves_the_next_command_of_a_helper_agent_to_be_asked_about() {
    let mut turn = Turn::start("row3125-keep", "opencode").await;
    let step = json!({"id": "a", "tool": "task", "status": "running", "started_at_ms": 0,
        "input": {"description": "Hang", "prompt": "Run it", "subagent_type": "general"}});
    turn.act(&[Tell(step), Run("opencode-pty", "none", hangs("A"))])
        .await;
    let (first, notice) = turn.asks().await;
    if let Some(notice) = notice {
        let runtime = &turn.step.runtime;
        runtime
            .apply_stall_action_at(&notice, RecoveryAction::KeepWaiting, Turn::later())
            .await
            .unwrap();
        runtime
            .owned
            .timeout_runtime_interaction(&notice.room, &notice.id())
            .unwrap();
        runtime.owned.provider_stalls.lock().unwrap().clear();
    }
    let (kept, _) = turn.asks().await;
    turn.act(&[Run("opencode-pty", "none", hangs("B"))]).await;
    let (second, _) = turn.asks().await;
    turn.end();
    eprintln!("KEEP | first: {first:?} | kept waiting: {kept:?} | next: {second:?}");
    assert_eq!(
        (first, kept, second),
        (
            Asks::KeepWaiting("A"),
            Asks::Nothing,
            Asks::KeepWaiting("B")
        )
    );
}
