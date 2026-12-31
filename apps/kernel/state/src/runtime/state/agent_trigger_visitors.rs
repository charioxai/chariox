// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08/MP-10/MP-11: what one visitor of an HTTP trigger may read. Every read of the page and of
//! a program's answer goes through here: their own requests and the answers to them, nothing else.
use super::agent_trigger_http::http_error;
use super::*;
use crate::durable_state::agent_lifecycle::ExecutionState;
use crate::durable_state::trigger_visitors::{TriggerVisitor, VisitorRequest};
use crate::history::HistoryEventKind;
use crate::local::{
    AgentTriggerReply, AgentTriggerVisitorAnswer, AgentTriggerVisitorPage, AgentTriggerVisitorTurn,
    AgentTriggerVisitorTurnState, LocalDaemonResponse,
};

/// Requests one page of the conversation lists.
pub const PAGE_REQUESTS: usize = 20;
/// The longest reply a sync response returns; a longer one keeps its end.
pub const SYNC_REPLY_CHARS: usize = 65_536;
/// How long a request may be recorded before its prompt is in the queue.
pub const SUBMISSION_GRACE_MS: u64 = 10_000;
pub const MAX_IMAGE_BYTES: u32 = 8 * 1024 * 1024;

#[derive(Default)]
pub struct RequestAnswer {
    pub answers: Vec<AgentTriggerVisitorAnswer>,
    pub elsewhere: bool,
    /// When the last piece of the text came.
    pub last_at_ms: Option<u64>,
}

/// A task of the visitor read turn by turn: which of their requests each answer follows, up to
/// the first message of somebody else.
pub struct VisitorTask {
    pub answers: std::collections::HashMap<String, RequestAnswer>,
    /// Somebody else's message joined; what the agent wrote after it may answer them.
    pub joined: bool,
}

