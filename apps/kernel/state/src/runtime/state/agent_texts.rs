// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1628: whether agents may send texts from this phone. It is the person's switch as for an
//! App's actions (Allow, Ask, Off), kept in the same table and changed by the same request. Texts
//! belong to no App, so the switch stands under an id no installation can have.
use super::KernelRuntimeState;
use crate::durable_state::app_agent_rules::AgentSwitch;
use crate::error::DaemonError;
use crate::messages::{paid, OutboundTarget, StandingSend};
use chariox_app_package::v2::{ActionDoes, ActionLabel, AgentActionGroup};

pub const AGENT_TEXTS_ID: &str = "chariox:texts";
const SEND_TEXTS: &str = "Send texts";

pub fn groups() -> Vec<AgentActionGroup> {
    vec![AgentActionGroup {
        id: "send".into(),
        name: SEND_TEXTS.into(),
        does: ActionDoes::Change,
        labels: [ActionLabel::ReachesPeople].into(),
        per: Vec::new(),
        actions: vec!["send".into()],
    }]
}

/// What the person said about this one text beside the switch.
#[derive(Debug, Clone, Copy, Default)]
pub struct SaidBefore {
    /// `/sudo` for the work the agent is on: their yes to what asks, never to what is off.
    pub sudo: bool,
    /// They chose "Ask before sending" for the incoming text this answers.
    pub ask_me: bool,
    /// Their own rules let agents text this contact.
    pub standing: StandingSend,
    /// The owner started or joined this agent's current turn (`person_asked_in_turn`).
    pub person_asked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Text {
    Send,
    Ask,
}

fn decide(switch: AgentSwitch, said: SaidBefore, paid: bool, locked: bool) -> Option<Text> {
    let sends = match switch {
        AgentSwitch::Off => return None,
        _ if said.sudo => true,
        _ if said.ask_me => false,
        _ if said.standing == StandingSend::ThisContact => true,
        _ if paid => false,
        _ if said.standing == StandingSend::Everyone => true,
        AgentSwitch::Allow => !locked,
        AgentSwitch::Ask => said.person_asked && !locked,
    };
    Some(if sends { Text::Send } else { Text::Ask })
}

fn turned_off() -> DaemonError {
    crate::messages::refuse(
        "TURNED_OFF",
        super::app_agent_rules_runtime::turned_off_text(SEND_TEXTS),
        false,
    )
}

impl KernelRuntimeState {
    fn agent_texts_switch(&self) -> Result<AgentSwitch, DaemonError> {
        let groups = groups();
        self.owned
            .durable_state_store
            .app_agent_rules(&self.kernel_owner_user_id(), AGENT_TEXTS_ID, &groups)
            .map(|rules| rules.switch(&groups[0]))
            .map_err(|_| {
                crate::messages::refuse(
                    "messages_state_error",
                    "What the person allows could not be read; retry.",
                    true,
                )
            })
    }

    /// Off, or not known: agents are not offered to send.
    pub fn agent_texts_are_off(&self) -> bool {
        self.agent_texts_switch()
            .map_or(true, |switch| switch == AgentSwitch::Off)
    }

    pub fn refuse_agent_texts_when_off(&self) -> Result<(), DaemonError> {
        match self.agent_texts_switch()? {
            AgentSwitch::Off => Err(turned_off()),
            _ => Ok(()),
        }
    }

    /// The one door every text of an agent goes through, whichever way it came.
    pub fn agent_text(
        &self,
        target: &OutboundTarget,
        said: SaidBefore,
    ) -> Result<Text, DaemonError> {
        self.agent_text_for_turn(target, said, false)
    }

    /// Same as [`Self::agent_text`], granting unlocked rights when this conversation's speaker
    /// passed the owner-voice check on the locked phone (row 1409).
    pub fn agent_text_for_turn(
        &self,
        target: &OutboundTarget,
        said: SaidBefore,
        unlocked_by_voice: bool,
    ) -> Result<Text, DaemonError> {
        self.agent_text_with_lock(
            target,
            said,
            self.device_services().is_locked() && !unlocked_by_voice,
        )
    }

    pub(super) fn agent_text_with_lock(
        &self,
        target: &OutboundTarget,
        said: SaidBefore,
        locked: bool,
    ) -> Result<Text, DaemonError> {
        decide(
            self.agent_texts_switch()?,
            said,
            paid::costs_extra(&target.peer),
            locked,
        )
        .ok_or_else(turned_off)
    }
}

/// The person's switch, set as `SetAppAgentRule` from their own terminal stores it.
#[cfg(any(test, feature = "test-support"))]
pub fn set_for_test(state: &KernelRuntimeState, value: AgentSwitch) {
    state
        .owned
        .durable_state_store
        .app_agent_rule_command(
            &state.kernel_owner_user_id(),
            AGENT_TEXTS_ID,
            crate::durable_state::app_agent_rules::AgentRuleCommand::SetSwitch {
                group: "send".into(),
                value,
            },
        )
        .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_1628_the_switch_decides_and_what_the_person_said_before_only_answers_ask() {
        let none = SaidBefore::default();
        let sudo = SaidBefore { sudo: true, ..none };
        let contact = SaidBefore {
            standing: StandingSend::ThisContact,
            ..none
        };
        let everyone = SaidBefore {
            standing: StandingSend::Everyone,
            ..none
        };
        let ask_me = SaidBefore {
            ask_me: true,
            ..none
        };
        let person_asked = SaidBefore {
            person_asked: true,
            ..none
        };
        let person_asked_ask_me = SaidBefore {
            person_asked: true,
            ask_me: true,
            ..none
        };
        use AgentSwitch::{Allow, Ask, Off};
        for (switch, said, paid, locked, wanted) in [
            (Ask, none, false, false, Some(Text::Ask)),
            (Ask, sudo, false, false, Some(Text::Send)),
            (Ask, person_asked, false, false, Some(Text::Send)),
            (Ask, person_asked, false, true, Some(Text::Ask)),
            (Ask, person_asked, true, false, Some(Text::Ask)),
            (Ask, person_asked_ask_me, false, false, Some(Text::Ask)),
            (Off, person_asked, false, false, None),
            (Ask, contact, false, true, Some(Text::Send)),
            (Ask, everyone, false, true, Some(Text::Send)),
            // A number the person chose themselves sends, one that wrote to them does not.
            (Ask, contact, true, false, Some(Text::Send)),
            (Ask, everyone, true, false, Some(Text::Ask)),
            (Allow, none, false, false, Some(Text::Send)),
            (Allow, ask_me, false, false, Some(Text::Ask)),
            // Costs extra, or the phone is locked: Allow is not enough.
            (Allow, none, true, false, Some(Text::Ask)),
            (Allow, contact, true, false, Some(Text::Send)),
            (Allow, everyone, true, false, Some(Text::Ask)),
            (Allow, none, false, true, Some(Text::Ask)),
            (Off, none, false, false, None),
            (Off, sudo, false, false, None),
            (Off, contact, false, false, None),
        ] {
            assert_eq!(
                decide(switch, said, paid, locked),
                wanted,
                "{switch:?} {said:?} paid {paid} locked {locked}"
            );
        }
    }

    #[test]
    fn card_276_agent_texts_starts_at_allow() {
        assert_eq!(AgentSwitch::at_first(&groups()[0]), AgentSwitch::Allow);
    }
}
