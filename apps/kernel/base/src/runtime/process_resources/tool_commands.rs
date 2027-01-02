// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A provider's own processes can appear at any time. Only an observed command
//! call identifies a process the person can end from a stalled turn.
use super::{admission, ProcessSample};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// A step of the provider that is open, and the command it runs, where the provider tells.
#[derive(Clone, PartialEq, Eq)]
pub struct ToolCommand {
    call_id: String,
    started_at_ms: u64,
    /// Empty where it does not.
    line: String,
    argv: Vec<String>,
}

impl std::fmt::Debug for ToolCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolCommand")
            .field("started_at_ms", &self.started_at_ms)
            .finish_non_exhaustive()
    }
}

fn program(file: &str) -> &str {
    file.rsplit('/').next().unwrap_or(file)
}

/// Whether running `script` is running the command `file`: `yarn` is `/usr/bin/yarn`, and `pnpm`
/// is `/usr/lib/node_modules/pnpm/bin/pnpm.mjs`. A file of the same name elsewhere is not.
fn script_of(script: &str, file: &str) -> bool {
    let name = program(script);
    script.starts_with('/')
        && !file.contains('/')
        && (name == file
            || name.split_once('.').is_some_and(|(stem, _)| stem == file)
                && script.split('/').rev().skip(1).any(|dir| dir == file))
}

fn shell_script(argv: &[String]) -> Option<&str> {
    let (binary, args) = argv.split_first()?;
    if !super::sampling::shell(binary) {
        return None;
    }
    let i = args
        .iter()
        .take_while(|arg| arg.starts_with('-'))
        .position(|arg| arg.ends_with('c'))?;
    // Login shells can put another flag after -c, as in bash -c -l SCRIPT.
    args[i + 1..]
        .iter()
        .find(|arg| !arg.starts_with('-'))
        .map(|s| s.trim())
}

// A provider can source its environment, set its shell up in any number of steps and run the
// complete command through eval. Compare the quoted text before display redaction or clipping. The
// command itself cannot hold such a step: its own quotes are written differently.
fn wrapped_script(script: &str) -> Option<String> {
    let invocation = match script.strip_prefix("source ") {
        Some(set_up) => set_up.split_once(" && eval '")?.1,
        None => script.strip_prefix("eval '")?,
    };
    admission::quoted_text(invocation)
}

// bash -lc can replace itself before the first sample. Only compare literal
// words from a final simple command. Never run or expand the supplied text.
fn literal_program(script: &str) -> Option<Vec<String>> {
    let line = script
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(script);
    let mut chars = line.char_indices();
    let mut quote = None;
    let mut start = 0;
    while let Some((i, c)) = chars.next() {
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => {
                chars.next()?;
            }
            (_, '$' | '`') => return None,
            (Some(_), _) => {}
            (_, '\'' | '"') => quote = Some(c),
            (_, ';' | '\n') => start = i + 1,
            (_, '&' | '|') if chars.next()?.1 == c => start = i + 2,
            (_, '&' | '|' | '(' | ')' | '<' | '>' | '#' | '*' | '?' | '[' | '{' | '~') => {
                return None
            }
            _ => {}
        }
    }
    let tail = line.get(start..)?.trim();
    let assignment = |arg: &String| {
        arg.split_once('=').is_some_and(|(key, _)| {
            !key.is_empty()
                && key.bytes().enumerate().all(|(i, b)| {
                    b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit())
                })
        })
    };
    let mut words = shell_words::split(tail)
        .ok()?
        .into_iter()
        .skip_while(assignment)
        .peekable();
    // It hands over to the words after it at once.
    let _ = words.next_if(|word| word == "nohup");
    if words.next_if(|word| word == "exec").is_some() {
        let _ = words.next_if(|word| word == "--");
        if words.peek()?.starts_with('-') {
            return None;
        }
    }
    Some(words.collect())
}

