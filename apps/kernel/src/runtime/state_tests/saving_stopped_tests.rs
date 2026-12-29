// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 2135: a kernel whose durable writer stopped says so once for the machine, in the Inbox,
//! although it can store nothing any more.
use super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config;
use crate::config::DaemonConfig;
use crate::local::{
    InboxCardChange, LocalDaemonResponse, PersonInboxCard, PersonInboxCardBody,
    PersonInboxDelivery, PersonInboxNotice, PersonInboxNoticeOrigin, PersonInboxPriority,
    SetInboxCardStateRequest,
};
use crate::runtime::command::KernelCaller;
use crate::runtime::person_inbox::{execute_person_inbox_request, execute_set_inbox_card_state};

fn machine_cards(response: LocalDaemonResponse) -> Vec<PersonInboxCard> {
    let LocalDaemonResponse::PersonInbox { cards, .. } = response else {
        panic!("expected the Inbox, got {response:?}");
    };
    cards
        .into_iter()
        .filter(|card| card.card_id.starts_with("kernel-presence:"))
        .collect()
}

fn notice(card: &PersonInboxCard) -> &PersonInboxNotice {
    match &card.body {
        PersonInboxCardBody::Notice(notice) => notice,
        other => panic!("expected a notice, got {other:?}"),
    }
}

fn copy(key: &str) -> &'static str {
    crate::session::runtime_card_copy("notify_person_notice_origin_agent", key)
        .expect("the wording is registered")
}

#[tokio::test]
async fn a_kernel_that_stopped_saving_says_so_once_for_the_machine() {
    let (_root, runtime, ..) =
        runtime_with_active_prompt_and_config(DaemonConfig::for_tests(), &[]).await;
    let me = KernelCaller::default();
    let read = || machine_cards(execute_person_inbox_request(&runtime, &me).unwrap());
    let change = |card_id: &str, change: InboxCardChange| {
        execute_set_inbox_card_state(
            &runtime,
            SetInboxCardStateRequest {
                card_ids: vec![card_id.to_owned()],
                change,
            },
            &me,
        )
        .map(machine_cards)
        .expect("a kernel that cannot save still takes what the person does with its card")
    };
    runtime.observe_saving_stopped();
    assert!(read().is_empty(), "a kernel that saves says nothing");

    runtime.owned.durable_state_store.fence_writer().unwrap();
    let seen = runtime.person_inbox_change_sequence();
    runtime.observe_saving_stopped();
    runtime.observe_saving_stopped();
    assert_eq!(
        runtime.person_inbox_change_sequence(),
        seen + 1,
        "every open Inbox is told once, without a press"
    );

    let cards = read();
    assert_eq!(cards.len(), 1, "one card for the machine: {cards:?}");
    let card = &cards[0];
    assert_eq!(card.session_id, "");
    assert_eq!(card.delivery, PersonInboxDelivery::BannerAndSound);
    let shown = notice(card);
    assert_eq!(shown.title, copy("kernel_saving_stopped_title"));
    assert_eq!(
        shown.body.as_deref(),
        Some(copy("kernel_saving_stopped_body"))
    );
    assert_eq!(shown.priority, PersonInboxPriority::High);
    assert_eq!(shown.origin, PersonInboxNoticeOrigin::Kernel);
    assert!(!shown.read);

    let until = crate::session::unix_epoch_ms() + 60_000;
    for press in [
        InboxCardChange::Read { read: true },
        InboxCardChange::Snooze {
            until_ms: Some(until),
        },
        InboxCardChange::Dismiss {},
    ] {
        let after = change(&card.card_id, press);
        assert_eq!(after.len(), 1, "it stands while the state lasts");
        assert!(!notice(&after[0]).read);
        assert_eq!(after[0].snoozed_until_ms, None);
        assert_eq!(after[0].delivery, PersonInboxDelivery::BannerAndSound);
    }
    let after = change(&card.card_id, InboxCardChange::Seen {});
    assert!(notice(&after[0]).seen_at_ms.is_some());
}

/// The one-time line in an open Room: the owner is pointed to the notice, a guest is told whose it is.
#[tokio::test]
async fn an_open_room_points_only_the_owner_to_the_notice_of_a_stopped_writer() {
    let (_root, runtime, session_id, ..) =
        runtime_with_active_prompt_and_config(DaemonConfig::for_tests(), &[]).await;
    let attachments = &runtime.owned.attachment_store;
    let owners = attachments.list_session_attachment_ids(&session_id);
    let guest = attachments
        .attach(
            &mut runtime.owned.session_store.write(),
            crate::attachment::AttachRequest::for_user(
                &session_id,
                "guest-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
                "guest-user",
            ),
        )
        .unwrap();
    let before = runtime.owned.terminal_stream.notice_records().len();
    runtime.owned.durable_state_store.fence_writer().unwrap();
    runtime.announce_durable_writer_condition();
    runtime.announce_durable_writer_condition();

    let said: Vec<_> = runtime
        .owned
        .terminal_stream
        .notice_records()
        .split_off(before)
        .into_iter()
        .map(|record| (record.recipient_attachment_ids, record.message))
        .collect();
    assert_eq!(
        said,
        [
            (owners, copy("kernel_saving_stopped_refusal").to_owned()),
            (
                vec![guest.id().to_owned()],
                copy("kernel_saving_stopped_guest_refusal").to_owned()
            ),
        ]
    );
}

#[tokio::test]
async fn row2615_low_history_space_warns_the_owner_even_without_an_agent() {
    crate::test_support::isolated_env_test!();
    let mut runtime = crate::test_support::allocation::runtime_with_rooms(0);
    let me = KernelCaller::default();
    let read = |state: &crate::runtime::state::KernelRuntimeState| {
        machine_cards(execute_person_inbox_request(state, &me).unwrap())
    };
    assert!(read(&runtime).is_empty());
    runtime.disk_volume_probe = Some(|_| Some((1, 1, 1_000)));
    let mut pace = Default::default();
    runtime.tend_disk(&mut pace).await;
    let cards = read(&runtime);
    assert_eq!(cards.len(), 1);
    let warning = notice(&cards[0]);
    assert_eq!(warning.title, copy("kernel_storage_low_title"));
    assert_eq!(
        warning.body.as_deref(),
        Some(copy("kernel_storage_low_body"))
    );
    assert!(!cards[0].card_id.contains(":saving_stopped:"));
    runtime.tend_disk(&mut pace).await;
    assert_eq!(read(&runtime)[0].card_id, cards[0].card_id);
    // A full history volume must supersede a milder warning about state.
    runtime.disk_volume_probe = Some(|path| {
        let free = if path.ends_with("operational.db") {
            0
        } else {
            1
        };
        Some((1, free, 1_000))
    });
    runtime.tend_disk(&mut pace).await;
    let full = read(&runtime);
    assert_eq!(full.len(), 1);
    let loss = "New messages are not saved until you free space.";
    assert!(notice(&full[0]).body.as_deref().unwrap().contains(loss));
    assert_ne!(notice(&full[0]).title, warning.title);
    use crate::durable_state::storage_full::DurableWriterCondition;
    assert!(DurableWriterCondition::StorageFull.notice().contains(loss));
    assert!(!warning.body.as_deref().unwrap().contains(loss));
    runtime.tend_disk(&mut pace).await;
    assert_eq!(read(&runtime)[0].card_id, full[0].card_id);
    runtime.disk_volume_probe = Some(|_| Some((1, 2_000, 1_000)));
    runtime.tend_disk(&mut pace).await;
    assert!(read(&runtime).is_empty());
}
