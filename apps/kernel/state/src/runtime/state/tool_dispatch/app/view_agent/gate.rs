//! The one door an agent's call of an App's action goes through, whichever way it came: the
//! person's switch and exceptions decide (`runtime::app_agent_decision`), and where they say
//! Ask the person gets one card. Nothing of the App has run before the door opens.

use super::*;
use crate::durable_state::app_agent_rules::{AgentException, AgentRuleCommand, AgentRules};
use crate::runtime::app_agent_decision::{scope_of, Because};
use chariox_app_package::v2::AgentActionGroup;

/// A call that may run.
pub struct Admitted {
    pub input: Value,
    /// The person decided about it, so it has their authority for this one call.
    pub by_person: bool,
}

/// An agent's call as it runs, and what the person decides it about: the same input, with the
/// account the App named where the agent left it out.
#[derive(Clone, Debug)]
pub struct Call {
    pub input: Value,
    pub about: Value,
}

impl From<Value> for Call {
    fn from(input: Value) -> Self {
        let about = input.clone();
        Self { input, about }
    }
}

impl Call {
    /// The call runs with the account in its input too where the action takes the field.
    pub fn with_account(mut self, facts: &AppFacts, name: &str, account: Account) -> Self {
        let (field, label) = account;
        if facts.takes(name, &field) {
            self.input[&field] = json!(label);
        }
        self.about[&field] = json!(label);
        self
    }
}

/// A group's `per` field and the account the App named for it.
pub type Account = (String, String);

/// What to do with a call after the person's rules were read.
pub enum Door {
    Open(Admitted),
    Ask {
        group: AgentActionGroup,
        call: Call,
    },
    Off(AgentActionGroup),
    /// Nobody is asked: it waits until the owner asks for it. The sentence says so.
    OwnerHasToAsk(String),
}

pub fn turned_off(group: &AgentActionGroup) -> ViewError {
    failure(
        "TURNED_OFF",
        crate::runtime::state::app_agent_rules_runtime::turned_off_text(&group.name),
    )
}

pub fn owner_has_to_ask(why: String) -> ViewError {
    failure("OWNER_HAS_TO_ASK", why)
}

pub fn unanswered(group: &str, minutes: u64) -> ViewError {
    failure(
        "NOT_ANSWERED",
        format!(
            "Nobody answered in {minutes} minutes. Nothing was done. {group} needs the person's yes."
        ),
    )
}