/// Whether its `starter` talks to `pid` through a pipe or a socket. A provider does so with what
/// it starts for itself, such as a language server; a command gets no input, a terminal, or text
/// its shell put into a pipe and closed.
fn is_talked_to(pid: u32, starter: u32) -> bool {
    let Ok(input) = std::fs::read_link(format!("/proc/{pid}/fd/0")) else {
        return false;
    };
    let kind = input.to_string_lossy();
    if !kind.starts_with("pipe:") {
        return kind.starts_with("socket:");
    }
    let Ok(files) = std::fs::read_dir(format!("/proc/{starter}/fd")) else {
        return true;
    };
    files
        .flatten()
        .any(|file| std::fs::read_link(file.path()).is_ok_and(|held| held == input))
}

/// Whether `pid` is a program of the provider's own, by its name: `opencode-pty`, which starts the
/// commands of `opencode`, or `codex-code-mode-host`. It is no command, what it starts can be one.
fn is_part_of(pid: u32, provider: u32, samples: &[ProcessSample]) -> bool {
    if samples
        .iter()
        .any(|sample| sample.pid == pid && sample.command == "opencode-pty")
    {
        return true;
    }
    let name = |pid| {
        let argv = admission::arguments_of(pid)?;
        Some(program(argv.first()?).to_owned())
    };
    name(provider)
        .zip(name(pid))
        .and_then(|(provider, name)| Some(name.strip_prefix(&provider)?.starts_with('-')))
        .unwrap_or(false)
}

impl ToolCommand {
    /// Whether the provider said which command this call runs.
    pub(crate) fn is_told(&self) -> bool {
        !self.line.is_empty()
    }

    pub(super) fn started_at_ms(&self) -> u64 {
        self.started_at_ms
    }

    /// The command as the agent wrote it, for the person to read.
    pub(super) fn shown(&self) -> String {
        admission::display(std::slice::from_ref(&self.line))
    }

    /// Names a question about this call while its process is not known.
    pub(super) fn question_id(&self) -> String {
        format!("call-{}", self.call_id)
    }

    /// Whether `argv` can be what became of this command once its shell expanded and replaced
    /// itself: it runs a program the line names, or ends in the same words. A hint, never a proof.
    fn could_have_become(&self, argv: &[String]) -> bool {
        let titled: Vec<&str> = match argv {
            [title, rest @ ..] if rest.iter().all(String::is_empty) => title.split(' ').collect(),
            _ => argv.iter().map(String::as_str).collect(),
        };
        let Some((binary, args)) = titled.split_first() else {
            return false;
        };
        let names = |word: &str| {
            self.line
                .split(|c: char| c.is_whitespace() || "'\"`;&|()".contains(c))
                .any(|named| !named.is_empty() && (program(named) == word))
        };
        names(program(binary))
            || args
                .first()
                .is_some_and(|script| script.starts_with('/') && names(program(script)))
            || self.argv.split_first().is_some_and(|(_, wanted)| {
                !wanted.is_empty()
                    && args.len() >= wanted.len()
                    && args[args.len() - wanted.len()..]
                        .iter()
                        .zip(wanted)
                        .all(|(a, b)| a == b)
            })
    }

    pub(crate) fn from_tool(
        call_id: &str,
        tool: &str,
        record: &serde_json::Map<String, serde_json::Value>,
        started_at_ms: u64,
    ) -> Arc<Self> {
        let line = Self::told_line(tool, record).unwrap_or_default();
        // Codex reports the shell invocation. The shell can exec its last
        // program before the first sample, leaving only the inner argv.
        let argv = shell_words::split(line).unwrap_or_default();
        let line = shell_script(&argv).unwrap_or(line).to_owned();
        let argv = literal_program(&line).unwrap_or_default();
        Arc::new(Self {
            call_id: call_id.to_owned(),
            started_at_ms,
            line,
            argv,
        })
    }

