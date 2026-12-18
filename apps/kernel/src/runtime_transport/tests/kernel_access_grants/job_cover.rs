//! Row 819: an approved external agent covers a scheduled job (launchd, cron,
//! systemd timer) that runs outside its process tree. The job authenticates over
//! the local Unix socket via its mode-0600 file, enforces the grant's boundaries,
//! and stops working as soon as the grant ends.
use super::*;
use std::os::unix::fs::PermissionsExt;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

async fn unix_request_with_job(
    socket_path: &Path,
    job_token: Option<&str>,
    request: Value,
) -> Value {
    let stream = tokio::net::UnixStream::connect(socket_path).await.unwrap();
    let mut req = "ws://localhost/kernel".into_client_request().unwrap();
    if let Some(token) = job_token {
        req.headers_mut().insert(
            "x-chariox-access-job",
            HeaderValue::from_str(token).unwrap(),
        );
    }
    let (mut ws, _) = client_async(req, stream).await.unwrap();
    let frame = serde_json::json!({
        "type": "request",
        "request_id": "job-req-1",
        "request": request,
    });
    ws.send(Message::Text(frame.to_string().into()))
        .await
        .unwrap();
    let reply = timeout(Duration::from_secs(10), async {
        loop {
            let msg = ws.next().await.unwrap().unwrap();
            if let Message::Text(text) = msg {
                let value: Value = serde_json::from_str(&text).unwrap();
                if value["request_id"] == "job-req-1" {
                    break value;
                }
            }
        }
    })
    .await
    .unwrap();
    let _ = ws.close(None).await;
    reply
}

