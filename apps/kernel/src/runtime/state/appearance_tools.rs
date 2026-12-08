//! The appearance tools (agents/l18plan/PLAN.md B.8): the kernel owner's agents read and change this kernel's copy
//! of the person document, written `by` the agent's name. A change reaches this kernel's open clients at once through
//! the `person_doc` resource and the owner's other kernels through the next client linked to both; a preview reaches
//! only this kernel's open clients, as the resource's `preview`, and is never written. There is no approval card: it
//! is design only, and undo and Reset look are one step each.
use super::*;
use crate::appearance::theme_archive::{
    allocate_theme_id, export_theme_archive, parse_and_validate_theme_archive, plan_import_entries,
};
use crate::appearance::{
    check_tokens, plan_reset, plan_set, plan_undo, registry, Base, HeldCopy, LastChange,
    LayoutChange, Preview, Write,
};
use crate::durable_state::person_doc::AgentChange;
use crate::local::PERSON_ASSETS_MAX_TOTAL_BYTES;
use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};
use serde_json::{json, Map, Value};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) const APPEARANCE_SCHEMA: &str = "chariox.appearance_schema";
pub(crate) const APPEARANCE_READ: &str = "chariox.appearance_read";
pub(crate) const APPEARANCE_SET: &str = "chariox.appearance_set";
pub(crate) const APPEARANCE_PREVIEW: &str = "chariox.appearance_preview";
pub(crate) const APPEARANCE_UNDO: &str = "chariox.appearance_undo";
pub(crate) const APPEARANCE_RESET: &str = "chariox.appearance_reset";
pub(crate) const APPEARANCE_EXPORT: &str = "chariox.appearance_export";
pub(crate) const APPEARANCE_IMPORT: &str = "chariox.appearance_import";
const TOOLS: [&str; 8] = [
    APPEARANCE_SCHEMA,
    APPEARANCE_READ,
    APPEARANCE_SET,
    APPEARANCE_PREVIEW,
    APPEARANCE_UNDO,
    APPEARANCE_RESET,
    APPEARANCE_EXPORT,
    APPEARANCE_IMPORT,
];
const MAX_PREVIEW_SECONDS: u64 = 60;
const IMPORT_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
/// The newest entries `chariox.appearance_read` reports with who wrote them.
const RECENT_CHANGES: usize = 20;
const NOT_OWNER: &str = "not_owner";

pub(crate) fn is_appearance_tool(name: &str) -> bool {
    canonical(name).is_some()
}

fn canonical(name: &str) -> Option<&'static str> {
    let name = name.strip_prefix("mcp__chariox__").unwrap_or(name);
    TOOLS
        .into_iter()
        .find(|tool| name == *tool || name == tool.replace('.', "_"))
}

