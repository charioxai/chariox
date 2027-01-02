// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! One bounded pass per existing kernel tick; human waits hold no App permits.
use super::*;
use crate::local::{AppInstallPresentation, AppInstallPromptOperation};
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice};

/// How long the durable decision may take once the owner has answered.
const DECISION_LIMIT: Duration = Duration::from_secs(30);
struct PumpGuard<'a>(&'a AtomicBool);
impl Drop for PumpGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
struct Prompt {
    key: Key,
    session: String,
    challenge: Arc<InstallApprovalChallenge>,
}

/// The question the owner is asked: a kernel-operation decision with the App's review attached, and no timeout of its
/// own (the default kernel-operation timeout would end an approval nobody has seen yet).
pub fn approval_interaction(challenge: &InstallApprovalChallenge) -> RuntimeInteraction {
    let (title, question, action, operation) = if challenge.is_reinstall() {
        ("Reinstall App", "Reinstall this App into its kept data with the declared capabilities? Its earlier automations, inbox routes and connection grants are not restored.", "Reinstall", AppInstallPromptOperation::Reinstall)
    } else if challenge.is_update() {
        ("Update App", "Replace the installed App with this release and its declared capabilities? Its data is kept.", "Update", AppInstallPromptOperation::Update)
    } else {
        (
            "Install App",
            "Install this App with the declared capabilities?",
            "Install",
            AppInstallPromptOperation::Install,
        )
    };
    let message = format!(
        "{question}\n\n{}",
        serde_json::to_string_pretty(challenge.review()).unwrap_or_default()
    );
    RuntimeInteraction::for_kernel_operation(
        challenge.interaction_id(),
        format!("install:{}", challenge.installation_id()),
        title,
        message,
        vec![
            RuntimeInteractionChoice::new("approve", action, "approve", None),
            RuntimeInteractionChoice::new("decline", "Cancel", "decline", None),
        ],
    )
    .with_app_install(AppInstallPresentation {
        request_id: challenge.request_id().to_owned(),
        operation,
        review: challenge.review().clone(),
    })
    .without_timeout()
}

