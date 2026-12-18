//! Row 1371: who the phone belongs to, their own numbers, who is on the other side of a call,
//! and a bounded contacts summary for the supervising call agent.
//!
//! Sources are strictly local: the phone's Contacts address book (My Card `is_me` and saved
//! contacts) and the modem's own SIM numbers. Raw phone numbers stay in the kernel and the
//! supervising call agent's prompt; they are never included in the live-voice brief sent to a
//! third-party voice service.

use crate::local::{CallDirection, ContactPhoneLabel, ContactSummary};

use super::agent_call::{DISCLOSURE_INCOMING, DISCLOSURE_OUTGOING};

/// Upper bound on saved contacts included in the supervising call agent's prompt.
pub const MAX_BRIEF_CONTACTS: usize = 50;

/// Who is on the other side of a phone call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum CallParty {
    /// One of the owner's own numbers (My Card phone or SIM own number).
    Owner,
    /// A saved contact in the phone's address book.
    Contact {
        name: String,
        organization: Option<String>,
        phone_label: Option<String>,
    },
    /// Withheld number or not matched in Contacts or own numbers.
    #[default]
    Unknown,
}

/// One saved contact summarized for the supervising call agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallContactSummary {
    pub name: String,
    pub organization: Option<String>,
    pub numbers: Vec<String>,
    pub favorite: bool,
}

/// Resolved person and contacts context for one phone call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallContext {
    /// The person this phone belongs to (from My Card or a contact matching a SIM number).
    pub owner_name: Option<String>,
    /// All known own phone numbers of the owner (SIM own numbers + My Card phones).
    pub owner_numbers: Vec<String>,
    /// Who is on the other side of this call.
    pub party: CallParty,
    /// Bounded contacts directory for the supervising call agent (never sent to live voice).
    pub contacts: Vec<CallContactSummary>,
    /// Total non-owner contacts found in the address book before truncation.
    pub total_contacts: usize,
}

fn phone_label_name(label: ContactPhoneLabel) -> &'static str {
    match label {
        ContactPhoneLabel::Mobile => "mobile",
        ContactPhoneLabel::Home => "home",
        ContactPhoneLabel::Work => "work",
        ContactPhoneLabel::Other => "other",
    }
}

