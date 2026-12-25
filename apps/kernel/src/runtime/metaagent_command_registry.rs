// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::transport::runtime_tools::{
    MetaCommandDocsArgs, MetaCommandListArgs, MetaCommandSearchArgs,
};

mod catalog;
#[cfg(test)]
mod tests;

pub(crate) use catalog::AGENT_SPAWN_USAGE;

#[cfg(test)]
pub(crate) fn all_command_names() -> Vec<&'static str> {
    catalog::commands()
        .flat_map(|doc| std::iter::once(doc.name).chain(doc.aliases.iter().copied()))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MetaCommandPolicy {
    Allow,
    #[allow(dead_code)] // Catalog policy vocabulary includes approvals.
    Approval,
    Deny,
}

impl MetaCommandPolicy {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Approval => "approval",
            Self::Deny => "deny",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct MetaCommandDoc {
    pub(crate) name: &'static str,
    pub(crate) aliases: &'static [&'static str],
    pub(crate) usage: &'static str,
    pub(crate) examples: &'static [&'static str],
    pub(crate) tags: &'static [&'static str],
    pub(crate) intents: &'static [&'static str],
    pub(crate) scope: &'static str,
    pub(crate) mutates: bool,
    pub(crate) policy: MetaCommandPolicy,
    pub(crate) authority: &'static str,
    pub(crate) routed: bool,
    pub(crate) description: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MetaCommandExecutionPolicy {
    Routed,
    Denied { message: &'static str },
    NotRouted { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MetaCommandParseError {
    message: &'static str,
}

impl MetaCommandParseError {
    pub(crate) fn message(&self) -> &'static str {
        self.message
    }
}

pub(crate) fn tokenize_command(input: &str) -> Result<Vec<String>, MetaCommandParseError> {
    let trimmed = input.trim();
    if let Some(tokens) = tokenize_agent_answer_command(trimmed)? {
        return Ok(tokens);
    }
    tokenize_shell_words(trimmed)
}

fn tokenize_shell_words(input: &str) -> Result<Vec<String>, MetaCommandParseError> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaping = false;
    for ch in input.trim().chars() {
        if escaping {
            current.push(ch);
            escaping = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaping = true;
            continue;
        }
        if let Some(active_quote) = quote {
            if ch == active_quote {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            continue;
        }
        if ch.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }
    if escaping {
        current.push('\\');
    }
    if quote.is_some() {
        return Err(MetaCommandParseError {
            message: "unterminated quote",
        });
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Ok(tokens)
}

/// Parses one shell-quoted token from the front of `input`, returning `(token, remainder)`.
fn next_shell_token(input: &str) -> Result<Option<(String, &str)>, MetaCommandParseError> {
    let trimmed = input.trim_start();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaping = false;
    for (idx, ch) in trimmed.char_indices() {
        if escaping {
            current.push(ch);
            escaping = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaping = true;
            continue;
        }
        if let Some(active_quote) = quote {
            if ch == active_quote {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            continue;
        }
        if ch.is_whitespace() {
            return Ok(Some((current, &trimmed[idx..])));
        }
        current.push(ch);
    }
    if escaping {
        current.push('\\');
    }
    if quote.is_some() {
        return Err(MetaCommandParseError {
            message: "unterminated quote",
        });
    }
    Ok(Some((current, "")))
}

/// Parses a single outer-quoted string starting at index 0 of `input`, returning `(unquoted, after)`.
/// Returns `None` if `input` does not begin with a quote or if the quote is unterminated.
fn parse_single_quoted_prefix(input: &str) -> Option<(String, &str)> {
    let mut chars = input.char_indices();
    let (_, active_quote) = chars.next()?;
    if active_quote != '\'' && active_quote != '"' {
        return None;
    }
    let mut unquoted = String::new();
    let mut escaping = false;
    for (idx, ch) in chars {
        if escaping {
            unquoted.push(ch);
            escaping = false;
            continue;
        }
        if ch == '\\' && active_quote != '\'' {
            escaping = true;
            continue;
        }
        if ch == active_quote {
            return Some((unquoted, &input[idx + ch.len_utf8()..]));
        }
        unquoted.push(ch);
    }
    None
}

/// Splits an optional trailing `--room <id>` (or refused `--kernel`/`--machine <id>`) flag off a
/// verbatim `agent answer` free-text tail so contractions, quotes and newlines stay intact.
fn split_trailing_answer_flag(rest: &str) -> Option<(&str, &'static str, String)> {
    const TRAILING_FLAGS: [&str; 3] = ["--room", "--kernel", "--machine"];
    let mut best: Option<(usize, &'static str, String)> = None;
    for flag in TRAILING_FLAGS {
        let Some(pos) = rest.rfind(flag) else {
            continue;
        };
        let before = &rest[..pos];
        if !before.ends_with(char::is_whitespace) {
            continue;
        }
        let body = before.trim_end();
        if body.is_empty() {
            continue;
        }
        let after = &rest[pos + flag.len()..];
        if !after.starts_with(char::is_whitespace) {
            continue;
        }
        let Ok(mut values) = tokenize_shell_words(after.trim_start()) else {
            continue;
        };
        if values.len() != 1 {
            continue;
        }
        if best.as_ref().is_none_or(|(best_pos, _, _)| pos > *best_pos) {
            best = Some((pos, flag, values.pop().unwrap()));
        }
    }
    best.map(|(pos, flag, value)| (rest[..pos].trim_end(), flag, value))
}

/// Tokenizes `agent answer <interaction> <free text> [--room <room-id>]` while taking free-text
/// answers verbatim (preserving apostrophes, double quotes, and newlines) and keeping existing
/// quoted forms, `--` literal separator, and flag validation intact.
fn tokenize_agent_answer_command(
    trimmed: &str,
) -> Result<Option<Vec<String>>, MetaCommandParseError> {
    let Ok(Some((first, after_first))) = next_shell_token(trimmed) else {
        return Ok(None);
    };
    if first != "agent" {
        return Ok(None);
    }
    let Ok(Some((second, after_second))) = next_shell_token(after_first) else {
        return Ok(None);
    };
    if second != "answer" {
        return Ok(None);
    }
    let Some((interaction, after_id)) = next_shell_token(after_second)? else {
        return Ok(Some(vec![first, second]));
    };
    if interaction.starts_with('-') {
        return Ok(None);
    }
    let mut tokens = vec![first, second, interaction];
    let rest = after_id.trim();
    if rest.is_empty() {
        return Ok(Some(tokens));
    }
    if let Some(after_dashdash) = rest.strip_prefix("--") {
        if after_dashdash.is_empty() {
            tokens.push("--".to_owned());
            return Ok(Some(tokens));
        }
        if after_dashdash.starts_with(char::is_whitespace) {
            tokens.push("--".to_owned());
            let literal = after_dashdash.trim_start();
            if !literal.is_empty() {
                if let Some((body, flag, value)) = split_trailing_answer_flag(literal) {
                    tokens.push(body.to_owned());
                    tokens.push(flag.to_owned());
                    tokens.push(value);
                } else {
                    tokens.push(literal.to_owned());
                }
            }
            return Ok(Some(tokens));
        }
        let Some((flag, after_flag)) = next_shell_token(rest)? else {
            return Ok(Some(tokens));
        };
        tokens.push(flag);
        let after_flag = after_flag.trim();
        if !after_flag.is_empty() {
            match tokenize_shell_words(after_flag) {
                Ok(more) => tokens.extend(more),
                Err(_) => tokens.push(after_flag.to_owned()),
            }
        }
        return Ok(Some(tokens));
    }
    if let Some((unquoted, after_quote)) = parse_single_quoted_prefix(rest) {
        if after_quote.is_empty() {
            if !unquoted.is_empty() {
                tokens.push(unquoted);
            }
            return Ok(Some(tokens));
        }
        if after_quote.starts_with(char::is_whitespace) {
            let trailing = after_quote.trim_start();
            if let Ok(flag_tokens) = tokenize_shell_words(trailing) {
                if matches!(
                    flag_tokens.as_slice(),
                    [flag, _] if matches!(flag.as_str(), "--room" | "--kernel" | "--machine")
                ) {
                    if !unquoted.is_empty() {
                        tokens.push(unquoted);
                    }
                    tokens.extend(flag_tokens);
                    return Ok(Some(tokens));
                }
            }
        }
    }
    if let Some((body, flag, value)) = split_trailing_answer_flag(rest) {
        tokens.push(body.to_owned());
        tokens.push(flag.to_owned());
        tokens.push(value);
    } else {
        tokens.push(rest.to_owned());
    }
    Ok(Some(tokens))
}

fn meta_commands() -> impl Iterator<Item = &'static MetaCommandDoc> {
    catalog::commands()
}

const MAX_SEARCH_RESULTS: usize = 5;

pub(crate) fn search_commands(args: MetaCommandSearchArgs) -> Vec<serde_json::Value> {
    let exact_query = args
        .query
        .as_deref()
        .map(normalized_exact_query)
        .filter(|query| !query.is_empty());
    let terms = args.query.as_deref().map(search_terms).unwrap_or_default();
    let filtered =
        filtered_commands(args.tag, args.scope, args.mutates, args.policy).collect::<Vec<_>>();
    let mut matches = if let Some(exact) = exact_query
        .as_deref()
        .and_then(|query| exact_command_matches(&filtered, query))
    {
        exact
            .into_iter()
            .map(|command| (command, score_command(command, &terms).unwrap_or(100)))
            .collect::<Vec<_>>()
    } else {
        filtered
            .into_iter()
            .filter_map(|command| score_command(command, &terms).map(|score| (command, score)))
            .collect::<Vec<_>>()
    };
    if !terms.is_empty() {
        matches.sort_by(|(left, left_score), (right, right_score)| {
            right_score
                .cmp(left_score)
                .then_with(|| right.routed.cmp(&left.routed))
                .then_with(|| left.policy.as_str().cmp(right.policy.as_str()))
                .then_with(|| left.name.cmp(right.name))
        });
    }
    matches
        .into_iter()
        .take(
            args.limit
                .unwrap_or(MAX_SEARCH_RESULTS)
                .clamp(1, MAX_SEARCH_RESULTS),
        )
        .map(|(command, score)| {
            serde_json::json!({
                "name": command.name,
                "routed": command.routed,
                "metaagent_policy": command.policy.as_str(),
                "search_score": score,
            })
        })
        .collect()
}

fn normalized_exact_query(query: &str) -> String {
    query
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Returns exact command matches for a normalized query when it names one specific
/// command or alias (preferring canonical `name` over secondary `aliases`). Single-word
/// command family prefixes (such as `"workflow"` or `"mcp"`) that have subcommands in
/// `filtered` return `None` so callers keep multi-command discovery.
fn exact_command_matches(
    filtered: &[&'static MetaCommandDoc],
    exact: &str,
) -> Option<Vec<&'static MetaCommandDoc>> {
    if !exact.contains(' ')
        && filtered.iter().any(|command| {
            command
                .name
                .as_bytes()
                .get(..exact.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(exact.as_bytes()))
                && command.name.as_bytes().get(exact.len()) == Some(&b' ')
        })
    {
        return None;
    }
    let exact_names = filtered
        .iter()
        .copied()
        .filter(|command| command.name.eq_ignore_ascii_case(exact))
        .collect::<Vec<_>>();
    if !exact_names.is_empty() {
        return Some(exact_names);
    }
    let exact_aliases = filtered
        .iter()
        .copied()
        .filter(|command| {
            command
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(exact))
        })
        .collect::<Vec<_>>();
    (!exact_aliases.is_empty()).then_some(exact_aliases)
}

pub(crate) fn list_commands(args: MetaCommandListArgs) -> Vec<serde_json::Value> {
    filtered_commands(args.tag, args.scope, args.mutates, args.policy)
        .take(args.limit.unwrap_or(50).clamp(1, 100))
        .map(command_json)
        .collect()
}

fn filtered_commands(
    tag: Option<String>,
    scope: Option<String>,
    mutates: Option<bool>,
    policy: Option<String>,
) -> impl Iterator<Item = &'static MetaCommandDoc> {
    meta_commands().filter(move |command| {
        tag.as_ref().is_none_or(|tag| {
            command
                .tags
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(tag))
        }) && scope
            .as_ref()
            .is_none_or(|scope| command.scope.eq_ignore_ascii_case(scope))
            && mutates.is_none_or(|mutates| command.mutates == mutates)
            && policy
                .as_ref()
                .is_none_or(|policy| command.policy.as_str().eq_ignore_ascii_case(policy))
    })
}

pub(crate) fn command_docs(args: MetaCommandDocsArgs) -> Option<serde_json::Value> {
    find_command(&args.command).map(command_json)
}

pub(crate) fn execution_policy(tokens: &[String]) -> MetaCommandExecutionPolicy {
    let Some(first) = tokens.first().map(|token| token.to_lowercase()) else {
        return MetaCommandExecutionPolicy::NotRouted {
            message: "empty metaagent command".to_string(),
        };
    };
    let normalized = if first == "provider" && tokens.get(1).is_some_and(|v| v == "accounts") {
        tokens
            .iter()
            .take(3)
            .map(|v| v.to_lowercase())
            .collect::<Vec<_>>()
            .join(" ")
    } else if first == "session" {
        tokens
            .get(1)
            .map(|subcommand| format!("session {}", subcommand.to_lowercase()))
            .unwrap_or_else(|| "session".to_string())
    } else if matches!(first.as_str(), "agent" | "workflow" | "kernel" | "goal") {
        tokens
            .get(1)
            .map(|subcommand| format!("{first} {}", subcommand.to_lowercase()))
            .unwrap_or_else(|| first.clone())
    } else {
        first.clone()
    };
    if let Some(family_policy) = routed_family_policy(&first, tokens) {
        return family_policy;
    }
    let Some(command) = find_command(&normalized).or_else(|| find_command(tokens[0].as_str()))
    else {
        return MetaCommandExecutionPolicy::NotRouted {
            message: format!(
                "`{}` is not registered for chariox.meta.run_command",
                tokens[0]
            ),
        };
    };
    match command.policy {
        MetaCommandPolicy::Deny => MetaCommandExecutionPolicy::Denied {
            message: "agents cannot attach to, switch, or delete sessions; use `room create` for a new Room and `room delete <room-id>` to delete one of your owner's Rooms, and ask the owner for anything else",
        },
        MetaCommandPolicy::Approval if !command.routed => MetaCommandExecutionPolicy::NotRouted {
            message: format!(
                "`{}` requires approval policy and is not routed for metaagent command execution yet",
                command.name
            ),
        },
        _ if command.routed => MetaCommandExecutionPolicy::Routed,
        _ => MetaCommandExecutionPolicy::NotRouted {
            message: format!(
                "`{}` is documented in the metaagent command registry but is not routed for execution yet",
                command.name
            ),
        },
    }
}

fn routed_family_policy(first: &str, tokens: &[String]) -> Option<MetaCommandExecutionPolicy> {
    match first {
        "agent" => match tokens.get(1).map(String::as_str) {
            Some(
                "list" | "ls" | "status" | "spawn" | "move" | "focus" | "alias" | "name" | "delete"
                | "destroy" | "remove" | "hide" | "show" | "unhide" | "cancel" | "steer"
                | "message" | "promote" | "withdraw-reply" | "deadline" | "children" | "revoke"
                | "answer" | "pass" | "withdraw" | "usage" | "profiles" | "settings" | "resume"
                | "parent",
            ) => Some(MetaCommandExecutionPolicy::Routed),
            Some("sub-agents")
                if matches!(
                    tokens.get(2).map(String::as_str),
                    Some("hide" | "show" | "unhide")
                ) =>
            {
                Some(MetaCommandExecutionPolicy::Routed)
            }
            Some("wait")
                if matches!(
                    tokens.get(2).map(String::as_str),
                    Some("cancel" | "cancel-all")
                ) =>
            {
                Some(MetaCommandExecutionPolicy::Routed)
            }
            _ => Some(MetaCommandExecutionPolicy::NotRouted {
                message: "only `agent list|status|spawn|move|focus|alias|delete|hide|show|sub-agents|wait|cancel|steer|message|promote|withdraw-reply|deadline|children|revoke|answer|pass|withdraw|usage|profiles|settings|resume|parent` are routed for metaagent command execution yet".to_string(),
            }),
        },
        "workflow" => match tokens.get(1).map(String::as_str) {
            None
            | Some(
                "list" | "ls" | "new" | "create" | "resolve" | "show" | "get" | "alias"
                | "archive" | "unarchive" | "delete" | "remove" | "name" | "run" | "start" | "runs" | "get-run" | "run-status" | "cancel"
                | "resume",
            ) => Some(MetaCommandExecutionPolicy::Routed),
            Some("node")
                if matches!(
                    tokens.get(2).map(String::as_str),
                    Some(
                        "add"
                            | "remove"
                            | "delete"
                            | "instructions"
                            | "instruct"
                            | "can-complete"
                            | "complete"
                            | "intermediate-output"
                            | "intermediate"
                            | "wait-for-all-inputs"
                            | "wait-all"
                            | "join"
                            | "max-turns"
                    )
                ) =>
            {
                Some(MetaCommandExecutionPolicy::Routed)
            }
            Some("endpoint")
                if matches!(
                    tokens.get(2).map(String::as_str),
                    Some("new" | "create" | "alias" | "name")
                ) =>
            {
                Some(MetaCommandExecutionPolicy::Routed)
            }
            Some("queue") if matches!(tokens.get(2).map(String::as_str), Some("list" | "move")) => {
                Some(MetaCommandExecutionPolicy::Routed)
            }
            Some("edge")
                if matches!(
                    tokens.get(2).map(String::as_str),
                    Some("add" | "remove" | "delete")
                ) =>
            {
                Some(MetaCommandExecutionPolicy::Routed)
            }
            _ => {
                if let Some(documented) = documented_workflow_command(tokens) {
                    Some(policy_for_documented_command(documented))
                } else {
                    Some(MetaCommandExecutionPolicy::NotRouted {
                        message: "routed workflow commands: `workflow list`, `workflow new`, `workflow resolve`, `workflow alias`, `workflow archive`, `workflow unarchive`, `workflow delete`, `workflow node add/remove/instructions/can-complete/intermediate-output/wait-for-all-inputs/max-turns`, `workflow endpoint new/alias`, `workflow queue list/move`, `workflow edge add/remove`, `workflow run`, `workflow runs`, `workflow get-run`, `workflow cancel`, and `workflow resume`".to_string(),
                    })
                }
            }
        },
        "trigger" => match tokens.get(1).map(String::as_str) {
            Some("notification" | "add" | "list" | "remove") => {
                Some(MetaCommandExecutionPolicy::Routed)
            }
            _ => Some(MetaCommandExecutionPolicy::NotRouted {
                message: "only `trigger notification`, `trigger add schedule`, `trigger list` and `trigger remove` are routed for room agents"
                    .to_string(),
            }),
        },
        "mcp" => match tokens.get(1).map(String::as_str) {
            Some(
                "list" | "ls" | "show" | "get" | "install-json" | "update-json"
                | "uninstall" | "remove" | "import" | "grant" | "revoke",
            ) => Some(MetaCommandExecutionPolicy::Routed),
            _ => Some(MetaCommandExecutionPolicy::NotRouted {
                message: "only `mcp list`, `mcp show`, `mcp install-json`, `mcp update-json`, `mcp uninstall`, `mcp import`, `mcp grant`, and `mcp revoke` are routed for metaagent command execution yet".to_string(),
            }),
        },
        "skills" => match tokens.get(1).map(String::as_str) {
            None | Some("list" | "ls" | "show" | "get" | "load" | "preview" | "mutate") =>
                Some(MetaCommandExecutionPolicy::Routed),
            _ => Some(MetaCommandExecutionPolicy::NotRouted {
                message: "use skills list|load|preview|mutate; skills have no grant/revoke operation".into(),
            }),
        },
        "extension" | "extensions" => match (
            tokens.get(1).map(String::as_str),
            tokens.get(2).map(String::as_str),
        ) {
            (Some("import"), Some("providers")) => Some(MetaCommandExecutionPolicy::Routed),
            (Some("grant" | "revoke"), Some("app")) => Some(MetaCommandExecutionPolicy::Routed),
            _ => Some(MetaCommandExecutionPolicy::NotRouted {
                message: "routed extension commands: `extension import providers` and `extension grant|revoke app <owned-agent-ref> <installation-id>`".to_string(),
            }),
        },
        "room" => match tokens.get(1).map(String::as_str) {
            Some("list" | "agents" | "cards" | "card" | "create" | "delete") => Some(MetaCommandExecutionPolicy::Routed),
            _ => Some(MetaCommandExecutionPolicy::NotRouted {
                message: "routed room commands: `room list`, `room agents <room-id>`, `room cards [room-id]`, `room card <card-id> [room-id]`, `room create` and `room delete <room-id>`".to_string(),
            }),
        },
        "slice" => match tokens.get(1).map(String::as_str) {
            Some("list" | "ls" | "show" | "get" | "start" | "stop" | "save" | "save-state" | "status" | "backup") => {
                Some(MetaCommandExecutionPolicy::Routed)
            }
            _ => Some(MetaCommandExecutionPolicy::NotRouted {
                message: "routed slice commands: `slice list`, `slice show`, `slice start`, `slice stop`, `slice save-state`, `slice status`, `slice backup`, and `slice backup restore`; create slices with `agent spawn <alias> --slice new`".to_string(),
            }),
        },
        // Service commands: their executor checks the action and its arguments.
        family if crate::runtime::state::service_parity_tools::service_family(family).is_some() => {
            Some(MetaCommandExecutionPolicy::Routed)
        }
        // Camera actions validate their action and JSON options in `camera::command_request` (Row 1157).
        "camera" | "location" => Some(MetaCommandExecutionPolicy::Routed),
        "vault" => match tokens.get(1).map(String::as_str) {
            Some("uses") => Some(MetaCommandExecutionPolicy::Routed),
            _ => Some(MetaCommandExecutionPolicy::NotRouted {
                message: "routed vault command: `vault uses <add|remove> '<json>'`".to_string(),
            }),
        },
        // Row 1370: phone-surface room commands validate actions and JSON options in `phone_surfaces::command_request`.
        "calls" | "recents" | "contacts" | "notifications" | "inbox" | "settings" | "device" => {
            Some(MetaCommandExecutionPolicy::Routed)
        }
        // Rows 883/908: `ui changes` and `ui batch` stay off the tool catalog.
        "ui" => match tokens.get(1).map(String::as_str) {
            Some("changes" | "batch") => Some(MetaCommandExecutionPolicy::Routed),
            _ => Some(MetaCommandExecutionPolicy::NotRouted {
                message: "routed UI commands: `ui changes '<json>'` and `ui batch '<json>'`".to_string(),
            }),
        },
        "credential" | "credentials" => match tokens.get(1).map(String::as_str) {
            Some("list" | "ls" | "get" | "show" | "upsert-json" | "remove") => {
                Some(MetaCommandExecutionPolicy::Routed)
            }
            Some("vault") if matches!(tokens.get(2).map(String::as_str), Some("status" | "manage")) => {
                Some(MetaCommandExecutionPolicy::Routed)
            }
            Some("set" | "set-secret" | "delete" | "delete-secret") => {
                Some(MetaCommandExecutionPolicy::Denied {
                    message: "agents in Meta mode cannot pass credential secret values through run_command; use worker credential interactions and resolve them explicitly",
                })
            }
            _ => Some(MetaCommandExecutionPolicy::NotRouted {
                message: "only `credential list`, `credential get`, `credential upsert-json`, `credential remove`, `credential vault status`, and `credential vault manage` are routed for metaagent command execution".to_string(),
            }),
        },
        _ => None,
    }
}

fn documented_workflow_command(tokens: &[String]) -> Option<&'static MetaCommandDoc> {
    let first = tokens.first()?;
    if first != "workflow" {
        return None;
    }
    let candidates = [
        tokens
            .get(1)
            .map(|subcommand| format!("workflow {}", subcommand.to_lowercase())),
        tokens.get(2).map(|nested| {
            format!(
                "workflow {} {}",
                tokens.get(1).map(String::as_str).unwrap_or_default(),
                nested.to_lowercase()
            )
        }),
    ];
    candidates
        .into_iter()
        .flatten()
        .find_map(|candidate| find_exact_command(&candidate))
}

fn policy_for_documented_command(command: &'static MetaCommandDoc) -> MetaCommandExecutionPolicy {
    match command.policy {
        MetaCommandPolicy::Deny => MetaCommandExecutionPolicy::Denied {
            message: command.description,
        },
        _ if command.routed => MetaCommandExecutionPolicy::Routed,
        _ => MetaCommandExecutionPolicy::NotRouted {
            message: format!(
                "`{}` is documented in the metaagent command registry but is not routed for execution yet: {}",
                command.name, command.description
            ),
        },
    }
}

fn find_command(command: &str) -> Option<&'static MetaCommandDoc> {
    let normalized = command.to_lowercase();
    meta_commands()
        .filter_map(|candidate| {
            command_match_len(candidate, &normalized).map(|len| (len, candidate))
        })
        .max_by_key(|(len, _)| *len)
        .map(|(_, command)| command)
}

