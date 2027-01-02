// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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

/// What the call agent is told instead of a list of contacts, which would be as old as the call it came with.
const CONTACTS_NOTE: &str = "Saved contacts: this text has none, and any list or number from earlier may be old. To call somebody the person names, call chariox.call.place at once with that name or spelled letters as heard; the machine looks it up at that moment. Never look in contacts first, never say somebody is missing without trying, and never ask for a number first: if two fit, ask one short question; if nobody fits, say so and offer to have the name spelled.";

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

/// One number saved in Contacts, as a call by name chooses among them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedNumber {
    pub number: String,
    name: String,
    label: Option<&'static str>,
}

impl NamedNumber {
    /// The contact's name with what tells this number from the others: its label and its last digits. Said back as
    /// the name to call, it finds this number.
    pub fn told_apart(&self) -> String {
        let digits = digits_of(&self.number);
        let last = &digits[digits.len().saturating_sub(4)..];
        match self.label {
            Some(label) => format!("{} ({label}, ending {last})", self.name),
            None => format!("{} (ending {last})", self.name),
        }
    }

    /// The contact's exact saved name (or organization) for calling back unambiguously.
    pub fn exact_name(&self) -> &str {
        &self.name
    }

    /// Whether the person said the whole name, so nobody else can be meant.
    pub fn is_whole_name_in(&self, said: &str) -> bool {
        let said = words(said);
        words(&self.name).iter().all(|word| said.contains(word))
    }
}

fn digits_of(number: &str) -> String {
    number.chars().filter(char::is_ascii_digit).collect()
}

fn words(text: &str) -> Vec<String> {
    chariox_kernel_base::person_contacts::name_match::folded_words(text)
}

pub use crate::device_shared::names::{other_name, other_names_in};

/// What else the person calls this contact: its nicknames and each part of its note, such as "my brother".
fn other_names_of(person: &Person) -> Vec<String> {
    person
        .details
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Alias(alias) => Some(alias.as_str()),
            _ => None,
        })
        .chain(person.details.note.as_deref())
        .flat_map(other_names_in)
        .collect()
}

/// The numbers saved for what the person said: a contact of exactly that name with a number, else every number whose contact has
/// all those words in its name or organization, its label or its last digits. Part of a word never counts, so "Ann"
/// does not call Hannah. A label or digits alone name nobody: they only tell the numbers of a person apart.
fn numbers_named(people: &[Person], said: &str) -> Vec<NamedNumber> {
    let said: Vec<String> = words(said)
        .into_iter()
        .filter(|word| word != "ending")
        .collect();
    if said.is_empty() {
        return Vec::new();
    }
    // One without a number cannot be called, so it must not hide the others.
    let exact = people.iter().any(|person| {
        words(&person.details.name) == said
            && phones(person).any(|phone| !digits_of(&phone.number).is_empty())
    });
    let people_refs: Vec<&Person> = people.iter().collect();
    let mut found = numbers_of(&people_refs, |person, phone| {
        let name = words(&person.details.name);
        if exact && name != said {
            return false;
        }
        let organization = words(person.details.organization.as_deref().unwrap_or_default());
        let label = phone.label.map(phone_label_name);
        let digits = digits_of(&phone.number);
        let names = |word: &String| name.contains(word) || organization.contains(word);
        said.iter().any(names)
            && said.iter().all(|word| {
                names(word)
                    || label == Some(word.as_str())
                    || phone_label_from_word(word).is_some_and(|wanted| label == Some(wanted))
                    || ((3..=4).contains(&word.len())
                        && word.bytes().all(|byte| byte.is_ascii_digit())
                        && digits.ends_with(word.as_str()))
            })
    });
    if found.is_empty() {
        return found;
    }
    // Separate phone label / last-digit qualifiers from spoken name words, preserving any
    // word that appears in the name or organization of a contact already matched in `found`
    // (e.g. "Home Depot") without letting unrelated contacts disable sibling protection.
    let in_found_name = |word: &String| {
        people.iter().any(|p| {
            let matched = found.iter().any(|item| {
                item.exact_name() == p.details.name.as_str()
                    || p.details.organization.as_deref() == Some(item.exact_name())
            });
            matched
                && (words(&p.details.name).contains(word)
                    || words(p.details.organization.as_deref().unwrap_or_default()).contains(word))
        })
    };
    let mut name_words: Vec<String> = Vec::new();
    let mut wanted_label: Option<&'static str> = None;
    let mut wanted_digits: Option<String> = None;
    for word in &said {
        if !in_found_name(word) {
            if let Some(label) = phone_label_from_word(word) {
                wanted_label = Some(label);
                continue;
            }
            if (3..=4).contains(&word.len()) && word.bytes().all(|byte| byte.is_ascii_digit()) {
                wanted_digits = Some(word.clone());
                continue;
            }
        }
        name_words.push(word.clone());
    }
    if name_words.is_empty() {
        return found;
    }
    // Limit (b): a full first and last name that fits one person never asks because of a sibling.
    let exact_full_name_people = people
        .iter()
        .filter(|person| {
            name_words.len() >= 2
                && words(&person.details.name) == name_words
                && phones(person).any(|phone| !digits_of(&phone.number).is_empty())
        })
        .count();
    if exact_full_name_people == 1 {
        return found;
    }
    // Row 2484: when a spoken partial name matched literally, also include contacts whose name
    // truly sounds the same (strict `sound_word` equality) so calls ask one short question
    // instead of acting on the wrong sibling (e.g. "Klara" with Clara Lind & Klara Lindholm).
    let siblings = numbers_of(&people_refs, |person, phone| {
        let label_ok = wanted_label.is_none_or(|w| phone.label.map(phone_label_name) == Some(w));
        let digits_ok = wanted_digits
            .as_deref()
            .is_none_or(|d| digits_of(&phone.number).ends_with(d));
        label_ok
            && digits_ok
            && chariox_kernel_base::person_contacts::name_match::person_matches_same_sound(
                person,
                &name_words,
                true,
            )
    });
    for sibling in siblings {
        if !found.iter().any(|existing| {
            existing.exact_name() == sibling.exact_name() && existing.number == sibling.number
        }) {
            found.push(sibling);
        }
    }
    found
}

