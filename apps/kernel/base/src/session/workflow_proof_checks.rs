// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Deterministic workspace proof checks for workflow steps (Row 3019, Draft 1).
//!
//! All filesystem reads happen outside `sessions` and `prompt_state_owner` locks.
//! Paths are confined inside the Room folder with no `..`, no absolute paths, and
//! no symbolic links on the way or at the target. No free regular expressions are used.

use serde::{Deserialize, Serialize};
use std::path::Path;

pub const MAX_WORKFLOW_PROOF_CHECKS_PER_NODE: usize = 32;
pub const MAX_WORKFLOW_PROOF_FILE_BYTES: u64 = 1024 * 1024;
pub const MAX_WORKFLOW_PROOF_REFERENCED_FILES: usize = 64;
pub const MAX_WORKFLOW_PROOF_STALLED_ROUNDS: u32 = 3;
pub const MAX_WORKFLOW_PROOF_PATH_BYTES: usize = 4096;

fn default_require_fresh() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkflowProofFieldSelector {
    /// RFC 6901 JSON pointer (e.g. `/commit`, `/review/author`).
    JsonPointer { pointer: String },
    /// Plain `key: value` or `key=value` line lookup (no regular expressions).
    Key { key: String },
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowProofNumberComparison {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkflowProofRunValue {
    RunId,
    WorkflowId,
    InputField {
        selector: WorkflowProofFieldSelector,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkflowProofCheckKind {
    /// Workspace-relative regular non-empty file. When `referenced_extensions` is non-empty,
    /// also verifies every file matching those extensions named inside `path` (at least one,
    /// capped at `MAX_WORKFLOW_PROOF_REFERENCED_FILES`; over limit fails).
    FileExists {
        path: String,
        #[serde(default = "default_require_fresh")]
        require_fresh: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        referenced_extensions: Vec<String>,
    },
    /// Readable UTF-8 file (within size limit) contains all required literal strings.
    FileContains {
        path: String,
        contains: Vec<String>,
        #[serde(default = "default_require_fresh")]
        require_fresh: bool,
    },
    /// Extracts a finite number by JSON pointer or key and compares against `expected`.
    FileNumber {
        path: String,
        selector: WorkflowProofFieldSelector,
        comparison: WorkflowProofNumberComparison,
        expected: String,
        #[serde(default = "default_require_fresh")]
        require_fresh: bool,
    },
    /// Extracts a non-empty value by JSON pointer or key and checks that it matches a run value.
    FieldEqualsRunValue {
        path: String,
        selector: WorkflowProofFieldSelector,
        run_value: WorkflowProofRunValue,
        #[serde(default = "default_require_fresh")]
        require_fresh: bool,
    },
    /// Extracts two non-empty values by JSON pointer or key and checks that they differ.
    FieldsDiffer {
        path: String,
        first: WorkflowProofFieldSelector,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        second_path: Option<String>,
        second: WorkflowProofFieldSelector,
        #[serde(default = "default_require_fresh")]
        require_fresh: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowProofCheck {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(flatten)]
    pub check: WorkflowProofCheckKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowProofCheckOutcome {
    pub label: String,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowNodeProofCheckState {
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outcomes: Vec<WorkflowProofCheckOutcome>,
    #[serde(default)]
    pub best_failed_count: u32,
    #[serde(default)]
    pub stalled_rounds: u32,
    #[serde(default)]
    pub reminder_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_counted_prompt_id: Option<String>,
    #[serde(default)]
    pub evaluated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowProofRunContext {
    pub run_id: String,
    pub workflow_id: String,
    pub created_at_ms: u64,
    pub invocation_prompt: Option<String>,
    pub publication_input: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowProofEvaluation {
    pub passed: bool,
    pub outcomes: Vec<WorkflowProofCheckOutcome>,
    pub evaluated_at_ms: u64,
}

impl WorkflowProofEvaluation {
    pub fn failed_count(&self) -> usize {
        self.outcomes.iter().filter(|item| !item.passed).count()
    }

    pub fn failure_summary(&self) -> String {
        let lines: Vec<String> = self
            .outcomes
            .iter()
            .filter(|item| !item.passed)
            .map(|item| {
                let reason = item
                    .reason
                    .as_deref()
                    .unwrap_or("required proof check failed");
                format!("- {}: {}", item.label, reason)
            })
            .collect();
        if lines.is_empty() {
            "Required proof check failed.".to_string()
        } else {
            format!("Required proof is missing or wrong:\n{}", lines.join("\n"))
        }
    }
}

pub fn remote_proof_checks_unsupported_message(step_label: Option<&str>) -> String {
    match step_label.map(str::trim).filter(|label| !label.is_empty()) {
        Some(label) => format!(
            "Proof checks for step \"{label}\" inspect files on this machine and cannot run while the step agent runs on another machine. Move the agent to this machine or remove the proof checks."
        ),
        None => "Proof checks inspect files on this machine and cannot be set on a step whose agent runs on another machine. Move the agent to this machine or remove the proof checks.".to_string(),
    }
}

pub fn validate_workflow_proof_checks(checks: &[WorkflowProofCheck]) -> Result<(), String> {
    if checks.len() > MAX_WORKFLOW_PROOF_CHECKS_PER_NODE {
        return Err(format!(
            "at most {MAX_WORKFLOW_PROOF_CHECKS_PER_NODE} proof checks are allowed per step"
        ));
    }
    for (index, item) in checks.iter().enumerate() {
        let check_num = index + 1;
        match &item.check {
            WorkflowProofCheckKind::FileExists {
                path,
                referenced_extensions,
                ..
            } => {
                validate_check_path(path, check_num)?;
                for ext in referenced_extensions {
                    let trimmed = ext.trim();
                    if trimmed.is_empty() || trimmed == "." || trimmed.contains(['/', '\\', '\0']) {
                        return Err(format!(
                            "proof check #{check_num} has an invalid file extension `{ext}`"
                        ));
                    }
                }
            }
            WorkflowProofCheckKind::FileContains { path, contains, .. } => {
                validate_check_path(path, check_num)?;
                if contains.is_empty() || contains.iter().any(|needle| needle.is_empty()) {
                    return Err(format!(
                        "proof check #{check_num} requires at least one non-empty text value"
                    ));
                }
            }
            WorkflowProofCheckKind::FileNumber {
                path,
                selector,
                expected,
                ..
            } => {
                validate_check_path(path, check_num)?;
                validate_selector(selector, check_num)?;
                if !expected
                    .trim()
                    .parse::<f64>()
                    .is_ok_and(|value| value.is_finite())
                {
                    return Err(format!(
                        "proof check #{check_num} expected number `{expected}` is not a finite number"
                    ));
                }
            }
            WorkflowProofCheckKind::FieldEqualsRunValue {
                path,
                selector,
                run_value,
                ..
            } => {
                validate_check_path(path, check_num)?;
                validate_selector(selector, check_num)?;
                if let WorkflowProofRunValue::InputField { selector } = run_value {
                    validate_selector(selector, check_num)?;
                }
            }
            WorkflowProofCheckKind::FieldsDiffer {
                path,
                first,
                second_path,
                second,
                ..
            } => {
                validate_check_path(path, check_num)?;
                validate_selector(first, check_num)?;
                if let Some(other_path) = second_path {
                    validate_check_path(other_path, check_num)?;
                }
                validate_selector(second, check_num)?;
            }
        }
    }
    Ok(())
}

fn validate_check_path(path: &str, check_num: usize) -> Result<(), String> {
    if path.trim().is_empty() || path.len() > MAX_WORKFLOW_PROOF_PATH_BYTES || path.contains('\0') {
        return Err(format!(
            "proof check #{check_num} requires a valid relative path"
        ));
    }
    Ok(())
}

fn validate_selector(
    selector: &WorkflowProofFieldSelector,
    check_num: usize,
) -> Result<(), String> {
    match selector {
        WorkflowProofFieldSelector::JsonPointer { pointer } => {
            if pointer.is_empty() || !pointer.starts_with('/') {
                return Err(format!(
                    "proof check #{check_num} JSON pointer must start with `/`"
                ));
            }
        }
        WorkflowProofFieldSelector::Key { key } => {
            if key.trim().is_empty() {
                return Err(format!(
                    "proof check #{check_num} key selector must not be empty"
                ));
            }
        }
    }
    Ok(())
}

/// Evaluates all proof checks for a step against `workspace_root`.
/// Must be called without holding `sessions` or `prompt_state_owner` locks.
pub fn evaluate_node_proof_checks(
    workspace_root: &Path,
    run: &WorkflowProofRunContext,
    checks: &[WorkflowProofCheck],
) -> WorkflowProofEvaluation {
    let evaluated_at_ms = super::types::unix_epoch_ms();
    if checks.is_empty() {
        return WorkflowProofEvaluation {
            passed: true,
            outcomes: Vec::new(),
            evaluated_at_ms,
        };
    }
    let canonical_root = match std::fs::canonicalize(workspace_root) {
        Ok(root) if root.is_dir() => root,
        Ok(_) => {
            return WorkflowProofEvaluation {
                passed: false,
                outcomes: vec![WorkflowProofCheckOutcome {
                    label: "Room workspace".to_string(),
                    passed: false,
                    path: None,
                    reason: Some("The Room folder is not a directory.".to_string()),
                }],
                evaluated_at_ms,
            };
        }
        Err(_) => {
            return WorkflowProofEvaluation {
                passed: false,
                outcomes: vec![WorkflowProofCheckOutcome {
                    label: "Room workspace".to_string(),
                    passed: false,
                    path: None,
                    reason: Some("The Room folder is unavailable.".to_string()),
                }],
                evaluated_at_ms,
            };
        }
    };

    let mut outcomes = Vec::with_capacity(checks.len());
    for (index, item) in checks.iter().enumerate() {
        let label = item
            .label
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| default_check_label(index + 1, &item.check));
        let outcome = evaluate_single_check(&canonical_root, run, &label, &item.check);
        outcomes.push(outcome);
    }
    let passed = outcomes.iter().all(|item| item.passed);
    WorkflowProofEvaluation {
        passed,
        outcomes,
        evaluated_at_ms,
    }
}

fn default_check_label(index: usize, check: &WorkflowProofCheckKind) -> String {
    match check {
        WorkflowProofCheckKind::FileExists { path, .. } => format!("Check #{index} ({path})"),
        WorkflowProofCheckKind::FileContains { path, .. } => format!("Check #{index} ({path})"),
        WorkflowProofCheckKind::FileNumber { path, .. } => format!("Check #{index} ({path})"),
        WorkflowProofCheckKind::FieldEqualsRunValue { path, .. } => {
            format!("Check #{index} ({path})")
        }
        WorkflowProofCheckKind::FieldsDiffer { path, .. } => format!("Check #{index} ({path})"),
    }
}

#[derive(Debug)]
enum ConfinedFileError {
    Missing(String),
    Forbidden(String),
    Unreadable(String),
    TooLarge(String),
    Empty(String),
    Stale(String),
}

impl ConfinedFileError {
    fn into_reason(self) -> String {
        match self {
            Self::Missing(msg)
            | Self::Forbidden(msg)
            | Self::Unreadable(msg)
            | Self::TooLarge(msg)
            | Self::Empty(msg)
            | Self::Stale(msg) => msg,
        }
    }
}

struct OpenedConfinedFile {
    file: std::fs::File,
    len: u64,
}

fn open_confined_workspace_file(
    canonical_root: &Path,
    display_path: &str,
    rel_path: &str,
    require_non_empty: bool,
    require_fresh_since_ms: Option<u64>,
) -> Result<OpenedConfinedFile, ConfinedFileError> {
    if rel_path.trim().is_empty()
        || rel_path.len() > MAX_WORKFLOW_PROOF_PATH_BYTES
        || rel_path.contains('\0')
    {
        return Err(ConfinedFileError::Forbidden(format!(
            "Path `{display_path}` is not a valid Room-relative path."
        )));
    }
    if rel_path.starts_with('/')
        || rel_path.starts_with('\\')
        || rel_path.starts_with("http://")
        || rel_path.starts_with("https://")
    {
        return Err(ConfinedFileError::Forbidden(format!(
            "Path `{display_path}` must stay inside the Room folder."
        )));
    }
    let candidate = Path::new(rel_path);
    if candidate.is_absolute() {
        return Err(ConfinedFileError::Forbidden(format!(
            "Path `{display_path}` must stay inside the Room folder."
        )));
    }
    let mut segments = Vec::new();
    for component in candidate.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(seg) => segments.push(seg),
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => {
                return Err(ConfinedFileError::Forbidden(format!(
                    "Path `{display_path}` leaves the Room folder."
                )));
            }
        }
    }
    if segments.is_empty() {
        return Err(ConfinedFileError::Forbidden(format!(
            "Path `{display_path}` does not name a file inside the Room folder."
        )));
    }

    // Walk every component with symlink_metadata: no symlink on the way or at the target.
    let mut current = canonical_root.to_path_buf();
    let last_index = segments.len() - 1;
    for (idx, seg) in segments.iter().enumerate() {
        current.push(seg);
        let meta = match std::fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(ConfinedFileError::Missing(format!(
                    "File `{display_path}` is missing."
                )));
            }
            Err(error) => {
                return Err(ConfinedFileError::Unreadable(format!(
                    "File `{display_path}` could not be inspected ({error})."
                )));
            }
        };
        if meta.file_type().is_symlink() {
            return Err(ConfinedFileError::Forbidden(format!(
                "Path `{display_path}` traverses a symbolic link, which is not allowed."
            )));
        }
        if idx < last_index {
            if !meta.is_dir() {
                return Err(ConfinedFileError::Unreadable(format!(
                    "Path `{display_path}` has a non-directory parent."
                )));
            }
        } else if !meta.is_file() {
            return Err(ConfinedFileError::Unreadable(format!(
                "Path `{display_path}` is not a regular file."
            )));
        }
    }

    let canonical_target = std::fs::canonicalize(&current).map_err(|error| {
        ConfinedFileError::Unreadable(format!(
            "File `{display_path}` could not be resolved ({error})."
        ))
    })?;
    if !canonical_target.starts_with(canonical_root) || canonical_target == canonical_root {
        return Err(ConfinedFileError::Forbidden(format!(
            "Path `{display_path}` resolves outside the Room folder."
        )));
    }

    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(&canonical_target).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            ConfinedFileError::Missing(format!("File `{display_path}` is missing."))
        } else {
            ConfinedFileError::Unreadable(format!(
                "File `{display_path}` could not be opened ({error})."
            ))
        }
    })?;

    let meta = file.metadata().map_err(|error| {
        ConfinedFileError::Unreadable(format!(
            "File `{display_path}` metadata could not be read ({error})."
        ))
    })?;
    if !meta.is_file() {
        return Err(ConfinedFileError::Unreadable(format!(
            "Path `{display_path}` is not a regular file."
        )));
    }
    if require_non_empty && meta.len() == 0 {
        return Err(ConfinedFileError::Empty(format!(
            "File `{display_path}` is empty."
        )));
    }
    if let Some(run_created_at_ms) = require_fresh_since_ms {
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|ts| ts.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        if mtime_ms < run_created_at_ms {
            return Err(ConfinedFileError::Stale(format!(
                "File `{display_path}` is older than this run."
            )));
        }
    }
    Ok(OpenedConfinedFile {
        file,
        len: meta.len(),
    })
}

fn read_confined_utf8(
    canonical_root: &Path,
    rel_path: &str,
    require_fresh_since_ms: Option<u64>,
) -> Result<String, ConfinedFileError> {
    use std::io::Read;

    let mut opened = open_confined_workspace_file(
        canonical_root,
        rel_path,
        rel_path,
        true,
        require_fresh_since_ms,
    )?;
    if opened.len > MAX_WORKFLOW_PROOF_FILE_BYTES {
        return Err(ConfinedFileError::TooLarge(format!(
            "File `{rel_path}` is {} bytes, exceeding the {MAX_WORKFLOW_PROOF_FILE_BYTES}-byte proof check limit.",
            opened.len
        )));
    }
    let mut bytes = Vec::with_capacity(opened.len.min(MAX_WORKFLOW_PROOF_FILE_BYTES) as usize);
    let max_read = MAX_WORKFLOW_PROOF_FILE_BYTES + 1;
    opened
        .file
        .by_ref()
        .take(max_read)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            ConfinedFileError::Unreadable(format!("File `{rel_path}` could not be read ({error})."))
        })?;
    if bytes.len() as u64 > MAX_WORKFLOW_PROOF_FILE_BYTES {
        return Err(ConfinedFileError::TooLarge(format!(
            "File `{rel_path}` exceeds the {MAX_WORKFLOW_PROOF_FILE_BYTES}-byte proof check limit."
        )));
    }
    String::from_utf8(bytes).map_err(|_| {
        ConfinedFileError::Unreadable(format!("File `{rel_path}` is not valid UTF-8 text."))
    })
}

