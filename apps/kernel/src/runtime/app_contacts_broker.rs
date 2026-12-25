//! The person's contacts for an App that holds `capabilities.contacts: "read"`: a search, one contact, and who has an
//! address or a number. Nothing here changes a contact, and an App gets no note. A refusal never quotes what the App
//! asked for, which can be a name or a number.
use chariox_app_package::ContactsAccess;
use chariox_app_runtime::{wire::RemoteError, worker_peer::BrokerRequest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::app_event_routing_broker::RoutingHostSlot;
use crate::local::{ContactDetails, ContactEmail, ContactPhone};
use crate::person_contacts::Person;
use crate::runtime::state::person_contacts::{book_missing_error, primary_contact_id, NamesNow};

const MOST_PEOPLE: usize = 50;
const PEOPLE: usize = 20;

#[derive(Clone)]
pub(crate) struct AppContactsBroker {
    access: Option<ContactsAccess>,
    owner: String,
    host: RoutingHostSlot,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    query: String,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Get {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    number: Option<String>,
}

/// A contact as an App sees it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppPerson {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    organization: Option<String>,
    other_names: Vec<String>,
    emails: Vec<ContactEmail>,
    phones: Vec<ContactPhone>,
    is_me: bool,
}

impl From<&Person> for AppPerson {
    fn from(person: &Person) -> Self {
        let details = ContactDetails::from(&person.details);
        Self {
            id: primary_contact_id(person).to_owned(),
            name: details.name,
            organization: details.organization,
            other_names: details.aliases,
            emails: details.emails,
            phones: details.phones,
            is_me: details.is_me,
        }
    }
}

impl AppContactsBroker {
    pub(crate) fn new(
        access: Option<ContactsAccess>,
        owner: String,
        host: RoutingHostSlot,
    ) -> Self {
        Self {
            access,
            owner,
            host,
        }
    }

    pub(crate) async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        if self.access.is_none() {
            return Err(refused(
                "CAPABILITY_DENIED",
                "This App may not read contacts.",
                false,
            ));
        }
        let unavailable = || {
            refused(
                "UNAVAILABLE",
                "The contacts cannot be read right now.",
                true,
            )
        };
        let host = self.host.get().ok_or_else(unavailable)?;
        // They are the machine owner's, not those of someone else who installed an App here.
        if !host.state.is_owner_of_this_machine(&self.owner) {
            return Err(refused(
                "CAPABILITY_DENIED",
                "Only an App of this machine's owner may read the contacts.",
                false,
            ));
        }
        let names = host.state.names_now().await.ok_or_else(unavailable)?;
        answer(&names, &request.method, request.params)
    }
}

fn answer(names: &NamesNow, method: &str, params: Value) -> Result<Value, RemoteError> {
    let contacts = &names.contacts;
    let missing_error = |missing| refused("UNAVAILABLE", book_missing_error(missing).1, true);
    let people = |found: Vec<&Person>, limit: usize| {
        let people: Vec<AppPerson> = found.into_iter().take(limit).map(AppPerson::from).collect();
        json!({ "people": people })
    };
    match method {
        "contacts.search" => {
            let Search { query, limit } = read(params)?;
            let limit = limit.unwrap_or(PEOPLE).clamp(1, MOST_PEOPLE);
            let found = contacts.matching(&query);
            if let Some(missing) = names.missing {
                if query.trim().is_empty() || found.is_empty() {
                    return Err(missing_error(missing));
                }
            }
            Ok(people(found, limit))
        }
        "contacts.get" => {
            let Get { id } = read(params)?;
            let person = contacts.with_id(&id);
            if person.is_none() {
                if let Some(missing) = names.missing {
                    return Err(missing_error(missing));
                }
            }
            Ok(json!({ "person": person.map(AppPerson::from) }))
        }
        "contacts.lookup" => match read(params)? {
            Lookup {
                email: Some(email),
                number: None,
            } => {
                let found = contacts.with_email(&email);
                if found.is_empty() {
                    if let Some(missing) = names.missing {
                        return Err(missing_error(missing));
                    }
                }
                Ok(people(found, MOST_PEOPLE))
            }
            Lookup {
                email: None,
                number: Some(number),
            } => {
                let found = contacts.with_number(&number);
                if found.is_empty() {
                    if let Some(missing) = names.missing {
                        return Err(missing_error(missing));
                    }
                }
                Ok(people(found, MOST_PEOPLE))
            }
            _ => Err(invalid()),
        },
        _ => Err(refused(
            "METHOD_UNAVAILABLE",
            "There is no such contacts call.",
            false,
        )),
    }
}

fn read<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, RemoteError> {
    serde_json::from_value(params).map_err(|_| invalid())
}

fn invalid() -> RemoteError {
    refused(
        "INVALID_ARGUMENT",
        "contacts.search takes query and limit, contacts.get an id, contacts.lookup an email or a number.",
        false,
    )
}