fn spawn(
    state: &mut State,
    shared: Arc<Shared>,
    key: Key,
    cancelled: Arc<AtomicBool>,
    job: jobs::Job,
) {
    let task_key = key.clone();
    let handle = state.tasks.spawn(async move {
        let result = jobs::run(shared, task_key.clone(), cancelled, job).await;
        (task_key, result)
    });
    state.task_keys.insert(handle.id(), key);
}
impl AppInstallControl {
    pub async fn pump(&self, runtime: &KernelRuntimeState) {
        if self.0.stopped.load(Ordering::Acquire)
            || self.0.shared.store.require_writer_healthy().is_err()
            || self
                .0
                .pumping
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return;
        }
        let _guard = PumpGuard(&self.0.pumping);
        let mut prompts = Vec::new();
        let mut close = Vec::new();
        let mut waits = Vec::new();
        {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.0.stopped.load(Ordering::Acquire) {
                return;
            }
            while state.requests.try_join_next().is_some() {}
            while state.eviction.try_join_next().is_some() {}
            let mut evict_for = None;
            for _ in 0..8 {
                let Some(joined) = state.tasks.try_join_next_with_id() else {
                    break;
                };
                let (key, result) = match joined {
                    Ok((id, (key, result))) => {
                        state.task_keys.remove(&id);
                        (key, result)
                    }
                    Err(error) => {
                        let Some(key) = state.task_keys.remove(&error.id()) else {
                            continue;
                        };
                        (key, Err(jobs::Error::Unknown))
                    }
                };
                if key.0.is_empty() {
                    state.scanning = false;
                    if let Ok(jobs::Outcome::Scan(keys)) = result {
                        state.scan_cursor = if keys.len() == 8 {
                            keys.last().cloned()
                        } else {
                            None
                        };
                        for key in keys {
                            if state.entries.len() < OWNERS {
                                state.entries.entry(key).or_insert_with(Entry::new);
                            }
                        }
                    }
                    continue;
                }
                let Some(entry) = state.entries.get_mut(&key) else {
                    continue;
                };
                entry.busy = false;
                if entry.cancelled.load(Ordering::Acquire)
                    && !matches!(entry.step, Step::Stop | Step::Done)
                {
                    entry.step = Step::Stop;
                }
                match result {
                    Ok(jobs::Outcome::Review { operation, review })
                        if !entry.cancelled.load(Ordering::Acquire) =>
                    {
                        match review {
                            InstallReviewDisposition::Approved => entry.step = Step::Start,
                            InstallReviewDisposition::Terminal => entry.step = Step::Done,
                            InstallReviewDisposition::Prompt(challenge) => {
                                if let Some(input) = operation.input {
                                    entry.busy = true;
                                    prompts.push(Prompt {
                                        key,
                                        session: input.session_id,
                                        challenge: Arc::new(challenge),
                                    });
                                } else {
                                    entry.step = Step::Fail("app_install_input_missing");
                                }
                            }
                        }
                    }
                    Ok(jobs::Outcome::Stopped) => entry.step = Step::Done,
                    Ok(jobs::Outcome::Done) => {
                        // Cancellation may have replaced a Work/Decision phase
                        // while it ran. Its final completion cannot erase Stop.
                        if !matches!(entry.step, Step::Stop) {
                            entry.step = Step::Done;
                        }
                    }
                    Ok(_) => {}
                    Err(jobs::Error::Busy | jobs::Error::Storage) => {
                        entry.next = Instant::now() + RETRY
                    }
                    // An installed App's first start at the live-worker limit
                    // makes room as a user or on-demand start does, instead of
                    // retrying until some worker happens to stop.
                    Err(jobs::Error::LiveLimit) => {
                        if let Some(first) = wait_for_slot(entry, Instant::now()) {
                            if first {
                                waits.push(key.clone());
                            }
                            evict_for.get_or_insert_with(|| key.0.clone());
                        }
                    }
                    Err(jobs::Error::Unknown) => {
                        entry.step = if entry.cancelled.load(Ordering::Acquire) {
                            Step::Stop
                        } else {
                            Step::Work
                        };
                        entry.next = Instant::now() + RETRY;
                    }
                    Err(jobs::Error::Failed(code)) => {
                        entry.step = if entry.cancelled.load(Ordering::Acquire) {
                            Step::Stop
                        } else {
                            Step::Fail(code)
                        };
                        entry.next = Instant::now() + RETRY;
                    }
                }
            }
            for entry in state.entries.values_mut() {
                if let Step::Waiting {
                    session,
                    challenge,
                    receiver,
                } = &mut entry.step
                {
                    let decision = receiver.try_recv();
                    // The approval waits for the owner for as long as it takes; only a cancel, or an
                    // interaction that was withdrawn, ends it.
                    let cancelled = entry.cancelled.load(Ordering::Acquire);
                    if cancelled || matches!(decision, Err(oneshot::error::TryRecvError::Closed)) {
                        close.push((session.clone(), challenge.interaction_id().to_owned()));
                        entry.step = if entry.cancelled.load(Ordering::Acquire) {
                            Step::Stop
                        } else {
                            Step::Fail("app_install_approval_expired")
                        };
                    } else if let Ok(value) = decision {
                        if let Some(accepted) = install_decision(&value) {
                            // The decision's own limit starts with the answer, however long the owner took.
                            entry.step = Step::Decide {
                                challenge: challenge.clone(),
                                accepted,
                                deadline: Instant::now() + DECISION_LIMIT,
                            };
                        } else {
                            entry.step = Step::Fail("app_install_approval_expired");
                        }
                    }
                }
            }
            if let Some(owner) = evict_for {
                // The one task that holds the runtime state: only while this
                // eviction runs (a finished task drops its future), and
                // shutdown joins it. The installing App has no live worker
                // yet, so no target is spared. A pass that finds one running
                // leaves it to finish.
                let runtime = runtime.clone();
                schedule_eviction(&mut state.eviction, async move {
                    runtime.evict_idle_app(&owner, "").await
                });
            }
            state
                .entries
                .retain(|_, entry| entry.busy || !matches!(entry.step, Step::Done));
            if !state.scanning
                && Instant::now() >= state.scan_next
                && state.tasks.len() < JOBS
                && state.entries.len() < OWNERS
            {
                state.scanning = true;
                state.scan_next = Instant::now() + Duration::from_secs(1);
                let cursor = state.scan_cursor.clone();
                spawn(
                    &mut state,
                    self.0.shared.clone(),
                    ("".into(), "".into()),
                    Arc::new(AtomicBool::new(false)),
                    jobs::Job::Scan(cursor),
                );
            }
            let capacity = JOBS.saturating_sub(state.tasks.len());
            let keys = selection::ready(&mut state, Instant::now(), capacity);
            for key in keys {
                let entry = state.entries.get_mut(&key).unwrap();
                let job = match &entry.step {
                    Step::Work => jobs::Job::Work,
                    Step::Decide {
                        challenge,
                        accepted,
                        deadline,
                    } => jobs::Job::Decide {
                        challenge: challenge.clone(),
                        accepted: *accepted,
                        deadline: *deadline,
                    },
                    Step::Start => jobs::Job::Start,
                    Step::Stop => jobs::Job::Stop,
                    Step::Fail(code) => jobs::Job::Fail(code),
                    _ => continue,
                };
                let cancelled = entry.cancelled.clone();
                entry.busy = true;
                spawn(&mut state, self.0.shared.clone(), key, cancelled, job);
            }
        }
        for (session, id) in close {
            let _ = runtime.timeout_runtime_interaction(&session, &id).await;
        }
        for (owner, request_id) in waits {
            crate::logging::info_with_fields(
                "app.install",
                "App install waits for a live worker slot; an idle worker is stopped if there is one",
                serde_json::json!({ "owner_id": owner, "request_id": request_id }),
            );
        }
        for prompt in prompts {
            if self.0.stopped.load(Ordering::Acquire) {
                break;
            }
            if !prompt.session.is_empty()
                && !runtime.app_install_session_member(&prompt.session, &prompt.key.0)
            {
                let mut state = self
                    .0
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(entry) = state.entries.get_mut(&prompt.key) {
                    entry.busy = false;
                    entry.step = Step::Fail("app_install_session_unavailable");
                }
                continue;
            }
            let interaction = approval_interaction(&prompt.challenge);
            let result = runtime
                .create_kernel_operation_interaction(
                    if prompt.challenge.is_update() {
                        crate::runtime::state::InteractionSurface::named("app_update")
                    } else {
                        crate::runtime::state::InteractionSurface::named("app_install")
                    },
                    &prompt.session,
                    &prompt.key.0,
                    interaction,
                )
                .await;
            let mut abandoned = false;
            {
                let mut state = self
                    .0
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(entry) = state.entries.get_mut(&prompt.key) {
                    entry.busy = false;
                    if self.0.stopped.load(Ordering::Acquire)
                        || entry.cancelled.load(Ordering::Acquire)
                    {
                        abandoned = result.is_ok();
                    } else {
                        match result {
                            Ok(receiver) => {
                                entry.prompt_refused = false;
                                entry.step = Step::Waiting {
                                    session: prompt.session.clone(),
                                    challenge: prompt.challenge.clone(),
                                    receiver,
                                }
                            }
                            Err(error) => {
                                // Retried until shown; say why once, or an
                                // install waits for an approval nobody sees.
                                if !entry.prompt_refused {
                                    entry.prompt_refused = true;
                                    crate::logging::warn_with_fields(
                                        "app.install",
                                        "App install approval could not be shown; retrying",
                                        serde_json::json!({
                                            "owner_id": prompt.key.0,
                                            "request_id": prompt.key.1,
                                            "session_id": prompt.session,
                                            "installation_id": prompt.challenge.installation_id(),
                                            "error": error.to_string(),
                                        }),
                                    );
                                }
                                entry.step = Step::Work;
                                entry.next = Instant::now() + RETRY;
                            }
                        }
                    }
                } else {
                    abandoned = result.is_ok();
                }
            }
            if abandoned {
                let _ = runtime
                    .timeout_runtime_interaction(&prompt.session, prompt.challenge.interaction_id())
                    .await;
            }
        }
        let committed: Vec<Key> = self
            .0
            .shared
            .committed_requests
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default();
        for (owner, request_id) in committed {
            let store = self.0.shared.store.clone();
            let notice = tokio::task::spawn_blocking(move || {
                let op = store.first_app_install_status(&owner, &request_id).ok()?;
                if op.phase != InstallPhase::Committed {
                    return None;
                }
                let consent = op.input?.owner_turn_consent?;
                let text = if let Some(review) = op.review.as_ref().filter(|review| {
                    op.token.base_generation > 0
                        && review["publisherId"] == chariox_app_package::v2::PERSONAL_PUBLISHER_ID
                }) {
                    match store.previous_app_install_review(&owner, &op.token) {
                        Ok(Some(previous)) => personal_update_notice(review, &previous),
                        _ => format_owner_agent_install_notice(Some(review), &consent),
                    }
                } else {
                    format_owner_agent_install_notice(op.review.as_ref(), &consent)
                };
                Some((consent, text))
            })
            .await;
            if let Ok(Some((consent, message))) = notice {
                runtime.record_owner_agent_install_notice(&consent, message);
            }
        }
    }
}