/// The numbers saved under a name, else those of the contacts the person calls so in a nickname or a note, such as
/// "my brother". When the query carries an explicit spelled letter row (`"R I I K K A"`, `"R double I double K A"`),
/// an exact spelled match takes priority over the word before it.
pub fn numbers_called(contacts: &ShownContacts, said: &str) -> Vec<NamedNumber> {
    // Check exact saved full-query names first so contacts with initials ("J. R. R. Tolkien",
    // "A. B. C. Plumbing", "J. WU") remain directly callable and never trap in a spelled-row loop.
    let named = numbers_named(contacts.people(), said);
    if !named.is_empty() {
        return named;
    }
    if let Some(spelled) =
        chariox_kernel_base::person_contacts::name_match::extract_spelled_query(said)
    {
        if !spelled.unfinished {
            let mut wanted_label: Option<&'static str> = None;
            let mut wanted_digits: Option<String> = None;
            for word in &spelled.other_words {
                if let Some(label) = phone_label_from_word(word) {
                    wanted_label = Some(label);
                } else if (3..=4).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_digit())
                {
                    wanted_digits = Some(word.clone());
                }
            }
            let trailing_name_words: Vec<String> = spelled
                .trailing_words
                .iter()
                .filter(|word| {
                    word.as_str() != "ending"
                        && phone_label_from_word(word).is_none()
                        && !((3..=4).contains(&word.len())
                            && word.bytes().all(|b| b.is_ascii_digit()))
                })
                .cloned()
                .collect();
            let exact_people: Vec<&Person> = contacts
                .people()
                .iter()
                .filter(|person| {
                    chariox_kernel_base::person_contacts::name_match::person_spelled_exact(
                        person, &spelled,
                    ) && chariox_kernel_base::person_contacts::name_match::person_matches_trailing_words(
                        person,
                        &trailing_name_words,
                    ) && phones(person).any(|phone| !digits_of(&phone.number).is_empty())
                })
                .collect();
            if !exact_people.is_empty() {
                // Never fall back to another number when the caller asked for a specific label or last digits.
                return numbers_of(&exact_people, |_, phone| {
                    let label_ok =
                        wanted_label.is_none_or(|w| phone.label.map(phone_label_name) == Some(w));
                    let digits_ok = wanted_digits
                        .as_deref()
                        .is_none_or(|d| digits_of(&phone.number).ends_with(d));
                    label_ok && digits_ok
                });
            }
        }
        // Unfinished or non-exact spelled row: never auto-dial from a shorter/misheard match.
        return Vec::new();
    }
    let said = other_name(said);
    if said.is_empty() {
        return Vec::new();
    }
    let nicknamed: Vec<&Person> = contacts
        .people()
        .iter()
        .filter(|person| other_names_of(person).contains(&said))
        .collect();
    numbers_of(&nicknamed, |_, _| true)
}