impl KernelRuntimeOwnedState {
    pub fn http_trigger(
        &self,
        session_id: &str,
        trigger_id: &str,
    ) -> Result<(crate::session::RuntimeSession, crate::session::AgentTrigger), DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let trigger = session
            .agent_triggers()
            .iter()
            .find(|trigger| trigger.id() == trigger_id && trigger.http_options().is_some())
            .cloned()
            .ok_or_else(|| http_error("the HTTP trigger no longer exists"))?;
        Ok((session, trigger))
    }

    pub fn known_trigger_visitor(
        &self,
        session_id: &str,
        trigger_id: &str,
        value: Option<&str>,
    ) -> Result<Option<TriggerVisitor>, DaemonError> {
        match value {
            Some(value) => self
                .durable_state_store
                .trigger_visitor(session_id, trigger_id, value),
            None => Ok(None),
        }
    }

    /// A message the page says was not accepted is no request of the visitor. One the agent did
    /// get stays, whatever failed after that.
    pub fn forget_refused_visitor_request(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) {
        let forgotten = self
            .session_store
            .get_session(session_id)
            .and_then(|session| {
                let (active, queued) = self.prompt_state_owner.state_parts(&session, agent_id);
                if active
                    .iter()
                    .chain(&queued)
                    .any(|prompt| prompt.id() == prompt_id)
                {
                    return Ok(());
                }
                self.durable_state_store
                    .forget_unsent_visitor_request(session_id, prompt_id)
            });
        if let Err(error) = forgotten {
            tracing::warn!(%error, session_id, prompt_id, "a refused visitor request stays listed");
        }
    }

    /// Reads the turns of `task_id`, which began with a request of this visitor.
    pub fn visitor_task(
        &self,
        session_id: &str,
        trigger_id: &str,
        agent_id: &str,
        visitor: &TriggerVisitor,
        task_id: &str,
    ) -> Result<VisitorTask, DaemonError> {
        let store = &self.durable_state_store;
        let task = store.agent_task(task_id)?;
        let only_for_task = |prompt: &str| match &task {
            Some(task) => store.prompt_delivers_only_for_task(prompt, task),
            None => Ok(true),
        };
        let mut read = VisitorTask {
            answers: std::collections::HashMap::new(),
            joined: false,
        };
        let mut request = task_id.to_string();
        let continuations = store.visitor_request_continuations(session_id, task_id)?;
        for turn in std::iter::once(task_id).chain(continuations.iter().map(String::as_str)) {
            if crate::session::is_internal_prompt_turn(None, Some(turn)) {
                continue;
            }
            if turn != task_id && !only_for_task(turn)? {
                read.join(&request);
                return Ok(read);
            }
            let events = self
                .operational_history_store
                .prompt_turn_events(session_id, agent_id, turn)?;
            let mut last_key: Option<Option<String>> = None;
            for event in events {
                // The agent itself hands over every answer to a Chariox prompt. What an import of
                // the provider's transcript adds here is a copy, and may be of somebody else's.
                if event.is_external_provider_observed() {
                    continue;
                }
                if let Some(steered) = event.steering_prompt_id() {
                    last_key = None;
                    if store
                        .visitor_request(session_id, trigger_id, visitor, steered)?
                        .is_some()
                    {
                        request = steered.to_string();
                    } else if !crate::session::is_agent_inbox_prompt_id(steered)
                        || !only_for_task(steered)?
                    {
                        read.join(&request);
                        return Ok(read);
                    }
                    continue;
                }
                if event.kind != HistoryEventKind::ProviderOutput {
                    last_key = None;
                    continue;
                }
                let Some(entry) = event.to_session_history_entry() else {
                    continue;
                };
                let entry = self
                    .room_secret_observations
                    .protect_transcript_entry(entry);
                let answer = read.answers.entry(request.clone()).or_default();
                answer.last_at_ms = Some(entry.timestamp_ms).max(answer.last_at_ms);
                match answer.answers.last_mut() {
                    Some(last) if last_key.as_ref() == Some(&entry.merge_key) => {
                        last.text.push_str(&entry.text);
                    }
                    _ => answer.answers.push(AgentTriggerVisitorAnswer {
                        text: entry.text.clone(),
                        at_ms: entry.timestamp_ms,
                    }),
                }
                last_key = Some(entry.merge_key);
            }
        }
        Ok(read)
    }

    /// Whether a waiting request may join the running turn: from a page only when that whole turn
    /// is the same visitor's, so its answer is theirs alone.
    pub fn visitor_request_may_join_turn(
        &self,
        session_id: &str,
        trigger_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<bool, DaemonError> {
        let store = &self.durable_state_store;
        let Some(sender) = store
            .visitor_sender(session_id, prompt_id)?
            .filter(|sender| sender.from_page)
        else {
            return Ok(true);
        };
        let session = self.session_store.get_session(session_id)?;
        let Some(active) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        else {
            return Ok(true);
        };
        let Some(task_id) = store.visitor_request_of_prompt(
            session_id,
            trigger_id,
            &sender.visitor,
            active.id(),
        )?
        else {
            return Ok(false);
        };
        for steered in store.prompts_steered_into(session_id, &task_id)? {
            if store
                .visitor_request(session_id, trigger_id, &sender.visitor, &steered)?
                .is_none()
            {
                return Ok(false);
            }
        }
        Ok(!self
            .visitor_task(session_id, trigger_id, agent_id, &sender.visitor, &task_id)?
            .joined)
    }

    pub fn visitor_turn(
        &self,
        session: &crate::session::RuntimeSession,
        trigger: &crate::session::AgentTrigger,
        visitor: &TriggerVisitor,
        request: VisitorRequest,
        new_conversation: bool,
    ) -> Result<AgentTriggerVisitorTurn, DaemonError> {
        use AgentTriggerVisitorTurnState as State;
        let store = &self.durable_state_store;
        let session_id = session.id();
        // The agent that got this request; before visitors had their own, the trigger's.
        let agent_id = request.agent_id.as_deref().unwrap_or(trigger.agent_id());
        let agent_id = agent_id.to_string();
        let agent_id = agent_id.as_str();
        let steered_into = store.steered_into_task(session_id, &request.prompt_id)?;
        let task_id = match &steered_into {
            Some(task) => {
                store.visitor_request_of_prompt(session_id, trigger.id(), visitor, task)?
            }
            None => Some(request.prompt_id.clone()),
        };
        let mut turn = AgentTriggerVisitorTurn {
            position: request.position,
            prompt_id: request.prompt_id,
            input: request.input,
            sent_at_ms: request.sent_at_ms,
            state: State::Done,
            finished_at_ms: None,
            answers: Vec::new(),
            answered_elsewhere: false,
            not_confirmed: false,
            images: Vec::new(),
            new_conversation,
        };
        turn.not_confirmed = session.trigger_deliveries().iter().any(|delivery| {
            delivery.prompt_id() == turn.prompt_id
                && delivery.state() == crate::session::TriggerDeliveryState::NotConfirmed
        });
        // Nothing of the other turn is told, not even whether it still runs.
        let Some(task_id) = task_id else {
            turn.answered_elsewhere = true;
            return Ok(turn);
        };
        let (active, queued) = self.prompt_state_owner.state_parts(session, agent_id);
        let task = store
            .agent_task(&task_id)?
            .filter(|task| task.room_id == session_id && task.agent_id == agent_id);
        let is_turn =
            |prompt: &crate::session::PromptQueueItem| prompt.id() == turn.prompt_id.as_str();
        turn.state = if queued.iter().any(is_turn) {
            State::Waiting
        } else {
            match task.as_ref().map(|task| &task.state) {
                Some(ExecutionState::Done) => State::Done,
                Some(ExecutionState::Cancelled) => State::Stopped,
                Some(_) => State::Working,
                None if active.iter().any(is_turn) => State::Working,
                None if crate::session::unix_epoch_ms().saturating_sub(turn.sent_at_ms)
                    < SUBMISSION_GRACE_MS =>
                {
                    State::Waiting
                }
                None => State::Stopped,
            }
        };
        let mut read = self.visitor_task(session_id, trigger.id(), agent_id, visitor, &task_id)?;
        let joined = read.joined;
        let mut last_at_ms = None;
        match read.answers.remove(&turn.prompt_id) {
            Some(answer) => {
                last_at_ms = answer.last_at_ms;
                turn.answered_elsewhere = answer.elsewhere;
                turn.answers = answer.answers;
            }
            // Their request came after somebody else's message in the same turn.
            None => turn.answered_elsewhere = joined && steered_into.is_some(),
        }
        // A turn records no time when it ends, only when it last moved on: mostly its start.
        if matches!(turn.state, State::Done | State::Stopped) {
            turn.finished_at_ms = task.map(|task| task.last_progress_at_ms).max(last_at_ms);
        }
        for answer in &mut turn.answers {
            answer.text = crate::secret_redaction::redact_secrets(&answer.text).into_owned();
        }
        turn.answers.retain(|answer| !answer.text.trim().is_empty());
        let places = self.picture_places(session, agent_id)?;
        for answer in &turn.answers {
            for reference in image_references(&answer.text) {
                if picture_in_places(&reference, &places).is_some()
                    && !turn.images.contains(&reference)
                {
                    turn.images.push(reference);
                }
            }
        }
        Ok(turn)
    }

    /// Where the pictures an answer names may lie: the agent's own place, then the folder it was
    /// shown. An agent its owner deleted has none left.
    pub fn picture_folders(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
    ) -> Result<Vec<String>, DaemonError> {
        Ok(self
            .picture_places(session, agent_id)?
            .into_iter()
            .map(|place| place.host)
            .collect())
    }

    /// Host folders and their visitor-visible mount roots for resolving picture references.
    pub fn picture_places(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
    ) -> Result<Vec<PicturePlace>, DaemonError> {
        let agent = match self.agent_store.get_agent(agent_id) {
            Ok(agent) => agent,
            Err(DaemonError::AgentNotFound { .. }) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let folder = crate::app::chosen_workspace(session.worktree_id(), agent.worktree_id());
        let mut places = Vec::with_capacity(2);
        if agent.answers_visitor() {
            let place = crate::provider::visitor_place::VisitorPlace::of(session.id(), agent_id);
            places.push(PicturePlace {
                host: place.files().display().to_string(),
                mounted_as: Some(crate::provider::visitor_place::FILES_MOUNT),
            });
            places.push(PicturePlace {
                host: folder.display().to_string(),
                mounted_as: Some(crate::provider::visitor_place::SHARED_MOUNT),
            });
        } else {
            places.push(PicturePlace {
                host: folder.display().to_string(),
                mounted_as: None,
            });
        }
        Ok(places)
    }
}

impl VisitorTask {
    pub fn join(&mut self, request: &str) {
        self.joined = true;
        self.answers
            .entry(request.to_string())
            .or_default()
            .elsewhere = true;
    }
}

impl KernelRuntimeState {
    /// The value this visitor keeps: the one they have, or a new one when the kernel does not
    /// know it.
    pub fn open_agent_trigger_visitor(
        &self,
        request: crate::local::OpenAgentTriggerVisitorRequest,
        caller: &str,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let (session_id, trigger_id) = (&request.session_id, &request.trigger_id);
        self.ensure_agent_trigger_access(session_id, trigger_id, caller, "open agent trigger")?;
        self.owned.http_trigger(session_id, trigger_id)?;
        let known =
            self.owned
                .known_trigger_visitor(session_id, trigger_id, request.visitor.as_deref())?;
        let visitor = match (known, request.visitor) {
            (Some(_), Some(value)) => value,
            _ => {
                self.owned
                    .durable_state_store
                    .new_trigger_visitor(session_id, trigger_id)?
                    .0
            }
        };
        Ok(LocalDaemonResponse::AgentTriggerVisitorOpened { visitor })
    }

    pub async fn read_agent_trigger_transcript(
        &self,
        request: crate::local::ReadAgentTriggerTranscriptRequest,
        caller: &str,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let (session_id, trigger_id) = (&request.session_id, &request.trigger_id);
        self.ensure_agent_trigger_access(session_id, trigger_id, caller, "read agent trigger")?;
        self.flush_session_provider_history(session_id).await?;
        let (session, trigger) = self.owned.http_trigger(session_id, trigger_id)?;
        let agent = self.owned.agent_store.get_agent(trigger.agent_id())?;
        let visitor =
            self.owned
                .known_trigger_visitor(session_id, trigger_id, request.visitor.as_deref())?;
        let mut requests = match &visitor {
            Some(visitor) => self.owned.durable_state_store.visitor_requests(
                session_id,
                trigger_id,
                visitor,
                request.before,
                PAGE_REQUESTS + 1,
            )?,
            None => Vec::new(),
        };
        let more = requests.len() > PAGE_REQUESTS;
        // The request before each one tells whether its agent had to start over.
        let new_conversations = (0..requests.len())
            .map(|at| {
                requests
                    .get(at + 1)
                    .is_some_and(|before| before.agent_id != requests[at].agent_id)
            })
            .collect::<Vec<_>>();
        requests.truncate(PAGE_REQUESTS);
        let answered_by = requests
            .first()
            .and_then(|request| request.agent_id.clone())
            .unwrap_or_else(|| trigger.agent_id().to_string());
        let next_before = requests
            .last()
            .filter(|_| more)
            .map(|request| request.position);
        let mut turns = Vec::with_capacity(requests.len());
        if let Some(visitor) = &visitor {
            for (request, new_conversation) in requests.into_iter().zip(new_conversations).rev() {
                turns.push(self.owned.visitor_turn(
                    &session,
                    &trigger,
                    visitor,
                    request,
                    new_conversation,
                )?);
            }
        }
        let crate::session::AgentTriggerSource::Http { ingress_id, .. } = trigger.source() else {
            return Err(http_error("the HTTP trigger no longer exists"));
        };
        Ok(LocalDaemonResponse::AgentTriggerTranscript {
            page: AgentTriggerVisitorPage {
                // For the gateway, which this kernel runs as its owner.
                ingress_id: if self.is_gateway_owner(caller) {
                    ingress_id.clone()
                } else {
                    String::new()
                },
                agent_id: answered_by,
                agent_alias: agent.alias().unwrap_or(agent.id()).into(),
                enabled: trigger.enabled(),
                online: self.trigger_agent_online(session_id, trigger.agent_id()),
                takes_visitors: self.owned.visitors_refused(&agent)?.is_none(),
                turns,
                next_before,
            },
        })
    }

    pub fn trigger_agent_online(&self, session_id: &str, agent_id: &str) -> bool {
        self.owned
            .provider_run_projection
            .get_for_agent(session_id, agent_id)
            .is_some_and(|run| {
                matches!(
                    run.state(),
                    crate::provider::ProviderRunState::Running
                        | crate::provider::ProviderRunState::Parked
                )
            })
    }

    /// The reply to one request, for whoever sent it.
    pub async fn read_agent_trigger_reply(
        &self,
        request: crate::local::ReadAgentTriggerReplyRequest,
        caller: &str,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.ensure_agent_trigger_access(
            &request.session_id,
            &request.trigger_id,
            caller,
            "read agent trigger reply",
        )?;
        self.flush_session_provider_history(&request.session_id)
            .await?;
        let (turn, _) = self.own_visitor_turn(
            &request.session_id,
            &request.trigger_id,
            &request.visitor,
            &request.prompt_id,
        )?;
        use AgentTriggerVisitorTurnState as State;
        let reply = match turn.state {
            State::Waiting | State::Working => AgentTriggerReply::Pending,
            State::Stopped => AgentTriggerReply::Failed {
                message: "The turn was stopped before the agent answered.".into(),
            },
            State::Done => {
                let output = turn
                    .answers
                    .iter()
                    .map(|answer| answer.text.as_str())
                    .collect::<String>();
                let text =
                    super::agent_task_projection::answer_tail(output.trim(), SYNC_REPLY_CHARS);
                if turn.answered_elsewhere {
                    AgentTriggerReply::AnsweredElsewhere { text }
                } else {
                    AgentTriggerReply::Completed { text }
                }
            }
        };
        Ok(LocalDaemonResponse::AgentTriggerReplyRead { reply })
    }

    /// A picture an answer to this visitor names, by its place in that answer's list.
    pub async fn read_agent_trigger_picture(
        &self,
        request: crate::local::ReadAgentTriggerPictureRequest,
        caller: &str,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.ensure_agent_trigger_access(
            &request.session_id,
            &request.trigger_id,
            caller,
            "read agent trigger picture",
        )?;
        let (turn, answered_by) = self.own_visitor_turn(
            &request.session_id,
            &request.trigger_id,
            &request.visitor,
            &request.prompt_id,
        )?;
        let (session, trigger) = self
            .owned
            .http_trigger(&request.session_id, &request.trigger_id)?;
        let places = self.owned.picture_places(
            &session,
            answered_by.as_deref().unwrap_or(trigger.agent_id()),
        )?;
        let (worktree, path) = turn
            .images
            .get(request.image)
            .and_then(|reference| picture_in_places(reference, &places))
            .ok_or_else(|| http_error("no answer to this visitor names this picture"))?;
        let workspace = session.workspace_id().to_string();
        tokio::task::spawn_blocking(move || {
            crate::runtime::workspace_repo_files::get_workspace_file_content(
                &workspace,
                &worktree,
                &path,
                None,
                None,
                Some(MAX_IMAGE_BYTES),
            )
        })
        .await
        .map_err(|error| http_error(error.to_string()))?
    }

    /// The turn, and the agent that got the request.
    pub fn own_visitor_turn(
        &self,
        session_id: &str,
        trigger_id: &str,
        value: &str,
        prompt_id: &str,
    ) -> Result<(AgentTriggerVisitorTurn, Option<String>), DaemonError> {
        let (session, trigger) = self.owned.http_trigger(session_id, trigger_id)?;
        let not_theirs = || http_error("this visitor sent no such request");
        let visitor = self
            .owned
            .known_trigger_visitor(session_id, trigger_id, Some(value))?
            .ok_or_else(not_theirs)?;
        let request = self
            .owned
            .durable_state_store
            .visitor_request(session_id, trigger_id, &visitor, prompt_id)?
            .ok_or_else(not_theirs)?;
        let answered_by = request.agent_id.clone();
        let turn = self
            .owned
            .visitor_turn(&session, &trigger, &visitor, request, false)?;
        Ok((turn, answered_by))
    }
}

/// The pictures a Markdown text names by a path, as the page's renderer reads them.
pub fn image_references(text: &str) -> Vec<String> {
    let mut references = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("![") {
        rest = &rest[start + 2..];
        let line_end = rest.find('\n').unwrap_or(rest.len());
        let Some(target) = label_end(&rest[..line_end])
            .and_then(|end| rest[end + 1..line_end].strip_prefix('('))
            .map(str::trim_start)
        else {
            continue;
        };
        let raw = match target.strip_prefix('<') {
            Some(quoted) => quoted.split('>').next(),
            None => target.split(|c: char| c == ')' || c.is_whitespace()).next(),
        };
        references.extend(raw.and_then(image_reference));
    }
    references
}

/// Where the bracket that closes a picture's label is; brackets inside the label come in pairs.
pub fn label_end(text: &str) -> Option<usize> {
    let (mut depth, mut escaped) = (0_usize, false);
    for (index, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' => depth += 1,
            ']' if depth == 0 => return Some(index),
            ']' => depth -= 1,
            _ => {}
        }
    }
    None
}