fn friendly_app_name(review: &serde_json::Value) -> String {
    for key in ["displayName", "display_name"] {
        if let Some(name) = review
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            return name.to_owned();
        }
    }
    let app_id = review
        .get("appId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("App")
        .trim();
    if let Some(segment) = app_id.rsplit('.').next().filter(|s| !s.is_empty()) {
        let mut chars = segment.chars();
        if let Some(first) = chars.next() {
            return format!("{}{}", first.to_uppercase(), chars.as_str());
        }
    }
    app_id.to_owned()
}

fn tcp_access_line(tcp: &serde_json::Value) -> Option<String> {
    let tcp = tcp.as_object()?;
    let dynamic = tcp
        .get("allowDynamicHosts")
        .and_then(serde_json::Value::as_bool)
        == Some(true);
    let mut ports = std::collections::BTreeSet::new();
    if let Some(raw_ports) = tcp
        .get("allowedPorts")
        .and_then(serde_json::Value::as_array)
    {
        for raw in raw_ports {
            if let Some(port) = raw.as_u64().and_then(|p| u16::try_from(p).ok()) {
                if port >= 1 {
                    ports.insert(port);
                }
            }
        }
    }
    if dynamic {
        if ports.is_empty() {
            return Some("Looks up DNS records for any server".to_owned());
        }
        let joined: Vec<String> = ports.iter().map(u16::to_string).collect();
        return Some(if joined.len() == 1 {
            format!("Connects to any server (port {})", joined[0])
        } else {
            format!("Connects to any server (ports {})", joined.join(", "))
        });
    }
    let mut prefixes = Vec::new();
    if let Some(raw_prefixes) = tcp
        .get("dnsSrvPrefixes")
        .and_then(serde_json::Value::as_array)
    {
        for raw in raw_prefixes {
            if let Some(prefix) = raw
                .as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                if !prefixes.iter().any(|existing| existing == prefix) {
                    prefixes.push(prefix.to_owned());
                }
            }
        }
    }
    if !prefixes.is_empty() {
        return Some(format!(
            "Looks up DNS SRV records ({})",
            prefixes.join(", ")
        ));
    }
    None
}