    fn told_line<'a>(
        tool: &str,
        record: &'a serde_json::Map<String, serde_json::Value>,
    ) -> Option<&'a str> {
        let tool = tool.to_ascii_lowercase();
        // Antigravity can put the name of a tool's owner before it.
        if !matches!(
            tool.rsplit(':').next()?,
            "bash" | "shell" | "run_command" | "exec_command" | "commandexecution"
        ) {
            return None;
        }
        let input = record.get("input").or_else(|| record.get("args"))?;
        ["command", "CommandLine", "cmd"]
            .iter()
            .find_map(|k| input.get(*k)?.as_str())
            .map(str::trim)
    }

    fn can_match_same_program(&self, other: &Self) -> bool {
        self.line == other.line
            || match (self.argv.split_first(), other.argv.split_first()) {
                (Some((a, args)), Some((b, rest))) => program(a) == program(b) && args == rest,
                _ => false,
            }
    }

    fn same_program(&self, other: &Self) -> bool {
        matches!((self.argv.first(), other.argv.first()), (Some(a), Some(b)) if program(a) == program(b))
    }

    fn matches_process(
        &self,
        argv: &[String],
        name: &str,
        allow_title: impl FnOnce() -> bool,
    ) -> bool {
        // A program such as npm can replace all its arguments with one
        // process title. Only the complete literal command identifies it.
        if !self.argv.is_empty()
            && argv.split_first().is_some_and(|(title, rest)| {
                rest.iter().all(String::is_empty) && *title == self.argv.join(" ")
            })
            && allow_title()
        {
            return true;
        }
        // A PATH lookup of an executable script leaves the interpreter in argv[0], its own
        // flags, then the script. The process is named after the script (pytest), or after the
        // interpreter where the first line goes through env (pnpm, yarn: node).
        self.matches(argv)
            || self.argv.split_first().is_some_and(|(file, args)| {
                let interpreter = argv.first().map(|binary| program(binary));
                let Some(at) = argv.len().checked_sub(args.len() + 1).filter(|at| *at > 0) else {
                    return false;
                };
                // Node names its first thread itself.
                (name == file || interpreter == Some(name) || name.ends_with("MainThread"))
                    && argv[1..at].iter().all(|flag| flag.starts_with('-'))
                    && script_of(&argv[at], file)
                    && argv[at + 1..] == *args
            })
    }

    fn matches(&self, argv: &[String]) -> bool {
        if shell_script(argv).is_some_and(|script| {
            script == self.line
                || wrapped_script(script).is_some_and(|inner| inner.trim() == self.line)
        }) {
            return true;
        }
        let Some((file, args)) = self.argv.split_first() else {
            return false;
        };
        let Some((binary, actual)) = argv.split_first() else {
            return false;
        };
        let same_file = |path: &str| file == path || (!file.contains('/') && program(path) == file);
        (same_file(binary) && args == actual)
            || (file.contains('/')
                && actual
                    .split_first()
                    .is_some_and(|(script, rest)| file == script && args == rest))
    }
}

pub(super) type OpenTools = BTreeMap<String, Vec<Arc<ToolCommand>>>;

// An identical call in a shared provider can return before the next
// sample. Its child cannot then be attributed to the remaining caller.
// Keep the ambiguity only for the lifetime of that overlapping call.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Calls {
    pub(super) open: OpenTools,
    ambiguous: Vec<(String, Arc<ToolCommand>)>,
    shared_titles: Vec<(String, Arc<ToolCommand>)>,
    /// When this provider's first command call began. What it started before is its own helper.
    pub(super) first_command_at_ms: Option<u64>,
    /// Told calls that returned, from the start of the longest open one on. What such a call left
    /// running, such as a server, is nothing another step waits for.
    returned: Vec<(String, Arc<ToolCommand>)>,
}

impl Calls {
    pub(super) fn set(&mut self, key: &str, tools: Option<Vec<Arc<ToolCommand>>>) {
        if self.open.get(key) == tools.as_ref() {
            return;
        }
        let begun = tools.iter().flatten().map(|call| call.started_at_ms);
        self.first_command_at_ms = begun.chain(self.first_command_at_ms).min();
        let old = match tools {
            Some(tools) => self.open.insert(key.to_owned(), tools),
            None => self.open.remove(key),
        };
        let opened = self.open.values().flatten().map(|call| call.started_at_ms);
        if let Some(opened) = opened.min() {
            self.returned.retain(|(_, call)| {
                call.started_at_ms + 2 * super::COMMAND_START_SLACK_MS > opened
            });
        }
        let Some(old) = old else { return };
        for conflicts in [&mut self.ambiguous, &mut self.shared_titles] {
            conflicts.retain(|(owner, call)| {
                self.open
                    .get(owner)
                    .is_some_and(|tools| tools.contains(call))
            });
        }
        for ended in old {
            if self.contains(key, &ended) {
                continue;
            }
            if ended.is_told() {
                self.returned.push((key.to_owned(), ended.clone()));
            }
            for (owner, commands) in &self.open {
                for call in commands {
                    let conflicts = if ended.can_match_same_program(call) {
                        &mut self.ambiguous
                    } else if ended.same_program(call) {
                        &mut self.shared_titles
                    } else {
                        continue;
                    };
                    let pair = (owner.clone(), call.clone());
                    if !conflicts.contains(&pair) {
                        conflicts.push(pair);
                    }
                }
            }
        }
    }