pub fn image_reference(raw: &str) -> Option<String> {
    let path = raw
        .get(..7)
        .filter(|scheme| scheme.eq_ignore_ascii_case("file://"))
        .map_or(raw, |_| &raw[7..]);
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let path = percent_decoded(path)?;
    let lower = path.to_ascii_lowercase();
    let is_image = [".png", ".jpg", ".jpeg", ".gif", ".webp"]
        .iter()
        .any(|ending| lower.ends_with(ending));
    (is_image && !path.starts_with("//") && !has_scheme(&path)).then_some(path)
}

pub fn has_scheme(path: &str) -> bool {
    path.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    })
}

pub fn percent_decoded(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        if byte == b'%' {
            let digits = std::str::from_utf8(after.get(..2)?).ok()?;
            if !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
                return None;
            }
            bytes.push(u8::from_str_radix(digits, 16).ok()?);
            rest = &after[2..];
        } else {
            bytes.push(byte);
            rest = after;
        }
    }
    String::from_utf8(bytes).ok()
}

/// One host folder where an answer's pictures may live, and the short mount root a visitor's
/// process sees it at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PicturePlace {
    pub host: String,
    pub mounted_as: Option<&'static str>,
}

/// The folder a picture lies in and its path there.
pub fn picture_in(reference: &str, folders: &[String]) -> Option<(String, String)> {
    let places: Vec<PicturePlace> = folders
        .iter()
        .map(|folder| PicturePlace {
            host: folder.clone(),
            mounted_as: None,
        })
        .collect();
    picture_in_places(reference, &places)
}