pub(crate) fn appearance_tool_specs() -> Vec<RuntimeToolSpec> {
    let empty = json!({"type":"object","properties":{},"additionalProperties":false});
    let tokens = json!({"type":"object","description":"Token name (as chariox.appearance_schema lists it, e.g. accent, pane-keyword) to a value of its type","additionalProperties":{"type":["string","null"]}});
    vec![
        RuntimeToolSpec {
            name: APPEARANCE_SCHEMA.into(),
            description: "The person's UI tokens: each token's name, layer, service, type, default and what it paints, and the value each type takes. Read it before chariox.appearance_set or _preview.".into(),
            input_schema: empty.clone(),
        },
        RuntimeToolSpec {
            name: APPEARANCE_READ.into(),
            description: "The person's look as this machine holds it: the active theme, the built-in and own themes, the overrides of each theme, the desktop and phone layout sections, a preview being shown, and the latest changes with who made each.".into(),
            input_schema: empty.clone(),
        },
        RuntimeToolSpec {
            name: APPEARANCE_SET.into(),
            description: "Change the person's look on every device: theme makes a built-in or own theme active; tokens override the theme active after that (null clears an override); layout sets fields of the desktop or phone section (null clears one). Values are checked against the token types and nothing is written when one is refused. Undo with chariox.appearance_undo.".into(),
            input_schema: json!({"type":"object","properties":{
                "tokens": tokens,
                "theme":{"type":"string"},
                "layout":{"type":"object","properties":{"desktop":{"type":"object"},"phone":{"type":"object"}},"additionalProperties":false}},
                "additionalProperties":false}),
        },
        RuntimeToolSpec {
            name: APPEARANCE_PREVIEW.into(),
            description: "Show token values over the active theme on the clients open on this machine for up to 60 seconds, then revert; nothing is saved. A new preview replaces the one shown.".into(),
            input_schema: json!({"type":"object","required":["tokens","seconds"],"properties":{
                "tokens":{"type":"object","additionalProperties":{"type":"string"}},
                "seconds":{"type":"integer","minimum":1,"maximum":MAX_PREVIEW_SECONDS}},
                "additionalProperties":false}),
        },
        RuntimeToolSpec {
            name: APPEARANCE_UNDO.into(),
            description: "Undo your last appearance change (set, undo excluded, or reset): each value it replaced is written back, unless someone changed that value since.".into(),
            input_schema: empty,
        },
        RuntimeToolSpec {
            name: APPEARANCE_RESET.into(),
            description: "Reset look: the built-in default theme for light or dark (base; the active theme's when omitted) becomes active and its overrides are cleared. The person's own themes are kept.".into(),
            input_schema: json!({"type":"object","properties":{"base":{"type":"string","enum":["light","dark"]}},"additionalProperties":false}),
        },
        RuntimeToolSpec {
            name: APPEARANCE_EXPORT.into(),
            description: "Export a theme (active when omitted) and its assets to a .chariox-theme zip at path.".into(),
            input_schema: json!({"type":"object","required":["path"],"properties":{"path":{"type":"string"},"theme_id":{"type":"string"}},"additionalProperties":false}),
        },
        RuntimeToolSpec {
            name: APPEARANCE_IMPORT.into(),
            description: "Import a .chariox-theme zip from path or url (copied once) as a new own theme after validating tokens and asset bytes.".into(),
            input_schema: json!({"type":"object","properties":{"path":{"type":"string"},"url":{"type":"string"}},"additionalProperties":false}),
        },
    ]
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SetArgs {
    tokens: Option<Map<String, Value>>,
    theme: Option<String>,
    layout: Option<LayoutChange>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewArgs {
    tokens: Map<String, Value>,
    seconds: u64,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ResetArgs {
    base: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportArgs {
    path: String,
    theme_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportArgs {
    path: Option<String>,
    url: Option<String>,
}

fn refused(code: &str, error: impl Into<String>, problems: Vec<String>) -> RuntimeToolResult {
    RuntimeToolResult {
        ok: false,
        payload: json!({"code": code, "error": error.into(), "problems": problems}),
    }
}

fn arguments<T: serde::de::DeserializeOwned>(
    tool: &str,
    arguments: Value,
) -> Result<T, RuntimeToolResult> {
    serde_json::from_value(arguments).map_err(|error| {
        refused(
            "invalid_arguments",
            format!("{tool}: invalid arguments: {error}"),
            vec![],
        )
    })
}

/// What a change's result says about where it is.
fn saved_on(machine: &str) -> String {
    format!("saved on {machine}; your other machines get it the next time a client connected to them is open")
}

impl KernelRuntimeState {
    /// The calling agent, when it is one of this kernel owner's: only they may read or change the owner's person
    /// document here, as only the owner may sync it (`SyncPersonDoc`).
    fn appearance_agent(
        &self,
        token: &str,
    ) -> Result<
        Result<(crate::agent::AgentInstance, Option<PathBuf>), RuntimeToolResult>,
        DaemonError,
    > {
        let runs = self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(token);
        let [run] = runs.as_slice() else {
            return Ok(Err(refused(
                "no_agent",
                "appearance tools need one authenticated agent run",
                vec![],
            )));
        };
        if run.state() == crate::provider::ProviderRunState::Ended {
            return Ok(Err(refused(
                "no_agent",
                "your provider run has ended",
                vec![],
            )));
        }
        let Some(agent_id) = run.agent_instance_id() else {
            return Ok(Err(refused(
                "no_agent",
                "appearance tools need an agent's own turn",
                vec![],
            )));
        };
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let config = self.owned.config_projection.snapshot();
        if !self
            .owned
            .config_projection
            .is_kernel_owner(&config.daemon_id, agent.owner_user_id())
        {
            return Ok(Err(refused(
                NOT_OWNER,
                "this machine holds only its owner's look; only the owner's agents may read or change it",
                vec![],
            )));
        }
        Ok(Ok((agent, run.working_directory().cloned())))
    }

    /// The tools are listed for the owner's agents only; the dispatch checks again.
    pub(crate) fn appearance_tools_listed(
        &self,
        run: &crate::provider::RuntimeProviderRun,
    ) -> bool {
        let Some(agent) = run
            .agent_instance_id()
            .and_then(|agent_id| self.owned.agent_store.get_agent(agent_id).ok())
        else {
            return false;
        };
        let config = self.owned.config_projection.snapshot();
        self.owned
            .config_projection
            .is_kernel_owner(&config.daemon_id, agent.owner_user_id())
    }

    fn appearance_machine(&self) -> String {
        self.machine_name()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "this machine".to_owned())
    }

    pub(crate) async fn appearance_tool(
        &self,
        token: &str,
        tool: &str,
        args: Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let (agent, working_directory) = match self.appearance_agent(token)? {
            Ok(caller) => caller,
            Err(refusal) => return Ok(refusal),
        };
        let tool = canonical(tool).unwrap_or(tool);
        macro_rules! parsed {
            ($kind:ty) => {
                match arguments::<$kind>(tool, args) {
                    Ok(parsed) => parsed,
                    Err(refusal) => return Ok(refusal),
                }
            };
        }
        match tool {
            APPEARANCE_SCHEMA => {
                parsed!(NoArgs);
                Ok(appearance_schema())
            }
            APPEARANCE_READ => {
                parsed!(NoArgs);
                self.appearance_read(&agent)
            }
            APPEARANCE_SET => {
                let args = parsed!(SetArgs);
                self.appearance_change(&agent, |copy, _| {
                    plan_set(
                        copy,
                        args.theme.as_deref(),
                        args.tokens.as_ref(),
                        args.layout.as_ref(),
                    )
                    .map(|writes| (writes, true, json!({})))
                })
                .await
            }
            APPEARANCE_PREVIEW => {
                let args = parsed!(PreviewArgs);
                Ok(self.appearance_preview(&agent, args))
            }
            APPEARANCE_UNDO => {
                parsed!(NoArgs);
                self.appearance_change(&agent, |copy, last| {
                    let Some(last) = last else {
                        return Err(vec!["you have no appearance change to undo.".into()]);
                    };
                    let (writes, kept) = plan_undo(copy, &last);
                    Ok((writes, false, json!({"kept_newer": kept})))
                })
                .await
            }
            APPEARANCE_RESET => {
                let args = parsed!(ResetArgs);
                let base = match args.base.as_deref().map(|base| (base, Base::of(base))) {
                    None => None,
                    Some((_, Some(base))) => Some(base),
                    Some((base, None)) => {
                        return Ok(refused(
                            "invalid_arguments",
                            format!("base is light or dark, not {base:?}"),
                            vec![],
                        ))
                    }
                };
                self.appearance_change(&agent, |copy, _| {
                    let (base, writes) = plan_reset(copy, base);
                    Ok((writes, true, json!({"base": base.as_str()})))
                })
                .await
            }
            APPEARANCE_EXPORT => {
                let args = parsed!(ExportArgs);
                self.appearance_export(&agent, working_directory.as_deref(), args)
                    .await
            }
            APPEARANCE_IMPORT => {
                let args = parsed!(ImportArgs);
                self.appearance_import(&agent, working_directory.as_deref(), args)
                    .await
            }
            _ => Err(DaemonError::LocalTransport {
                operation: "appearance",
                message: format!("{tool} is not an appearance tool"),
            }),
        }
    }

    fn appearance_read(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let view = self.person_doc_agent_view(agent.id())?;
        let copy = HeldCopy::new(&view.entries);
        let document = copy.document();
        let recent: Vec<Value> = copy
            .entries()
            .iter()
            .rev()
            .take(RECENT_CHANGES)
            .map(|entry| {
                let mut change = json!({"path": entry.path(), "op": entry.op(), "by": entry.by(), "at_ms": entry.stamp().ms});
                if let Some(value) = entry.written() {
                    change["value"] = value.clone();
                }
                change
            })
            .collect();
        let built_in: Vec<Value> = registry()
            .themes
            .iter()
            .map(|theme| json!({"id": theme.id, "name": theme.name, "base": theme.base.as_str()}))
            .collect();
        Ok(RuntimeToolResult {
            ok: true,
            payload: json!({
                "machine": self.appearance_machine(),
                "active": copy.active_theme(),
                "themes": {"built_in": built_in, "own": document.themes},
                "overrides": document.appearance.overrides,
                "layout": document.layout,
                "preview": self.person_doc_preview(),
                "recent_changes": recent,
            }),
        })
    }

    fn appearance_preview(
        &self,
        agent: &crate::agent::AgentInstance,
        args: PreviewArgs,
    ) -> RuntimeToolResult {
        if !(1..=MAX_PREVIEW_SECONDS).contains(&args.seconds) {
            return refused(
                "invalid_arguments",
                format!(
                    "seconds is 1 to {MAX_PREVIEW_SECONDS}, not {}",
                    args.seconds
                ),
                vec![],
            );
        }
        let checked = match check_tokens(&args.tokens, false) {
            Ok(checked) if !checked.is_empty() => checked,
            Ok(_) => {
                return refused(
                    "invalid_arguments",
                    "give at least one token to preview",
                    vec![],
                )
            }
            Err(problems) => {
                return refused(
                    "value_refused",
                    "nothing is shown: fix each problem and preview again",
                    problems,
                )
            }
        };
        let preview = Preview {
            tokens: checked
                .into_iter()
                .filter_map(|(name, value)| Some((name, value.as_str()?.to_owned())))
                .collect(),
            seconds: args.seconds,
            ends_at_ms: crate::session::unix_epoch_ms() + args.seconds * 1000,
            by: agent_name(agent),
        };
        self.show_person_doc_preview(preview.clone());
        let machine = self.appearance_machine();
        RuntimeToolResult {
            ok: true,
            payload: json!({
                "preview": preview,
                "note": format!("shown for {} s on the clients open on {machine}, then reverted; nothing was saved. Keep it with chariox.appearance_set.", args.seconds),
            }),
        }
    }

    /// One change by `agent`: `plan` reads this kernel's copy and its last change and gives the writes, whether they
    /// become its last change (an undo drops the record instead) and what the result adds. Values already held are
    /// not written.
    async fn appearance_change(
        &self,
        agent: &crate::agent::AgentInstance,
        plan: impl FnOnce(
            &HeldCopy,
            Option<LastChange>,
        ) -> Result<(Vec<Write>, bool, Value), Vec<String>>,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let _writing = self.person_doc_agent_write().await;
        let view = self.person_doc_agent_view(agent.id())?;
        let copy = HeldCopy::new(&view.entries);
        let last = match view.last_change.as_deref().map(serde_json::from_str::<LastChange>) {
            None => None,
            Some(Ok(last)) => Some(last),
            Some(Err(error)) => {
                return Err(DaemonError::LocalTransport {
                    operation: "appearance.undo",
                    message: format!("this agent's last appearance change is not readable ({error}); repair kernel durable state"),
                })
            }
        };
        let (writes, keep, extra) = match plan(&copy, last) {
            Ok(planned) => planned,
            Err(problems) => {
                return Ok(refused(
                    "refused",
                    "nothing was written: fix each problem and try again",
                    problems,
                ))
            }
        };
        let changes = copy.changes(writes);
        let entries = copy
            .entries_for(
                &changes,
                &view.replica,
                crate::session::unix_epoch_ms(),
                &agent_name(agent),
            )
            .map_err(|message| DaemonError::LocalTransport {
                operation: "appearance.write",
                message,
            })?;
        let changed: Vec<Value> = changes
            .iter()
            .map(|change| json!({"path": change.path, "value": change.wrote, "replaced": change.replaced}))
            .collect();
        // An undo forgets the change it undid; a change that changed nothing keeps the last one that did.
        let record = match (keep, changes.is_empty()) {
            (true, true) => None,
            (true, false) => Some(Some(
                serde_json::to_string(&LastChange { writes: changes })
                    .expect("a last change serializes"),
            )),
            (false, _) => Some(None),
        };
        self.merge_person_doc(
            u64::MAX,
            entries,
            record.map(|record| AgentChange {
                agent_id: agent.id().to_owned(),
                record,
            }),
        )?;
        let machine = self.appearance_machine();
        let mut payload = json!({
            "changed": changed,
            "note": if changed.is_empty() { format!("nothing changed on {machine}: it already looks so") } else { saved_on(&machine) },
        });
        if let (Some(payload), Some(extra)) = (payload.as_object_mut(), extra.as_object()) {
            payload.extend(extra.clone());
        }
        Ok(RuntimeToolResult { ok: true, payload })
    }

    async fn appearance_export(
        &self,
        agent: &crate::agent::AgentInstance,
        working_directory: Option<&Path>,
        args: ExportArgs,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let resolved = match resolve_theme_archive_path(&args.path, working_directory) {
            Ok(path) => path,
            Err(message) => return Ok(refused("invalid_arguments", message, vec![])),
        };
        let path = resolved.display().to_string();
        let view = self.person_doc_agent_view(agent.id())?;
        let copy = HeldCopy::new(&view.entries);
        let assets = self.person_assets();
        let theme_id = args.theme_id;
        let dest = resolved;
        let outcome = tokio::task::spawn_blocking(move || {
            let exported = export_theme_archive(&copy, theme_id.as_deref(), &assets)?;
            std::fs::write(&dest, &exported.zip_bytes).map_err(|error| {
                (
                    "write_failed".to_owned(),
                    vec![format!("could not write {}: {error}", dest.display())],
                )
            })?;
            Ok::<_, (String, Vec<String>)>(exported)
        })
        .await
        .map_err(|join| DaemonError::LocalTransport {
            operation: "appearance.export",
            message: format!("appearance export task failed: {join}"),
        })?;
        match outcome {
            Ok(exported) => {
                let machine = self.appearance_machine();
                Ok(RuntimeToolResult {
                    ok: true,
                    payload: json!({
                        "theme_id": exported.theme_id,
                        "path": path,
                        "assets": exported.asset_count,
                        "bytes": exported.zip_bytes.len(),
                        "note": format!(
                            "exported \"{}\" ({} asset(s)) to {} on {machine}",
                            exported.theme_id, exported.asset_count, path
                        ),
                    }),
                })
            }
            Err((code, problems)) => Ok(refused(
                &code,
                "export failed: no .chariox-theme file was written",
                problems,
            )),
        }
    }

    async fn appearance_import(
        &self,
        agent: &crate::agent::AgentInstance,
        working_directory: Option<&Path>,
        args: ImportArgs,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let source = match (
            args.path.filter(|p| !p.trim().is_empty()),
            args.url.filter(|u| !u.trim().is_empty()),
        ) {
            (Some(raw_path), None) => {
                let resolved = match resolve_theme_archive_path(&raw_path, working_directory) {
                    Ok(path) => path,
                    Err(message) => return Ok(refused("invalid_arguments", message, vec![])),
                };
                ImportSource::Path(resolved.to_string_lossy().into_owned())
            }
            (None, Some(url)) => ImportSource::Url(url),
            _ => {
                return Ok(refused(
                    "invalid_arguments",
                    "give either path or url, not both",
                    vec![],
                ))
            }
        };

        let assets = self.person_assets();
        let validated = tokio::task::spawn_blocking(move || {
            let zip_bytes = load_import_bytes(&source)?;
            parse_and_validate_theme_archive(&zip_bytes, &assets)
                .map_err(|problems| ("refused".to_owned(), problems))
        })
        .await
        .map_err(|join| DaemonError::LocalTransport {
            operation: "appearance.import",
            message: format!("appearance import task failed: {join}"),
        })?;

        let validated = match validated {
            Ok(validated) => validated,
            Err((code, problems)) => {
                return Ok(refused(
                    &code,
                    "nothing was imported: fix each problem and try again",
                    problems,
                ))
            }
        };

        let _writing = self.person_doc_agent_write().await;
        let view = self.person_doc_agent_view(agent.id())?;
        let copy = HeldCopy::new(&view.entries);
        let theme_id = allocate_theme_id(&copy, &validated.requested_id);
        let entries = plan_import_entries(
            &copy,
            &theme_id,
            &validated,
            &view.replica,
            crate::session::unix_epoch_ms(),
            &agent_name(agent),
        )
        .map_err(|message| DaemonError::LocalTransport {
            operation: "appearance.import",
            message,
        })?;

        let asset_count = validated.blobs.len();
        let assets = self.person_assets();
        let blobs = validated.blobs;
        let stored = tokio::task::spawn_blocking(move || assets.store_validated_batch(&blobs))
            .await
            .map_err(|join| DaemonError::LocalTransport {
                operation: "appearance.import",
                message: format!("appearance import asset write failed: {join}"),
            })?;
        if let Err(error) = stored {
            return Ok(refused(
                "refused",
                "nothing was imported: asset store rejected the files",
                vec![error.to_string()],
            ));
        }

        self.merge_person_doc(u64::MAX, entries, None)?;
        let machine = self.appearance_machine();
        Ok(RuntimeToolResult {
            ok: true,
            payload: json!({
                "id": theme_id,
                "name": validated.name,
                "base": validated.base,
                "assets": asset_count,
                "note": saved_on(&machine),
            }),
        })
    }
}

fn resolve_theme_archive_path(
    raw: &str,
    working_directory: Option<&Path>,
) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("give a non-empty path for the .chariox-theme file".to_owned());
    }
    if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| {
                "could not expand ~/: HOME is not set; pass an absolute path".to_owned()
            })?;
        let rest = trimmed.get(2..).unwrap_or("");
        return Ok(if rest.is_empty() {
            home
        } else {
            home.join(rest)
        });
    }
    if trimmed.starts_with('~') {
        return Err(format!(
            "tilde expansion only supports ~/..., not {trimmed:?}; pass an absolute path"
        ));
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    match working_directory {
        Some(cwd) if cwd.is_absolute() => Ok(cwd.join(path)),
        _ => Err(
            "relative path requires a workspace working directory; pass an absolute path or ~/"
                .to_owned(),
        ),
    }
}

enum ImportSource {
    Path(String),
    Url(String),
}

fn load_import_bytes(source: &ImportSource) -> Result<Vec<u8>, (String, Vec<String>)> {
    match source {
        ImportSource::Path(path) => {
            let meta = std::fs::metadata(path).map_err(|error| {
                (
                    "read_failed".to_owned(),
                    vec![format!("could not open {path}: {error}")],
                )
            })?;
            if meta.len() > PERSON_ASSETS_MAX_TOTAL_BYTES {
                return Err((
                    "refused".to_owned(),
                    vec![format!(
                        "archive {path} is {} bytes, over the 2 GiB total asset limit.",
                        meta.len()
                    )],
                ));
            }
            std::fs::read(path).map_err(|error| {
                (
                    "read_failed".to_owned(),
                    vec![format!("could not read {path}: {error}")],
                )
            })
        }
        ImportSource::Url(raw_url) => {
            let parsed = url::Url::parse(raw_url).map_err(|error| {
                (
                    "invalid_arguments".to_owned(),
                    vec![format!("invalid theme URL: {error}")],
                )
            })?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err((
                    "invalid_arguments".to_owned(),
                    vec![format!(
                        "theme URL must use http or https, not {}",
                        parsed.scheme()
                    )],
                ));
            }
            let agent = ureq::AgentBuilder::new()
                .timeout(IMPORT_HTTP_TIMEOUT)
                .build();
            let response = agent.get(parsed.as_str()).call().map_err(|error| {
                (
                    "download_failed".to_owned(),
                    vec![format!("could not download theme: {error}")],
                )
            })?;
            let mut bytes = Vec::new();
            response
                .into_reader()
                .take(PERSON_ASSETS_MAX_TOTAL_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|error| {
                    (
                        "download_failed".to_owned(),
                        vec![format!("failed while reading downloaded theme: {error}")],
                    )
                })?;
            if bytes.len() as u64 > PERSON_ASSETS_MAX_TOTAL_BYTES {
                return Err((
                    "refused".to_owned(),
                    vec!["downloaded theme archive exceeds the 2 GiB total asset limit.".into()],
                ));
            }
            Ok(bytes)
        }
    }
}