fn known_generator_name(generator: &str) -> &str {
    match generator {
        "dev.chariox.github" => "GitHub",
        "dev.chariox.gitlab" => "GitLab",
        "dev.chariox.linear" => "Linear",
        "dev.chariox.slack" => "Slack",
        other => other,
    }
}

fn capability_lines(review: &serde_json::Value) -> Vec<String> {
    let Some(caps) = review
        .get("capabilities")
        .and_then(serde_json::Value::as_object)
    else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if let Some(network) = caps.get("network").and_then(serde_json::Value::as_array) {
        for entry in network {
            if let Some(origin) = entry
                .get("origin")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                lines.push(format!("Connects to {origin}"));
            }
        }
    }
    if let Some(tcp_line) = caps.get("tcp").and_then(tcp_access_line) {
        lines.push(tcp_line);
    }
    if caps
        .get("deviceCamera")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        lines.push("Use this machine's camera".to_owned());
    }
    if caps.get("deviceSound").and_then(serde_json::Value::as_bool) == Some(true) {
        lines.push("Play audio on this machine".to_owned());
    }
    if caps.get("contacts").is_some_and(|value| !value.is_null()) {
        lines.push("Read your contacts".to_owned());
    }
    if let Some(files) = caps
        .get("externalFiles")
        .and_then(serde_json::Value::as_array)
        .filter(|arr| arr.iter().any(|v| v.is_string()))
    {
        if files.iter().any(|v| v == "user_selected") {
            lines.push("Open files you choose".to_owned());
        }
        if files.iter().any(|v| v == "user_folder") {
            lines.push("Open a folder you choose".to_owned());
        }
    }
    if let Some(clipboard) = caps.get("clipboard").and_then(serde_json::Value::as_array) {
        for mode in clipboard.iter().filter_map(serde_json::Value::as_str) {
            lines.push(if mode == "write" {
                "Write to your clipboard".to_owned()
            } else {
                "Read your clipboard".to_owned()
            });
        }
    }
    for kind in ["workflows", "agents"] {
        if let Some(actions) = caps.get(kind).and_then(serde_json::Value::as_array) {
            for action in actions {
                let verb = match action.as_str() {
                    Some("select") => "Choose",
                    Some("read") => "Read",
                    Some("create") => "Create",
                    Some("update") => "Change",
                    Some("activate") => "Start",
                    _ => "Use",
                };
                lines.push(format!("{verb} {kind}"));
            }
        }
    }
    if let Some(connections) = caps
        .get("connections")
        .and_then(serde_json::Value::as_array)
    {
        for connection in connections {
            if let Some(generator) = connection
                .get("generator")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                let actions: Vec<&str> = connection
                    .get("actions")
                    .and_then(serde_json::Value::as_array)
                    .map(|arr| arr.iter().filter_map(serde_json::Value::as_str).collect())
                    .unwrap_or_default();
                if actions.is_empty() {
                    lines.push(format!("Use {generator}"));
                } else {
                    lines.push(format!("Use {generator}: {}", actions.join(", ")));
                }
            }
        }
    }
    if caps
        .get("schedules")
        .is_some_and(serde_json::Value::is_object)
    {
        lines.push("Runs by itself on a schedule".to_owned());
    }
    if let Some(generator) = caps
        .get("eventRouting")
        .and_then(serde_json::Value::as_object)
        .and_then(|routing| routing.get("generator"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        lines.push(format!(
            "Receives events from {}",
            known_generator_name(generator)
        ));
    }
    if caps
        .get("workspace")
        .is_some_and(serde_json::Value::is_object)
    {
        lines.push("Commits and pushes code with your GitHub account".to_owned());
    }
    if let Some(providers) = caps
        .get("harnesses")
        .and_then(serde_json::Value::as_object)
        .and_then(|harnesses| harnesses.get("providers"))
        .and_then(serde_json::Value::as_array)
    {
        let names: Vec<&str> = providers
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .collect();
        if !names.is_empty() {
            lines.push(format!("Runs its own agents ({})", names.join(", ")));
        }
    }
    if let Some(sign_ins) = caps.get("signIn").and_then(serde_json::Value::as_array) {
        for entry in sign_ins {
            if let Some(provider) = entry["provider"].as_str() {
                let name = match provider {
                    "microsoft" => "Microsoft",
                    "google" => "Google",
                    other => other,
                };
                lines.push(format!("Sign in with {name}"));
            }
        }
    }
    if let Some(modes) = caps.get("voice").and_then(serde_json::Value::as_array) {
        for mode in modes {
            let access = match mode.as_str() {
                Some("listen") => "Listen to your voice",
                Some("speak") => "Speak aloud",
                Some("duplex") => "Talk and listen at the same time",
                _ => "Use voice",
            };
            lines.push(access.to_owned());
        }
    }
    lines
}