    // npm can drop flags when rewriting its title. Even after an overlapping
    // call returns, its process can still be present in the next sample.
    fn unique_title(&self, key: &str, call: &ToolCommand) -> bool {
        !self
            .shared_titles
            .iter()
            .any(|(owner, other)| key == owner && call == other.as_ref())
            && self
                .open
                .values()
                .flatten()
                .filter(|other| call.same_program(other))
                .nth(1)
                .is_none()
    }

    /// Whether a call that returned started `p`.
    fn left_by_returned(&self, key: &str, p: &ProcessSample) -> bool {
        let began = p.sampled_at_ms.saturating_sub(p.age_ms);
        let mut then = self
            .returned
            .iter()
            .filter(|(owner, call)| {
                owner == key && began.abs_diff(call.started_at_ms) <= super::COMMAND_START_SLACK_MS
            })
            .peekable();
        then.peek().is_some()
            && admission::arguments_of(p.pid).is_some_and(|argv| {
                then.any(|(_, call)| {
                    call.matches_process(&argv, &p.command, || true)
                        || call.could_have_become(&argv)
                })
            })
    }

    fn has_untold(&self, key: &str) -> bool {
        let open = self.open.get(key);
        open.is_some_and(|open| open.iter().any(|call| !call.is_told()))
    }

    fn contains(&self, key: &str, call: &Arc<ToolCommand>) -> bool {
        self.open.get(key).is_some_and(|tools| tools.contains(call))
    }
}

#[derive(Clone, Default)]
pub(super) struct MatchedCommands {
    pub(super) roots: BTreeMap<u32, MatchedCommand>,
    /// Command calls whose process could not be told, with every process it can be.
    pub(super) unsure: Vec<UnsureCommand>,
    /// What runs since a step began that does not tell its commands, by the run of that step.
    pub(super) untold: BTreeSet<(String, u32)>,
}

/// The call is certain, its process is not. The person hears of it when all of `candidates` stand
/// still, by what the agent wrote, and is not offered to end any of them.
#[derive(Clone)]
pub(super) struct UnsureCommand {
    key: String,
    pub(super) call: Arc<ToolCommand>,
    pub(super) candidates: BTreeSet<u32>,
}

impl UnsureCommand {
    pub(super) fn of(&self, key: &str) -> bool {
        self.key == key
    }
}

#[derive(Clone)]
pub(super) struct MatchedCommand {
    key: String,
    call: Arc<ToolCommand>,
    process_id: String,
    pub(super) effective: u32,
}

impl MatchedCommand {
    pub(super) fn owns(&self, key: &str, process_id: &str) -> bool {
        self.key == key && self.process_id == process_id
    }

    pub(super) fn open_in(&self, calls: &Calls) -> bool {
        calls.contains(&self.key, &self.call)
    }

    pub(super) fn call(&self) -> &ToolCommand {
        &self.call
    }
}

/// The provider's processes as last seen: what is its own, and who started whom.
#[derive(Clone, Copy)]
pub(super) struct Family<'a> {
    pub(super) root: u32,
    pub(super) provider: u32,
    pub(super) harness: &'a BTreeSet<u32>,
    pub(super) parents: &'a BTreeMap<u32, u32>,
    pub(super) ids: &'a BTreeMap<u32, String>,
}

impl MatchedCommands {
    /// Keeps only what still belongs to an open call.
    pub(super) fn retain_open(&mut self, calls: &Calls) {
        self.roots.retain(|_, command| command.open_in(calls));
        self.unsure
            .retain(|unsure| calls.contains(&unsure.key, &unsure.call));
        self.untold.retain(|(key, _)| calls.has_untold(key));
    }

