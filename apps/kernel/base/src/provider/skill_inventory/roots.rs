//! MP-08 / MP-10 / MP-11: skill-only roots from the resolved launch environment.
//! Claude directory discovery confirms exposure; package verification still gates use.
//! OpenCode filesystem fallback remains unverified without its official inventory.
use super::*;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// Extra roots are already allowlisted, resolved settings: Claude's enabled
/// plugins contribute their skill roots; OpenCode skills.paths contributes skill
/// roots. Chariox never launches Claude with --add-dir, so added directories
/// contribute nothing. Never read arbitrary provider settings/credential payloads here.
pub fn filesystem_skill_candidates(
    binding: &SkillInventoryBinding,
    worktree_root: &Path,
    configured_skill_roots: &[PathBuf],
) -> Result<Vec<NativeSkillCandidate>, DaemonError> {
    binding.validate()?;
    if !worktree_root.is_absolute() || !binding.cwd.starts_with(worktree_root) {
        return Err(failure(
            "native skill discovery needs the actual execution worktree boundary",
        ));
    }
    if binding.provider == "codex" {
        return Err(failure("Codex inventory requires official skills/list"));
    }
    let env_path = |key: &str| binding.environment.get(key).map(PathBuf::from);
    let mut roots = Vec::new();
    let home = env_path("HOME");
    if binding.provider == "claude" {
        if let Some(config) = claude_config_dir(binding) {
            roots.push(config.join("skills"));
        }
    } else if binding.provider == "antigravity" {
        if let Some(gemini_dir) = env_path("CHARIOX_ANTIGRAVITY_GEMINI_DIR")
            .or_else(|| env_path("GEMINI_HOME"))
            .or_else(|| home.as_ref().map(|h| h.join(".gemini")))
        {
            roots.push(gemini_dir.join("antigravity/skills"));
            roots.push(gemini_dir.join("skills"));
        }
        if let Some(home) = &home {
            roots.push(home.join(".agents/skills"));
        }
        roots.extend_from_slice(configured_skill_roots);
    } else {
        if let Some(config) = env_path("OPENCODE_CONFIG_DIR") {
            roots.extend([config.join("skills"), config.join("skill")]);
        }
        if let Some(config) =
            env_path("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|h| h.join(".config")))
        {
            roots.extend([
                config.join("opencode/skills"),
                config.join("opencode/skill"),
            ]);
        }
        if let Some(home) = &home {
            if !is_true(binding.environment.get("OPENCODE_DISABLE_CLAUDE_SKILLS"))
                && !is_true(binding.environment.get("OPENCODE_DISABLE_EXTERNAL_SKILLS"))
            {
                roots.push(home.join(".claude/skills"));
            }
            if !is_true(binding.environment.get("OPENCODE_DISABLE_EXTERNAL_SKILLS")) {
                roots.push(home.join(".agents/skills"));
            }
        }
        roots.extend_from_slice(configured_skill_roots);
    }
    for ancestor in binding
        .cwd
        .ancestors()
        .take_while(|p| p.starts_with(worktree_root))
    {
        if binding.provider == "claude" {
            roots.push(ancestor.join(".claude/skills"));
        } else if binding.provider == "antigravity" {
            roots.extend([
                ancestor.join(".agents/skills"),
                ancestor.join(".gemini/skills"),
            ]);
        } else {
            roots.extend([
                ancestor.join(".opencode/skills"),
                ancestor.join(".opencode/skill"),
            ]);
            if !is_true(binding.environment.get("OPENCODE_DISABLE_CLAUDE_SKILLS"))
                && !is_true(binding.environment.get("OPENCODE_DISABLE_EXTERNAL_SKILLS"))
            {
                roots.push(ancestor.join(".claude/skills"));
            }
            if !is_true(binding.environment.get("OPENCODE_DISABLE_EXTERNAL_SKILLS")) {
                roots.push(ancestor.join(".agents/skills"));
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut candidates = Vec::new();
    for root in roots {
        if !root.is_absolute() {
            return Err(failure(
                "native skill roots must be resolved absolute paths",
            ));
        }
        if !seen.insert(root.clone()) || !root.exists() {
            continue;
        }
        collect_candidates(
            &root,
            if binding.provider == "opencode" {
                32
            } else {
                1
            },
            &mut 0,
            &mut candidates,
        )?;
    }
    if binding.provider == "claude" {
        collect_claude_plugin_candidates(binding, worktree_root, &mut candidates)?;
    }
    // MP-08 / MP-10 / MP-11: owner decision 2026-10-18. Claude's resolved
    // skill directories are a supported exposure seam. from_candidates still
    // verifies the complete package and downgrades unreadable/invalid entries.
    // Roots are in precedence order (account, nearest project first; plugin
    // skills are namespaced): the first package of a name is the one `/name` runs, so
    // shadowed namesakes are never offered.
    if binding.provider == "claude" {
        let mut names = BTreeSet::new();
        candidates.retain(|candidate| names.insert(candidate.invocation_name()));
        let denied = claude_denied_skills(binding, worktree_root);
        for candidate in &mut candidates {
            (candidate.exposure, candidate.discovery_error) = if denied
                .contains(&candidate.invocation_name())
            {
                (NativeSkillExposure::Disabled, None)
            } else if written_after_start(&candidate.skill_file, binding.started_at_ms) {
                (
                        NativeSkillExposure::Unverified,
                        Some("Claude started before this skill was written; it offers the skill after its next start".into()),
                    )
            } else {
                (NativeSkillExposure::Confirmed, None)
            };
        }
    }
    Ok(candidates)
}
/// Claude reads its skill directories once, when its process starts, so a skill
/// written later is not offered to the running model.
fn written_after_start(skill_file: &Path, started_at_ms: u64) -> bool {
    let Ok(metadata) = std::fs::metadata(skill_file) else {
        return false;
    };
    #[cfg(unix)]
    let changed_ms = {
        use std::os::unix::fs::MetadataExt;
        u64::try_from(metadata.ctime())
            .unwrap_or(0)
            .saturating_mul(1000)
            .saturating_add(u64::try_from(metadata.ctime_nsec()).unwrap_or(0) / 1_000_000)
    };
    #[cfg(not(unix))]
    let changed_ms = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_millis() as u64);
    changed_ms > started_at_ms
}
fn claude_config_dir(binding: &SkillInventoryBinding) -> Option<PathBuf> {
    let env_path = |key: &str| binding.environment.get(key).map(PathBuf::from);
    env_path("CLAUDE_CONFIG_DIR").or_else(|| env_path("HOME").map(|home| home.join(".claude")))
}

/// Skills the account and project Claude settings deny with a `Skill(name)` or
/// `Skill(name *)` permission rule. Claude refuses them to its model, so the native
/// copy is not exposed. Nothing else in those files is read or kept.
/// Account settings, then project settings from the outermost directory to the
/// cwd: increasing precedence.
fn claude_settings_files(binding: &SkillInventoryBinding, worktree_root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = claude_config_dir(binding)
        .map(|config| config.join("settings.json"))
        .into_iter()
        .collect();
    let ancestors: Vec<&Path> = binding
        .cwd
        .ancestors()
        .take_while(|p| p.starts_with(worktree_root))
        .collect();
    for ancestor in ancestors.into_iter().rev() {
        files.push(ancestor.join(".claude/settings.json"));
        files.push(ancestor.join(".claude/settings.local.json"));
    }
    files
}

fn collect_claude_plugin_candidates(
    binding: &SkillInventoryBinding,
    worktree_root: &Path,
    candidates: &mut Vec<NativeSkillCandidate>,
) -> Result<(), DaemonError> {
    let Some(config) = claude_config_dir(binding) else {
        return Ok(());
    };
    let project_dirs: Vec<&Path> = binding
        .cwd
        .ancestors()
        .take_while(|p| p.starts_with(worktree_root))
        .collect();
    let settings = claude_settings_files(binding, worktree_root);
    for plugin in
        super::claude_plugins::claude_plugin_skill_roots(&config, &settings, &project_dirs)
    {
        if !plugin.root.exists() {
            continue;
        }
        let mut found = Vec::new();
        collect_candidates(&plugin.root, 1, &mut 0, &mut found)?;
        candidates.extend(found.into_iter().map(|mut candidate| {
            candidate.plugin = Some(plugin.plugin.clone());
            candidate
        }));
    }
    Ok(())
}

fn claude_denied_skills(binding: &SkillInventoryBinding, worktree_root: &Path) -> BTreeSet<String> {
    claude_settings_files(binding, worktree_root)
        .iter()
        .filter_map(|file| std::fs::read(file).ok().filter(|raw| raw.len() <= 1 << 20))
        .filter_map(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok())
        .flat_map(|settings| {
            settings["permissions"]["deny"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|rule| rule.as_str())
                .filter_map(|rule| rule.strip_prefix("Skill(")?.strip_suffix(')'))
                .map(|name| name.strip_suffix(" *").unwrap_or(name).trim().to_string())
                .collect::<Vec<_>>()
        })
        .collect()
}
fn is_true(value: Option<&String>) -> bool {
    value.is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

fn collect_candidates(
    root: &Path,
    depth: usize,
    visited: &mut usize,
    candidates: &mut Vec<NativeSkillCandidate>,
) -> Result<(), DaemonError> {
    use std::io::Read;
    *visited += 1;
    if *visited > 4096 {
        return Err(failure(
            "native skill-only roots exceed the bounded directory scan",
        ));
    }
    let file = root.join("SKILL.md");
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    if let Ok(input) = options.open(&file) {
        const MAX_BYTES: u64 = 10 * 1024 * 1024;
        if input
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES)
        {
            let mut body = String::new();
            if input.take(MAX_BYTES + 1).read_to_string(&mut body).is_ok()
                && body.len() as u64 <= MAX_BYTES
            {
                if let Ok(metadata) = parse_frontmatter(&body) {
                    if candidates.len() >= 512 {
                        return Err(failure(
                            "native inventory exceeds 512 candidates; narrow the configured roots",
                        ));
                    }
                    candidates.push(NativeSkillCandidate { name: metadata.name, description: metadata.description, skill_file: file,
                        exposure: NativeSkillExposure::Unverified, supports_load_ack: false, observed_body_digest: None,
                        built_in_body: None,
                        discovery_error: Some("directory candidate; effective harness exposure and precedence have not been confirmed".into()), plugin: None });
                }
            }
        }
    }
    if depth == 0 {
        return Ok(());
    }
    for entry in
        std::fs::read_dir(root).map_err(|_| failure("cannot enumerate native skill-only root"))?
    {
        let entry = entry.map_err(|_| failure("cannot enumerate native skill candidate"))?;
        if entry
            .file_type()
            .map_err(|_| failure("cannot inspect native skill candidate"))?
            .is_dir()
        {
            collect_candidates(&entry.path(), depth - 1, visited, candidates)?;
        }
    }
    Ok(())
}