pub fn refused(group: &str) -> ViewError {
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
    pub async fn agent_rules_for(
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

    pub async fn agent_rules(&self, context: &ViewContext) -> Result<AgentRules, ViewError> {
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

    /// The person's rules for this call. An exception is counted where it is used; one that the
    /// person ended or turned off in the same moment covers nothing any more, so the rules are read
    /// again.
    ///
    /// `not_the_owners` says why the call is not on the owner's words, if it is not. Such a call
    /// runs only where every agent's runs unasked, and never costs the owner money.
    pub async fn door(
        &self,
        binding: &AppViewBinding,
        facts: &AppFacts,
        agent_id: &str,
        name: &str,
        call: Call,
        not_the_owners: Option<&str>,
    ) -> Result<Door, ViewError> {
        loop {
            let rules = self.agent_rules_for(binding, facts).await?;
            let decision = facts.decide(&rules, agent_id, name, &call.about);
            let only_for_the_owner = match &decision {
                Decision::Off(_) => false,
                Decision::Ask(_) | Decision::Run(Because::Exception(_)) => true,
                Decision::Run(Because::StartsAllowed | Because::Allowed) => {
                    facts.action_facts(name).spends
                }
            };
            if let Some(why) = not_the_owners.filter(|_| only_for_the_owner) {
                return Ok(Door::OwnerHasToAsk(why.to_owned()));
            }
            let by_person = match decision {
                Decision::Off(group) => return Ok(Door::Off(group.clone())),
                Decision::Ask(group) => {
                    return Ok(Door::Ask {
                        group: group.clone(),
                        call,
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
            return Ok(Door::Open(Admitted {
                input: call.input,
                by_person,
            }));
        }
    }

    /// `Always for this agent`: later calls about the same thing need no card. `TURNED_OFF` when the
    /// person turned the group off after their answer.
    pub async fn except_agent(
        &self,
        binding: &AppViewBinding,
        group: &AgentActionGroup,
        agent_id: &str,
        agent_label: Option<String>,
        call: &Call,
    ) -> Result<(), ViewError> {
        let exception = AgentException {
            id: format!("exception-{:016x}", rand::random::<u64>()),
            group: group.id.clone(),
            agent_id: agent_id.to_owned(),
            agent_label,
            scope: scope_of(group, &call.about),
            created_at_ms: crate::session::unix_epoch_ms(),
            uses: 0,
            last_used_ms: None,
        };
        self.agent_rule_command(binding, AgentRuleCommand::AddException(exception))
            .await
            .map_err(|error| match error {
                "TURNED_OFF" => turned_off(group),
                _ => storage_unavailable(),
            })
    }

    /// Lets the call through, or asks the person first. `input` comes back with the account the
    /// call runs as, when the App named one the agent left out.
    pub async fn admit(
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
            Door::OwnerHasToAsk(why) => Err(owner_has_to_ask(why)),
            Door::Ask { group, call } => {
                let always = self
                    .ask_person(run_id, agent, context, &group, name, &call)
                    .await?;
                // The person may have turned it off while the card waited.
                if self.agent_rules(context).await?.switch(&group) == AgentSwitch::Off {
                    return Err(turned_off(&group));
                }
                if always {
                    self.except_agent(&context.binding, &group, agent.id(), None, &call)
                        .await?;
                }
                Ok(Admitted {
                    input: call.input,
                    by_person: true,
                })
            }
        }
    }

    /// `admit` for a call by the function's own name, before anything of the App starts for it.
    pub async fn admit_direct_call(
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
    pub async fn admit_unasked(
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
            Door::OwnerHasToAsk(why) => Err(owner_has_to_ask(why)),
        }
    }

    async fn agent_door(
        &self,
        agent: &crate::agent::AgentInstance,
        context: &ViewContext,
        name: &str,
        input: Value,
    ) -> Result<Door, ViewError> {
        self.hold_app_call_until_unlocked(agent, context, name, &input)
            .await?;
        context.authority.check()?;
        let (binding, facts) = (&context.binding, &context.facts);
        // Read anew for each look at the rules: a guest may have written meanwhile.
        let not_the_owners = || self.why_not_the_owners(&binding.owner, agent.id());
        let why = not_the_owners();
        let door = match self
            .door(
                binding,
                facts,
                agent.id(),
                name,
                input.into(),
                why.as_deref(),
            )
            .await?
        {
            Door::Ask { group, call } => {
                // The card and an exception are for the account the call runs as.
                match self.account_of(context, &group, &call.input).await {
                    Some(account) => {
                        let call = call.with_account(facts, name, account);
                        let why = not_the_owners();
                        self.door(binding, facts, agent.id(), name, call, why.as_deref())
                            .await?
                    }
                    None => Door::Ask { group, call },
                }
            }
            door => door,
        };
        match door {
            // The owner's `/sudo` for this work is their yes to what asks, never to what is off.
            Door::Ask { call, .. }
                if self
                    .sudo_task_authorizes_agent(agent.session_id(), agent.id())
                    .await =>
            {
                Ok(Door::Open(Admitted {
                    input: call.input,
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

    /// Row 1409: a call the owner asked for on the locked phone waits here for the unlock when it
    /// shows private things, reaches people, cannot be undone or names another agent. The person's
    /// rules are read after the wait.
    async fn hold_app_call_until_unlocked(
        &self,
        agent: &crate::agent::AgentInstance,
        context: &ViewContext,
        name: &str,
        input: &Value,
    ) -> Result<(), ViewError> {
        let waits =
            crate::runtime::action_facts::waits_while_locked(&context.facts.action_facts(name));
        if !(waits || self.input_names_an_agent(input)) {
            return Ok(());
        }
        tokio::select! {
            held = self.hold_until_unlocked(agent.session_id(), agent.id()) => held
                .map_err(|error| failure("phone_locked", error.to_string())),
            never = self.keep_bound_view_leased(context) => match never {},
        }
    }

    /// The person sees in the agent's pane that something they turned off was tried.
    fn say_it_is_off(
        &self,
        agent: &crate::agent::AgentInstance,
        facts: &AppFacts,
        group: &AgentActionGroup,
    ) {
        self.owned.record_internal_notice_for_agent(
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
    /// account needs that name for its card and its exceptions, so the App is asked for it.
    async fn account_of(
        &self,
        context: &ViewContext,
        group: &AgentActionGroup,
        input: &Value,
    ) -> Option<Account> {
        let (field, known) = unnamed_account(group, input)?;
        // Not `view_call`: the run itself checks the release, and a wrong label only makes the
        // person be asked again, so only the secret scrub applies here.
        let answer = self
            .backend_view_call(context, BackendCall::Invoke(backend::ACCOUNT_TOOL, known))
            .await;
        named_account(field, self.scrub_answer(context, answer))
    }
}

/// The one `per` field a call leaves out, and the values of the others, which the App's
/// `view_account` names the account for (APPS_V2_CONTRACTS section 9).
pub fn unnamed_account(group: &AgentActionGroup, input: &Value) -> Option<(String, Value)> {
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

/// The account the App named in `answer` for the group's `field`, if it named one.
pub fn named_account(field: String, answer: Result<Value, ViewError>) -> Option<Account> {
    match answer {
        Ok(answer) => match answer["account"].as_str().filter(|label| !label.is_empty()) {
            Some(label) => return Some((field, label.to_owned())),
            None => tracing::debug!("the App answered no account for a call"),
        },
        Err(error) => {
            tracing::debug!(message = %error.message, "the App could not say which account runs a call");
        }
    }
    None
}