    pub(super) fn refresh(&mut self, calls: &Calls, samples: &[ProcessSample], family: Family<'_>) {
        let Family {
            root,
            provider,
            harness,
            parents,
            ids,
        } = family;
        // ProcessTree's id follows a PID across exec but never across PID
        // reuse. Keep that evidence even when argv changes or can't be read.
        self.roots
            .retain(|pid, cmd| ids.get(pid) == Some(&cmd.process_id) && cmd.open_in(calls));
        self.unsure.clear();
        self.untold.clear();
        if calls.open.values().all(Vec::is_empty) {
            return;
        }
        let mut matches: BTreeMap<u32, (&ProcessSample, &String, &Arc<ToolCommand>)> =
            BTreeMap::new();
        for p in samples
            .iter()
            .filter(|p| !p.outlived && p.pid != root && p.pid != provider)
        {
            if self.roots.contains_key(&p.pid) {
                continue;
            }
            let since = p.sampled_at_ms.saturating_sub(p.age_ms);
            let Some(argv) = admission::arguments_of(p.pid) else {
                continue;
            };
            let mut owners = calls.open.iter().filter_map(|(key, commands)| {
                let call = commands.iter().find(|call| {
                    call.is_told()
                        && since
                            >= call
                                .started_at_ms
                                .saturating_sub(super::COMMAND_START_SLACK_MS)
                        && call.matches_process(&argv, &p.command, || calls.unique_title(key, call))
                })?;
                Some((key, call))
            });
            if let (Some((key, call)), None) = (owners.next(), owners.next()) {
                if !calls
                    .ambiguous
                    .iter()
                    .any(|(owner, other)| key == owner && call == other)
                {
                    matches.insert(p.pid, (p, key, call));
                }
            }
        }
        let matching = matches.keys().copied().collect::<BTreeSet<_>>();
        // Prefer a matching shell to a matching child so a pipeline
        // stays one job. Never walk above that shell to a provider helper.
        matches.retain(|&pid, _| {
            Self::ancestor(pid, parents, |id| {
                matching.contains(&id) || self.roots.contains_key(&id)
            })
            .is_none()
        });
        // Another call's program can start one that looks like this call's own, and so can what an
        // earlier call left running. Only the provider, a helper it had before any command, or a
        // sandbox or shell around this very line, starts this call's command.
        let helper = |id: u32| {
            samples.iter().any(|p| {
                p.pid == id
                    && calls.first_command_at_ms.is_some_and(|first| {
                        p.sampled_at_ms.saturating_sub(p.age_ms) + super::COMMAND_START_SLACK_MS
                            < first
                    })
            })
        };
        let own = |mut pid: u32, call: &ToolCommand| {
            for _ in 0..parents.len() {
                let Some(&starter) = parents.get(&pid) else {
                    return false;
                };
                if starter == root
                    || starter == provider
                    || harness.contains(&starter)
                    || is_part_of(starter, provider, samples)
                    || helper(starter)
                {
                    return true;
                }
                let around = admission::arguments_of(starter)
                    .is_some_and(|argv| argv.last().is_some_and(|last| last.trim() == call.line));
                if !around {
                    return false;
                }
                pid = starter;
            }
            false
        };
        for (&pid, &(p, key, call)) in &matches {
            let known = self.roots.len();
            self.roots
                .retain(|_, command| command.key != *key || command.call != *call);
            // Two that look the same: neither is certain any more.
            let twin = self.roots.len() != known
                || matches
                    .iter()
                    .any(|(other, (_, k, c))| *other != pid && *k == key && *c == call);
            if twin || !own(pid, call) {
                continue;
            }
            self.roots.insert(
                pid,
                MatchedCommand {
                    key: key.clone(),
                    call: call.clone(),
                    process_id: p.process_id.clone(),
                    effective: pid,
                },
            );
        }
        self.find_unsure(calls, samples, family);
    }

