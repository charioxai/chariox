//! The one door an agent's call of an App's action goes through, whichever way it came: the
//! person's switch and exceptions decide (`runtime::app_agent_decision`), and where they say
//! Ask the person gets one card. Nothing of the App has run before the door opens.

use super::*;
use crate::durable_state::app_agent_rules::{AgentException, AgentRuleCommand, AgentRules};
use crate::runtime::app_agent_decision::{scope_of, Because};
use chariox_app_package::v2::AgentActionGroup;

/// A call that may run.
pub(in crate::runtime::state::tool_dispatch::app) struct Admitted {
    pub(in crate::runtime::state::tool_dispatch::app) input: Value,
    /// The person decided about it, so it has their authority for this one call.
    pub(in crate::runtime::state::tool_dispatch::app) by_person: bool,
}

/// What to do with a call after the person's rules were read.
pub(super) enum Door {
    Open(Admitted),
    Ask {
        group: AgentActionGroup,
        input: Value,
    },
    Off(AgentActionGroup),
}

pub(super) fn turned_off(group: &AgentActionGroup) -> ViewError {
    failure(
        "TURNED_OFF",
        crate::runtime::state::app_agent_rules_runtime::turned_off_text(&group.name),
    )
}

pub(super) fn unanswered(group: &str, minutes: u64) -> ViewError {
    failure(
        "NOT_ANSWERED",
        format!(
            "Nobody answered in {minutes} minutes. Nothing was done. {group} needs the person's yes."
        ),
    )
}

pub(super) fn refused(group: &str) -> ViewError {
    failure(
        "DECLINED",
        format!(
            "The person said no to: {group}. Nothing was done. Do not retry it unless they ask."
        ),
    )
}

fn storage_unavailable() -> ViewError {
    failure(
        "storage_unavailable",
        "What the person allows could not be read; retry",
    )
}

impl KernelRuntimeState {
    pub(super) async fn agent_rules_for(
        &self,
        binding: &AppViewBinding,
        facts: &AppFacts,
    ) -> Result<AgentRules, ViewError> {
        let store = self.owned.durable_state_store.clone();
        let (owner, app) = (binding.owner.clone(), binding.installation.clone());
        let groups = facts.groups.clone();
        tokio::task::spawn_blocking(move || store.app_agent_rules(&owner, &app, &groups))
            .await
            .map_err(|_| storage_unavailable())?
            .map_err(|_| storage_unavailable())
    }

    pub(super) async fn agent_rules(&self, context: &ViewContext) -> Result<AgentRules, ViewError> {
        self.agent_rules_for(&context.binding, &context.facts).await
    }