/// Near contacts by sound and spelling (double letters, accents, phonetic spellings, nicknames and notes),
/// ranked best-first when exact whole-word lookup found nobody. Single unambiguous spoken matches act at
/// once; unfinished/non-exact spelled rows and multiple candidates ask the person.
pub fn near_numbers_called(contacts: &ShownContacts, said: &str) -> Vec<NamedNumber> {
    if let Some(spelled) =
        chariox_kernel_base::person_contacts::name_match::extract_spelled_query(said)
    {
        let mut wanted_label: Option<&'static str> = None;
        let mut wanted_digits: Option<String> = None;
        for word in &spelled.other_words {
            if let Some(label) = phone_label_from_word(word) {
                wanted_label = Some(label);
            } else if (3..=4).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_digit()) {
                wanted_digits = Some(word.clone());
            }
        }
        let trailing_name_words: Vec<String> = spelled
            .trailing_words
            .iter()
            .filter(|word| {
                word.as_str() != "ending"
                    && phone_label_from_word(word).is_none()
                    && !((3..=4).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_digit()))
            })
            .cloned()
            .collect();
        let scored: Vec<_> = contacts
            .people()
            .iter()
            .filter(|person| {
                chariox_kernel_base::person_contacts::name_match::person_matches_trailing_words(
                    person,
                    &trailing_name_words,
                ) && phones(person).any(|phone| !digits_of(&phone.number).is_empty())
            })
            .filter_map(|person| {
                let matched =
                    chariox_kernel_base::person_contacts::name_match::person_spelled_near(
                        person, &spelled,
                    )?;
                Some((matched, person.details.name.to_lowercase(), person))
            })
            .collect();
        let mut best_people =
            chariox_kernel_base::person_contacts::name_match::keep_best_tier(scored, 5);
        if let Some(prefix) =
            chariox_kernel_base::person_contacts::name_match::spelled_prefix_stem(&spelled)
        {
            for person in contacts.people() {
                if chariox_kernel_base::person_contacts::name_match::person_matches_trailing_words(
                    person,
                    &trailing_name_words,
                ) && phones(person).any(|phone| !digits_of(&phone.number).is_empty())
                    && chariox_kernel_base::person_contacts::name_match::person_word_starts_with(
                        person, &prefix,
                    )
                    && !best_people
                        .iter()
                        .any(|existing| existing.ids == person.ids)
                {
                    best_people.push(person);
                }
            }
        }
        if !best_people.is_empty() {
            let mut found = Vec::new();
            for person in best_people {
                found.extend(numbers_of(&[person], |_, phone| {
                    let label_ok =
                        wanted_label.is_none_or(|w| phone.label.map(phone_label_name) == Some(w));
                    let digits_ok = wanted_digits
                        .as_deref()
                        .is_none_or(|d| digits_of(&phone.number).ends_with(d));
                    label_ok && digits_ok
                }));
            }
            return found;
        }
    }
    let extract_words_and_digits = |input: &str| -> (Vec<String>, Option<String>) {
        let mut words_out = Vec::new();
        let mut digits_out = None;
        for word in chariox_kernel_base::person_contacts::name_match::folded_words(input) {
            if word == "ending" {
                continue;
            }
            if (3..=4).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_digit()) {
                digits_out = Some(word);
                continue;
            }
            words_out.push(word);
        }
        (words_out, digits_out)
    };
    let strip_one_word = |words: &[String], target: &str| -> Vec<String> {
        let Some(pos) = words.iter().rposition(|w| w == target) else {
            return words.to_vec();
        };
        words
            .iter()
            .enumerate()
            .filter(|(idx, _)| *idx != pos)
            .map(|(_, w)| w.clone())
            .collect()
    };
    let score_near = |name_words: &[String], other_words: &[String]| -> Vec<&Person> {
        if name_words.is_empty() && other_words.is_empty() {
            return Vec::new();
        }
        let scored: Vec<_> = contacts
            .people()
            .iter()
            .filter(|person| phones(person).any(|phone| !digits_of(&phone.number).is_empty()))
            .filter_map(|person| {
                let m_raw = if name_words.is_empty() {
                    None
                } else {
                    chariox_kernel_base::person_contacts::name_match::person_near_match(
                        person, name_words,
                    )
                };
                let m_other = if other_words.is_empty() || other_words == name_words {
                    None
                } else {
                    chariox_kernel_base::person_contacts::name_match::person_near_match(
                        person,
                        other_words,
                    )
                };
                let matched = match (m_raw, m_other) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                }?;
                Some((matched, person.details.name.to_lowercase(), person))
            })
            .collect();
        chariox_kernel_base::person_contacts::name_match::keep_best_tier(scored, 5)
    };

    let normalized = other_name(said);
    // Try keeping potential label words ("casa", "home", "work", etc.) in the name first so
    // contacts like "Anna Casa" or "Home Depot" are never hijacked as phone labels. Only fall
    // back to stripping at most one phone-label word at a time (trailing first) when no contact
    // matches the full wording.
    let (full_words, full_digits) = extract_words_and_digits(said);
    let (full_other, _) = if normalized.is_empty() {
        (Vec::new(), None)
    } else {
        extract_words_and_digits(&normalized)
    };
    let full_people = score_near(&full_words, &full_other);
    let (best_people, wanted_label, wanted_digits) = if !full_people.is_empty() {
        (full_people, None, full_digits)
    } else {
        let mut matched: Option<(Vec<&Person>, Option<&'static str>)> = None;
        for (idx, word) in full_words.iter().enumerate().rev() {
            let Some(label) = phone_label_from_word(word) else {
                continue;
            };
            let name_words: Vec<String> = full_words
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != idx)
                .map(|(_, w)| w.clone())
                .collect();
            let other_words = if full_other.is_empty() {
                Vec::new()
            } else {
                strip_one_word(&full_other, word)
            };
            let people = score_near(&name_words, &other_words);
            if !people.is_empty() {
                matched = Some((people, Some(label)));
                break;
            }
        }
        match matched {
            Some((people, label)) => (people, label, full_digits),
            None => (Vec::new(), None, full_digits),
        }
    };
    let mut found = Vec::new();
    for person in best_people {
        found.extend(numbers_of(&[person], |_, phone| {
            let label_ok =
                wanted_label.is_none_or(|w| phone.label.map(phone_label_name) == Some(w));
            let digits_ok = wanted_digits
                .as_deref()
                .is_none_or(|d| digits_of(&phone.number).ends_with(d));
            label_ok && digits_ok
        }));
    }
    found
}

