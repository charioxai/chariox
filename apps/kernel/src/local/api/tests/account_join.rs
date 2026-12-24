// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1900: one person's accounts are brought together only after each of them approved.
use super::cloud_kernel_ownership::{device_start, serve_cloud};
use super::*;
use crate::local::{
    AccountApproval, AccountJoinRequest, AccountJoinState, AccountJoinView,
    PollCloudRelayLoginRequest,
};
use crate::messages::sms_backend::MockSmsBackend;
use std::net::TcpListener;

const PERSON: &str = "person-now";
const EARLIER: &str = "person-earlier";
const START: &str = "/auth/device/start";
const POLL: &str = "/auth/device/poll";

struct Computer {
    harness: LocalRouterTestHarness,
    cloud: TcpListener,
    key: String,
    home: crate::test_support::TestTempDir,
}

impl Computer {
    /// `PERSON` is signed in; `EARLIER` has one text here.
    fn with_an_earlier_account() -> Self {
        let home = crate::test_support::TestTempDir::new("row1900-request");
        std::env::set_var("CHARIOX_HOME", home.path());
        let mut config = DaemonConfig::for_tests();
        config.daemon_id = "kernel-row1900".into();
        config.host_machine_id = "machine-row1900".into();
        config.user_config.state.path =
            Some(home.path().join("a/state.db").to_string_lossy().into());
        config.user_config.history.operational.path =
            Some(home.path().join("a/history.db").to_string_lossy().into());
        let key =
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
        let cloud = TcpListener::bind("127.0.0.1:0").unwrap();
        cloud.set_nonblocking(true).unwrap();
        let computer = Self {
            harness: LocalRouterTestHarness::with_config(config),
            cloud,
            key,
            home,
        };
        let profile = serde_json::json!({
            "email": "now@example.test", "accountId": "account-now", "userId": PERSON,
            "accountSlug": "fixture", "realmId": "realm", "relayUrl": "wss://relay.example.test",
            "issuerId": "fixture", "kernelId": "kernel-row1900", "machineId": "machine-row1900",
            "publicKeyThumbprint": computer.key,
        });
        let approved = serde_json::json!({
            "status": "approved", "profile": profile, "kernelCredential": "synthetic-kernel-grant",
        });
        let answered = serve_cloud(
            computer.cloud.try_clone().unwrap(),
            vec![(POLL, "200 OK", approved)],
        );
        computer
            .harness
            .dispatch_from_this_computer(LocalDaemonRequest::PollCloudRelayLogin(
                PollCloudRelayLoginRequest {
                    api_url: format!("http://{}", computer.cloud.local_addr().unwrap()),
                    device_code: "synthetic-device".into(),
                    supports_access_denied: None,
                },
            ))
            .unwrap();
        answered.join().unwrap();
        let modem = MockSmsBackend::capable("mock-modem");
        let text = modem.push_incoming("+15550000101", "earlier", 1_700_000_010_000);
        let state = computer.harness.runtime_state();
        computer.harness.block_on_test_task(async move {
            state
                .messages_service()
                .ingest_modem_sms(EARLIER, text)
                .await
                .unwrap()
                .expect("a new text");
        });
        computer
    }

    fn try_join(&self, request: AccountJoinRequest) -> Result<AccountJoinView, DaemonError> {
        let answer = self
            .harness
            .dispatch_from_this_computer(LocalDaemonRequest::AccountJoin(request))?;
        assert!(
            !serde_json::to_string(&answer)
                .unwrap()
                .contains("synthetic-device"),
            "the secret half of a code never leaves the kernel"
        );
        let LocalDaemonResponse::AccountJoin { view } = answer else {
            panic!("expected the accounts, got {answer:?}");
        };
        Ok(view)
    }

    /// One request while Cloud answers with `answer`; also what Cloud was sent.
    fn with_cloud(
        &self,
        request: AccountJoinRequest,
        path: &'static str,
        answer: serde_json::Value,
    ) -> (AccountJoinView, serde_json::Value) {
        let cloud = serve_cloud(
            self.cloud.try_clone().unwrap(),
            vec![(path, "200 OK", answer)],
        );
        let view = self.try_join(request).unwrap();
        (view, cloud.join().unwrap().remove(0))
    }

    fn ask_for_a_code(&self, account: &str) -> (AccountJoinView, serde_json::Value) {
        let account = account.into();
        self.with_cloud(
            AccountJoinRequest::Approve { account },
            START,
            device_start(),
        )
    }