fn agent_name(agent: &crate::agent::AgentInstance) -> String {
    agent.alias().unwrap_or(agent.agent_ref()).to_owned()
}

fn appearance_schema() -> RuntimeToolResult {
    let registry = registry();
    let tokens: Vec<Value> = registry
        .tokens
        .iter()
        .map(|token| {
            json!({
                "name": token.name,
                "layer": token.layer,
                "service": token.service,
                "type": token.kind.as_str(),
                "default": token.default,
                "description": token.description,
            })
        })
        .collect();
    RuntimeToolResult {
        ok: true,
        payload: json!({
            "tokens": tokens,
            "services": registry.services,
            "types": {
                "colour": "#rgb, #rrggbb(aa), rgb()/hsl()/hwb()/lab()/lch()/oklab()/oklch(), transparent or currentColor; no names, no var()",
                "length": "0 or a number with px, rem, em, %, vh, vw, vmin, vmax, ch, ex or pt",
                "percentage": "a number with %",
                "duration": "a number with ms or s",
                "font": "a comma list of family names, quoted when they have spaces",
                "shadow": "none, or comma-separated shadows of lengths, colours and inset",
                "border": "a width, a style (solid, dashed, ...) and a colour",
            },
            "note": format!(
                "A token's default may read other tokens; a value you set may not. Stacking (layers: {}) is not a token. There is no raw CSS and no url().",
                registry.layers.keys().cloned().collect::<Vec<_>>().join(", ")
            ),
        }),
    }
}