fn refused(code: &str, message: &str, retryable: bool) -> RemoteError {
    RemoteError {
        code: code.into(),
        message: message.into(),
        retryable: Some(retryable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::person_contacts::ShownContacts;
    use crate::runtime::state::person_contacts::BookMissing;
    use std::sync::Arc;

    /// Made-up contacts only.
    fn contacts() -> ShownContacts {
        let person = |name: &str, number: &str, email: &str| ContactDetails {
            name: name.into(),
            phones: vec![ContactPhone {
                number: number.into(),
                label: None,
            }],
            emails: vec![ContactEmail {
                address: email.into(),
                label: None,
            }],
            note: Some("a private note".into()),
            ..ContactDetails::default()
        };
        ShownContacts::of_test_contacts(vec![
            ("a", person("Person A", "+99 100 20001", "a@example.org")),
            ("b", person("Person B", "+99 100 20002", "b@example.org")),
        ])
    }

    fn names(answer: Result<Value, RemoteError>) -> Vec<String> {
        answer.expect("an answer")["people"]
            .as_array()
            .unwrap()
            .iter()
            .map(|person| person["name"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn an_app_finds_people_and_sees_no_note() {
        let contacts = NamesNow::with_missing(Arc::new(contacts()), None);
        let ask = |method: &str, params: Value| answer(&contacts, method, params);
        assert_eq!(
            names(ask("contacts.search", json!({ "query": "person" }))),
            ["Person A", "Person B"]
        );
        assert_eq!(
            names(ask("contacts.search", json!({ "query": "", "limit": 1 }))),
            ["Person A"]
        );
        assert_eq!(
            names(ask("contacts.lookup", json!({ "email": " B@example.org" }))),
            ["Person B"]
        );
        assert_eq!(
            names(ask("contacts.lookup", json!({ "number": "+99-100-20001" }))),
            ["Person A"]
        );
        let one = ask("contacts.get", json!({ "id": "a" })).unwrap();
        assert_eq!(
            one["person"],
            json!({
                "id": "a", "name": "Person A", "otherNames": [], "isMe": false,
                "emails": [{ "address": "a@example.org" }], "phones": [{ "number": "+99 100 20001" }],
            })
        );
        assert_eq!(
            ask("contacts.get", json!({ "id": "gone" })).unwrap(),
            json!({ "person": null })
        );
    }

    #[test]
    fn a_refusal_quotes_nothing_and_no_call_changes_a_contact() {
        let contacts = NamesNow::with_missing(Arc::new(contacts()), None);
        for (method, params) in [
            ("contacts.search", json!({ "query": 5, "Person A": 1 })),
            (
                "contacts.lookup",
                json!({ "email": "a", "number": "Person A" }),
            ),
            ("contacts.lookup", json!({})),
            ("contacts.create", json!({ "name": "Person A" })),
            ("contacts.delete", json!({ "id": "a" })),
        ] {
            let error = answer(&contacts, method, params).unwrap_err();
            assert!(!error.message.contains("Person A"), "{method}");
        }
    }

    #[tokio::test]
    async fn an_app_without_the_permission_is_refused() {
        let ask = |access| async move {
            let (_signal, cancellation) =
                chariox_app_runtime::worker_peer::BrokerCancellation::fixture();
            let broker = AppContactsBroker::new(access, "owner".into(), RoutingHostSlot::default());
            broker
                .dispatch(BrokerRequest {
                    id: "req-1".into(),
                    method: "contacts.search".into(),
                    params: json!({ "query": "" }),
                    deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(5),
                    cancellation,
                    callers: vec![],
                    open_calls: vec![],
                })
                .await
                .unwrap_err()
                .code
        };
        assert_eq!(ask(None).await, "CAPABILITY_DENIED");
        // With it, it only waits for the machine to be ready.
        assert_eq!(ask(Some(ContactsAccess::Read)).await, "UNAVAILABLE");
    }

    #[test]
    fn an_unreadable_or_unloaded_address_book_is_reported_not_empty() {
        for missing in [BookMissing::Unreadable, BookMissing::NotLoadedYet] {
            let state = NamesNow::with_missing(Arc::new(contacts()), Some(missing));
            assert_eq!(
                answer(&state, "contacts.search", json!({ "query": "missing" }))
                    .unwrap_err()
                    .code,
                "UNAVAILABLE"
            );
            assert_eq!(
                answer(&state, "contacts.search", json!({ "query": "" }))
                    .unwrap_err()
                    .code,
                "UNAVAILABLE"
            );
            assert_eq!(
                answer(&state, "contacts.get", json!({ "id": "missing" }))
                    .unwrap_err()
                    .code,
                "UNAVAILABLE"
            );
            assert_eq!(
                answer(
                    &state,
                    "contacts.lookup",
                    json!({ "email": "missing@example.org" })
                )
                .unwrap_err()
                .code,
                "UNAVAILABLE"
            );
            assert_eq!(
                answer(
                    &state,
                    "contacts.lookup",
                    json!({ "number": "+99 100 29999" })
                )
                .unwrap_err()
                .code,
                "UNAVAILABLE"
            );
            // Contacts already present in Chariox's own store are still returned.
            assert_eq!(
                names(answer(
                    &state,
                    "contacts.search",
                    json!({ "query": "Person A" })
                )),
                ["Person A"]
            );
        }
    }
}