    /// The calls left without a process: a command as `pytest $CASES`, whose shell expanded the
    /// words and handed over, and a step that does not tell what it runs, as a helper agent's. Each
    /// may be any process that began since the call and belongs to no other: enough to tell the
    /// person that it stands still, not enough to end one.
    fn find_unsure(&mut self, calls: &Calls, samples: &[ProcessSample], family: Family<'_>) {
        let Family {
            root,
            provider,
            harness,
            parents,
            ..
        } = family;
        let (told, untold): (Vec<_>, Vec<_>) = calls
            .open
            .iter()
            .flat_map(|(key, open)| open.iter().map(move |call| (key, call)))
            .filter(|(key, call)| {
                !self
                    .roots
                    .values()
                    .any(|command| command.key == **key && command.call == **call)
            })
            .partition(|(_, call)| call.is_told());
        // Neither a command already told, nor what it started, nor what started it.
        let taken = |pid: u32| {
            self.roots.contains_key(&pid)
                || Self::ancestor(pid, parents, |id| self.roots.contains_key(&id)).is_some()
                || self
                    .roots
                    .keys()
                    .any(|root| Self::ancestor(*root, parents, |id| id == pid).is_some())
        };
        let free = samples
            .iter()
            .filter(|p| {
                !p.outlived
                    && p.pid != root
                    && p.pid != provider
                    && !harness.contains(&p.pid)
                    && !taken(p.pid)
                    && !is_part_of(p.pid, provider, samples)
            })
            .collect::<Vec<_>>();
        // Told calls first: what one of them may be is not an untold command.
        for (key, call) in told.into_iter().chain(untold) {
            let since = call
                .started_at_ms
                .saturating_sub(super::COMMAND_START_SLACK_MS);
            let born = free
                .iter()
                .filter(|p| p.sampled_at_ms.saturating_sub(p.age_ms) >= since)
                .map(|p| (p.pid, *p))
                .collect::<BTreeMap<_, _>>();
            let candidates = born
                .keys()
                .copied()
                .filter(|pid| Self::ancestor(*pid, parents, |id| born.contains_key(&id)).is_none())
                .collect::<BTreeSet<_>>();
            if !call.is_told() {
                let helper = |pid: u32| {
                    parents
                        .get(&pid)
                        .is_some_and(|starter| is_talked_to(pid, *starter))
                        && !is_part_of(pid, provider, samples)
                };
                let below_provider = |id| id == provider || harness.contains(&id);
                let found = candidates.into_iter().filter(|pid| {
                    !helper(*pid)
                        && Self::ancestor(*pid, parents, |id| below_provider(id) || helper(id))
                            .is_none_or(below_provider)
                        && !self.unsure.iter().any(|told| told.candidates.contains(pid))
                        && !calls.left_by_returned(key, born[pid])
                });
                let found = found.collect::<Vec<_>>();
                self.untold
                    .extend(found.into_iter().map(|pid| (key.clone(), pid)));
                continue;
            }
            // A helper the provider started meanwhile must not speak for the command.
            let fitting = candidates
                .iter()
                .copied()
                .filter(|pid| {
                    admission::arguments_of(*pid).is_some_and(|argv| call.could_have_become(&argv))
                })
                .collect::<BTreeSet<_>>();
            let candidates = if fitting.is_empty() {
                candidates
            } else {
                fitting
            };
            if !candidates.is_empty() {
                self.unsure.push(UnsureCommand {
                    key: key.clone(),
                    call: call.clone(),
                    candidates,
                });
            }
        }
    }

    fn ancestor(
        mut pid: u32,
        parents: &BTreeMap<u32, u32>,
        is_root: impl Fn(u32) -> bool,
    ) -> Option<u32> {
        for _ in 0..parents.len() {
            pid = *parents.get(&pid)?;
            if is_root(pid) {
                return Some(pid);
            }
        }
        None
    }

    pub(super) fn groups(&self, parents: &BTreeMap<u32, u32>) -> BTreeMap<u32, Vec<u32>> {
        let mut groups: BTreeMap<_, Vec<_>> = self
            .roots
            .keys()
            .chain(self.unsure.iter().flat_map(|unsure| &unsure.candidates))
            .chain(self.untold.iter().map(|(_, pid)| pid))
            .map(|&pid| (pid, Vec::new()))
            .collect();
        let tops = groups.keys().copied().collect::<BTreeSet<_>>();
        for &pid in parents.keys() {
            let root = tops
                .contains(&pid)
                .then_some(pid)
                .or_else(|| Self::ancestor(pid, parents, |id| tops.contains(&id)));
            if let Some(top) = root {
                groups.entry(top).or_default().push(pid);
            }
        }
        groups
    }
}

