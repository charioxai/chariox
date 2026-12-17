//! Row 509: `GetKernelAccessStatus` reports covered kernels only for granted callers,
//! and `RequestKernelAccess` targeting an already-covered kernel returns
//! `kernel_access_already_granted` without raising a card.
use super::*;

#[tokio::test]
async fn granted_status_lists_local_kernel_and_redundant_requests_raise_no_card() {
    let mut kernel = Kernel::start().await;
    let relay_status = kernel
        .request(serde_json::json!({"RelayStatus": null}))
        .await;
    let daemon_id = relay_status["response"]["RelayStatus"]["status"]["daemon_id"]
        .as_str()
        .expect("daemon_id in relay status response")
        .to_string();

    // Uncovered caller gets `not_requested` and NO `kernels` inventory.
    let mut holder = Client::start(&kernel.root);
    let before = holder.request(serde_json::json!({"GetKernelAccessStatus": {}}));
    assert!(before["error"].is_null(), "{before}");
    let before_status = &before["response"]["KernelAccessStatus"]["status"];
    assert_eq!(before_status["state"], "not_requested", "{before}");
    assert!(
        before_status.get("kernels").is_none(),
        "uncovered caller must not see covered kernels: {before}"
    );

    // Grant access to `holder`, then check `GetKernelAccessStatus`.
    grant(&mut kernel, &mut holder).await;
    let after = holder.request(serde_json::json!({"GetKernelAccessStatus": {}}));
    assert!(after["error"].is_null(), "{after}");
    let after_status = &after["response"]["KernelAccessStatus"]["status"];
    assert_eq!(after_status["state"], "granted", "{after}");
    let kernels = after_status["kernels"]
        .as_array()
        .expect("granted status must include covered kernels");
    assert!(
        kernels.iter().any(|entry| {
            entry["kernel_id"] == daemon_id
                && entry["status"] == "online"
                && entry["reason"] == "local kernel covered by active access grant"
                && entry.get("via").is_none()
        }),
        "expected local kernel {daemon_id} in covered kernels: {after}"
    );

    // An uncovered stranger still gets NO `kernels` inventory.
    let mut stranger = Client::start(&kernel.root);
    let stranger_status = stranger.request(serde_json::json!({"GetKernelAccessStatus": {}}));
    assert!(stranger_status["error"].is_null(), "{stranger_status}");
    assert_eq!(
        stranger_status["response"]["KernelAccessStatus"]["status"]["state"], "not_requested",
        "{stranger_status}"
    );
    assert!(
        stranger_status["response"]["KernelAccessStatus"]["status"]
            .get("kernels")
            .is_none(),
        "stranger must not see covered kernels: {stranger_status}"
    );

    // RequestKernelAccess on this kernel (kernel: None) AND naming this kernel's daemon_id
    // (kernel: Some(daemon_id)) both return `kernel_access_already_granted` and raise 0 cards.
    let local_again = holder.request(serde_json::json!({"RequestKernelAccess": {"holder_pid": 0}}));
    assert_eq!(
        local_again["error"]["code"], "kernel_access_already_granted",
        "{local_again}"
    );
    assert!(
        local_again["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("chariox access status"),
        "{local_again}"
    );

    let named_local_again = holder.request_on(
        &daemon_id,
        serde_json::json!({"RequestKernelAccess": {"holder_pid": 0}}),
    );
    assert_eq!(
        named_local_again["error"]["code"], "kernel_access_already_granted",
        "{named_local_again}"
    );

    // Verify no access-grant card was raised by either redundant request.
    let prompts = kernel.prompts().await;
    assert!(
        prompts
            .iter()
            .all(|prompt| prompt["kind"] != "access_grant" && prompt["kind"] != "access_extension"),
        "redundant access requests must raise 0 approval cards, saw: {prompts:?}"
    );
}
