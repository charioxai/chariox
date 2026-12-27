// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::local::{LocalDaemonRequest, LocalDaemonResponse, WriteKernelFileRequest};
use crate::runtime::command::{KernelCommand, KernelCommandSource};
use base64::Engine;
use std::time::Instant;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2605_one_upload_respects_retry_after_and_stays_busy_between_chunks() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cloud = std::thread::spawn(move || {
        let mut first = None;
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut peek = [0];
            if stream.peek(&mut peek).unwrap() == 0 {
                break;
            }
            let request = read_http_request(&mut stream);
            assert!(request.starts_with("POST /v1/kernels/activity "));
            let body = http_request_body(&request);
            let elapsed = first.get_or_insert_with(Instant::now).elapsed();
            if elapsed < Duration::from_secs(4) {
                stream.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 4\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            } else {
                write_http_response(
                    &mut stream,
                    &serde_json::json!({
                        "acceptedSequence": body["sequence"],
                        "workingAgentCount": body["workingAgentCount"]
                    }),
                );
            }
            tx.send((elapsed, body["workingAgentCount"].as_u64().unwrap()))
                .unwrap();
        }
    });
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap(),
    ));
    let router = CommandRouter::with_interactive_capacity(app, 1);
    let mut activity = binding();
    activity.api_url = format!("http://{address}");
    let reporter = ManagedKernelActivityReporter {
        binding: activity,
        confirmation_wait_started: None,
        persistence_retry_started: None,
    };
    let (shutdown, stop) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(reporter.run(router.runtime_state(), stop));
    let initial = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(initial.1, 0);

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("upload.bin");
    let upload_id = uuid::Uuid::new_v4();
    let chunk = crate::local::KERNEL_FILE_MAX_CHUNK_BYTES;
    let data = base64::engine::general_purpose::STANDARD.encode(vec![42; chunk as usize]);
    let caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "upload")
        .await;
    for i in 0..100 {
        let request = LocalDaemonRequest::WriteKernelFile(WriteKernelFileRequest {
            upload_id,
            path: path.display().to_string(),
            offset: i * chunk,
            data_base64: data.clone(),
            total_size: 100 * chunk,
            sha256: None,
            overwrite: false,
        });
        let mut command =
            KernelCommand::from_local_request(format!("chunk-{i}"), None, None, &request);
        command.caller = caller.clone();
        let reply = router.dispatch(command, request).await.unwrap();
        assert!(
            matches!(reply, LocalDaemonResponse::KernelFileWritten { complete, .. } if complete == (i == 99))
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(path.metadata().unwrap().len(), 100 * chunk);
    tokio::time::sleep(Duration::from_secs(2)).await;
    shutdown.send(true).unwrap();
    task.await.unwrap().unwrap();
    drop(TcpStream::connect(address).unwrap());
    cloud.join().unwrap();
    let mut reports = vec![initial];
    while let Ok(item) = rx.try_recv() {
        reports.push(item);
    }
    let refused = reports
        .iter()
        .take_while(|(at, _)| *at < Duration::from_secs(4))
        .count();
    let accepted = &reports[refused..];
    eprintln!(
        "100 chunks, {} reports, {refused} in the 4s refusal window, {} accepted",
        reports.len(),
        accepted.len()
    );
    assert_eq!(refused, 1);
    assert_eq!(accepted.len(), 2, "one transfer is a single busy interval");
    assert_eq!(
        accepted.first().map(|r| r.1),
        Some(1),
        "retry must send current work"
    );
    assert_eq!(
        accepted.last().map(|r| r.1),
        Some(0),
        "idle after the transfer"
    );
    assert!(
        accepted[..accepted.len() - 1].iter().all(|r| r.1 > 0),
        "idle between chunks"
    );
    assert!(accepted
        .windows(2)
        .all(|pair| pair[1].0 - pair[0].0 >= MIN_RETRY_DELAY));
}