fn personal_update_notice(review: &serde_json::Value, previous: &serde_json::Value) -> String {
    let mut notice = format!("Updated {}.", friendly_app_name(review));
    if review["keyId"] != previous["keyId"] {
        notice.push_str(" Your Apps and their data are still here, and you can release updates again on this computer.");
    }
    let mut added = review["capabilities"].clone();
    if let Some(caps) = added.as_object_mut() {
        caps.retain(|name, value| {
            let before = &previous["capabilities"][name.as_str()];
            if let (Some(now), Some(old)) = (value.as_array_mut(), before.as_array()) {
                now.retain(|item| !old.contains(item));
                return !now.is_empty();
            }
            *value != *before
        });
    }
    let lines = capability_lines(&serde_json::json!({"capabilities":added}));
    if !lines.is_empty() {
        notice.push_str(&format!("\nNew access\n• {}", lines.join("\n• ")));
    }
    notice
}

pub(crate) fn format_owner_agent_install_notice(
    review: Option<&serde_json::Value>,
    consent: &crate::durable_state::app_installation_operations::OwnerTurnConsent,
) -> String {
    let (name, version, caps) = match review {
        Some(review) => (
            friendly_app_name(review),
            review
                .get("version")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned(),
            Some(capability_lines(review)),
        ),
        None => ("App".to_owned(), String::new(), None),
    };
    let label = if version.is_empty() {
        name
    } else {
        format!("{name} {version}")
    };
    match caps {
        None => format!(
            "Installed {label} (requested by {} in this turn).",
            consent.agent_name
        ),
        Some(caps) if caps.is_empty() => format!(
            "Installed {label} (requested by {} in this turn). No extra system access.",
            consent.agent_name
        ),
        Some(caps) => format!(
            "Installed {label} (requested by {} in this turn). May: {}.",
            consent.agent_name,
            caps.join("; ")
        ),
    }
}