#[tokio::test]
async fn a_covered_scheduled_job_works_from_a_detached_process_and_enforces_boundaries() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    let grant_id = grant(&mut kernel, &mut holder).await;
    let socket = kernel_access_socket(&kernel.root);

    // Approved agent covers a scheduled job by name.
    let covered = holder.request(serde_json::json!({
        "CoverKernelAccessJob": { "name": "release-idle-boats" }
    }));
    assert!(covered["error"].is_null(), "{covered}");
    let reply = &covered["response"]["KernelAccessJobCovered"];
    assert_eq!(reply["grant_id"], grant_id);
    let job_id = reply["job"]["job_id"].as_str().unwrap().to_owned();
    let job_file = PathBuf::from(reply["job"]["file"].as_str().unwrap());
    assert_eq!(reply["job"]["name"], "release-idle-boats");
    assert!(job_file.is_file(), "job file must exist: {job_file:?}");
    let file_mode = std::fs::metadata(&job_file).unwrap().permissions().mode() & 0o777;
    assert_eq!(file_mode, 0o600, "job access file must be mode 0600");
    let dir_mode = std::fs::metadata(job_file.parent().unwrap())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700, "access-jobs dir must be mode 0700");

    // Repeating cover with the same name is idempotent.
    let again = holder.request(serde_json::json!({
        "CoverKernelAccessJob": { "name": "release-idle-boats" }
    }));
    assert_eq!(
        again["response"]["KernelAccessJobCovered"]["job"]["job_id"],
        job_id
    );

    // Listing grants exposes public metadata only (no secret, no file path).
    let listed = holder.request(serde_json::json!({"ListKernelAccessGrants": {}}));
    let grants = listed["response"]["KernelAccessGrantsListed"]["grants"]
        .as_array()
        .unwrap();
    let entry = grants
        .iter()
        .find(|g| g["grant_id"] == grant_id)
        .expect("grant listed");
    assert_eq!(
        entry["covered_jobs"],
        serde_json::json!([{"job_id": job_id, "name": "release-idle-boats"}])
    );
    assert!(entry["covered_jobs"][0].get("file").is_none());

    let token = std::fs::read_to_string(&job_file)
        .unwrap()
        .trim()
        .to_owned();
    assert!(!token.is_empty());

    // This test process is completely outside `holder`'s ancestry (just like launchd/cron/systemd).
    let without_job =
        unix_request_with_job(&socket, None, serde_json::json!({"ListSessions": {}})).await;
    assert_eq!(
        without_job["error"]["code"], "kernel_access_not_covered",
        "{without_job}"
    );
    assert!(
        without_job["error"]["message"]
            .as_str()
            .unwrap()
            .contains("chariox access cover --job"),
        "{without_job}"
    );

    // With the covered job file's credential, the detached process is admitted.
    let status = unix_request_with_job(
        &socket,
        Some(&token),
        serde_json::json!({"GetKernelAccessStatus": {}}),
    )
    .await;
    assert!(status["error"].is_null(), "{status}");
    assert_eq!(
        status["response"]["KernelAccessStatus"]["status"]["state"],
        "granted"
    );
    assert_eq!(
        status["response"]["KernelAccessStatus"]["status"]["reason"]["code"],
        "kernel_access_covered_job"
    );

    let admitted = unix_request_with_job(
        &socket,
        Some(&token),
        serde_json::json!({"ListSessions": {}}),
    )
    .await;
    assert!(
        admitted["error"].is_null(),
        "covered job refused: {admitted}"
    );

    // Boundaries: HumanOnly stays refused.
    let human_only = unix_request_with_job(
        &socket,
        Some(&token),
        serde_json::json!({"RespondToInteraction": {
            "session_id": SESSION,
            "interaction_id": "critical-test",
            "choice_id": "approve",
            "passkey": PASSKEY
        }}),
    )
    .await;
    assert_eq!(
        human_only["error"]["code"], "kernel_access_human_only",
        "{human_only}"
    );

    // Boundaries: a covered job cannot recursively cover another job or process, or request access.
    let recursive_job = unix_request_with_job(
        &socket,
        Some(&token),
        serde_json::json!({"CoverKernelAccessJob": { "name": "child-job" }}),
    )
    .await;
    assert_eq!(
        recursive_job["error"]["code"], "kernel_access_cover_outside",
        "{recursive_job}"
    );
    let recursive_pid = unix_request_with_job(
        &socket,
        Some(&token),
        serde_json::json!({"CoverKernelAccessProcess": { "pid": std::process::id() }}),
    )
    .await;
    assert_eq!(
        recursive_pid["error"]["code"], "kernel_access_cover_outside",
        "{recursive_pid}"
    );
    let request_again = unix_request_with_job(
        &socket,
        Some(&token),
        serde_json::json!({"RequestKernelAccess": { "no_wait": true }}),
    )
    .await;
    assert_eq!(
        request_again["error"]["code"], "kernel_access_already_granted",
        "{request_again}"
    );

    // Forged token is refused as not covered.
    let forged = unix_request_with_job(
        &socket,
        Some("0000000000000000000000000000000000000000000000000000000000000000"),
        serde_json::json!({"ListSessions": {}}),
    )
    .await;
    assert_eq!(
        forged["error"]["code"], "kernel_access_not_covered",
        "{forged}"
    );

    // TCP rejects x-chariox-access-job at handshake.
    let tcp_addr = std::fs::read_to_string(kernel.root.join("ready"))
        .unwrap()
        .trim()
        .to_owned();
    let mut tcp_req = format!("ws://{tcp_addr}").into_client_request().unwrap();
    tcp_req.headers_mut().insert(
        "x-chariox-access-job",
        HeaderValue::from_str(&token).unwrap(),
    );
    assert!(
        connect_async(tcp_req).await.is_err(),
        "TCP must reject x-chariox-access-job"
    );

    // Revoking the grant unlinks the job file and immediately ends the cached credential.
    let revoked = kernel
        .request(serde_json::json!({
            "RevokeKernelAccessGrant": { "grant_id": grant_id }
        }))
        .await;
    assert!(revoked["error"].is_null(), "{revoked}");
    assert!(
        !job_file.exists(),
        "job access file must be unlinked on revoke: {job_file:?}"
    );

    let after_revoke = unix_request_with_job(
        &socket,
        Some(&token),
        serde_json::json!({"ListSessions": {}}),
    )
    .await;
    assert_eq!(
        after_revoke["error"]["code"], "kernel_access_ended",
        "{after_revoke}"
    );
    let status_after = unix_request_with_job(
        &socket,
        Some(&token),
        serde_json::json!({"GetKernelAccessStatus": {}}),
    )
    .await;
    assert_eq!(
        status_after["response"]["KernelAccessStatus"]["status"]["state"],
        "ended"
    );
}
