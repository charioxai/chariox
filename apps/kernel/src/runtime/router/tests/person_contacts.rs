// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! `PersonContacts` through the router, as clients send it. Made-up contacts only.
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::command::KernelCommand;
use crate::runtime::router::CommandRouter;
use crate::{DaemonApp, DaemonConfig, DaemonError};

fn router(config: DaemonConfig) -> CommandRouter {
    let app = DaemonApp::bootstrap(config).unwrap();
    CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1)
}

async fn send_as(
    router: &CommandRouter,
    user: Option<&str>,
    command: Value,
) -> Result<Value, DaemonError> {
    let request: LocalDaemonRequest =
        serde_json::from_value(json!({ "PersonContacts": { "command": command } })).unwrap();
    let mut command = KernelCommand::from_local_request("person-contacts", None, None, &request);
    command.caller.user_id = user.map(str::to_owned);
    match router.dispatch(command, request).await? {
        LocalDaemonResponse::PersonContacts { contacts } => {
            Ok(serde_json::to_value(contacts).unwrap())
        }
        other => panic!("PersonContacts answers PersonContacts, not {other:?}"),
    }
}

async fn send(router: &CommandRouter, command: Value) -> Value {
    send_as(router, None, command).await.unwrap()
}

async fn create(router: &CommandRouter, details: Value) -> Value {
    send(router, json!({ "action": "create", "contact": details })).await["contact"].clone()
}

fn person(name: &str, numbers: &[&str]) -> Value {
    let phones: Vec<Value> = numbers
        .iter()
        .map(|number| json!({ "number": number }))
        .collect();
    json!({ "name": name, "phones": phones, "favorite": false, "is_me": false })
}

