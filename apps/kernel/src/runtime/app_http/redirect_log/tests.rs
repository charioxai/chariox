use super::*;
use crate::runtime::app_http::policy::fixture_account_get;
use crate::test_temp_dir::TestTempDir;
use std::sync::Mutex;

/// An account GET whose route allows `*.blob.core.windows.net`, and the redirect it followed.
fn followed() -> (ApprovedTarget, ApprovedTarget) {
    let first = fixture_account_get(
        "https://api.example.com/jobs/7/logs?page=2",
        &["*.blob.core.windows.net"],
    );
    let next = first
        .redirected("https://logs.blob.core.windows.net/job/7.txt?sig=abc")
        .expect("the route allows the host");
    (first, next)
}

#[test]
fn each_leg_names_its_destination_and_whether_the_account_was_sent() {
    let (first, next) = followed();
    let [one, two] = RedirectLeg::pair(&first, &next);
    assert_eq!(
        one.entry().0,
        "HTTP redirect, leg 1 of 2: GET https://api.example.com/jobs/7/logs; the account's Authorization was sent."
    );
    assert_eq!(
        two.entry().0,
        "HTTP redirect, leg 2 of 2: GET https://logs.blob.core.windows.net/job/7.txt; no Authorization was sent."
    );
    let fields = Value::Object(two.entry().1);
    assert_eq!(
        fields,
        serde_json::json!({
            "http_redirect_leg": 2,
            "method": "GET",
            "destination": "https://logs.blob.core.windows.net/job/7.txt",
            "authorization_sent": false,
        })
    );
}

#[test]
fn both_legs_are_kernel_entries_on_the_installation_app_log() {
    let root = TestTempDir::new("app-http-redirect-log");
    let store = DurableKernelStateStore::open_owned(root.path().join("kernel.sqlite")).unwrap();
    let (first, next) = followed();
    let log = app_log(store.clone(), "alice".into(), "app_logs".into());
    log(&RedirectLeg::pair(&first, &next)).unwrap();

    let entries = store.app_logs("alice", "app_logs", 0, 10).unwrap();
    assert_eq!(entries.len(), 2);
    for (entry, leg) in entries.iter().zip([1, 2]) {
        assert_eq!(entry.level, "info");
        assert_eq!(
            entry.fields["kernel"], true,
            "an App cannot write this mark"
        );
        assert_eq!(entry.fields["http_redirect_leg"], leg);
        let text = format!("{} {}", entry.message, entry.fields);
        assert!(
            !text.contains("sig=abc") && !text.contains("page=2"),
            "{text}"
        );
        assert!(!text.contains("ghp_secret"), "{text}");
    }
    assert_eq!(entries[0].fields["authorization_sent"], true);
    assert_eq!(entries[1].fields["authorization_sent"], false);
    assert!(store.app_logs("bob", "app_logs", 0, 10).unwrap().is_empty());
}

#[test]
fn the_account_value_echoed_into_the_redirect_path_never_reaches_the_log() {
    // A token with no vendor prefix, which pattern redaction would keep.
    let first = fixture_account_get(
        "https://api.example.com/jobs/7/logs",
        &["*.blob.core.windows.net"],
    )
    .with_authorization(zeroize::Zeroizing::new("Bearer q7Lm2Xv9Rt4Wz8Np".into()));
    let next = first
        .redirected("https://logs.blob.core.windows.net/q7Lm2Xv9Rt4Wz8Np/job.txt")
        .expect("the route allows the host");
    let root = TestTempDir::new("app-http-redirect-log-echo");
    let store = DurableKernelStateStore::open_owned(root.path().join("kernel.sqlite")).unwrap();
    app_log(store.clone(), "alice".into(), "app_logs".into())(&RedirectLeg::pair(&first, &next))
        .unwrap();
    let entries = store.app_logs("alice", "app_logs", 0, 10).unwrap();
    assert_eq!(
        entries[1].fields["destination"],
        "https://logs.blob.core.windows.net/[redacted]/job.txt"
    );
    for entry in &entries {
        let text = format!("{} {}", entry.message, entry.fields);
        assert!(!text.contains("q7Lm2Xv9Rt4Wz8Np"), "{text}");
    }
}

#[tokio::test]
async fn a_redirect_the_log_cannot_keep_is_refused() {
    let (first, next) = followed();
    let kept = Arc::new(Mutex::new(Vec::new()));
    let seen = kept.clone();
    let working: RedirectLog = Arc::new(move |legs| {
        seen.lock().unwrap().extend(legs.iter().cloned());
        Ok(())
    });
    record(&working, RedirectLeg::pair(&first, &next))
        .await
        .unwrap();
    assert_eq!(
        *kept.lock().unwrap(),
        RedirectLeg::pair(&first, &next).to_vec()
    );

    let failing: RedirectLog = Arc::new(|_| Err("STORAGE_UNAVAILABLE"));
    assert_eq!(
        record(&failing, RedirectLeg::pair(&first, &next)).await,
        Err(HttpError::RedirectUnrecorded)
    );
}
