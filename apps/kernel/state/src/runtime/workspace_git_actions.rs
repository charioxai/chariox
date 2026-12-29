// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Commit and push of a Room's worktree. Both stay inside the worktree's own
//! repository: a commit holds exactly the files named, and a push goes to the
//! `origin` GitHub repository on a branch that is not the default one, with the
//! owner's account credential given to git through its environment (never its
//! arguments). Opening the pull request is the GitHub App's action.
use crate::runtime::bounded_process::{BoundedCommandExt as _, Work};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use zeroize::Zeroizing;

use crate::error::DaemonError;
use crate::local::WorkspaceGitActionResult;
use crate::runtime::workspace_git_changes::workspace_git_status_by_path;
use crate::runtime::workspace_git_common::{
    detect_git_branch, git_command_output, git_query, git_ref_exists, head_commit, origin_url,
    resolve_repo_root, run_workspace_git_command,
};

const MAX_FILES: usize = 500;
const MAX_BRANCH_CHARS: usize = 200;

/// The branch a commit landed on and whether the commit made it.
pub struct CommitOutcome {
    pub result: WorkspaceGitActionResult,
    pub created_branch: bool,
}

/// What git needs to push to GitHub as an account: kept out of argument lists
/// and out of every message.
pub struct PushCredential(Zeroizing<String>);

impl PushCredential {
    /// GitHub accepts a token over HTTPS as Basic with any user name; the
    /// `Authorization: Bearer` form that suits its REST API is refused there.
    pub fn from_token(token: &str) -> Self {
        let basic = base64::engine::general_purpose::STANDARD
            .encode(format!("x-access-token:{token}").as_bytes());
        Self(Zeroizing::new(basic))
    }

    fn environment(&self) -> Vec<(String, String)> {
        let pairs = [
            ("GIT_TERMINAL_PROMPT", "0".to_string()),
            ("GIT_CONFIG_COUNT", "2".to_string()),
            ("GIT_CONFIG_KEY_0", "credential.helper".to_string()),
            ("GIT_CONFIG_VALUE_0", String::new()),
            (
                "GIT_CONFIG_KEY_1",
                "http.https://github.com/.extraheader".to_string(),
            ),
            (
                "GIT_CONFIG_VALUE_1",
                format!("Authorization: Basic {}", self.0.as_str()),
            ),
        ];
        pairs
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect()
    }
}

/// Commits exactly `files` (paths relative to the worktree, each one changed).
/// When `origin` is configured, work on its default branch moves to a new
/// `chariox/<slug>` branch first (and naming that default branch is refused);
/// a detached HEAD always moves to a new `chariox/<slug>` branch, and a named
/// `branch` is created or reused. In a local-only repository with no `origin`
/// remote, committing does not require a remote default branch. The
/// `credential` lets the default branch be asked of a private `origin` when
/// the clone does not know it.
pub fn commit_workspace_changes(
    workspace_id: &str,
    worktree_id: &str,
    files: &[String],
    message: &str,
    branch: Option<&str>,
    credential: Option<&PushCredential>,
) -> Result<CommitOutcome, DaemonError> {
    let message = message.trim();
    if message.is_empty() {
        return Err(fail("workspace git commit", "commit message is required"));
    }
    let worktree_path = worktree_id.trim();
    if worktree_path.is_empty() {
        return Err(fail("workspace git commit", "worktree_id is required"));
    }
    resolve_repo_root(worktree_path)?;
    let changes = workspace_git_status_by_path(worktree_path)?;
    if files.is_empty() || files.len() > MAX_FILES {
        return Err(fail(
            "workspace git commit",
            "name between 1 and 500 changed files to commit",
        ));
    }
    // A named rename is committed with the path it moved from; its deletion is
    // already staged, so only the commit needs that path. A file recreated at
    // that path is a different change the caller must name, never one a
    // rename carries along.
    let mut pathspecs: Vec<&str> = Vec::with_capacity(files.len());
    for file in files {
        let Some(change) = changes.get(file) else {
            return Err(fail(
                "workspace git commit",
                &format!("`{file}` is not a changed file of this worktree"),
            ));
        };
        pathspecs.push(file);
        if let Some(source) = change.renamed_from.as_deref() {
            let recreated = std::path::Path::new(worktree_path)
                .join(source)
                .symlink_metadata()
                .is_ok();
            if recreated && !files.iter().any(|named| named == source) {
                return Err(fail(
                    "workspace git commit",
                    &format!(
                        "`{file}` was renamed from `{source}`, and a new file now exists at `{source}`; name `{source}` as well to commit it, or move it away to commit the rename alone"
                    ),
                ));
            }
            pathspecs.push(source);
        }
    }
    let target = target_branch(worktree_path, message, branch, credential)?;
    match &target {
        Some(BranchMove::Create(name)) => run_workspace_git_command(
            worktree_path,
            &["switch", "--create", name],
            "workspace git branch",
        )?,
        Some(BranchMove::Switch(name)) => {
            run_workspace_git_command(worktree_path, &["switch", name], "workspace git branch")?
        }
        None => {}
    }
    // File names are not patterns: `data[1].txt` must not also take `data1.txt`.
    let mut add = vec!["--literal-pathspecs", "add", "-A", "--"];
    add.extend(files.iter().map(String::as_str));
    run_workspace_git_command(worktree_path, &add, "workspace git add")?;
    let mut commit = vec![
        "--literal-pathspecs",
        "commit",
        "--only",
        "-m",
        message,
        "--",
    ];
    commit.extend(&pathspecs);
    run_workspace_git_command(worktree_path, &commit, "workspace git commit")?;
    Ok(CommitOutcome {
        result: WorkspaceGitActionResult {
            workspace_id: workspace_id.to_string(),
            worktree_id: worktree_id.to_string(),
            action: "commit".to_string(),
            message: "committed workspace changes".to_string(),
            commit_sha: Some(head_commit(worktree_path)?),
            branch: Some(detect_git_branch(worktree_path)?),
            generated_at_ms: current_unix_ms(),
        },
        created_branch: matches!(target, Some(BranchMove::Create(_))),
    })
}