fn extract_referenced_paths(content: &str, extensions: &[String]) -> Vec<String> {
    let normalized_exts: Vec<String> = extensions
        .iter()
        .map(|ext| {
            let trimmed = ext.trim().to_ascii_lowercase();
            if trimmed.starts_with('.') {
                trimmed
            } else {
                format!(".{trimmed}")
            }
        })
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut found = Vec::new();
    for raw in content.split(|ch: char| {
        ch.is_whitespace()
            || matches!(
                ch,
                '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';' | '|' | '{' | '}'
            )
    }) {
        let token = raw.trim_matches(|ch: char| matches!(ch, '*' | '~' | ':' | '!' | '?'));
        if token.is_empty() {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if normalized_exts.iter().any(|ext| lower.ends_with(ext)) && seen.insert(token.to_string())
        {
            found.push(token.to_string());
        }
    }
    found
}

fn extract_field_from_text(
    rel_path: &str,
    content: &str,
    selector: &WorkflowProofFieldSelector,
) -> Result<String, String> {
    match selector {
        WorkflowProofFieldSelector::JsonPointer { pointer } => {
            let json: serde_json::Value = serde_json::from_str(content)
                .map_err(|error| format!("File `{rel_path}` is not valid JSON ({error})."))?;
            let value = json.pointer(pointer).ok_or_else(|| {
                format!("JSON pointer `{pointer}` was not found in `{rel_path}`.")
            })?;
            json_scalar_to_string(value).ok_or_else(|| {
                format!("JSON pointer `{pointer}` in `{rel_path}` is empty or not a scalar value.")
            })
        }
        WorkflowProofFieldSelector::Key { key } => {
            if let Some(value) = extract_key_line_value(content, key) {
                return Ok(value);
            }
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(content) {
                if let Some(value) = json.as_object().and_then(|map| map.get(key)) {
                    if let Some(scalar) = json_scalar_to_string(value) {
                        return Ok(scalar);
                    }
                }
            }
            Err(format!("Key `{key}` was not found in `{rel_path}`."))
        }
    }
}

fn extract_key_line_value(content: &str, key: &str) -> Option<String> {
    let target = key.trim();
    if target.is_empty() {
        return None;
    }
    for line in content.lines() {
        let trimmed = line.trim().trim_start_matches(['-', '*']).trim();
        let Some(rest) = trimmed.strip_prefix(target) else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(value_part) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('=')) else {
            continue;
        };
        let value = value_part
            .trim()
            .trim_matches(|ch| ch == '"' || ch == '\'' || ch == '`')
            .trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

fn json_scalar_to_string(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(text) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        serde_json::Value::Number(num) => Some(num.to_string()),
        serde_json::Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn resolve_run_value(
    run: &WorkflowProofRunContext,
    source: &WorkflowProofRunValue,
) -> Result<String, String> {
    match source {
        WorkflowProofRunValue::RunId => Ok(run.run_id.clone()),
        WorkflowProofRunValue::WorkflowId => Ok(run.workflow_id.clone()),
        WorkflowProofRunValue::InputField { selector } => {
            if let Some(input) = run.publication_input.as_ref() {
                match selector {
                    WorkflowProofFieldSelector::JsonPointer { pointer } => {
                        if let Some(value) = input.pointer(pointer).and_then(json_scalar_to_string)
                        {
                            return Ok(value);
                        }
                    }
                    WorkflowProofFieldSelector::Key { key } => {
                        if let Some(value) = input
                            .as_object()
                            .and_then(|map| map.get(key))
                            .and_then(json_scalar_to_string)
                        {
                            return Ok(value);
                        }
                    }
                }
            }
            if let Some(prompt) = run.invocation_prompt.as_deref() {
                if let Ok(value) = extract_field_from_text("run input", prompt, selector) {
                    return Ok(value);
                }
            }
            Err("The expected run value is not present on this run.".to_string())
        }
    }
}

fn evaluate_single_check(
    canonical_root: &Path,
    run: &WorkflowProofRunContext,
    label: &str,
    check: &WorkflowProofCheckKind,
) -> WorkflowProofCheckOutcome {
    let ok = |path: Option<String>| WorkflowProofCheckOutcome {
        label: label.to_string(),
        passed: true,
        path,
        reason: None,
    };
    let fail = |path: Option<String>, reason: String| WorkflowProofCheckOutcome {
        label: label.to_string(),
        passed: false,
        path,
        reason: Some(reason),
    };

    match check {
        WorkflowProofCheckKind::FileExists {
            path,
            require_fresh,
            referenced_extensions,
        } => {
            let fresh_since = require_fresh.then_some(run.created_at_ms);
            if referenced_extensions.is_empty() {
                match open_confined_workspace_file(canonical_root, path, path, true, fresh_since) {
                    Ok(_) => ok(Some(path.clone())),
                    Err(error) => fail(Some(path.clone()), error.into_reason()),
                }
            } else {
                let content = match read_confined_utf8(canonical_root, path, fresh_since) {
                    Ok(content) => content,
                    Err(error) => return fail(Some(path.clone()), error.into_reason()),
                };
                let referenced = extract_referenced_paths(&content, referenced_extensions);
                if referenced.is_empty() {
                    return fail(
                        Some(path.clone()),
                        format!(
                            "File `{path}` does not reference any {} file.",
                            referenced_extensions.join("/")
                        ),
                    );
                }
                if referenced.len() > MAX_WORKFLOW_PROOF_REFERENCED_FILES {
                    return fail(
                        Some(path.clone()),
                        format!(
                            "File `{path}` references {} files, exceeding the limit of {MAX_WORKFLOW_PROOF_REFERENCED_FILES}.",
                            referenced.len()
                        ),
                    );
                }
                let parent_dir = Path::new(path)
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty());
                let mut missing_reasons = Vec::new();
                for ref_path in referenced {
                    let result = if let Some(parent) = parent_dir {
                        let joined = parent.join(&ref_path).to_string_lossy().into_owned();
                        match open_confined_workspace_file(
                            canonical_root,
                            &ref_path,
                            &joined,
                            true,
                            fresh_since,
                        ) {
                            Ok(opened) => Ok(opened),
                            Err(ConfinedFileError::Missing(_)) => open_confined_workspace_file(
                                canonical_root,
                                &ref_path,
                                &ref_path,
                                true,
                                fresh_since,
                            ),
                            Err(other) => Err(other),
                        }
                    } else {
                        open_confined_workspace_file(
                            canonical_root,
                            &ref_path,
                            &ref_path,
                            true,
                            fresh_since,
                        )
                    };
                    if let Err(error) = result {
                        missing_reasons.push(error.into_reason());
                    }
                }
                if missing_reasons.is_empty() {
                    ok(Some(path.clone()))
                } else {
                    fail(Some(path.clone()), missing_reasons.join(" "))
                }
            }
        }
        WorkflowProofCheckKind::FileContains {
            path,
            contains,
            require_fresh,
        } => {
            let fresh_since = require_fresh.then_some(run.created_at_ms);
            let content = match read_confined_utf8(canonical_root, path, fresh_since) {
                Ok(content) => content,
                Err(error) => return fail(Some(path.clone()), error.into_reason()),
            };
            let missing: Vec<&str> = contains
                .iter()
                .map(String::as_str)
                .filter(|needle| !content.contains(*needle))
                .collect();
            if missing.is_empty() {
                ok(Some(path.clone()))
            } else {
                fail(
                    Some(path.clone()),
                    format!(
                        "File `{path}` is missing required text: {}.",
                        missing.join(", ")
                    ),
                )
            }
        }
        WorkflowProofCheckKind::FileNumber {
            path,
            selector,
            comparison,
            expected,
            require_fresh,
        } => {
            let fresh_since = require_fresh.then_some(run.created_at_ms);
            let expected_num = match expected.trim().parse::<f64>() {
                Ok(num) if num.is_finite() => num,
                _ => {
                    return fail(
                        Some(path.clone()),
                        format!("Configured expected number `{expected}` is invalid."),
                    )
                }
            };
            let content = match read_confined_utf8(canonical_root, path, fresh_since) {
                Ok(content) => content,
                Err(error) => return fail(Some(path.clone()), error.into_reason()),
            };
            let raw = match extract_field_from_text(path, &content, selector) {
                Ok(raw) => raw,
                Err(reason) => return fail(Some(path.clone()), reason),
            };
            let actual_num = match raw.trim().parse::<f64>() {
                Ok(num) if num.is_finite() => num,
                _ => {
                    return fail(
                        Some(path.clone()),
                        format!("Value `{raw}` in `{path}` is not a finite number."),
                    )
                }
            };
            let matched = match comparison {
                WorkflowProofNumberComparison::Eq => actual_num == expected_num,
                WorkflowProofNumberComparison::Ne => actual_num != expected_num,
                WorkflowProofNumberComparison::Lt => actual_num < expected_num,
                WorkflowProofNumberComparison::Le => actual_num <= expected_num,
                WorkflowProofNumberComparison::Gt => actual_num > expected_num,
                WorkflowProofNumberComparison::Ge => actual_num >= expected_num,
            };
            if matched {
                ok(Some(path.clone()))
            } else {
                let op = match comparison {
                    WorkflowProofNumberComparison::Eq => "==",
                    WorkflowProofNumberComparison::Ne => "!=",
                    WorkflowProofNumberComparison::Lt => "<",
                    WorkflowProofNumberComparison::Le => "<=",
                    WorkflowProofNumberComparison::Gt => ">",
                    WorkflowProofNumberComparison::Ge => ">=",
                };
                fail(
                    Some(path.clone()),
                    format!("Number in `{path}` is {actual_num}, expected {op} {expected_num}."),
                )
            }
        }
        WorkflowProofCheckKind::FieldEqualsRunValue {
            path,
            selector,
            run_value,
            require_fresh,
        } => {
            let fresh_since = require_fresh.then_some(run.created_at_ms);
            let expected = match resolve_run_value(run, run_value) {
                Ok(value) => value,
                Err(reason) => return fail(Some(path.clone()), reason),
            };
            let content = match read_confined_utf8(canonical_root, path, fresh_since) {
                Ok(content) => content,
                Err(error) => return fail(Some(path.clone()), error.into_reason()),
            };
            let actual = match extract_field_from_text(path, &content, selector) {
                Ok(value) => value,
                Err(reason) => return fail(Some(path.clone()), reason),
            };
            if actual == expected {
                ok(Some(path.clone()))
            } else {
                fail(
                    Some(path.clone()),
                    format!(
                        "Value in `{path}` is `{actual}`, expected `{expected}` from this run."
                    ),
                )
            }
        }
        WorkflowProofCheckKind::FieldsDiffer {
            path,
            first,
            second_path,
            second,
            require_fresh,
        } => {
            let fresh_since = require_fresh.then_some(run.created_at_ms);
            let first_content = match read_confined_utf8(canonical_root, path, fresh_since) {
                Ok(content) => content,
                Err(error) => return fail(Some(path.clone()), error.into_reason()),
            };
            let first_value = match extract_field_from_text(path, &first_content, first) {
                Ok(value) => value,
                Err(reason) => return fail(Some(path.clone()), reason),
            };
            let other_path = second_path.as_deref().unwrap_or(path);
            let second_value = if other_path == path {
                match extract_field_from_text(path, &first_content, second) {
                    Ok(value) => value,
                    Err(reason) => return fail(Some(path.clone()), reason),
                }
            } else {
                let second_content =
                    match read_confined_utf8(canonical_root, other_path, fresh_since) {
                        Ok(content) => content,
                        Err(error) => {
                            return fail(Some(other_path.to_string()), error.into_reason())
                        }
                    };
                match extract_field_from_text(other_path, &second_content, second) {
                    Ok(value) => value,
                    Err(reason) => return fail(Some(other_path.to_string()), reason),
                }
            };
            if first_value != second_value {
                ok(Some(path.clone()))
            } else {
                fail(
                    Some(path.clone()),
                    format!("Both compared fields have the same value `{first_value}`."),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestTempDir;
    use std::fs;
    use std::time::{Duration, SystemTime};

    fn run_context(
        created_at_ms: u64,
        prompt: Option<&str>,
        input: Option<serde_json::Value>,
    ) -> WorkflowProofRunContext {
        WorkflowProofRunContext {
            run_id: "run-3019".to_string(),
            workflow_id: "wf-3019".to_string(),
            created_at_ms,
            invocation_prompt: prompt.map(str::to_string),
            publication_input: input,
        }
    }

    #[test]
    fn red_proof_missing_fails_with_plain_reason() {
        let dir = TestTempDir::new("proof-missing");
        let run = run_context(0, None, None);
        let checks = vec![WorkflowProofCheck {
            label: Some("QA report".to_string()),
            check: WorkflowProofCheckKind::FileExists {
                path: "qa-runs/report.md".to_string(),
                require_fresh: true,
                referenced_extensions: Vec::new(),
            },
        }];

        let eval = evaluate_node_proof_checks(dir.path(), &run, &checks);
        assert!(!eval.passed, "missing proof file must fail");
        assert_eq!(eval.failed_count(), 1);
        assert!(eval.failure_summary().contains("qa-runs/report.md"));
    }

    #[test]
    fn red_proof_wrong_covers_contains_number_run_value_and_fields_differ() {
        let dir = TestTempDir::new("proof-wrong");
        fs::write(
            dir.path().join("report.md"),
            "Task 1: GREEN\nTask 2: GREEN\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("result.json"),
            r#"{"errors": 2, "commit": "deadbeef", "author": "alice", "reviewer": "alice"}"#,
        )
        .unwrap();
        fs::write(dir.path().join("metrics.txt"), "pass_count: 1\n").unwrap();

        let run = run_context(
            0,
            Some("commit: 5fbe01c905ab"),
            Some(serde_json::json!({ "commit": "5fbe01c905ab" })),
        );
        let checks = vec![
            WorkflowProofCheck {
                label: Some("All three tasks".to_string()),
                check: WorkflowProofCheckKind::FileContains {
                    path: "report.md".to_string(),
                    contains: vec![
                        "Task 1".to_string(),
                        "Task 2".to_string(),
                        "Task 3".to_string(),
                    ],
                    require_fresh: false,
                },
            },
            WorkflowProofCheck {
                label: Some("Zero errors".to_string()),
                check: WorkflowProofCheckKind::FileNumber {
                    path: "result.json".to_string(),
                    selector: WorkflowProofFieldSelector::JsonPointer {
                        pointer: "/errors".to_string(),
                    },
                    comparison: WorkflowProofNumberComparison::Eq,
                    expected: "0".to_string(),
                    require_fresh: false,
                },
            },
            WorkflowProofCheck {
                label: Some("Pass count by key".to_string()),
                check: WorkflowProofCheckKind::FileNumber {
                    path: "metrics.txt".to_string(),
                    selector: WorkflowProofFieldSelector::Key {
                        key: "pass_count".to_string(),
                    },
                    comparison: WorkflowProofNumberComparison::Ge,
                    expected: "3".to_string(),
                    require_fresh: false,
                },
            },
            WorkflowProofCheck {
                label: Some("Recorded commit matches run".to_string()),
                check: WorkflowProofCheckKind::FieldEqualsRunValue {
                    path: "result.json".to_string(),
                    selector: WorkflowProofFieldSelector::JsonPointer {
                        pointer: "/commit".to_string(),
                    },
                    run_value: WorkflowProofRunValue::InputField {
                        selector: WorkflowProofFieldSelector::JsonPointer {
                            pointer: "/commit".to_string(),
                        },
                    },
                    require_fresh: false,
                },
            },
            WorkflowProofCheck {
                label: Some("Reviewer differs from author".to_string()),
                check: WorkflowProofCheckKind::FieldsDiffer {
                    path: "result.json".to_string(),
                    first: WorkflowProofFieldSelector::JsonPointer {
                        pointer: "/author".to_string(),
                    },
                    second_path: None,
                    second: WorkflowProofFieldSelector::JsonPointer {
                        pointer: "/reviewer".to_string(),
                    },
                    require_fresh: false,
                },
            },
        ];

        let eval = evaluate_node_proof_checks(dir.path(), &run, &checks);
        assert!(!eval.passed);
        assert_eq!(eval.failed_count(), 5, "all five wrong proofs must fail");

        // Now fix all five proofs and verify they pass deterministically.
        fs::write(
            dir.path().join("report.md"),
            "Task 1: GREEN\nTask 2: GREEN\nTask 3: RED\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("result.json"),
            r#"{"errors": 0, "commit": "5fbe01c905ab", "author": "alice", "reviewer": "bob"}"#,
        )
        .unwrap();
        fs::write(dir.path().join("metrics.txt"), "pass_count: 3\n").unwrap();

        let fixed = evaluate_node_proof_checks(dir.path(), &run, &checks);
        assert!(fixed.passed, "fixed proofs must pass: {:?}", fixed.outcomes);
    }

    #[test]
    fn red_proof_from_earlier_run_is_rejected() {
        let dir = TestTempDir::new("proof-stale");
        let file = dir.path().join("report.md");
        fs::write(&file, "old run report\n").unwrap();
        let file_mtime_ms = fs::metadata(&file)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        // Run started 60 seconds after the file was written.
        let run = run_context(file_mtime_ms + 60_000, None, None);
        let checks = vec![WorkflowProofCheck {
            label: Some("Fresh report".to_string()),
            check: WorkflowProofCheckKind::FileExists {
                path: "report.md".to_string(),
                require_fresh: true,
                referenced_extensions: Vec::new(),
            },
        }];

        let eval = evaluate_node_proof_checks(dir.path(), &run, &checks);
        assert!(!eval.passed, "stale proof from earlier run must fail");
        assert!(eval.failure_summary().contains("older than this run"));
    }

    #[cfg(unix)]
    #[test]
    fn red_path_out_of_folder_through_symlink_is_rejected() {
        use std::os::unix::fs::symlink;

        let room = TestTempDir::new("proof-room");
        let outside = TestTempDir::new("proof-outside");
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "Task 1\n").unwrap();

        symlink(&secret, room.path().join("escaped.txt")).unwrap();
        symlink(outside.path(), room.path().join("escaped_dir")).unwrap();

        let run = run_context(0, None, None);
        let checks = vec![
            WorkflowProofCheck {
                label: Some("Symlink file".to_string()),
                check: WorkflowProofCheckKind::FileExists {
                    path: "escaped.txt".to_string(),
                    require_fresh: false,
                    referenced_extensions: Vec::new(),
                },
            },
            WorkflowProofCheck {
                label: Some("Symlink parent dir".to_string()),
                check: WorkflowProofCheckKind::FileContains {
                    path: "escaped_dir/secret.txt".to_string(),
                    contains: vec!["Task 1".to_string()],
                    require_fresh: false,
                },
            },
            WorkflowProofCheck {
                label: Some("Dot-dot traversal".to_string()),
                check: WorkflowProofCheckKind::FileExists {
                    path: "../escape.txt".to_string(),
                    require_fresh: false,
                    referenced_extensions: Vec::new(),
                },
            },
            WorkflowProofCheck {
                label: Some("Absolute path".to_string()),
                check: WorkflowProofCheckKind::FileExists {
                    path: secret.to_string_lossy().into_owned(),
                    require_fresh: false,
                    referenced_extensions: Vec::new(),
                },
            },
        ];

        let eval = evaluate_node_proof_checks(room.path(), &run, &checks);
        assert!(!eval.passed);
        assert_eq!(eval.failed_count(), 4, "all four escaping paths must fail");
    }

    #[test]
    fn red_limits_over_max_fail_red_not_skipped() {
        let dir = TestTempDir::new("proof-limits");
        let oversized = vec![b'a'; (MAX_WORKFLOW_PROOF_FILE_BYTES as usize) + 16];
        fs::write(dir.path().join("huge.txt"), oversized).unwrap();

        let mut report = String::new();
        for i in 0..=MAX_WORKFLOW_PROOF_REFERENCED_FILES {
            let name = format!("img-{i}.png");
            fs::write(dir.path().join(&name), b"png").unwrap();
            report.push_str(&format!("![img]({name})\n"));
        }
        fs::write(dir.path().join("many.md"), report).unwrap();

        let run = run_context(0, None, None);
        let checks = vec![
            WorkflowProofCheck {
                label: Some("Oversized file".to_string()),
                check: WorkflowProofCheckKind::FileContains {
                    path: "huge.txt".to_string(),
                    contains: vec!["a".to_string()],
                    require_fresh: false,
                },
            },
            WorkflowProofCheck {
                label: Some("Too many referenced images".to_string()),
                check: WorkflowProofCheckKind::FileExists {
                    path: "many.md".to_string(),
                    require_fresh: false,
                    referenced_extensions: vec![".png".to_string()],
                },
            },
        ];

        let eval = evaluate_node_proof_checks(dir.path(), &run, &checks);
        assert!(!eval.passed);
        assert_eq!(
            eval.failed_count(),
            2,
            "both limit violations must fail red"
        );
    }

    #[test]
    fn red_qa_run_report_and_named_pictures() {
        let dir = TestTempDir::new("proof-qa");
        let qa_dir = dir.path().join("qa-runs/run2");
        fs::create_dir_all(&qa_dir).unwrap();
        let now_ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .saturating_sub(Duration::from_secs(2))
            .as_millis() as u64;
        fs::write(
            qa_dir.join("report.md"),
            "Task 1: GREEN ![t1](task1.png)\nTask 2: GREEN ![t2](task2.png)\nTask 3: RED ![t3](task3.png)\n",
        )
        .unwrap();
        fs::write(qa_dir.join("task1.png"), b"PNG1").unwrap();
        fs::write(qa_dir.join("task2.png"), b"PNG2").unwrap();
        // task3.png intentionally missing first.

        let run = run_context(now_ms, None, None);
        let checks = vec![
            WorkflowProofCheck {
                label: Some("QA report and pictures".to_string()),
                check: WorkflowProofCheckKind::FileExists {
                    path: "qa-runs/run2/report.md".to_string(),
                    require_fresh: true,
                    referenced_extensions: vec![".png".to_string()],
                },
            },
            WorkflowProofCheck {
                label: Some("All three tasks named".to_string()),
                check: WorkflowProofCheckKind::FileContains {
                    path: "qa-runs/run2/report.md".to_string(),
                    contains: vec![
                        "Task 1".to_string(),
                        "Task 2".to_string(),
                        "Task 3".to_string(),
                    ],
                    require_fresh: true,
                },
            },
        ];

        let missing = evaluate_node_proof_checks(dir.path(), &run, &checks);
        assert!(!missing.passed, "missing task3.png must hold the step");
        assert!(missing.failure_summary().contains("task3.png"));

        // Add task3.png -> now all QA proof checks pass.
        fs::write(qa_dir.join("task3.png"), b"PNG3").unwrap();
        let passed = evaluate_node_proof_checks(dir.path(), &run, &checks);
        assert!(
            passed.passed,
            "complete QA proof must pass: {:?}",
            passed.outcomes
        );
    }

    #[test]
    fn legacy_node_and_node_run_json_without_proof_checks_deserialize_cleanly() {
        let legacy_node = serde_json::json!({
            "id": "node-1",
            "agent_id": "agent-1"
        });
        let node: crate::session::WorkflowNodeDefinition =
            serde_json::from_value(legacy_node).expect("legacy node json should deserialize");
        assert!(node.proof_checks().is_empty());

        let legacy_node_run = serde_json::json!({
            "id": "node-run-1",
            "node_id": "node-1",
            "agent_id": "agent-1",
            "status": "Running",
            "summary": null,
            "created_at_ms": 123,
            "started_at_ms": null,
            "completed_at_ms": null
        });
        let node_run: crate::session::WorkflowNodeRun = serde_json::from_value(legacy_node_run)
            .expect("legacy node run json should deserialize");
        assert!(node_run.proof_check_state().is_none());
    }
}