fn trimmed_non_empty(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn push_unique_number(numbers: &mut Vec<String>, candidate: &str) {
    let Some(candidate) = trimmed_non_empty(candidate) else {
        return;
    };
    if !numbers
        .iter()
        .any(|existing| crate::device::same_phone_number(existing, candidate))
    {
        numbers.push(candidate.to_owned());
    }
}

impl CallContext {
    /// Resolves owner identity, own numbers, matched peer, and bounded contacts summary from
    /// the phone's Contacts list and modem SIM numbers.
    pub fn from_contacts(
        contacts: &[ContactSummary],
        modem_own_numbers: &[String],
        peer_number: Option<&str>,
    ) -> Self {
        let owner_contact = contacts.iter().find(|contact| contact.is_me).or_else(|| {
            contacts.iter().find(|contact| {
                contact.phones.iter().any(|phone| {
                    modem_own_numbers
                        .iter()
                        .any(|own| crate::device::same_phone_number(own, &phone.number))
                })
            })
        });

        let owner_name = owner_contact
            .and_then(|contact| trimmed_non_empty(&contact.name))
            .map(str::to_owned);

        let mut owner_numbers = Vec::new();
        for own in modem_own_numbers {
            push_unique_number(&mut owner_numbers, own);
        }
        if let Some(owner) = owner_contact {
            for phone in &owner.phones {
                push_unique_number(&mut owner_numbers, &phone.number);
            }
        }

        let owner_contact_id = owner_contact.map(|contact| contact.id.as_str());
        let peer = peer_number.and_then(trimmed_non_empty);
        let party = match peer {
            Some(peer)
                if owner_numbers
                    .iter()
                    .any(|own| crate::device::same_phone_number(own, peer)) =>
            {
                CallParty::Owner
            }
            Some(peer) => contacts
                .iter()
                .filter(|contact| Some(contact.id.as_str()) != owner_contact_id)
                .find_map(|contact| {
                    let matched = contact
                        .phones
                        .iter()
                        .find(|phone| crate::device::same_phone_number(&phone.number, peer))?;
                    let name = trimmed_non_empty(&contact.name)?.to_owned();
                    let organization = contact
                        .organization
                        .as_deref()
                        .and_then(trimmed_non_empty)
                        .map(str::to_owned);
                    Some(CallParty::Contact {
                        name,
                        organization,
                        phone_label: matched
                            .label
                            .map(|label| phone_label_name(label).to_owned()),
                    })
                })
                .unwrap_or(CallParty::Unknown),
            None => CallParty::Unknown,
        };

        let mut eligible: Vec<CallContactSummary> = contacts
            .iter()
            .filter(|contact| Some(contact.id.as_str()) != owner_contact_id)
            .filter_map(|contact| {
                let name = trimmed_non_empty(&contact.name)?.to_owned();
                let mut numbers = Vec::new();
                for phone in &contact.phones {
                    push_unique_number(&mut numbers, &phone.number);
                }
                if numbers.is_empty() {
                    return None;
                }
                let organization = contact
                    .organization
                    .as_deref()
                    .and_then(trimmed_non_empty)
                    .map(str::to_owned);
                Some(CallContactSummary {
                    name,
                    organization,
                    numbers,
                    favorite: contact.favorite,
                })
            })
            .collect();

        let total_contacts = eligible.len();
        eligible.sort_by(|left, right| {
            right
                .favorite
                .cmp(&left.favorite)
                .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
        });
        eligible.truncate(MAX_BRIEF_CONTACTS);

        Self {
            owner_name,
            owner_numbers,
            party,
            contacts: eligible,
            total_contacts,
        }
    }

    /// Display name for the peer on `CallSnapshot.contact_name`, call cards, and notices.
    pub fn peer_display_name(&self) -> Option<&str> {
        match &self.party {
            CallParty::Owner => self.owner_name.as_deref(),
            CallParty::Contact { name, .. } => Some(name.as_str()),
            CallParty::Unknown => None,
        }
    }

    /// How the assistant refers to the person it works for in briefs and rules.
    pub fn owner_label(&self) -> &str {
        self.owner_name
            .as_deref()
            .unwrap_or("the person you work for")
    }

    /// Opening disclosure spoken first on every agent call. Uses the owner's name when known,
    /// greets the owner directly on their own number, and preserves the existing default
    /// disclosure when no owner name is configured.
    pub fn disclosure(&self, direction: CallDirection) -> String {
        match (&self.owner_name, &self.party) {
            (Some(owner), CallParty::Owner) => {
                format!("Hello {owner}, this is your automated assistant.")
            }
            (None, CallParty::Owner) => "Hello, this is your automated assistant.".to_owned(),
            (Some(owner), _) => match direction {
                CallDirection::Incoming => {
                    format!("Hello, this is {owner}'s automated assistant.")
                }
                CallDirection::Outgoing => {
                    format!("Hello, this is {owner}'s automated assistant calling for {owner}.")
                }
            },
            (None, _) => match direction {
                CallDirection::Incoming => DISCLOSURE_INCOMING.to_owned(),
                CallDirection::Outgoing => DISCLOSURE_OUTGOING.to_owned(),
            },
        }
    }

    /// Context injected into the live voice service's instructions. Never includes raw phone
    /// numbers.
    pub fn live_voice_party_note(&self) -> String {
        let owner = self.owner_label();
        let owner_intro = match &self.owner_name {
            Some(name) => format!("You work for {name}."),
            None => "You work for this phone's owner.".to_owned(),
        };
        let party_note = match &self.party {
            CallParty::Owner => match &self.owner_name {
                Some(name) => format!(
                    "This call is on {name}'s own phone number. Address {name} directly by name \
                     (never refer to {name} in the third person as 'the owner'). If someone else \
                     answers or asks to leave a message or appointment request for {name}, take \
                     the message smoothly without refusing."
                ),
                None => "This call is on the person's own phone number. Address them directly as \
                         'you' (never refer to them in the third person as 'the owner' or treat \
                         them as a stranger). If someone else answers or asks to leave a message \
                         or appointment request, take the message smoothly without refusing."
                    .to_owned(),
            },
            CallParty::Contact {
                name, organization, ..
            } => match organization {
                Some(org) => {
                    format!("The other side is saved in {owner}'s contacts as {name} ({org}).")
                }
                None => format!("The other side is saved in {owner}'s contacts as {name}."),
            },
            CallParty::Unknown => {
                format!("The other side is not in {owner}'s contacts (unknown caller).")
            }
        };
        format!("{owner_intro} {party_note}")
    }

    /// Context block prepended to the supervising call agent's prompt, including owner name,
    /// own phone numbers, matched peer identity, and bounded saved contacts.
    pub fn call_agent_context_block(&self, peer_number: Option<&str>) -> String {
        let mut lines = Vec::new();
        match (&self.owner_name, self.owner_numbers.is_empty()) {
            (Some(name), false) => lines.push(format!(
                "Person you work for: {name}. Own phone numbers: {}.",
                self.owner_numbers.join(", ")
            )),
            (Some(name), true) => lines.push(format!("Person you work for: {name}.")),
            (None, false) => lines.push(format!(
                "Own phone numbers on this phone: {}.",
                self.owner_numbers.join(", ")
            )),
            (None, true) => {}
        }

        let peer_num = peer_number.and_then(trimmed_non_empty);
        match &self.party {
            CallParty::Owner => {
                let num_part = peer_num.map_or_else(String::new, |n| format!(" ({n})"));
                match &self.owner_name {
                    Some(name) => lines.push(format!(
                        "Other side: {name}'s own number{num_part}. Address {name} directly by \
                         name (never in the third person as 'the owner'). If someone else answers \
                         or asks to leave a message or appointment request for {name}, take the \
                         message smoothly without refusing."
                    )),
                    None => lines.push(format!(
                        "Other side: the person's own number{num_part}. Address them directly as \
                         'you' (never in the third person as 'the owner' or as a stranger). If \
                         someone else answers or asks to leave a message or appointment request, \
                         take the message smoothly without refusing."
                    )),
                }
            }
            CallParty::Contact {
                name,
                organization,
                phone_label,
            } => {
                let mut meta = Vec::new();
                if let Some(org) = organization {
                    meta.push(org.as_str());
                }
                if let Some(label) = phone_label {
                    meta.push(label.as_str());
                }
                let detail = if meta.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", meta.join(", "))
                };
                let num_part = peer_num.map_or_else(String::new, |n| format!(" at {n}"));
                lines.push(format!(
                    "Other side: saved contact {name}{detail}{num_part}."
                ));
            }
            CallParty::Unknown => {
                let num_part = peer_num.unwrap_or("number withheld");
                lines.push(format!(
                    "Other side: unknown caller ({num_part}, not in contacts)."
                ));
            }
        }

        if !self.contacts.is_empty() {
            let header = if self.total_contacts > self.contacts.len() {
                format!(
                    "Saved contacts (showing {} of {}):",
                    self.contacts.len(),
                    self.total_contacts
                )
            } else {
                format!("Saved contacts ({}):", self.contacts.len())
            };
            lines.push(header);
            for contact in &self.contacts {
                let org = contact
                    .organization
                    .as_deref()
                    .map_or_else(String::new, |o| format!(" ({o})"));
                lines.push(format!(
                    "- {}{}: {}",
                    contact.name,
                    org,
                    contact.numbers.join(", ")
                ));
            }
        }

        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::ContactPhone;

    fn contact(
        id: &str,
        name: &str,
        phones: &[(&str, ContactPhoneLabel)],
        organization: Option<&str>,
        favorite: bool,
        is_me: bool,
    ) -> ContactSummary {
        ContactSummary {
            id: id.into(),
            name: name.into(),
            phones: phones
                .iter()
                .map(|(number, label)| ContactPhone {
                    number: (*number).into(),
                    label: Some(*label),
                })
                .collect(),
            emails: Vec::new(),
            organization: organization.map(str::to_owned),
            favorite,
            is_me,
            photo_data_url: None,
        }
    }

    #[test]
    fn row_1371_my_card_identifies_owner_iphone_and_never_leaks_numbers_to_live_voice() {
        let contacts = vec![
            contact(
                "me",
                "Miguel",
                &[
                    ("+358 40 111 2222", ContactPhoneLabel::Mobile),
                    ("+358 40 999 8888", ContactPhoneLabel::Work),
                ],
                None,
                false,
                true,
            ),
            contact(
                "doc",
                "Dr. Weber",
                &[("+49 30 5550199", ContactPhoneLabel::Work)],
                Some("Dental Clinic"),
                true,
                false,
            ),
        ];
        let ctx = CallContext::from_contacts(&contacts, &[], Some("+358401112222"));
        assert_eq!(ctx.owner_name.as_deref(), Some("Miguel"));
        assert_eq!(ctx.party, CallParty::Owner);
        assert_eq!(ctx.peer_display_name(), Some("Miguel"));
        assert_eq!(
            ctx.disclosure(CallDirection::Outgoing),
            "Hello Miguel, this is your automated assistant."
        );
        let live_note = ctx.live_voice_party_note();
        assert!(live_note.contains("Miguel"), "{live_note}");
        assert!(live_note.contains("own phone number"), "{live_note}");
        assert!(
            !live_note.contains("358401112222") && !live_note.contains("358 40 111"),
            "live voice must never receive raw phone numbers: {live_note}"
        );
        let agent_block = ctx.call_agent_context_block(Some("+358401112222"));
        assert!(
            agent_block.contains("Person you work for: Miguel"),
            "{agent_block}"
        );
        assert!(agent_block.contains("+358 40 111 2222"), "{agent_block}");
        assert!(
            agent_block.contains("Dr. Weber (Dental Clinic)"),
            "{agent_block}"
        );
    }

    #[test]
    fn row_1371_sim_number_fallback_identifies_owner_when_my_card_unset() {
        let contacts = vec![contact(
            "self-no-flag",
            "Miguel",
            &[
                ("+358401000001", ContactPhoneLabel::Mobile),
                ("+358402000002", ContactPhoneLabel::Home),
            ],
            None,
            false,
            false,
        )];
        let ctx =
            CallContext::from_contacts(&contacts, &["+358401000001".into()], Some("040 200 0002"));
        assert_eq!(ctx.owner_name.as_deref(), Some("Miguel"));
        assert_eq!(ctx.party, CallParty::Owner);
        assert_eq!(ctx.owner_numbers.len(), 2);
    }

    #[test]
    fn row_1371_known_contact_and_unknown_caller_classification() {
        let contacts = vec![
            contact(
                "me",
                "Miguel",
                &[("+358401112222", ContactPhoneLabel::Mobile)],
                None,
                false,
                true,
            ),
            contact(
                "friend",
                "Ana Silva",
                &[("+358 40 333 4444", ContactPhoneLabel::Mobile)],
                Some("Design Co"),
                true,
                false,
            ),
        ];

        let known = CallContext::from_contacts(&contacts, &[], Some("+358403334444"));
        assert_eq!(
            known.party,
            CallParty::Contact {
                name: "Ana Silva".into(),
                organization: Some("Design Co".into()),
                phone_label: Some("mobile".into()),
            }
        );
        assert_eq!(known.peer_display_name(), Some("Ana Silva"));
        assert_eq!(
            known.disclosure(CallDirection::Incoming),
            "Hello, this is Miguel's automated assistant."
        );
        assert!(known
            .live_voice_party_note()
            .contains("Ana Silva (Design Co)"));
        assert!(!known.live_voice_party_note().contains("333"));

        let unknown = CallContext::from_contacts(&contacts, &[], Some("+491709999999"));
        assert_eq!(unknown.party, CallParty::Unknown);
        assert_eq!(unknown.peer_display_name(), None);
        assert!(unknown.live_voice_party_note().contains("unknown caller"));
    }

    #[test]
    fn row_1371_contacts_directory_sorts_favorites_first_and_caps_at_limit() {
        let mut contacts = Vec::new();
        for i in 0..(MAX_BRIEF_CONTACTS + 10) {
            contacts.push(contact(
                &format!("c-{i}"),
                &format!("Contact {i:03}"),
                &[(&format!("+35840000{i:04}"), ContactPhoneLabel::Mobile)],
                None,
                i == MAX_BRIEF_CONTACTS + 5,
                false,
            ));
        }
        let ctx = CallContext::from_contacts(&contacts, &[], None);
        assert_eq!(ctx.total_contacts, MAX_BRIEF_CONTACTS + 10);
        assert_eq!(ctx.contacts.len(), MAX_BRIEF_CONTACTS);
        assert!(ctx.contacts[0].favorite, "favorite contact must sort first");
        let block = ctx.call_agent_context_block(None);
        assert!(
            block.contains(&format!(
                "showing {} of {}",
                MAX_BRIEF_CONTACTS,
                MAX_BRIEF_CONTACTS + 10
            )),
            "{block}"
        );
    }

    #[test]
    fn row_1371_unnamed_owner_self_call_avoids_stranger_disclosure_and_garbled_instructions() {
        let ctx = CallContext::from_contacts(&[], &["+358401000001".into()], Some("+358401000001"));
        assert_eq!(ctx.owner_name, None);
        assert_eq!(ctx.party, CallParty::Owner);
        assert_eq!(
            ctx.disclosure(CallDirection::Outgoing),
            "Hello, this is your automated assistant."
        );
        assert_eq!(
            ctx.disclosure(CallDirection::Incoming),
            "Hello, this is your automated assistant."
        );
        let live_note = ctx.live_voice_party_note();
        assert!(
            live_note.contains("Address them directly as 'you'"),
            "{live_note}"
        );
        assert!(
            !live_note.contains("the person you work for's") && !live_note.contains("by name"),
            "{live_note}"
        );
        assert!(!live_note.contains("1000001"), "{live_note}");

        let agent_block = ctx.call_agent_context_block(Some("+358401000001"));
        assert!(
            agent_block.contains("Address them directly as 'you'"),
            "{agent_block}"
        );
        assert!(
            !agent_block.contains("the person you work for's") && !agent_block.contains("by name"),
            "{agent_block}"
        );
    }

    #[test]
    fn default_context_preserves_existing_disclosure_strings() {
        let ctx = CallContext::default();
        assert_eq!(ctx.disclosure(CallDirection::Incoming), DISCLOSURE_INCOMING);
        assert_eq!(ctx.disclosure(CallDirection::Outgoing), DISCLOSURE_OUTGOING);
    }
}