/// How the worktree gets onto the branch the commit lands on.
enum BranchMove {
    Create(String),
    Switch(String),
}

/// The move to make before committing, or none when the current branch stays:
/// a named branch other than the current one (switched to when it exists), or
/// a fresh feature branch when the worktree is on `origin`'s default branch or
/// detached. When the repository has no `origin` remote there is no remote
/// default branch to protect, so committing on the current local branch or a
/// valid requested branch succeeds without querying `origin`.
fn target_branch(
    worktree_path: &str,
    message: &str,
    requested: Option<&str>,
    credential: Option<&PushCredential>,
) -> Result<Option<BranchMove>, DaemonError> {
    let current = detect_git_branch(worktree_path)?;
    let default = if origin_url(worktree_path)?.is_some() {
        Some(default_branch(worktree_path, credential)?)
    } else {
        None
    };
    let repo = std::path::Path::new(worktree_path);
    if let Some(name) = requested.map(str::trim).filter(|name| !name.is_empty()) {
        if default.as_deref() == Some(name)
            || name.len() > MAX_BRANCH_CHARS
            || !valid_branch_name(worktree_path, name)
        {
            return Err(fail(
                "workspace git branch",
                &format!("`{name}` is not a usable feature branch name"),
            ));
        }
        if name == current {
            return Ok(None);
        }
        let name = name.to_string();
        return Ok(Some(
            if git_ref_exists(repo, &format!("refs/heads/{name}"))? {
                BranchMove::Switch(name)
            } else {
                BranchMove::Create(name)
            },
        ));
    }
    if current != "HEAD" && default.as_deref() != Some(current.as_str()) {
        return Ok(None);
    }
    let slug = branch_slug(message);
    (1..)
        .map(|n| match n {
            1 => format!("chariox/{slug}"),
            n => format!("chariox/{slug}-{n}"),
        })
        .find(|name| !git_ref_exists(repo, &format!("refs/heads/{name}")).unwrap_or(true))
        .map(|name| Some(BranchMove::Create(name)))
        .ok_or_else(|| fail("workspace git branch", "no free branch name"))
}

fn valid_branch_name(worktree_path: &str, name: &str) -> bool {
    !name.starts_with('-')
        && git_command_output(worktree_path, &["check-ref-format", "--branch", name]).is_some()
}

fn branch_slug(message: &str) -> String {
    let subject = message.lines().next().unwrap_or_default().to_lowercase();
    let mut slug = String::new();
    for character in subject.chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_end_matches('-').chars().take(40).collect();
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() { "changes" } else { slug }.to_string()
}

/// The default branch of `origin`: what `origin/HEAD` points at, or, while the
/// clone does not know it, the symbolic `HEAD` the remote advertises. Asking
/// the remote needs no local ref, so a single-branch clone works, and uses the
/// account's credential when there is one. Never a guess from local branches:
/// a push guard built on one would let the real default branch through.
pub fn default_branch(
    worktree_path: &str,
    credential: Option<&PushCredential>,
) -> Result<String, DaemonError> {
    if let Some(name) = origin_head(worktree_path) {
        return Ok(name);
    }
    let environment = credential
        .map(PushCredential::environment)
        .unwrap_or_default();
    let asked = crate::process_spawn::command("git")
        .args(["ls-remote", "--symref", "origin", "HEAD"])
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .current_dir(worktree_path)
        .output_for(Work::Mutation);
    let reason = match asked {
        Ok(output) if output.status.success() => {
            match advertised_default_branch(&String::from_utf8_lossy(&output.stdout)) {
                Some(name) => return Ok(name),
                None => "the remote reports no default branch".to_string(),
            }
        }
        Ok(output) => {
            let mut said = String::from_utf8_lossy(&output.stderr).trim().to_string();
            if let Some(credential) = credential {
                said = said.replace(credential.0.as_str(), "[redacted]");
            }
            said
        }
        Err(error) => error.to_string(),
    };
    Err(fail(
        "workspace git default branch",
        &format!(
            "cannot determine the default branch of `origin` ({reason}); check that the account can reach the repository and that it has a default branch, then retry"
        ),
    ))
}