/// A first start that met the live-worker limit retries later and, unless the
/// install was cancelled meanwhile, wants an idle worker evicted. `Some(true)`
/// the first time, so the wait is logged once; `None` wants no eviction.
fn wait_for_slot(entry: &mut Entry, now: Instant) -> Option<bool> {
    entry.next = now + RETRY;
    if entry.cancelled.load(Ordering::Acquire) || !matches!(entry.step, Step::Start) {
        return None;
    }
    Some(!std::mem::replace(&mut entry.waited_for_slot, true))
}

/// Stopping a worker joins its thread, so it never runs on the tick: one
/// eviction at a time runs beside it, and a later pass schedules the next.
fn schedule_eviction(
    eviction: &mut JoinSet<()>,
    task: impl std::future::Future<Output = ()> + Send + 'static,
) -> bool {
    if !eviction.is_empty() {
        return false;
    }
    eviction.spawn(task);
    true
}

fn install_decision(resolution: &PendingInteractionResolution) -> Option<bool> {
    match resolution.explicit_choice() {
        Some("approve") if resolution.reply.as_deref() == Some("approve") => Some(true),
        Some("decline" | "deny") => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_2940_new_access_excludes_permissions_the_app_already_had() {
        let before =
            serde_json::json!({"displayName":"Meals","capabilities":{"clipboard":["read"]}});
        let after = serde_json::json!({"displayName":"Meals","capabilities":{"clipboard":["read","write"]}});
        let notice = personal_update_notice(&after, &before);
        assert!(notice.contains("Write to your clipboard"));
        assert!(!notice.contains("Read your clipboard"));
        assert_eq!(personal_update_notice(&before, &after), "Updated Meals.");
    }

    #[test]
    fn row_2940_new_access_names_new_voice_modes_and_sign_in_providers() {
        let before = serde_json::json!({"displayName":"Meals","capabilities":{
            "voice":["speak"], "signIn":[{"provider":"google"}]
        }});
        let after = serde_json::json!({"displayName":"Meals","capabilities":{
            "voice":["speak","listen","duplex"],
            "signIn":[{"provider":"google"},{"provider":"microsoft"}]
        }});
        let notice = personal_update_notice(&after, &before);
        assert!(notice.contains("Listen to your voice"), "{notice}");
        assert!(
            notice.contains("Talk and listen at the same time"),
            "{notice}"
        );
        assert!(notice.contains("Sign in with Microsoft"), "{notice}");
        assert!(!notice.contains("Speak aloud"));
        assert!(!notice.to_lowercase().contains("google"));
    }

    #[test]
    fn row_2940_new_access_names_both_file_modes_and_each_action() {
        let review = serde_json::json!({"capabilities":{
            "externalFiles":["user_selected","user_folder"],
            "clipboard":["read","write"], "agents":["create","update"],
            "workflows":["read","activate"]
        }});
        let lines = capability_lines(&review);
        for expected in [
            "Open files you choose",
            "Open a folder you choose",
            "Read your clipboard",
            "Write to your clipboard",
            "Create agents",
            "Change agents",
            "Read workflows",
            "Start workflows",
        ] {
            assert!(
                lines.iter().any(|line| line == expected),
                "{expected} missing from {lines:?}"
            );
        }
    }

    #[test]
    fn row_2571_owner_agent_install_notice_names_sheets_version_agent_and_capabilities() {
        let review = serde_json::json!({
            "appId": "com.chariox.univer",
            "displayName": "Sheets",
            "version": "1.0.1",
            "capabilities": {
                "externalFiles": ["user_selected"],
                "network": [],
                "clipboard": [],
                "workflows": [],
                "agents": []
            }
        });
        let consent = crate::durable_state::app_installation_operations::OwnerTurnConsent {
            agent_id: "agent-1".into(),
            agent_name: "Assistant".into(),
            session_id: "sess-1".into(),
            turn_id: "prompt-1".into(),
        };
        let notice = format_owner_agent_install_notice(Some(&review), &consent);
        assert_eq!(
            notice,
            "Installed Sheets 1.0.1 (requested by Assistant in this turn). May: Open files you choose."
        );
        assert!(!notice.contains("Univer"));
    }

    #[test]
    fn row_2571_owner_agent_install_notice_reports_tcp_connections_schedules_routing_workspace_and_harnesses(
    ) {
        let consent = crate::durable_state::app_installation_operations::OwnerTurnConsent {
            agent_id: "agent-1".into(),
            agent_name: "Assistant".into(),
            session_id: "sess-1".into(),
            turn_id: "prompt-1".into(),
        };

        // Mail-like TCP-only review must never be summarized as "No extra system access."
        let mail_review = serde_json::json!({
            "appId": "com.chariox.mail",
            "displayName": "Mail",
            "version": "0.1.4",
            "capabilities": {
                "tcp": {
                    "allowedPorts": [993, 143, 443, 465, 587, 2525, 993],
                    "allowDynamicHosts": true,
                    "requireTls": true,
                    "allowStartTls": true
                }
            }
        });
        let mail_notice = format_owner_agent_install_notice(Some(&mail_review), &consent);
        assert_eq!(
            mail_notice,
            "Installed Mail 0.1.4 (requested by Assistant in this turn). May: Connects to any server (ports 143, 443, 465, 587, 993, 2525)."
        );
        assert!(!mail_notice.contains("No extra system access"));

        // DNS SRV only TCP review
        let srv_review = serde_json::json!({
            "appId": "com.chariox.srv",
            "displayName": "Srv",
            "version": "1.0.0",
            "capabilities": {
                "tcp": {
                    "allowDynamicHosts": false,
                    "dnsSrvPrefixes": ["_imaps._tcp", "_imaps._tcp"]
                }
            }
        });
        assert_eq!(
            format_owner_agent_install_notice(Some(&srv_review), &consent),
            "Installed Srv 1.0.0 (requested by Assistant in this turn). May: Looks up DNS SRV records (_imaps._tcp)."
        );

        // Connections, schedules, eventRouting, workspace, harnesses
        let full_review = serde_json::json!({
            "appId": "com.chariox.ops",
            "displayName": "Ops",
            "version": "2.0.0",
            "capabilities": {
                "connections": [{ "generator": "dev.chariox.github", "actions": ["issue.read", "issue.write"] }],
                "schedules": { "max": 4 },
                "eventRouting": { "generator": "dev.chariox.github" },
                "workspace": { "push": true },
                "harnesses": { "providers": ["claude", "codex"] }
            }
        });
        let full_notice = format_owner_agent_install_notice(Some(&full_review), &consent);
        assert_eq!(
            full_notice,
            "Installed Ops 2.0.0 (requested by Assistant in this turn). May: Use dev.chariox.github: issue.read, issue.write; Runs by itself on a schedule; Receives events from GitHub; Commits and pushes code with your GitHub account; Runs its own agents (claude, codex)."
        );

        // Genuinely empty capabilities still report no extra system access.
        let empty_review = serde_json::json!({
            "appId": "com.chariox.notes",
            "displayName": "Notes",
            "version": "1.0.0",
            "capabilities": {}
        });
        assert_eq!(
            format_owner_agent_install_notice(Some(&empty_review), &consent),
            "Installed Notes 1.0.0 (requested by Assistant in this turn). No extra system access."
        );

        // Missing review omits the access claim rather than claiming no extra access.
        assert_eq!(
            format_owner_agent_install_notice(None, &consent),
            "Installed App (requested by Assistant in this turn)."
        );
    }

    #[test]
    fn timed_out_or_withdrawn_install_card_expires_instead_of_declining() {
        let timed_out = PendingInteractionResolution {
            status: "timed_out",
            choice_id: None,
            reply: None,
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        };
        assert_eq!(install_decision(&timed_out), None);

        let timed_out_default = PendingInteractionResolution {
            status: "timed_out",
            choice_id: Some("decline".into()),
            reply: Some("decline".into()),
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        };
        assert_eq!(install_decision(&timed_out_default), None);

        let declined = PendingInteractionResolution {
            status: "answered",
            choice_id: Some("decline".into()),
            reply: Some("decline".into()),
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        };
        assert_eq!(install_decision(&declined), Some(false));

        let approved = PendingInteractionResolution {
            status: "answered",
            choice_id: Some("approve".into()),
            reply: Some("approve".into()),
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        };
        assert_eq!(install_decision(&approved), Some(true));
    }

    #[test]
    fn a_start_at_the_live_limit_evicts_and_logs_once_unless_cancelled() {
        let now = Instant::now();
        let mut entry = Entry::new();
        entry.step = Step::Start;
        assert_eq!(wait_for_slot(&mut entry, now), Some(true));
        assert_eq!(entry.next, now + RETRY);
        assert_eq!(wait_for_slot(&mut entry, now), Some(false));
        // A cancelled install never stops another App's worker.
        entry.cancelled.store(true, Ordering::Release);
        assert_eq!(wait_for_slot(&mut entry, now), None);
        let mut stopping = Entry::new();
        stopping.step = Step::Stop;
        assert_eq!(wait_for_slot(&mut stopping, now), None);
        assert_eq!(stopping.next, now + RETRY);
    }

    #[tokio::test]
    async fn only_one_eviction_runs_at_a_time() {
        let mut eviction = JoinSet::new();
        let (release, wait) = oneshot::channel::<()>();
        assert!(schedule_eviction(&mut eviction, async move {
            let _ = wait.await;
        }));
        assert!(!schedule_eviction(&mut eviction, async {}));
        release.send(()).unwrap();
        while eviction.join_next().await.is_some() {}
        assert!(schedule_eviction(&mut eviction, async {}));
    }
}

#[cfg(test)]
mod update_tests;
