//! VAUDIT S4: `chariox.vault.capture_file` stores a secret a tool already wrote
//! into any file it can read (`.env.local`, a browser download); optionally the
//! plaintext in the file becomes a `${chariox:<credential_id>}` handle.
//! `chariox.vault.write_file` writes a file from a template whose placeholders
//! the kernel fills with Vault values. The agent's own later reads of a file
//! it asked for are its own action (UX-first rule), so nothing is scrubbed.
use super::capture::{
    capture_binding_schema, capture_handle, check_capture_request, committed, extract,
    extract_pattern, service_host, stored_text, Captured, Extract, LEASED_NAME_REFUSAL,
};
use super::*;
use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use zeroize::Zeroizing;

pub const VAULT_CAPTURE_FILE: &str = "chariox.vault.capture_file";
pub const VAULT_WRITE_FILE: &str = "chariox.vault.write_file";
const FILE_LIMIT: u64 = 1 << 20;
const MAX_PLACEHOLDERS: usize = 32;

#[derive(serde::Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum FileExtract {
    #[default]
    Whole,
    Json {
        pointer: String,
    },
    Regex {
        pattern: String,
        #[serde(default = "default_regex_group")]
        group: usize,
    },
}

fn default_regex_group() -> usize {
    1
}

impl From<FileExtract> for Extract {
    fn from(extract: FileExtract) -> Self {
        match extract {
            FileExtract::Whole => Self::Stdout,
            FileExtract::Json { pointer } => Self::Json { pointer },
            FileExtract::Regex { pattern, group } => Self::Regex { pattern, group },
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureFileArgs {
    request_id: String,
    #[serde(default)]
    name: Option<String>,
    path: String,
    host: String,
    use_binding: crate::config::VaultUseBinding,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    extract: FileExtract,
    #[serde(default)]
    replace_with_handle: bool,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteFileArgs {
    path: String,
    template: String,
    values: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    mode: Option<String>,
}

pub fn capture_file_spec() -> RuntimeToolSpec {
    RuntimeToolSpec {
        name: VAULT_CAPTURE_FILE.into(),
        description: "store a secret held in a file (for example .env.local, a downloaded key, or a kernel browser download: its absolute path is in the browser state's downloads) in the owner's Vault, without reading the file yourself. Any file you can read works, inside your workspace or not. The result is an opaque credential_id with your label. extract picks the value: {\"kind\":\"whole\"} (whole file, the default), {\"kind\":\"json\",\"pointer\":\"/private_key\"} or {\"kind\":\"regex\",\"pattern\":\"^API_KEY=(.+)$\",\"group\":1}. With replace_with_handle the value in the file becomes ${chariox:<credential_id>}. host names the source service. use_binding declares one exact command environment, stdin or workspace file destination. Retrying with the same request_id returns the same credential.".into(),
        input_schema: serde_json::json!({"type":"object","required":["request_id","path","host","use_binding"],"properties":{
            "use_binding": capture_binding_schema(),
            "request_id":{"type":"string","minLength":1,"maxLength":128},
            "name":{"type":"string","maxLength":128,"description":"Optional fixed App entry name (never replaced; own prior capture returns created:false, remove via chariox.vault.remove_capture)"},
            "path":{"type":"string","description":"Absolute path of any readable file, or a path relative to your workspace"},
            "host":{"type":"string","description":"Host of the service the secret is for, such as api.example.com"},
            "label":{"type":"string","maxLength":200},
            "extract":{"type":"object","required":["kind"],"properties":{
                "kind":{"type":"string","enum":["whole","json","regex"]},
                "pointer":{"type":"string"},
                "pattern":{"type":"string","maxLength":1024},
                "group":{"type":"integer","minimum":0}},"additionalProperties":false},
            "replace_with_handle":{"type":"boolean","default":false}},
            "additionalProperties":false}),
    }
}

pub fn write_file_spec() -> RuntimeToolSpec {
    RuntimeToolSpec {
        name: VAULT_WRITE_FILE.into(),
        description: "write a file in your workspace (for example .env) from a template: every {{NAME}} in template is replaced by the Vault value of values[NAME]. You never see the values. Works with credentials whose allowed uses include file, such as those from chariox.vault.capture_command or chariox.vault.capture_file. mode is octal, default \"600\". Returns the path and size.".into(),
        input_schema: serde_json::json!({"type":"object","required":["path","template","values"],"properties":{
            "path":{"type":"string","description":"File inside your workspace, relative to it; replaced if it exists"},
            "template":{"type":"string","maxLength":65536},
            "values":{"type":"object","additionalProperties":{"type":"string"},"maxProperties":MAX_PLACEHOLDERS,
                "description":"Placeholder NAME -> credential_id or unique description"},
            "mode":{"type":"string","pattern":"^0?[0-7]{3}$","default":"600"}},
            "additionalProperties":false}),
    }
}

impl KernelRuntimeState {
    pub async fn vault_capture_file(
        &self,
        token: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let context = self.vault_leased_context(token).await?;
        self.recheck_vault_command_context(&context)?;
        if context.home.is_none() {
            self.require_owners_consent_of_agent(&context.agent_id)
                .map_err(crate::runtime::state::vault_owner_gate::vault_change_refusal)?;
        }
        let args: CaptureFileArgs = serde_json::from_value(arguments)
            .map_err(|e| error(format!("invalid Vault capture arguments: {e}")))?;
        check_capture_request(&args.request_id, args.label.as_deref())?;
        args.use_binding.validate()?;
        let host = service_host(&args.host)?;
        let how = Extract::from(args.extract);
        let pattern = extract_pattern(&how)?;
        let actor = context.actor();
        let handle = capture_handle(&actor, &args.request_id, args.name.as_deref())?;
        if args.name.is_some() && context.home.is_some() {
            return Err(error(LEASED_NAME_REFUSAL));
        }
        let _claim = self.owned.vault_capture_claims.claim(&handle).await?;
        self.recheck_vault_command_context(&context)?;
        match &context.home {
            // The Vault is at the home: it answers a retry and unlocks before the file is read.
            Some(home) => {
                if let Some(committed) = self
                    .prepare_home_vault_capture(
                        home,
                        &args.request_id,
                        &host,
                        &args.use_binding,
                        &[],
                    )
                    .await?
                {
                    return Ok(committed);
                }
            }
            None => {
                let registry = crate::credential::CharioxCredentialRegistry::user()?;
                if let Some(existing) = registry.get(&handle)? {
                    return committed(&existing, &actor, &host, &args.use_binding);
                }
            }
        }
        validate_capture_binding(&context.run, &args.use_binding)?;
        let path = existing_readable_file(&context.run, &args.path)?;
        let content = Zeroizing::new(
            std::fs::read(&path).map_err(|e| error(format!("cannot read {}: {e}", args.path)))?,
        );
        let secret = extract(&content, &how, pattern.as_ref())?;
        let _unlock = match &context.home {
            Some(_) => None,
            None => Some(self.capture_unlock(&actor).await?),
        };
        self.recheck_vault_command_context(&context)?;
        let mut result = self
            .store_capture(
                &context,
                Captured {
                    handle,
                    host,
                    label: args.label,
                    use_binding: args.use_binding,
                    request_id: args.request_id,
                },
                &secret,
            )
            .await?;
        // The handle the Vault entry has: at a leased run's home it is the home agent's.
        let handle = result.payload["credential_id"]
            .as_str()
            .ok_or_else(|| error("the capture answered no credential_id"))?
            .to_owned();
        if args.replace_with_handle {
            // The file was read before the Vault wait; replace in what is there now.
            let current = Zeroizing::new(std::fs::read_to_string(&path).map_err(|e| {
                error(format!(
                    "stored as {handle}, but cannot reread {}: {e}",
                    args.path
                ))
            })?);
            let replacement = format!("${{chariox:{handle}}}");
            let replaced = match &how {
                Extract::Json { pointer } => {
                    let mut json: serde_json::Value = serde_json::from_str(&current).map_err(|_| {
                        error(format!("stored as {handle}, but the file is no longer JSON; capture the current file with a new request_id"))
                    })?;
                    let selected = json.pointer_mut(pointer).ok_or_else(|| {
                        error(format!("stored as {handle}, but the selected JSON value is missing; capture the current file with a new request_id"))
                    })?;
                    let unchanged = match selected {
                        serde_json::Value::String(value) => {
                            stored_text(value).as_str() == secret.as_str()
                        }
                        serde_json::Value::Number(value) => value.to_string() == secret.as_str(),
                        _ => false,
                    };
                    if !unchanged {
                        return Err(error(format!("stored as {handle}, but the selected JSON value changed; capture the current file with a new request_id")));
                    }
                    *selected = serde_json::Value::String(replacement);
                    Zeroizing::new(serde_json::to_string(&json).map_err(|_| {
                        error(format!(
                            "stored as {handle}, but cannot encode the replacement JSON"
                        ))
                    })?)
                }
                _ => Zeroizing::new(current.replace(secret.as_str(), &replacement)),
            };
            if replaced.as_bytes() == current.as_bytes() {
                result.payload["replaced_with_handle"] = serde_json::json!(false);
                return Ok(result);
            }
            let mode = std::fs::metadata(&path)
                .map(|m| m.permissions().mode() & 0o777)
                .unwrap_or(0o600);
            write_atomically(&path, replaced.as_bytes(), mode).map_err(|e| {
                error(format!(
                    "stored as {handle}, but cannot rewrite {}: {e}",
                    args.path
                ))
            })?;
            result.payload["replaced_with_handle"] = serde_json::json!(true);
        }
        Ok(result)
    }

    pub async fn vault_write_file(
        &self,
        token: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let context = self.vault_leased_context(token).await?;
        self.recheck_vault_command_context(&context)?;
        let mut args: WriteFileArgs = serde_json::from_value(arguments)
            .map_err(|e| error(format!("invalid Vault file arguments: {e}")))?;
        {
            let names: Vec<String> = args.values.keys().cloned().collect();
            let mut ids = self
                .resolve_entry_refs(
                    context.home.as_ref(),
                    args.values.values().map(String::as_str),
                    None,
                )
                .await?
                .into_iter();
            for name in names {
                args.values.insert(name, ids.next().unwrap_or_default());
            }
        }
        if args.values.is_empty() || args.values.len() > MAX_PLACEHOLDERS {
            return Err(error(format!(
                "values names 1-{MAX_PLACEHOLDERS} placeholders"
            )));
        }
        if args.template.len() > 65_536 {
            return Err(error("template must be at most 64 KiB"));
        }
        if let Some(name) = args.values.keys().find(|name| {
            !placeholder_name(name) || !args.template.contains(&format!("{{{{{name}}}}}"))
        }) {
            return Err(error(format!(
                "placeholder `{name}` must be letters, digits or _ and appear in template as {{{{{name}}}}}"
            )));
        }
        let mode = file_mode(args.mode.as_deref())?;
        let path = new_workspace_file(&context.run, &args.path)?;
        let target = crate::config::VaultUseTarget::File {
            path: path.to_string_lossy().into_owned(),
        };
        let uses = args
            .values
            .values()
            .map(|id| (id.as_str(), target.clone()))
            .collect::<Vec<_>>();
        let _unlock = self
            .prepare_workspace_vault_uses(&context, &uses, "vault_write_file")
            .await?;
        self.recheck_vault_command_context(&context)?;
        let mut content = Zeroizing::new(args.template.clone());
        for (name, id) in &args.values {
            let value = self
                .read_workspace_vault_value(&context, id, &target)
                .await?;
            content = Zeroizing::new(content.replace(&format!("{{{{{name}}}}}"), &value));
        }
        self.recheck_vault_command_context(&context)?;
        if new_workspace_file(&context.run, &args.path)? != path {
            return Err(error(
                "the destination changed while waiting; retry the file write",
            ));
        }
        write_atomically(&path, content.as_bytes(), mode)
            .map_err(|e| error(format!("cannot write {}: {e}", args.path)))?;
        Ok(RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({"path": args.path, "bytes": content.len(),
                "mode": format!("{mode:o}"), "placeholders": args.values.keys().collect::<Vec<_>>()}),
        })
    }
}

fn placeholder_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn file_mode(raw: Option<&str>) -> Result<u32, DaemonError> {
    let raw = raw.unwrap_or("600");
    Some(raw)
        .filter(|raw| (1..=4).contains(&raw.len()) && raw.chars().all(|c| ('0'..='7').contains(&c)))
        .and_then(|raw| u32::from_str_radix(raw, 8).ok())
        .filter(|mode| *mode <= 0o777)
        .ok_or_else(|| error("mode must be octal such as 600 or 640"))
}

fn workspace_root(run: &crate::provider::RuntimeProviderRun) -> Result<PathBuf, DaemonError> {
    run.working_directory()
        .and_then(|p| p.canonicalize().ok())
        .ok_or_else(|| error("agent workspace unavailable"))
}

/// A regular file of at most 1 MiB anywhere the agent can read (symlinks resolved): an
/// absolute path as given, a relative one from the workspace. An agent reaches the whole
/// machine (its browser downloads, other checkouts), so the Vault takes the file where it is.
fn existing_readable_file(
    run: &crate::provider::RuntimeProviderRun,
    path: &str,
) -> Result<PathBuf, DaemonError> {
    let requested = std::path::Path::new(path);
    let joined = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        workspace_root(run)?.join(requested)
    };
    let resolved = joined
        .canonicalize()
        .map_err(|e| error(format!("cannot read {path}: {e}")))?;
    let metadata =
        std::fs::metadata(&resolved).map_err(|e| error(format!("cannot read {path}: {e}")))?;
    if !metadata.is_file() || metadata.len() > FILE_LIMIT {
        return Err(error(format!(
            "{path} must be a regular file of at most 1 MiB"
        )));
    }
    Ok(resolved)
}

/// A file to (re)write: its directory is inside the workspace and the name is
/// not a symlink, so the write cannot land outside.
pub fn new_workspace_file(
    run: &crate::provider::RuntimeProviderRun,
    relative: &str,
) -> Result<PathBuf, DaemonError> {
    let root = workspace_root(run)?;
    let refused = || error("path must name a file inside the agent workspace");
    let joined = root.join(relative);
    let name = joined
        .file_name()
        .filter(|n| *n != "..")
        .ok_or_else(refused)?;
    let directory = joined
        .parent()
        .and_then(|d| d.canonicalize().ok())
        .filter(|d| d.starts_with(&root))
        .ok_or_else(refused)?;
    let path = directory.join(name);
    if std::fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file()) {
        return Err(refused());
    }
    Ok(path)
}

/// Written beside the target and renamed, so a reader never sees half a file.
fn write_atomically(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    let temporary = path.with_file_name(format!(
        ".{}.chariox-{:016x}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        rand::random::<u64>()
    ));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&temporary)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.set_permissions(std::fs::Permissions::from_mode(mode))?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&temporary, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn write_file_modes_and_placeholders_are_checked() {
        assert_eq!(file_mode(None).unwrap(), 0o600);
        assert_eq!(file_mode(Some("0640")).unwrap(), 0o640);
        assert_eq!(file_mode(Some("000")).unwrap(), 0);
        for refused in ["", "8", "1777", "rw", "77777"] {
            assert!(file_mode(Some(refused)).is_err(), "{refused}");
        }
        assert!(placeholder_name("API_KEY") && placeholder_name("db1"));
        for refused in ["", "A-B", "{{X}}", "a b"] {
            assert!(!placeholder_name(refused), "{refused}");
        }
    }

    #[test]
    fn capture_file_extract_accepts_whole_and_rejects_stdout() {
        assert!(
            serde_json::from_value::<FileExtract>(serde_json::json!({"kind": "whole"})).is_ok()
        );
        assert!(
            serde_json::from_value::<FileExtract>(serde_json::json!({"kind": "stdout"})).is_err()
        );
    }
}