    /// The code was approved in the browser by `account`.
    fn approved_by(&self, account: &str) -> AccountJoinView {
        let answer = serde_json::json!({"status": "confirmed", "confirmation": {
            "userId": account, "email": format!("{account}@example.test"),
            "kernelId": "kernel-row1900", "machineId": "machine-row1900",
            "publicKeyThumbprint": self.key,
        }});
        self.with_cloud(AccountJoinRequest::Check {}, POLL, answer)
            .0
    }

    fn join(&self) -> Result<AccountJoinView, DaemonError> {
        self.try_join(AccountJoinRequest::Join {
            accounts: vec![EARLIER.into()],
            apps: Default::default(),
        })
    }

    fn copies(&self) -> usize {
        std::fs::read_dir(self.home.path().join("a/before-joining-accounts"))
            .map_or(0, |copies| copies.count())
    }
}

#[test]
fn row1900_accounts_come_together_only_after_every_one_of_them_approved() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let computer = Computer::with_an_earlier_account();

    // Looking asks nobody and names no address of another account.
    let view = computer.try_join(AccountJoinRequest::Look {}).unwrap();
    let current = view.current.unwrap();
    assert_eq!(current.account, PERSON);
    assert_eq!(current.email.as_deref(), Some("now@example.test"));
    assert_eq!(view.others.len(), 1);
    assert_eq!(view.others[0].account, EARLIER);
    assert_eq!(view.others[0].texts, 1);
    assert_eq!(view.others[0].email, None);
    assert_eq!(view.others[0].approval, AccountApproval::None);
    assert_eq!(view.last, None);

    // An account that has nothing here cannot be approved, and Cloud is not asked.
    let unknown = AccountJoinRequest::Approve {
        account: "nobody".into(),
    };
    assert!(computer.try_join(unknown).is_err());

    let (view, sent) = computer.ask_for_a_code(EARLIER);
    assert_eq!(sent["enrollmentKind"], "CONFIRM");
    assert_eq!(sent["kernelId"], "kernel-row1900");
    assert_eq!(sent["publicKeyThumbprint"], computer.key);
    assert!(matches!(
        &view.others[0].approval,
        AccountApproval::Waiting { user_code, .. } if user_code == "SAFE-CODE"
    ));

    // The browser was signed in with another account.
    let view = computer.approved_by(PERSON);
    assert!(matches!(
        &view.others[0].approval,
        AccountApproval::Refused { reason } if reason.contains("different account")
    ));
    assert_eq!(view.others[0].email, None);

    computer.ask_for_a_code(EARLIER);
    let pending = serde_json::json!({"status": "authorization_pending", "intervalSeconds": 1});
    let (view, sent) = computer.with_cloud(AccountJoinRequest::Check {}, POLL, pending);
    assert_eq!(sent["deviceCode"], "synthetic-device");
    assert!(matches!(
        view.others[0].approval,
        AccountApproval::Waiting { .. }
    ));
    let view = computer.approved_by(EARLIER);
    assert!(matches!(
        view.others[0].approval,
        AccountApproval::Approved { .. }
    ));
    assert_eq!(
        view.others[0].email.as_deref(),
        Some("person-earlier@example.test")
    );

    // The account that receives everything has not approved.
    let refused = computer.join().unwrap_err().to_string();
    assert!(refused.contains("1 still missing"), "{refused}");
    assert_eq!(computer.copies(), 0);

    computer.ask_for_a_code(PERSON);
    computer.approved_by(PERSON);
    // A test process cannot start itself again, so the order is withdrawn and nothing waits.
    let refused = computer.join().unwrap_err().to_string();
    assert!(refused.contains("It keeps running"), "{refused}");
    let view = computer.try_join(AccountJoinRequest::Look {}).unwrap();
    let last = view.last.unwrap();
    assert_eq!(last.state, AccountJoinState::Failed);
    assert!(last.reason.unwrap().contains("could not restart"));
    assert_eq!(view.others[0].texts, 1, "nothing was changed");
    assert_eq!(computer.copies(), 0);

    // Nothing was joined, so nobody has to approve again.
    assert!(matches!(
        view.others[0].approval,
        AccountApproval::Approved { .. }
    ));
    let refused = computer.join().unwrap_err().to_string();
    assert!(refused.contains("It keeps running"), "{refused}");
}
