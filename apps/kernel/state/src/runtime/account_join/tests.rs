use super::*;

const ACCOUNT: &str = "person-earlier";

fn answer(status: &str, change: impl FnOnce(&mut Confirmation)) -> ConfirmationPoll {
    let config = DaemonConfig::for_tests();
    let mut confirmation = Confirmation {
        user_id: ACCOUNT.into(),
        email: "earlier@example.test".into(),
        kernel_id: config.daemon_id.clone(),
        machine_id: config.host_machine_id.clone(),
        public_key_thumbprint: "key".into(),
    };
    change(&mut confirmation);
    ConfirmationPoll {
        status: status.into(),
        confirmation: Some(confirmation),
    }
}

#[test]
fn row1900_only_a_confirmation_of_this_account_for_this_kernel_counts() {
    let config = DaemonConfig::for_tests();
    let key = crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    let decide = |status: &str, change: &dyn Fn(&mut Confirmation)| {
        let answer = answer(status, |confirmation| {
            confirmation.public_key_thumbprint.clone_from(&key);
            change(confirmation);
        });
        judge(&config, ACCOUNT, answer, 7)
    };
    let as_it_is = |_: &mut Confirmation| {};
    assert_eq!(decide("authorization_pending", &as_it_is), None);
    assert_eq!(
        decide("confirmed", &as_it_is),
        Some(Approval::Given {
            email: "earlier@example.test".into(),
            since_ms: 7
        })
    );
    assert_eq!(
        decide("access_denied", &as_it_is),
        Some(Approval::Refused(DENIED))
    );
    // A sign-in is not an approval of this kind, nor is anything unknown.
    for status in ["approved", "expired_token", "something-new"] {
        assert_eq!(
            decide(status, &as_it_is),
            Some(Approval::Refused(EXPIRED)),
            "{status}"
        );
    }
    assert_eq!(
        decide("confirmed", &|it| it.user_id = "someone-else".into()),
        Some(Approval::Refused(OTHER_ACCOUNT))
    );
    let foreign: [fn(&mut Confirmation); 3] = [
        |it| it.kernel_id = "another".into(),
        |it| it.machine_id = "another".into(),
        |it| it.public_key_thumbprint = "another".into(),
    ];
    for change in foreign {
        assert_eq!(
            decide("confirmed", &change),
            Some(Approval::Refused(OTHER_KERNEL))
        );
    }
    let empty = ConfirmationPoll {
        status: "confirmed".into(),
        confirmation: None,
    };
    assert_eq!(
        judge(&config, ACCOUNT, empty, 7),
        Some(Approval::Refused(EXPIRED))
    );
}

#[test]
fn row1900_an_approval_ends_after_ten_minutes_and_with_the_sign_in_it_was_given_for() {
    let approvals = AccountApprovals::default();
    let profile = |api_url: &str, user_id: &str| PersistedCloudRelayProfile {
        api_url: api_url.into(),
        user_id: user_id.into(),
        ..Default::default()
    };
    let now = profile("https://cloud.example.test", "person-now");
    let give = || {
        let given = Approval::Given {
            email: "earlier@example.test".into(),
            since_ms: 1_000,
        };
        approvals.of(&now).by_account.insert(ACCOUNT.into(), given);
    };
    give();
    let end = 1_000 + VALID_MS;
    assert!(approvals.of(&now).given(ACCOUNT, end - 1));
    assert!(!approvals.of(&now).given(ACCOUNT, end));
    assert!(
        !approvals.of(&now).given(ACCOUNT, 999),
        "a clock set back does not help"
    );
    assert_eq!(
        approvals.of(&now).shown(ACCOUNT, end),
        (
            None,
            AccountApproval::Refused {
                reason: EXPIRED.into()
            }
        )
    );
    for other in [
        profile("https://cloud.example.test", "someone-else"),
        profile("https://another.example.test", "person-now"),
    ] {
        assert!(!approvals.of(&other).given(ACCOUNT, 1_001));
        assert!(
            !approvals.of(&now).given(ACCOUNT, 1_001),
            "it does not come back"
        );
        give();
    }
}

// Cloud checks its real answer and its schema against the same two files.
#[test]
fn row1900_the_request_and_the_answer_are_the_ones_cloud_knows() {
    let answer: ConfirmationPoll = serde_json::from_str(include_str!(
        "../../../../tests/cloud-contract/device-poll-confirmed-response.json"
    ))
    .unwrap();
    assert_eq!(answer.status, "confirmed");
    let confirmation = answer.confirmation.unwrap();
    assert_eq!(confirmation.user_id, "user-1");
    assert_eq!(confirmation.kernel_id, "kernel-1");
    assert_eq!(confirmation.machine_id, "machine-1");

    let mut config = DaemonConfig::for_tests();
    config.machine_name_for_tests = Some("fixture-machine".into());
    let mut sent = confirmation_request(&config);
    let expected: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../tests/cloud-contract/device-confirm-request.json"
    ))
    .unwrap();
    // The thumbprint is of a key made for the test.
    sent["publicKeyThumbprint"] = expected["publicKeyThumbprint"].clone();
    assert_eq!(sent, expected);
}