#[cfg(test)]
mod tests {
    use crate::app::ActivePromptState;

    #[cfg(target_os = "linux")]
    #[test]
    fn row3125_overlapping_calls_cannot_claim_a_rewritten_title() {
        use super::{admission, Calls, Family, MatchedCommands};
        let calls_for = |line: &str| {
            let mut prompt = ActivePromptState::default();
            let tool = serde_json::json!({
                "id": "run", "tool": "bash", "status": "running", "input": {"command": line}
            });
            prompt.observe_provider_tool(None, tool.to_string().as_bytes());
            prompt.open_tools()
        };
        // npm strips flags from its title. Use a blocked process with that
        // exact argv, independent of which node tools the host has installed.
        let mut child = crate::process_spawn::command("bash")
            .args(["-c", "exec -a 'npm test' cat"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let mut tree = super::super::sampling::ProcessTree::new(pid);
        for _ in 0..100 {
            if admission::arguments_of(pid) == Some(vec!["npm test".into()]) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let samples = super::super::tests::sample_until_listed(&mut tree, pid);
        let sample = samples.iter().find(|p| p.pid == pid).unwrap();
        let ids = [(pid, sample.process_id.clone())].into_iter().collect();
        let refresh = |roots: &mut MatchedCommands, calls: &Calls| {
            roots.refresh(
                calls,
                &samples,
                Family {
                    root: 0,
                    provider: 0,
                    harness: &Default::default(),
                    parents: &[(pid, 0)].into_iter().collect(),
                    ids: &ids,
                },
            );
            roots.roots.contains_key(&pid)
        };
        for other in ["npm test --silent", "npm --prefix web test"] {
            let mut calls = Calls::default();
            calls.set("a", calls_for("npm test"));
            let mut pinned = MatchedCommands::default();
            assert!(refresh(&mut pinned, &calls));
            calls.set("b", calls_for(other));
            assert!(refresh(&mut pinned, &calls), "a known birth is still known");
            assert!(!refresh(&mut MatchedCommands::default(), &calls), "{other}");
            calls.set("b", None);
            assert!(
                !refresh(&mut MatchedCommands::default(), &calls),
                "after {other}"
            );
        }
        drop(child.stdin.take());
        child.wait().unwrap();
    }

    #[test]
    fn row3125_match_a_rewritten_process_title_only_in_full() {
        for (line, title) in [
            ("cd web && npm test", "npm test"),
            ("npm run x", "npm run x"),
        ] {
            let mut prompt = ActivePromptState::default();
            let tool = serde_json::json!({
                "id": "run", "tool": "bash", "status": "running",
                "input": {"command": format!("/bin/bash -lc '{line}'")}
            });
            prompt.observe_provider_tool(None, tool.to_string().as_bytes());
            let command = prompt.open_tools().unwrap().remove(0);
            let longer = format!("{title}ing");
            assert!(!command.matches_process(&[longer.clone(), String::new()], &longer, || true));
            assert!(!command.matches_process(&[title, "extra"].map(String::from), title, || true));
            assert!(command.matches_process(&[title, "", ""].map(String::from), title, || true));
            assert!(command.matches_process(&[title.to_owned()], title, || true));
        }
    }

    #[test]
    fn row3125_shell_hands_over_to_its_last_literal_program() {
        let reported = |line: &str| {
            let mut prompt = ActivePromptState::default();
            let tool = serde_json::json!({
                "id": "run", "tool": "bash", "status": "running",
                "input": {"command": format!("/bin/bash -lc {}", shell_words::quote(line))}
            });
            prompt.observe_provider_tool(None, tool.to_string().as_bytes());
            prompt.open_tools().unwrap().remove(0)
        };
        let argv = ["/usr/bin/pytest", "a; b"].map(String::from);
        for line in [
            "cd repo && pytest 'a; b'",
            "cd repo\npytest 'a; b'",
            "echo x; pytest 'a; b'",
            "FOO=1 pytest 'a; b'",
            "exec pytest 'a; b'",
            "(cd a; pytest 'a; b')",
            "false || BAR='a b' exec pytest 'a; b'",
        ] {
            let cmd = reported(line);
            assert!(cmd.matches(&argv), "{line}");
            assert!(!cmd.matches(&["pytest".into(), "a".into()]), "{line}");
            assert!(cmd.matches(&["bash".into(), "-lc".into(), line.into()]));
        }
        let pytest = reported("cd repo && pytest");
        let script = ["/usr/bin/python3", "/usr/local/bin/pytest"].map(String::from);
        assert!(pytest.matches_process(&script, "pytest", || true));
        assert!(!pytest.matches_process(&script, "cat", || true));
        let timeout = reported("timeout 60 pytest 'a; b'");
        assert!(timeout.matches(&["timeout", "60", "pytest", "a; b"].map(String::from)));
        assert!(!timeout.matches(&argv));
        for line in [
            "echo \"; pytest 'a; b'\"",
            "echo ok # ; pytest 'a; b'",
            "echo $(pytest 'a; b')",
            "echo x | pytest 'a; b'",
            "pytest $CASE",
        ] {
            assert!(!reported(line).matches(&argv), "{line}");
        }
    }

    #[test]
    fn row3125_match_the_whole_pipeline_inside_a_provider_shell() {
        let mut prompt = ActivePromptState::default();
        let tool = serde_json::json!({
            "id": "pipe", "tool": "Bash", "status": "running",
            "input": {"command": "rg -n 'pear' src | head -3"}
        });
        prompt.observe_provider_tool(None, tool.to_string().as_bytes());
        let commands = prompt.open_tools().unwrap();
        let command = &commands[0];
        let wrapper = |line: &str| ["/bin/bash", "-c", "-l", line].map(String::from);
        assert!(command.matches(&wrapper(
            r#"source /tmp/snapshot.sh && eval 'rg -n '"'"'pear'"'"' src | head -3' < /dev/null && pwd -P >| '/tmp/x'"#
        )));
        assert!(!command.matches(&wrapper(
            r#"source /tmp/snapshot.sh && eval 'rg -n '"'"'pear'"'"' src | head -30' < /dev/null"#
        )));
        assert!(!command.matches(&wrapper(
            r#"echo eval 'rg -n '"'"'pear'"'"' src | head -3'"#
        )));
        assert!(command.matches(&wrapper(
            r#"source /tmp/snapshot.sh 2>/dev/null || true && \builtin shopt -u extglob 2>/dev/null || true && { \builtin unalias -- 'which'; } >/dev/null 2>&1 || true && { 'eval' 'case ":$P:" in *) ;; esac' 2>/dev/null || :; } && eval 'rg -n '"'"'pear'"'"' src | head -3' && pwd -P >| /tmp/x"#
        )));
    }

    #[test]
    fn row3125_match_the_reported_command_and_keep_it_across_output_only_updates() {
        let mut prompt = ActivePromptState::default();
        for (tool, input) in [
            (
                "Bash",
                serde_json::json!({"command":"python3 -c 'import signal; signal.pause()'"}),
            ),
            (
                "run_command",
                serde_json::json!({"CommandLine":"python3 -c 'import signal; signal.pause()'"}),
            ),
            (
                "bash",
                serde_json::json!({"command":"/bin/bash -lc \"python3 -c 'import signal; signal.pause()'\""}),
            ),
        ] {
            let opened =
                serde_json::json!({"id":"one","tool":tool,"input": input,"status":"running"});
            assert!(prompt.observe_provider_tool(None, opened.to_string().as_bytes()));
            prompt.observe_provider_tool(
                None,
                br#"{"id":"one","status":"running","output":"started"}"#,
            );
            let commands = prompt.open_tools().unwrap();
            let command = &commands[0];
            assert!(command.matches(&[
                "/usr/bin/python3".into(),
                "-c".into(),
                "import signal; signal.pause()".into()
            ]));
            assert!(command.matches(&[
                "/bin/bash".into(),
                "-lc".into(),
                "python3 -c 'import signal; signal.pause()'".into()
            ]));
            assert!(!command.matches(&["python3".into(), "-c".into(), "import signal".into()]));
            assert!(!command.matches(&["codex-code-mode-host".into()]));
            prompt.observe_provider_tool(None, br#"{"id":"one","status":"completed"}"#);
            assert!(prompt.open_tools().is_none());
        }
    }
}