/// The branch in `git ls-remote --symref origin HEAD`'s `ref: refs/heads/<name>\tHEAD` line.
fn advertised_default_branch(listing: &str) -> Option<String> {
    listing.lines().find_map(|line| {
        let (symref, target) = line.strip_prefix("ref: ")?.split_once('\t')?;
        (target == "HEAD")
            .then(|| symref.strip_prefix("refs/heads/"))
            .flatten()
            .map(str::to_string)
    })
}

fn origin_head(worktree_path: &str) -> Option<String> {
    let head = git_command_output(
        worktree_path,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ],
    )?;
    Some(head.strip_prefix("origin/").unwrap_or(&head).to_string())
}

/// `owner/repo` of a GitHub HTTPS remote; none for any other remote.
pub fn github_https_repository(url: &str) -> Option<String> {
    let path = url.trim().strip_prefix("https://github.com/")?;
    let path = path
        .strip_suffix(".git")
        .unwrap_or(path)
        .trim_end_matches('/');
    let (owner, repo) = path.split_once('/')?;
    let part = |value: &str| {
        !value.is_empty()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    };
    (part(owner) && part(repo)).then(|| format!("{owner}/{repo}"))
}

/// Pushes the current branch to `origin`, which must be a GitHub HTTPS
/// remote. The default branch and a detached HEAD are never pushed, and the
/// push never forces.
pub fn push_workspace_branch(
    workspace_id: &str,
    worktree_id: &str,
    credential: &PushCredential,
) -> Result<WorkspaceGitActionResult, DaemonError> {
    let worktree_path = worktree_id.trim();
    if worktree_path.is_empty() {
        return Err(fail("workspace git push", "worktree_id is required"));
    }
    resolve_repo_root(worktree_path)?;
    checked_push_repository(worktree_path)?;
    push_branch(workspace_id, worktree_id, credential)
}

/// `owner/repo` the push goes to: `origin` must be a GitHub HTTPS remote and
/// every URL a push to it uses (`pushurl`, `insteadOf`, `pushInsteadOf`) the
/// same repository, so the commits never leave the one the pull request is for.
fn checked_push_repository(worktree_path: &str) -> Result<String, DaemonError> {
    let fetch = origin_url(worktree_path)?
        .ok_or_else(|| fail("workspace git push", "the worktree has no `origin` remote"))?;
    let repository = github_https_repository(&fetch).ok_or_else(|| {
        fail(
            "workspace git push",
            "`origin` must be an https://github.com/<owner>/<repo> remote; set it with `git remote set-url origin`",
        )
    })?;
    let pushes = git_query(
        worktree_path,
        &["remote", "get-url", "--push", "--all", "origin"],
        "workspace git remote",
    )?;
    let pushes = String::from_utf8_lossy(&pushes).trim().to_string();
    // GitHub owner and repository names are case-insensitive.
    let same = |url: &str| {
        github_https_repository(url).is_some_and(|pushed| pushed.eq_ignore_ascii_case(&repository))
    };
    if pushes.is_empty() || !pushes.lines().all(same) {
        return Err(fail(
            "workspace git push",
            &format!(
                "a push URL of `origin` is not https://github.com/{repository}; remove `remote.origin.pushurl` and any `pushInsteadOf` rewrite"
            ),
        ));
    }
    Ok(repository)
}

fn push_branch(
    workspace_id: &str,
    worktree_id: &str,
    credential: &PushCredential,
) -> Result<WorkspaceGitActionResult, DaemonError> {
    let worktree_path = worktree_id.trim();
    let branch = detect_git_branch(worktree_path)?;
    if branch == "HEAD" {
        return Err(fail(
            "workspace git push",
            "a detached HEAD has no branch to push; commit to a branch first",
        ));
    }
    if branch == default_branch(worktree_path, Some(credential))? {
        return Err(fail(
            "workspace git push",
            &format!("`{branch}` is the default branch; commit to a feature branch and push that"),
        ));
    }
    let output = crate::process_spawn::command("git")
        .args(["push", "--set-upstream", "origin", &branch])
        .envs(credential.environment())
        .current_dir(worktree_path)
        // push runs hooks and talks to the network.
        .output_for(Work::Mutation)
        .map_err(|error| fail("workspace git push", &error.to_string()))?;
    if !output.status.success() {
        let mut message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        message = message.replace(credential.0.as_str(), "[redacted]");
        if message.is_empty() {
            message = format!("git push failed with status {}", output.status);
        }
        return Err(fail("workspace git push", &message));
    }
    Ok(WorkspaceGitActionResult {
        workspace_id: workspace_id.to_string(),
        worktree_id: worktree_id.to_string(),
        action: "push".to_string(),
        message: "pushed workspace branch".to_string(),
        commit_sha: Some(head_commit(worktree_path)?),
        branch: Some(branch),
        generated_at_ms: current_unix_ms(),
    })
}

fn fail(operation: &'static str, message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation,
        message: message.to_string(),
    }
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
