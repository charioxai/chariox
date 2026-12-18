//! `chariox.vault.use_env`: run a command with Vault values in its environment
//! or stdin. The tool call names only credential ids; this command's own
//! output is masked for the injected values before it is returned. Later
//! reads elsewhere are not scrubbed (UX-first rule: what the agent does with
//! a value it chose to use is its own action).
use super::mask::masked;
use super::*;
use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};

pub(crate) const VAULT_USE_ENV: &str = "chariox.vault.use_env";
pub(in crate::runtime::state) const MAX_VARIABLES: usize = 16;

/// Non-secret Vault handle bindings for a command (`use_env` or watched `events.process`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::runtime::state) struct VaultCommandSpec {
    pub(in crate::runtime::state) origin: String,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(in crate::runtime::state) env: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::runtime::state) stdin: Option<String>,
}

/// Resolved secret values and output masks for one command launch; kept in kernel memory only.
#[derive(Default)]
pub(in crate::runtime::state) struct VaultCommandInjection {
    pub(in crate::runtime::state) env: Vec<(String, zeroize::Zeroizing<String>)>,
    pub(in crate::runtime::state) stdin: Option<zeroize::Zeroizing<String>>,
    pub(in crate::runtime::state) masks: Vec<(String, zeroize::Zeroizing<String>)>,
}

impl VaultCommandSpec {
    pub(in crate::runtime::state) fn validate(mut self) -> Result<Self, DaemonError> {
        if self.env.is_empty() && self.stdin.is_none() {
            return Err(error("name at least one credential in env or stdin"));
        }
        if self.env.len() > MAX_VARIABLES {
            return Err(error(format!(
                "at most {MAX_VARIABLES} environment variables"
            )));
        }
        if let Some(name) = self.env.keys().find(|name| !variable_name(name)) {
            return Err(error(format!(
                "`{name}` is not an environment variable name"
            )));
        }
        if self.stdin.as_deref().is_some_and(|s| s.trim().is_empty()) {
            return Err(error("stdin must name a credential_id or description"));
        }
        self.origin = crate::config::vault_use::vault_origin(&self.origin)?;
        Ok(self)
    }

    /// Serializes non-secret handle metadata for `AgentWake.detail["vault"]`.
    /// Env entries use `[name, credential_id]` pairs rather than a JSON map keyed
    /// by env var name so `redact_json_secrets` never rewrites handles whose var
    /// names contain `TOKEN`, `KEY`, `SECRET`, or `PASSWORD`.
    pub(in crate::runtime::state) fn to_wake_detail(&self) -> serde_json::Value {
        let mut object = serde_json::Map::new();
        object.insert(
            "origin".into(),
            serde_json::Value::String(self.origin.clone()),
        );
        if !self.env.is_empty() {
            object.insert(
                "env".into(),
                serde_json::Value::Array(
                    self.env
                        .iter()
                        .map(|(name, id)| serde_json::json!([name, id]))
                        .collect(),
                ),
            );
        }
        if let Some(stdin) = &self.stdin {
            object.insert("stdin".into(), serde_json::Value::String(stdin.clone()));
        }
        serde_json::Value::Object(object)
    }

    pub(in crate::runtime::state) fn from_wake_detail(
        value: &serde_json::Value,
    ) -> Result<Self, DaemonError> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Detail {
            origin: String,
            #[serde(default)]
            env: Vec<(String, String)>,
            #[serde(default)]
            stdin: Option<String>,
        }
        let detail: Detail = serde_json::from_value(value.clone())
            .map_err(|e| error(format!("invalid watched process Vault detail: {e}")))?;
        let mut env = std::collections::BTreeMap::new();
        for (name, id) in detail.env {
            env.insert(name, id);
        }
        Self {
            origin: detail.origin,
            env,
            stdin: detail.stdin,
        }
        .validate()
    }

    pub(in crate::runtime::state) fn uses(&self) -> Vec<(&str, crate::config::VaultUseTarget)> {
        self.env
            .iter()
            .map(|(name, id)| {
                (
                    id.as_str(),
                    crate::config::VaultUseTarget::CommandEnvironment {
                        name: name.clone(),
                        origin: self.origin.clone(),
                    },
                )
            })
            .chain(self.stdin.iter().map(|id| {
                (
                    id.as_str(),
                    crate::config::VaultUseTarget::CommandStdin {
                        origin: self.origin.clone(),
                    },
                )
            }))
            .collect()
    }
}

pub(in crate::runtime::state) fn parse_optional_vault_command_spec(
    args: &serde_json::Value,
) -> Result<Option<VaultCommandSpec>, DaemonError> {
    let origin = args.get("origin").filter(|v| !v.is_null());
    let env = args.get("env").filter(|v| !v.is_null());
    let stdin = args.get("stdin").filter(|v| !v.is_null());
    if origin.is_none() && env.is_none() && stdin.is_none() {
        return Ok(None);
    }
    let origin = origin
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| error("origin is required when passing Vault credentials in env or stdin"))?
        .to_owned();
    let env: std::collections::BTreeMap<String, String> = match env {
        None => std::collections::BTreeMap::new(),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|e| error(format!("invalid Vault env map: {e}")))?,
    };
    let stdin = match stdin {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .ok_or_else(|| error("stdin must be a credential_id or description string"))?
                .to_owned(),
        ),
    };
    VaultCommandSpec { origin, env, stdin }.validate().map(Some)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct UseArgs {
    argv: serde_json::Value,
    origin: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    env: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    stdin: Option<String>,
    #[serde(default)]
    timeout_seconds: Option<u64>,
}