fn phone_label_from_word(word: &str) -> Option<&'static str> {
    match word {
        "mobile" | "cell" | "movil" | "celular" => Some("mobile"),
        "home" | "casa" => Some("home"),
        "work" | "office" | "trabajo" | "oficina" => Some("work"),
        "other" | "otro" => Some("other"),
        _ => None,
    }
}

/// The numbers of `people` that fit, each once however it is written.
fn numbers_of(
    people: &[&Person],
    fits: impl Fn(&Person, &ContactPhone) -> bool,
) -> Vec<NamedNumber> {
    let mut found: Vec<NamedNumber> = Vec::new();
    for person in people {
        for phone in phones(person) {
            let known = found
                .iter()
                .any(|known| crate::device::same_phone_number(&known.number, &phone.number));
            if known || digits_of(&phone.number).is_empty() || !fits(person, phone) {
                continue;
            }
            let called = trimmed_non_empty(&person.details.name)
                .or(person.details.organization.as_deref())
                .unwrap_or("A contact without a name");
            found.push(NamedNumber {
                number: phone.number.clone(),
                name: called.to_owned(),
                label: phone.label.map(phone_label_name),
            });
        }
    }
    found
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
    pub fn from_contacts(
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

        Self {
            owner_name,
            owner_numbers,
            party,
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

    /// What the other side hears when the agent takes over in the middle of the person's call (row 1802).
    pub fn hand_over_disclosure(&self) -> String {
        match (&self.owner_name, &self.party) {
            (_, CallParty::Owner) => {
                "You are now talking with your automated assistant.".to_owned()
            }
            (Some(owner), _) => {
                format!("You are now talking with {owner}'s automated assistant.")
            }
            (None, _) => "You are now talking with an automated assistant.".to_owned(),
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

        lines.push(CONTACTS_NOTE.to_owned());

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
        // Row 2217: a list written once grows old; the phone looks a named person up at the call.
        assert!(!agent_block.contains("Dr. Weber"), "{agent_block}");
        assert!(
            agent_block.contains(
                "call chariox.call.place at once with that name or spelled letters as heard"
            ) && agent_block.contains("Never look in contacts first"),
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
    fn a_name_finds_the_numbers_saved_for_it_and_nothing_like_it() {
        let mobile = ContactPhoneLabel::Mobile;
        let mut contacts = vec![
            contact(
                "1",
                "Ana Silva",
                &[
                    ("+358 40 333 4444", mobile),
                    ("+358 9 555 0101", ContactPhoneLabel::Work),
                ],
                None,
                false,
                false,
            ),
            contact(
                "2",
                "Ana Costa",
                &[("+351 91 555 0102", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "3",
                "Hannah",
                &[("+49 30 5550103", mobile)],
                Some("Design Co"),
                false,
                false,
            ),
            contact(
                "4",
                "Test Line",
                &[("+1 202 555 0104", mobile), ("+12025550104", mobile)],
                None,
                false,
                false,
            ),
        ];
        contacts[1].1.phones.push(ContactPhone {
            number: "+351 21 555 0105".into(),
            label: None,
        });
        let shown = ShownContacts::of_test_contacts(contacts);
        let told = |said: &str| -> Vec<String> {
            numbers_named(shown.people(), said)
                .iter()
                .map(NamedNumber::told_apart)
                .collect()
        };
        assert_eq!(told("test line"), ["Test Line (mobile, ending 0104)"]);
        assert_eq!(told("Hannah"), ["Hannah (mobile, ending 0103)"]);
        assert_eq!(told("design co"), ["Hannah (mobile, ending 0103)"]);
        assert_eq!(
            told("Costa"),
            ["Ana Costa (mobile, ending 0102)", "Ana Costa (ending 0105)"]
        );
        assert_eq!(told("Ana").len(), 4);
        for nobody in ["An", "Hanna", "Ana Hannah", "", "?", "ending"] {
            assert!(told(nobody).is_empty(), "{nobody}");
        }
        // What told them apart finds exactly that one.
        for found in numbers_named(shown.people(), "Ana") {
            assert_eq!(told(&found.told_apart()), [found.told_apart()]);
        }
    }

    /// A nickname that is a piece of the name or the email address still counts, and a contact without a number
    /// hides nobody who has one.
    #[test]
    fn row_2217_a_nickname_inside_the_name_or_the_address_finds_the_person() {
        let mobile = ContactPhoneLabel::Mobile;
        let person = |name: &'static str, number: &str| {
            contact(name, name, &[(number, mobile)], None, false, false)
        };
        let mut alex = person("Alexander Smith", "+1 202 555 0106");
        alex.1.aliases.push("Alex".into());
        let mut carlos = person("Carlos Silva", "+358 40 333 4444");
        carlos.1.aliases.push("Charly".into());
        carlos.1.note = Some("Birthday 3 May\nMy brother, plays chess".into());
        carlos.1.emails.push(crate::local::ContactEmail {
            address: "charly.brother@example.com".into(),
            label: None,
        });
        let mut ben = person("Ben Okafor", "+44 20 7946 0018");
        ben.1.note = Some("Brother of Ana. Plays chess".into());
        let shown = ShownContacts::of_test_contacts(vec![
            alex,
            carlos,
            ben,
            person("Brotherton Bakery", "+1 202 555 0107"),
            contact("ana", "Ana", &[], None, false, false),
            person("Ana Costa", "+351 91 555 0102"),
        ]);
        let told = |said: &str| -> Vec<String> {
            numbers_called(&shown, said)
                .iter()
                .map(NamedNumber::told_apart)
                .collect()
        };
        assert_eq!(told("Alex"), ["Alexander Smith (mobile, ending 0106)"]);
        for said in ["Charly", "brother", "my brother"] {
            assert_eq!(told(said), ["Carlos Silva (mobile, ending 4444)"], "{said}");
        }
        assert_eq!(told("Ana"), ["Ana Costa (mobile, ending 0102)"]);
        for nobody in ["Alexa", "my", ""] {
            assert!(told(nobody).is_empty(), "{nobody}");
        }
    }

    /// "Call home": the label alone never names a person, only a contact that is called so.
    #[test]
    fn a_label_alone_names_nobody_and_only_tells_the_numbers_of_a_person_apart() {
        let person = |name: &'static str, phones: &[(&str, ContactPhoneLabel)]| {
            contact(name, name, phones, None, false, false)
        };
        let ana = person(
            "Ana Silva",
            &[
                ("+358 40 333 4444", ContactPhoneLabel::Mobile),
                ("+358 9 555 0101", ContactPhoneLabel::Work),
            ],
        );
        let ben = person(
            "Ben Okafor",
            &[("+44 20 7946 0018", ContactPhoneLabel::Home)],
        );
        let mut parents = person(
            "Parents",
            &[("+351 91 555 0102", ContactPhoneLabel::Mobile)],
        );
        let told = |people: &[(&'static str, crate::local::ContactDetails)], said: &str| {
            numbers_called(&ShownContacts::of_test_contacts(people.to_vec()), said)
                .iter()
                .map(NamedNumber::told_apart)
                .collect::<Vec<_>>()
        };
        let mut people = vec![ana, ben, parents.clone()];
        for said in ["home", "Home", "work", "mobile", "my home", "home 0018"] {
            assert!(told(&people, said).is_empty(), "{said}");
        }
        assert_eq!(told(&people, "Ana work"), ["Ana Silva (work, ending 0101)"]);
        assert_eq!(
            told(&people, "Ben home"),
            ["Ben Okafor (home, ending 0018)"]
        );
        assert!(told(&people, "Ana home").is_empty());

        // The person's own word for somebody counts, in a nickname, a note or a name.
        parents.1.aliases.push("Home".into());
        people[2] = parents.clone();
        assert_eq!(told(&people, "home"), ["Parents (mobile, ending 0102)"]);
        parents.1.aliases.clear();
        parents.1.note = Some("Home, ring twice".into());
        people[2] = parents;
        assert_eq!(told(&people, "home"), ["Parents (mobile, ending 0102)"]);
        people[2] = person("Home", &[("+351 91 555 0102", ContactPhoneLabel::Mobile)]);
        assert_eq!(told(&people, "home"), ["Home (mobile, ending 0102)"]);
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

    #[test]
    fn row_2463_near_numbers_called_ranks_sound_and_spelling_matches_and_guards_ann_vs_hannah() {
        let mobile = ContactPhoneLabel::Mobile;
        let work = ContactPhoneLabel::Work;
        let contacts = ShownContacts::of_test_contacts(vec![
            contact(
                "1",
                "Tuukka Korhonen",
                &[("+358 40 100 0001", mobile), ("+358 40 100 0002", work)],
                None,
                false,
                false,
            ),
            contact(
                "2",
                "Stefan Weber",
                &[("+49 170 100 0015", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "3",
                "Stephan Weber",
                &[("+49 170 100 0016", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "4",
                "Álvaro Serrano",
                &[("+34 600 100 0008", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "5",
                "Hannah Berg",
                &[("+49 170 100 0021", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "6",
                "Joaquín Morales",
                &[("0600100009", mobile)],
                None,
                false,
                false,
            ),
        ]);

        assert!(numbers_called(&contacts, "Tuka").is_empty());
        assert!(numbers_called(&contacts, "Steffan").is_empty());
        assert_eq!(
            numbers_called(&contacts, "Alvaro")[0].exact_name(),
            "Álvaro Serrano"
        );
        assert!(numbers_called(&contacts, "Ann").is_empty());

        let tuka = near_numbers_called(&contacts, "Tuka");
        assert_eq!(tuka.len(), 2);
        assert_eq!(tuka[0].exact_name(), "Tuukka Korhonen");

        let tuka_work = near_numbers_called(&contacts, "Tuka work");
        assert_eq!(
            tuka_work
                .iter()
                .map(NamedNumber::told_apart)
                .collect::<Vec<_>>(),
            ["Tuukka Korhonen (work, ending 0002)"]
        );

        let tuka_trabajo = near_numbers_called(&contacts, "Tukka trabajo");
        assert_eq!(
            tuka_trabajo
                .iter()
                .map(NamedNumber::told_apart)
                .collect::<Vec<_>>(),
            ["Tuukka Korhonen (work, ending 0002)"]
        );

        let exact_trabajo = numbers_called(&contacts, "Tuukka trabajo");
        assert_eq!(
            exact_trabajo
                .iter()
                .map(NamedNumber::told_apart)
                .collect::<Vec<_>>(),
            ["Tuukka Korhonen (work, ending 0002)"]
        );

        let steffan = near_numbers_called(&contacts, "Steffan");
        assert_eq!(
            steffan
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["Stefan Weber", "Stephan Weber"]
        );

        assert_eq!(
            near_numbers_called(&contacts, "Alvaro")[0].exact_name(),
            "Álvaro Serrano"
        );
        assert_eq!(
            near_numbers_called(&contacts, "Hoakin")[0].exact_name(),
            "Joaquín Morales"
        );

        assert!(near_numbers_called(&contacts, "Ann").is_empty());
    }

    #[test]
    fn review_4325_unfinished_spelled_never_auto_dials_and_initials_remain_callable() {
        let mobile = ContactPhoneLabel::Mobile;
        let contacts = ShownContacts::of_test_contacts(vec![
            contact(
                "1",
                "Ann Smith",
                &[("+15550001001", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "2",
                "Annette Brown",
                &[("+15550001002", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "3",
                "J. R. R. Tolkien",
                &[("+15550001003", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "4",
                "J. WU",
                &[("+15550001004", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "5",
                "A. B. C. Plumbing",
                &[("+15550001005", mobile)],
                None,
                false,
                false,
            ),
        ]);

        // P1 #2: cut-off spelled query with trailing "double" MUST NOT auto-dial shorter Ann Smith.
        assert!(
            numbers_called(&contacts, "A double N double").is_empty(),
            "unfinished spelled row must never auto-dial"
        );
        let near = near_numbers_called(&contacts, "A double N double");
        let near_names: Vec<&str> = near.iter().map(NamedNumber::exact_name).collect();
        assert!(
            near_names.contains(&"Ann Smith") && near_names.contains(&"Annette Brown"),
            "unfinished spelled row must return both Ann Smith and Annette Brown to ask: {near_names:?}"
        );

        // P2 #4: contacts with initials or initial + short ALL-CAPS are directly callable.
        assert_eq!(
            numbers_called(&contacts, "J. R. R. Tolkien")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["J. R. R. Tolkien"]
        );
        assert_eq!(
            numbers_called(&contacts, "J. R. R. Tolkien (mobile, ending 1003)")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["J. R. R. Tolkien"]
        );
        assert_eq!(
            numbers_called(&contacts, "J. WU")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["J. WU"]
        );
        assert_eq!(
            numbers_called(&contacts, "A. B. C. Plumbing")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["A. B. C. Plumbing"]
        );

        // P2 #6: explicit label or last digits that fit no saved number must NEVER dial or suggest another number.
        assert!(
            numbers_called(&contacts, "A double N work").is_empty(),
            "spelled contact with unmatched label must never dial mobile instead"
        );
        assert!(
            near_numbers_called(&contacts, "A double N work").is_empty(),
            "spelled near contact with unmatched label must never suggest another number"
        );
        assert!(
            numbers_called(&contacts, "A double N ending 9999").is_empty(),
            "spelled contact with unmatched last digits must never dial another number"
        );
        assert!(
            near_numbers_called(&contacts, "A double N ending 9999").is_empty(),
            "spelled near contact with unmatched last digits must never suggest another number"
        );
        assert!(
            near_numbers_called(&contacts, "Anette work").is_empty(),
            "phonetic near contact with unmatched label must never suggest another number"
        );
        assert!(
            near_numbers_called(&contacts, "Anette ending 9999").is_empty(),
            "phonetic near contact with unmatched last digits must never suggest another number"
        );
    }

    #[test]
    fn row_2483_spelled_first_and_last_name_calls_the_unique_contact() {
        let mobile = ContactPhoneLabel::Mobile;
        let contacts = ShownContacts::of_test_contacts(vec![
            contact(
                "1",
                "Veikko Halonen",
                &[("+358401234567", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "2",
                "Veikko Korhonen",
                &[("+358401234568", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "3",
                "Riikka Salo",
                &[("+358401234569", mobile)],
                None,
                false,
                false,
            ),
        ]);
        assert_eq!(
            numbers_called(&contacts, "V-E-I-K-K-O H-A-L-O-N-E-N")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["Veikko Halonen"]
        );
        assert_eq!(
            numbers_called(&contacts, "V E I K K O H A L O N E N")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["Veikko Halonen"]
        );
        assert_eq!(
            near_numbers_called(&contacts, "V-E-I-K-O H-A-L-O-N-E-N")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["Veikko Halonen"]
        );
    }

    #[test]
    fn row_2484_same_sound_siblings_ask_on_partial_spoken_name_and_respect_limits() {
        let mobile = ContactPhoneLabel::Mobile;
        let contacts = ShownContacts::of_test_contacts(vec![
            contact(
                "1",
                "Clara Lind",
                &[("+46701000001", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "2",
                "Klara Lindholm",
                &[("+46701000002", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "3",
                "Carla Morales",
                &[("+34600100003", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "4",
                "Riikka Salo",
                &[("+358401000004", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "5",
                "Rika Koskinen",
                &[("+358401000005", mobile)],
                None,
                false,
                false,
            ),
        ]);
        // Partial spoken name surfaces both same-sound siblings, never merely similar Carla.
        assert_eq!(
            numbers_called(&contacts, "Klara")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["Klara Lindholm", "Clara Lind"]
        );
        // Limit (b): full first+last name matching one person returns only that contact.
        assert_eq!(
            numbers_called(&contacts, "Klara Lindholm")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["Klara Lindholm"]
        );
        // Limit (a): spelled name stays exact and never asks for a same-sound sibling.
        assert_eq!(
            numbers_called(&contacts, "R-I-I-K-K-A")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["Riikka Salo"]
        );
        assert_eq!(
            numbers_called(&contacts, "R-I-K-A")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["Rika Koskinen"]
        );
    }

    #[test]
    fn review_73aaad61_initials_dangling_double_unrelated_label_and_name_containing_label() {
        let mobile = ContactPhoneLabel::Mobile;
        let home = ContactPhoneLabel::Home;
        let work = ContactPhoneLabel::Work;
        let contacts = ShownContacts::of_test_contacts(vec![
            contact(
                "1",
                "J. R. R. Tolkien",
                &[("+441000001", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "2",
                "A. B. C. Plumbing",
                &[("+441000002", work)],
                None,
                false,
                false,
            ),
            contact(
                "3",
                "Ann Smith",
                &[("+441000003", work)],
                None,
                false,
                false,
            ),
            contact(
                "4",
                "Annette Brown",
                &[("+441000004", work)],
                None,
                false,
                false,
            ),
            contact(
                "5",
                "Klara Lindholm",
                &[("+4670100005", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "6",
                "Clara Lind",
                &[("+4670100006", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "7",
                "T-Mobile Support",
                &[("+1800555007", work)],
                Some("T-Mobile"),
                false,
                false,
            ),
            contact(
                "8",
                "Anna Casa",
                &[("+3460000008", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "9",
                "Anna Garcia",
                &[("+3460000009", home), ("+3460000019", mobile)],
                None,
                false,
                false,
            ),
            contact(
                "10",
                "Home Depot",
                &[("+1800555010", work)],
                Some("Home Depot"),
                false,
                false,
            ),
        ]);

        // Finding #2: unsaved queries sharing 3+ initials never auto-dial a different contact.
        assert!(numbers_called(&contacts, "J. R. R. Martin").is_empty());
        assert!(numbers_called(&contacts, "A. B. C. Bakery").is_empty());
        // Saved initial contacts remain directly callable.
        assert_eq!(
            numbers_called(&contacts, "J. R. R. Tolkien")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["J. R. R. Tolkien"]
        );

        // Finding #4: dangling "double" before a phone label stays unfinished and never auto-dials Ann Smith.
        assert!(numbers_called(&contacts, "A double N double work").is_empty());
        let dangling = near_numbers_called(&contacts, "A double N double work");
        assert!(
            dangling.iter().any(|n| n.exact_name() == "Ann Smith")
                && dangling.iter().any(|n| n.exact_name() == "Annette Brown"),
            "dangling double before label must ask between Ann Smith and Annette Brown: {dangling:?}"
        );

        // Finding #5: unrelated contact containing "Mobile" does not disable Row 2484 sibling protection.
        let klara_mobile: Vec<_> = numbers_called(&contacts, "Klara mobile")
            .into_iter()
            .map(|n| n.exact_name().to_owned())
            .collect();
        assert!(
            klara_mobile.iter().any(|n| n == "Klara Lindholm")
                && klara_mobile.iter().any(|n| n == "Clara Lind"),
            "Klara mobile must surface both same-sound siblings even when T-Mobile exists: {klara_mobile:?}"
        );

        // Finding #6: label words that belong to a contact's name/org ("Casa", "Home") are not stripped,
        // even when a phone label is also appended ("Ana Casa home", "Ana Casa mobile", "Home Depo work").
        assert_eq!(
            near_numbers_called(&contacts, "Ana Casa")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["Anna Casa"]
        );
        assert!(
            near_numbers_called(&contacts, "Ana Casa home").is_empty(),
            "Ana Casa has no home number and must never fall through to Anna Garcia's home number"
        );
        assert_eq!(
            near_numbers_called(&contacts, "Ana Casa mobile")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["Anna Casa"]
        );
        assert_eq!(
            near_numbers_called(&contacts, "Home Depo")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["Home Depot"]
        );
        assert_eq!(
            near_numbers_called(&contacts, "Home Depo work")
                .iter()
                .map(NamedNumber::exact_name)
                .collect::<Vec<_>>(),
            ["Home Depot"]
        );
    }
}
