//! Row 1371: who the phone belongs to, their own numbers, who is on the other side of a call,
//! and a bounded contacts summary for the supervising call agent.
//!
//! Sources are strictly local: this machine's copy of the person's contacts (My Card `is_me` and saved
//! contacts) and the modem's own SIM numbers. Raw phone numbers stay in the kernel and the
//! supervising call agent's prompt; they are never included in the live-voice brief sent to a
//! third-party voice service.

use crate::local::{CallDirection, ContactPhone, ContactPhoneLabel};
use crate::person_contacts::{Item, Person, ShownContacts};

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

const GENERIC_OWNER_SLUGS: &[&str] = &[
    "account", "acct", "admin", "chariox", "default", "demo", "guest", "local", "mobian", "owner",
    "personal", "phone", "root", "test", "user",
];

fn is_generic_owner_token(token: &str) -> bool {
    GENERIC_OWNER_SLUGS.contains(&token.to_ascii_lowercase().as_str())
}

fn title_case_word(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => {
            let mut out = first.to_uppercase().collect::<String>();
            out.push_str(&chars.as_str().to_lowercase());
            out
        }
        None => String::new(),
    }
}

/// Validates and normalizes an owner display name (from My Card or kernel owner profile)
/// so live voice disclosures speak a clean human name (e.g. `"Miguel"`) and never leak
/// emails, UUIDs, internal IDs, phone numbers, or generic account placeholders.
pub fn sanitize_owner_display_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 60 {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.contains('@')
        || lower.contains("://")
        || lower.starts_with("agent-")
        || lower.starts_with("user_")
        || lower.starts_with("usr_")
        || lower.starts_with("acct_")
        || lower.starts_with("owner_")
        || lower.starts_with("client_")
        || lower.starts_with("kernel_")
        || trimmed.chars().any(|ch| ch.is_ascii_digit())
    {
        return None;
    }
    if !trimmed
        .chars()
        .all(|ch| ch.is_alphabetic() || matches!(ch, ' ' | '-' | '_' | '\'' | '.'))
    {
        return None;
    }

    let is_slug_like = !trimmed.chars().any(char::is_whitespace)
        && !trimmed.chars().any(|ch| ch.is_uppercase())
        && (trimmed.contains('-')
            || trimmed.contains('_')
            || trimmed.chars().all(char::is_alphabetic));

    let words: Vec<String> = if is_slug_like {
        trimmed
            .split(['-', '_'])
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect()
    } else {
        trimmed.split_whitespace().map(str::to_owned).collect()
    };

    if words.is_empty() || words.len() > 4 {
        return None;
    }
    if words
        .iter()
        .any(|word| !word.chars().any(char::is_alphabetic) || is_generic_owner_token(word))
    {
        return None;
    }

    let formatted = if is_slug_like {
        words
            .iter()
            .map(|word| title_case_word(word))
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        words.join(" ")
    };

    (formatted.chars().count() >= 2).then_some(formatted)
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

fn phones(person: &Person) -> impl Iterator<Item = &ContactPhone> {
    person.details.items.iter().filter_map(|item| match item {
        Item::Phone(phone) => Some(phone),
        _ => None,
    })
}

fn organization(person: &Person) -> Option<String> {
    person
        .details
        .organization
        .as_deref()
        .and_then(trimmed_non_empty)
        .map(str::to_owned)
}

impl CallContext {
    /// Resolves owner identity, own numbers, matched peer, and bounded contacts summary from
    /// the person's contacts and modem SIM numbers.
    pub(crate) fn from_contacts(
        contacts: &ShownContacts,
        modem_own_numbers: &[String],
        peer_number: Option<&str>,
    ) -> Self {
        let owner_contact = contacts
            .people()
            .iter()
            .find(|person| person.details.is_me)
            .or_else(|| {
                modem_own_numbers
                    .iter()
                    .find_map(|own| contacts.with_number(own).into_iter().next())
            });

        let owner_name =
            owner_contact.and_then(|contact| sanitize_owner_display_name(&contact.details.name));

        let mut owner_numbers = Vec::new();
        for own in modem_own_numbers {
            push_unique_number(&mut owner_numbers, own);
        }
        if let Some(owner) = owner_contact {
            for phone in phones(owner) {
                push_unique_number(&mut owner_numbers, &phone.number);
            }
        }

        let is_owner = |person: &Person| owner_contact.is_some_and(|owner| owner.ids == person.ids);
        let peer = peer_number.and_then(trimmed_non_empty);
        let party = match peer {
            Some(peer)
                if owner_numbers
                    .iter()
                    .any(|own| crate::device::same_phone_number(own, peer)) =>
            {
                CallParty::Owner
            }
            Some(peer) => {
                let known: Vec<&Person> = contacts
                    .with_number(peer)
                    .into_iter()
                    .filter(|person| !is_owner(person))
                    .filter(|person| trimmed_non_empty(&person.details.name).is_some())
                    .collect();
                match known.as_slice() {
                    [] => CallParty::Unknown,
                    [person] => CallParty::Contact {
                        name: person.details.name.trim().to_owned(),
                        organization: organization(person),
                        phone_label: phones(person)
                            .find(|phone| crate::device::same_phone_number(&phone.number, peer))
                            .and_then(|phone| phone.label)
                            .map(|label| phone_label_name(label).to_owned()),
                    },
                    // People who share the number: every name, so none is taken for another.
                    several => CallParty::Contact {
                        name: several
                            .iter()
                            .map(|person| person.details.name.trim())
                            .collect::<Vec<_>>()
                            .join(" / "),
                        organization: None,
                        phone_label: None,
                    },
                }
            }
            None => CallParty::Unknown,
        };

        let mut eligible: Vec<CallContactSummary> = contacts
            .people()
            .iter()
            .filter(|person| !is_owner(person))
            .filter_map(|person| {
                let name = trimmed_non_empty(&person.details.name)?.to_owned();
                let mut numbers = Vec::new();
                for phone in phones(person) {
                    push_unique_number(&mut numbers, &phone.number);
                }
                (!numbers.is_empty()).then(|| CallContactSummary {
                    name,
                    organization: organization(person),
                    numbers,
                    favorite: person.details.favorite,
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

    /// Fills `owner_name` from a fallback profile display name when Contacts My Card did not
    /// provide one. Invalid values (blank, emails, UUIDs, phone numbers, generic placeholders)
    /// are ignored so callers fall back cleanly to `"the person I work for"`.
    pub fn with_owner_name_fallback(mut self, fallback: Option<&str>) -> Self {
        self.owner_name = self
            .owner_name
            .as_deref()
            .and_then(sanitize_owner_display_name)
            .or_else(|| fallback.and_then(sanitize_owner_display_name));
        self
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
                    format!("Hello, this is an automated assistant calling on behalf of {owner}.")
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
    use crate::local::ContactDetails;

    fn contact<'a>(
        id: &'a str,
        name: &str,
        phones: &[(&str, ContactPhoneLabel)],
        organization: Option<&str>,
        favorite: bool,
        is_me: bool,
    ) -> (&'a str, ContactDetails) {
        let details = ContactDetails {
            name: name.into(),
            phones: phones
                .iter()
                .map(|(number, label)| ContactPhone {
                    number: (*number).into(),
                    label: Some(*label),
                })
                .collect(),
            organization: organization.map(str::to_owned),
            favorite,
            is_me,
            ..ContactDetails::default()
        };
        (id, details)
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
        let ctx = CallContext::from_contacts(
            &ShownContacts::of_test_contacts(contacts.clone()),
            &[],
            Some("+358401112222"),
        );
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
        let ctx = CallContext::from_contacts(
            &ShownContacts::of_test_contacts(contacts.clone()),
            &["+358401000001".into()],
            Some("040 200 0002"),
        );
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

        let known = CallContext::from_contacts(
            &ShownContacts::of_test_contacts(contacts.clone()),
            &[],
            Some("+358403334444"),
        );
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

        let unknown = CallContext::from_contacts(
            &ShownContacts::of_test_contacts(contacts.clone()),
            &[],
            Some("+491709999999"),
        );
        assert_eq!(unknown.party, CallParty::Unknown);
        assert_eq!(unknown.peer_display_name(), None);
        assert!(unknown.live_voice_party_note().contains("unknown caller"));
    }

    #[test]
    fn row_1371_contacts_directory_sorts_favorites_first_and_caps_at_limit() {
        let ids: Vec<String> = (0..MAX_BRIEF_CONTACTS + 10)
            .map(|i| format!("c-{i}"))
            .collect();
        let mut contacts = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            contacts.push(contact(
                id,
                &format!("Contact {i:03}"),
                &[(&format!("+35840000{i:04}"), ContactPhoneLabel::Mobile)],
                None,
                i == MAX_BRIEF_CONTACTS + 5,
                false,
            ));
        }
        let ctx = CallContext::from_contacts(
            &ShownContacts::of_test_contacts(contacts.clone()),
            &[],
            None,
        );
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
        let ctx = CallContext::from_contacts(
            &ShownContacts::default(),
            &["+358401000001".into()],
            Some("+358401000001"),
        );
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

    #[test]
    fn sanitize_owner_display_name_accepts_human_names_and_rejects_ids_emails_and_numbers() {
        assert_eq!(
            sanitize_owner_display_name("  Miguel  ").as_deref(),
            Some("Miguel")
        );
        assert_eq!(
            sanitize_owner_display_name("miguel").as_deref(),
            Some("Miguel")
        );
        assert_eq!(
            sanitize_owner_display_name("miguel-garcia").as_deref(),
            Some("Miguel Garcia")
        );
        assert_eq!(
            sanitize_owner_display_name("María José").as_deref(),
            Some("María José")
        );
        for bad in [
            "",
            "   ",
            "miguel@example.com",
            "550e8400-e29b-41d4-a716-446655440000",
            "+15550199",
            "15550199",
            "agent-795369cf",
            "user_abc",
            "account",
            "acct",
            "personal-owner",
            "mobian",
        ] {
            assert_eq!(
                sanitize_owner_display_name(bad),
                None,
                "unsafe or generic owner name must be rejected: {bad:?}"
            );
        }
    }

    #[test]
    fn owner_profile_fallback_populates_behalf_of_disclosure_when_my_card_unset() {
        let ctx = CallContext::from_contacts(&ShownContacts::default(), &[], Some("+15550199"))
            .with_owner_name_fallback(Some("miguel"));
        assert_eq!(ctx.owner_name.as_deref(), Some("Miguel"));
        assert_eq!(
            ctx.disclosure(CallDirection::Outgoing),
            "Hello, this is an automated assistant calling on behalf of Miguel."
        );

        let fallback_blank =
            CallContext::from_contacts(&ShownContacts::default(), &[], Some("+15550199"))
                .with_owner_name_fallback(Some("   "));
        assert_eq!(fallback_blank.owner_name, None);
        assert_eq!(
            fallback_blank.disclosure(CallDirection::Outgoing),
            DISCLOSURE_OUTGOING
        );
    }

    #[test]
    fn people_who_share_the_callers_number_are_all_named() {
        let home = [("+99 100 20001", ContactPhoneLabel::Home)];
        let contacts = ShownContacts::of_test_contacts(vec![
            contact("b", "Person B", &home, Some("Example Works"), false, false),
            contact("a", "Person A", &home, None, false, false),
        ]);
        let context = CallContext::from_contacts(&contacts, &[], Some("0100 20001"));
        assert_eq!(context.peer_display_name(), Some("Person A / Person B"));
    }
}