pub(crate) fn use_env_spec() -> RuntimeToolSpec {
    RuntimeToolSpec {
        name: VAULT_USE_ENV.into(),
        description: "Run one command (argv, no shell) in your workspace with Vault values injected for the declared service origin: env maps variable names to credential_ids, stdin sends one credential's value to standard input. You never see the values; they appear as [vault:<credential_id>] in the returned exit_code, stdout and stderr. Entries must allow env (see chariox.vault.capture_command).".into(),
        input_schema: serde_json::json!({"type":"object","required":["argv","origin"],"properties":{
            "origin":{"type":"string","description":"Exact service origin this command uses, such as https://api.example.com"},
            "argv":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":64},
            "cwd":{"type":"string","description":"Directory inside your workspace, relative to it"},
            "env":{"type":"object","additionalProperties":{"type":"string"},"maxProperties":MAX_VARIABLES,
                "description":"Environment variable name -> credential_id or unique description"},
            "stdin":{"type":"string","description":"credential_id whose value is written to stdin"},
            "timeout_seconds":{"type":"integer","minimum":1,"maximum":MAX_TIMEOUT_SECONDS,"default":DEFAULT_TIMEOUT_SECONDS}},
            "additionalProperties":false}),
    }
}

impl KernelRuntimeState {
    pub(in crate::runtime::state) async fn resolve_vault_command_spec(
        &self,
        home: Option<&crate::transport::relay_peer::RemoteExtensionInvocationContext>,
        mut spec: VaultCommandSpec,
    ) -> Result<VaultCommandSpec, DaemonError> {
        let names: Vec<String> = spec.env.keys().cloned().collect();
        let mut ids = self
            .resolve_entry_refs(
                home,
                spec.env
                    .values()
                    .map(String::as_str)
                    .chain(spec.stdin.as_deref()),
                None,
            )
            .await?
            .into_iter();
        for name in names {
            spec.env.insert(name, ids.next().unwrap_or_default());
        }
        if spec.stdin.is_some() {
            spec.stdin = ids.next();
        }
        Ok(spec)
    }

    pub(in crate::runtime::state) async fn read_vault_command_injection(
        &self,
        context: &VaultAgentContext,
        spec: &VaultCommandSpec,
        operation: &'static str,
    ) -> Result<VaultCommandInjection, DaemonError> {
        let uses = spec.uses();
        let _unlock = self
            .prepare_workspace_vault_uses(context, &uses, operation)
            .await?;
        self.recheck_vault_command_context(context)?;
        let mut env = Vec::with_capacity(spec.env.len());
        for (name, id) in &spec.env {
            let target = crate::config::VaultUseTarget::CommandEnvironment {
                name: name.clone(),
                origin: spec.origin.clone(),
            };
            env.push((
                name.clone(),
                self.read_workspace_vault_value(context, id, &target)
                    .await?,
            ));
        }
        let stdin = match &spec.stdin {
            Some(id) => {
                let target = crate::config::VaultUseTarget::CommandStdin {
                    origin: spec.origin.clone(),
                };
                Some(
                    self.read_workspace_vault_value(context, id, &target)
                        .await?,
                )
            }
            None => None,
        };
        self.recheck_vault_command_context(context)?;
        let mut masks = spec
            .env
            .values()
            .zip(env.iter().map(|(_, v)| v))
            .chain(spec.stdin.iter().zip(stdin.iter()))
            .map(|(id, value)| (id.clone(), value.clone()))
            .collect::<Vec<_>>();
        // Longest first, so a value containing another is masked whole.
        masks.sort_by_key(|(_, value)| std::cmp::Reverse(value.len()));
        Ok(VaultCommandInjection { env, stdin, masks })
    }

    pub(crate) async fn vault_use_env(
        &self,
        token: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let context = self.vault_leased_context(token).await?;
        self.recheck_vault_command_context(&context)?;
        let args: UseArgs = serde_json::from_value(arguments)
            .map_err(|e| error(format!("invalid Vault use arguments: {e}")))?;
        let spec = VaultCommandSpec {
            origin: args.origin,
            env: args.env,
            stdin: args.stdin,
        }
        .validate()?;
        let spec = self
            .resolve_vault_command_spec(context.home.as_ref(), spec)
            .await?;
        let argv = super::super::agent_process_watch::command_argv(&args.argv, true)?;
        let timeout = command_timeout(args.timeout_seconds)?;
        let cwd =
            super::super::agent_process_watch::workspace_cwd(&context.run, args.cwd.as_deref())?;
        let injection = self
            .read_vault_command_injection(&context, &spec, "vault_use_env")
            .await?;
        let output = run_command(
            self,
            Some(context.clone()),
            super::super::agent_process_watch::KernelCommand {
                launch: super::super::agent_process_watch::KernelLaunch::Isolated,
                argv,
                cwd,
                env: injection.env,
                stdin: injection.stdin,
                timeout,
            },
        )
        .await?;
        use super::super::agent_process_watch::KernelCommandExit;
        let (status, exit_code) = match output.exit {
            KernelCommandExit::Exited(code) => ("exited", Some(code)),
            KernelCommandExit::TimedOut => ("timed_out", None),
            KernelCommandExit::Lost => ("lost", None),
        };
        let (stdout, stdout_cut) = masked(&output.stdout, &injection.masks, output.truncated);
        let (stderr, stderr_cut) = masked(&output.stderr, &injection.masks, output.truncated);
        Ok(RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({"status": status, "exit_code": exit_code,
                "stdout": stdout, "stderr": stderr,
                "truncated": output.truncated || stdout_cut || stderr_cut}),
        })
    }
}

/// An agent's captured values stay in the session that captured them.
pub(super) fn variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= 128
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn variable_names_follow_the_shell_rule() {
        assert!(variable_name("API_KEY") && variable_name("_x1"));
        for refused in ["", "1X", "A-B", "A B", "A=B"] {
            assert!(!variable_name(refused), "{refused}");
        }
    }
}