async fn names(router: &CommandRouter, command: Value) -> Vec<String> {
    send(router, command).await["contacts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|contact| contact["details"]["name"].as_str().unwrap().to_owned())
        .collect()
}

fn code(error: &DaemonError) -> String {
    crate::transport::kernel_protocol::map_kernel_error(error).code
}

#[tokio::test]
async fn a_contact_is_kept_found_changed_and_deleted_on_a_machine_without_an_address_book() {
    let config = DaemonConfig::for_tests();
    let made = {
        let router = router(config.clone());
        let mut details = person(" Anna Example ", &["+99 100 20001"]);
        details["aliases"] = json!(["Annie"]);
        details["handles"] = json!([{ "namespace": "example.chat", "value": "anna1" }]);
        create(&router, details).await
    };
    // The first router's background tasks may still be releasing this store.
    let app = crate::test_support::bootstrap_after_test_owner_exit(config).await;
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let id = made["id"].clone();
    let get = json!({ "action": "get", "id": id });
    assert_eq!(send(&router, get.clone()).await["contact"], made);
    assert_eq!(made["details"]["name"], "Anna Example");
    for query in ["example", "annie", "ANNA1", "0100 20001", "20001"] {
        let found = names(&router, json!({ "action": "list", "query": query })).await;
        assert_eq!(found, ["Anna Example"], "{query}");
    }
    assert!(names(&router, json!({ "action": "list", "query": "bert" }))
        .await
        .is_empty());

    send(&router, json!({ "action": "delete", "id": id })).await;
    let gone = send_as(&router, None, get).await.unwrap_err();
    assert_eq!(code(&gone), "contacts_not_found");
}

#[tokio::test]
async fn an_edit_keeps_what_came_in_while_the_editor_was_open() {
    let router = router(DaemonConfig::for_tests());
    let made = create(&router, person("Anna", &["+99 100 20001"])).await;
    let opened = made["details"].clone();
    let mut added = opened.clone();
    added["phones"] = json!([{ "number": "+99 100 20001" }, { "number": "+99 100 20002" }]);
    let update =
        |now: &Value| json!({ "action": "update", "id": made["id"], "was": opened, "now": now });
    send(&router, update(&added)).await;
    let mut renamed = opened.clone();
    renamed["name"] = json!("Anna B");
    let after = send(&router, update(&renamed)).await["contact"]["details"].clone();
    assert_eq!(after["name"], "Anna B");
    assert_eq!(after["phones"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn contacts_in_doubt_stay_two_until_the_person_answers() {
    for same in [true, false] {
        let config = DaemonConfig::for_tests();
        let router = router(config);
        let one = create(&router, person("Anna", &["+99 100 20001"])).await;
        let other = create(
            &router,
            person("Anna Example", &["+99 100 20001", "+99 100 20002"]),
        )
        .await;
        let list = json!({ "action": "list" });
        let open = json!({ "action": "maybe_one" });
        assert_eq!(names(&router, list.clone()).await.len(), 2);
        assert_eq!(
            send(&router, open.clone()).await["pairs"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        send(
            &router,
            json!({ "action": "answer_maybe_one", "one": one["id"], "other": other["id"], "same": same }),
        )
        .await;
        assert!(send(&router, open).await["pairs"]
            .as_array()
            .unwrap()
            .is_empty());
        let left = send(&router, list).await["contacts"].clone();
        if same {
            assert_eq!(left.as_array().unwrap().len(), 1);
            let details = &left[0]["details"];
            assert_eq!(details["name"], "Anna");
            assert_eq!(details["aliases"], json!(["Anna Example"]));
            assert_eq!(details["phones"].as_array().unwrap().len(), 2);
        } else {
            assert_eq!(left.as_array().unwrap().len(), 2);
        }
    }
}

/// The contact an id finds, as the person sees it.
async fn found_by(router: &CommandRouter, id: &Value) -> Value {
    send(router, json!({ "action": "get", "id": id })).await["contact"].clone()
}

#[tokio::test]
async fn the_ids_of_joined_contacts_all_find_the_person_they_became() {
    let router = router(DaemonConfig::for_tests());
    let anna = create(&router, person("Anna", &["+99 100 20001"])).await;
    let example = create(&router, person("Anna Example", &["+99 100 20001"])).await;
    let bert = create(&router, person("Bert", &["+99 100 20002"])).await;
    let answer = json!({ "action": "answer_maybe_one", "one": anna["id"], "other": example["id"], "same": true });
    send(&router, answer).await;
    let joined = found_by(&router, &anna["id"]).await;
    assert_eq!(joined["details"]["name"], "Anna");
    assert_eq!(found_by(&router, &example["id"]).await, joined);

    // Joined once more, and edited after that.
    let answer = json!({ "action": "answer_maybe_one", "one": bert["id"], "other": example["id"], "same": true });
    send(&router, answer).await;
    let mut now = found_by(&router, &example["id"]).await["details"].clone();
    now["note"] = json!("edited");
    send(
        &router,
        json!({ "action": "update", "id": example["id"], "now": now }),
    )
    .await;
    let list = send(&router, json!({ "action": "list" })).await["contacts"].clone();
    assert_eq!(list.as_array().unwrap().len(), 1);
    for before in [&anna, &example, &bert] {
        let found = found_by(&router, &before["id"]).await;
        assert_eq!(found, list[0]);
        assert_eq!(found["details"]["note"], "edited");
    }
    let delete = json!({ "action": "delete", "id": anna["id"] });
    send(&router, delete).await;
    let list = send(&router, json!({ "action": "list" })).await["contacts"].clone();
    assert!(list.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn an_edit_of_a_person_shown_from_two_contacts_keeps_both_ids() {
    let router = router(DaemonConfig::for_tests());
    let one = create(&router, person("Anna", &["+99 100 20001"])).await;
    let other = create(&router, person("Anna", &["+99 100 20001", "+99 100 20002"])).await;
    let mut now = found_by(&router, &one["id"]).await["details"].clone();
    now["note"] = json!("edited");
    send(
        &router,
        json!({ "action": "update", "id": one["id"], "now": now }),
    )
    .await;
    for before in [&one, &other] {
        let found = found_by(&router, &before["id"]).await;
        assert_eq!(found["details"]["note"], "edited");
    }
}

#[tokio::test]
async fn an_edit_of_a_joined_person_leaves_one_contact() {
    let router = router(DaemonConfig::for_tests());
    create(&router, person("Anna", &["+99 100 20001"])).await;
    create(&router, person("Anna", &["+99 100 20001", "+99 100 20002"])).await;
    let shown = send(&router, json!({ "action": "list" })).await["contacts"].clone();
    assert_eq!(shown.as_array().unwrap().len(), 1);
    let mut now = shown[0]["details"].clone();
    now["phones"] = json!([{ "number": "+99 100 20001" }]);
    send(
        &router,
        json!({ "action": "update", "id": shown[0]["id"], "was": shown[0]["details"], "now": now }),
    )
    .await;
    let shown = send(&router, json!({ "action": "list" })).await["contacts"].clone();
    assert_eq!(shown.as_array().unwrap().len(), 1);
    assert_eq!(shown[0]["details"], now);
}

#[tokio::test]
async fn a_number_finds_everyone_who_has_it_past_the_first_two_thousand() {
    let router = router(DaemonConfig::for_tests());
    let state = router.runtime_state();
    state
        .change_person_contacts(|_| {
            Ok((0..2500)
                .map(|index| {
                    let details: crate::local::ContactDetails = serde_json::from_value(person(
                        &format!("Person {index:04}"),
                        &[&format!("+99 100 {index:05}")],
                    ))
                    .unwrap();
                    crate::durable_state::person_contacts::ContactChange::Create {
                        id: format!("id-{index}"),
                        details: details.into(),
                    }
                })
                .collect())
        })
        .unwrap();
    let found = names(
        &router,
        json!({ "action": "by_number", "number": "0100 02499" }),
    )
    .await;
    assert_eq!(found, ["Person 2499"]);
    let last = send(
        &router,
        json!({ "action": "list", "limit": 2000, "offset": 2000 }),
    )
    .await;
    assert_eq!(last["contacts"].as_array().unwrap().len(), 500);
    assert_eq!(
        (&last["total"], last.get("next_offset")),
        (&json!(2500), None)
    );
}

#[tokio::test]
async fn only_the_owner_reads_contacts_and_no_record_of_a_command_holds_one() {
    let router = router(DaemonConfig::for_tests());
    let refused = send_as(&router, Some("someone-else"), json!({ "action": "list" }))
        .await
        .unwrap_err();
    assert_eq!(code(&refused), "not_owner");
    for command in [
        json!({ "action": "create", "contact": person("Anna", &["+99 100 20001"]) }),
        json!({ "action": "update", "id": "a", "was": person("Anna", &[]), "now": person("Anna", &["+99 100 20001"]) }),
        json!({ "action": "list", "query": "Anna" }),
        json!({ "action": "by_number", "number": "+99 100 20001" }),
        json!({ "action": "import_vcard", "vcard_text": "FN:Anna\r\nTEL:+99 100 20001" }),
        json!({ "action": "preview_import", "path": "/home/Anna/20001.vcf" }),
    ] {
        let request: LocalDaemonRequest =
            serde_json::from_value(json!({ "PersonContacts": { "command": command } })).unwrap();
        let command = KernelCommand::from_local_request("person-contacts", None, None, &request);
        let told = format!("{request:?} {command:?}");
        assert!(!told.contains("Anna") && !told.contains("20001"), "{told}");
    }
}

#[tokio::test]
async fn an_export_imported_on_another_machine_and_twice_is_the_same_contacts() {
    let first = router(DaemonConfig::for_tests());
    let mut details = person("Anna Example", &["+99 100 20001"]);
    details["emails"] = json!([{ "address": "anna@example.org", "label": "work" }]);
    details["aliases"] = json!(["Annie"]);
    details["note"] = json!("a, b; c\nd");
    let anna = create(&first, details).await;
    create(&first, person("", &["+99 100 20002"])).await;
    let export = json!({ "action": "export_vcard" });
    let exported = send(&first, export.clone()).await;
    assert_eq!(
        (&exported["count"], exported.get("next_offset")),
        (&json!(2), None)
    );
    let text = exported["vcard_text"].as_str().unwrap();
    assert!(!text.contains(anna["id"].as_str().unwrap()), "{text}");

    let second = router(DaemonConfig::for_tests());
    let file = |action: &str| json!({ "action": action, "vcard_text": text });
    let preview = send(&second, file("preview_import")).await;
    assert_eq!(preview["new_count"], 2);
    assert_eq!(preview["items"][0]["name"], "Anna Example");
    assert!(names(&second, json!({ "action": "list" })).await.is_empty());

    let imported = send(&second, file("import_vcard")).await;
    assert_eq!(
        (&imported["created"], &imported["merged"]),
        (&json!(2), &json!(0))
    );
    let list = send(&second, json!({ "action": "list" })).await;
    assert_eq!(list["contacts"][0]["details"], anna["details"]);
    assert_eq!(send(&second, export).await["vcard_text"], text);
    let again = send(&second, file("import_vcard")).await;
    assert_eq!(
        (&again["created"], &again["unchanged"]),
        (&json!(0), &json!(2))
    );

    let undo = json!({ "action": "undo_import", "batch_id": imported["batch_id"] });
    let undone = send(&second, undo.clone()).await;
    assert_eq!(
        (&undone["removed"], &undone["kept"]),
        (&json!(2), &json!(0))
    );
    assert!(names(&second, json!({ "action": "list" })).await.is_empty());
    let refused = send_as(&second, None, undo).await.unwrap_err();
    assert_eq!(code(&refused), "contacts_import_not_found");
}