/// The folder a picture lies in and its normalized relative path there, resolving visitor-visible
/// mount roots (`/files`, `/shared`) back to this visitor's own host folder only when the
/// canonical file remains inside that folder.
pub fn picture_in_places(reference: &str, places: &[PicturePlace]) -> Option<(String, String)> {
    places.iter().find_map(|place| {
        let path = place
            .mounted_as
            .and_then(|mount| workspace_image_path(reference, mount))
            .or_else(|| workspace_image_path(reference, &place.host))?;
        let root_path = std::path::Path::new(&place.host);
        if place.mounted_as == Some(crate::provider::visitor_place::FILES_MOUNT)
            && std::fs::symlink_metadata(root_path)
                .ok()?
                .file_type()
                .is_symlink()
        {
            return None;
        }
        let root = root_path.canonicalize().ok()?;
        let resolved = root.join(&path).canonicalize().ok()?;
        (resolved.starts_with(&root) && resolved.is_file()).then(|| (place.host.clone(), path))
    })
}

/// A path inside the agent's worktree; an absolute one only when it lies there. Never `..`, empty
/// parts or control characters.
pub fn workspace_image_path(reference: &str, worktree: &str) -> Option<String> {
    let root = worktree.trim_end_matches('/');
    let relative = if reference.starts_with('/') {
        reference.strip_prefix(root)?.strip_prefix('/')?
    } else {
        let mut relative = reference;
        while let Some(rest) = relative.strip_prefix("./") {
            relative = rest;
        }
        relative
    };
    let clean = !relative.is_empty()
        && !relative.chars().any(|c| c.is_control() || c == '\\')
        && relative
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    clean.then(|| relative.to_string())
}
