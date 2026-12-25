use super::*;

fn region(done_text: Option<&str>, verification: bool) -> RuntimeInteractionBrowserRegion {
    RuntimeInteractionBrowserRegion {
        tab_id: "tab-one".into(),
        reference: "backend:42".into(),
        generation: 1,
        document_id: "doc-one".into(),
        origin: "https://claude.ai".into(),
        rect: crate::session::RuntimeInteractionBrowserRect {
            x: 0,
            y: 0,
            width: 100,
            height: 40,
        },
        viewport_width: 1280,
        viewport_height: 800,
        verification: verification.then(|| {
            serde_json::from_value(serde_json::json!({
                "challenge_id": "c",
                "url": "https://example.com/verify",
                "accepted_json_pointer": "/accepted"
            }))
            .expect("verification config")
        }),
        verification_result: None,
        done_text: done_text.map(str::to_owned),
    }
}

/// Row 951: a sign-in card in the kernel Notification Center (no Room) follows its page like a
/// Room card does: its region moves with the page and rebinds after a navigation.
#[tokio::test]
async fn an_unattached_browser_card_follows_its_page_and_rebinds_after_navigation() {
    let app = crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let first = region(None, false);
    let _answer = state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("popup_browser_region"),
            "",
            "alice",
            crate::session::RuntimeInteraction::for_kernel_operation(
                "oauth-card",
                "app_oauth:flow-1",
                "Sign in with Google",
                "Finish Google sign-in in the browser view below.",
                vec![crate::session::RuntimeInteractionChoice::new(
                    "cancel", "Cancel", "cancel", None,
                )],
            )
            .with_card_type("popup_browser_region")
            .with_view(RuntimeInteractionView {
                room_browser: None,
                browser_region: first.clone(),
            }),
        )
        .await
        .unwrap();
    let shown = |state: &KernelRuntimeState| {
        state.owned.user_domain_interactions("alice")[0]
            .view()
            .expect("card keeps its view")
            .browser_region
            .clone()
    };
    let changes = state.app_control().user_views().cursor("alice");

    let mut moved = first.clone();
    moved.rect.y = 120;
    state
        .owned
        .update_browser_region_card("", "oauth-card", &first, moved.clone())
        .unwrap();
    assert_eq!(shown(&state), moved, "the card follows its element");
    assert!(state.app_control().user_views().cursor("alice") > changes);

    let mut next_page = moved.clone();
    next_page.document_id = "doc-two".into();
    next_page.generation = 2;
    next_page.reference = "backend:7".into();
    state
        .owned
        .rebind_browser_region_card("", "oauth-card", &moved, next_page.clone())
        .unwrap();
    assert_eq!(
        shown(&state),
        next_page,
        "the card rebinds to the next page"
    );

    // A stale observation changes nothing.
    state
        .owned
        .update_browser_region_card("", "oauth-card", &first, moved)
        .unwrap();
    assert_eq!(shown(&state), next_page);
}

/// Rows 546 and 548: a navigation of the card's own Tab or a kernel restart is not the person's step ending: every person
/// card is kept, whatever it waits for.
#[test]
fn a_navigation_or_a_restart_keeps_every_person_card_pending_until_its_tab_cannot_be_restored() {
    let plain = region(None, false);
    let waiting = region(Some("Welcome home"), false);
    let proof = region(None, true);
    // A plain card is observed as condition met, a card waiting for text as unavailable.
    assert!(keeps_card_pending(
        "Browser document changed",
        &plain,
        false,
        false
    ));
    assert!(keeps_card_pending(
        "Browser document changed",
        &waiting,
        false,
        true
    ));
    // Row 548 (D3-7): a hot reload or restart is a planned upgrade the person must not notice, so it keeps every person
    // card pending: a card waiting for text goes on waiting on the page that came back.
    assert!(keeps_card_pending(
        "Browser restarted",
        &plain,
        false,
        false
    ));
    assert!(keeps_card_pending(
        "Browser restarted",
        &waiting,
        false,
        true
    ));
    // A verification belongs to one document, an App confirmation is not a person step on a page.
    // A verification card survives the navigation as pending; its proof lapses with the old document.
    assert!(keeps_card_pending(
        "Browser document changed",
        &proof,
        false,
        true
    ));
    // Its proof is lost with the old document across a restart too; the card stays pending without it.
    assert!(keeps_card_pending("Browser restarted", &proof, false, true));
    assert!(!keeps_card_pending(
        "Browser restarted",
        &plain,
        true,
        false
    ));
    assert!(!keeps_card_pending(
        "Browser document changed",
        &plain,
        true,
        false
    ));
    // Rows 574 / 655: a plain card outlives its element (it ends by Done/Cancel/the agent); a card waiting for text
    // still reports the loss as unavailable, and an App confirmation keeps its own rules.
    assert!(keeps_card_pending(
        "Browser element disappeared",
        &plain,
        false,
        false
    ));
    assert!(!keeps_card_pending(
        "Browser element disappeared",
        &plain,
        true,
        false
    ));
    assert!(!keeps_card_pending(
        "Browser element disappeared",
        &waiting,
        false,
        true
    ));
}

#[tokio::test(start_paused = true)]
async fn browser_region_card_source_failure_budget_resets_only_on_observation() {
    let mut failures = ObservationFailures::default();
    assert!(!failures.exhausted());
    tokio::time::advance(Duration::from_secs(14)).await;
    assert!(!failures.exhausted());
    failures.observed();
    assert!(!failures.exhausted());
    tokio::time::advance(Duration::from_secs(14)).await;
    assert!(!failures.exhausted());
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(failures.exhausted());
}

#[tokio::test(start_paused = true)]
async fn failed_browser_starts_count_toward_the_card_failure_budget() {
    let refused: Result<(), DaemonError> = Err(region_error("browser_unavailable: stopped"));
    let mut failures = ObservationFailures::default();
    assert_eq!(
        after_start_attempt(&mut failures, &refused),
        StartRecovery::Retry
    );
    tokio::time::advance(Duration::from_secs(14)).await;
    assert_eq!(
        after_start_attempt(&mut failures, &refused),
        StartRecovery::Retry
    );
    // A start that works resets the budget.
    assert_eq!(
        after_start_attempt(&mut failures, &Ok(())),
        StartRecovery::Restarted
    );
    tokio::time::advance(Duration::from_secs(14)).await;
    assert_eq!(
        after_start_attempt(&mut failures, &refused),
        StartRecovery::Retry
    );
    // Persistent failure ends the card with the unavailable settlement.
    tokio::time::advance(Duration::from_secs(15)).await;
    assert_eq!(
        after_start_attempt(&mut failures, &refused),
        StartRecovery::GiveUp
    );
}