fn find_exact_command(command: &str) -> Option<&'static MetaCommandDoc> {
    let normalized = command.to_lowercase();
    meta_commands().find(|candidate| {
        candidate.name == normalized || candidate.aliases.iter().any(|alias| *alias == normalized)
    })
}

fn command_match_len(command: &MetaCommandDoc, normalized: &str) -> Option<usize> {
    let mut matches = Vec::new();
    if token_prefix_matches(normalized, command.name) {
        matches.push(command.name.len());
    }
    matches.extend(command.aliases.iter().filter_map(|alias| {
        let alias = alias.to_lowercase();
        token_prefix_matches(normalized, &alias).then_some(alias.len())
    }));
    matches.into_iter().max()
}

fn token_prefix_matches(normalized: &str, candidate: &str) -> bool {
    normalized == candidate
        || normalized
            .strip_prefix(candidate)
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

fn search_terms(query: &str) -> Vec<Vec<String>> {
    normalize_tokens(query)
        .into_iter()
        .map(|term| {
            let synonyms = synonyms_for(&term);
            std::iter::once(term)
                .chain(synonyms.iter().map(|word| (*word).to_owned()))
                .collect()
        })
        .collect()
}

fn score_command(command: &MetaCommandDoc, terms: &[Vec<String>]) -> Option<i64> {
    if terms.is_empty() {
        return Some(0);
    }

    let fields = [
        (90, command.name.to_string()),
        (75, command.aliases.join(" ")),
        (55, command.intents.join(" ")),
        (35, command.description.to_string()),
        (30, command.usage.to_string()),
        (20, command.examples.join(" ")),
        (20, command.tags.join(" ")),
        (10, command.authority.to_string()),
    ];
    let fields = fields.map(|(weight, text)| (weight, normalize_tokens(&text)));
    let mut score = 0;
    let mut matched_terms = 0;
    for term in terms {
        let term_score: i64 = fields
            .iter()
            .map(|(weight, tokens)| {
                let hits = term
                    .iter()
                    .filter(|expanded| tokens.contains(expanded))
                    .count() as i64;
                weight * hits
            })
            .sum();
        if term_score > 0 {
            matched_terms += 1;
            score += term_score;
        }
    }
    // A ranking bonus must never turn an unrelated, routable command into a hit.
    if matched_terms == 0 {
        return None;
    }
    if matched_terms == terms.len() {
        score += 40;
    }
    if terms
        .iter()
        .flatten()
        .any(|expanded| command.name == expanded || command.aliases.contains(&expanded.as_str()))
    {
        score += 50;
    }
    if command.routed {
        score += 5;
    }
    Some(score)
}

fn normalize_tokens(input: &str) -> Vec<String> {
    input
        .to_lowercase()
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter_map(|raw| {
            let token = normalize_token(raw);
            (!token.is_empty()).then_some(token)
        })
        .collect()
}

fn normalize_token(raw: &str) -> String {
    if matches!(
        raw,
        "a" | "an"
            | "and"
            | "as"
            | "do"
            | "for"
            | "how"
            | "i"
            | "in"
            | "it"
            | "me"
            | "of"
            | "on"
            | "please"
            | "the"
            | "to"
            | "with"
    ) {
        return String::new();
    }
    if raw.len() > 4 && raw.ends_with('s') {
        raw.trim_end_matches('s').to_string()
    } else {
        raw.to_string()
    }
}

fn synonyms_for(term: &str) -> &'static [&'static str] {
    match term {
        "abort" => &["cancel", "stop"],
        "add" => &["create", "install", "new"],
        "ask" => &["prompt", "delegate"],
        "capability" => &["mcp", "skill", "tool"],
        "continue" => &["resume"],
        "create" => &["spawn", "new", "add", "make"],
        "credential" => &["secret", "vault"],
        "delegate" => &["prompt", "agent", "worker"],
        "execute" => &["run", "start"],
        "give" => &["grant"],
        "make" => &["create", "spawn", "new", "add"],
        "pause" => &["cancel", "stop"],
        "remove" => &["delete", "uninstall"],
        "run" => &["start", "execute"],
        "secret" => &["credential", "vault"],
        "see" => &["list", "inspect"],
        "start" => &["run", "spawn", "create"],
        "stop" => &["cancel", "abort"],
        "store" => &["credential", "vault", "upsert"],
        "task" => &["prompt", "delegate", "workflow"],
        "tell" => &["prompt", "delegate"],
        "tool" => &["mcp", "skill", "capability"],
        "addre" => &["contacts", "contact", "phonebook", "number"],
        "alert" => &["notifications", "notification", "inbox", "card"],
        "battery" => &["power", "settings", "setting", "device"],
        "call" => &["calls", "recents", "recent", "history", "missed"],
        "contact" => &["contacts", "phonebook", "addre", "number"],
        "disturb" => &[
            "dnd",
            "notifications",
            "notification",
            "settings",
            "setting",
        ],
        "history" => &["calls", "recents", "recent", "missed"],
        "inbox" => &["notifications", "notification", "card"],
        "missed" => &["calls", "recents", "recent", "history"],
        "notification" => &["notifications", "inbox", "card"],
        "number" => &["contacts", "contact", "calls", "recents", "recent"],
        "people" => &["contacts", "contact", "phonebook"],
        "phonebook" => &["contacts", "contact", "addre"],
        "recent" => &["calls", "recents", "history"],
        "setting" => &["settings", "device", "power", "sound", "display"],
        "volume" => &["sound", "settings", "setting", "device"],
        "worker" => &["agent"],
        _ => &[],
    }
}

fn command_json(command: &MetaCommandDoc) -> serde_json::Value {
    serde_json::json!({
        "name": command.name,
        "aliases": command.aliases,
        "usage": command.usage,
        "examples": command.examples,
        "tags": command.tags,
        "intents": command.intents,
        "scope": command.scope,
        "mutates": command.mutates,
        "metaagent_policy": command.policy.as_str(),
        "authority": command.authority,
        "routed": command.routed,
        "description": command.description,
    })
}