    async fn agent_rule_command(
        &self,
        binding: &AppViewBinding,
        command: AgentRuleCommand,
    ) -> Result<(), &'static str> {
        let store = self.owned.durable_state_store.clone();
        let (owner, app) = (binding.owner.clone(), binding.installation.clone());
        tokio::task::spawn_blocking(move || store.app_agent_rule_command(&owner, &app, command))
            .await
            .map_err(|_| "STORAGE_UNAVAILABLE")?
    }

    /// The person's rules for this call. An exception is counted where it is used; one the
    /// person ended in the same moment covers nothing any more, so the rules are read again.
    pub(super) async fn door(
        &self,
        binding: &AppViewBinding,
        facts: &AppFacts,
        agent_id: &str,
        name: &str,
        input: Value,
    ) -> Result<Door, ViewError> {
        loop {
            let rules = self.agent_rules_for(binding, facts).await?;
            let by_person = match facts.decide(&rules, agent_id, name, &input) {
                Decision::Off(group) => return Ok(Door::Off(group.clone())),
                Decision::Ask(group) => {
                    return Ok(Door::Ask {
                        group: group.clone(),
                        input,
                    })
                }
                Decision::Run(Because::StartsAllowed) => false,
                Decision::Run(Because::Allowed) => true,
                Decision::Run(Because::Exception(id)) => {
                    let now_ms = crate::session::unix_epoch_ms();
                    let used = AgentRuleCommand::CountUse { id, now_ms };
                    match self.agent_rule_command(binding, used).await {
                        Ok(()) => true,
                        Err("NOT_FOUND") => continue,
                        Err(_) => return Err(storage_unavailable()),
                    }
                }
            };
            return Ok(Door::Open(Admitted { input, by_person }));
        }
    }

    /// `Always for this agent`: later calls about the same thing need no card.
    pub(super) async fn except_agent(
        &self,
        binding: &AppViewBinding,
        group: &AgentActionGroup,
        agent_id: &str,
        input: &Value,
    ) -> Result<(), ViewError> {
        let exception = AgentException {
            id: format!("exception-{:016x}", rand::random::<u64>()),
            group: group.id.clone(),
            agent_id: agent_id.to_owned(),
            scope: scope_of(group, input),
            created_at_ms: crate::session::unix_epoch_ms(),
            uses: 0,
            last_used_ms: None,
        };
        self.agent_rule_command(binding, AgentRuleCommand::AddException(exception))
            .await
            .map_err(|_| storage_unavailable())
    }

    /// Lets the call through, or asks the person first. `input` comes back with the account the
    /// call runs as, when the App named one the agent left out.
    pub(super) async fn admit(
        &self,
        run_id: &str,
        agent: &crate::agent::AgentInstance,
        context: &ViewContext,
        name: &str,
        input: Value,
    ) -> Result<Admitted, ViewError> {
        match self.agent_door(agent, context, name, input).await? {
            Door::Open(admitted) => Ok(admitted),
            Door::Off(group) => Err(turned_off(&group)),
            Door::Ask { group, input } => {
                self.ask_person(run_id, agent, context, &group, name, &input)
                    .await?;
                // The person may have turned it off while the card waited.
                if self.agent_rules(context).await?.switch(&group) == AgentSwitch::Off {
                    return Err(turned_off(&group));
                }
                Ok(Admitted {
                    input,
                    by_person: true,
                })
            }
        }
    }

    /// `admit` for a call by the function's own name, before anything of the App starts for it.
    pub(in crate::runtime::state::tool_dispatch::app) async fn admit_direct_call(
        &self,
        run_id: &str,
        agent: &crate::agent::AgentInstance,
        tool: &RemoteExtensionTool,
        input: Value,
    ) -> Result<Admitted, DaemonError> {
        let told = |error: ViewError| coded((error.code, error.message));
        let (mut context, catalog) = self
            .held_app(agent, &tool.name)
            .await
            .map_err(told)?
            .ok_or_else(unavailable)?;
        context.registered = false;
        let catalog = catalog.app_catalog();
        let name = &catalog
            .tool(&tool.tool_name)
            .ok_or_else(unavailable)?
            .local_name;
        catalog
            .validate_tool_input(&tool.tool_name, &input)
            .map_err(|error| coded(crate::runtime::app_call_errors::input_error(&error)))?;
        self.admit(run_id, agent, &context, name, input)
            .await
            .map_err(told)
    }

    /// `admit` for a call that must not wait on the person: `None` when it would.
    pub(super) async fn admit_unasked(
        &self,
        agent: &crate::agent::AgentInstance,
        context: &ViewContext,
        name: &str,
        input: Value,
    ) -> Result<Option<Admitted>, ViewError> {
        match self.agent_door(agent, context, name, input).await? {
            Door::Open(admitted) => Ok(Some(admitted)),
            Door::Ask { .. } => Ok(None),
            Door::Off(group) => Err(turned_off(&group)),
        }
    }

    async fn agent_door(
        &self,
        agent: &crate::agent::AgentInstance,
        context: &ViewContext,
        name: &str,
        input: Value,
    ) -> Result<Door, ViewError> {
        context.authority.check()?;
        let (binding, facts) = (&context.binding, &context.facts);
        let door = match self.door(binding, facts, agent.id(), name, input).await? {
            Door::Ask { group, input } => {
                // The card and an exception are for the account the call runs as.
                let named = self.name_account(context, &group, input.clone()).await;
                if named == input {
                    Door::Ask { group, input }
                } else {
                    self.door(binding, facts, agent.id(), name, named).await?
                }
            }
            door => door,
        };
        match door {
            // The owner's `/sudo` for this work is their yes to what asks, never to what is off.
            Door::Ask { input, .. }
                if self
                    .sudo_task_authorizes_agent(agent.session_id(), agent.id())
                    .await =>
            {
                Ok(Door::Open(Admitted {
                    input,
                    by_person: true,
                }))
            }
            Door::Off(group) => {
                self.say_it_is_off(agent, facts, &group);
                Ok(Door::Off(group))
            }
            door => Ok(door),
        }
    }

    /// The person sees in the agent's pane that something they turned off was tried.
    fn say_it_is_off(
        &self,
        agent: &crate::agent::AgentInstance,
        facts: &AppFacts,
        group: &AgentActionGroup,
    ) {
        self.owned.record_notice_for_agent(
            agent.session_id(),
            None,
            Some(agent.id()),
            self.owned
                .attachment_store
                .list_session_attachment_ids(agent.session_id()),
            format!("{}: {} is off for agents.", facts.app_name, group.name),
        );
    }

    /// A call that leaves its account out runs as the one its App picks. A group limited per
    /// account needs that name for its card and its exceptions, so the App is asked for it, and
    /// the input then names it. An App that cannot say leaves the input as it was.
    async fn name_account(
        &self,
        context: &ViewContext,
        group: &AgentActionGroup,
        input: Value,
    ) -> Value {
        let Some((field, known)) = unnamed_account(group, &input) else {
            return input;
        };
        // Not `view_call`: the run itself checks the release, and a wrong label only makes the
        // person be asked again, so only the secret scrub applies here.
        let answer = self
            .backend_view_call(context, BackendCall::Invoke(backend::ACCOUNT_TOOL, known))
            .await;
        with_account(input, &field, self.scrub_answer(context, answer))
    }
}

/// The one `per` field a call leaves out, and the values of the others, which the App's
/// `view_account` names the account for (APPS_V2_CONTRACTS section 9).
pub(super) fn unnamed_account(group: &AgentActionGroup, input: &Value) -> Option<(String, Value)> {
    let mut left_out = None;
    let mut known = json!({});
    for field in &group.per {
        match input.get(field).and_then(Value::as_str) {
            Some(value) => known[field] = json!(value),
            None if left_out.is_some() => return None,
            None => left_out = Some(field.clone()),
        }
    }
    left_out.map(|field| (field, known))
}

/// `input` with the account the App named in `answer`; unchanged when it named none.
pub(super) fn with_account(
    mut input: Value,
    field: &str,
    answer: Result<Value, ViewError>,
) -> Value {
    match answer {
        Ok(answer) => match answer["account"].as_str().filter(|label| !label.is_empty()) {
            Some(label) => input[field] = json!(label),
            None => tracing::debug!("the App answered no account for a call"),
        },
        Err(error) => {
            tracing::debug!(message = %error.message, "the App could not say which account runs a call");
        }
    }
    input
}
